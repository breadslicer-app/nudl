//! `--screenshot <dir> --only paths --open <model>` (also `--phone`): the
//! toolpaths of the whole plate (`paths-plate.png`), then close up on the
//! model's side where the camera's ray meets it (`paths-close.png`, about
//! 20 mm across, and `paths-closer.png`, about 7 mm), `phone-` first on the
//! phone. `paths shot:` lines give the preview's GPU bytes and the frame
//! time on the whole plate and close up (#88).

use std::rc::Rc;
use std::time::{Duration, Instant};

use super::App;
use crate::camera::{FOV_Y, OrbitCamera};

impl App {
    pub(super) fn paths_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        let prefix = if self.ui.get_phone() { "phone-paths" } else { "paths" };
        let mut wait = Duration::from_millis(700);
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
                // Wait for the slice.
                wait = Duration::ZERO;
            }
            1 => {
                let n = self.ui.get_layer_count();
                self.ui.set_show_paths(true);
                self.ui.set_layer_lo(0);
                self.ui.set_layer_hi((n - 1).max(0));
                self.update_layer_label();
                self.frame_plates(false);
                self.request_render();
            }
            2 => {
                save(&format!("{prefix}-plate.png"));
                let (n, bytes) = self.renderer.borrow().preview_memory();
                eprintln!("[nudl-gui] paths shot: {n} preview(s) on the GPU, {bytes} bytes ({:.1} MB)", bytes as f64 / 1e6);
                let plate = self.paths_frame_time();
                eprintln!("[nudl-gui] paths shot: frame whole plate {plate}");
                self.paths_close_up(20.0);
                self.request_render();
            }
            3 => {
                save(&format!("{prefix}-close.png"));
                let close = self.paths_frame_time();
                eprintln!("[nudl-gui] paths shot: frame close up {close}");
                self.paths_close_up(7.0);
                self.request_render();
            }
            _ => {
                save(&format!("{prefix}-closer.png"));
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

    /// The camera close to the first object's side: where the ray from the
    /// framed view's eye to the object's centre meets its mesh, 60% of the
    /// way up, seen `across` mm wide.
    pub(super) fn paths_close_up(&self, across: f32) {
        let st = self.st.borrow();
        let Some(w) = st.world.first() else { return };
        let lo = glam::Vec3::new(w.min[0] as f32, w.min[1] as f32, w.min[2] as f32);
        let hi = glam::Vec3::new(w.max[0] as f32, w.max[1] as f32, w.max[2] as f32);
        let mut aim = (lo + hi) * 0.5;
        aim.z = lo.z + (hi.z - lo.z) * 0.6;
        let framed = OrbitCamera { target: aim, pitch: 0.35, ..OrbitCamera::framing(lo, hi) };
        let eye = framed.eye();
        let ray = crate::pick::Ray { origin: eye, dir: (aim - eye).normalize_or_zero() };
        let at = crate::pick::hit_mesh(ray, &w.mesh, w.min, w.max).map_or(aim, |h| eye + ray.dir * h.t);
        let distance = across * 0.5 / (FOV_Y * 0.5).tan();
        drop(st);
        *self.camera.borrow_mut() = OrbitCamera { target: at, distance, ..framed };
    }

    /// The frame's median and 95th percentile, CPU and GPU (60 frames, the
    /// camera turning a little, each waited for).
    fn paths_frame_time(&self) -> String {
        let start: OrbitCamera = self.camera.borrow().clone();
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
        *self.camera.borrow_mut() = start;
        times.sort_by(f64::total_cmp);
        format!("median {:.2} ms p95 {:.2} ms", times[times.len() / 2], times[times.len() * 95 / 100])
    }
}
