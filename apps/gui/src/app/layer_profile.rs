//! The selected object's variable layer height (#59): Bambu's
//! `GLCanvas3D::LayersEditing`. "Adaptive" (`layer_height_profile_adaptive`
//! at the quality chosen), "Smooth" (`smooth_height_profile` with the radius
//! and "keep min") and "Reset" (the profile cleared) change
//! `Object::layer_height_profile`; the card draws the profile the object
//! slices with (`update_layer_height_profile`: its own, else its layer
//! ranges' one). Every change is an undo step and slices the plate again
//! (the slice key follows the profile), as Bambu's tool schedules its
//! background process.
//!
//! The profile is painted on the card's graph as Bambu paints on its bar
//! beside the canvas (`_perform_layer_editing_action`): the left button adds
//! detail (thinner layers), the right removes it, Shift+left goes back to the
//! layer height, Shift+right smooths, each by `adjust_layer_height_profile`
//! with the tool's strength over its band, on the press, on every move and
//! every 100 ms while held (its timer); the wheel widens or narrows the band.
//! A stroke edits a copy, drawn live; its release sets the object's profile
//! as one undo step and slices once (`accept_changes`). The band shows on the
//! graph and on the object while the pointer is over the graph. The phone
//! picks the action from a selector and the band from a slider.

use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;

use nudl_engine::layer_profile::{self, LayerHeightEditAction, SlicingParams};
use nudl_engine::LayerHeightRange;

use super::App;
use super::history::Snapshot;
use crate::i18n::{fill, tr};

/// `LayersEditing::strength`: how much one action changes a layer, mm.
const STRENGTH: f64 = 0.005;
/// `LayersEditing::band_width`'s default, mm.
pub(super) const BAND_WIDTH: f64 = 2.0;
/// The band's limits under the wheel (`on_mouse_wheel`), mm.
const BAND_MIN: f64 = 1.5;
const BAND_MAX: f64 = 10.0;
/// `_start_timer`: the action again every 100 ms while the button is held.
const REPEAT: std::time::Duration = std::time::Duration::from_millis(100);

/// A profile's layer height at `z`, interpolated between its points.
fn height_at(p: &[f64], z: f64) -> f64 {
    let pts = p.as_chunks::<2>().0;
    if pts.is_empty() {
        return 0.0;
    }
    let k = pts.iter().position(|q| q[0] > z).unwrap_or(pts.len() - 1).max(1).min(pts.len() - 1);
    if k == 0 {
        return pts[0][1];
    }
    let ([z1, h1], [z2, h2]) = (pts[k - 1], pts[k]);
    if z2 > z1 { h1 + (h2 - h1) * ((z - z1) / (z2 - z1)).clamp(0.0, 1.0) } else { h2 }
}

/// Bambu's action for a button and Shift (`_perform_layer_editing_action`):
/// Shift and right smooths, Shift alone reduces to the layer height, right
/// alone thickens, left alone thins.
fn bambu_action(right: bool, shift: bool) -> LayerHeightEditAction {
    match (shift, right) {
        (true, true) => LayerHeightEditAction::Smooth,
        (true, false) => LayerHeightEditAction::Reduce,
        (false, true) => LayerHeightEditAction::Increase,
        (false, false) => LayerHeightEditAction::Decrease,
    }
}

/// The band after a wheel step of `delta` (`on_mouse_wheel`: 10% per notch,
/// up widens, between 1.5 and 10 mm).
fn band_after_wheel(band: f64, delta: f32) -> f64 {
    let notch = if delta > 0.0 {
        1.0
    } else if delta < 0.0 {
        -1.0
    } else {
        0.0
    };
    (band * (1.0 + 0.1 * notch)).clamp(BAND_MIN, BAND_MAX)
}

/// A stroke on the graph (Bambu's `LayersEditing` while `Editing`): the
/// object, its parameters, the profile being edited, the action and where,
/// and the scene before it (its undo step).
pub(super) struct Stroke {
    object: usize,
    /// Which object that was when the stroke began ([`Target::is`]).
    target: Target,
    params: SlicingParams,
    profile: Vec<f64>,
    action: LayerHeightEditAction,
    z: f64,
    before: Snapshot,
}

