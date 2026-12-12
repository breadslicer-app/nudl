//! The selected object's own settings (#60): Bambu's per-object settings
//! (`model_settings.config`, layer ranges in `layer_config_ranges.xml`)
//! shown, edited, removed and the common ones added, on the desktop's
//! inspector and the phone's object sheet. An object option
//! (`nudl_profile::OBJECT_KEYS`: layer height, supports, brim...) makes the
//! object slice apart with it; a region option prints over its parts as a
//! modifier does. Every edit is an undo step and slices the plate again
//! (the slice key follows `Object::settings`).

use std::rc::Rc;
use std::sync::Arc;

use slint::{ModelRc, SharedString, VecModel};

use super::{App, BRIMS};
use crate::i18n::{fill, tr};
use crate::ui::ObjectSetting;

/// Bambu's support types, as `support_type` writes them.
const SUPPORT_TYPES: [&str; 4] = ["normal(auto)", "tree(auto)", "normal(manual)", "tree(manual)"];

/// The settings the card offers to add, in Bambu's per-object panel order
/// (quality, strength, support, others).
const OFFERED: [&str; 8] =
    ["layer_height", "wall_loops", "sparse_infill_density", "enable_support", "support_type", "brim_type", "brim_width", "fuzzy_skin"];

/// A setting's label, in the interface's language (the key itself for one
/// nudl has no name for).
fn label(key: &str) -> String {
    match key {
        "layer_height" => tr("Layer height (mm)"),
        "wall_loops" => tr("Wall loops"),
        "sparse_infill_density" => tr("Infill density"),
        "enable_support" => tr("Supports"),
        "support_type" => tr("Support type"),
        "brim_type" => tr("Brim"),
        "brim_width" => tr("Brim width (mm)"),
        "brim_object_gap" => tr("Brim gap (mm)"),
        "wall_generator" => tr("Wall generator"),
        "seam_position" => tr("Seam position"),
        "top_shell_layers" => tr("Top layers"),
        "bottom_shell_layers" => tr("Bottom layers"),
        "support_threshold_angle" => tr("Support angle (°)"),
        "support_on_build_plate_only" => tr("Supports on the plate only"),
        "fuzzy_skin" => tr("Fuzzy skin"),
        _ => return key.to_owned(),
    }
    .to_owned()
}

/// The choices of a setting shown as a list, with the values they write.
fn choices(key: &str) -> Option<(Vec<String>, &'static [&'static str])> {
    match key {
        "enable_support" | "support_on_build_plate_only" => Some((vec![tr("Off").to_string(), tr("On").to_string()], &["0", "1"])),
        "support_type" => Some((
            vec![tr("Normal (auto)").to_string(), tr("Tree (auto)").to_string(), tr("Normal (manual)").to_string(), tr("Tree (manual)").to_string()],
            &SUPPORT_TYPES,
        )),
        "brim_type" => Some((
            vec![
                tr("Auto").to_string(),
                tr("No brim").to_string(),
                tr("Outer brim only").to_string(),
                tr("Inner brim only").to_string(),
                tr("Outer and inner brim").to_string(),
            ],
            &BRIMS,
        )),
        "fuzzy_skin" => Some((
            vec![
                tr("None (allow paint)").to_string(),
                tr("Contour").to_string(),
                tr("Contour and hole").to_string(),
                tr("All walls").to_string(),
                tr("Disabled").to_string(),
            ],
            crate::settings::FUZZY_SKIN_TYPES,
        )),
        _ => None,
    }
}

/// Why a setting does not apply as it is (empty when it does).
fn note(key: &str) -> String {
    if nudl_profile::OBJECT_KEYS_PLATE_ONLY.iter().any(|(k, _)| *k == key) {
        return tr("Not applied per object: nudl prints it with the plate's setting.").to_owned();
    }
    if !nudl_profile::is_object_key(key) && !nudl_profile::is_region_key(key) {
        return tr("Not an object setting: Bambu Studio ignores it too.").to_owned();
    }
    String::new()
}

/// An option's value in a configuration, as text (an array's first entry).
fn text_of(raw: &nudl_profile::RawConfig, key: &str) -> String {
    match raw.get(key) {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(a)) => a.first().map_or_else(String::new, |v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)),
        Some(v) => v.to_string(),
        None => String::new(),
    }
}

