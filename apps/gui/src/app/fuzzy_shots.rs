//! `--screenshot <dir> --only fuzzy --open <model>` (also `--phone`): fuzzy
//! skin painting (#58). The middle object in the fuzzy skin paint tool, a
//! band painted across it by script with the left button
//! (`fuzzy-paint.png`), then out of the tool, the slice's toolpaths close
//! up on the band (`fuzzy-paths.png`), and Avanzado's list down to the
//! fuzzy skin options (`fuzzy-settings.png`, desktop only); `phone-` first
//! on the phone. A `fuzzy shot:` line says whether the stroke painted the
//! object (ok/WRONG).

use std::rc::Rc;
use std::time::Duration;

use super::App;
use crate::paint::PaintTarget;

impl App {
    pub(super) fn fuzzy_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        let prefix = if self.ui.get_phone() { "phone-fuzzy" } else { "fuzzy" };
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
                // A brush wide enough for the band to show whole.
                {
                    let mut st = self.st.borrow_mut();
                    st.paint_target = PaintTarget::FuzzySkin;
                    st.brush.radius = 3.0;
                }
                self.paint_shots_begin(false);
                wait = Duration::from_millis(1200);
            }
            1 => {
                if let Some(i) = self.script_object() {
                    for fz in [0.5, 0.6, 0.7] {
                        let line = self.script_line(i, fz);
                        self.script_stroke(0, false, &line);
                    }
                    self.script_hover(i, 0.85);
                    let painted = self.st.borrow().objects[i].has_fuzzy_paint();
                    eprintln!(
                        "[nudl-gui] fuzzy shot: object {i} painted with fuzzy skin: {}",
                        if painted { "ok" } else { "WRONG" }
                    );
                }
                self.render_now();
            }
            2 => {
                save(&format!("{prefix}-paint.png"));
                self.paint_toggle_target(PaintTarget::FuzzySkin);
                // The toolpaths once the painted slice is in.
                wait = Duration::ZERO;
            }
            3 => {
                let n = self.ui.get_layer_count();
                self.ui.set_show_paths(true);
                self.ui.set_layer_lo(0);
                self.ui.set_layer_hi((n - 1).max(0));
                self.update_layer_label();
                self.paths_close_up(35.0);
                self.request_render();
            }
            4 => {
                save(&format!("{prefix}-paths.png"));
                // Avanzado, its list down to the fuzzy skin options (the
                // phone has no Avanzado list).
                if self.ui.get_phone() {
                    let _ = slint::quit_event_loop();
                    return;
                }
                self.ui.set_show_paths(false);
                self.select(None);
                self.ui.set_advanced(true);
                self.ui.invoke_search_options("fuzzy".into());
                self.request_render();
            }
            _ => {
                save(&format!("{prefix}-settings.png"));
                self.ui.set_advanced(false);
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
}
