//! The printer, process and filament profiles the pickers offer.
//!
//! The pickers show the profiles the user has used (the bundled A1 set the
//! first time) and "Ver todos…", which lists every compatible profile of an
//! installed Bambu Studio. Choosing one adds it to the used list, saved in
//! `used_profiles.json` of the app's folder (`%APPDATA%\nudl` on the
//! desktop). The user's own Bambu Studio presets
//! (`%APPDATA%\BambuStudio\user\<id>`) are offered too, from the start.
//! Android has no Bambu Studio: its catalog is the Bambu system profiles the
//! APK carries (`android::bundled_vendor`), when the build had them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use nudl_profile::{Kind, ProfileError, ProfileSet, RawConfig, VendorDir};

/// `compatible_printers` by profile kind and name.
type CompatCache = HashMap<(usize, String), Option<Vec<String>>>;

pub(crate) const KINDS: [Kind; 3] = [Kind::Machine, Kind::Process, Kind::Filament];

#[derive(Debug)]
pub(crate) struct Catalog {
    bundled: ProfileSet,
    bundled_names: [String; 3],
    vendor: Option<VendorDir>,
    vendor_root: Option<PathBuf>,
    /// `compatible_printers` of the profiles looked at, by kind and name
    /// (`None`: the profile does not say).
    compat: RefCell<CompatCache>,
    /// Every profile of the installed Bambu Studio, by kind (names).
    all: [Vec<String>; 3],
    /// What the user has used, most recent first.
    pub(crate) used: [Vec<String>; 3],
}

fn kind_index(kind: Kind) -> usize {
    match kind {
        Kind::Machine => 0,
        Kind::Process => 1,
        Kind::Filament => 2,
    }
}

fn state_file() -> Option<PathBuf> {
    crate::platform::data_dir().map(|d| d.join("used_profiles.json"))
}

impl Catalog {
    pub(crate) fn load() -> Result<Self, ProfileError> {
        let bundled = nudl_profile::bundled::a1_standard_pla()?;
        let name = |r: &RawConfig| r.str("name").unwrap_or_default().to_owned();
        let bundled_names = [name(&bundled.machine), name(&bundled.process), name(&bundled.filament)];
        #[cfg(not(target_os = "android"))]
        let vendor = VendorDir::installed();
        #[cfg(target_os = "android")]
        let vendor = crate::android::bundled_vendor();
        let vendor_root = vendor.as_ref().map(|v| v.root().to_path_buf());
        let mut all: [Vec<String>; 3] = Default::default();
        if let Some(v) = &vendor {
            for (i, kind) in KINDS.iter().enumerate() {
                if let Ok(dir) = std::fs::read_dir(v.root().join(kind.folder())) {
                    all[i] = dir
                        .filter_map(|e| {
                            let p = e.ok()?.path();
                            if p.extension()?.to_str()? != "json" {
                                return None;
                            }
                            Some(p.file_stem()?.to_str()?.to_owned())
                        })
                        .collect();
                }
                all[i].extend(v.user_presets(*kind));
                all[i].sort();
                all[i].dedup();
            }
        }
        let mut used = bundled_names.clone().map(|n| vec![n]);
        if let Some(text) = state_file().and_then(|p| std::fs::read_to_string(p).ok())
            && let Ok(serde_json::Value::Array(kinds)) = serde_json::from_str(&text)
        {
            for (i, list) in kinds.iter().enumerate().take(3) {
                if let serde_json::Value::Array(names) = list {
                    let names: Vec<String> =
                        names.iter().filter_map(|n| n.as_str().map(str::to_owned)).collect();
                    if !names.is_empty() {
                        used[i] = names;
                    }
                }
            }
        }
        let mut cat = Self {
            bundled,
            bundled_names,
            vendor,
            vendor_root,
            compat: RefCell::new(HashMap::new()),
            all,
            used,
        };
        cat.offer_user_presets();
        Ok(cat)
    }

