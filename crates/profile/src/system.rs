//! Bambu Studio's system profiles, every vendor's, carried inside nudl.
//!
//! `profiles/system.gz` holds every machine model, machine (with its G-code
//! templates), process and filament profile each vendor's index
//! (`BBL.json`, `Creality.json`...) lists, as `scripts/bundle_profiles.py`
//! writes them (its doc has the format). It is unpacked and indexed on first
//! use; each profile is parsed when asked for. Profiles are found by their
//! `name`, as Bambu Studio resolves `inherits` and `include`: within the
//! vendor that has the profile (every vendor has its own `fdm_machine_common`).
//! A name outside any chain goes to the first vendor that has it, BBL first.

use std::collections::HashMap;
use std::io::Read as _;
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use crate::{Kind, ProfileError, RawConfig};

const BUNDLE: &[u8] = include_bytes!("../../../profiles/system.gz");

/// The vendor of Bambu's own printers.
pub const BBL: &str = "BBL";

/// Kinds in the bundle: the 3 profile kinds and the machine models.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Entry {
    Profile(Kind),
    MachineModel,
}

/// One vendor of the bundle.
#[derive(Debug)]
pub struct Vendor {
    /// Its folder's name (`BBL`, `Creality`).
    pub name: String,
    /// Its index's `version`.
    pub version: String,
}

/// The unpacked bundle.
#[derive(Debug)]
pub struct SystemProfiles {
    vendors: Vec<Vendor>,
    text: String,
    index: HashMap<(usize, Entry, String), Range<usize>>,
    /// The vendors having a name, in bundle order (BBL first).
    owners: HashMap<(Entry, String), Vec<usize>>,
    /// Names by kind, in bundle order (vendor by vendor, each in its index's
    /// order; a base name several vendors have comes once).
    names: [Vec<String>; 3],
    /// Machine model names, in bundle order.
    models: Vec<String>,
}

