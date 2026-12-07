//! The plates' screenshots and measurements (`--screenshot <dir>`, at the end
//! of the run or alone with `--only plates`): three plates with objects on
//! each, the active one in amber, the list grouped by plate, the toolpaths
//! with the plate switcher, a move onto another plate and its undo, "Export
//! all" read back, the project saved with its plates and read back, the
//! frame time from 1 to 32 plates of 10 objects, the package of several
//! plates opened as it is; on the phone the plate strip, the plate's sheet
//! and the toolpaths of a plate.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nudl_model::Object;
use nudl_model::plates::PlateInfo;

use super::App;

impl App {
    /// Three plates of the opened model: two copies on plate 1, one turned on
    /// plate 2 (the active one), three on plate 3, named; every plate sliced.
    pub(super) fn shot_three_plates(self: &Rc<Self>) {
        // A project of its own plates opened for the run: those, sliced.
        if self.st.borrow().plates.count() >= 3 && self.st.borrow().sliced.is_none() {
            let t = Instant::now();
            if let Some(s) = self.shots.borrow_mut().as_mut() {
                s.slice_all_at = Some(t);
            }
            self.slice_all();
            self.frame_plates(true);
            eprintln!("[nudl-gui] plates: slicing the project's {} plates (asked in {:.1} ms)", self.st.borrow().plates.count(), t.elapsed().as_secs_f64() * 1000.0);
            return;
        }
        // The opened model; after a sliced file, a 20 mm cube.
        let model = self.st.borrow().objects.first().cloned().unwrap_or_else(|| {
            Object::new("cube".into(), crate::geometry::cuboid([0.0; 3], [20.0; 3]), [0.0, 0.0])
        });
        self.leave_sliced();
        let layout = self.st.borrow().layout();
        self.checkpoint();
        {
            let mut st = self.st.borrow_mut();
            st.objects.clear();
            st.world.clear();
            st.selection.clear();
            st.plates.list = vec![
                PlateInfo { name: "Pair".into(), ..PlateInfo::default() },
                PlateInfo { name: "Turned".into(), ..PlateInfo::default() },
                PlateInfo { name: "Batch".into(), ..PlateInfo::default() },
            ];
            st.plates.active = 1;
        }
        let place = |p: usize, d: [f64; 2], turn: f64| {
            let mut o = model.clone();
            if turn != 0.0 {
                o.placement.rotate(&nudl_model::rotation_from_euler_deg([0.0, 0.0, turn]));
            }
            let c = layout.centre(p);
            o.placement.position = [c[0] + d[0], c[1] + d[1]];
            o
        };
        let objects: Vec<Object> = vec![
            place(0, [-40.0, 0.0], 0.0),
            place(0, [40.0, 0.0], 0.0),
            place(1, [0.0, 0.0], 30.0),
            place(2, [-60.0, 0.0], 0.0),
            place(2, [0.0, 0.0], 0.0),
            place(2, [60.0, 0.0], 0.0),
        ];
        {
            let mut st = self.st.borrow_mut();
            for o in objects {
                st.world.push(Arc::new(o.world_mesh()));
                st.objects.push(o);
            }
        }
        // Whatever does not fit where it was put goes where there is room.
        if !self.all_on_bed(0) {
            let t = Instant::now();
            let items = self.arrange_items(&|_| true, &[0, 1, 2]);
            let plan = nudl_model::PlatePlan { order: vec![0, 1, 2], new_from: 3, max_plates: 3 };
            let placed = nudl_model::arrange_plates(&items, |p| self.plate_params(p), &plan, true);
            let n = self.st.borrow().objects.len();
            self.apply_arrange(&placed, n);
            eprintln!("[nudl-gui] plates: arranged the shot's objects in {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        self.plate_changed();
        self.slice_all();
        self.frame_plates(true);
        let st = self.st.borrow();
        let per: Vec<usize> = (0..st.plates.count()).map(|p| st.objects_on(p).len()).collect();
        eprintln!("[nudl-gui] plates: {} plates, objects per plate {per:?}, active {}", st.plates.count(), st.plates.active + 1);
    }

    /// A move onto another plate by the transform fields (the object list
    /// follows), then its undo.
    pub(super) fn shot_move_across(self: &Rc<Self>) {
        let Some(i) = self.st.borrow().objects_on(2).first().copied() else { return };
        let from = self.st.borrow().plate_of(i);
        self.select(Some(i));
        // Plate 1's centre, from plate 3: the X field is on the object's
        // plate, so a move to another plate is a move past its edge.
        let (layout, pos) = {
            let st = self.st.borrow();
            (st.layout(), st.objects[i].placement.position)
        };
        let to = layout.centre(0);
        let at = layout.offset(2);
        self.transform_edited("x", to[0] - at[0]);
        self.transform_edited("y", to[1] + 60.0 - at[1]);
        let now = self.st.borrow().plate_of(i);
        let keys = self.plate_keys();
        let statuses = self.plate_statuses(&keys);
        eprintln!(
            "[nudl-gui] plates: object {i} moved from plate {:?} to plate {:?} (it was at {:.0}, {:.0}); plate states {statuses:?}",
            from.map(|p| p + 1),
            now.map(|p| p + 1),
            pos[0],
            pos[1]
        );
        self.scene_undo(false);
        self.scene_undo(false);
        let back = self.st.borrow().plate_of(i);
        let keys = self.plate_keys();
        let statuses = self.plate_statuses(&keys);
        eprintln!("[nudl-gui] plates: undone twice: object {i} on plate {:?} again; plate states {statuses:?}", back.map(|p| p + 1));
        self.select(None);
    }

    /// "Export all" written to `path` (no dialog), checked and read back.
    pub(super) fn shot_export_all(self: &Rc<Self>, path: &std::path::Path) {
        self.st.borrow_mut().export_all_path = Some(path.to_path_buf());
        self.export_all();
    }

    /// The project saved with its plates and read back, "Bambu Studio
    /// compatible" (at `path`) and not (beside it, `-nudl`): both read back
    /// the same.
    pub(super) fn shot_save_plates(&self, path: std::path::PathBuf) {
        let (objects, plates, plate_of, layout, bed) = {
            let st = self.st.borrow();
            (
                st.objects.clone(),
                st.plates.list.clone(),
                (0..st.objects.len()).map(|i| st.plate_of(i)).collect::<Vec<_>>(),
                st.layout(),
                st.bed,
            )
        };
        let settings = nudl_gcode::export::project_settings_config(&self.effective(), bed.bambu_name());
        let plain = path.with_file_name(format!("{}-nudl.3mf", path.file_stem().and_then(|s| s.to_str()).unwrap_or("plates")));
        for (file, settings, what) in [(&path, Some(settings.as_slice()), "Bambu Studio compatible"), (&plain, None, "nudl only")] {
            let t = Instant::now();
            let save = nudl_model::plates::SavePlates { layout, plates: &plates, plate_of: &plate_of, machine_gcodes: ("", "") };
            let res = super::paint_mode::save_project_file(&objects, &save, settings, file);
            let saved = t.elapsed().as_secs_f64() * 1000.0;
            let t = Instant::now();
            let back = res.as_ref().ok().and_then(|()| nudl_model::plates::load_project(file, &layout).ok());
            let read = t.elapsed().as_secs_f64() * 1000.0;
            let same = back.as_ref().is_some_and(|b| {
                b.plates == plates
                    && b.objects.len() == objects.len()
                    && b.objects.iter().zip(&objects).all(|(x, y)| {
                        let (a, c) = (x.world_bounds(), y.world_bounds());
                        (0..3).all(|k| (a.0[k] - c.0[k]).abs() < 1e-3 && (a.1[k] - c.1[k]).abs() < 1e-3)
                    })
            });
            eprintln!(
                "[nudl-gui] plates: project ({what}) saved in {saved:.0} ms, read back in {read:.0} ms: {}",
                if same { "same plates, names and places" } else { "DIFFERS" }
            );
        }
    }

    /// `--only priority` (open a project of several heavy plates): the
    /// active plate edited 3 times with nothing else slicing, then 3 times
    /// right after every other plate changed and "Slice all" started, then
    /// 3 times twice, the second edit half a slice after the first (its
    /// slice no longer wanted); each edit's change → preview is logged (the
    /// second's for a double edit). A step waits for the preview, the next
    /// for every plate.
    pub(super) fn priority_shot(self: &Rc<Self>, step: u32) {
        const ROUNDS: u32 = 3;
        let round = step / 2;
        let during = (ROUNDS..2 * ROUNDS).contains(&round);
        let twice = round >= 2 * ROUNDS;
        if round >= 3 * ROUNDS {
            let _ = slint::quit_event_loop();
            return;
        }
        let next = |app: &Rc<Self>| {
            if let Some(s) = app.shots.borrow_mut().as_mut() {
                s.step += 1;
            }
        };
        if step % 2 == 1 {
            let ms = self.shots.borrow_mut().as_mut().and_then(|s| s.last_preview_ms.take()).unwrap_or(f64::NAN);
            let active = self.st.borrow().plates.active;
            let busy = self
                .plate_statuses(&self.plate_keys())
                .iter()
                .enumerate()
                .filter(|(p, s)| *p != active && **s == super::plates::Status::Slicing)
                .count();
            let alone = self.shots.borrow().as_ref().map_or(f64::NAN, |s| s.alone_ms.iter().sum::<f64>() / s.alone_ms.len().max(1) as f64);
            let gap = std::env::var("NUDL_PRIORITY_GAP_MS").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(alone / 2.0);
            let what = if twice {
                format!("again {gap:.0} ms after the edit before")
            } else if during {
                "during slice all".to_owned()
            } else {
                if let Some(s) = self.shots.borrow_mut().as_mut() {
                    s.alone_ms.push(ms);
                }
                "alone".to_owned()
            };
            eprintln!("[nudl-gui] priority: edit {what} → preview {ms:.0} ms ({busy} other plate(s) slicing at the preview)");
            next(self);
            // The next round starts with nothing slicing.
            if during {
                if let Some(s) = self.shots.borrow_mut().as_mut() {
                    s.wait_all = true;
                }
                self.shot_plates_done();
            } else {
                self.next_shot(Duration::from_millis(2500));
            }
            return;
        }
        let active = self.st.borrow().plates.active;
        let nudge = |app: &Rc<Self>, which: &dyn Fn(Option<usize>) -> bool, by: f64| {
            let mut st = app.st.borrow_mut();
            for i in 0..st.objects.len() {
                if which(st.plate_of(i)) {
                    st.objects[i].placement.position[0] += by;
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                }
            }
        };
        self.checkpoint();
        if during {
            // Every other plate changes and slices in the background.
            nudge(self, &|p| p.is_some_and(|p| p != active), 0.2);
            self.plate_changed();
            if let Some(s) = self.shots.borrow_mut().as_mut() {
                s.slice_all_at = Some(Instant::now());
            }
            self.slice_all();
        }
        // Somewhere it never was: no slice of it is kept.
        nudge(self, &|p| p == Some(active), 0.5);
        self.plate_changed();
        if twice {
            // Edited again half a slice later: the preview waited for is
            // the second edit's.
            // `NUDL_PRIORITY_GAP_MS` sets the gap.
            let half = std::env::var("NUDL_PRIORITY_GAP_MS").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or_else(|| {
                self.shots.borrow().as_ref().map_or(0.0, |s| s.alone_ms.iter().sum::<f64>() / s.alone_ms.len().max(1) as f64 / 2.0)
            });
            let weak = Rc::downgrade(self);
            slint::Timer::single_shot(Duration::from_secs_f64(half / 1000.0), move || {
                let Some(app) = weak.upgrade() else { return };
                nudge(&app, &|p| p == Some(active), 0.5);
                app.plate_changed();
                if let Some(s) = app.shots.borrow_mut().as_mut() {
                    s.wait_preview = true;
                    s.step += 1;
                }
            });
            return;
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.wait_preview = true;
            s.step += 1;
        }
    }

    /// The drag path as the mouse drives it, on the objects standing now:
    /// a press on object 0, `moves` pointer moves (each: the gizmo's edit,
    /// the scene's refresh, the plates' keys and rows, the view's upload, the
    /// frame's overlays; no GPU frame) and the release (one undo step, the
    /// plate stale, its slice scheduled).
    pub(super) fn shot_bench_drag(self: &Rc<Self>, moves: usize) {
        self.ui.set_show_paths(false);
        self.frame_plates(true);
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let at = {
            let st = self.st.borrow();
            let Some(wm) = st.world.first() else { return };
            let c = glam::Vec3::new(
                ((wm.min[0] + wm.max[0]) / 2.0) as f32,
                ((wm.min[1] + wm.max[1]) / 2.0) as f32,
                wm.max[2] as f32,
            );
            crate::pick::project(&self.camera.borrow(), c, w, h)
        };
        let Some((x, y)) = at else { return };
        let keys = super::gizmo_input::Keys::default();
        let n = self.st.borrow().objects.len();
        let plates = self.st.borrow().plates.count();
        let t = Instant::now();
        self.pointer(0, 0, x, y, keys);
        let press = t.elapsed().as_secs_f64() * 1000.0;
        let mut times = Vec::with_capacity(moves);
        for k in 0..moves {
            let t = Instant::now();
            self.pointer(2, 0, x + 6.0 + k as f32 * 0.25, y + (k % 7) as f32 * 0.1, keys);
            self.update_overlays();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let t = Instant::now();
        self.pointer(1, 0, x + 6.0 + moves as f32 * 0.25, y, keys);
        let release = t.elapsed().as_secs_f64() * 1000.0;
        let moved = self.st.borrow().objects.first().map(|o| o.placement.position);
        times.sort_by(f64::total_cmp);
        let avg = times.iter().sum::<f64>() / times.len().max(1) as f64;
        eprintln!(
            "[nudl-gui] bench drag: {plates} plate(s), {n} objects: press {press:.2} ms; pointer move avg {avg:.3} ms, median {:.3} ms, p95 {:.3} ms, max {:.3} ms ({moves} moves); release {release:.2} ms (object 0 now at {moved:?})",
            times.get(times.len() / 2).copied().unwrap_or(0.0),
            times.get(times.len() * 95 / 100).copied().unwrap_or(0.0),
            times.last().copied().unwrap_or(0.0),
        );
        self.scene_undo(false);
    }

    /// Frame time with `plates` plates of `per` objects each (copies of the
    /// first object), the camera turning: CPU and GPU, each frame waited for.
    pub(super) fn shot_bench_view(self: &Rc<Self>, plates: usize, per: usize) {
        let Some(model) = self.st.borrow().objects.first().cloned() else { return };
        let layout = self.st.borrow().layout();
        {
            let mut st = self.st.borrow_mut();
            st.objects.clear();
            st.world.clear();
            st.selection.clear();
            st.tower = None;
            st.plates.list = vec![PlateInfo::default(); plates];
            st.plates.active = 0;
            let (w, d) = (model.size()[0].max(1.0), model.size()[1].max(1.0));
            let cols = (per as f64).sqrt().ceil() as usize;
            for p in 0..plates {
                let c = layout.centre(p);
                for k in 0..per {
                    let mut o = model.clone();
                    let (cx, cy) = ((k % cols) as f64, (k / cols) as f64);
                    o.placement.position = [c[0] + (cx - (cols as f64 - 1.0) / 2.0) * (w + 4.0), c[1] + (cy - (cols as f64 - 1.0) / 2.0) * (d + 4.0)];
                    st.world.push(Arc::new(o.world_mesh()));
                    st.objects.push(o);
                }
            }
        }
        self.ui.set_show_paths(false);
        self.refresh_scene();
        let t = Instant::now();
        self.upload_model();
        let first_upload = t.elapsed().as_secs_f64() * 1000.0;
        // A placement change: what the view uploads now, and what it
        // uploaded before plates (every object's bed-space mesh merged into
        // one vertex and index buffer).
        let t = Instant::now();
        {
            let mut st = self.st.borrow_mut();
            st.objects[0].placement.position[0] += 1.0;
            st.world[0] = Arc::new(st.objects[0].world_mesh());
        }
        self.upload_model();
        let move_upload = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let merged = {
            let st = self.st.borrow();
            let (vertices, indices) = crate::geometry::merged_for_bench(&st.world);
            let fits = self.renderer.borrow().bench_upload(&vertices, &indices);
            (vertices.len(), fits)
        };
        let (merged, fits) = merged;
        let old_upload = t.elapsed().as_secs_f64() * 1000.0;
        self.frame_plates(true);
        let mut times = Vec::with_capacity(60);
        for k in 0..60 {
            self.camera.borrow_mut().orbit(6.0, if k % 20 < 10 { 0.5 } else { -0.5 });
            let t = Instant::now();
            self.render_now();
            self.renderer.borrow().wait_idle();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        let avg = times.iter().sum::<f64>() / times.len() as f64;
        eprintln!(
            "[nudl-gui] bench view: {plates} plate(s) x {per} objects ({} objects, {} triangles each): frame avg {avg:.2} ms, median {:.2} ms, p95 {:.2} ms; first upload {first_upload:.1} ms; one object moved: {move_upload:.2} ms (before plates: merge + upload {old_upload:.1} ms of {merged} vertices{})",
            plates * per,
            model.mesh.faces().len(),
            times[times.len() / 2],
            times[times.len() * 95 / 100],
            if fits { "" } else { ", over the GPU's buffer limit: the view could not show it" },
        );
    }

    /// The mouse through the window as Windows sends it (Slint's own
    /// events, so the view's TouchArea sees them): a right drag on the
    /// floor and on a model and a middle drag must pan; a right click that
    /// stays put on a plate's floor opens its menu (closed with Escape).
    /// Logs `pan:` with how far each moved the view.
    pub(super) fn shot_pan(self: &Rc<Self>) {
        use slint::ComponentHandle as _;
        use slint::platform::{PointerEventButton, WindowEvent};
        self.ui.set_show_paths(false);
        self.frame_plates(true);
        self.render_now();
        let (left, top) = (self.ui.get_vp_left(), self.ui.get_vp_top());
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let at = |p: glam::Vec3| crate::pick::project(&self.camera.borrow(), p, w, h);
        // A point of the active plate's floor with nothing on it, and the
        // first object's top.
        let (lo, hi) = self.bed_rect();
        let floor = (1..20)
            .flat_map(|i| (1..20).map(move |j| (i, j)))
            .filter_map(|(i, j)| {
                let x = lo[0] + (hi[0] - lo[0]) * f64::from(i) / 20.0;
                let y = lo[1] + (hi[1] - lo[1]) * f64::from(j) / 20.0;
                at(glam::Vec3::new(x as f32, y as f32, 0.0))
            })
            .find(|&(x, y)| x > 40.0 && y > 40.0 && x < w - 120.0 && y < h - 80.0 && self.pick(x, y).is_none());
        let model = {
            let st = self.st.borrow();
            st.world.first().map(|wm| {
                glam::Vec3::new(((wm.min[0] + wm.max[0]) / 2.0) as f32, ((wm.min[1] + wm.max[1]) / 2.0) as f32, wm.max[2] as f32)
            })
        }
        .and_then(at)
        .filter(|&(x, y)| self.pick(x, y).is_some());
        let win = self.ui.window();
        let pos = |x: f32, y: f32| slint::LogicalPosition::new(left + x, top + y);
        let mut report = Vec::new();
        let tries = [("right on the floor", PointerEventButton::Right, floor), ("right on a model", PointerEventButton::Right, model), ("middle", PointerEventButton::Middle, floor)];
        for (what, button, start) in tries {
            let Some((x, y)) = start else {
                report.push(format!("{what}: no point"));
                continue;
            };
            let before = self.camera.borrow().target;
            let placed: Vec<[f64; 2]> = self.st.borrow().objects.iter().map(|o| o.placement.position).collect();
            win.dispatch_event(WindowEvent::PointerMoved { position: pos(x, y) });
            win.dispatch_event(WindowEvent::PointerPressed { position: pos(x, y), button });
            // Slow steps, a pixel or two each, as a hand drags.
            for k in 1..=40 {
                win.dispatch_event(WindowEvent::PointerMoved { position: pos(x + k as f32 * 1.5, y + k as f32 * 0.75) });
            }
            win.dispatch_event(WindowEvent::PointerReleased { position: pos(x + 60.0, y + 30.0), button });
            let moved = (self.camera.borrow().target - before).length();
            let still = self.st.borrow().objects.iter().map(|o| o.placement.position).eq(placed.iter().copied());
            report.push(format!("{what}: view moved {moved:.1} mm{}", if still { "" } else { ", AN OBJECT MOVED" }));
        }
        // A right click without a drag on the floor (the view framed
        // again, as it was): the plate's menu.
        self.frame_plates(true);
        self.render_now();
        let asked = self.ui.get_view_menu_asked();
        if let Some((x, y)) = floor {
            let before = self.camera.borrow().target;
            win.dispatch_event(WindowEvent::PointerMoved { position: pos(x, y) });
            win.dispatch_event(WindowEvent::PointerPressed { position: pos(x, y), button: PointerEventButton::Right });
            win.dispatch_event(WindowEvent::PointerMoved { position: pos(x + 1.0, y + 1.0) });
            win.dispatch_event(WindowEvent::PointerReleased { position: pos(x + 1.0, y + 1.0), button: PointerEventButton::Right });
            let opened = self.ui.get_view_menu_asked() != asked;
            let moved = (self.camera.borrow().target - before).length();
            report.push(format!("right click: menu {}, view moved {moved:.2} mm", if opened { "opened" } else { "NOT opened" }));
        }
        eprintln!("[nudl-gui] pan: {} plate(s): {}", self.st.borrow().plates.count(), report.join("; "));
    }

    /// Closes the menu a right click opened (Escape, as a key).
    pub(super) fn shot_close_menu(&self) {
        use slint::ComponentHandle as _;
        use slint::platform::{Key, WindowEvent};
        let esc: slint::SharedString = Key::Escape.into();
        self.ui.window().dispatch_event(WindowEvent::KeyPressed { text: esc.clone() });
        self.ui.window().dispatch_event(WindowEvent::KeyReleased { text: esc });
    }

    /// `--only pack`: what `--open` brought (all of it, arranged as it
    /// came), shot; packed into fewest plates, shot again; the pack undone
    /// in one step and redone. Logs `pack shot:` lines and quits.
    pub(super) fn pack_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        let phone = self.ui.get_phone();
        let name = |n: &str| if phone { format!("phone-{n}") } else { n.to_owned() };
        let busy = {
            let st = self.st.borrow();
            st.arranging || !st.loads.idle() || st.objects.is_empty()
        };
        // The pack under way, once: its progress and Cancel.
        let first_look = self.shots.borrow().as_ref().is_some_and(|s| s.sub == 0);
        if step == 2 && busy && self.ui.get_packing() && first_look {
            save(&name("pack-progress.png"));
            eprintln!("[nudl-gui] pack shot: under way: {:?}", self.ui.get_pack_progress().as_str());
            if let Some(s) = self.shots.borrow_mut().as_mut() {
                s.sub = 1;
            }
        }
        if busy {
            self.next_shot(Duration::from_millis(200));
            return;
        }
        let per_plate = |app: &Rc<Self>| app.st.borrow().by_plate(false).iter().map(Vec::len).collect::<Vec<_>>();
        let next = |app: &Rc<Self>| {
            if let Some(s) = app.shots.borrow_mut().as_mut() {
                s.step += 1;
            }
        };
        // Even steps frame the plates and let the view draw; odd ones shoot.
        if step.is_multiple_of(2) && step < 6 {
            self.frame_plates(true);
            self.request_render();
            next(self);
            self.next_shot(Duration::from_millis(700));
            return;
        }
        let outside = || (0..self.st.borrow().objects.len()).filter(|&i| !self.st.borrow().printable(i)).count();
        match step {
            1 => {
                save(&name("pack-before.png"));
                eprintln!(
                    "[nudl-gui] pack shot: opened {} object(s) on {} plate(s) {:?}, {} not printable; name {:?}",
                    self.st.borrow().objects.len(),
                    self.st.borrow().plates.count(),
                    per_plate(self),
                    outside(),
                    self.ui.get_model_name().as_str(),
                );
                next(self);
                self.repack();
                self.next_shot(Duration::from_millis(300));
            }
            3 => {
                save(&name("pack.png"));
                eprintln!("[nudl-gui] pack shot: packed onto {} plate(s) {:?}, {} not printable", self.st.borrow().plates.count(), per_plate(self), outside());
                // One undo brings the plates back as they were, one redo
                // the pack.
                self.scene_undo(false);
                let undone = (self.st.borrow().plates.count(), per_plate(self));
                self.scene_undo(true);
                eprintln!("[nudl-gui] pack shot: undone: {} plate(s) {:?}; redone: {} plate(s)", undone.0, undone.1, self.st.borrow().plates.count());
                next(self);
                self.next_shot(Duration::from_millis(100));
            }
            _ => {
                save(&name("pack-after-undo-redo.png"));
                let _ = slint::quit_event_loop();
            }
        }
    }
}
