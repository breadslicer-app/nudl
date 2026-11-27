//! Bambu Studio's BBL system profiles, carried inside nudl.
//!
//! `profiles/bbl-system.gz` holds every machine model, machine (with its
//! G-code templates), process and filament profile Bambu Studio's `BBL.json`
//! lists, as `scripts/bundle_bbl_profiles.py` writes them (its doc has the
//! format). It is unpacked and indexed on first use; each profile is parsed
//! when asked for. Profiles are found by their `name`, as Bambu Studio
//! resolves `inherits` and `include` (a few file names differ from it).

use std::collections::HashMap;
use std::io::Read as _;
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use crate::{Kind, ProfileError, RawConfig};

const BUNDLE: &[u8] = include_bytes!("../../../profiles/bbl-system.gz");

/// Kinds in the bundle: the 3 profile kinds and the machine models.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Entry {
    Profile(Kind),
    MachineModel,
}

/// The unpacked bundle.
#[derive(Debug)]
pub struct SystemProfiles {
    version: String,
    text: String,
    index: HashMap<(Entry, String), Range<usize>>,
    /// Names by kind, in `BBL.json`'s order.
    names: [Vec<String>; 3],
}

/// The bundled system profiles (unpacked on the first call).
#[must_use]
pub fn bundled() -> &'static SystemProfiles {
    static CELL: OnceLock<SystemProfiles> = OnceLock::new();
    CELL.get_or_init(|| SystemProfiles::parse(BUNDLE).expect("profiles/bbl-system.gz is nudl's own, well formed"))
}

fn kind_index(kind: Kind) -> usize {
    match kind {
        Kind::Machine => 0,
        Kind::Process => 1,
        Kind::Filament => 2,
    }
}

impl SystemProfiles {
    fn parse(gz: &[u8]) -> Result<Self, String> {
        let mut text = String::new();
        flate2::read::GzDecoder::new(gz)
            .read_to_string(&mut text)
            .map_err(|e| format!("cannot unpack: {e}"))?;
        let (head, mut rest) = text.split_once('\n').ok_or("empty")?;
        let version = head
            .strip_prefix("nudl-bbl-profiles 1 ")
            .ok_or_else(|| format!("unknown header {head:?}"))?
            .to_owned();
        let mut at = head.len() + 1;
        let mut index = HashMap::new();
        let mut names: [Vec<String>; 3] = Default::default();
        while !rest.is_empty() {
            let (line, after) = rest.split_once('\n').ok_or("truncated entry")?;
            let mut parts = line.split('\t');
            let (Some(kind), Some(name), Some(len), None) = (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err(format!("bad entry line {line:?}"));
            };
            let len: usize = len.parse().map_err(|_| format!("bad length in {line:?}"))?;
            let entry = match kind {
                "machine_model" => Entry::MachineModel,
                "machine" => Entry::Profile(Kind::Machine),
                "process" => Entry::Profile(Kind::Process),
                "filament" => Entry::Profile(Kind::Filament),
                _ => return Err(format!("unknown kind {kind:?}")),
            };
            let start = at + line.len() + 1;
            if after.len() < len + 1 || !after.is_char_boundary(len) {
                return Err(format!("{name}: truncated"));
            }
            if let Entry::Profile(k) = entry {
                names[kind_index(k)].push(name.to_owned());
            }
            index.insert((entry, name.to_owned()), start..start + len);
            at = start + len + 1;
            rest = &after[len + 1..];
        }
        Ok(Self { version, text, index, names })
    }

    /// The version of Bambu's BBL profiles (`BBL.json`'s `version`).
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The names of every profile of `kind`, in `BBL.json`'s order (bases and
    /// templates included).
    #[must_use]
    pub fn names(&self, kind: Kind) -> &[String] {
        &self.names[kind_index(kind)]
    }

    /// Whether there is a profile `name` of `kind`.
    #[must_use]
    pub fn contains(&self, kind: Kind, name: &str) -> bool {
        self.index.contains_key(&(Entry::Profile(kind), name.to_owned()))
    }

    /// The JSON text of profile `name` of `kind`, as Bambu wrote it (minified).
    #[must_use]
    pub fn text(&self, kind: Kind, name: &str) -> Option<&str> {
        self.get(Entry::Profile(kind), name)
    }

    fn get(&self, entry: Entry, name: &str) -> Option<&str> {
        let r = self.index.get(&(entry, name.to_owned()))?;
        Some(&self.text[r.clone()])
    }

    /// Profile `name` of `kind`, unresolved (its own keys only).
    pub fn read(&self, kind: Kind, name: &str) -> Result<RawConfig, ProfileError> {
        let origin = Path::new("bbl-system").join(kind.folder()).join(name);
        let text = self.text(kind, name).ok_or_else(|| ProfileError::Io {
            path: origin.clone(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "not among Bambu's system profiles"),
        })?;
        RawConfig::from_json_str(text, &origin)
    }

    /// The machine model `name` (`printer_model` of a machine profile, e.g.
    /// "Bambu Lab A1 mini"): bed type limits, model id, default materials.
    #[must_use]
    pub fn machine_model(&self, name: &str) -> Option<RawConfig> {
        let text = self.get(Entry::MachineModel, name)?;
        RawConfig::from_json_str(text, Path::new(name)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_indexes_every_kind() {
        let s = bundled();
        assert!(s.version().starts_with("02."), "{}", s.version());
        assert!(s.names(Kind::Machine).iter().any(|n| n == "Bambu Lab A1 mini 0.4 nozzle"));
        assert!(s.contains(Kind::Process, "0.20mm Standard @BBL A1M"));
        assert!(s.contains(Kind::Filament, "Bambu Support For PLA/PETG @BBL A1M"));
        let raw = s.read(Kind::Machine, "Bambu Lab A1 mini 0.4 nozzle").unwrap();
        assert_eq!(raw.str("printer_model"), Some("Bambu Lab A1 mini"));
        let model = s.machine_model("Bambu Lab A1 mini").unwrap();
        assert_eq!(model.str("model_id"), Some("N1"));
        assert!(s.read(Kind::Process, "no such profile").is_err());
    }
}
