//! The paired devices: `%APPDATA%\nudl\bridge-peers.json`, user-only.
//!
//! The daemon adds a device when it pairs; `nudl bridge revoke` removes one
//! by editing the file, and the daemon, which watches it, closes that
//! device's connections at once. Only public keys are kept here.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::protocol::DeviceInfo;

/// `bridge-peers.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peers {
    #[serde(default)]
    pub devices: Vec<Device>,
}

/// One paired device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// What the device called itself when it paired.
    pub name: String,
    /// Its iroh endpoint id (hex).
    pub key: String,
    /// UTC, `2026-11-26 14:03:12Z`.
    #[serde(default)]
    pub paired_at: String,
}

impl Device {
    #[must_use]
    pub fn info(&self, connected: bool) -> DeviceInfo {
        DeviceInfo {
            name: self.name.clone(),
            key: self.key.clone(),
            paired_at: self.paired_at.clone(),
            connected,
        }
    }
}

/// Where the paired devices are kept: beside the saved printers.
#[must_use]
pub fn default_path() -> PathBuf {
    crate::nudl_dir().join("bridge-peers.json")
}

impl Peers {
    /// Reads `path`; none when there is no file yet.
    ///
    /// # Errors
    ///
    /// When the file exists but cannot be read.
    pub fn load(path: &Path) -> io::Result<Self> {
        match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Writes `path`, readable by this user only.
    ///
    /// # Errors
    ///
    /// When it cannot be written.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        crate::secret_file::write_private(path, &json)
    }

    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        self.devices.iter().any(|d| d.key.eq_ignore_ascii_case(key))
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.key.eq_ignore_ascii_case(key))
    }

    /// Adds `device`, replacing one with the same key (paired again).
    pub fn add(&mut self, device: Device) {
        self.devices.retain(|d| !d.key.eq_ignore_ascii_case(&device.key));
        self.devices.push(device);
    }

    /// Removes the device named `which` (any case), or whose key is
    /// `which` or starts with it (at least 6 characters).
    ///
    /// # Errors
    ///
    /// When none or several match.
    pub fn remove(&mut self, which: &str) -> Result<Device, String> {
        let w = which.trim();
        let by_name: Vec<usize> = (0..self.devices.len())
            .filter(|&i| self.devices[i].name.eq_ignore_ascii_case(w))
            .collect();
        let by_key: Vec<usize> = (0..self.devices.len())
            .filter(|&i| {
                let k = self.devices[i].key.to_ascii_lowercase();
                w.len() >= 6 && k.starts_with(&w.to_ascii_lowercase())
            })
            .collect();
        let found = if by_name.is_empty() { by_key } else { by_name };
        match found.as_slice() {
            [i] => Ok(self.devices.remove(*i)),
            [] => Err(format!("no paired device {w:?} (nudl bridge devices lists them)")),
            _ => Err(format!("several devices match {w:?}: give more of the key")),
        }
    }
}

/// A device name fit for the file and the log: printable, at most 64
/// characters.
#[must_use]
pub fn clean_name(name: &str) -> String {
    let n: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    let n = n.trim();
    if n.is_empty() { "device".to_owned() } else { n.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, key: &str) -> Device {
        Device {
            name: name.into(),
            key: key.into(),
            paired_at: String::new(),
        }
    }

    #[test]
    fn removes_by_name_or_key_prefix() {
        let mut p = Peers::default();
        p.add(dev("Pixel", "abcdef0123"));
        p.add(dev("Tablet", "abcdef9999"));
        p.add(dev("pixel", "abcdef0123"));
        assert_eq!(p.devices.len(), 2, "same key replaces");
        assert!(p.remove("abcdef").is_err(), "ambiguous");
        assert!(p.remove("abc").is_err(), "too short a prefix");
        assert_eq!(p.remove("ABCDEF99").unwrap().name, "Tablet");
        assert_eq!(p.remove("PIXEL").unwrap().key, "abcdef0123");
        assert!(p.devices.is_empty());
    }

    #[test]
    fn cleans_names() {
        assert_eq!(clean_name("  Pixel\n8 "), "Pixel8");
        assert_eq!(clean_name("\u{7}"), "device");
        assert_eq!(clean_name(&"x".repeat(100)).len(), 64);
    }
}