/// The bundled system profiles (unpacked on the first call).
#[must_use]
pub fn bundled() -> &'static SystemProfiles {
    static CELL: OnceLock<SystemProfiles> = OnceLock::new();
    CELL.get_or_init(|| SystemProfiles::parse(BUNDLE).expect("profiles/system.gz is nudl's own, well formed"))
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
        if head != "nudl-profiles 2" {
            return Err(format!("unknown header {head:?}"));
        }
        let mut at = head.len() + 1;
        let mut vendors: Vec<Vendor> = Vec::new();
        let mut index = HashMap::new();
        let mut owners: HashMap<(Entry, String), Vec<usize>> = HashMap::new();
        let mut names: [Vec<String>; 3] = Default::default();
        let mut models = Vec::new();
        while !rest.is_empty() {
            let (line, after) = rest.split_once('\n').ok_or("truncated entry")?;
            let mut parts = line.split('\t');
            let (Some(kind), Some(name), Some(len), None) = (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err(format!("bad entry line {line:?}"));
            };
            if kind == "vendor" {
                vendors.push(Vendor {
                    name: name.to_owned(),
                    version: len.to_owned(),
                });
                at += line.len() + 1;
                rest = after;
                continue;
            }
            let v = vendors.len().checked_sub(1).ok_or("a profile before any vendor")?;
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
            let who = owners.entry((entry, name.to_owned())).or_default();
            if who.is_empty() {
                match entry {
                    Entry::Profile(k) => names[kind_index(k)].push(name.to_owned()),
                    Entry::MachineModel => models.push(name.to_owned()),
                }
            }
            who.push(v);
            index.insert((v, entry, name.to_owned()), start..start + len);
            at = start + len + 1;
            rest = &after[len + 1..];
        }
        Ok(Self {
            vendors,
            text,
            index,
            owners,
            names,
            models,
        })
    }

    /// The version of Bambu's BBL profiles (`BBL.json`'s `version`).
    #[must_use]
    pub fn version(&self) -> &str {
        self.vendors.iter().find(|v| v.name == BBL).map_or("", |v| &v.version)
    }

    /// The vendors, BBL first.
    #[must_use]
    pub fn vendors(&self) -> &[Vendor] {
        &self.vendors
    }

    /// The names of every profile of `kind`, in bundle order (bases and
    /// templates included).
    #[must_use]
    pub fn names(&self, kind: Kind) -> &[String] {
        &self.names[kind_index(kind)]
    }

    /// The machine model names (`printer_model` values), in bundle order.
    #[must_use]
    pub fn machine_models(&self) -> &[String] {
        &self.models
    }

    /// Whether there is a profile `name` of `kind` (in any vendor).
    #[must_use]
    pub fn contains(&self, kind: Kind, name: &str) -> bool {
        self.owners.contains_key(&(Entry::Profile(kind), name.to_owned()))
    }

    /// Whether `vendor` has a profile `name` of `kind`.
    #[must_use]
    pub fn contains_in(&self, vendor: &str, kind: Kind, name: &str) -> bool {
        self.vendor_index(vendor)
            .is_some_and(|v| self.index.contains_key(&(v, Entry::Profile(kind), name.to_owned())))
    }

    /// The vendor a profile `name` of `kind` is looked up in when no chain
    /// says which: the first that has it, BBL first.
    #[must_use]
    pub fn vendor_of(&self, kind: Kind, name: &str) -> Option<&str> {
        self.owner(Entry::Profile(kind), name).map(|v| self.vendors[v].name.as_str())
    }

    /// The vendor of machine model `name`.
    #[must_use]
    pub fn vendor_of_model(&self, name: &str) -> Option<&str> {
        self.owner(Entry::MachineModel, name).map(|v| self.vendors[v].name.as_str())
    }

    fn owner(&self, entry: Entry, name: &str) -> Option<usize> {
        self.owners.get(&(entry, name.to_owned())).and_then(|v| v.first().copied())
    }

    fn vendor_index(&self, vendor: &str) -> Option<usize> {
        self.vendors.iter().position(|v| v.name == vendor)
    }

    fn get(&self, vendor: Option<&str>, entry: Entry, name: &str) -> Option<&str> {
        let v = match vendor {
            Some(v) => self.vendor_index(v)?,
            None => self.owner(entry, name)?,
        };
        let r = self.index.get(&(v, entry, name.to_owned()))?;
        Some(&self.text[r.clone()])
    }

    /// The JSON text of profile `name` of `kind`, as Bambu wrote it
    /// (minified), from `vendor` (else the first vendor having it).
    #[must_use]
    pub fn text_in(&self, vendor: Option<&str>, kind: Kind, name: &str) -> Option<&str> {
        self.get(vendor, Entry::Profile(kind), name)
    }

    /// The JSON text of profile `name` of `kind` (first vendor having it).
    #[must_use]
    pub fn text(&self, kind: Kind, name: &str) -> Option<&str> {
        self.text_in(None, kind, name)
    }

    /// Profile `name` of `kind`, unresolved (its own keys only), from
    /// `vendor` (else the first vendor having it).
    pub fn read_in(&self, vendor: Option<&str>, kind: Kind, name: &str) -> Result<RawConfig, ProfileError> {
        let origin = Path::new("system")
            .join(vendor.or_else(|| self.vendor_of(kind, name)).unwrap_or_default())
            .join(kind.folder())
            .join(name);
        let text = self.text_in(vendor, kind, name).ok_or_else(|| ProfileError::Io {
            path: origin.clone(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "not among Bambu's system profiles"),
        })?;
        RawConfig::from_json_str(text, &origin)
    }

    /// Profile `name` of `kind`, unresolved (first vendor having it).
    pub fn read(&self, kind: Kind, name: &str) -> Result<RawConfig, ProfileError> {
        self.read_in(None, kind, name)
    }

    /// The machine model `name` (`printer_model` of a machine profile, e.g.
    /// "Bambu Lab A1 mini"): bed type limits, model id, default materials.
    #[must_use]
    pub fn machine_model(&self, name: &str) -> Option<RawConfig> {
        let text = self.get(None, Entry::MachineModel, name)?;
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
        assert_eq!(s.vendors()[0].name, BBL);
        assert!(s.vendors().len() >= 12, "{:?}", s.vendors());
        assert!(s.names(Kind::Machine).iter().any(|n| n == "Bambu Lab A1 mini 0.4 nozzle"));
        assert!(s.contains(Kind::Process, "0.20mm Standard @BBL A1M"));
        assert!(s.contains(Kind::Filament, "Bambu Support For PLA/PETG @BBL A1M"));
        let raw = s.read(Kind::Machine, "Bambu Lab A1 mini 0.4 nozzle").unwrap();
        assert_eq!(raw.str("printer_model"), Some("Bambu Lab A1 mini"));
        let model = s.machine_model("Bambu Lab A1 mini").unwrap();
        assert_eq!(model.str("model_id"), Some("N1"));
        assert!(s.read(Kind::Process, "no such profile").is_err());
        // Every vendor has its own base profiles.
        assert_eq!(s.vendor_of(Kind::Machine, "fdm_machine_common"), Some(BBL));
        assert!(s.contains_in("Creality", Kind::Machine, "fdm_machine_common"));
        assert_ne!(
            s.text_in(Some("Creality"), Kind::Machine, "fdm_machine_common"),
            s.text_in(Some(BBL), Kind::Machine, "fdm_machine_common")
        );
        assert_eq!(s.vendor_of(Kind::Machine, "Creality Ender-3 V2 0.4 nozzle"), Some("Creality"));
        assert_eq!(s.vendor_of_model("Creality Ender-3 V2"), Some("Creality"));
    }
}