    /// Adds the user's own Bambu Studio presets that fit the current machine
    /// to the pickers (after what was used), so they show without browsing.
    fn offer_user_presets(&mut self) {
        let Some(v) = &self.vendor else { return };
        let machine = self.used[0].first().cloned().unwrap_or_default();
        for (i, kind) in KINDS.iter().enumerate() {
            let mine: Vec<String> = v
                .user_presets(*kind)
                .into_iter()
                .filter(|n| !self.used[i].contains(n) && self.base_name(*kind, n).is_some())
                .collect();
            for n in mine {
                if self.compatible(*kind, &n, &machine) {
                    self.used[i].push(n);
                }
            }
        }
    }

    /// The system profile a profile stands for: itself, or for a user preset
    /// the system profile it inherits. `None` when it inherits nothing.
    fn base_name(&self, kind: Kind, name: &str) -> Option<String> {
        match &self.vendor {
            Some(v) if v.is_user_preset(kind, name) => v
                .inherited_value(kind, name, "inherits")
                .and_then(|p| p.as_str().map(str::to_owned))
                .filter(|p| !p.is_empty()),
            _ => Some(name.to_owned()),
        }
    }

    /// Profiles of `kind` that fit the machine `machine`, filtered by `query`.
    pub(crate) fn browse(&self, kind: Kind, machine: &str, query: &str) -> Vec<String> {
        let i = kind_index(kind);
        let q = query.to_lowercase();
        let mut out: Vec<String> = Vec::new();
        if !self.all[i].contains(&self.bundled_names[i]) {
            out.push(self.bundled_names[i].clone());
        }
        out.extend(self.all[i].iter().filter(|n| {
            let Some(base) = self.base_name(kind, n) else { return false };
            match kind {
                Kind::Machine => base.starts_with("Bambu Lab A1 ") && base.ends_with("nozzle") && !base.contains("mini"),
                // A user preset is offered when it fits, whatever its name.
                Kind::Process | Kind::Filament => {
                    base != **n || (n.contains("@BBL A1") && !n.contains("@BBL A1M"))
                }
            }
        }).cloned());
        out.retain(|n| (q.is_empty() || n.to_lowercase().contains(&q)) && self.compatible(kind, n, machine));
        out
    }

    /// The `compatible_printers` a profile lists: the bundled profile's own,
    /// or the vendor file's (the leaf file, which Bambu writes it in).
    fn compatible_printers(&self, kind: Kind, name: &str) -> Option<Vec<String>> {
        let i = kind_index(kind);
        let key = (i, name.to_owned());
        if let Some(c) = self.compat.borrow().get(&key) {
            return c.clone();
        }
        let list = |v: &serde_json::Value| {
            v.as_array()
                .map(|a| a.iter().filter_map(|n| n.as_str().map(str::to_owned)).collect::<Vec<_>>())
                .filter(|a| !a.is_empty())
        };
        let found = if name == self.bundled_names[i] {
            let raw = match kind {
                Kind::Machine => &self.bundled.machine,
                Kind::Process => &self.bundled.process,
                Kind::Filament => &self.bundled.filament,
            };
            raw.get("compatible_printers").and_then(list)
        } else if let Some(v) = self.vendor.as_ref().filter(|v| v.is_user_preset(kind, name)) {
            // A user preset keeps the list of the system profile it inherits.
            v.inherited_value(kind, name, "compatible_printers").as_ref().and_then(list)
        } else {
            self.vendor_root
                .as_ref()
                .and_then(|root| std::fs::read_to_string(root.join(kind.folder()).join(format!("{name}.json"))).ok())
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .and_then(|v| list(&v["compatible_printers"]))
        };
        self.compat.borrow_mut().insert(key, found.clone());
        found
    }

    /// Whether the process or filament `name` fits the machine `machine`:
    /// its `compatible_printers`, or the name's suffix when it lists none.
    pub(crate) fn compatible(&self, kind: Kind, name: &str, machine: &str) -> bool {
        if kind == Kind::Machine {
            return true;
        }
        // A user printer preset is compatible with what its system printer is.
        let machine = self.base_name(Kind::Machine, machine).unwrap_or_else(|| machine.to_owned());
        let Some(base) = self.base_name(kind, name) else { return false };
        match self.compatible_printers(kind, name) {
            Some(list) => list.contains(&machine),
            None => base.ends_with(&compat_suffix(&machine)),
        }
    }

