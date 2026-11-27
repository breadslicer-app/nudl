//! Printer, process and filament profiles.
//!
//! nudl reads Bambu Studio's profile JSON as is. A Bambu profile is a flat
//! map of option name to value (a string, or an array of strings with one entry
//! per extruder or per filament) and may `inherits` another profile of the same
//! kind and `include` template files. [`flatten`] resolves both into one
//! [`RawConfig`]; [`RawConfig::merge`] lays the machine, process and filament
//! on top of each other, and [`PrintConfig::from_raw`] reads the options the
//! engine uses into typed fields.
//!
//! The raw map is kept next to the typed config because the start and end
//! G-code templates can reference any option by name.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::Value;

pub mod flush;
pub mod import;
mod regions;
pub mod system;
mod slots;
mod walls;

pub use regions::{REGION_KEYS, is_region_key};
pub use slots::{MAX_SLOTS, Slot};
pub use walls::WallSequence;

/// Kind of a Bambu profile, which is also its sub-folder in the vendor folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Machine,
    Process,
    Filament,
}

impl Kind {
    #[must_use]
    pub fn folder(self) -> &'static str {
        match self {
            Kind::Machine => "machine",
            Kind::Process => "process",
            Kind::Filament => "filament",
        }
    }
}

/// Why a profile could not be loaded.
#[derive(Debug)]
pub enum ProfileError {
    Io { path: PathBuf, source: std::io::Error },
    Json { path: PathBuf, source: serde_json::Error },
    NotAnObject { path: PathBuf },
    InheritanceCycle { name: String },
    Missing { key: String },
    Invalid { key: String, value: String },
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::Json { path, source } => write!(f, "{} is not valid JSON: {source}", path.display()),
            Self::NotAnObject { path } => write!(f, "{} is not a JSON object", path.display()),
            Self::InheritanceCycle { name } => write!(f, "profile {name:?} inherits itself"),
            Self::Missing { key } => write!(f, "the profile has no option {key:?}"),
            Self::Invalid { key, value } => write!(f, "option {key:?} has an invalid value {value:?}"),
        }
    }
}

impl std::error::Error for ProfileError {}

/// Keys that describe a profile file rather than a print option; they are
/// not inherited.
const META_KEYS: &[&str] = &["inherits", "include", "instantiation", "setting_id", "from", "type"];

/// A flat map of option name to value, as Bambu Studio stores it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawConfig {
    map: BTreeMap<String, Value>,
}

impl RawConfig {
    /// Parses one profile document (no inheritance resolved).
    pub fn from_json_str(text: &str, origin: &Path) -> Result<Self, ProfileError> {
        let v: Value = serde_json::from_str(text).map_err(|source| ProfileError::Json {
            path: origin.to_path_buf(),
            source,
        })?;
        match v {
            Value::Object(obj) => Ok(Self {
                map: obj.into_iter().collect(),
            }),
            _ => Err(ProfileError::NotAnObject {
                path: origin.to_path_buf(),
            }),
        }
    }

