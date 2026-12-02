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
            _ => {
                save(&format!("{prefix}-picked.png"));
                self.all_frame_times();
                let _ = slint::quit_event_loop();
                return;
            }
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
            s.wait_all_paths = wait.is_zero();
        }
        if wait.is_zero() {
            self.shot_all_done();
        } else {
            self.next_shot(wait);
        }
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