/// `value` cleaned as Bambu writes it, or `None` when it is no value for
/// `key` (a number field given text). A layer height is kept within the
/// printer's `(min, max)` layer heights, as Bambu's settings adjust it (one
/// too small becomes the minimum).
fn checked(key: &str, value: &str, layers: (f64, f64)) -> Option<String> {
    let v = value.trim();
    if v.is_empty() {
        return None;
    }
    match key {
        "layer_height" => v.parse::<f64>().ok().filter(|x| x.is_finite()).map(|x| {
            let x = if x < 1e-4 { layers.0 } else { x.clamp(layers.0, layers.1) };
            format!("{}", (x * 1000.0).round() / 1000.0)
        }),
        "brim_width" | "brim_object_gap" => v.parse::<f64>().ok().filter(|x| *x >= 0.0).map(|x| format!("{x}")),
        "wall_loops" | "top_shell_layers" | "bottom_shell_layers" | "support_threshold_angle" => v.parse::<u32>().ok().map(|x| x.to_string()),
        "sparse_infill_density" => {
            let n = v.trim_end_matches('%').trim().parse::<f64>().ok().filter(|x| (0.0..=100.0).contains(x))?;
            Some(format!("{n}%"))
        }
        _ => Some(v.to_owned()),
    }
}

impl App {
    /// The card's rows for the main selected object, and what can still be
    /// added (an edit applies to every selected object).
    pub(super) fn refresh_object_settings(&self) {
        let st = self.st.borrow();
        let one = st.selected();
        let (rows, addable): (Vec<ObjectSetting>, Vec<SharedString>) = match one.map(|i| &st.objects[i]) {
            None => (Vec::new(), Vec::new()),
            Some(o) => {
                let mut rows: Vec<ObjectSetting> = o
                    .settings
                    .iter()
                    .map(|(k, v)| {
                        let (list, values) = choices(k).map_or((Vec::new(), &[][..]), |(l, v)| (l, v));
                        ObjectSetting {
                            key: k.into(),
                            label: label(k).into(),
                            value: v.into(),
                            choice: values.iter().position(|x| *x == v.trim()).and_then(|p| i32::try_from(p).ok()).unwrap_or(0),
                            choices: ModelRc::new(VecModel::from(list.into_iter().map(SharedString::from).collect::<Vec<_>>())),
                            note: note(k).into(),
                            fixed: false,
                        }
                    })
                    .collect();
                // Layer ranges: shown, removed whole (`range:<n>`).
                for (n, r) in o.layer_ranges.iter().enumerate() {
                    let what: Vec<String> = r.settings.iter().map(|(k, v)| format!("{} {v}", label(k))).collect();
                    rows.push(ObjectSetting {
                        key: format!("range:{n}").into(),
                        label: fill(tr("Layers {}–{} mm"), &[&format!("{:.2}", r.min_z), &format!("{:.2}", r.max_z)]).into(),
                        value: what.join(", ").into(),
                        choice: 0,
                        choices: ModelRc::default(),
                        note: SharedString::new(),
                        fixed: true,
                    });
                }
                let addable = OFFERED
                    .iter()
                    .filter(|k| !o.settings.iter().any(|(s, _)| s == *k))
                    .map(|k| label(k).into())
                    .collect();
                (rows, addable)
            }
        };
        self.ui.set_object_settings(ModelRc::new(VecModel::from(rows)));
        self.ui.set_object_settings_addable(ModelRc::new(VecModel::from(addable)));
    }

    /// The selected objects' settings (every one, or only the main one's
    /// when `all` is false) changed by `edit`, as one undo step, then the
    /// plate sliced again.
    fn edit_object_settings(self: &Rc<Self>, all: bool, edit: impl Fn(&mut nudl_model::Object)) {
        let which: Vec<usize> = {
            let st = self.st.borrow();
            if all { st.selection.clone() } else { st.selected().into_iter().collect() }
        };
        if which.is_empty() {
            return;
        }
        self.checkpoint();
        {
            let mut st = self.st.borrow_mut();
            for i in which {
                edit(&mut st.objects[i]);
            }
        }
        self.plate_changed();
        self.refresh_object_settings();
    }

    /// Sets `key` to `value` on the selected objects (added when missing).
    fn set_object_setting(self: &Rc<Self>, key: &str, value: String) {
        self.edit_object_settings(true, |o| {
            let mut s = o.settings.as_ref().clone();
            match s.iter_mut().find(|(k, _)| k == key) {
                Some(e) => e.1.clone_from(&value),
                None => s.push((key.to_owned(), value.clone())),
            }
            o.settings = Arc::new(s);
        });
    }

    pub(super) fn object_setting_edited(self: &Rc<Self>, key: &str, value: &str) {
        let (_, min, max) = nudl_profile::layer_limits(&self.effective());
        match checked(key, value, (min, max)) {
            Some(v) => self.set_object_setting(key, v),
            // Not a value: the row shows what it was.
            None => self.refresh_object_settings(),
        }
    }