    /// Reads one profile file (no inheritance resolved).
    pub fn read(path: &Path) -> Result<Self, ProfileError> {
        let text = std::fs::read_to_string(path).map_err(|source| ProfileError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_json_str(&text, path)
    }

    /// Writes the map as pretty JSON.
    pub fn write(&self, path: &Path) -> Result<(), ProfileError> {
        let obj: serde_json::Map<String, Value> =
            self.map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let text = serde_json::to_string_pretty(&Value::Object(obj)).unwrap_or_default();
        std::fs::write(path, text).map_err(|source| ProfileError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Lays `other` on top of `self`: keys in `other` win.
    pub fn merge(&mut self, other: &RawConfig) {
        for (k, v) in &other.map {
            self.map.insert(k.clone(), v.clone());
        }
    }

    pub fn set(&mut self, key: &str, value: Value) {
        self.map.insert(key.to_owned(), value);
    }

    /// Sets `key` from a user's text (`--set key=value`, the GUI's
    /// overrides), the way Bambu's command line reads it: for an array option
    /// (one entry per extruder or filament) `"a,b"` gives one entry per
    /// comma-separated value, and a single value fills every entry; other
    /// options take the text as is.
    pub fn set_text(&mut self, key: &str, text: &str) {
        let new = match self.map.get(key) {
            Some(Value::Array(a)) => {
                let parts: Vec<&str> = text.split(',').map(str::trim).collect();
                if parts.len() > 1 {
                    Value::Array(parts.into_iter().map(|p| Value::String(p.to_owned())).collect())
                } else {
                    Value::Array(vec![Value::String(text.trim().to_owned()); a.len().max(1)])
                }
            }
            _ => Value::String(text.to_owned()),
        };
        self.map.insert(key.to_owned(), new);
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.map.get(key)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.map.iter()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// The value as a string; for arrays, the first entry (extruder 0).
    #[must_use]
    pub fn str(&self, key: &str) -> Option<&str> {
        match self.map.get(key)? {
            Value::String(s) => Some(s),
            Value::Array(a) => a.first()?.as_str(),
            _ => None,
        }
    }

    fn require_str(&self, key: &str) -> Result<&str, ProfileError> {
        self.str(key).ok_or_else(|| ProfileError::Missing { key: key.to_owned() })
    }

    /// A number. Accepts `"0.2"`, `["0.2"]` and percentages (`"15%"` reads as 15).
    pub fn f64(&self, key: &str) -> Result<f64, ProfileError> {
        let s = self.require_str(key)?;
        parse_number(s).ok_or_else(|| ProfileError::Invalid {
            key: key.to_owned(),
            value: s.to_owned(),
        })
    }

    /// A number, or `default` when the option is absent or `nil`.
    #[must_use]
    pub fn f64_or(&self, key: &str, default: f64) -> f64 {
        self.str(key).and_then(parse_number).unwrap_or(default)
    }

    /// A percentage of `base`: `"50%"` reads as `base / 2`, a plain number as is.
    #[must_use]
    pub fn f64_or_percent_of(&self, key: &str, base: f64, default: f64) -> f64 {
        match self.str(key) {
            Some(s) if s.trim_end().ends_with('%') => {
                parse_number(s).map_or(default, |p| base * p / 100.0)
            }
            Some(s) => parse_number(s).unwrap_or(default),
            None => default,
        }
    }

    /// A boolean stored as `"1"`/`"0"` or `"true"`/`"false"`.
    #[must_use]
    pub fn bool_or(&self, key: &str, default: bool) -> bool {
        match self.str(key) {
            Some("1" | "true") => true,
            Some("0" | "false") => false,
            _ => default,
        }
    }

    /// A `WxH` point list such as `printable_area` (`["0x0", "256x0", ...]`).
    #[must_use]
    pub fn points(&self, key: &str) -> Vec<(f64, f64)> {
        let Some(Value::Array(a)) = self.map.get(key) else {
            return Vec::new();
        };
        a.iter()
            .filter_map(|v| {
                let (x, y) = v.as_str()?.split_once('x')?;
                Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
            })
            .collect()
    }
}

fn parse_number(s: &str) -> Option<f64> {
    let t = s.trim().trim_end_matches('%').trim();
    if t.is_empty() || t == "nil" {
        return None;
    }
    t.parse().ok()
}

/// Where the system profiles come from.
#[derive(Clone, Debug)]
enum System {
    /// A vendor folder (`machine`, `process`, `filament` sub-folders).
    Dir(PathBuf),
    /// nudl's bundled BBL profiles ([`system::bundled`]); `fallback`, an
    /// installed Bambu Studio's folder, is read for names the bundle lacks
    /// (a user preset made with a newer Bambu Studio).
    Bundled { fallback: Option<PathBuf> },
}

/// Bambu Studio's system profiles (a vendor folder such as
/// `%APPDATA%\BambuStudio\system\BBL`, or nudl's bundled copy), and
/// optionally the user's own presets on top ([`VendorDir::with_user`]).
#[derive(Clone, Debug)]
pub struct VendorDir {
    system: System,
    /// nudl's own folder of imported presets ([`import`]), looked at first.
    imported: Option<PathBuf>,
    /// User preset folders (`%APPDATA%\BambuStudio\user\<id>`), looked at
    /// before the system profiles.
    user: Vec<PathBuf>,
}

impl VendorDir {
    /// The system profiles of the vendor folder `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            system: System::Dir(root.into()),
            imported: None,
            user: Vec::new(),
        }
    }

    /// nudl's bundled BBL system profiles alone.
    #[must_use]
    pub fn bundled() -> Self {
        Self {
            system: System::Bundled { fallback: None },
            imported: None,
            user: Vec::new(),
        }
    }

    /// What nudl slices with: the bundled BBL system profiles (the same on
    /// every PC and the phone, whatever Bambu Studio is installed), plus the
    /// presets imported into nudl (`%APPDATA%\nudl\presets`, [`import`])
    /// and the user's own Bambu Studio presets when Bambu Studio is
    /// installed, in that order. A system profile the bundle lacks is read
    /// from the installed Bambu Studio.
    #[must_use]
    pub fn standard() -> Self {
        let base = std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("BambuStudio"));
        let fallback = base
            .as_ref()
            .map(|b| b.join("system").join("BBL"))
            .filter(|r| r.join("machine").is_dir());
        let user = base.map(|b| bambu_user_dirs(&b.join("user"))).unwrap_or_default();
        Self {
            system: System::Bundled { fallback },
            imported: import::default_dir(),
            user,
        }
    }

    /// Also finds the user presets in `dirs` (each with `machine`,
    /// `process` and `filament` folders, as Bambu Studio keeps them). A user
    /// preset `inherits` a system profile by name, as in Bambu Studio.
    #[must_use]
    pub fn with_user(mut self, dirs: Vec<PathBuf>) -> Self {
        self.user = dirs;
        self
    }

    /// Also finds the presets imported into `dir` ([`import`]), before the
    /// other user presets.
    #[must_use]
    pub fn with_imported(mut self, dir: PathBuf) -> Self {
        self.imported = Some(dir);
        self
    }

    /// nudl's folder of imported presets, when there is one.
    #[must_use]
    pub fn imported_dir(&self) -> Option<&Path> {
        self.imported.as_deref()
    }

    /// The installed Bambu Studio's system profiles
    /// (`%APPDATA%\BambuStudio\system\BBL`), with the user's presets.
    #[must_use]
    pub fn installed() -> Option<Self> {
        let base = PathBuf::from(std::env::var_os("APPDATA")?).join("BambuStudio");
        let root = base.join("system").join("BBL");
        root.join("machine")
            .is_dir()
            .then(|| Self::new(root).with_user(bambu_user_dirs(&base.join("user"))))
    }

    /// The vendor folder, when the system profiles are one (not the bundle).
    #[must_use]
    pub fn root(&self) -> Option<&Path> {
        match &self.system {
            System::Dir(root) => Some(root),
            System::Bundled { .. } => None,
        }
    }

    /// The names of the system profiles of `kind` (bases and templates
    /// included), sorted.
    #[must_use]
    pub fn system_names(&self, kind: Kind) -> Vec<String> {
        let mut out: Vec<String> = match &self.system {
            System::Bundled { .. } => system::bundled().names(kind).to_vec(),
            System::Dir(root) => json_stems(&root.join(kind.folder())),
        };
        out.sort();
        out.dedup();
        out
    }

    /// System profile `name` of `kind`, unresolved (its own keys only).
    pub fn system_profile(&self, kind: Kind, name: &str) -> Result<RawConfig, ProfileError> {
        match &self.system {
            System::Dir(root) => RawConfig::read(&root.join(kind.folder()).join(format!("{name}.json"))),
            System::Bundled { fallback } => {
                let bundle = system::bundled();
                match fallback {
                    Some(root) if !bundle.contains(kind, name) => {
                        RawConfig::read(&root.join(kind.folder()).join(format!("{name}.json")))
                    }
                    _ => bundle.read(kind, name),
                }
            }
        }
    }

    /// Profile `name` of `kind` as written (a user preset when `user_ok` and
    /// there is one, else the system profile).
    fn own(&self, kind: Kind, name: &str, user_ok: bool) -> Result<RawConfig, ProfileError> {
        match self.user_file(kind, name).filter(|_| user_ok) {
            Some(path) => RawConfig::read(&path),
            None => self.system_profile(kind, name),
        }
    }

    fn user_file(&self, kind: Kind, name: &str) -> Option<PathBuf> {
        self.imported
            .iter()
            .chain(&self.user)
            .map(|d| d.join(kind.folder()).join(format!("{name}.json")))
            .find(|p| p.is_file())
    }

    /// The user presets of `kind`, by name, sorted.
    #[must_use]
    pub fn user_presets(&self, kind: Kind) -> Vec<String> {
        let mut out: Vec<String> =
            self.imported.iter().chain(&self.user).flat_map(|d| json_stems(&d.join(kind.folder()))).collect();
        out.sort();
        out.dedup();
        out
    }

    /// Whether `name` is one of the user's presets.
    #[must_use]
    pub fn is_user_preset(&self, kind: Kind, name: &str) -> bool {
        self.user_file(kind, name).is_some()
    }

    /// The first value of `key` along `name`'s `inherits` chain, as written
    /// in the files (not flattened): the leaf's, else its parent's, etc.
    #[must_use]
    pub fn inherited_value(&self, kind: Kind, name: &str, key: &str) -> Option<Value> {
        let mut name = name.to_owned();
        let mut user_ok = true;
        for _ in 0..32 {
            let raw = self.own(kind, &name, user_ok).ok()?;
            if let Some(v) = raw.get(key) {
                return Some(v.clone());
            }
            name = raw.str("inherits").filter(|p| !p.is_empty())?.to_owned();
            // A user preset inherits a system profile, never another preset.
            user_ok = false;
        }
        None
    }

    /// Loads profile `name` of `kind` with its `inherits` chain and `include`
    /// files resolved. The result keeps `name` and drops the file metadata.
    pub fn flatten(&self, kind: Kind, name: &str) -> Result<RawConfig, ProfileError> {
        self.flatten_inner(kind, name, 0, true)
    }

    /// `user_ok`: whether `name` may be a user preset. Only the leaf can be:
    /// a user preset inherits a system profile, as in Bambu Studio, and the
    /// system profiles inherit system profiles.
    fn flatten_inner(&self, kind: Kind, name: &str, depth: u32, user_ok: bool) -> Result<RawConfig, ProfileError> {
        if depth > 32 {
            return Err(ProfileError::InheritanceCycle { name: name.to_owned() });
        }
        let own = self.own(kind, name, user_ok)?;
        let mut out = match own.str("inherits") {
            Some(parent) if !parent.is_empty() => self.flatten_inner(kind, parent, depth + 1, false)?,
            _ => RawConfig::default(),
        };
        if let Some(Value::Array(includes)) = own.get("include") {
            for inc in includes.iter().filter_map(Value::as_str) {
                let mut part = self.system_profile(kind, inc)?;
                part.map.remove("name");
                out.merge(&part);
            }
        }
        out.merge(&own);
        for k in META_KEYS {
            out.map.remove(*k);
        }
        Ok(out)
    }
}

/// The stems of the `.json` files in `dir` (none when it cannot be read).
fn json_stems(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.filter_map(|e| {
        let p = e.ok()?.path();
        if p.extension()? != "json" {
            return None;
        }
        p.file_stem()?.to_str().map(str::to_owned)
    })
    .collect()
}

/// Bambu Studio's folder of user presets, `%APPDATA%/BambuStudio/user`
/// (empty when `APPDATA` is not set: nothing is found there).
#[must_use]
pub fn bambu_user_root() -> PathBuf {
    std::env::var_os("APPDATA").map_or_else(PathBuf::new, |d| PathBuf::from(d).join("BambuStudio").join("user"))
}

/// The user preset folders under Bambu Studio's `user` folder (one per
/// account id, or `default` when signed out), most recently changed first.
#[must_use]
pub fn bambu_user_dirs(user_root: &Path) -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir(user_root) else { return Vec::new() };
    let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = dir
        .filter_map(|e| {
            let p = e.ok()?.path();
            let newest = ["machine", "process", "filament"]
                .iter()
                .filter_map(|k| std::fs::metadata(p.join(k)).and_then(|m| m.modified()).ok())
                .max()?;
            Some((newest, p))
        })
        .collect();
    dirs.sort_by_key(|a| std::cmp::Reverse(a.0));
    dirs.into_iter().map(|(_, p)| p).collect()
}