/// What tells the object a stroke began on from any other that comes to
/// stand at its index (a deletion shifts them, an undo puts others back):
/// its mesh, its place and the profile it had.
struct Target {
    mesh: Arc<sc_mesh_core::IndexedMesh>,
    placement: nudl_model::Placement,
    profile: Arc<Vec<f64>>,
}

impl Target {
    fn of(o: &nudl_model::Object) -> Self {
        Self { mesh: o.mesh.clone(), placement: o.placement, profile: o.layer_height_profile.clone() }
    }

    /// Whether `o` is still that object as it was (copies share the mesh,
    /// not the place).
    fn is(&self, o: &nudl_model::Object) -> bool {
        Arc::ptr_eq(&self.mesh, &o.mesh) && self.placement == o.placement && Arc::ptr_eq(&self.profile, &o.layer_height_profile)
    }
}

impl Stroke {
    /// One action (`LayersEditing::adjust_layer_height_profile`).
    fn act(&mut self, band: f64) {
        layer_profile::adjust_layer_height_profile(&self.params, &mut self.profile, self.z, STRENGTH, band, self.action);
    }
}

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
        let Some((i, mut c)) = one.and_then(|i| self.layer_profile_of(i).map(|c| (i, c))) else {
            self.ui.set_layer_profile_graph("".into());
            return;
        };
        // A stroke shows what it has made so far.
        if let Some(s) = self.layer_stroke.borrow().as_ref().filter(|s| s.object == i) {
            c.profile.clone_from(&s.profile);
        }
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
        let band = self.layer_band.get();
        self.ui.set_layer_profile_band_mm(band as f32);
        self.ui.set_layer_profile_band_frac((band / p.object_height) as f32);
    }

    /// The band at `frac` (0 bottom .. 1 top) of the main selected object's
    /// height on the graph and on the object, or hidden (`frac` < 0).
    pub(super) fn layer_paint_hover(&self, frac: f32) {
        let height = {
            let st = self.st.borrow();
            st.selected().filter(|_| st.selection.len() == 1).and_then(|i| st.world.get(i)).map(|w| w.max[2] - w.min[2])
        };
        let band = match height {
            Some(h) if frac >= 0.0 => Some([(f64::from(frac.min(1.0)) * h) as f32, self.layer_band.get() as f32]),
            _ => None,
        };
        self.ui.set_layer_profile_cursor(if band.is_some() { frac.min(1.0) } else { -1.0 });
        self.renderer.borrow_mut().set_layer_band(band);
        self.request_render();
    }

    /// A press on the graph (`right`: the right button, `shift`: held) at
    /// `frac` of the object's height: Bambu's `LayersEditing` starts
    /// `Editing`, acts once and then every 100 ms while held.
    pub(super) fn layer_paint_start(self: &Rc<Self>, right: bool, shift: bool, frac: f32) {
        // A stroke never ended (its graph went away while held): dropped.
        self.layer_paint_abort();
        let Some(i) = ({
            let st = self.st.borrow();
            if st.selection.len() == 1 { st.selected() } else { None }
        }) else {
            return;
        };
        let Some(c) = self.layer_profile_of(i) else { return };
        let target = Target::of(&self.st.borrow().objects[i]);
        let mut stroke = Stroke {
            object: i,
            target,
            params: c.params,
            profile: c.profile,
            action: bambu_action(right, shift),
            z: f64::from(frac.clamp(0.0, 1.0)) * c.params.object_height,
            before: self.snapshot(),
        };
        stroke.act(self.layer_band.get());
        *self.layer_stroke.borrow_mut() = Some(stroke);
        let app = Rc::downgrade(self);
        self.layer_timer.start(slint::TimerMode::Repeated, REPEAT, move || {
            if let Some(app) = app.upgrade() {
                app.layer_paint_act(None);
            }
        });
        self.layer_paint_hover(frac);
        self.refresh_layer_profile();
    }

    /// A move while pressed: the action (Shift may change) at the new Z.
    pub(super) fn layer_paint_move(&self, right: bool, shift: bool, frac: f32) {
        if self.layer_stroke.borrow().is_none() {
            return;
        }
        self.layer_paint_act(Some((bambu_action(right, shift), frac)));
        // Bambu's `_start_timer` on every drag event restarts its timer: it
        // repeats only once the mouse rests 100 ms.
        self.layer_timer.restart();
        self.layer_paint_hover(frac);
    }

    /// One action of the stroke: where and how `to` says (a move), else as
    /// the last one (the timer).
    fn layer_paint_act(&self, to: Option<(LayerHeightEditAction, f32)>) {
        {
            let mut stroke = self.layer_stroke.borrow_mut();
            let Some(s) = stroke.as_mut() else { return };
            if let Some((action, frac)) = to {
                s.action = action;
                s.z = f64::from(frac.clamp(0.0, 1.0)) * s.params.object_height;
            }
            s.act(self.layer_band.get());
        }
        self.refresh_layer_profile();
    }

    /// The release (`accept_changes`): the object takes the stroke's
    /// profile, one undo step, one slice.
    pub(super) fn layer_paint_end(self: &Rc<Self>) {
        self.layer_timer.stop();
        let Some(s) = self.layer_stroke.borrow_mut().take() else { return };
        self.layer_band_hide();
        // Not the object it began on any more: nothing is recorded.
        if !self.st.borrow().objects.get(s.object).is_some_and(|o| s.target.is(o)) {
            self.refresh_layer_profile();
            return;
        }
        self.record_step(s.before);
        self.st.borrow_mut().objects[s.object].layer_height_profile = Arc::new(s.profile);
        self.plate_changed();
        self.refresh_layer_profile();
    }

    /// Drops a stroke under way, nothing recorded, and hides its band: the
    /// scene changes under it (an edit, an undo, another selection, another
    /// plate), or its graph went away while the button was held (Slint does
    /// not tell a grabber that is destroyed).
    pub(super) fn layer_paint_abort(&self) {
        self.layer_timer.stop();
        let had = self.layer_stroke.borrow_mut().take().is_some();
        // Also a band only hovered: it would stay on the next selection.
        if had || self.ui.get_layer_profile_cursor() >= 0.0 {
            self.layer_band_hide();
        }
        if had {
            self.refresh_layer_profile();
        }
    }

    /// The band off the graph and the object.
    fn layer_band_hide(&self) {
        self.ui.set_layer_profile_cursor(-1.0);
        self.renderer.borrow_mut().set_layer_band(None);
        self.request_render();
    }

    /// The wheel over the graph: the band 10% wider or narrower.
    pub(super) fn layer_band_wheel(&self, delta: f32) {
        self.layer_band.set(band_after_wheel(self.layer_band.get(), delta));
        self.layer_band_changed();
    }

    /// The phone's band slider, mm.
    pub(super) fn layer_band_set(&self, mm: f32) {
        self.layer_band.set(f64::from(mm).clamp(BAND_MIN, BAND_MAX));
        self.layer_band_changed();
    }

    fn layer_band_changed(&self) {
        self.refresh_layer_profile();
        let frac = self.ui.get_layer_profile_cursor();
        if frac >= 0.0 {
            self.layer_paint_hover(frac);
        }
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
    /// Smooth (`-edited.png`), a stroke painted at mid height with the left
    /// button (on the phone the "Thinner" action) held a while
    /// (`-paint.png`: the band on the graph and the object), released as one
    /// undo step, its slice (`-paths.png`, the layer count logged), and the
    /// project saved as a 3MF and read back with the profile.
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
                // A stroke at mid height, held (Bambu's timer acts on).
                if phone {
                    self.ui.set_layer_paint_mode(1);
                }
                self.layer_paint_hover(0.5);
                self.layer_paint_start(false, false, 0.5);
                self.layer_paint_move(false, false, 0.52);
                wait = Duration::from_millis(600);
            }
            3 => {
                save(&format!("{prefix}-paint.png"));
                let before = profile(self);
                let held = self.layer_stroke.borrow().is_some();
                let key = self.plate_keys();
                self.layer_paint_end();
                let painted = profile(self);
                let height = {
                    let st = self.st.borrow();
                    st.selected().and_then(|i| st.world.get(i)).map_or(1.0, |w| w.max[2] - w.min[2])
                };
                let z = 0.51 * height;
                let base = if before.is_empty() { 0.2 } else { height_at(&before, z) };
                let thinner = height_at(&painted, z) < base - 2.0 * STRENGTH;
                let stale = self.plate_keys() != key;
                self.scene_undo(false);
                let undone = profile(self) == before;
                self.scene_undo(true);
                let redone = profile(self) == painted;
                eprintln!(
                    "[nudl-gui] layers shot: paint stroke held {}, thinner at mid height {} ({:.4} from {:.4} mm), slice stale {}, one undo step {}, redone {}",
                    ok(held),
                    ok(thinner),
                    height_at(&painted, z),
                    base,
                    ok(stale),
                    ok(undone),
                    ok(redone)
                );
                self.layers_shot_aborts();
                self.layer_paint_hover(-1.0);
                self.ui.set_layer_paint_mode(0);
            }
            4 => {
                save(&format!("{prefix}-edited.png"));
                // Closing the sheet turns the phone's paint action off.
                if phone {
                    self.ui.set_layer_paint_mode(1);
                }
                self.ui.set_phone_object_sheet(false);
                self.ui.set_show_paths(true);
                self.request_render();
                wait = Duration::ZERO;
            }
            5 => {
                if phone {
                    eprintln!("[nudl-gui] layers shot: sheet closed, paint action off {}", ok(self.ui.get_layer_paint_mode() == 0));
                }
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

    /// Strokes cut off by the scene changing under them (`layers shot:
    /// abort` lines): each is dropped with nothing recorded, its timer and
    /// band gone, and its late release changes nothing.
    fn layers_shot_aborts(self: &Rc<Self>) {
        let ok = |b: bool| if b { "ok" } else { "WRONG" };
        let profiles = |app: &App| app.st.borrow().objects.iter().map(|o| o.layer_height_profile.clone()).collect::<Vec<_>>();
        let gone = |app: &App| app.layer_stroke.borrow().is_none() && !app.layer_timer.running() && app.ui.get_layer_profile_cursor() < 0.0;
        // Ctrl+Z while held: the undo stands, the release adds nothing.
        let before = profiles(self);
        self.layer_paint_start(false, false, 0.5);
        self.scene_undo(false);
        let dropped = gone(self);
        let undone = profiles(self);
        self.layer_paint_end();
        let kept = profiles(self) == undone && undone != before;
        self.scene_undo(true);
        let redone = profiles(self) == before;
        eprintln!(
            "[nudl-gui] layers shot: abort on undo: dropped {}, release records nothing {}, redo intact {}",
            ok(dropped),
            ok(kept),
            ok(redone)
        );
        // Another selection while held (Ctrl+A, Escape): dropped, the band
        // off, the phone's action back to none.
        let main = self.st.borrow().selected();
        self.layer_paint_start(false, false, 0.5);
        self.ui.set_layer_paint_mode(1);
        self.select_all();
        let dropped = gone(self) && self.ui.get_layer_paint_mode() == 0;
        self.layer_paint_end();
        eprintln!(
            "[nudl-gui] layers shot: abort on selection: dropped {}, release records nothing {}",
            ok(dropped),
            ok(profiles(self) == before)
        );
        self.select(main);
        // Deleted while held: no other object takes the profile.
        let count = self.st.borrow().objects.len();
        self.layer_paint_start(false, false, 0.5);
        self.delete_selected();
        let dropped = gone(self);
        let rest = profiles(self);
        self.layer_paint_start(false, false, 0.5);
        self.layer_paint_end();
        let untouched = profiles(self) == rest;
        self.scene_undo(false);
        eprintln!(
            "[nudl-gui] layers shot: abort on delete: dropped {}, release records nothing {}, undo brings it back {}",
            ok(dropped),
            ok(untouched),
            ok(self.st.borrow().objects.len() == count && profiles(self) == before)
        );
        self.select(main);
        // A stroke whose graph went away (never released): the next press
        // drops it and paints anew, one undo step.
        self.layer_paint_start(false, false, 0.5);
        self.layer_paint_start(false, false, 0.3);
        self.layer_paint_end();
        let painted = profiles(self);
        self.scene_undo(false);
        let one_step = profiles(self) == before;
        self.scene_undo(true);
        eprintln!(
            "[nudl-gui] layers shot: stale stroke dropped by the next press {}, one undo step {}",
            ok(painted != before && self.layer_stroke.borrow().is_none()),
            ok(one_step && profiles(self) == painted)
        );
        self.scene_undo(false);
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
        let save = nudl_model::plates::SavePlates { layout, plates: &plates, plate_of: &plate_of, machine_gcodes: ("", "") };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn a1(height: f64) -> SlicingParams {
        SlicingParams { layer_height: 0.2, first_object_layer_height: 0.2, min_layer_height: 0.08, max_layer_height: 0.28, object_height: height }
    }

    use super::height_at as at;

    /// A stroke's object is told from any other that comes to its index: a
    /// copy (same mesh, another place), the object after a deletion, the
    /// same object with another profile.
    #[test]
    fn a_stroke_knows_its_object() {
        let mesh = nudl_model::Object::new("a".into(), cube(), [50.0, 50.0]);
        let mut copy = mesh.clone();
        copy.placement.position = [90.0, 50.0];
        let other = nudl_model::Object::new("b".into(), cube(), [130.0, 50.0]);
        let t = Target::of(&mesh);
        assert!(t.is(&mesh.clone()));
        assert!(!t.is(&copy));
        assert!(!t.is(&other));
        let mut repainted = mesh.clone();
        repainted.layer_height_profile = Arc::new(vec![0.0, 0.2, 10.0, 0.2]);
        assert!(!t.is(&repainted));
    }

    fn cube() -> sc_mesh_core::IndexedMesh {
        crate::geometry::cuboid([0.0; 3], [10.0; 3])
    }

    #[test]
    fn buttons_and_shift_are_bambus_actions() {
        assert_eq!(bambu_action(false, false), LayerHeightEditAction::Decrease);
        assert_eq!(bambu_action(true, false), LayerHeightEditAction::Increase);
        assert_eq!(bambu_action(false, true), LayerHeightEditAction::Reduce);
        assert_eq!(bambu_action(true, true), LayerHeightEditAction::Smooth);
    }

    #[test]
    fn the_wheel_sizes_the_band_by_a_tenth_within_its_limits() {
        assert!((band_after_wheel(BAND_WIDTH, 120.0) - 2.2).abs() < 1e-12);
        assert!((band_after_wheel(BAND_WIDTH, -3.0) - 1.8).abs() < 1e-12);
        assert!((band_after_wheel(BAND_WIDTH, 0.0) - BAND_WIDTH).abs() < 1e-12);
        assert!((band_after_wheel(9.5, 1.0) - BAND_MAX).abs() < 1e-12);
        assert!((band_after_wheel(1.6, -1.0) - BAND_MIN).abs() < 1e-12);
    }

    /// A press and three timer ticks at mid height with the left button: four
    /// actions of `STRENGTH` thin the layers there, nothing outside the
    /// band; Shift+left brings them back towards the layer height; the right
    /// button thickens.
    #[test]
    fn strokes_change_the_profile_inside_the_band_only() {
        let params = a1(20.0);
        let plain = layer_profile::layer_height_profile_from_ranges(&params, &[]);
        let mut p = plain.clone();
        let stroke = |p: &mut Vec<f64>, action, n| {
            for _ in 0..n {
                layer_profile::adjust_layer_height_profile(&params, p, 10.0, STRENGTH, BAND_WIDTH, action);
            }
        };
        stroke(&mut p, bambu_action(false, false), 4);
        assert!((at(&p, 10.0) - (0.2 - 4.0 * STRENGTH)).abs() < 1e-4, "{}", at(&p, 10.0));
        assert!((at(&p, 5.0) - 0.2).abs() < 1e-9 && (at(&p, 15.0) - 0.2).abs() < 1e-9);
        assert!((p[p.len() - 2] - 20.0).abs() < 1e-9);
        stroke(&mut p, bambu_action(false, true), 2);
        assert!((at(&p, 10.0) - (0.2 - 2.0 * STRENGTH)).abs() < 1e-4, "{}", at(&p, 10.0));
        stroke(&mut p, bambu_action(true, false), 6);
        assert!(at(&p, 10.0) > 0.2 + 3.0 * STRENGTH, "{}", at(&p, 10.0));
    }
}