    pub(super) fn object_setting_picked(self: &Rc<Self>, key: &str, index: i32) {
        let Some((_, values)) = choices(key) else { return };
        let Some(v) = usize::try_from(index).ok().and_then(|i| values.get(i)) else { return };
        self.set_object_setting(key, (*v).to_owned());
    }

    pub(super) fn object_setting_removed(self: &Rc<Self>, key: &str) {
        if let Some(n) = key.strip_prefix("range:").and_then(|n| n.parse::<usize>().ok()) {
            // The main object's range (the ranges shown are its).
            self.edit_object_settings(false, |o| {
                let mut r = o.layer_ranges.as_ref().clone();
                if n < r.len() {
                    r.remove(n);
                }
                o.layer_ranges = Arc::new(r);
            });
            return;
        }
        self.edit_object_settings(true, |o| {
            let s: Vec<(String, String)> = o.settings.iter().filter(|(k, _)| k != key).cloned().collect();
            o.settings = Arc::new(s);
        });
    }

    /// Adds the `index`-th setting still to add, at the plate's value.
    pub(super) fn object_setting_added(self: &Rc<Self>, index: i32) {
        let missing: Vec<&str> = {
            let st = self.st.borrow();
            let Some(i) = st.selected() else { return };
            OFFERED.iter().copied().filter(|k| !st.objects[i].settings.iter().any(|(s, _)| s == k)).collect()
        };
        let Some(key) = usize::try_from(index).ok().and_then(|i| missing.get(i)).copied() else { return };
        let raw = self.effective();
        let mut value = text_of(&raw, key);
        if key == "enable_support" {
            // Adding supports to an object means turning them on.
            value = if raw.bool_or(key, false) { "0" } else { "1" }.to_owned();
        }
        if value.is_empty() {
            value = choices(key).map_or_else(String::new, |(_, v)| v[0].to_owned());
        }
        self.set_object_setting(key, value);
    }

    /// `--screenshot <dir> --only objects --open <project>` (also `--phone`,
    /// `--lang es`): the first object with settings of its own selected and
    /// its card (`objsettings.png`; on the phone its sheet,
    /// `phone-objsettings.png`), its layer height set to 0.16 mm
    /// (`-edited.png`; undone and redone, `objects shot:` lines say ok or
    /// WRONG), the toolpaths (`-paths.png`), then the project saved as a
    /// 3MF and read back with its objects' settings.
    pub(super) fn objects_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        use std::time::Duration;
        let phone = self.ui.get_phone();
        let prefix = if phone { "phone-objsettings" } else { "objsettings" };
        let mut wait = Duration::from_millis(800);
        match step {
            0 => {
                let busy = {
                    let st = self.st.borrow();
                    st.arranging || !st.loads.idle()
                };
                if busy || self.st.borrow().objects.is_empty() {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                let i = {
                    let st = self.st.borrow();
                    st.objects.iter().position(|o| !o.settings.is_empty() || !o.layer_ranges.is_empty()).unwrap_or(0)
                };
                self.ui.set_show_paths(false);
                self.select(Some(i));
                if phone {
                    self.ui.set_phone_object_sheet(true);
                }
                self.request_render();
            }
            1 => {
                // The sheet is up: down to its own settings.
                self.ui.set_object_sheet_end(self.ui.get_object_sheet_end() + 1);
                wait = Duration::from_millis(400);
            }
            2 => {
                save(&format!("{prefix}.png"));
                let before = self.selected_settings();
                self.object_setting_edited("layer_height", "0.16");
                let after = self.selected_settings();
                let set = after.iter().any(|(k, v)| k == "layer_height" && v == "0.16");
                self.scene_undo(false);
                let undone = self.selected_settings() == before;
                self.scene_undo(true);
                let redone = self.selected_settings() == after;
                let ok = |b: bool| if b { "ok" } else { "WRONG" };
                eprintln!(
                    "[nudl-gui] objects shot: layer height set {}, undone {}, redone {} ({})",
                    ok(set),
                    ok(undone),
                    ok(redone),
                    after.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(" ")
                );
                // Several selected: one edit for all, one undo step.
                let main = self.st.borrow().selected();
                let all_before: Vec<_> = self.st.borrow().objects.iter().map(|o| o.settings.clone()).collect();
                self.select_all();
                self.object_setting_edited("wall_loops", "3");
                let all_set = self.st.borrow().objects.iter().all(|o| o.settings.iter().any(|(k, v)| k == "wall_loops" && v == "3"));
                self.scene_undo(false);
                let all_undone = self.st.borrow().objects.iter().zip(&all_before).all(|(o, b)| o.settings == *b);
                eprintln!(
                    "[nudl-gui] objects shot: {} selected, wall loops set on all {}, undone in one step {}",
                    all_before.len(),
                    ok(all_set),
                    ok(all_undone)
                );
                self.select(main);
                self.ui.set_object_sheet_end(self.ui.get_object_sheet_end() + 1);
            }
            3 => {
                save(&format!("{prefix}-edited.png"));
                self.ui.set_phone_object_sheet(false);
                self.ui.set_show_paths(true);
                self.request_render();
                wait = Duration::ZERO;
            }
            4 => {
                // The slice is in: every layer shown.
                let n = self.ui.get_layer_count();
                self.ui.set_layer_lo(0);
                self.ui.set_layer_hi((n - 1).max(0));
                self.update_layer_label();
                self.request_render();
                eprintln!("[nudl-gui] objects shot: {n} layers");
            }
            _ => {
                save(&format!("{prefix}-paths.png"));
                self.shot_save_object_settings();
                let _ = slint::quit_event_loop();
                return;
            }
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
            s.wait_slice = wait.is_zero();
        }
        if wait.is_zero() {
            self.shot_kick();
        } else {
            self.next_shot(wait);
        }
    }