/// Loads machine, process and filament by name from `vendor` and merges them
/// (machine, then process, then filament on top).
pub fn load_bambu_set(
    vendor: &VendorDir,
    machine: &str,
    process: &str,
    filament: &str,
) -> Result<ProfileSet, ProfileError> {
    Ok(ProfileSet {
        machine: vendor.flatten(Kind::Machine, machine)?,
        process: vendor.flatten(Kind::Process, process)?,
        filament: vendor.flatten(Kind::Filament, filament)?,
    })
}

/// The 3 flattened profiles of a print.
#[derive(Clone, Debug, Default)]
pub struct ProfileSet {
    pub machine: RawConfig,
    pub process: RawConfig,
    pub filament: RawConfig,
}

impl ProfileSet {
    /// Reads `machine.json`, `process.json` and `filament.json` (already
    /// flattened) from `dir`.
    pub fn read_dir(dir: &Path) -> Result<Self, ProfileError> {
        Ok(Self {
            machine: RawConfig::read(&dir.join("machine.json"))?,
            process: RawConfig::read(&dir.join("process.json"))?,
            filament: RawConfig::read(&dir.join("filament.json"))?,
        })
    }

    /// Writes the 3 flattened profiles to `dir`.
    pub fn write_dir(&self, dir: &Path) -> Result<(), ProfileError> {
        self.machine.write(&dir.join("machine.json"))?;
        self.process.write(&dir.join("process.json"))?;
        self.filament.write(&dir.join("filament.json"))
    }

    /// Machine, then process, then filament, merged into one map. The names
    /// of the 3 profiles are kept as `printer_settings_id`,
    /// `print_settings_id` and `filament_settings_id`, as Bambu Studio does.
    #[must_use]
    pub fn merged(&self) -> RawConfig {
        let mut out = self.machine.clone();
        out.merge(&self.process);
        out.merge(&self.filament);
        for (key, src) in [
            ("printer_settings_id", &self.machine),
            ("print_settings_id", &self.process),
            ("filament_settings_id", &self.filament),
        ] {
            if let Some(name) = src.str("name") {
                out.set(key, Value::String(name.to_owned()));
            }
        }
        out
    }
}

/// Build plate types of the A1 family, with the option prefix of their bed
/// temperature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BedType {
    #[default]
    TexturedPei,
    SmoothPei,
    CoolPlate,
    EngineeringPlate,
}

impl BedType {
    /// The name Bambu Studio uses for `curr_bed_type`.
    #[must_use]
    pub fn bambu_name(self) -> &'static str {
        match self {
            BedType::TexturedPei => "Textured PEI Plate",
            BedType::SmoothPei => "High Temp Plate",
            BedType::CoolPlate => "Cool Plate",
            BedType::EngineeringPlate => "Engineering Plate",
        }
    }

    /// Every plate, in the pickers' order.
    pub const ALL: [BedType; 4] = [
        BedType::TexturedPei,
        BedType::SmoothPei,
        BedType::CoolPlate,
        BedType::EngineeringPlate,
    ];

    /// The plates the printer of machine profile `machine` takes: all but
    /// its model's `not_support_bed_type` (the A1 mini: no Cool Plate or
    /// Engineering Plate). All when the model is not among the bundled ones.
    #[must_use]
    pub fn supported_by(machine: &RawConfig) -> Vec<BedType> {
        let not = machine
            .str("printer_model")
            .and_then(|m| system::bundled().machine_model(m))
            .and_then(|m| m.str("not_support_bed_type").map(str::to_owned))
            .unwrap_or_default();
        let not: Vec<&str> = not.split(';').map(str::trim).collect();
        Self::ALL.into_iter().filter(|b| !not.contains(&b.bambu_name())).collect()
    }

    fn temp_key(self) -> &'static str {
        match self {
            BedType::TexturedPei => "textured_plate_temp",
            BedType::SmoothPei => "hot_plate_temp",
            BedType::CoolPlate => "cool_plate_temp",
            BedType::EngineeringPlate => "eng_plate_temp",
        }
    }
}

/// A length that is either absolute or a percentage of some base length
/// (Bambu's "float or percent" options).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MmOrPercent {
    Mm(f64),
    Percent(f64),
}

impl MmOrPercent {
    /// `"20"` or `"400%"`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim();
        if let Some(p) = t.strip_suffix('%') {
            p.trim().parse().ok().map(Self::Percent)
        } else {
            t.parse().ok().map(Self::Mm)
        }
    }

    /// The length in mm, with percentages taken of `base` mm.
    #[must_use]
    pub fn resolve(self, base: f64) -> f64 {
        match self {
            Self::Mm(v) => v,
            Self::Percent(p) => base * p / 100.0,
        }
    }
}

/// Per-feature speed (mm/s) and acceleration (mm/s², 0 = machine default).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub speed: f64,
    pub accel: f64,
}

/// The options the engine and the G-code writer use, typed. Lengths in mm,
/// speeds in mm/s, temperatures in °C, fan in percent.
#[derive(Clone, Debug, PartialEq)]
pub struct PrintConfig {
    // Machine.
    pub bed_shape: Vec<(f64, f64)>,
    pub printable_height: f64,
    pub nozzle_diameter: f64,
    pub retraction_length: f64,
    pub retraction_speed: f64,
    pub deretraction_speed: f64,
    pub retraction_minimum_travel: f64,
    pub retract_when_changing_layer: bool,
    pub wipe: bool,
    pub wipe_distance: f64,
    pub z_hop: f64,
    pub max_accel_xy: f64,
    pub max_speed_z: f64,
    pub max_accel_z: f64,

    // Process: layers and shells.
    pub layer_height: f64,
    pub first_layer_height: f64,
    pub wall_loops: u32,
    pub top_shell_layers: u32,
    pub bottom_shell_layers: u32,
    pub top_shell_thickness: f64,
    pub bottom_shell_thickness: f64,
    pub only_one_wall_top: bool,
    /// `wall_sequence` (or the legacy `wall_infill_order`).
    pub wall_sequence: WallSequence,

    // Process: infill.
    /// 0..=1.
    pub sparse_infill_density: f64,
    pub sparse_infill_pattern: String,
    pub infill_direction_deg: f64,
    pub solid_infill_direction_deg: f64,
    /// Fraction of the inner wall width the infill overlaps it by.
    pub infill_wall_overlap: f64,
    pub top_bottom_infill_wall_overlap: f64,
    pub minimum_sparse_infill_area: f64,
    /// Gap fill pieces shorter than this are dropped, mm (0 keeps all).
    pub filter_out_gap_fill: f64,
    /// Sparse infill anchor along the walls (`sparse_infill_anchor`), and
    /// the longest stretch of wall that joins 2 infill lines
    /// (`sparse_infill_anchor_max`); see [`MmOrPercent`].
    pub sparse_infill_anchor: MmOrPercent,
    pub sparse_infill_anchor_max: MmOrPercent,

