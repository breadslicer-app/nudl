//! `--screenshot <dir> --only below` (also `--phone`): the same plate seen
//! from above and from under the bed, the model then the toolpaths
//! (`below-model-above.png`, `below-model.png`, `below-paths-above.png`,
//! `below-paths.png`; `phone-` first on the phone), a click from below on
//! the object and on the bare plate, and the frame time from above and from
//! below (`below shot:` lines).

use std::rc::Rc;
use std::time::{Duration, Instant};

use super::App;
use super::gizmo_input::Keys;
use crate::camera::OrbitCamera;
use crate::pick;

/// The camera's angle above the bed, and under it.
const ABOVE: f32 = 0.5;
const UNDER: f32 = -0.5;

impl App {
    pub(super) fn below_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        let prefix = if self.ui.get_phone() { "phone-below" } else { "below" };
        let mut wait = Duration::from_millis(700);
        match step {
            0 => {
                // What `--open` brought, on the plate.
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
                // Every plate in view when there are several.
                let several = self.st.borrow().plates.count() > 1;
                self.frame_plates(several);
                self.tilt(ABOVE);
                self.request_render();
            }
            1 => {
                save(&format!("{prefix}-model-above.png"));
                self.tilt(UNDER);
                self.request_render();
            }
            2 => {
                save(&format!("{prefix}-model.png"));
                self.below_clicks();
                // Then the toolpaths: wait for the slice.
                wait = Duration::ZERO;
            }
            3 => {
                let n = self.ui.get_layer_count();
                self.ui.set_show_paths(true);
                self.ui.set_layer_lo(0);
                self.ui.set_layer_hi((n - 1).max(0));
                self.update_layer_label();
                self.tilt(ABOVE);
                self.request_render();
            }
            4 => {
                save(&format!("{prefix}-paths-above.png"));
                self.tilt(UNDER);
                self.request_render();
            }
            _ => {
                save(&format!("{prefix}-paths.png"));
                self.below_frame_times();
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

    /// The framed camera at `pitch` (radians above the bed; under it below
    /// zero).
    fn tilt(&self, pitch: f32) {
        let mut cam = self.camera.borrow_mut();
        cam.pitch = pitch;
    }

    /// From under the bed: a click on the object's centre picks it, a click
    /// on the bare plate drops the selection. Picking ray-casts the meshes
    /// and never sees the bed, so this only guards that clicks keep working
    /// from below; that the object shows is `render`'s GPU test.
    fn below_clicks(self: &Rc<Self>) {
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let below = crate::render::seen_from_below(self.camera.borrow().eye());
        let centre = {
            let st = self.st.borrow();
            let m = &st.world[0];
            let c = glam::Vec3::new(
                ((m.min[0] + m.max[0]) / 2.0) as f32,
                ((m.min[1] + m.max[1]) / 2.0) as f32,
                ((m.min[2] + m.max[2]) / 2.0) as f32,
            );
            pick::project(&self.camera.borrow(), c, w, h)
        };
        let click = |app: &Rc<Self>, (x, y): (f32, f32)| {
            app.pointer(0, 0, x, y, Keys::default());
            app.pointer(1, 0, x, y, Keys::default());
        };
        let phone = self.ui.get_phone();
        self.select(None);
        if let Some(at) = centre {
            click(self, at);
        }
        let on_object = self.st.borrow().selection.clone();
        // A spot on the plate's floor no object covers: its front left
        // corner, 15 mm in.
        let (lo, _) = self.st.borrow().layout().rect(self.st.borrow().plates.active);
        let floor = pick::project(
            &self.camera.borrow(),
            glam::Vec3::new(lo[0] as f32 + 15.0, lo[1] as f32 + 15.0, 0.0),
            w,
            h,
        )
        .filter(|&(x, y)| self.pick(x, y).is_none());
        if let Some(at) = floor {
            click(self, at);
        }
        let on_floor = self.st.borrow().selection.clone();
        eprintln!(
            "[nudl-gui] below shot: eye under the bed {below}; a {} on the object from below selected {on_object:?} ({}), on the bare plate {on_floor:?} ({})",
            if phone { "tap" } else { "click" },
            if on_object == [0] { "ok" } else { "WRONG" },
            if floor.is_none() { "no bare spot" } else if on_floor.is_empty() { "ok" } else { "WRONG" },
        );
        self.select(Some(0));
        self.request_render();
    }

    /// The frame, CPU and GPU, from above and from under the bed (60 each,
    /// the camera turning a little, each waited for).
    fn below_frame_times(self: &Rc<Self>) {
        let start: OrbitCamera = self.camera.borrow().clone();
        let mut line = Vec::new();
        for (name, paths) in [("model", false), ("toolpaths", true)] {
            self.ui.set_show_paths(paths);
            for (side, pitch) in [("above", ABOVE), ("below", UNDER)] {
                *self.camera.borrow_mut() = OrbitCamera { pitch, ..start.clone() };
                // One frame first: pipelines and targets warm.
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
                line.push(format!(
                    "{name} {side} median {:.2} ms p95 {:.2} ms",
                    times[times.len() / 2],
                    times[times.len() * 95 / 100]
                ));
            }
        }
        *self.camera.borrow_mut() = start;
        eprintln!("[nudl-gui] below shot: frame {}", line.join(", "));
    }
}
