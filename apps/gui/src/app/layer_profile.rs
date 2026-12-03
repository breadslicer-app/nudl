//! The selected object's variable layer height (#59): Bambu's
//! `GLCanvas3D::LayersEditing` without its mouse painting. "Adaptive"
//! (`layer_height_profile_adaptive` at the quality chosen), "Smooth"
//! (`smooth_height_profile` with the radius and "keep min") and "Reset" (the
//! profile cleared) change `Object::layer_height_profile`; the card draws
//! the profile the object slices with (`update_layer_height_profile`: its
//! own, else its layer ranges' one). Every change is an undo step and slices
//! the plate again (the slice key follows the profile), as Bambu's tool
//! schedules its background process.

use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;

use nudl_engine::layer_profile::{self, SlicingParams};
use nudl_engine::LayerHeightRange;

use super::App;
use crate::i18n::{fill, tr};

/// What the card needs of one object: its slicing parameters, the profile
/// it slices with, and whether its own was dropped for a height outside
/// the nozzle's range.
struct Current {
    params: SlicingParams,
    profile: Vec<f64>,
    reset: bool,
}

impl App {
    /// The main selected object's parameters and profile, with its own
    /// settings over the plate's (as the slicer groups it).
    fn layer_profile_of(&self, i: usize) -> Option<Current> {
        let mut raw = self.effective();
        let st = self.st.borrow();
        let o = st.objects.get(i)?;
        let w = st.world.get(i)?;
        raw.apply_object_settings(&nudl_profile::effective_overrides(&raw, st.bed, &o.settings));
        let cfg = nudl_profile::PrintConfig::from_raw(&raw, st.bed).ok()?;
        let height = w.max[2] - w.min[2];
        if height.is_nan() || height <= 0.0 {
            return None;
        }
        let params = SlicingParams::new(&cfg, height);
        let ranges: Vec<LayerHeightRange> = nudl_model::volumes::range_heights(&o.layer_ranges)
            .into_iter()
            .map(|(min_z, max_z, height)| LayerHeightRange { min_z, max_z, height })
            .collect();
        let (profile, reset) = layer_profile::update_layer_height_profile(&params, &o.layer_height_profile, &ranges);
        Some(Current { params, profile, reset })
    }

    /// The card for the main selected object (nothing with none or several).
    pub(super) fn refresh_layer_profile(&self) {
        let one = {
            let st = self.st.borrow();
            if st.selection.len() == 1 { st.selected() } else { None }
        };
        let Some(c) = one.and_then(|i| self.layer_profile_of(i)) else {
            self.ui.set_layer_profile_graph("".into());
            return;
        };
        let p = &c.params;
        let span = (p.max_layer_height - p.min_layer_height).max(1e-9);
        let x = |h: f64| ((h - p.min_layer_height) / span * 100.0).clamp(0.0, 100.0);
        let y = |z: f64| (100.0 - z / p.object_height * 100.0).clamp(0.0, 100.0);
        let mut graph = String::new();
        for (k, pair) in c.profile.as_chunks::<2>().0.iter().enumerate() {
            let _ = write!(graph, "{} {:.3} {:.3} ", if k == 0 { 'M' } else { 'L' }, x(pair[1]), y(pair[0]));
        }
        let fixed = layer_profile::check_object_layers_fixed(p, &c.profile);
        let summary = if fixed {
            fill(tr("Every layer {} mm (the object's layer height)."), &[&format!("{}", p.layer_height)])
        } else {
            let (lo, hi) = c
                .profile
                .as_chunks::<2>()
                .0
                .iter()
                .skip(1)
                .fold((f64::MAX, f64::MIN), |(lo, hi), pair| (lo.min(pair[1]), hi.max(pair[1])));
            fill(tr("Variable: layers from {} to {} mm."), &[&format!("{lo:.3}"), &format!("{hi:.3}")])
        };
        // Bambu's warning when it drops a profile the nozzle cannot print.
        let note = if c.reset {
            tr("The variable layer height profile has been reset because some layer heights exceed the allowed range of the current nozzle.")
                .to_owned()
        } else {
            String::new()
        };
        self.ui.set_layer_profile_graph(graph.into());
        self.ui.set_layer_profile_base_x(x(p.layer_height) as f32);
        self.ui.set_layer_profile_top(format!("{:.1}", p.object_height).into());
        self.ui.set_layer_profile_min(format!("{}", p.min_layer_height).into());
        self.ui.set_layer_profile_max(format!("{}", p.max_layer_height).into());
        self.ui.set_layer_profile_summary(summary.into());
        self.ui.set_layer_profile_note(note.into());
        self.ui.set_layer_profile_variable(!fixed);
    }