    // Process: line widths.
    pub first_layer_line_width: f64,
    pub outer_wall_line_width: f64,
    pub inner_wall_line_width: f64,
    pub sparse_infill_line_width: f64,
    pub solid_infill_line_width: f64,
    pub top_surface_line_width: f64,

    // Process: speeds and accelerations.
    pub outer_wall: Motion,
    pub inner_wall: Motion,
    pub sparse_infill: Motion,
    pub solid_infill: Motion,
    pub top_surface: Motion,
    pub gap_infill: Motion,
    pub bridge: Motion,
    pub first_layer: Motion,
    pub first_layer_infill_speed: f64,
    pub travel: Motion,
    pub default_accel: f64,
    /// Travel acceleration for a short travel (under the retraction minimum
    /// travel) into an outer or overhang wall, mm/s², 0 = off
    /// (`travel_short_distance_acceleration`; Bambu's VFA guard).
    pub travel_short_accel: f64,
    pub resolution: f64,
    /// `slice_closing_radius`, mm: the slices are closed by it (gaps and
    /// slivers narrower than twice it merge).
    pub slice_closing_radius: f64,
    pub elephant_foot_compensation: f64,
    pub seam_position: String,

    // Process: shells, bridges and overhangs (Bambu's surface options).
    /// `ensure_vertical_shell_thickness`: "enabled" (Bambu's default),
    /// "partial" or "disabled".
    pub ensure_vertical_shell_thickness: String,
    /// `detect_narrow_internal_solid_infill`: narrow internal solid is
    /// filled concentric.
    pub detect_narrow_internal_solid_infill: bool,
    /// `detect_floating_vertical_shell`: narrow solid over sparse infill is
    /// its own feature ("Floating vertical shell").
    pub detect_floating_vertical_shell: bool,
    /// Floating vertical shell speed: `vertical_shell_speed` (a share of the
    /// internal solid speed) with the internal solid acceleration.
    pub floating_vertical_shell: Motion,
    /// `bridge_flow`: extrusion multiplier of bridges.
    pub bridge_flow: f64,
    /// `thick_bridges`: external bridges as round threads of the nozzle's
    /// diameter (internal bridges always are).
    pub thick_bridges: bool,
    /// `detect_overhang_wall`: walls past the layer below are "Overhang wall".
    pub detect_overhang_wall: bool,
    /// `enable_overhang_speed`, and the wall speeds for an overhang of 1/4,
    /// 2/4, 3/4, 4/4 of the line and fully over air (`overhang_1_4_speed`
    /// ... `overhang_totally_speed`; 0 keeps the wall's own speed), mm/s.
    pub enable_overhang_speed: bool,
    pub overhang_speeds: [f64; 5],
    /// `top_area_threshold` as a factor (200% = 2): with one wall on top,
    /// top areas narrower than this times half a wall line keep their
    /// inner walls.
    pub top_area_threshold: f64,

    // Filament.
    pub filament_type: String,
    pub filament_diameter: f64,
    pub filament_density: f64,
    pub filament_flow_ratio: f64,
    pub max_volumetric_speed: f64,
    pub nozzle_temperature: f64,
    pub nozzle_temperature_first_layer: f64,
    pub bed_type: BedType,
    pub bed_temperature: f64,
    pub bed_temperature_first_layer: f64,
    pub fan_min_speed: f64,
    pub fan_max_speed: f64,
    pub fan_cooling_layer_time: f64,
    pub slow_down_layer_time: f64,
    pub slow_down_min_speed: f64,
    pub close_fan_first_layers: u32,
    pub filament_cost_per_kg: f64,

    // Skirt and brim (Bambu's options; defaults are Bambu Studio's).
    /// `brim_type`: `auto_brim` (Bambu's default), `outer_only`,
    /// `inner_only`, `outer_and_inner`, `brim_ears` or `no_brim`.
    pub brim_type: String,
    pub brim_width: f64,
    pub brim_object_gap: f64,
    pub skirt_loops: u32,
    pub skirt_distance: f64,
    /// Layers the skirt is printed on.
    pub skirt_height: u32,
    /// Fastest of the inner/outer wall, sparse, solid, top and support
    /// speeds, mm/s: what Bambu's auto brim scales with
    /// (`Model::setPrintSpeedTable`).
    pub max_print_speed: f64,
    pub support: SupportConfig,
    /// `line_width`, the default extrusion width, mm.
    pub line_width: f64,
    /// How much shorter than a full turn a loop ends, mm (`seam_gap`, a
    /// percentage of the nozzle; Bambu's default 15%).
    pub seam_gap: f64,
    /// `seam_placement_away_from_overhangs`.
    pub seam_away_from_overhangs: bool,
    /// `role_base_wipe_speed`: wipe at the speed of the extrusion just
    /// printed (Bambu's default), else at `wipe_speed`.
    pub role_based_wipe_speed: bool,
    /// `wipe_speed`, mm/s (a percentage of the travel speed; 80%).
    pub wipe_speed: f64,
    pub fuzzy_skin: FuzzySkinConfig,
    pub ironing: IroningConfig,
    /// Layer heights follow the slope of the surface (nudl reads Bambu's
    /// `adaptive_layer_height`; Bambu itself only adapts from its variable
    /// layer height tool).
    pub adaptive_layer_height: bool,
    /// The machine's `min_layer_height` and `max_layer_height`, mm.
    pub min_layer_height: f64,
    pub max_layer_height: f64,
    /// Variable-width walls (`wall_generator = arachne`).
    pub arachne: ArachneConfig,
    /// Fill patterns of each surface kind.
    pub patterns: FillPatterns,
}

/// Which pattern fills each kind of surface, and the options that go with
/// the patterns (Bambu's names and defaults).
#[derive(Clone, Debug, PartialEq)]
pub struct FillPatterns {
    /// `top_surface_pattern` (Bambu's default `monotonicline`).
    pub top: String,
    /// `bottom_surface_pattern` (`monotonic`).
    pub bottom: String,
    /// `internal_solid_infill_pattern` (`zig-zag`, Bambu's "Rectilinear").
    pub internal_solid: String,
    /// `top_surface_density` / `bottom_surface_density`, fractions.
    pub top_density: f64,
    pub bottom_density: f64,
    /// `top_solid_infill_flow_ratio` / `bottom_solid_infill_flow_ratio`.
    pub top_flow_ratio: f64,
    pub bottom_flow_ratio: f64,
    /// `fill_multiline`: lines side by side in each sparse infill line.
    pub multiline: u32,
    /// `sparse_infill_lattice_angle_1/2`, degrees (2D lattice).
    pub lattice_angle_1: f64,
    pub lattice_angle_2: f64,
    /// `infill_rotate_step` (zigzag), degrees per 2 layers.
    pub rotate_step: f64,
    /// `bridge_angle` / `internal_bridge_angle`, degrees (0: automatic).
    pub bridge_angle: f64,
    pub internal_bridge_angle: f64,
    /// `ironing_pattern` (`zig-zag` or `concentric`).
    pub ironing: String,
}

