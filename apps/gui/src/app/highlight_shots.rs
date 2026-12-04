//! `--screenshot <dir> --only highlight --open <model>` (also `--phone`):
//! the first object unselected and selected, close up
//! (`highlight-none.png`, `highlight-selected.png`; `phone-` first on the
//! phone), and the frame time without and with the selection's outline
//! (`highlight shot:` lines).

use std::rc::Rc;
use std::time::{Duration, Instant};

use super::App;

impl App {
    pub(super) fn highlight_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        let prefix = if self.ui.get_phone() { "phone-highlight" } else { "highlight" };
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
                self.select(None);
                self.frame_plate();
                {
                    let mut cam = self.camera.borrow_mut();
                    cam.pitch = 0.45;
                    cam.yaw = -2.2;
                }
                self.request_render();
            }
            1 => {
                save(&format!("{prefix}-none.png"));
                self.select(Some(0));
                self.request_render();
            }
            _ => {
                save(&format!("{prefix}-selected.png"));
                let none = self.highlight_frame_times(false);
                let selected = self.highlight_frame_times(true);
                eprintln!("[nudl-gui] highlight shot: frame nothing selected {none}, selected (outline, gizmo) {selected}");
                let _ = slint::quit_event_loop();
                return;
            }
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
        }
        self.next_shot(Duration::from_millis(700));
    }

    /// The frame, CPU and GPU, with the first object selected or not (60,
    /// the camera turning a little, each waited for).
    fn highlight_frame_times(self: &Rc<Self>, selected: bool) -> String {
        self.select(selected.then_some(0));
        let start = self.camera.borrow().clone();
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
