//! The printer's SD card over FTPS (#19): list, download, delete. The FTP
//! root is the card (`ftp_folder: "sdcard/"`); the A1 keeps timelapses in
//! `timelapse/` and the packages sent to it at the root.

use crate::ftps::Ftps;
use crate::tls::TlsClient;
use crate::{Error, Printer, USER};

/// A file or folder on the card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SdEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// As the server writes it (`Nov 26 14:03`, `2025`...).
    pub modified: String,
}

/// A logged-in session with the card.
#[derive(Debug)]
pub struct Sd {
    ftp: Ftps,
}

impl Sd {
    /// Logs in (the certificate is checked against the printer's FTPS pin).
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn open(printer: &Printer) -> Result<Self, Error> {
        let ftp = Ftps::login(
            TlsClient::new("ftps", printer.pins.ftps.as_deref()),
            &printer.ip,
            printer.ftps_port(),
            USER,
            &printer.access_code,
            crate::STEP_TIMEOUT,
        )?;
        Ok(Self { ftp })
    }

    /// The fingerprint of the FTPS certificate seen (save it when the
    /// printer had none).
    #[must_use]
    pub fn fingerprint(&self) -> Option<String> {
        self.ftp.fingerprint()
    }

    /// What is in `dir` (`""`: the root), folders first, then by name.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn list(&mut self, dir: &str) -> Result<Vec<SdEntry>, Error> {
        let dir = clean_path(dir)?;
        let mut entries: Vec<SdEntry> = self
            .ftp
            .list(&dir)?
            .iter()
            .filter_map(|l| parse_list_line(l))
            .filter(|e| e.name != "." && e.name != "..")
            .collect();
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
        Ok(entries)
    }

    /// Downloads `path`, a piece at a time into `sink`; returns the size.
    ///
    /// # Errors
    ///
    /// See [`Error`]; what `sink` returns stops it.
    pub fn retrieve(&mut self, path: &str, sink: &mut dyn FnMut(&[u8]) -> std::io::Result<()>) -> Result<u64, Error> {
        let path = clean_path(path)?;
        self.ftp.retrieve(&path, sink)
    }

    /// Deletes `path`.
    ///
    /// # Errors
    ///
    /// See [`Error`].
    pub fn delete(&mut self, path: &str) -> Result<(), Error> {
        let path = clean_path(path)?;
        if path.is_empty() {
            return Err(Error::Ftp {
                code: 0,
                message: "no file given".into(),
            });
        }
        self.ftp.delete(&path)
    }

    /// Says goodbye.
    pub fn close(self) {
        self.ftp.quit();
    }
}

/// A path relative to the card's root: `/` separators, no `..`, no
/// leading `/`, no control characters (a CR/LF would end the FTP command).
fn clean_path(path: &str) -> Result<String, Error> {
    let p = path.replace('\\', "/");
    if p.chars().any(char::is_control) || p.split('/').any(|s| s == "..") {
        return Err(Error::Ftp {
            code: 0,
            message: format!("not a path on the card: {path:?}"),
        });
    }
    Ok(p.trim_matches('/').to_owned())
}

/// One line of a `LIST` answer: Unix (`-rw-r--r-- 1 u g 123 Nov 26 14:03
/// name`) or MS-DOS (`11-26-26  02:03PM  <DIR>  name`) style.
fn parse_list_line(line: &str) -> Option<SdEntry> {
    let first = line.chars().next()?;
    if matches!(first, 'd' | '-' | 'l') {
        // Nine fields; the name is the rest (it may hold spaces).
        let mut rest = line;
        let mut fields = Vec::with_capacity(8);
        for _ in 0..8 {
            rest = rest.trim_start();
            let end = rest.find(char::is_whitespace)?;
            fields.push(&rest[..end]);
            rest = &rest[end..];
        }
        let name = rest.trim_start().to_owned();
        if name.is_empty() {
            return None;
        }
        return Some(SdEntry {
            is_dir: first == 'd',
            size: fields[4].parse().unwrap_or(0),
            modified: format!("{} {} {}", fields[5], fields[6], fields[7]),
            name,
        });
    }
    if first.is_ascii_digit() {
        let mut parts = line.split_whitespace();
        let (date, time, size) = (parts.next()?, parts.next()?, parts.next()?);
        let name: Vec<&str> = parts.collect();
        if name.is_empty() {
            return None;
        }
        let is_dir = size.eq_ignore_ascii_case("<DIR>");
        return Some(SdEntry {
            name: name.join(" "),
            is_dir,
            size: if is_dir { 0 } else { size.parse().unwrap_or(0) },
            modified: format!("{date} {time}"),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_unix_and_dos_listings() {
        let f = parse_list_line("-rw-rw-rw- 1 root root 2843411 Nov 26 14:03 Benchy (2).gcode.3mf").unwrap();
        assert_eq!(
            f,
            SdEntry {
                name: "Benchy (2).gcode.3mf".into(),
                is_dir: false,
                size: 2_843_411,
                modified: "Nov 26 14:03".into()
            }
        );
        let d = parse_list_line("drwxrwxrwx 1 root root 0 Jan  1  2025 timelapse").unwrap();
        assert!(d.is_dir);
        assert_eq!(d.name, "timelapse");
        let w = parse_list_line("11-26-26  02:03PM       <DIR>          cache").unwrap();
        assert!(w.is_dir && w.name == "cache");
        assert!(parse_list_line("total 12").is_none());
    }

    #[test]
    fn paths_stay_on_the_card() {
        assert_eq!(clean_path("/timelapse/").unwrap(), "timelapse");
        assert_eq!(clean_path("a\\b.mp4").unwrap(), "a/b.mp4");
        assert!(clean_path("../x").is_err());
        assert!(clean_path("x\r\nDELE y").is_err());
    }
}