impl FillPatterns {
    fn from_raw(raw: &RawConfig) -> Self {
        let percent = |k: &str, d: f64| raw.f64_or(k, d) / 100.0;
        Self {
            top: raw.str("top_surface_pattern").unwrap_or("monotonicline").to_owned(),
            bottom: raw.str("bottom_surface_pattern").unwrap_or("monotonic").to_owned(),
            internal_solid: raw.str("internal_solid_infill_pattern").unwrap_or("zig-zag").to_owned(),
            top_density: percent("top_surface_density", 100.0),
            bottom_density: percent("bottom_surface_density", 100.0),
            top_flow_ratio: raw.f64_or("top_solid_infill_flow_ratio", 1.0),
            bottom_flow_ratio: raw.f64_or("bottom_solid_infill_flow_ratio", 1.0),
            multiline: raw.f64_or("fill_multiline", 1.0).max(1.0) as u32,
            lattice_angle_1: raw.f64_or("sparse_infill_lattice_angle_1", -45.0),
            lattice_angle_2: raw.f64_or("sparse_infill_lattice_angle_2", 45.0),
            rotate_step: raw.f64_or("infill_rotate_step", 0.0),
            bridge_angle: raw.f64_or("bridge_angle", 0.0),
            internal_bridge_angle: raw.f64_or("internal_bridge_angle", 0.0),
            ironing: raw.str("ironing_pattern").unwrap_or("zig-zag").to_owned(),
        }
    }
}

/// Ironing options (Bambu's names and defaults).
#[derive(Clone, Debug, PartialEq)]
pub struct IroningConfig {
    /// `ironing_type`: `none`, `top`, `topmost` or `solid`.
    pub kind: String,
    /// `ironing_spacing`, mm.
    pub spacing: f64,
    /// `ironing_inset`, mm (0: half the nozzle).
    pub inset: f64,
    /// `ironing_flow`, % of a layer-height line.
    pub flow: f64,
    /// `ironing_speed`, mm/s.
    pub speed: f64,
    /// `ironing_direction` + `infill_direction`, degrees.
    pub angle_deg: f64,
}

/// Fuzzy skin options (Bambu's names and defaults; classic uniform noise).
#[derive(Clone, Debug, PartialEq)]
pub struct FuzzySkinConfig {
    /// `fuzzy_skin`: `none`, `external`, `all` (outer walls and holes) or
    /// `allwalls` (every wall).
    pub kind: String,
    /// `fuzzy_skin_thickness`: how far points move sideways, mm.
    pub thickness: f64,
    /// `fuzzy_skin_point_distance`, mm.
    pub point_distance: f64,
    /// `fuzzy_skin_first_layer`.
    pub first_layer: bool,
}

/// Arachne options (`wall_generator` and its `min_bead_width` family; Bambu's
/// names and defaults). Percentages are of the nozzle diameter.
#[derive(Clone, Debug, PartialEq)]
pub struct ArachneConfig {
    /// `wall_generator = arachne` (the A1 profiles use `classic`).
    pub enabled: bool,
    /// `min_bead_width`, % of the nozzle.
    pub min_bead_width: f64,
    /// `min_feature_size`, % of the nozzle.
    pub min_feature_size: f64,
    /// `wall_transition_length`, % of the nozzle.
    pub wall_transition_length: f64,
    /// `wall_transition_angle`, degrees.
    pub wall_transition_angle: f64,
    /// `wall_transition_filter_deviation`, % of the nozzle.
    pub wall_transition_filter_deviation: f64,
    pub wall_distribution_count: i32,
    /// `only_one_wall_first_layer`.
    pub only_one_wall_first_layer: bool,
    /// `enable_arc_fitting`: Arachne simplifies its outline less with it.
    pub arc_fitting: bool,
}

impl ArachneConfig {
    fn from_raw(raw: &RawConfig) -> Self {
        Self {
            enabled: raw.str("wall_generator") == Some("arachne"),
            min_bead_width: raw.f64_or("min_bead_width", 85.0),
            min_feature_size: raw.f64_or("min_feature_size", 25.0),
            wall_transition_length: raw.f64_or("wall_transition_length", 100.0),
            wall_transition_angle: raw.f64_or("wall_transition_angle", 10.0),
            wall_transition_filter_deviation: raw.f64_or("wall_transition_filter_deviation", 25.0),
            wall_distribution_count: raw.f64_or("wall_distribution_count", 1.0) as i32,
            only_one_wall_first_layer: raw.bool_or("only_one_wall_first_layer", false),
            arc_fitting: raw.bool_or("enable_arc_fitting", true),
        }
    }
}

/// Support options (Bambu's names and defaults).
#[derive(Clone, Debug, PartialEq)]
pub struct SupportConfig {
    pub enable: bool,
    /// `support_type`: `normal(auto)`, `tree(auto)`, `normal(manual)`,
    /// `tree(manual)`. "auto" finds the overhangs (plus painted enforcers,
    /// minus painted blockers); "manual" supports only painted enforcers.
    pub kind: String,
    /// `support_style`: `default`, `grid`, `snug`, `tree_slim`,
    /// `tree_strong`, `tree_hybrid`, `tree_organic`.
    pub style: String,
    /// Faces steeper than this from the horizontal need no support, degrees.
    pub threshold_angle: f64,
    pub on_build_plate_only: bool,
    pub critical_regions_only: bool,
    pub remove_small_overhang: bool,
    /// `enforce_support_layers`: the first layers get full support (no
    /// overhang angle).
    pub enforce_layers: u32,
    pub top_z_distance: f64,
    pub bottom_z_distance: f64,
    pub object_xy_distance: f64,
    pub object_first_layer_gap: f64,
    pub interface_top_layers: u32,
    /// -1 = same as the top.
    pub interface_bottom_layers: i32,
    pub interface_spacing: f64,
    pub bottom_interface_spacing: f64,
    pub interface_pattern: String,
    pub base_pattern: String,
    pub base_pattern_spacing: f64,
    pub line_width: f64,
    pub angle: f64,
    pub expansion: f64,
    pub speed: f64,
    pub interface_speed: f64,
    pub tree_branch_angle: f64,
    pub tree_branch_diameter: f64,
    pub tree_branch_diameter_angle: f64,
    pub tree_branch_distance: f64,
    /// -1 = Bambu decides (one wall, two on thick branches).
    pub tree_wall_count: i32,
    pub independent_layer_height: bool,
    pub bridge_no_support: bool,
    pub max_bridge_length: f64,
    /// `raft_first_layer_expansion`, mm (-1: Bambu sizes the tree brim by
    /// the branch's second moment).
    pub raft_first_layer_expansion: f64,
    /// `raft_first_layer_density`, percent.
    pub raft_first_layer_density: f64,
    /// The support filament's `impact_strength_z` (thick tree branches get
    /// a second wall above that diameter, mm).
    pub impact_strength_z: f64,
}

