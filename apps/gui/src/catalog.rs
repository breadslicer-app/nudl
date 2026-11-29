//! The printer, process and filament profiles the pickers offer.
//!
//! The pickers show the profiles the user has used (the A1 0.4 / 0.20mm
//! Standard / PLA Basic set the first time) and "Ver todos…", which lists
//! every compatible profile among Bambu Studio's system profiles nudl
//! carries (`nudl_profile::system`, every vendor's, the same on the desktop
//! and the phone). The printers are the machine presets nudl offers
//! (`nudl_profile::offered_machines`: those whose output matches Bambu
//! Studio's), by vendor, model and nozzle ([`Catalog::machines`]). Choosing
//! one adds it to the used
//! list, saved in `used_profiles.json` of the app's folder (`%APPDATA%\nudl`
//! on the desktop). The user's own Bambu Studio presets
//! (`%APPDATA%\BambuStudio\user\<id>`) and the presets imported into nudl
//! ("Importar perfiles": a preset `.json`, Bambu's `.bbscfg`/`.bbsflmt`
//! bundles or a `.zip`, kept in `crate::platform::presets_dir`) are offered
//! too, from the start.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use nudl_profile::import::ImportReport;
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

/// The user's presets and every profile, by kind (names, sorted).
fn lists(vendor: &VendorDir) -> ([Vec<String>; 3], [Vec<String>; 3]) {
    let mine: [Vec<String>; 3] = KINDS.map(|kind| vendor.user_presets(kind));
    let all: [Vec<String>; 3] = KINDS.map(|kind| {
        let mut names = vendor.system_names(kind);
        names.extend(mine[kind_index(kind)].iter().cloned());
        names.sort();
        names.dedup();
        names
    });
    (mine, all)
}

/// One machine preset of the printer picker.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MachineEntry {
    /// The vendor as shown ("Bambu Lab", "Creality"); the user's presets
    /// are under [`mine`].
    pub(crate) vendor: String,
    /// The printer model (`printer_model`: "Creality Ender-3 V2").
    pub(crate) model: String,
    /// The nozzle as shown ("0.4 mm"), or the preset's name for the user's.
    pub(crate) nozzle: String,
    /// The preset's name.
    pub(crate) name: String,
}

/// The picker's group of the user's own printer presets.
pub(crate) fn mine() -> &'static str {
    crate::i18n::tr("My printers")
}

/// A vendor folder's name as the picker shows it.
fn vendor_label(folder: &str) -> String {
    match folder {
        nudl_profile::system::BBL => "Bambu Lab".to_owned(),
        other => other.to_owned(),
    }
}

impl Catalog {
    pub(crate) fn load() -> Result<Self, ProfileError> {
        let mut vendor = VendorDir::standard();
        if let Some(dir) = crate::platform::presets_dir() {
            vendor = vendor.with_imported(dir);
        }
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
        Ok(Self::with(vendor, used))
    }

    /// The catalog of `vendor`, `used` first.
    fn with(vendor: VendorDir, used: [Vec<String>; 3]) -> Self {
        let (mine, all) = lists(&vendor);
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
        cat
    }

    /// Imports the presets in `file` into nudl's preset folder; those that
    /// fit the current machine join the pickers.
    pub(crate) fn import(&mut self, file: &std::path::Path) -> Result<ImportReport, String> {
        let dir = self.vendor.imported_dir().ok_or(crate::i18n::tr("there is no folder for the profiles"))?.to_path_buf();
        let report = nudl_profile::import::import_file(file, &dir, &self.vendor).map_err(|e| e.to_string())?;
        self.reload();
        Ok(report)
    }

    /// Whether `name` of `kind` was imported into nudl (it can be deleted).
    pub(crate) fn is_imported(&self, kind: Kind, name: &str) -> bool {
        self.vendor.imported_dir().is_some_and(|d| nudl_profile::import::is_imported(d, kind, name))
    }