    fn selected_settings(&self) -> Vec<(String, String)> {
        let st = self.st.borrow();
        st.selected().map(|i| st.objects[i].settings.as_ref().clone()).unwrap_or_default()
    }

    /// The plate saved as a Bambu Studio compatible 3MF in the shots'
    /// folder and read back: each object's settings and layer ranges the
    /// same.
    fn shot_save_object_settings(&self) {
        let Some(dir) = self.shots.borrow().as_ref().map(|s| s.dir.clone()) else { return };
        let path = dir.join("objsettings.3mf");
        let (objects, plates, plate_of, layout, bed) = {
            let st = self.st.borrow();
            (st.objects.clone(), st.plates.list.clone(), (0..st.objects.len()).map(|i| st.plate_of(i)).collect::<Vec<_>>(), st.layout(), st.bed)
        };
        let settings = nudl_gcode::export::project_settings_config(&self.effective(), bed.bambu_name());
        let save = nudl_model::plates::SavePlates { layout, plates: &plates, plate_of: &plate_of, machine_gcodes: ("", "") };
        let res = super::paint_mode::save_project_file(&objects, &save, Some(&settings), &path);
        let back = res.as_ref().ok().and_then(|()| nudl_model::plates::load_project(&path, &layout).ok());
        let same = back.as_ref().is_some_and(|b| {
            let key = |o: &nudl_model::Object| (o.name.clone(), o.settings.as_ref().clone(), o.layer_ranges.as_ref().clone());
            let mut a: Vec<_> = b.objects.iter().map(key).collect();
            let mut c: Vec<_> = objects.iter().map(key).collect();
            a.sort_by(|x, y| x.0.cmp(&y.0));
            c.sort_by(|x, y| x.0.cmp(&y.0));
            a == c
        });
        eprintln!(
            "[nudl-gui] objects shot: {} saved and read back: {}",
            path.display(),
            if same { "same object settings" } else { "settings DIFFER" }
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_checked_as_bambu_writes_them() {
        // The A1's layer heights: 0.08 to 0.28 mm.
        let a1 = (0.08, 0.28);
        assert_eq!(checked("layer_height", " 0.12 ", a1).as_deref(), Some("0.12"));
        // Kept within the printer's limits, as Bambu adjusts it.
        assert_eq!(checked("layer_height", "0", a1).as_deref(), Some("0.08"));
        assert_eq!(checked("layer_height", "0.02", a1).as_deref(), Some("0.08"));
        assert_eq!(checked("layer_height", "0.5", a1).as_deref(), Some("0.28"));
        assert_eq!(checked("layer_height", "abc", a1), None);
        assert_eq!(checked("sparse_infill_density", "40", a1), Some("40%".to_owned()));
        assert_eq!(checked("sparse_infill_density", "140%", a1), None);
        assert_eq!(checked("wall_loops", "3", a1), Some("3".to_owned()));
        assert_eq!(checked("seam_position", "back", a1), Some("back".to_owned()));
        // Every offered setting has a name, and lists keep their values.
        for k in OFFERED {
            assert_ne!(label(k), k);
            if let Some((l, v)) = choices(k) {
                assert_eq!(l.len(), v.len());
            }
        }
        assert!(note("support_speed").starts_with("Not applied"));
        assert!(note("layer_height").is_empty() && note("wall_loops").is_empty());
        assert!(!note("initial_layer_print_height").is_empty());
    }
}