impl PrintConfig {
    /// Reads the typed options from a merged map. `bed_type` picks which bed
    /// temperature applies.
    pub fn from_raw(raw: &RawConfig, bed_type: BedType) -> Result<Self, ProfileError> {
        let nozzle = raw.f64("nozzle_diameter")?;
        let line_width = raw.f64_or("line_width", nozzle * 1.05);
        let width = |key: &str| raw.f64_or_percent_of(key, nozzle, line_width);
        let default_accel = raw.f64_or("default_acceleration", 0.0);
        let motion = |speed: &str, accel: &str| -> Result<Motion, ProfileError> {
            let a = raw.f64_or_percent_of(accel, default_accel, 0.0);
            Ok(Motion {
                speed: raw.f64(speed)?,
                accel: if a > 0.0 { a } else { default_accel },
            })
        };
        let temp_key = bed_type.temp_key();
        let percent = |key: &str, default: f64| raw.f64_or(key, default) / 100.0;
        Ok(Self {
            bed_shape: raw.points("printable_area"),
            printable_height: raw.f64("printable_height")?,
            nozzle_diameter: nozzle,
            retraction_length: raw.f64_or("retraction_length", 0.8),
            retraction_speed: raw.f64_or("retraction_speed", 30.0),
            deretraction_speed: {
                let d = raw.f64_or("deretraction_speed", 0.0);
                if d > 0.0 { d } else { raw.f64_or("retraction_speed", 30.0) }
            },
            retraction_minimum_travel: raw.f64_or("retraction_minimum_travel", 1.0),
            retract_when_changing_layer: raw.bool_or("retract_when_changing_layer", true),
            wipe: raw.bool_or("wipe", false),
            wipe_distance: raw.f64_or("wipe_distance", 0.0),
            z_hop: raw.f64_or("z_hop", 0.0),
            max_accel_xy: raw.f64_or("machine_max_acceleration_x", 10_000.0),
            max_speed_z: raw.f64_or("machine_max_speed_z", 20.0),
            max_accel_z: raw.f64_or("machine_max_acceleration_z", 500.0),

            layer_height: raw.f64("layer_height")?,
            first_layer_height: raw.f64("initial_layer_print_height")?,
            wall_loops: raw.f64_or("wall_loops", 2.0) as u32,
            top_shell_layers: raw.f64_or("top_shell_layers", 4.0) as u32,
            bottom_shell_layers: raw.f64_or("bottom_shell_layers", 3.0) as u32,
            top_shell_thickness: raw.f64_or("top_shell_thickness", 0.0),
            bottom_shell_thickness: raw.f64_or("bottom_shell_thickness", 0.0),
            only_one_wall_top: raw.bool_or("only_one_wall_top", false),
            wall_sequence: WallSequence::from_raw(raw),

            sparse_infill_density: percent("sparse_infill_density", 15.0),
            sparse_infill_pattern: raw.str("sparse_infill_pattern").unwrap_or("grid").to_owned(),
            infill_direction_deg: raw.f64_or("infill_direction", 45.0),
            solid_infill_direction_deg: raw.f64_or("solid_infill_direction", 45.0),
            infill_wall_overlap: percent("infill_wall_overlap", 15.0),
            top_bottom_infill_wall_overlap: percent("top_bottom_infill_wall_overlap", 25.0),
            minimum_sparse_infill_area: raw.f64_or("minimum_sparse_infill_area", 15.0),
            filter_out_gap_fill: raw.f64_or("filter_out_gap_fill", 0.0),
            // Bambu Studio's defaults; the A1 profiles do not set them.
            sparse_infill_anchor: MmOrPercent::parse(raw.str("sparse_infill_anchor").unwrap_or("400%"))
                .unwrap_or(MmOrPercent::Percent(400.0)),
            sparse_infill_anchor_max: MmOrPercent::parse(raw.str("sparse_infill_anchor_max").unwrap_or("20"))
                .unwrap_or(MmOrPercent::Mm(20.0)),

            first_layer_line_width: width("initial_layer_line_width"),
            outer_wall_line_width: width("outer_wall_line_width"),
            inner_wall_line_width: width("inner_wall_line_width"),
            sparse_infill_line_width: width("sparse_infill_line_width"),
            solid_infill_line_width: width("internal_solid_infill_line_width"),
            top_surface_line_width: width("top_surface_line_width"),

            outer_wall: motion("outer_wall_speed", "outer_wall_acceleration")?,
            inner_wall: motion("inner_wall_speed", "inner_wall_acceleration")?,
            sparse_infill: motion("sparse_infill_speed", "sparse_infill_acceleration")?,
            solid_infill: motion("internal_solid_infill_speed", "internal_solid_infill_acceleration")?,
            top_surface: motion("top_surface_speed", "top_surface_acceleration")?,
            gap_infill: motion("gap_infill_speed", "default_acceleration")?,
            bridge: motion("bridge_speed", "bridge_acceleration")?,
            first_layer: motion("initial_layer_speed", "initial_layer_acceleration")?,
            first_layer_infill_speed: raw.f64("initial_layer_infill_speed")?,
            travel: motion("travel_speed", "travel_acceleration")?,
            default_accel,
            travel_short_accel: raw.f64_or("travel_short_distance_acceleration", 0.0),
            resolution: raw.f64_or("resolution", 0.012),
            slice_closing_radius: raw.f64_or("slice_closing_radius", 0.049),
            elephant_foot_compensation: raw.f64_or("elefant_foot_compensation", 0.0),
            seam_position: raw.str("seam_position").unwrap_or("aligned").to_owned(),

            ensure_vertical_shell_thickness: raw
                .str("ensure_vertical_shell_thickness")
                .unwrap_or("enabled")
                .to_owned(),
            detect_narrow_internal_solid_infill: raw.bool_or("detect_narrow_internal_solid_infill", true),
            detect_floating_vertical_shell: raw.bool_or("detect_floating_vertical_shell", true),
            floating_vertical_shell: {
                let solid = raw.f64("internal_solid_infill_speed")?;
                let a = raw.f64_or_percent_of("internal_solid_infill_acceleration", default_accel, 0.0);
                Motion {
                    speed: raw.f64_or_percent_of("vertical_shell_speed", solid, solid),
                    accel: if a > 0.0 { a } else { default_accel },
                }
            },
            bridge_flow: raw.f64_or("bridge_flow", 1.0),
            thick_bridges: raw.bool_or("thick_bridges", false),
            detect_overhang_wall: raw.bool_or("detect_overhang_wall", true),
            enable_overhang_speed: raw.bool_or("enable_overhang_speed", true),
            overhang_speeds: [
                raw.f64_or("overhang_1_4_speed", 0.0),
                raw.f64_or("overhang_2_4_speed", 0.0),
                raw.f64_or("overhang_3_4_speed", 0.0),
                raw.f64_or("overhang_4_4_speed", 0.0),
                raw.f64_or("overhang_totally_speed", 0.0),
            ],
            top_area_threshold: raw.f64_or("top_area_threshold", 200.0) / 100.0,

            filament_type: raw.str("filament_type").unwrap_or("PLA").to_owned(),
            filament_diameter: raw.f64_or("filament_diameter", 1.75),
            filament_density: raw.f64_or("filament_density", 1.24),
            filament_flow_ratio: raw.f64_or("filament_flow_ratio", 1.0),
            max_volumetric_speed: raw.f64_or("filament_max_volumetric_speed", 0.0),
            nozzle_temperature: raw.f64("nozzle_temperature")?,
            nozzle_temperature_first_layer: raw.f64_or(
                "nozzle_temperature_initial_layer",
                raw.f64("nozzle_temperature")?,
            ),
            bed_type,
            bed_temperature: raw.f64_or(temp_key, 60.0),
            bed_temperature_first_layer: raw.f64_or(
                &format!("{temp_key}_initial_layer"),
                raw.f64_or(temp_key, 60.0),
            ),
            fan_min_speed: raw.f64_or("fan_min_speed", 100.0),
            fan_max_speed: raw.f64_or("fan_max_speed", 100.0),
            fan_cooling_layer_time: raw.f64_or("fan_cooling_layer_time", 60.0),
            slow_down_layer_time: raw.f64_or("slow_down_layer_time", 0.0),
            slow_down_min_speed: raw.f64_or("slow_down_min_speed", 10.0),
            close_fan_first_layers: raw.f64_or("close_fan_the_first_x_layers", 1.0) as u32,
            filament_cost_per_kg: raw.f64_or("filament_cost", 0.0),

            brim_type: raw.str("brim_type").unwrap_or("auto_brim").to_owned(),
            brim_width: raw.f64_or("brim_width", 5.0),
            brim_object_gap: raw.f64_or("brim_object_gap", 0.1),
            skirt_loops: raw.f64_or("skirt_loops", 0.0).max(0.0) as u32,
            skirt_distance: raw.f64_or("skirt_distance", 2.0),
            skirt_height: raw.f64_or("skirt_height", 1.0).max(0.0) as u32,
            max_print_speed: [
                "inner_wall_speed",
                "outer_wall_speed",
                "sparse_infill_speed",
                "internal_solid_infill_speed",
                "top_surface_speed",
                "support_speed",
            ]
            .iter()
            .map(|k| raw.f64_or(k, 0.0))
            .fold(0.0, f64::max),
            support: SupportConfig {
                enable: raw.bool_or("enable_support", false),
                kind: raw.str("support_type").unwrap_or("tree(auto)").to_owned(),
                style: raw.str("support_style").unwrap_or("default").to_owned(),
                threshold_angle: raw.f64_or("support_threshold_angle", 30.0),
                on_build_plate_only: raw.bool_or("support_on_build_plate_only", false),
                critical_regions_only: raw.bool_or("support_critical_regions_only", false),
                remove_small_overhang: raw.bool_or("support_remove_small_overhang", true),
                enforce_layers: raw.f64_or("enforce_support_layers", 0.0).max(0.0) as u32,
                top_z_distance: raw.f64_or("support_top_z_distance", 0.2),
                bottom_z_distance: raw.f64_or("support_bottom_z_distance", 0.2),
                object_xy_distance: raw.f64_or("support_object_xy_distance", 0.35),
                object_first_layer_gap: raw.f64_or("support_object_first_layer_gap", 0.2),
                interface_top_layers: raw.f64_or("support_interface_top_layers", 2.0).max(0.0) as u32,
                interface_bottom_layers: raw.f64_or("support_interface_bottom_layers", -1.0) as i32,
                interface_spacing: raw.f64_or("support_interface_spacing", 0.5),
                bottom_interface_spacing: raw.f64_or("support_bottom_interface_spacing", 0.5),
                interface_pattern: raw.str("support_interface_pattern").unwrap_or("auto").to_owned(),
                base_pattern: raw.str("support_base_pattern").unwrap_or("default").to_owned(),
                base_pattern_spacing: raw.f64_or("support_base_pattern_spacing", 2.5),
                line_width: {
                    let w = raw.f64_or_percent_of("support_line_width", nozzle, 0.0);
                    if w > 0.0 { w } else { line_width }
                },
                angle: raw.f64_or("support_angle", 0.0),
                expansion: raw.f64_or("support_expansion", 0.0),
                speed: raw.f64_or("support_speed", 150.0),
                interface_speed: raw.f64_or("support_interface_speed", 80.0),
                tree_branch_angle: raw.f64_or("tree_support_branch_angle", 45.0),
                tree_branch_diameter: raw.f64_or("tree_support_branch_diameter", 2.0),
                tree_branch_diameter_angle: raw.f64_or("tree_support_branch_diameter_angle", 5.0),
                tree_branch_distance: raw.f64_or("tree_support_branch_distance", 5.0),
                tree_wall_count: raw.f64_or("tree_support_wall_count", -1.0) as i32,
                independent_layer_height: raw.bool_or("independent_support_layer_height", true),
                bridge_no_support: raw.bool_or("bridge_no_support", false),
                max_bridge_length: raw.f64_or("max_bridge_length", 10.0),
                raft_first_layer_expansion: raw.f64_or("raft_first_layer_expansion", -1.0),
                raft_first_layer_density: raw.f64_or("raft_first_layer_density", 90.0),
                impact_strength_z: raw.f64_or("impact_strength_z", 13.8),
            },
            line_width,
            seam_gap: nozzle * raw.f64_or("seam_gap", 15.0) / 100.0,
            seam_away_from_overhangs: raw.bool_or("seam_placement_away_from_overhangs", false),
            role_based_wipe_speed: raw.bool_or("role_base_wipe_speed", true),
            wipe_speed: raw.f64_or("travel_speed", 500.0) * raw.f64_or("wipe_speed", 80.0) / 100.0,
            adaptive_layer_height: raw.bool_or("adaptive_layer_height", false),
            min_layer_height: raw.f64_or("min_layer_height", 0.07),
            max_layer_height: raw.f64_or("max_layer_height", nozzle * 0.75),
            ironing: IroningConfig {
                kind: match raw.str("ironing_type").unwrap_or("no ironing") {
                    "top" | "top surfaces" => "top",
                    "topmost" | "topmost surface" => "topmost",
                    "solid" | "all solid layer" => "solid",
                    _ => "none",
                }
                .to_owned(),
                spacing: raw.f64_or("ironing_spacing", 0.1),
                inset: raw.f64_or("ironing_inset", 0.0),
                flow: raw.f64_or("ironing_flow", 10.0),
                speed: raw.f64_or("ironing_speed", 20.0),
                angle_deg: (raw.f64_or("ironing_direction", 45.0) + raw.f64_or("infill_direction", 45.0)).rem_euclid(180.0),
            },
            fuzzy_skin: FuzzySkinConfig {
                kind: raw.str("fuzzy_skin").unwrap_or("none").to_owned(),
                thickness: raw.f64_or("fuzzy_skin_thickness", 0.3),
                point_distance: raw.f64_or("fuzzy_skin_point_distance", 0.8).max(0.01),
                first_layer: raw.bool_or("fuzzy_skin_first_layer", false),
            },
            arachne: ArachneConfig::from_raw(raw),
            patterns: FillPatterns::from_raw(raw),
        })
    }