    /// Deletes the imported preset `name` of `kind`; it leaves the pickers.
    pub(crate) fn delete_imported(&mut self, kind: Kind, name: &str) -> Result<(), String> {
        let dir = self.vendor.imported_dir().ok_or(crate::i18n::tr("there is no folder for the profiles"))?.to_path_buf();
        nudl_profile::import::delete(&dir, kind, name).map_err(|e| e.to_string())?;
        let i = kind_index(kind);
        self.used[i].retain(|n| n != name);
        if self.used[i].is_empty() {
            self.used[i].push(DEFAULTS[i].to_owned());
        }
        self.reload();
        Ok(())
    }

    /// Reads the preset folders again (after an import or a delete).
    fn reload(&mut self) {
        (self.mine, self.all) = lists(&self.vendor);
        self.compat.borrow_mut().clear();
        self.offer_user_presets();
    }

    /// Whether `name` is one of the user's own presets.
    fn is_mine(&self, kind: Kind, name: &str) -> bool {
        self.mine[kind_index(kind)].iter().any(|n| n == name)
    }

    /// Whether the machine `name` (a system profile or a user preset) is one
    /// the pickers offer: a machine preset nudl offers, or a user preset of
    /// one (its system machine, or for a full preset its printer model's).
    fn offered_machine(&self, name: &str) -> bool {
        if self.is_mine(Kind::Machine, name) {
            return nudl_profile::is_offered(&self.system_machine(name));
        }
        nudl_profile::is_offered(name)
    }

    /// The printers the picker offers, by vendor (Bambu Lab first, then by
    /// name, the user's presets last), model and nozzle.
    pub(crate) fn machines(&self) -> Vec<MachineEntry> {
        let bundle = nudl_profile::system::bundled();
        let mut out: Vec<MachineEntry> = nudl_profile::offered_machines()
            .iter()
            .map(|&name| {
                let model = nudl_profile::printer_model_of(name).to_owned();
                let nozzle = name
                    .strip_prefix(model.as_str())
                    .map(|r| r.trim().trim_end_matches("nozzle").trim())
                    .filter(|d| !d.is_empty())
                    .map_or_else(|| name.to_owned(), |d| format!("{d} mm"));
                let vendor = vendor_label(bundle.vendor_of(Kind::Machine, name).unwrap_or_default());
                MachineEntry {
                    vendor,
                    model,
                    nozzle,
                    name: name.to_owned(),
                }
            })
            .collect();
        out.sort_by(|a, b| {
            (a.vendor != "Bambu Lab", &a.vendor, &a.model, &a.nozzle).cmp(&(b.vendor != "Bambu Lab", &b.vendor, &b.model, &b.nozzle))
        });
        for name in &self.mine[0] {
            if self.offered_machine(name) {
                out.push(MachineEntry {
                    vendor: mine().to_owned(),
                    model: nudl_profile::printer_model_of(&self.system_machine(name)).to_owned(),
                    nozzle: name.clone(),
                    name: name.clone(),
                });
            }
        }
        out
    }

    /// The vendor folder of system profile `name` of `kind` (BBL, Creality),
    /// or of a user preset's system profile.
    fn vendor_of(&self, kind: Kind, name: &str) -> Option<String> {
        let base = if kind == Kind::Machine { self.system_machine(name) } else { self.base_name(kind, name)? };
        self.vendor.system_vendor(kind, &base)
    }

