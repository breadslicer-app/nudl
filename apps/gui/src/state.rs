//! What the app remembers between sessions, in `state.json` of the app's
//! folder (`platform::data_dir`, `%APPDATA%\nudl` on the desktop):
//! the Lite/Avanzado mode, the plate type, the window size, the user's
//! overrides for each process profile, the AMS filament slots, how
//! projects are saved ("Bambu Studio compatible"), whether the Toolpaths
//! view shows every plate and the project's backup (its switch and
//! interval, Bambu's `backup_switch`/`backup_interval`), the recent files
//! and whether the start dialog shows (`recent.rs`, `app/start.rs`). The
//! profiles last used are kept by the catalog (`used_profiles.json`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::recent::{self, RecentFile};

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
    /// The files last opened or saved, newest first (`recent.rs`).
    pub(crate) recent: Vec<RecentFile>,
    /// The list as the file had it when read or last written: what another
    /// nudl changed since is merged in on save (`recent::merge`).
    recent_base: Vec<RecentFile>,
    /// The start dialog shows when nudl opens without a file (and when the
    /// plate empties); Breadslicer's `show_start_dialog`, on by default.
    pub(crate) start_dialog: bool,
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
            recent: Vec::new(),
            recent_base: Vec::new(),
            start_dialog: true,
        }
    }
}

fn file() -> Option<PathBuf> {
    crate::platform::data_dir().map(|d| d.join("state.json"))
}

/// The JSON of the state file at `path`, when it reads.
fn read(path: &Path) -> Option<Value> {
    serde_json::from_str::<Value>(&std::fs::read_to_string(path).ok()?).ok()
}

impl Saved {
    pub(crate) fn load() -> Self {
        file().map_or_else(Self::default, |p| Self::load_from(&p))
    }

    /// What the state file at `path` holds (the defaults where it says
    /// nothing).
    pub(crate) fn load_from(path: &Path) -> Self {
        let Some(v) = read(path) else {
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
            recent: recent::from_json(&v["recent"]),
            recent_base: recent::from_json(&v["recent"]),
            start_dialog: v["start_dialog"].as_bool().unwrap_or(true),
        }
    }

    pub(crate) fn save(&mut self) {
        if let Some(path) = file() {
            self.save_to(&path);
        }
    }

    /// Writes the state file at `path`. The recent files another nudl
    /// noted there since this one read it stay (`recent::merge`). A file
    /// that does not read (gone, held by another program) counts as the list
    /// this one last saw, never as an empty one: that would wipe the list.
    pub(crate) fn save_to(&mut self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let theirs = read(path).map_or_else(|| self.recent_base.clone(), |v| recent::from_json(&v["recent"]));
        self.recent = recent::merge(&self.recent_base, &self.recent, theirs);
        self.recent_base.clone_from(&self.recent);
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
            "recent": recent::to_json(&self.recent),
            "start_dialog": self.start_dialog,
        });
        if let Err(e) = write_whole(path, serde_json::to_string_pretty(&v).unwrap_or_default().as_bytes()) {
            eprintln!("[nudl-gui] state: not saved ({e})");
        }
    }
}

/// Writes `bytes` to `path` whole: into a file beside it, then renamed over
/// it, so a nudl that reads it meanwhile (another window, one starting)
/// finds the old file or the new one, never a half-written one. A rename
/// that keeps failing (another program holding the file) writes in place.
fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    std::fs::write(&tmp, bytes)?;
    for attempt in 0..5 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 4 => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(_) => {}
        }
    }
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nudl-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("state.json")
    }

    fn names(list: &[RecentFile]) -> Vec<String> {
        list.iter().map(|f| f.path.to_string_lossy().into_owned()).collect()
    }

    /// The start dialog shows and no file is recent by default; both come
    /// back as saved.
    #[test]
    fn the_recent_files_and_the_start_dialog_round_trip() {
        let path = temp("round-trip");
        let fresh = Saved::load_from(&path);
        assert!(fresh.start_dialog && fresh.recent.is_empty());
        let mut s = Saved::default();
        recent::remember(&mut s.recent, PathBuf::from("/m/a.3mf"), 5);
        recent::remember(&mut s.recent, PathBuf::from("/m/b.stl"), 9);
        s.start_dialog = false;
        s.save_to(&path);
        let back = Saved::load_from(&path);
        assert!(!back.start_dialog);
        assert_eq!(names(&back.recent), ["/m/b.stl", "/m/a.3mf"]);
        assert_eq!(back.recent[0].opened, 9);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Two nudl windows: what each opened stays in the file, and a file one
    /// took off stays off.
    #[test]
    fn two_windows_keep_each_others_recent_files() {
        let path = temp("two-windows");
        let mut first = Saved::load_from(&path);
        let mut second = Saved::load_from(&path);
        recent::remember(&mut first.recent, PathBuf::from("/m/first.stl"), 10);
        first.save_to(&path);
        recent::remember(&mut second.recent, PathBuf::from("/m/second.3mf"), 20);
        second.save_to(&path);
        assert_eq!(names(&Saved::load_from(&path).recent), ["/m/second.3mf", "/m/first.stl"]);
        // The first takes its file off: the second's save keeps it off.
        recent::forget(&mut first.recent, Path::new("/m/first.stl"));
        first.save_to(&path);
        second.save_to(&path);
        assert_eq!(names(&Saved::load_from(&path).recent), ["/m/second.3mf"]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A state file that does not read when saving (another window caught
    /// mid-write before writes were whole, a program holding it, deleted)
    /// keeps the list: it is merged with what this window last saw, not
    /// with nothing.
    #[test]
    fn a_state_file_that_does_not_read_keeps_the_recent_files() {
        let path = temp("unreadable");
        let mut s = Saved::default();
        recent::remember(&mut s.recent, PathBuf::from("/m/a.3mf"), 5);
        recent::remember(&mut s.recent, PathBuf::from("/m/b.stl"), 9);
        s.save_to(&path);
        // Half written, then gone: saved again with nothing changed here.
        std::fs::write(&path, b"{\"recent\": [").unwrap();
        s.save_to(&path);
        assert_eq!(names(&Saved::load_from(&path).recent), ["/m/b.stl", "/m/a.3mf"]);
        std::fs::remove_file(&path).unwrap();
        s.save_to(&path);
        assert_eq!(names(&s.recent), ["/m/b.stl", "/m/a.3mf"]);
        assert_eq!(names(&Saved::load_from(&path).recent), ["/m/b.stl", "/m/a.3mf"]);
        // A file noted meanwhile still comes in, one taken off stays off.
        recent::remember(&mut s.recent, PathBuf::from("/m/c.obj"), 12);
        recent::forget(&mut s.recent, Path::new("/m/a.3mf"));
        std::fs::write(&path, b"").unwrap();
        s.save_to(&path);
        assert_eq!(names(&Saved::load_from(&path).recent), ["/m/c.obj", "/m/b.stl"]);
        // Written whole: nothing is left beside it.
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        assert_eq!(left, [std::ffi::OsString::from("state.json")]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