    /// Cross-section area of the filament, mm².
    #[must_use]
    pub fn filament_area(&self) -> f64 {
        let r = self.filament_diameter / 2.0;
        std::f64::consts::PI * r * r
    }
}

/// A printer nudl slices for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Printer {
    /// Bambu's `printer_model` (machine profile names are it plus
    /// `" <d> nozzle"`).
    pub model: &'static str,
    /// What Bambu's process and filament profiles for it carry after `@BBL `
    /// (`0.20mm Standard @BBL A1M`).
    pub tag: &'static str,
    /// The model code the printer announces on the LAN (SSDP `DevModel`,
    /// Bambu's `model_id`).
    pub code: &'static str,
    /// How its serial numbers start.
    pub serial_prefix: &'static str,
}

/// The printers the app offers. Others (P1, X1, H2...) differ in motion,
/// camera and AMS, which nudl does not handle yet: add them here when it does.
pub const PRINTERS: &[Printer] = &[
    Printer {
        model: "Bambu Lab A1",
        tag: "A1",
        code: "N2S",
        serial_prefix: "039",
    },
    Printer {
        model: "Bambu Lab A1 mini",
        tag: "A1M",
        code: "N1",
        serial_prefix: "030",
    },
];

/// The `printer_model` of machine profile `machine`, from its name
/// ("Bambu Lab A1 mini 0.4 nozzle" -> "Bambu Lab A1 mini").
#[must_use]
pub fn printer_model_of(machine: &str) -> &str {
    let Some(rest) = machine.strip_suffix(" nozzle") else { return machine };
    match rest.rsplit_once(' ') {
        Some((model, d)) if d.parse::<f64>().is_ok() => model,
        _ => machine,
    }
}

/// The supported printer a printer on the LAN is: `model` is its model code
/// (`N1`) or name (`Bambu Lab A1 mini`); when it is empty, its serial tells.
#[must_use]
pub fn printer_for_device(model: &str, serial: &str) -> Option<&'static Printer> {
    if model.is_empty() {
        PRINTERS.iter().find(|p| serial.starts_with(p.serial_prefix))
    } else {
        PRINTERS.iter().find(|p| p.code == model || p.model == model)
    }
}

/// The supported printer machine profile `machine` is for.
#[must_use]
pub fn printer_of(machine: &str) -> Option<&'static Printer> {
    let model = printer_model_of(machine);
    PRINTERS.iter().find(|p| p.model == model)
}

/// The suffix Bambu gives process and filament profiles for the system
/// machine `machine`: `@BBL A1` for the 0.4 nozzle, `@BBL A1M 0.6 nozzle` for
/// the A1 mini's 0.6. `None` for a printer not in [`PRINTERS`].
#[must_use]
pub fn compat_suffix(machine: &str) -> Option<String> {
    let p = printer_of(machine)?;
    let nozzle = machine
        .strip_prefix(p.model)
        .unwrap_or_default()
        .trim()
        .trim_end_matches("nozzle")
        .trim();
    Some(if nozzle == "0.4" || nozzle.is_empty() {
        format!("@BBL {}", p.tag)
    } else {
        format!("@BBL {} {nozzle} nozzle", p.tag)
    })
}

