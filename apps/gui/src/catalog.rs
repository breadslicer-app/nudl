//! The printer, process and filament profiles the pickers offer.
//!
//! The pickers show the profiles the user has used (the A1 0.4 / 0.20mm
//! Standard / PLA Basic set the first time) and "Ver todos…", which lists
//! every compatible profile among Bambu's system profiles nudl carries
//! (`nudl_profile::system`, the same on the desktop and the phone) for the
//! printers in `nudl_profile::PRINTERS`. Choosing one adds it to the used
//! list, saved in `used_profiles.json` of the app's folder (`%APPDATA%\nudl`
//! on the desktop). The user's own Bambu Studio presets
//! (`%APPDATA%\BambuStudio\user\<id>`) are offered too, from the start.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use nudl_profile::{Kind, ProfileError, RawConfig, VendorDir};

/// `compatible_printers` by profile kind and name.
type CompatCache = HashMap<(usize, String), Option<Vec<String>>>;

pub(crate) const KINDS: [Kind; 3] = [Kind::Machine, Kind::Process, Kind::Filament];

/// The first-time set.
const DEFAULTS: [&str; 3] = [
    nudl_profile::bundled::A1_MACHINE,
    nudl_profile::bundled::A1_PROCESS,
    nudl_profile::bundled::A1_FILAMENT,
];

