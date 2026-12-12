//! `--screenshot <dir> --only codes --open <project>` (also `--phone`,
//! `--lang es`): the layer slider's marks (issue #48). With a project whose
//! plate has marks (`scripts/make_custom_gcode_models.py`'s
//! `codes-single.3mf`: a pause at 5 mm, a colour change at 7, custom G-code
//! at 9): the slider with them and the handle on the pause, its tooltip
//! (desktop: the mouse over the mark) and the view showing what is printed
//! when the printer stops (`codes-pause.png`); a pause added on another
//! layer with its notice (`codes-added.png`), undone and redone; the
//! slider's menu (`codes-menu.png`: a right click; on the phone a tap on
//! the "+" beside the handle); a second filament and a filament change, the layers above in its
//! colour (`codes-colour.png`); the change's menu (on the phone a long press
//! on the mark) with "Make it a pause"
//! (`codes-to-pause-menu.png`), the change made a pause (`codes-to-pause.png`:
//! its G-code has the pause and no AMS change) and back to the change; the
//! custom G-code editor
//! (`codes-custom.png`); the handle on that mark, low on the slider, the
//! panel clear of its row (`codes-low.png`); the project saved and read back and the sliced
//! G-code checked; the status bar on the pause; one filament again, the
//! filament change greyed as not applied (`codes-skipped.png`); "All
//! plates" showing and taking no marks; Delete all clearing the plate's
//! marks and its undo: `codes shot:` lines say ok or WRONG. `phone-` first
//! on the phone.

use std::rc::Rc;
use std::time::Duration;

use nudl_model::custom_gcode::Kind;
use slint::ComponentHandle as _;
use slint::platform::{PointerEventButton, WindowEvent};

use super::App;

impl App {
    fn codes_items(&self) -> Vec<nudl_model::custom_gcode::Item> {
        let st = self.st.borrow();
        st.plates.list.get(st.plates.active).map(|p| p.custom_gcodes.items.clone()).unwrap_or_default()
    }

    /// The layer whose top is nearest `z`.
    fn codes_layer_near(&self, z: f64) -> usize {
        let st = self.st.borrow();
        st.layer_z
            .iter()
            .enumerate()
            .min_by(|a, b| (a.1 - z).abs().total_cmp(&(b.1 - z).abs()))
            .map_or(0, |(i, _)| i)
    }

    fn codes_go(&self, layer: usize) {
        let l = i32::try_from(layer).unwrap_or(0);
        self.ui.set_layer_lo(0);
        self.ui.set_layer_hi(l);
        self.update_layer_label();
        self.request_render();
    }

    /// Where layer `layer`'s mark is in the window: the slider's place in
    /// the view (`main.slint`: desktop 8 px from the right, 48 px down, 96
    /// px shorter; phone 4 px, 54 px, 104 px wide), then `CodeRuler`'s
    /// `y-of` and the middle of the mark's hit box.
    fn codes_mark_at(&self, layer: usize) -> slint::LogicalPosition {
        let phone = self.ui.get_phone();
        let n = usize::try_from(self.ui.get_layer_count()).unwrap_or(1).max(2);
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let (left, top, ruler_w, ruler_top) = if phone {
            // The phone's view starts under the top bar and the plates strip.
            (0.0, 52.0 + 48.0, 104.0, 54.0)
        } else {
            (self.ui.get_vp_left(), self.ui.get_vp_top(), 92.0, 48.0)
        };
        let ruler_x = left + w - ruler_w - if phone { 4.0 } else { 8.0 };
        let ruler_h = h - 96.0;
        let last = (n - 1) as f32;
        let y = top + ruler_top + 8.0 + (1.0 - layer as f32 / last) * (ruler_h - 16.0);
        let x = ruler_x + ruler_w - 10.0 - 9.0;
        slint::LogicalPosition::new(x, y)
    }