/// nudl's default profile set, flattened from the bundled BBL profiles
/// ([`system`]): the Bambu Lab A1 with a 0.4 mm nozzle, "0.20mm Standard
/// @BBL A1" and "Bambu PLA Basic @BBL A1". `profiles/bbl-a1-0.4` holds the
/// same set as files for the oracle scripts (a test keeps them equal).
pub mod bundled {
    use std::sync::OnceLock;

    use super::{ProfileError, ProfileSet, VendorDir, load_bambu_set};

    pub const A1_MACHINE: &str = "Bambu Lab A1 0.4 nozzle";
    pub const A1_PROCESS: &str = "0.20mm Standard @BBL A1";
    pub const A1_FILAMENT: &str = "Bambu PLA Basic @BBL A1";

    /// The A1 0.4 / 0.20mm Standard / PLA Basic set.
    pub fn a1_standard_pla() -> Result<ProfileSet, ProfileError> {
        static SET: OnceLock<ProfileSet> = OnceLock::new();
        if let Some(set) = SET.get() {
            return Ok(set.clone());
        }
        let set = load_bambu_set(&VendorDir::bundled(), A1_MACHINE, A1_PROCESS, A1_FILAMENT)?;
        Ok(SET.get_or_init(|| set).clone())
    }

    /// The machine's own process and filament set by name, from the bundled
    /// profiles (no user presets).
    pub fn set(machine: &str, process: &str, filament: &str) -> Result<ProfileSet, ProfileError> {
        load_bambu_set(&VendorDir::bundled(), machine, process, filament)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_a1_profile_reads_into_typed_config() {
        let set = bundled::a1_standard_pla().unwrap();
        let cfg = PrintConfig::from_raw(&set.merged(), BedType::TexturedPei).unwrap();
        assert!((cfg.layer_height - 0.2).abs() < 1e-9);
        assert_eq!(cfg.wall_loops, 2);
        assert!((cfg.sparse_infill_density - 0.15).abs() < 1e-9);
        assert!((cfg.nozzle_diameter - 0.4).abs() < 1e-9);
        assert!((cfg.bed_temperature - 65.0).abs() < 1e-9);
        assert!((cfg.outer_wall.speed - 200.0).abs() < 1e-9);
        assert!((cfg.outer_wall.accel - 5000.0).abs() < 1e-9);
        // inner_wall_acceleration is 0 in the profile: falls back to default.
        assert!((cfg.inner_wall.accel - 6000.0).abs() < 1e-9);
        assert_eq!(cfg.bed_shape.len(), 4);
    }

    /// The bundle flattens the A1 set to exactly the files the oracle
    /// scripts use (re-flatten them when the bundle is refreshed).
    #[test]
    fn bundle_matches_the_flattened_a1_files() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles/bbl-a1-0.4");
        let files = ProfileSet::read_dir(&dir).unwrap();
        let set = bundled::a1_standard_pla().unwrap();
        assert_eq!(set.machine, files.machine);
        assert_eq!(set.process, files.process);
        assert_eq!(set.filament, files.filament);
        let a = PrintConfig::from_raw(&set.merged(), BedType::TexturedPei).unwrap();
        let b = PrintConfig::from_raw(&files.merged(), BedType::TexturedPei).unwrap();
        assert_eq!(a, b);
    }

    /// With Bambu Studio installed at the bundle's version, every system
    /// profile resolves the same from the bundle as from its folder.
    #[test]
    fn bundle_resolves_as_the_installed_folder() {
        let Some(base) = std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("BambuStudio").join("system"))
        else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(base.join("BBL.json")) else { return };
        let version = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["version"].as_str().map(str::to_owned));
        if version.as_deref() != Some(system::bundled().version()) {
            return;
        }
        let dir = VendorDir::new(base.join("BBL"));
        let bundle = VendorDir::bundled();
        let mut compared = 0;
        for kind in [Kind::Machine, Kind::Process, Kind::Filament] {
            for name in bundle.system_names(kind) {
                // Folder lookups go by file name, which a few names (with
                // '/') are not.
                let Ok(want) = dir.flatten(kind, &name) else { continue };
                assert_eq!(bundle.flatten(kind, &name).unwrap(), want, "{name}");
                compared += 1;
            }
        }
        assert!(compared > 2000, "{compared}");
    }

    #[test]
    fn a1_mini_set_reads_its_bed() {
        let set = bundled::set("Bambu Lab A1 mini 0.4 nozzle", "0.20mm Standard @BBL A1M", "Bambu PLA Basic @BBL A1M")
            .unwrap();
        let cfg = PrintConfig::from_raw(&set.merged(), BedType::TexturedPei).unwrap();
        assert_eq!(cfg.bed_shape, [(0.0, 0.0), (180.0, 0.0), (180.0, 180.0), (0.0, 180.0)]);
        assert!((cfg.printable_height - 180.0).abs() < 1e-9);
        assert!(set.machine.str("machine_start_gcode").unwrap().contains("A1 mini"));
        assert_eq!(BedType::supported_by(&set.machine), [BedType::TexturedPei, BedType::SmoothPei]);
        let a1 = bundled::a1_standard_pla().unwrap();
        assert_eq!(BedType::supported_by(&a1.machine), BedType::ALL);
        // Names with '/' resolve through the bundle (Bambu finds by name).
        assert!(VendorDir::bundled().flatten(Kind::Filament, "Bambu Support For PLA/PETG @BBL A1M").is_ok());
    }

    #[test]
    fn printers_and_suffixes() {
        assert_eq!(printer_model_of("Bambu Lab A1 mini 0.4 nozzle"), "Bambu Lab A1 mini");
        assert_eq!(printer_model_of("Bambu Lab A1 0.2 nozzle"), "Bambu Lab A1");
        assert_eq!(printer_of("Bambu Lab A1 mini 0.6 nozzle").map(|p| p.code), Some("N1"));
        assert_eq!(printer_of("Bambu Lab P1S 0.4 nozzle"), None);
        assert_eq!(compat_suffix("Bambu Lab A1 0.4 nozzle").as_deref(), Some("@BBL A1"));
        assert_eq!(compat_suffix("Bambu Lab A1 0.6 nozzle").as_deref(), Some("@BBL A1 0.6 nozzle"));
        assert_eq!(compat_suffix("Bambu Lab A1 mini 0.4 nozzle").as_deref(), Some("@BBL A1M"));
        assert_eq!(compat_suffix("Bambu Lab A1 mini 0.2 nozzle").as_deref(), Some("@BBL A1M 0.2 nozzle"));
        assert_eq!(compat_suffix("Bambu Lab X1 Carbon 0.4 nozzle"), None);
        assert_eq!(printer_for_device("N1", "").map(|p| p.model), Some("Bambu Lab A1 mini"));
        assert_eq!(printer_for_device("Bambu Lab A1", "").map(|p| p.tag), Some("A1"));
        assert_eq!(printer_for_device("", "0300AA000000000").map(|p| p.tag), Some("A1M"));
        assert_eq!(printer_for_device("C12", "01P00A000000000"), None);
        // Every printer offered has its machine models and profiles bundled.
        for p in PRINTERS {
            assert!(system::bundled().machine_model(p.model).is_some(), "{}", p.model);
            assert!(system::bundled().contains(Kind::Machine, &format!("{} 0.4 nozzle", p.model)));
            assert_eq!(system::bundled().machine_model(p.model).unwrap().str("model_id"), Some(p.code));
        }
    }

    #[test]
    fn percentages_and_nil_parse() {
        assert_eq!(parse_number("15%"), Some(15.0));
        assert_eq!(parse_number("nil"), None);
        assert_eq!(parse_number(" 0.42 "), Some(0.42));
    }
}