#[derive(Debug)]
pub(crate) struct Catalog {
    vendor: VendorDir,
    /// `compatible_printers` of the profiles looked at, by kind and name
    /// (`None`: the profile does not say).
    compat: RefCell<CompatCache>,
    /// Every system profile and user preset, by kind (names).
    all: [Vec<String>; 3],
    /// The user's own presets, by kind (names).
    mine: [Vec<String>; 3],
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

/// Whether the system process or filament `name` is made for one of
/// `nudl_profile::PRINTERS` (its `@BBL <tag>` suffix: `@BBL A1` is not
/// `@BBL A1M`).
fn for_supported_printer(name: &str) -> bool {
    let Some((_, after)) = name.rsplit_once("@BBL ") else { return false };
    nudl_profile::PRINTERS
        .iter()
        .any(|p| after.strip_prefix(p.tag).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')))
}

impl Catalog {
    pub(crate) fn load() -> Result<Self, ProfileError> {
        let vendor = VendorDir::standard();
        let mine: [Vec<String>; 3] = KINDS.map(|kind| vendor.user_presets(kind));
        let all: [Vec<String>; 3] = KINDS.map(|kind| {
            let mut names = vendor.system_names(kind);
            names.extend(mine[kind_index(kind)].iter().cloned());
            names.sort();
            names.dedup();
            names
        });
        let mut used = DEFAULTS.map(|n| vec![n.to_owned()]);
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
            vendor,
            compat: RefCell::new(HashMap::new()),
            all,
            mine,
            used,
        };
        // A printer nudl no longer offers (or a profile gone) is not the
        // starting one.
        let machines: Vec<String> = cat.used[0].iter().filter(|n| cat.offered_machine(n)).cloned().collect();
        cat.used[0] = machines;
        if cat.used[0].is_empty() {
            cat.used[0].push(DEFAULTS[0].to_owned());
        }
        cat.offer_user_presets();
        Ok(cat)
    }

    /// Whether `name` is one of the user's own presets.
    fn is_mine(&self, kind: Kind, name: &str) -> bool {
        self.mine[kind_index(kind)].iter().any(|n| n == name)
    }

    /// Whether the machine `name` (a system profile or a user preset) is one
    /// the pickers offer: a nozzle of a printer in `nudl_profile::PRINTERS`.
    fn offered_machine(&self, name: &str) -> bool {
        self.base_name(Kind::Machine, name)
            .is_some_and(|base| base.ends_with(" nozzle") && nudl_profile::printer_of(&base).is_some())
    }

    /// Adds the user's own Bambu Studio presets that fit the current machine
    /// to the pickers (after what was used), so they show without browsing.
    fn offer_user_presets(&mut self) {
        let machine = self.used[0].first().cloned().unwrap_or_default();
        for (i, kind) in KINDS.iter().enumerate() {
            let mine: Vec<String> = self.mine[i]
                .iter()
                .filter(|n| !self.used[i].contains(n) && self.base_name(*kind, n).is_some())
                .cloned()
                .collect();
            for n in mine {
                let fits = match kind {
                    Kind::Machine => self.offered_machine(&n),
                    _ => self.compatible(*kind, &n, &machine),
                };
                if fits {
                    self.used[i].push(n);
                }
            }
        }
    }

    /// The system profile a profile stands for: itself, or for a user preset
    /// the system profile it inherits. `None` when it inherits nothing.
    fn base_name(&self, kind: Kind, name: &str) -> Option<String> {
        if self.is_mine(kind, name) {
            self.vendor
                .inherited_value(kind, name, "inherits")
                .and_then(|p| p.as_str().map(str::to_owned))
                .filter(|p| !p.is_empty())
        } else {
            Some(name.to_owned())
        }
    }

    /// Profiles of `kind` that fit the machine `machine`, filtered by `query`.
    pub(crate) fn browse(&self, kind: Kind, machine: &str, query: &str) -> Vec<String> {
        let i = kind_index(kind);
        let q = query.to_lowercase();
        self.all[i]
            .iter()
            .filter(|n| match kind {
                Kind::Machine => self.offered_machine(n),
                // A user preset is offered when it fits, whatever its name.
                Kind::Process | Kind::Filament => {
                    self.is_mine(kind, n) && self.base_name(kind, n).is_some()
                        || for_supported_printer(n)
                }
            })
            .filter(|n| (q.is_empty() || n.to_lowercase().contains(&q)) && self.compatible(kind, n, machine))
            .cloned()
            .collect()
    }

    /// The `compatible_printers` a profile lists: the leaf file's (which
    /// Bambu writes it in); a user preset keeps its system profile's.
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
        let found = if self.is_mine(kind, name) {
            self.vendor.inherited_value(kind, name, "compatible_printers").as_ref().and_then(list)
        } else {
            self.vendor
                .system_profile(kind, name)
                .ok()
                .and_then(|raw| raw.get("compatible_printers").and_then(list))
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
            None => nudl_profile::compat_suffix(&machine).is_some_and(|s| base.ends_with(&s)),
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
        self.vendor.flatten(kind, name)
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_picks_the_printer() {
        assert!(for_supported_printer("0.20mm Standard @BBL A1"));
        assert!(for_supported_printer("0.20mm Standard @BBL A1M"));
        assert!(for_supported_printer("0.18mm Fine @BBL A1M 0.6 nozzle"));
        assert!(!for_supported_printer("0.20mm Standard @BBL P1P"));
        assert!(!for_supported_printer("0.20mm Standard @BBL A1X"));
        assert!(!for_supported_printer("Bambu PLA Basic @base"));
    }

    /// The pickers offer every nozzle of the A1 and the A1 mini, only them,
    /// and each machine's processes and filaments, which flatten and read.
    #[test]
    fn a1_and_a1_mini_profiles_load() {
        let cat = Catalog::load().expect("catalog");
        let machines: Vec<String> =
            cat.browse(Kind::Machine, "", "").into_iter().filter(|n| !cat.is_mine(Kind::Machine, n)).collect();
        let want: Vec<String> = ["Bambu Lab A1", "Bambu Lab A1 mini"]
            .iter()
            .flat_map(|m| ["0.2", "0.4", "0.6", "0.8"].map(|d| format!("{m} {d} nozzle")))
            .collect();
        let mut sorted = want.clone();
        sorted.sort();
        assert_eq!(machines, sorted);
        for machine in &want {
            let processes = cat.browse(Kind::Process, machine, "");
            assert!(processes.len() > 3, "{machine}: {processes:?}");
            let mut set = nudl_profile::ProfileSet {
                machine: cat.profile(Kind::Machine, machine).expect("machine"),
                ..nudl_profile::ProfileSet::default()
            };
            let filaments = cat.browse(Kind::Filament, machine, "PLA Basic");
            assert!(!filaments.is_empty(), "{machine}");
            set.filament = cat.profile(Kind::Filament, &filaments[0]).expect("filament");
            for name in processes.iter().filter(|n| !cat.is_mine(Kind::Process, n)) {
                assert_eq!(name.contains("@BBL A1M"), machine.contains("mini"), "{machine}: {name}");
                set.process = cat.profile(Kind::Process, name).expect("flatten");
                let cfg = nudl_profile::PrintConfig::from_raw(&set.merged(), nudl_profile::BedType::TexturedPei);
                assert!(cfg.is_ok(), "{name}: {cfg:?}");
            }
        }
        let mini = "Bambu Lab A1 mini 0.4 nozzle";
        assert_eq!(
            cat.pick_compatible(Kind::Process, mini, "0.20mm Standard @BBL A1").as_deref(),
            Some("0.20mm Standard @BBL A1M")
        );
        assert_eq!(
            cat.pick_compatible(Kind::Filament, mini, "Bambu PLA Basic @BBL A1").as_deref(),
            Some("Bambu PLA Basic @BBL A1M")
        );
        assert!(!cat.compatible(Kind::Process, "0.20mm Standard @BBL A1", mini));
    }
}
