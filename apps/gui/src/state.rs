//! What the app remembers between sessions, in `state.json` of the app's
//! folder (`platform::data_dir`, `%APPDATA%\nudl` on the desktop):
//! the Lite/Avanzado mode, the plate type, the window size, the user's
//! overrides for each process profile, the AMS filament slots, how
//! projects are saved ("Bambu Studio compatible"), whether the Toolpaths
//! view shows every plate and the project's backup (its switch and
//! interval, Bambu's `backup_switch`/`backup_interval`). The profiles last
//! used are kept by
//! the catalog (`used_profiles.json`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub(crate) struct Saved {
    pub(crate) advanced: bool,
    pub(crate) plate: usize,
    /// Physical pixels.
    pub(crate) window: Option<(u32, u32)>,
    /// Overrides by process profile name.
    pub(crate) overrides: BTreeMap<String, BTreeMap<String, String>>,
    /// AMS slots 2-4: filament profile name and colour.
    pub(crate) slots: Vec<(String, String)>,
    /// Slot 1's colour (empty: the profile's).
    pub(crate) slot1_colour: String,
    /// Projects are saved for Bambu Studio to open as its own (on unless
    /// turned off: most users print on Bambu printers).
    pub(crate) bambu_compatible: bool,
    /// "Pack all into fewest plates" turns objects to fit more.
    pub(crate) pack_turn: bool,
    /// The Toolpaths view shows every plate's toolpaths ("All plates"),
    /// not the active plate's alone.
    pub(crate) all_plates: bool,
    /// The project is backed up every `backup_interval` seconds while it
    /// has changes (Bambu's `backup_switch`, on by default).
    pub(crate) backup: bool,
    pub(crate) backup_interval: u32,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            advanced: false,
            plate: 0,
            window: None,
            overrides: BTreeMap::new(),
            slots: Vec::new(),
            slot1_colour: String::new(),
            bambu_compatible: true,
            pack_turn: true,
            all_plates: false,
            backup: true,
            backup_interval: crate::app::BACKUP_INTERVAL,
        }
    }
}

fn file() -> Option<PathBuf> {
    crate::platform::data_dir().map(|d| d.join("state.json"))
}

impl Saved {
    pub(crate) fn load() -> Self {
        let Some(text) = file().and_then(|p| std::fs::read_to_string(p).ok()) else {
            return Self::default();
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            return Self::default();
        };
        let window = v["window"].as_array().and_then(|a| {
            let w = u32::try_from(a.first()?.as_u64()?).ok()?;
            let h = u32::try_from(a.get(1)?.as_u64()?).ok()?;
            (w >= 400 && h >= 300).then_some((w, h))
        });
        let mut overrides = BTreeMap::new();
        if let Some(map) = v["overrides"].as_object() {
            for (process, keys) in map {
                let Some(keys) = keys.as_object() else { continue };
                let kv: BTreeMap<String, String> = keys
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                    .collect();
                if !kv.is_empty() {
                    overrides.insert(process.clone(), kv);
                }
            }
        }
        Self {
            advanced: v["advanced"].as_bool().unwrap_or(false),
            plate: v["plate"]
                .as_u64()
                .and_then(|p| usize::try_from(p).ok())
                .unwrap_or(0)
                .min(3),
            window,
            overrides,
            slots: v["slots"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|e| Some((e["filament"].as_str()?.to_owned(), e["colour"].as_str().unwrap_or("").to_owned())))
                        .collect()
                })
                .unwrap_or_default(),
            slot1_colour: v["slot1_colour"].as_str().unwrap_or("").to_owned(),
            bambu_compatible: v["bambu_compatible"].as_bool().unwrap_or(true),
            pack_turn: v["pack_turn"].as_bool().unwrap_or(true),
            all_plates: v["all_plates"].as_bool().unwrap_or(false),
            backup: v["backup"].as_bool().unwrap_or(true),
            backup_interval: v["backup_interval"]
                .as_u64()
                .and_then(|s| u32::try_from(s).ok())
                .unwrap_or(crate::app::BACKUP_INTERVAL),
        }
    }

    pub(crate) fn save(&self) {
        let Some(path) = file() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let v = json!({
            "advanced": self.advanced,
            "plate": self.plate,
            "window": self.window.map(|(w, h)| vec![w, h]),
            "overrides": self.overrides,
            "slots": self.slots.iter().map(|(f, c)| json!({"filament": f, "colour": c})).collect::<Vec<_>>(),
            "slot1_colour": self.slot1_colour,
            "bambu_compatible": self.bambu_compatible,
            "pack_turn": self.pack_turn,
            "all_plates": self.all_plates,
            "backup": self.backup,
            "backup_interval": self.backup_interval,
        });
        let _ = std::fs::write(path, serde_json::to_string_pretty(&v).unwrap_or_default());
    }
}
