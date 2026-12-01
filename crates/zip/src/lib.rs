//! Bounded reads of ZIP entries: 3MF projects, `.gcode.3mf` packages, preset
//! bundles. A file from the web (a MakerWorld link, a shared package) can
//! declare tiny sizes and inflate to gigabytes, and `zip` does not hold
//! Deflate output to the declared size, so:
//!
//! - an entry is read only up to its limit ([`MAX_TEXT`] for settings,
//!   thumbnails and other small entries, [`MAX_PART`] for model parts and
//!   plate G-code), and never past the size it declares: inflating beyond
//!   it is refused one byte past it ([`Error::Larger`]), so the declared
//!   sizes a caller sums are what reading can cost;
//! - an archive's entries share a [`Budget`] (a running total, [`MAX_TOTAL`]
//!   by default), so many entries under their own limit cannot add up;
//! - buffers grow with what really came, never from the declared size.
//!
//! A declared size over the limit is refused before anything is read.

use std::fmt;
use std::io::{self, Read, Seek};

use zip::ZipArchive;

/// The most a settings, text or thumbnail entry is read to
/// (`model_settings.config`, `project_settings.config`, `slice_info.config`,
/// a preset `.json`, a plate `.png`): real ones are kilobytes to a few
/// megabytes (Bambu's `project_settings.config` ~100-300 KB).
pub const MAX_TEXT: u64 = 16 << 20;

/// The most a model part (`3D/3dmodel.model`, `3D/Objects/*.model`) or a
/// plate's G-code is read to: the mesh reader's (`sc-3mf`) limit per part.
pub const MAX_PART: u64 = 2 << 30;

/// The most an archive's entries are read to in all: the mesh reader's
/// ceiling for a package.
pub const MAX_TOTAL: u64 = 4 << 30;

/// Why an entry was not read.
#[derive(Debug)]
pub enum Error {
    /// No entry of that name (or index).
    Missing(String),
    /// The entry is bigger than it may be (as declared, or as it inflated):
    /// its name and the limit it hit.
    TooBig(String, u64),
    /// The entry inflates past the size it declares (a forged ZIP): its name
    /// and that size.
    Larger(String, u64),
    /// It could not be read (a damaged deflate stream, a CRC error).
    Io(String, io::Error),
    /// A text entry that is not UTF-8.
    NotText(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(name) => write!(f, "{name} is missing"),
            Self::TooBig(name, limit) => write!(f, "{name} unpacks to more than {} MB", limit >> 20),
            Self::Larger(name, declared) => write!(f, "{name} unpacks to more than the {declared} bytes it declares"),
            Self::Io(name, e) => write!(f, "{name}: {e}"),
            Self::NotText(name) => write!(f, "{name} is not UTF-8 text"),
        }
    }
}

impl std::error::Error for Error {}

/// What an archive's entries may still unpack to, in all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    left: u64,
}

impl Budget {
    /// `total` bytes in all.
    #[must_use]
    pub fn new(total: u64) -> Self {
        Self { left: total }
    }

    /// What is left.
    #[must_use]
    pub fn left(&self) -> u64 {
        self.left
    }
}

impl Default for Budget {
    /// [`MAX_TOTAL`].
    fn default() -> Self {
        Self::new(MAX_TOTAL)
    }
}

/// Reads `entry` (named `name`, declaring `declared` bytes) within `max` and
/// what `budget` has left, and takes what it read from the budget.
///
/// An entry may not inflate past the size it declares (the central
/// directory's, final in any honest ZIP): reading stops one byte past it,
/// so an entry claiming 8 bytes costs 9 however much it holds.
///
/// # Errors
///
/// [`Error::TooBig`] when it declares more than the limit,
/// [`Error::Larger`] when it inflates past what it declares,
/// [`Error::Io`] when it cannot be read.
pub fn read(mut entry: impl Read, name: &str, declared: u64, max: u64, budget: &mut Budget) -> Result<Vec<u8>, Error> {
    let cap = max.min(budget.left);
    if declared > cap {
        return Err(Error::TooBig(name.to_owned(), cap));
    }
    // Grown by doubling, but never past what it declares and the one byte
    // more that shows it lied (`read_to_end` would double past it).
    let limit = usize::try_from(declared.saturating_add(1)).unwrap_or(usize::MAX);
    let mut out: Vec<u8> = Vec::new();
    let mut piece = vec![0u8; 64 << 10];
    let mut reader = (&mut entry).take(declared.saturating_add(1));
    loop {
        let n = match reader.read(&mut piece) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Error::Io(name.to_owned(), e)),
        };
        if out.len() + n > out.capacity() {
            let want = out.capacity().saturating_mul(2).max(64 << 10).min(limit).max(out.len() + n);
            out.reserve_exact(want - out.len());
        }
        out.extend_from_slice(&piece[..n]);
    }
    if out.len() as u64 > declared {
        return Err(Error::Larger(name.to_owned(), declared));
    }
    budget.left -= out.len() as u64;
    Ok(out)
}

