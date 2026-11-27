//! The saved printers: `%APPDATA%\nudl\printers.json`.
//!
//! The access codes are stored in plain text, as Bambu Studio stores them in
//! its own config: they only give access from the LAN. The file is the
//! user's; nothing here ever logs or prints a code.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, Pins, Printer};

/// Where the printers are saved: `%APPDATA%\nudl\printers.json` on
/// Windows, `$XDG_CONFIG_HOME/nudl` or `~/.config/nudl` elsewhere.
#[must_use]
pub fn default_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("nudl").join("printers.json")
}

/// The saved printers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrinterStore {
    #[serde(default)]
    pub printers: Vec<Printer>,
}

impl PrinterStore {
    /// Reads `path`; a missing file is an empty store.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or is not valid.
    pub fn load(path: &Path) -> Result<Self, Error> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| Error::Io(std::io::Error::other(format!("{}: {e}", path.display())))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(Error::Io(e)),
        }
    }

    /// Writes `path` (through a temporary file, so a crash never leaves it
    /// half written).
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub fn save(&self, path: &Path) -> Result<(), Error> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_vec_pretty(self).map_err(|e| Error::Io(std::io::Error::other(e)))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// The printer called `key` (name, serial or IP; names ignore case), or
    /// the only one when `key` is `None`.
    #[must_use]
    pub fn find(&self, key: Option<&str>) -> Option<&Printer> {
        match key {
            None if self.printers.len() == 1 => self.printers.first(),
            None => None,
            Some(k) => self
                .printers
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(k) || p.serial == k || p.ip == k),
        }
    }

    /// Adds `printer`, replacing the one with the same serial.
    pub fn upsert(&mut self, printer: Printer) {
        match self.printers.iter_mut().find(|p| p.serial == printer.serial) {
            Some(p) => *p = printer,
            None => self.printers.push(printer),
        }
    }

    /// Records pins seen for `serial`; returns whether anything changed.
    pub fn update_pins(&mut self, serial: &str, seen: &Pins) -> bool {
        let Some(p) = self.printers.iter_mut().find(|p| p.serial == serial) else {
            return false;
        };
        let mut changed = false;
        for (slot, new) in [
            (&mut p.pins.ftps, &seen.ftps),
            (&mut p.pins.mqtt, &seen.mqtt),
            (&mut p.pins.camera, &seen.camera),
        ] {
            if new.is_some() && slot != new {
                slot.clone_from(new);
                changed = true;
            }
        }
        changed
    }

    /// Removes the printer called `key`; returns whether there was one.
    pub fn remove(&mut self, key: &str) -> bool {
        let before = self.printers.len();
        self.printers
            .retain(|p| !(p.name.eq_ignore_ascii_case(key) || p.serial == key || p.ip == key));
        self.printers.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_finds() {
        let dir = std::env::temp_dir().join(format!("nudl-send-store-{}", std::process::id()));
        let path = dir.join("printers.json");
        let mut s = PrinterStore::load(&path).unwrap();
        assert!(s.printers.is_empty());
        s.upsert(Printer::new("Taller", "192.168.1.20", "SN1", "12345678"));
        assert_eq!(s.find(None).unwrap().serial, "SN1");
        let seen = Pins {
            ftps: Some("aa".into()),
            ..Pins::default()
        };
        assert!(s.update_pins("SN1", &seen));
        assert!(!s.update_pins("SN1", &seen));
        s.upsert(Printer::new("Otra", "192.168.1.21", "SN2", "87654321"));
        assert!(s.find(None).is_none());
        assert_eq!(s.find(Some("taller")).unwrap().ip, "192.168.1.20");
        s.save(&path).unwrap();
        let back = PrinterStore::load(&path).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.printers[0].pins.ftps.as_deref(), Some("aa"));
        assert!(s.remove("SN2"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