    pub(super) fn codes_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        let phone = self.ui.get_phone();
        let prefix = if phone { "phone-codes" } else { "codes" };
        let ok = |b: bool| if b { "ok" } else { "WRONG" };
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
                self.ui.set_show_paths(true);
                // Close on the plate's objects, a little from the side.
                self.frame_plate();
                {
                    let mut cam = self.camera.borrow_mut();
                    cam.distance *= 0.8;
                    cam.pitch = 0.5;
                }
                self.schedule_slice();
                wait = Duration::ZERO;
            }
            1 => {
                // A pause added: how long until its G-code and time are in
                // (`codes shot: timing` when the export comes;
                // `NUDL_NO_KEEP_STEPS=1` times a full slice, as before).
                let n = self.st.borrow().layer_z.len();
                self.codes_go(n * 2 / 3);
                if let Some(s) = self.shots.borrow_mut().as_mut() {
                    s.codes_timed = Some(std::time::Instant::now());
                    s.codes_shared = false;
                }
                self.code_add(0, 0);
                wait = Duration::ZERO;
            }
            2 => {
                let items = self.codes_items();
                let shown = slint::Model::row_count(&self.ui.get_code_marks());
                eprintln!("[nudl-gui] codes shot: the file's marks {}, on the slider {shown}", items.len());
                let pause = items.iter().find(|i| i.kind == Kind::PausePrint).map(|i| i.print_z);
                let layer = self.codes_layer_near(pause.unwrap_or(5.0));
                self.codes_go(layer);
                if !phone {
                    let at = self.codes_mark_at(layer);
                    self.ui.window().dispatch_event(WindowEvent::PointerMoved { position: at });
                }
            }
            3 => {
                save(&format!("{prefix}-pause.png"));
                let hi = usize::try_from(self.ui.get_layer_hi()).unwrap_or(0);
                let top = self.codes_shown_top(hi);
                let text = self.ui.get_code_here_text().to_string();
                eprintln!(
                    "[nudl-gui] codes shot: handle on layer {hi}, view drawn to layer {top} {}, chip {}",
                    ok(top + 1 == hi),
                    ok(text.contains(&format!("{hi}")) && text.contains(&format!("{}", hi - 1))),
                );
                eprintln!("[nudl-gui] codes shot: chip text: {}", text.replace('\n', " / "));
                if !phone {
                    self.ui.window().dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(20.0, 300.0) });
                }
                // A pause on a layer of its own, one undo step.
                let n = self.st.borrow().layer_z.len();
                self.codes_go(n * 3 / 4);
                let before = self.codes_items().len();
                self.code_add(0, 0);
                let added = self.codes_items().len() == before + 1;
                self.scene_undo(false);
                let undone = self.codes_items().len() == before;
                self.scene_undo(true);
                let redone = self.codes_items().len() == before + 1;
                eprintln!("[nudl-gui] codes shot: added {}, undone {}, redone {}", ok(added), ok(undone), ok(redone));
                wait = Duration::ZERO;
            }
            4 => {
                // The redo's slice put the handle back on top: on the new
                // pause, said once, in the panel over the view (no notice).
                let n = self.st.borrow().layer_z.len();
                self.codes_go(n * 3 / 4);
                self.render_now();
                let panel = self.ui.get_code_here_text().to_string();
                eprintln!(
                    "[nudl-gui] codes shot: the new pause said in the panel {}: {}",
                    ok(panel.contains(&format!("{}", n * 3 / 4)) && panel.contains('•')),
                    panel.replace('\n', " / ")
                );
                save(&format!("{prefix}-added.png"));
                // The menu at a layer with no mark.
                let n = self.st.borrow().layer_z.len();
                let layer = n / 2 + 3;
                self.codes_go(layer);
                self.codes_open_menu(layer, false);
                wait = Duration::from_millis(1100);
            }
            5 => {
                save(&format!("{prefix}-menu.png"));
                self.codes_close_menu();
                // A second filament, red, and a change to it.
                self.slot_add();
                self.slot_colour(1, 2);
                wait = Duration::ZERO;
            }
            6 => {
                let n = self.st.borrow().layer_z.len();
                let layer = n * 9 / 10;
                self.codes_go(layer);
                let before = self.codes_items().len();
                self.code_add(1, 1);
                let items = self.codes_items();
                let change = items.iter().find(|i| i.kind == Kind::ToolChange);
                eprintln!(
                    "[nudl-gui] codes shot: filament change added {}, to filament {}, preview by filament {}",
                    ok(items.len() == before + 1),
                    change.map_or(0, |c| c.extruder),
                    ok(self.ui.get_colour_by_filament()),
                );
                wait = Duration::ZERO;
            }
            7 => {
                let n = self.st.borrow().layer_z.len();
                self.codes_go(n - 1);
                wait = Duration::from_millis(600);
            }
            8 => {
                save(&format!("{prefix}-colour.png"));
                let n = self.st.borrow().layer_z.len();
                self.codes_go(n * 9 / 10);
                wait = Duration::from_millis(600);
            }
            9 => {
                save(&format!("{prefix}-colour-here.png"));
                // The menu on the filament change: "Make it a pause".
                let layer = usize::try_from(self.ui.get_layer_hi()).unwrap_or(0);
                self.codes_open_menu(layer, true);
                wait = Duration::from_millis(1100);
            }
            10 => {
                save(&format!("{prefix}-to-pause-menu.png"));
                let held = usize::try_from(self.ui.get_layer_hi()).unwrap_or(0);
                self.codes_close_menu();
                eprintln!(
                    "[nudl-gui] codes shot: the menu opened on the handle's row, the handle stayed on layer {held} {}",
                    ok(self.ui.get_code_menu().here >= 0),
                );
                let menu = self.ui.get_code_menu();
                let before = self.codes_items();
                let change = before.iter().find(|i| i.kind == Kind::ToolChange).cloned();
                if let Some(s) = self.shots.borrow_mut().as_mut() {
                    s.codes_timed = Some(std::time::Instant::now());
                    s.codes_shared = false;
                }
                self.code_to_pause();
                let after = self.codes_items();
                let pause = change.as_ref().and_then(|c| after.iter().find(|i| i.print_z.to_bits() == c.print_z.to_bits()));
                eprintln!(
                    "[nudl-gui] codes shot: menu offers \"{}\" {}; made a pause {}, same height {}, remembers filament {:?}, its filament (Bambu's: the one printing) {} {}",
                    menu.to_pause,
                    ok(menu.here_kind == 1 && !menu.to_pause.is_empty()),
                    ok(pause.is_some_and(|p| p.kind == Kind::PausePrint) && after.len() == before.len()),
                    ok(pause.is_some()),
                    pause.and_then(nudl_model::custom_gcode::Item::remembered_filament),
                    pause.map_or(0, |p| p.extruder),
                    ok(pause.is_some_and(|p| p.extruder == 1 && p.color.is_empty())),
                );
                wait = Duration::ZERO;
            }
            11 => {
                save(&format!("{prefix}-to-pause.png"));
                let layer = usize::try_from(self.ui.get_layer_hi()).unwrap_or(0);
                let went = self.codes_drag_row(layer);
                eprintln!("[nudl-gui] codes shot: dragging the row's chip moves the handle {} (layer {layer} to {went})", ok(went < layer));
                let gcode = self.codes_plate_gcode();
                eprintln!(
                    "[nudl-gui] codes shot: as a pause the G-code has a pause {}, no AMS change to filament 2 {}",
                    ok(gcode.contains("; PAUSE_PRINTING")),
                    ok(!gcode.contains("M620 S1A")),
                );
                // And back, from the pause's own menu item.
                let menu = self.ui.get_code_menu();
                self.code_to_change(menu.to_change_slot);
                let back = self.codes_items().into_iter().find(|i| i.kind == Kind::ToolChange);
                eprintln!(
                    "[nudl-gui] codes shot: menu offers \"{}\"; back to an AMS change to filament {} {}",
                    menu.to_change,
                    back.as_ref().map_or(0, |b| b.extruder),
                    ok(back.is_some_and(|b| b.extruder == 2)),
                );
                wait = Duration::ZERO;
            }
            12 => {
                let gcode = self.codes_plate_gcode();
                eprintln!("[nudl-gui] codes shot: back as a change the G-code changes to filament 2 again {}", ok(gcode.contains("M620 S1A")));
                // The custom G-code editor on a free layer.
                let n = self.st.borrow().layer_z.len();
                // Low on the slider, where the handle's row meets the panel.
                self.codes_go(n / 20);
                self.code_add(2, 0);
                self.ui.set_code_edit_text("M117 Check the print\nG4 S5".into());
            }
            13 => {
                save(&format!("{prefix}-custom.png"));
                let before = self.codes_items().len();
                // As the editor's OK: it closes, then keeps the text.
                self.ui.invoke_hide_code_edit();
                self.code_edit_done(true);
                let items = self.codes_items();
                let custom = items.iter().any(|i| i.kind == Kind::Custom && i.extra.contains("Check the print"));
                eprintln!("[nudl-gui] codes shot: custom G-code kept {}", ok(items.len() == before + 1 && custom));
                wait = Duration::ZERO;
            }
            14 => {
                // The handle on the custom mark, low on the slider: the
                // panel clear of the handle's row, its G-code before what the
                // view shows.
                let layer = {
                    let st = self.st.borrow();
                    let z = st.plates.list[st.plates.active].custom_gcodes.items.iter().find(|i| i.kind == Kind::Custom && i.extra.contains("Check the print")).map_or(0.0, |i| i.print_z);
                    st.layer_z.iter().position(|&lz| lz > z - 1e-4).unwrap_or(0)
                };
                self.codes_go(layer);
                let panel = self.ui.get_code_here_text().to_string();
                let code = panel.find("G-code:").unwrap_or(usize::MAX);
                let view = panel.find("View:").or_else(|| panel.find("Vista:")).unwrap_or(0);
                eprintln!(
                    "[nudl-gui] codes shot: on the custom mark (layer {layer}) the panel says its G-code before the view {}: {}",
                    ok(code < view && panel.contains("M117 Check the print")),
                    panel.replace('\n', " / "),
                );
            }
            15 => {
                save(&format!("{prefix}-low.png"));
                self.codes_check_saved();
                self.codes_check_gcode();
                // The status bar says what is drawn: on the pause, up to
                // the layer below.
                let pause = self.codes_items().iter().find(|i| i.kind == Kind::PausePrint).map_or(5.0, |i| i.print_z);
                let layer = self.codes_layer_near(pause);
                self.codes_go(layer);
                let label = self.ui.get_layer_label().to_string();
                eprintln!("[nudl-gui] codes shot: status bar on the pause \"{label}\" {}", ok(label.contains(&format!("–{} ", layer - 1))));
                // One filament again: the filament change does not apply.
                self.slot_remove(1);
                wait = Duration::ZERO;
            }
            16 => {
                let layer = {
                    let st = self.st.borrow();
                    let z = st.plates.list[st.plates.active].custom_gcodes.items.iter().find(|i| i.kind == Kind::ToolChange).map_or(0.0, |i| i.print_z);
                    st.layer_z.iter().position(|&lz| lz > z - 1e-4).unwrap_or(0)
                };
                self.codes_go(layer);
                let mark = slint::Model::iter(&self.ui.get_code_marks()).find(|m| m.kind == 1);
                eprintln!(
                    "[nudl-gui] codes shot: filament change with one filament greyed {}, says not applied {}",
                    ok(mark.as_ref().is_some_and(|m| m.muted)),
                    ok(mark.as_ref().is_some_and(|m| m.tip.contains("not applied") || m.tip.contains("no se aplica"))),
                );
                if !phone {
                    let at = self.codes_mark_at(layer);
                    self.ui.window().dispatch_event(WindowEvent::PointerMoved { position: at });
                }
            }
            17 => {
                save(&format!("{prefix}-skipped.png"));
                if !phone {
                    self.ui.window().dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(20.0, 300.0) });
                }
                // "All plates": no marks, none added (its slider goes by
                // height over every plate).
                self.add_plate();
                self.set_active_plate(0);
                self.ui.set_show_paths(true);
                self.all_plates_picked(true);
                self.update_layer_label();
                let before = self.codes_items().len();
                self.code_add(0, 0);
                let marks = slint::Model::row_count(&self.ui.get_code_marks());
                eprintln!(
                    "[nudl-gui] codes shot: all plates: editable {}, marks shown {marks} {}, add refused {}",
                    if self.ui.get_code_editable() { "yes WRONG" } else { "no ok" },
                    ok(marks == 0),
                    ok(self.codes_items().len() == before),
                );
                self.all_plates_picked(false);
                self.delete_plate(1);
                self.set_active_plate(0);
                self.ui.set_show_paths(true);
                wait = Duration::ZERO;
            }
            18 => {
                // Delete all: the plate's marks go with its objects, in the
                // same undo step.
                let before = self.codes_items().len();
                self.clear_plate();
                let cleared = self.codes_items().is_empty();
                self.scene_undo(false);
                let back = self.codes_items().len() == before;
                eprintln!("[nudl-gui] codes shot: delete all clears the marks {}, undo brings them back {}", ok(before > 0 && cleared), ok(back));
                let _ = slint::quit_event_loop();
                return;
            }
            _ => {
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

    /// The slider's menu at layer `layer` (the handle's): a right click on
    /// it; on the phone a long press on the mark there (`on_mark`, held
    /// until [`App::codes_close_menu`]), or a tap on the "+" beside the
    /// handle's tag.
    fn codes_open_menu(&self, layer: usize, on_mark: bool) {
        self.render_now();
        let at = self.codes_mark_at(layer);
        let win = self.ui.window();
        if self.ui.get_phone() && on_mark {
            // A long press on the mark's chip in the handle's row.
            let chip = self.codes_row_chip(layer);
            win.dispatch_event(WindowEvent::PointerPressed { position: chip, button: PointerEventButton::Left });
        } else if self.ui.get_phone() {
            // `CodeRuler`: the tag is its digits (13 px mono, ~8 px each)
            // + 10 px wide, ending 8 px left of the track; the 30 px button
            // 4 px left of it.
            let tag = layer.to_string().len() as f32 * 8.0 + 10.0;
            let plus = slint::LogicalPosition::new(at.x - 18.0 - tag, at.y);
            win.dispatch_event(WindowEvent::PointerMoved { position: plus });
            win.dispatch_event(WindowEvent::PointerPressed { position: plus, button: PointerEventButton::Left });
            win.dispatch_event(WindowEvent::PointerReleased { position: plus, button: PointerEventButton::Left });
        } else {
            win.dispatch_event(WindowEvent::PointerMoved { position: at });
            win.dispatch_event(WindowEvent::PointerPressed { position: at, button: PointerEventButton::Right });
            win.dispatch_event(WindowEvent::PointerReleased { position: at, button: PointerEventButton::Right });
        }
    }

    /// The middle of the chip of the mark on the handle's layer `layer`, in
    /// the handle's row: left of the tag (its digits, 13 px mono, ~8 px
    /// each, + 10 px, ending 8 px left of the track), 4 px apart.
    fn codes_row_chip(&self, layer: usize) -> slint::LogicalPosition {
        let at = self.codes_mark_at(layer);
        let tag = layer.to_string().len() as f32 * 8.0 + 10.0;
        slint::LogicalPosition::new(at.x - 14.0 - tag, at.y)
    }

    /// The handle's row dragged by its mark's chip, 48 px down: where the
    /// handle went (the layer it started on is put back).
    fn codes_drag_row(&self, layer: usize) -> usize {
        self.render_now();
        let chip = self.codes_row_chip(layer);
        let win = self.ui.window();
        win.dispatch_event(WindowEvent::PointerMoved { position: chip });
        win.dispatch_event(WindowEvent::PointerPressed { position: chip, button: PointerEventButton::Left });
        let mut to = chip;
        for k in 1..=4u8 {
            to = slint::LogicalPosition::new(chip.x, chip.y + 12.0 * f32::from(k));
            win.dispatch_event(WindowEvent::PointerMoved { position: to });
        }
        win.dispatch_event(WindowEvent::PointerReleased { position: to, button: PointerEventButton::Left });
        win.dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(20.0, 300.0) });
        let went = usize::try_from(self.ui.get_layer_hi()).unwrap_or(0);
        self.codes_go(layer);
        went
    }

    /// The finger lifted (phone) and Escape: the menu closed.
    fn codes_close_menu(&self) {
        let win = self.ui.window();
        if self.ui.get_phone() {
            let at = self.codes_mark_at(usize::try_from(self.ui.get_layer_hi()).unwrap_or(0));
            win.dispatch_event(WindowEvent::PointerReleased { position: at, button: PointerEventButton::Left });
        }
        let esc = slint::SharedString::from(slint::platform::Key::Escape);
        win.dispatch_event(WindowEvent::KeyPressed { text: esc.clone() });
        win.dispatch_event(WindowEvent::KeyReleased { text: esc });
    }

    /// The active plate's G-code in the package shown (empty: none).
    fn codes_plate_gcode(&self) -> String {
        let number = self.active_result().map_or(1, |r| r.out.plate + 1);
        self.current_package().and_then(|(bytes, _)| crate::sliced::plate_gcode(&bytes, number)).unwrap_or_default()
    }

    /// The project saved as a 3MF and read back: the same marks.
    fn codes_check_saved(&self) {
        let Some(dir) = self.shots.borrow().as_ref().map(|s| s.dir.clone()) else { return };
        let path = dir.join("codes.3mf");
        let (objects, plates, plate_of, layout, bed, pause) = {
            let st = self.st.borrow();
            (
                st.objects.clone(),
                st.plates.list.clone(),
                (0..st.objects.len()).map(|i| st.plate_of(i)).collect::<Vec<_>>(),
                st.layout(),
                st.bed,
                st.profiles[0].str("machine_pause_gcode").unwrap_or("").to_owned(),
            )
        };
        let settings = nudl_gcode::export::project_settings_config(&self.effective(), bed.bambu_name());
        let save = nudl_model::plates::SavePlates { layout, plates: &plates, plate_of: &plate_of, machine_gcodes: (&pause, "") };
        let res = super::paint_mode::save_project_file(&objects, &save, Some(&settings), &path);
        let back = res.as_ref().ok().and_then(|()| nudl_model::plates::load_project(&path, &layout).ok());
        let same = back.as_ref().is_some_and(|b| b.plates.first().map(|p| &p.custom_gcodes) == plates.first().map(|p| &p.custom_gcodes));
        eprintln!(
            "[nudl-gui] codes shot: {} saved and read back: {} ({} marks)",
            path.display(),
            if same { "ok" } else { "WRONG" },
            plates.first().map_or(0, |p| p.custom_gcodes.items.len())
        );
        // As a .bread too: the marks ride nudl's own `PROG` entry.
        let path = dir.join("codes.bread");
        let from = self.st.borrow().bread.clone();
        let res = nudl_model::bread::save_bread(&nudl_model::bread::SaveInput { objects: &objects, plates: &plates, origin: from.as_ref() }, &path);
        let back = res.as_ref().ok().and_then(|_| nudl_model::plates::load_project(&path, &layout).ok());
        let same = back.as_ref().is_some_and(|b| b.plates.iter().map(|p| &p.custom_gcodes).eq(plates.iter().map(|p| &p.custom_gcodes)));
        eprintln!("[nudl-gui] codes shot: {} saved and read back: {}", path.display(), if same { "ok" } else { "WRONG" });
    }

    /// The sliced G-code: each pause and custom mark on its layer, after
    /// the layer change and before the layer's first move.
    fn codes_check_gcode(&self) {
        let number = self.active_result().map_or(1, |r| r.out.plate + 1);
        let Some((bytes, _)) = self.current_package() else {
            eprintln!("[nudl-gui] codes shot: no package to check: WRONG");
            return;
        };
        let Some(text) = crate::sliced::plate_gcode(&bytes, number) else {
            eprintln!("[nudl-gui] codes shot: no G-code in the package: WRONG");
            return;
        };
        let layer_z = self.st.borrow().layer_z.clone();
        let mut z = None;
        let mut found = Vec::new();
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("; Z_HEIGHT: ") {
                z = v.trim().parse::<f64>().ok();
            }
            if line == "; PAUSE_PRINTING" || line == "; CUSTOM_GCODE" {
                found.push((line.to_owned(), z));
            }
        }
        let mut lines = Vec::new();
        for item in self.codes_items() {
            if item.kind == Kind::ToolChange {
                continue;
            }
            let tag = if item.kind == Kind::PausePrint { "; PAUSE_PRINTING" } else { "; CUSTOM_GCODE" };
            let at = layer_z.iter().map(|&lz| (lz, (lz - item.print_z).abs())).min_by(|a, b| a.1.total_cmp(&b.1)).map(|a| a.0);
            let hit = found.iter().any(|(t, fz)| t == tag && fz.zip(at).is_some_and(|(a, b)| (a - b).abs() < 1e-6));
            lines.push(format!("{tag} at Z {:.2} {}", item.print_z, if hit { "ok" } else { "WRONG" }));
        }
        eprintln!("[nudl-gui] codes shot: G-code {}", lines.join("; "));
    }
}