/// Entry `name`'s bytes, within `max` and `budget`.
///
/// # Errors
///
/// [`Error::Missing`], or as [`read`].
pub fn bytes<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str, max: u64, budget: &mut Budget) -> Result<Vec<u8>, Error> {
    let entry = zip.by_name(name).map_err(|_| Error::Missing(name.to_owned()))?;
    let declared = entry.size();
    read(entry, name, declared, max, budget)
}

/// Entry `name` as UTF-8 text, within `max` and `budget`.
///
/// # Errors
///
/// As [`bytes`], or [`Error::NotText`].
pub fn text<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str, max: u64, budget: &mut Budget) -> Result<String, Error> {
    String::from_utf8(bytes(zip, name, max, budget)?).map_err(|_| Error::NotText(name.to_owned()))
}

/// Entry number `index`: its name and bytes, within `max` and `budget`.
///
/// # Errors
///
/// [`Error::Missing`] (with `#index`), or as [`read`].
pub fn index_bytes<R: Read + Seek>(zip: &mut ZipArchive<R>, index: usize, max: u64, budget: &mut Budget) -> Result<(String, Vec<u8>), Error> {
    let entry = zip.by_index(index).map_err(|_| Error::Missing(format!("#{index}")))?;
    let name = entry.name().to_owned();
    let declared = entry.size();
    let data = read(entry, &name, declared, max, budget)?;
    Ok((name, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write as _};

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in entries {
            w.start_file(*name, options).unwrap();
            w.write_all(body).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn open(bytes: Vec<u8>) -> ZipArchive<Cursor<Vec<u8>>> {
        ZipArchive::new(Cursor::new(bytes)).unwrap()
    }

    /// `name`'s declared size set to `size` in the local and central headers.
    fn lie(mut raw: Vec<u8>, name: &str, size: u32) -> Vec<u8> {
        for (sig, size_at, name_len_at, name_at) in [(b"PK\x03\x04", 22, 26, 30), (b"PK\x01\x02", 24, 28, 46)] {
            let mut at = 0;
            while let Some(pos) = raw[at..].windows(4).position(|w| w == sig) {
                let pos = at + pos;
                let n = usize::from(u16::from_le_bytes([raw[pos + name_len_at], raw[pos + name_len_at + 1]]));
                if &raw[pos + name_at..pos + name_at + n] == name.as_bytes() {
                    raw[pos + size_at..pos + size_at + 4].copy_from_slice(&size.to_le_bytes());
                }
                at = pos + 4;
            }
        }
        raw
    }

    #[test]
    fn an_entry_stops_at_its_limit() {
        let zeros = vec![0u8; 4 << 20];
        let mut zip = open(zip_bytes(&[("Metadata/big.config", &zeros), ("Metadata/small.config", b"<config/>")]));
        let mut budget = Budget::default();
        assert_eq!(text(&mut zip, "Metadata/small.config", 64, &mut budget).unwrap(), "<config/>");
        assert!(matches!(bytes(&mut zip, "Metadata/big.config", 1 << 20, &mut budget), Err(Error::TooBig(_, _))));
        assert_eq!(bytes(&mut zip, "Metadata/big.config", 4 << 20, &mut budget).unwrap().len(), 4 << 20);
        assert!(matches!(text(&mut zip, "Metadata/missing.config", 64, &mut budget), Err(Error::Missing(_))));
        assert_eq!(budget.left(), MAX_TOTAL - 9 - (4 << 20));
    }

    #[test]
    fn a_lying_size_is_still_cut() {
        // The review's bomb, small: an entry that says 8 bytes and inflates to 4 MB.
        let raw = lie(zip_bytes(&[("Metadata/project_settings.config", &vec![0u8; 4 << 20])]), "Metadata/project_settings.config", 8);
        let mut zip = open(raw);
        let mut budget = Budget::default();
        let got = bytes(&mut zip, "Metadata/project_settings.config", MAX_PART, &mut budget);
        // Refused one byte past the 8 it declares, whatever the limit.
        assert!(matches!(got, Err(Error::Larger(_, 8))), "{got:?}");
        assert_eq!(budget.left(), MAX_TOTAL);
    }

    #[test]
    fn the_buffer_never_grows_past_the_limit() {
        // An entry exactly at the limit: read whole, its buffer no bigger
        // than the limit and the one byte past it.
        let max = (1 << 20) + 12_345;
        let body = vec![3u8; usize::try_from(max).unwrap()];
        let mut zip = open(zip_bytes(&[("a", &body)]));
        let got = bytes(&mut zip, "a", max, &mut Budget::default()).unwrap();
        assert_eq!(got.len() as u64, max);
        assert!(got.capacity() as u64 <= max + 1, "{}", got.capacity());
    }

    #[test]
    fn the_budget_is_shared_by_the_entries() {
        let mb = vec![7u8; 1 << 20];
        let mut zip = open(zip_bytes(&[("a", &mb), ("b", &mb), ("c", &mb)]));
        let mut budget = Budget::new((2 << 20) + 10);
        assert!(index_bytes(&mut zip, 0, MAX_PART, &mut budget).is_ok());
        assert!(index_bytes(&mut zip, 1, MAX_PART, &mut budget).is_ok());
        // Each is under its own limit; the third goes past what is left.
        assert!(matches!(index_bytes(&mut zip, 2, MAX_PART, &mut budget), Err(Error::TooBig(_, 10))));
    }
}