    /// The system machine a machine stands for: itself, the system profile a
    /// user preset inherits, or for a full preset with no parent its
    /// printer model's nozzle (`Bambu Lab A1 mini 0.4 nozzle`).
    fn system_machine(&self, machine: &str) -> String {
        if !self.is_mine(Kind::Machine, machine) {
            return machine.to_owned();
        }
        if let Some(base) = self.base_name(Kind::Machine, machine).filter(|b| b != machine) {
            return base;
        }
        let value = |key: &str| {
            self.vendor.inherited_value(Kind::Machine, machine, key).and_then(|v| match v {
                serde_json::Value::Array(a) => a.first().and_then(|x| x.as_str().map(str::to_owned)),
                v => v.as_str().map(str::to_owned),
            })
        };
        match (value("printer_model"), value("nozzle_diameter")) {
            (Some(model), Some(d)) => format!("{model} {d} nozzle"),
            _ => machine.to_owned(),
        }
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
    /// the system profile it inherits (itself when it inherits nothing: a
    /// full preset). `None` when its file cannot be read.
    fn base_name(&self, kind: Kind, name: &str) -> Option<String> {
        if self.is_mine(kind, name) {
            let parent = self.vendor.inherited_value(kind, name, "inherits");
            match parent.as_ref().and_then(|p| p.as_str()) {
                Some(p) if !p.is_empty() => Some(p.to_owned()),
                _ => self.vendor.flatten(kind, name).is_ok().then(|| name.to_owned()),
            }
        } else {
            Some(name.to_owned())
        }
    }

    /// Profiles of `kind` that fit the machine `machine`, filtered by `query`.
    pub(crate) fn browse(&self, kind: Kind, machine: &str, query: &str) -> Vec<String> {
        let i = kind_index(kind);
        let q = query.to_lowercase();
        // A system process or filament comes from the machine's vendor (each
        // vendor lists its own printers): the others are not even read.
        let vendor = self.vendor_of(Kind::Machine, machine);
        let bundle = nudl_profile::system::bundled();
        self.all[i]
            .iter()
            .filter(|n| match kind {
                Kind::Machine => self.offered_machine(n),
                // A user preset is offered when it fits, whatever its name.
                Kind::Process | Kind::Filament => {
                    if self.is_mine(kind, n) {
                        self.base_name(kind, n).is_some()
                    } else {
                        // Bases list no printer: `compatible` leaves them out.
                        bundle.vendor_of(kind, n) == vendor.as_deref()
                    }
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
        let machine = self.system_machine(machine);
        let Some(base) = self.base_name(kind, name) else { return false };
        match self.compatible_printers(kind, name) {
            Some(list) => list.contains(&machine),
            // A user's full preset that lists no printer fits any (Bambu's
            // rule for an empty `compatible_printers`).
            None if self.is_mine(kind, name) && base == name => true,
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
        // What Bambu Studio starts the machine with.
        if let Some((process, filament)) = nudl_profile::default_profiles(&self.vendor, &self.system_machine(machine)) {
            let n = if kind == Kind::Process { process } else { filament };
            if all.contains(&n) {
                return Some(n);
            }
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

    /// The pickers offer exactly the machines nudl offers, by vendor; every
    /// one has processes and filaments that flatten and read, and switching
    /// to another vendor's printer picks Bambu Studio's defaults.
    #[test]
    fn offered_machines_and_their_profiles_load() {
        let cat = Catalog::load().expect("catalog");
        let machines: Vec<String> =
            cat.browse(Kind::Machine, "", "").into_iter().filter(|n| !cat.is_mine(Kind::Machine, n)).collect();
        let mut want: Vec<String> = nudl_profile::offered_machines().iter().map(|s| (*s).to_owned()).collect();
        want.sort();
        assert_eq!(machines, want);
        let entries = cat.machines();
        assert_eq!(entries.first().map(|e| e.vendor.as_str()), Some("Bambu Lab"));
        let a1 = entries.iter().find(|e| e.name == "Bambu Lab A1 0.4 nozzle").expect("A1");
        assert_eq!((a1.model.as_str(), a1.nozzle.as_str()), ("Bambu Lab A1", "0.4 mm"));
        if let Some(other) = entries.iter().find(|e| e.vendor != "Bambu Lab" && e.vendor != mine()) {
            let p = cat.pick_compatible(Kind::Process, &other.name, nudl_profile::bundled::A1_PROCESS);
            let f = cat.pick_compatible(Kind::Filament, &other.name, nudl_profile::bundled::A1_FILAMENT);
            let defaults = nudl_profile::default_profiles(&VendorDir::bundled(), &other.name).expect("defaults");
            assert!(p.is_some() && f.is_some(), "{}", other.name);
            if p.as_deref() != Some(defaults.0.as_str()) {
                // Only the same process for that printer may win over the default.
                assert!(p.as_deref().unwrap_or_default().starts_with("0.20mm Standard"), "{p:?}");
            }
            assert!(cat.compatible(Kind::Filament, f.as_deref().unwrap_or_default(), &other.name));
        }
        let want: Vec<String> = want.into_iter().filter(|m| m.starts_with("Bambu Lab A1")).collect();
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

    /// A preset `.json` and a Bambu `.bbscfg` bundle import into the presets
    /// folder, resolve and show in the pickers of their machine only; a
    /// full preset with no parent fits; delete takes one out.
    #[test]
    fn imported_presets_join_the_pickers() {
        let dir = std::env::temp_dir().join(format!("nudl-catalog-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mini = "Bambu Lab A1 mini 0.4 nozzle";
        let used = DEFAULTS.map(|n| vec![n.to_owned()]);
        let mut cat = Catalog::with(VendorDir::bundled().with_imported(dir.join("presets")), used);

        let json = dir.join("Fino A1M.json");
        std::fs::write(
            &json,
            r#"{"name": "Fino A1M", "from": "User", "inherits": "0.12mm Fine @BBL A1M",
                "print_settings_id": "Fino A1M", "wall_loops": "3", "version": "2.7.1.62"}"#,
        )
        .unwrap();
        let r = cat.import(&json).unwrap();
        assert_eq!(r.count(Kind::Process), 1, "{r:?}");
        assert!(cat.browse(Kind::Process, mini, "Fino").contains(&"Fino A1M".to_owned()));
        assert!(!cat.browse(Kind::Process, DEFAULTS[0], "Fino").contains(&"Fino A1M".to_owned()));
        assert_eq!(cat.profile(Kind::Process, "Fino A1M").unwrap().str("wall_loops"), Some("3"));

        let bundle = dir.join("Mi A1.bbscfg");
        {
            use std::io::Write as _;
            let mut z = zip::ZipWriter::new(std::fs::File::create(&bundle).unwrap());
            let opts = zip::write::SimpleFileOptions::default();
            for (path, body) in [
                ("bundle_structure.json", r#"{"bundle_type": "printer config bundle", "printer_preset_name": "Mi A1"}"#),
                (
                    "printer/Mi A1.json",
                    r#"{"name": "Mi A1", "from": "User", "inherits": "Bambu Lab A1 0.4 nozzle",
                        "printer_settings_id": "Mi A1", "version": "2.7.1.62"}"#,
                ),
                (
                    "filament/Mi PLA.json",
                    r#"{"name": "Mi PLA", "from": "User", "inherits": "Bambu PLA Basic @BBL A1",
                        "filament_settings_id": ["Mi PLA"], "version": "2.7.1.62"}"#,
                ),
                (
                    "process/Todo.json",
                    r#"{"name": "Todo", "from": "User", "print_settings_id": "Todo", "layer_height": "0.2"}"#,
                ),
            ] {
                z.start_file(path, opts).unwrap();
                z.write_all(body.as_bytes()).unwrap();
            }
            z.finish().unwrap();
        }
        let r = cat.import(&bundle).unwrap();
        assert_eq!((r.count(Kind::Machine), r.count(Kind::Process), r.count(Kind::Filament)), (1, 1, 1), "{r:?}");
        assert!(cat.browse(Kind::Machine, "", "").contains(&"Mi A1".to_owned()));
        assert!(cat.browse(Kind::Filament, "Mi A1", "Mi PLA").contains(&"Mi PLA".to_owned()));
        assert!(!cat.browse(Kind::Filament, mini, "Mi PLA").contains(&"Mi PLA".to_owned()));
        // A full process lists no printer: it fits both.
        assert!(cat.browse(Kind::Process, mini, "Todo").contains(&"Todo".to_owned()));
        assert!(cat.browse(Kind::Process, "Mi A1", "Todo").contains(&"Todo".to_owned()));
        // Imported presets that fit the machine in use join its picker.
        assert!(cat.used[2].contains(&"Mi PLA".to_owned()));

        assert!(cat.is_imported(Kind::Filament, "Mi PLA"));
        cat.delete_imported(Kind::Filament, "Mi PLA").unwrap();
        assert!(!cat.browse(Kind::Filament, "Mi A1", "Mi PLA").contains(&"Mi PLA".to_owned()));
        assert!(!cat.used[2].contains(&"Mi PLA".to_owned()));
        let _ = std::fs::remove_dir_all(dir);
    }
}
