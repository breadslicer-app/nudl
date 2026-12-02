//! `--screenshot <dir> --only allplates --open <model>...` (also `--phone`,
//! `--lang es`): "All plates" in the Toolpaths view. Each opened model goes
//! on a plate of its own (one model: `NUDL_ALL_SHOT_PLATES` plates of it, 6
//! by default, each turned its own way so each is a slice of its own; a
//! project of several plates opened as it is), plate 2
//! active; then the plates still slicing a moment after the switch
//! (`all-plates-slicing.png`), every plate's toolpaths from above
//! (`all-plates-above.png`), cut from a quarter to half the tallest plate's
//! height (`all-plates-mid.png`), from under
//! the bed (`all-plates-below.png`) and the phone's (`phone-` first). `all
//! shot:` lines give how long until every plate showed, a click on another
//! plate (ok/WRONG), the GPU memory of the previews, and the frame time with
//! one plate's toolpaths and with every plate's, from above and below.
//! Then `all check:` lines drive the App's own paths (ok/WRONG): back to one
//! plate (the previews kept), leaving while the clicked plate's preview
//! still loads (`-left.png`), the cap lowered so plates are left out and one
//! of them clicked (`-capped.png`, `-capped-picked.png`), the tallest plate
//! deleted under a range only it reached (`-deleted.png`), on the phone the
//! Printers tab and its send sheet naming the plate (`-printers.png`,
//! `-send.png`), and a sliced file
//! opened in the mode, then Model and Toolpaths again (`-sliced.png`).

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nudl_model::plates::PlateInfo;
use slint::ComponentHandle as _;

use super::App;
use super::gizmo_input::Keys;
use crate::camera::OrbitCamera;
use crate::pick;

const ABOVE: f32 = 0.55;
const UNDER: f32 = -0.5;