    /// The main selected object's profile set to what `make` returns from
    /// its current one, as one undo step, then the plate sliced again.
    fn set_layer_profile(self: &Rc<Self>, make: impl FnOnce(&App, usize, &Current) -> Vec<f64>) {
        let Some(i) = ({
            let st = self.st.borrow();
            if st.selection.len() == 1 { st.selected() } else { None }
        }) else {
            return;
        };
        let Some(current) = self.layer_profile_of(i) else { return };
        let profile = make(self, i, &current);
        if *self.st.borrow().objects[i].layer_height_profile == profile {
            return;
        }
        self.checkpoint();
        self.st.borrow_mut().objects[i].layer_height_profile = Arc::new(profile);
        self.plate_changed();
        self.refresh_layer_profile();
    }

    /// Bambu's "Adaptive" (`adaptive_layer_height_profile`): from the
    /// object's mesh as it stands on the bed.
    pub(super) fn layer_profile_adaptive(self: &Rc<Self>, quality: f32) {
        self.set_layer_profile(|app, i, c| {
            let mesh = app.st.borrow().world[i].clone();
            layer_profile::layer_height_profile_adaptive(&c.params, &mesh.mesh, quality.clamp(0.0, 1.0))
        });
    }

    /// Bambu's "Smooth" (`smooth_layer_height_profile`): the profile the
    /// object slices with, smoothed.
    pub(super) fn layer_profile_smooth(self: &Rc<Self>, radius: i32, keep_min: bool) {
        let radius = u32::try_from(radius.clamp(1, 10)).unwrap_or(5);
        self.set_layer_profile(|_, _, c| layer_profile::smooth_height_profile(&c.profile, &c.params, radius, keep_min));
    }

    /// Bambu's "Reset" (`reset_layer_height_profile`): the profile cleared.
    pub(super) fn layer_profile_reset(self: &Rc<Self>) {
        self.set_layer_profile(|_, _, _| Vec::new());
    }

