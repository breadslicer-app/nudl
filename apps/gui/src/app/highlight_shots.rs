//! `--screenshot <dir> --only highlight --open <model>` (also `--phone`):
//! the first object unselected and selected, close up
//! (`highlight-none.png`, `highlight-selected.png`; `phone-` first on the
//! phone), and the frame time without and with the selection's outline
//! (`highlight shot:` lines). Then Lay on face: its faces as soon as it
//! starts, before any hover (`highlight-lay-start.png`), the mouse over a
//! face (`highlight-lay.png`; on the phone the same faces, no hover), a
//! click (a tap) there, and whether the face hovered is the face laid down
//! (`lay shot:` lines, ok/WRONG; `highlight-laid.png`).

use std::rc::Rc;
use std::time::{Duration, Instant};

use super::App;
use super::gizmo_input::Keys;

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
            2 => {
                save(&format!("{prefix}-selected.png"));
                let none = self.highlight_frame_times(false);
                let selected = self.highlight_frame_times(true);
                eprintln!("[nudl-gui] highlight shot: frame nothing selected {none}, selected (outline, gizmo) {selected}");
                // Lay on face, nothing selected: the plate's object shows its
                // faces at once.
                self.select(None);
                self.ui.set_lay_mode(true);
                self.ui.invoke_lay_mode_changed();
                self.request_render();
            }
            3 => {
                save(&format!("{prefix}-lay-start.png"));
                let tris = self.renderer.borrow().flatten_triangles();
                eprintln!(
                    "[nudl-gui] lay shot: faces drawn as lay mode starts, before any hover: {tris} triangles ({})",
                    if tris > 0 { "ok" } else { "WRONG" }
                );
                self.lay_shot_hover();
                self.request_render();
            }
            4 => {
                save(&format!("{prefix}-lay.png"));
                self.lay_shot_click();
                self.request_render();
            }
            _ => {
                save(&format!("{prefix}-laid.png"));
                let _ = slint::quit_event_loop();
                return;
            }
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
        }
        self.next_shot(Duration::from_millis(700));
    }

    /// The mouse over the first object's largest face it can reach that is
    /// not down already (on the phone only where it will tap).
    fn lay_shot_hover(self: &Rc<Self>) {
        let faces = self.lay_faces(0);
        let placement = self.st.borrow().objects[0].placement;
        let phone = self.ui.get_phone();
        let mut found = None;
        for (p, face) in faces.iter().enumerate() {
            let n = face.lay_normal(&placement);
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if l == 0.0 || n[2] / l < -0.99 {
                continue;
            }
            let Some((x, y)) = self.lay_face_spot(0, p) else { continue };
            self.lay_hover(x, y);
            if self.lay_hovered() == Some((0, p)) {
                found = Some((p, x, y));
                break;
            }
        }
        if phone {
            // No hover on a touch screen: nothing shows before the tap.
            self.lay_leave_hover();
        }
        let line = match found {
            Some((p, x, y)) => format!("face {p} of {} ({:.0} mm²) under ({x:.0}, {y:.0})", faces.len(), faces[p].area),
            None => format!("no face of {} could be hovered (WRONG)", faces.len()),
        };
        eprintln!("[nudl-gui] lay shot: {line}");
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.lay_face = found;
        }
    }

    /// A click (tap) where the mouse was: the face hovered goes down.
    fn lay_shot_click(self: &Rc<Self>) {
        let Some((p, x, y)) = self.shots.borrow().as_ref().and_then(|s| s.lay_face) else { return };
        let face = self.lay_faces(0)[p].clone();
        self.pointer(0, 0, x, y, Keys::default());
        self.pointer(1, 0, x, y, Keys::default());
        let st = self.st.borrow();
        let n = face.lay_normal(&st.objects[0].placement);
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        let down = l > 0.0 && n[2] / l < -0.9999;
        eprintln!(
            "[nudl-gui] lay shot: {} on face {p}: it now faces {:.4?} ({}), lay mode {}, selection {:?}",
            if self.ui.get_phone() { "tap" } else { "click" },
            n.map(|c| c / l),
            if down { "ok" } else { "WRONG" },
            if st.lay_mode { "still on (WRONG)" } else { "off (ok)" },
            st.selection,
        );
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