impl App {
    pub(super) fn all_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        let prefix = if self.ui.get_phone() { "phone-all-plates" } else { "all-plates" };
        let mut wait = Duration::from_millis(800);
        match step {
            0 => {
                let busy = {
                    let st = self.st.borrow();
                    st.arranging || !st.loads.idle() || st.filling
                };
                if busy || self.st.borrow().objects.is_empty() {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                self.all_shot_plates();
                // Into the Toolpaths view, every plate's.
                self.ui.set_show_paths(true);
                if let Some(s) = self.shots.borrow_mut().as_mut() {
                    s.slice_all_at = Some(Instant::now());
                }
                self.all_plates_picked(true);
                self.frame_plates(true);
                self.all_tilt(ABOVE);
                // The plates still slicing, a moment after the switch.
                wait = Duration::from_millis(250);
            }
            1 => {
                save(&format!("{prefix}-slicing.png"));
                // Waits for every plate's toolpaths (`shot_all_done`).
                wait = Duration::ZERO;
            }
            2 => {
                let t = self.shots.borrow_mut().as_mut().and_then(|s| s.slice_all_at.take());
                let (n, bytes) = self.renderer.borrow().preview_memory();
                let plates = self.st.borrow().plates.count();
                eprintln!(
                    "[nudl-gui] all shot: {plates} plates shown in {:.0} ms from the switch; {n} preview(s) on the GPU, {:.1} MB",
                    t.map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0),
                    bytes as f64 / 1e6
                );
                self.update_layer_label();
                self.request_render();
            }
            3 => {
                save(&format!("{prefix}-above.png"));
                // From a quarter to half the tallest plate's height: each
                // plate cut there.
                let steps = self.st.borrow().all.steps.clone();
                if let Some(top) = steps.last() {
                    let hi = super::all_plates::step_at(&steps, top / 2.0);
                    let lo = super::all_plates::step_at(&steps, top / 4.0);
                    self.ui.set_layer_lo(i32::try_from(lo).unwrap_or(0));
                    self.ui.set_layer_hi(i32::try_from(hi).unwrap_or(0));
                    self.all_layers_moved();
                    self.update_layer_label();
                    eprintln!("[nudl-gui] all shot: cut at Z {:.2}: {}", steps[hi], self.ui.get_layer_label());
                }
                self.request_render();
            }
            4 => {
                save(&format!("{prefix}-mid.png"));
                self.ui.set_layer_lo(0);
                self.ui.set_layer_hi(self.ui.get_layer_count() - 1);
                self.all_layers_moved();
                self.update_layer_label();
                self.all_tilt(UNDER);
                self.request_render();
            }
            5 => {
                save(&format!("{prefix}-below.png"));
                self.all_tilt(ABOVE);
                self.all_shot_click();
                self.request_render();
            }
            6 => {
                save(&format!("{prefix}-picked.png"));
                self.all_frame_times();
                wait = Duration::from_millis(300);
            }
            // The App's own paths, driven as a hand would, each logged as
            // an `all check:` line (ok/WRONG).
            n => match self.all_check(n - 7, prefix, save) {
                Some(w) => wait = w,
                None => {
                    let _ = slint::quit_event_loop();
                    return;
                }
            },
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
            s.wait_all_paths = wait.is_zero();
        }
        if wait.is_zero() {
            // A plate whose toolpaths never come must not hang the run: the
            // step gives up after a minute, saying which (`shot_all_done`
            // restarts the timer when they come).
            let weak = Rc::downgrade(self);
            self.shot_timer.start(slint::TimerMode::SingleShot, Duration::from_secs(60), move || {
                if let Some(app) = weak.upgrade() {
                    app.shot_all_gave_up();
                }
            });
            self.shot_all_done();
        } else {
            self.next_shot(wait);
        }
    }

    /// A minute without every plate's toolpaths: which are missing (WRONG),
    /// then the next step.
    fn shot_all_gave_up(self: &Rc<Self>) {
        if !self.shots.borrow().as_ref().is_some_and(|s| s.only_all && s.wait_all_paths) {
            return;
        }
        let keys = self.plate_keys();
        let statuses = self.plate_statuses(&keys);
        let missing: Vec<usize> = keys
            .iter()
            .zip(&statuses)
            .enumerate()
            .filter(|(_, (k, s))| {
                k.is_some_and(|k| {
                    **s != super::plates::Status::Failed && !self.renderer.borrow().has_paths(k) && !self.st.borrow().all.too_big.contains_key(&k)
                })
            })
            .map(|(p, _)| p + 1)
            .collect();
        eprintln!("[nudl-gui] all check: a minute waiting for every plate's toolpaths, plates {missing:?} still missing (WRONG)");
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.wait_all_paths = false;
        }
        self.shot_step();
    }

    /// The opened models one per plate (a project of several plates as it
    /// is), plate 2 active.
    fn all_shot_plates(self: &Rc<Self>) {
        if self.st.borrow().plates.count() < 2 {
            let models: Vec<nudl_model::Object> = {
                let st = self.st.borrow();
                let mut seen: Vec<*const sc_mesh_core::IndexedMesh> = Vec::new();
                st.objects
                    .iter()
                    .filter(|o| {
                        let at = Arc::as_ptr(&o.mesh);
                        let new = !seen.contains(&at);
                        seen.push(at);
                        new
                    })
                    .cloned()
                    .collect()
            };
            let count = if models.len() == 1 {
                std::env::var("NUDL_ALL_SHOT_PLATES").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(6).clamp(2, 36)
            } else {
                models.len().min(36)
            };
            let layout = self.st.borrow().layout();
            self.checkpoint();
            let mut st = self.st.borrow_mut();
            st.objects.clear();
            st.world.clear();
            st.selection.clear();
            st.plates.list = (0..count)
                .map(|p| PlateInfo { name: models[p % models.len()].name.clone(), ..PlateInfo::default() })
                .collect();
            for p in 0..count {
                let mut o = models[p % models.len()].clone();
                // Copies of one model turned each its own way: each plate is
                // a slice of its own (the same plate twice is one slice and
                // one preview).
                if models.len() == 1 && p > 0 {
                    o.placement.rotate(&nudl_model::rotation_from_euler_deg([0.0, 0.0, 25.0 * p as f64]));
                }
                o.placement.position = layout.centre(p);
                st.world.push(Arc::new(o.world_mesh()));
                st.objects.push(o);
            }
            st.plates.active = 1;
            drop(st);
            self.plate_changed();
        } else {
            self.set_active_plate(1);
        }
        let st = self.st.borrow();
        let per: Vec<usize> = (0..st.plates.count()).map(|p| st.objects_on(p).len()).collect();
        eprintln!("[nudl-gui] all shot: {} plates, objects per plate {per:?}, active {}", st.plates.count(), st.plates.active + 1);
    }

    /// Every plate's toolpaths are in (or the plate says why not): a step
    /// waiting for them goes on.
    pub(super) fn shot_all_done(self: &Rc<Self>) {
        if !self.shots.borrow().as_ref().is_some_and(|s| s.only_all && s.wait_all_paths) {
            return;
        }
        let keys = self.plate_keys();
        let statuses = self.plate_statuses(&keys);
        let left = keys.iter().zip(&statuses).any(|(k, s)| {
            let Some(k) = k else { return false };
            *s != super::plates::Status::Failed
                && !self.renderer.borrow().has_paths(*k)
                && !self.st.borrow().all.too_big.contains_key(k)
        });
        if left {
            return;
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.wait_all_paths = false;
        }
        self.next_shot(Duration::from_millis(900));
    }

    /// One step of the checks: leaving "All plates" while the clicked
    /// plate's preview still loads, a plate over the cap clicked, the range
    /// after the tallest plate is deleted, a sliced file opened in the mode.
    /// Returns the wait before the next (zero: every plate's toolpaths),
    /// `None` at the end.
    fn all_check(self: &Rc<Self>, check: u32, prefix: &str, save: &dyn Fn(&str)) -> Option<Duration> {
        let ok = |good: bool| if good { "ok" } else { "WRONG" };
        match check {
            0 => {
                // Back to one plate: the GPU keeps the active preview and a
                // few recent ones only.
                self.all_plates_picked(false);
                let (n, bytes) = self.renderer.borrow().preview_memory();
                let plates = self.st.borrow().plates.count();
                eprintln!(
                    "[nudl-gui] all check: back to one plate of {plates}: {n} preview(s) kept, {:.1} MB ({})",
                    bytes as f64 / 1e6,
                    ok(n <= 4)
                );
                // Every plate's again, cut at Z 24, none on the GPU (sliced
                // with "Slice all" and never shown): each reads back; plate
                // 1 clicked while it loads, then "This plate" at once.
                self.all_plates_picked(true);
                self.all_cut(f64::NEG_INFINITY, 24.0);
                self.renderer.borrow_mut().forget_paths();
                self.all_paths_refresh();
                self.plate_clicked(0);
                let loading = !self.renderer.borrow().has_paths(self.active_key().unwrap_or(0));
                self.all_plates_picked(false);
                eprintln!("[nudl-gui] all check: left while plate 1 loads (loading: {loading})");
                Some(Duration::from_millis(2500))
            }
            1 => {
                let key = self.active_key();
                let shown = key.is_some_and(|k| self.renderer.borrow().has_paths(k));
                let n = usize::try_from(self.ui.get_layer_count()).unwrap_or(0);
                let hi = usize::try_from(self.ui.get_layer_hi()).unwrap_or(0);
                let (z, want) = {
                    let st = self.st.borrow();
                    // The cut at 24 mm, or the plate's top when it is lower.
                    let want = st.layer_z.iter().copied().take_while(|z| *z <= 24.0 + 1e-6).last().unwrap_or(0.0);
                    (st.layer_z.get(hi).copied().unwrap_or(0.0), want)
                };
                eprintln!(
                    "[nudl-gui] all check: back to one plate while it loaded: toolpaths {shown}, {n} layers, top shown Z {z:.2} for {want:.2} ({})",
                    ok(shown && n > 0 && (z - want).abs() < 0.25)
                );
                save(&format!("{prefix}-left.png"));
                // The cap: only the active plate fits.
                self.all_plates_picked(true);
                self.all_cut(f64::NEG_INFINITY, f64::INFINITY);
                let keys = self.plate_keys();
                let sizes: Vec<u64> = keys.iter().flatten().filter_map(|k| self.renderer.borrow().paths_bytes(*k)).collect();
                let biggest = sizes.iter().copied().max().unwrap_or(0);
                let budget = biggest + (1 << 20);
                self.renderer.borrow_mut().set_shown_budget(budget);
                self.renderer.borrow_mut().forget_paths();
                self.all_paths_refresh();
                eprintln!("[nudl-gui] all check: the cap lowered to {:.1} MB (previews {:?} MB)", budget as f64 / 1e6, sizes.iter().map(|b| b / 1_000_000).collect::<Vec<_>>());
                Some(Duration::ZERO)
            }
            2 => {
                let keys = self.plate_keys();
                let capped: Vec<usize> = keys
                    .iter()
                    .enumerate()
                    .filter(|(_, k)| k.is_some_and(|k| self.st.borrow().all.too_big.contains_key(&k)))
                    .map(|(p, _)| p)
                    .collect();
                save(&format!("{prefix}-capped.png"));
                let Some(&p) = capped.first() else {
                    eprintln!("[nudl-gui] all check: no plate over the lowered cap (WRONG)");
                    return Some(Duration::from_millis(300));
                };
                eprintln!("[nudl-gui] all check: plates over the cap {:?}; clicking plate {}", capped.iter().map(|p| p + 1).collect::<Vec<_>>(), p + 1);
                self.plate_clicked(p);
                Some(Duration::ZERO)
            }
            3 => {
                let key = self.active_key().unwrap_or(0);
                let drawn = self.all_shown().unwrap_or_default();
                let shown = drawn.iter().any(|d| d.key == key);
                let others: Vec<usize> = {
                    let st = self.st.borrow();
                    self.plate_keys()
                        .iter()
                        .enumerate()
                        .filter(|(_, k)| k.is_some_and(|k| st.all.too_big.contains_key(&k)))
                        .map(|(p, _)| p + 1)
                        .collect()
                };
                let bytes = self.renderer.borrow().shown_bytes(&self.plate_keys().into_iter().flatten().collect::<Vec<_>>());
                let budget = self.renderer.borrow().shown_budget();
                eprintln!(
                    "[nudl-gui] all check: the clicked plate over the cap is drawn {shown}; now over the cap {others:?}; {:.1} of {:.1} MB ({})",
                    bytes as f64 / 1e6,
                    budget as f64 / 1e6,
                    ok(shown && bytes <= budget && !others.is_empty())
                );
                save(&format!("{prefix}-capped-picked.png"));
                // And alone: its preview, if the GPU let it go, reads back.
                self.all_plates_picked(false);
                self.st.borrow_mut().all.alone_key = Some(key);
                Some(Duration::from_millis(2500))
            }
            4 => {
                let key = self.st.borrow_mut().all.alone_key.take().unwrap_or(0);
                let n = self.ui.get_layer_count();
                let alone = self.renderer.borrow().has_paths(key) && self.active_key() == Some(key);
                eprintln!("[nudl-gui] all check: that plate alone: toolpaths {alone}, {n} layers ({})", ok(alone && n > 0));
                save(&format!("{prefix}-alone.png"));
                // Still under the low cap, a setting changed: every plate
                // slices again; the slicer builds no preview past the room.
                self.all_plates_picked(true);
                self.st.borrow_mut().all.skipped = 0;
                self.set_override("sparse_infill_density", "17%");
                Some(Duration::ZERO)
            }
            5 => {
                let skipped = self.st.borrow().all.skipped;
                let capped = {
                    let st = self.st.borrow();
                    self.plate_keys().iter().flatten().filter(|k| st.all.too_big.contains_key(k)).count()
                };
                eprintln!(
                    "[nudl-gui] all check: sliced again under the cap: {skipped} preview(s) not built by the slicer, {capped} plate(s) over the cap ({})",
                    ok(skipped > 0 && capped > 0)
                );
                // The cap back; the tallest plate cut above every other.
                self.renderer.borrow_mut().set_shown_budget(crate::render::SHOWN_BUDGET);
                self.all_plates_picked(true);
                Some(Duration::ZERO)
            }
            6 => {
                let (tallest, second) = {
                    let st = self.st.borrow();
                    let mut tops: Vec<(f64, usize)> = self
                        .plate_keys()
                        .iter()
                        .enumerate()
                        .filter_map(|(p, k)| Some((*Self::all_shot_z(&st, (*k)?)?.last()?, p)))
                        .collect();
                    tops.sort_by(|a, b| b.0.total_cmp(&a.0));
                    (tops.first().copied(), tops.get(1).map(|t| t.0))
                };
                let (Some((top, p)), Some(second)) = (tallest, second) else {
                    eprintln!("[nudl-gui] all check: fewer than 2 plates with toolpaths (WRONG)");
                    return Some(Duration::from_millis(300));
                };
                // Over every other plate: only the tallest shows.
                let lo = second + (top - second) * 0.5;
                self.all_cut(lo, top);
                eprintln!("[nudl-gui] all check: cut at Z {lo:.2}–{top:.2}: {}; deleting plate {} (the tallest)", self.ui.get_layer_label(), p + 1);
                self.delete_plate(p);
                Some(Duration::ZERO)
            }
            7 => {
                let drawn = self.all_shown().unwrap_or_default();
                let label = self.ui.get_layer_label().to_string();
                let range = self.st.borrow().all.range;
                eprintln!(
                    "[nudl-gui] all check: after the delete: {} plate(s) drawn, range {:.2}–{:.2}, \"{label}\" ({})",
                    drawn.len(),
                    range.0,
                    range.1,
                    ok(!drawn.is_empty())
                );
                save(&format!("{prefix}-deleted.png"));
                // The phone's Printers tab names the plate it sends (made-up
                // states of the PC's bridge, `remote::demo`).
                if self.ui.get_phone() {
                    self.ui.set_phone_tab(2);
                    crate::remote::demo(1);
                }
                Some(Duration::from_millis(700))
            }
            8 => {
                if self.ui.get_phone() {
                    save(&format!("{prefix}-printers.png"));
                    crate::remote::demo(4);
                }
                Some(Duration::from_millis(700))
            }
            9 => {
                if self.ui.get_phone() {
                    save(&format!("{prefix}-send.png"));
                    self.ui.set_phone_tab(0);
                }
                // A sliced file opened while "All plates" is on.
                let dir = self.shots.borrow().as_ref().map(|s| s.dir.clone()).unwrap_or_default();
                self.shot_open_sliced(&dir);
                Some(Duration::from_millis(2500))
            }
            10 => {
                let sliced = self.st.borrow().sliced.is_some();
                let on = self.st.borrow().all.on;
                let label = self.ui.get_layer_label().to_string();
                let n = self.ui.get_layer_count();
                let own = self.st.borrow().layer_z.len();
                eprintln!(
                    "[nudl-gui] all check: a sliced file opened: sliced {sliced}, mode state on {on}, slider {n} of its {own} layers, \"{label}\" ({})",
                    ok(sliced && !on && n > 0 && usize::try_from(n).unwrap_or(0) == own && !label.starts_with("Z "))
                );
                save(&format!("{prefix}-sliced.png"));
                // Model, then Toolpaths again: the slider stays.
                self.all_view(false);
                self.all_view(true);
                let n2 = self.ui.get_layer_count();
                eprintln!("[nudl-gui] all check: Model then Toolpaths on the sliced file: slider {n2} layers ({})", ok(n2 == n && n2 > 0));
                Some(Duration::from_millis(500))
            }
            _ => None,
        }
    }

    /// The range of "All plates" set to heights `lo`..`hi`, as the slider
    /// would.
    fn all_cut(&self, lo: f64, hi: f64) {
        let steps = self.st.borrow().all.steps.clone();
        if steps.is_empty() {
            self.st.borrow_mut().all.range = (lo, hi);
            return;
        }
        let (a, b) = super::all_plates::indices_of(&steps, (lo, hi));
        self.ui.set_layer_lo(i32::try_from(a).unwrap_or(0));
        self.ui.set_layer_hi(i32::try_from(b).unwrap_or(0));
        self.all_layers_moved();
        self.update_layer_label();
        self.request_render();
    }

    /// Model (`false`) or Toolpaths, as the view's switch does.
    fn all_view(self: &Rc<Self>, paths: bool) {
        self.ui.set_show_paths(paths);
        self.all_paths_refresh();
        self.update_layer_label();
        self.request_render();
    }

    /// A plate's layer heights as "All plates" knows them.
    fn all_shot_z(st: &super::State, key: u64) -> Option<&Vec<f64>> {
        st.all.preview_z.get(&key).or_else(|| st.plates.results.get(&key).map(|r| &r.out.layer_z))
    }

    fn all_tilt(&self, pitch: f32) {
        self.camera.borrow_mut().pitch = pitch;
    }

    /// A click (tap) on the last plate's centre makes it the active one.
    fn all_shot_click(self: &Rc<Self>) {
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let last = self.st.borrow().plates.count() - 1;
        let c = self.st.borrow().layout().centre(last);
        let at = pick::project(&self.camera.borrow(), glam::Vec3::new(c[0] as f32, c[1] as f32, 0.0), w, h);
        if let Some((x, y)) = at {
            self.pointer(0, 0, x, y, Keys::default());
            self.pointer(1, 0, x, y, Keys::default());
        }
        let active = self.st.borrow().plates.active;
        eprintln!(
            "[nudl-gui] all shot: a {} on plate {}: plate {} active ({}); send button: {:?}",
            if self.ui.get_phone() { "tap" } else { "click" },
            last + 1,
            active + 1,
            if active == last { "ok" } else { "WRONG" },
            self.ui.global::<crate::Strings>().invoke_send_plate_named(i32::try_from(active + 1).unwrap_or(0)).to_string(),
        );
    }

    /// The frame time, CPU and GPU waited for, with the active plate's
    /// toolpaths and with every plate's, from above and from below (60
    /// frames each, the camera turning a little).
    fn all_frame_times(self: &Rc<Self>) {
        let start: OrbitCamera = self.camera.borrow().clone();
        let mut line = Vec::new();
        // Warm up first: the GPU's clocks rise after a few frames.
        for _ in 0..120 {
            self.camera.borrow_mut().orbit(2.0, 0.0);
            self.render_now();
            self.renderer.borrow().wait_idle();
        }
        for (name, all) in [("this plate", false), ("all plates", true)] {
            if all != self.ui.get_all_plates() {
                self.all_plates_picked(all);
            }
            for (side, pitch) in [("above", ABOVE), ("below", UNDER)] {
                *self.camera.borrow_mut() = OrbitCamera { pitch, ..start.clone() };
                self.render_now();
                self.renderer.borrow().wait_idle();
                let mut times = Vec::with_capacity(60);
                for k in 0..60 {
                    self.camera.borrow_mut().orbit(4.0, if k % 20 < 10 { 0.3 } else { -0.3 });
                    let t = Instant::now();
                    self.render_now();
                    self.renderer.borrow().wait_idle();
                    times.push(t.elapsed().as_secs_f64() * 1000.0);
                }
                times.sort_by(f64::total_cmp);
                line.push(format!("{name} {side} median {:.2} ms p95 {:.2} ms", times[times.len() / 2], times[times.len() * 95 / 100]));
            }
        }
        *self.camera.borrow_mut() = start;
        let (n, bytes) = self.renderer.borrow().preview_memory();
        let segments: Vec<String> = {
            let st = self.st.borrow();
            self.plate_keys()
                .iter()
                .flatten()
                .filter_map(|k| st.all.preview_z.get(k).map(Vec::len).or_else(|| st.plates.results.get(k).map(|r| r.out.layers)))
                .map(|l| l.to_string())
                .collect()
        };
        eprintln!(
            "[nudl-gui] all shot: frame {}; GPU: {n} preview(s), {:.1} MB (layers per plate {}), window {}x{}",
            line.join(", "),
            bytes as f64 / 1e6,
            segments.join(", "),
            self.ui.get_vp_width(),
            self.ui.get_vp_height()
        );
    }
}