    /// A process or filament for the machine `machine` to replace `current`
    /// when it does not fit: the same profile for that nozzle (same name
    /// before the `@`), else the most recently used one that fits, else a
    /// "Standard" process or the first that fits.
    pub(crate) fn pick_compatible(&self, kind: Kind, machine: &str, current: &str) -> Option<String> {
        let i = kind_index(kind);
        let base = |n: &str| n.split(" @").next().unwrap_or(n).trim().to_owned();
        let want = base(current);
        let all = self.browse(kind, machine, "");
        if let Some(n) = all.iter().find(|n| base(n) == want) {
            return Some(n.clone());
        }
        if let Some(n) = self.used[i].iter().find(|n| self.compatible(kind, n, machine)) {
            return Some(n.clone());
        }
        if kind == Kind::Process
            && let Some(n) = all.iter().find(|n| n.contains("Standard"))
        {
            return Some(n.clone());
        }
        all.first().cloned()
    }

    /// The profile `name` of `kind`, flattened.
    pub(crate) fn profile(&self, kind: Kind, name: &str) -> Result<RawConfig, ProfileError> {
        let i = kind_index(kind);
        if name == self.bundled_names[i] {
            return Ok(match kind {
                Kind::Machine => self.bundled.machine.clone(),
                Kind::Process => self.bundled.process.clone(),
                Kind::Filament => self.bundled.filament.clone(),
            });
        }
        match &self.vendor {
            Some(v) => v.flatten(kind, name),
            None => Err(ProfileError::Missing { key: name.to_owned() }),
        }
    }

    /// Moves `name` to the front of the used list of `kind` and saves it.
    pub(crate) fn mark_used(&mut self, kind: Kind, name: &str) {
        let list = &mut self.used[kind_index(kind)];
        list.retain(|n| n != name);
        list.insert(0, name.to_owned());
        list.truncate(12);
        if let Some(path) = state_file() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let v = serde_json::json!(self.used);
            let _ = std::fs::write(path, v.to_string());
        }
    }

    pub(crate) fn has_vendor(&self) -> bool {
        self.vendor.is_some()
    }
}

/// The suffix Bambu gives process and filament profiles for a machine:
/// `@BBL A1` for the 0.4 nozzle, `@BBL A1 0.6 nozzle` for the others.
fn compat_suffix(machine: &str) -> String {
    let nozzle = machine
        .trim_start_matches("Bambu Lab A1 ")
        .trim_end_matches(" nozzle")
        .trim();
    if nozzle == "0.4" || nozzle.is_empty() {
        "@BBL A1".to_owned()
    } else {
        format!("@BBL A1 {nozzle} nozzle")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_follows_the_nozzle() {
        assert_eq!(compat_suffix("Bambu Lab A1 0.4 nozzle"), "@BBL A1");
        assert_eq!(compat_suffix("Bambu Lab A1 0.6 nozzle"), "@BBL A1 0.6 nozzle");
    }

    /// With Bambu Studio installed, every process offered for the A1 0.4
    /// flattens and reads into a print configuration.
    #[test]
    fn installed_profiles_load() {
        let Ok(cat) = Catalog::load() else { return };
        if !cat.has_vendor() {
            return;
        }
        let machine = "Bambu Lab A1 0.4 nozzle";
        let processes = cat.browse(Kind::Process, machine, "");
        assert!(processes.len() > 3, "{processes:?}");
        for name in processes {
            let mut set = nudl_profile::bundled::a1_standard_pla().expect("bundled");
            set.process = cat.profile(Kind::Process, &name).expect("flatten");
            let cfg = nudl_profile::PrintConfig::from_raw(&set.merged(), nudl_profile::BedType::TexturedPei);
            assert!(cfg.is_ok(), "{name}: {cfg:?}");
        }
        let filaments = cat.browse(Kind::Filament, machine, "PLA");
        assert!(!filaments.is_empty());
        for name in filaments.iter().take(10) {
            assert!(cat.profile(Kind::Filament, name).is_ok(), "{name}");
        }
    }
}
