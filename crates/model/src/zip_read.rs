//! Bounded reads of a 3MF's entries: a file from the web (a MakerWorld
//! link) can declare small sizes and inflate to gigabytes, so no entry is
//! read past a limit (the mesh reader, `sc-3mf`, has its own: 2 GiB a part,
//! 4 GiB in all).

use std::io::{Read, Seek};

use zip::ZipArchive;

/// The most a settings or text entry is read to (`model_settings.config`,
/// `custom_gcode_per_layer.xml`, `layer_config_ranges.xml`…): real ones are
/// kilobytes to a few megabytes.
pub(crate) const MAX_TEXT: u64 = 256 << 20;

/// The most a model part (`3D/3dmodel.model`, `3D/Objects/*.model`) is
/// read to: the mesh reader's own limit per part.
pub(crate) const MAX_MODEL: u64 = 2 << 30;

/// Entry `name`'s bytes, if it is there and not over `max` (as declared,
/// and as inflated).
pub(crate) fn bytes<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str, max: u64) -> Option<Vec<u8>> {
    let entry = zip.by_name(name).ok()?;
    if entry.size() > max {
        return None;
    }
    let mut out = Vec::new();
    entry.take(max + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= max).then_some(out)
}

/// Entry `name` as UTF-8 text, within `max` bytes.
pub(crate) fn text<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str, max: u64) -> Option<String> {
    String::from_utf8(bytes(zip, name, max)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write as _};

    fn zip_of(entries: &[(&str, &[u8])]) -> ZipArchive<Cursor<Vec<u8>>> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in entries {
            w.start_file(*name, options).unwrap();
            w.write_all(body).unwrap();
        }
        ZipArchive::new(Cursor::new(w.finish().unwrap().into_inner())).unwrap()
    }

    #[test]
    fn reads_stop_at_the_limit() {
        // 4 MB of zeros deflate to a few kilobytes.
        let zeros = vec![0u8; 4 << 20];
        let mut zip = zip_of(&[("Metadata/big.config", &zeros), ("Metadata/small.config", b"<config/>")]);
        assert_eq!(text(&mut zip, "Metadata/small.config", 64).as_deref(), Some("<config/>"));
        assert!(bytes(&mut zip, "Metadata/big.config", 1 << 20).is_none());
        assert_eq!(bytes(&mut zip, "Metadata/big.config", 4 << 20).map(|b| b.len()), Some(4 << 20));
        assert!(text(&mut zip, "Metadata/missing.config", 64).is_none());
    }

    #[test]
    fn a_lying_size_is_still_cut() {
        // An entry whose central directory claims 8 bytes but inflates to 1 MB.
        let body = vec![b'a'; 1 << 20];
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        w.start_file("3D/3dmodel.model", options).unwrap();
        w.write_all(&body).unwrap();
        let mut raw = w.finish().unwrap().into_inner();
        // Patch the uncompressed size (offset 24 in the central directory
        // header "PK\x01\x02", and 22 in the local header "PK\x03\x04").
        let declared = 8u32.to_le_bytes();
        for (sig, at) in [(b"PK\x01\x02", 24usize), (b"PK\x03\x04", 22usize)] {
            let pos = raw.windows(4).position(|w| w == sig).unwrap();
            raw[pos + at..pos + at + 4].copy_from_slice(&declared);
        }
        let mut zip = ZipArchive::new(Cursor::new(raw)).unwrap();
        let got = bytes(&mut zip, "3D/3dmodel.model", 1000);
        assert!(got.is_none_or(|b| b.len() <= 1000), "read past the limit");
    }
}
