//! Handing a print to Bambu Connect, Bambu's own sender, for printers that
//! are not in Developer Mode (cloud or LAN, with Bambu's authorization).
//!
//! Bambu documents one entry point for third-party software
//! (<https://wiki.bambulab.com/en/software/third-party-integration>): the URL
//! `bambu-connect://import-file?path=<file>&name=<name>&version=1.0.0`, with
//! `path` and `name` encoded as JavaScript's `encodeURIComponent`. Opening it
//! starts Bambu Connect with the file loaded; the user picks the printer and
//! the plate and presses Print there. There is no headless mode. Connect
//! reads the file from disk, so the file must still exist when the user
//! presses Print: [`stage`] keeps a copy where nothing else deletes it.
//! Printers in Developer Mode can't use Bambu Connect.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where to download Bambu Connect.
pub const DOWNLOAD_URL: &str = "https://wiki.bambulab.com/en/software/bambu-connect";

/// The `bambu-connect://` URL that opens `path` in Bambu Connect, shown as
/// `name`.
#[must_use]
pub fn url(path: &Path, name: &str) -> String {
    format!(
        "bambu-connect://import-file?path={}&name={}&version=1.0.0",
        encode_uri_component(&path.to_string_lossy()),
        encode_uri_component(name)
    )
}

/// Percent-encodes as JavaScript's `encodeURIComponent`: everything but
/// `A-Z a-z 0-9 - _ . ! ~ * ' ( )`, as UTF-8 bytes.
#[must_use]
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Whether Bambu Connect is installed: something handles `bambu-connect://`.
/// Windows only; elsewhere it is assumed installed and [`open`] says
/// otherwise when it fails.
#[must_use]
pub fn is_installed() -> bool {
    if cfg!(windows) {
        Command::new("reg")
            .args(["query", r"HKCR\bambu-connect", "/ve"])
            .output()
            .is_ok_and(|o| o.status.success())
    } else {
        true
    }
}

/// Copies `bytes` to where Connect can read it later:
/// `%LOCALAPPDATA%\nudl\connect\<file_name>` (or the system temp folder),
/// replacing an earlier file of the same name. Returns the path.
pub fn stage(bytes: &[u8], file_name: &str) -> io::Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    let dir = base.join("nudl").join("connect");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(file_name);
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// Opens `path` (absolute) in Bambu Connect, shown as `name`. Returns when
/// the URL is handed to the system, not when the print starts.
pub fn open(path: &Path, name: &str) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    let url = url(&path, name);
    let status = if cfg!(windows) {
        // Hands the URL to its registered handler; `start` would need cmd's
        // quoting rules for `&`.
        Command::new("rundll32").args(["url.dll,FileProtocolHandler", &url]).status()?
    } else if cfg!(target_os = "macos") {
        Command::new("open").arg(&url).status()?
    } else {
        Command::new("xdg-open").arg(&url).status()?
    };
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("could not open Bambu Connect: is it installed?"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_encode_uri_component() {
        assert_eq!(encode_uri_component("/tmp/cube.gcode.3mf"), "%2Ftmp%2Fcube.gcode.3mf");
        assert_eq!(encode_uri_component(r"C:\a b\ñ.3mf"), "C%3A%5Ca%20b%5C%C3%B1.3mf");
        assert_eq!(encode_uri_component("a-_.!~*'()z&="), "a-_.!~*'()z%26%3D");
    }

    #[test]
    fn url_matches_bambus_example() {
        assert_eq!(
            url(Path::new("/tmp/cube.gcode.3mf"), "Cube"),
            "bambu-connect://import-file?path=%2Ftmp%2Fcube.gcode.3mf&name=Cube&version=1.0.0"
        );
    }
}