    /// `--screenshot <dir> --only layers --open <project>` (also `--phone`,
    /// `--lang es`): the first object selected and its card (`layers.png`;
    /// on the phone its sheet, `phone-layers.png`), then Adaptive, Smooth,
    /// Smooth with "keep min" and Reset, each checked with its undo
    /// (`layers shot:` lines say ok or WRONG), the card after Adaptive and
    /// Smooth (`-edited.png`), its slice (`-paths.png`, the layer count
    /// logged), and the project saved as a 3MF and read back with the
    /// profile.
    pub(super) fn layers_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        use std::time::Duration;
        let phone = self.ui.get_phone();
        let prefix = if phone { "phone-layers" } else { "layers" };
        let mut wait = Duration::from_millis(800);
        let ok = |b: bool| if b { "ok" } else { "WRONG" };
        let profile = |app: &App| {
            let st = app.st.borrow();
            st.selected().map(|i| st.objects[i].layer_height_profile.as_ref().clone()).unwrap_or_default()
        };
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
                self.ui.set_show_paths(false);
                self.select(Some(0));
                if phone {
                    self.ui.set_phone_object_sheet(true);
                }
                self.request_render();
            }
            1 => {
                // The sheet is up: down to the card.
                self.ui.set_object_sheet_end(self.ui.get_object_sheet_end() + 1);
                wait = Duration::from_millis(400);
            }
            2 => {
                save(&format!("{prefix}.png"));
                let loaded = profile(self);
                eprintln!("[nudl-gui] layers shot: the file's profile, {} values", loaded.len());
                let key = self.plate_keys();
                self.layer_profile_adaptive(0.3);
                let adaptive = profile(self);
                let stale = self.plate_keys() != key;
                self.scene_undo(false);
                let undone = profile(self) == loaded && self.plate_keys() == key;
                self.scene_undo(true);
                let redone = profile(self) == adaptive;
                eprintln!(
                    "[nudl-gui] layers shot: adaptive {} ({} values), slice stale {}, undone {}, redone {}",
                    ok(!adaptive.is_empty() && adaptive != loaded),
                    adaptive.len(),
                    ok(stale),
                    ok(undone),
                    ok(redone)
                );
                self.layer_profile_smooth(5, false);
                let smoothed = profile(self);
                self.layer_profile_smooth(3, true);
                let kept = profile(self);
                // "Keep min" never thickens a layer; the points stay.
                let no_thicker = kept.len() == smoothed.len() && kept.iter().zip(&smoothed).skip(1).step_by(2).all(|(k, s)| k <= s);
                self.scene_undo(false);
                eprintln!(
                    "[nudl-gui] layers shot: smoothed {}, keep min never thicker {}, undone {}",
                    ok(smoothed != adaptive && smoothed.len() == adaptive.len()),
                    ok(no_thicker && kept != smoothed),
                    ok(profile(self) == smoothed)
                );
                self.layer_profile_reset();
                let reset = profile(self).is_empty();
                self.scene_undo(false);
                eprintln!("[nudl-gui] layers shot: reset {}, undone {}", ok(reset), ok(profile(self) == smoothed));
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
                eprintln!("[nudl-gui] layers shot: {n} layers");
            }
            _ => {
                save(&format!("{prefix}-paths.png"));
                self.shot_save_layer_profiles();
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

    /// The plate saved as a Bambu Studio compatible 3MF in the shots'
    /// folder and read back: each object's profile as Bambu's `%f` keeps it.
    fn shot_save_layer_profiles(&self) {
        let Some(dir) = self.shots.borrow().as_ref().map(|s| s.dir.clone()) else { return };
        let path = dir.join("layers.3mf");
        let (objects, plates, plate_of, layout, bed) = {
            let st = self.st.borrow();
            (st.objects.clone(), st.plates.list.clone(), (0..st.objects.len()).map(|i| st.plate_of(i)).collect::<Vec<_>>(), st.layout(), st.bed)
        };
        let settings = nudl_gcode::export::project_settings_config(&self.effective(), bed.bambu_name());
        let save = nudl_model::plates::SavePlates { layout, plates: &plates, plate_of: &plate_of };
        let res = super::paint_mode::save_project_file(&objects, &save, Some(&settings), &path);
        let back = res.as_ref().ok().and_then(|()| nudl_model::plates::load_project(&path, &layout).ok());
        // `%f`: six decimals.
        let rounded = |p: &[f64]| p.iter().map(|v| format!("{v:.6}")).collect::<Vec<_>>();
        let same = back.as_ref().is_some_and(|b| {
            let key = |o: &nudl_model::Object| (o.name.clone(), rounded(&o.layer_height_profile));
            let mut a: Vec<_> = b.objects.iter().map(key).collect();
            let mut c: Vec<_> = objects.iter().map(key).collect();
            a.sort();
            c.sort();
            a == c
        });
        eprintln!(
            "[nudl-gui] layers shot: {} saved and read back: {}",
            path.display(),
            if same { "same profiles" } else { "profiles DIFFER" }
        );
    }
}
