//! Editing the plate by touch (the phone layout) and the plate's copy tools:
//! turning the selection with a two-finger twist, the number of copies,
//! filling the bed with copies (Bambu's `FillBedJob`, planned by
//! `nudl_model::plan_fill_bed`), clearing the plate, and the marks drawn over
//! the 3D view (the bed's front). One finger drags the gizmo's handles
//! (`gizmo_input.rs`), on the phone as on the desktop.
//!
//! Copies are objects that share the selected one's mesh (`Arc::ptr_eq`):
//! what duplicating makes, Bambu's instances of one object.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use glam::Vec3;
use nudl_model::{ArrangeItem, FillPlan, Object, Placed};
use slint::SharedString;

use super::{App, with_app};
use crate::gizmo::axis::Axis;
use crate::gizmo::drag::HandleHit;
use crate::i18n::{fill, tr};
use crate::pick;

/// The most copies "Cantidad de copias" makes (Bambu's dialog: 1000).
pub(super) const MAX_COPIES: usize = 1000;

/// Object `i` and its copies (objects sharing its mesh), `i` first, then
/// the others in plate order.
pub(super) fn group_of(objects: &[Object], i: usize) -> Vec<usize> {
    let Some(o) = objects.get(i) else { return Vec::new() };
    std::iter::once(i)
        .chain((0..objects.len()).filter(|&k| k != i && Arc::ptr_eq(&objects[k].mesh, &o.mesh)))
        .collect()
}

/// The distinct models among `selection` (one object per mesh, the first
/// picked of each), in the order they were picked.
pub(super) fn models_of(objects: &[Object], selection: &[usize]) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    for &i in selection {
        if !out.iter().any(|&j| Arc::ptr_eq(&objects[j].mesh, &objects[i].mesh)) {
            out.push(i);
        }
    }
    out
}

/// How many copies of `templates` (footprint areas, mm²) an even mix
/// tries to add to a bed of `bed_area` mm² where `taken` mm² are covered:
/// Bambu's estimate for one template (`FillBedJob`'s `needed_items`), the
/// templates grown by half the `gap` and taken in turn.
/// A fill-bed worker's answer should it panic ([`App::fill_failed`]).
fn fill_answer() -> crate::guard::Answer<impl FnOnce()> {
    crate::guard::Answer::new(|| {
        let _ = slint::invoke_from_event_loop(|| with_app(|app| app.fill_failed()));
    })
}

pub(super) fn mix_count(templates: &[f64], taken: f64, bed_area: f64, gap: f64) -> usize {
    if templates.is_empty() {
        return 0;
    }
    let grown = templates.iter().map(|a| (a.max(0.0).sqrt() + gap).powi(2)).sum::<f64>() / templates.len() as f64;
    if grown <= 0.0 {
        return 0;
    }
    (((bed_area - taken) / grown).max(0.0) as usize).min(MAX_COPIES)
}

fn area(poly: &[[f64; 2]]) -> f64 {
    let n = poly.len();
    (0..n)
        .map(|i| {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum::<f64>()
        .abs()
        / 2.0
}

impl App {
    /// Turns the selection by `radians` about Z (counter-clockwise seen
    /// from above) and shows the angle. One object turns in place; several
    /// turn together about `center`, as one rigid piece.
    fn turn_selection(&self, radians: f64, center: [f64; 2]) {
        let (z, n) = {
            let mut st = self.st.borrow_mut();
            let which = st.selection.clone();
            let r = nudl_model::rotation_from_euler_deg([0.0, 0.0, radians.to_degrees()]);
            let (s, c) = radians.sin_cos();
            for &i in &which {
                let o = &mut st.objects[i];
                o.placement.rotate(&r);
                if which.len() > 1 {
                    let p = o.placement.position;
                    let (dx, dy) = (p[0] - center[0], p[1] - center[1]);
                    o.placement.position = [center[0] + c * dx - s * dy, center[1] + s * dx + c * dy];
                }
                st.world[i] = Arc::new(st.objects[i].world_mesh());
            }
            let Some(main) = st.selected() else { return };
            (nudl_model::euler_deg(&st.objects[main].placement.rotation)[2], which.len())
        };
        self.ui.set_hint(
            if n > 1 {
                fill(tr("{} objects · Rotation Z {}°"), &[&n, &format!("{z:.0}")])
            } else {
                fill(tr("Rotation Z {}°"), &[&format!("{z:.0}")])
            }
            .into(),
        );
        self.refresh_scene();
        self.upload_model();
        self.request_render();
    }

    /// The point the selection turns about: one object's own centre, or
    /// the centre of several's bounding box.
    fn turn_center(&self) -> Option<[f64; 2]> {
        let st = self.st.borrow();
        let (lo, hi) = super::selection::bounds(&st)?;
        Some([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0])
    }

    /// Two fingers came down at `(x, y)` (their centre): they end what one
    /// finger started, and turn the selection when they are on a selected
    /// object.
    pub(super) fn twist_started(self: &Rc<Self>, x: f32, y: f32) {
        let drag = self.st.borrow_mut().drag.take();
        if matches!(drag, Some(super::Drag::Object { moved: false, .. })) {
            self.st.borrow_mut().gizmo = None;
        } else {
            self.gizmo_release();
        }
        let on = !self.ui.get_show_paths()
            && !self.painting()
            && self.pick(x, y).is_some_and(|(i, _, _)| self.st.borrow().selection.contains(&i));
        let center = self.turn_center().filter(|_| on);
        if center.is_some() {
            let before = self.snapshot();
            self.st.borrow_mut().pending = Some(before);
        }
        self.st.borrow_mut().twist = center.map(|c| (c, false));
    }

    /// A twist of `degrees` (screen clockwise) while it turns the
    /// selection; false when the fingers move the view instead.
    pub(super) fn twist_by(&self, degrees: f32) -> bool {
        let Some((center, _)) = self.st.borrow().twist else { return false };
        if degrees.abs() > 1e-4 {
            // Clockwise on screen is clockwise seen from above (minus about
            // Z); seen from below it is the other way.
            let sign = if self.camera.borrow().pitch >= 0.0 { -1.0 } else { 1.0 };
            self.st.borrow_mut().twist = Some((center, true));
            self.turn_selection(sign * f64::from(degrees).to_radians(), center);
        }
        true
    }

    /// The fingers came up: a twist that turned is one undo step.
    pub(super) fn twist_ended(self: &Rc<Self>) {
        let twist = self.st.borrow_mut().twist.take();
        let before = self.st.borrow_mut().pending.take();
        if matches!(twist, Some((_, true))) {
            if let Some(before) = before {
                self.record_step(before);
            }
            self.ui.set_hint(SharedString::new());
            self.plate_changed();
        }
    }

    /// "Cantidad de copias": the selected object and its copies become `n`
    /// objects. New copies are arranged around the plate (the rest stays);
    /// fewer drops the last copies, never the selected object.
    pub(super) fn set_copies(self: &Rc<Self>, n: usize) {
        let n = n.clamp(1, MAX_COPIES);
        let Some(sel) = self.st.borrow().selected() else { return };
        let group = group_of(&self.st.borrow().objects, sel);
        if n == group.len() {
            return;
        }
        self.checkpoint();
        self.paint_leave();
        self.paint_forget_history();
        let mut added = None;
        if n > group.len() {
            let first_new = {
                let mut st = self.st.borrow_mut();
                let first_new = st.objects.len();
                let (o, w) = (st.objects[sel].clone(), st.world[sel].clone());
                for _ in group.len()..n {
                    st.objects.push(o.clone());
                    st.world.push(w.clone());
                }
                first_new
            };
            added = Some(first_new);
        } else {
            let mut st = self.st.borrow_mut();
            let mut drop: Vec<usize> = group[1..].iter().rev().take(group.len() - n).copied().collect();
            drop.sort_unstable();
            for &i in drop.iter().rev() {
                st.objects.remove(i);
                st.world.remove(i);
            }
            st.selection = vec![sel - drop.iter().filter(|&&i| i < sel).count()];
            st.multi = false;
        }
        self.plate_changed();
        // The new copies go where there is room, on the arrange's thread.
        if let Some(first_new) = added {
            self.arrange_new(first_new);
        }
    }

    /// "Llenar la cama": as many copies of the selected object as fit,
    /// Bambu's "Fill bed with copies" (`nudl_model::plan_fill_bed`); with
    /// several models selected, an even mix of them in the free space. The
    /// rest of the plate stays; the selection stays selected. The arrange
    /// path runs on a thread (seconds on a phone), the grid path at once;
    /// either is one undo step and the copies slide out of their model.
    pub(super) fn fill_bed(self: &Rc<Self>) {
        let Some(sel) = self.st.borrow().selected() else { return };
        if self.st.borrow().filling || self.st.borrow().arranging {
            return;
        }
        let active = self.st.borrow().plates.active;
        if self.refuse_locked(active) {
            return;
        }
        let models = {
            let st = self.st.borrow();
            models_of(&st.objects, &st.selection)
        };
        let before = self.snapshot();
        let starts: Vec<[f64; 2]> = self.st.borrow().objects.iter().map(|o| o.placement.position).collect();
        if models.len() > 1 {
            self.fill_bed_mix(models, before, starts);
            return;
        }
        let (lo, hi) = self.bed_rect();
        let t = Instant::now();
        let (group, plan) = {
            let st = self.st.borrow();
            let group = group_of(&st.objects, sel);
            let mine: Vec<Vec<[f64; 2]>> = group.iter().map(|&i| st.objects[i].footprint()).collect();
            // Bambu's unselected objects on the plate (those off it are
            // left out), and the prime tower.
            let active = st.plates.active;
            let others: Vec<Vec<[f64; 2]>> = (0..st.objects.len())
                .filter(|&i| !group.contains(&i) && st.plate_of(i) == Some(active) && st.printable(i))
                .map(|i| st.objects[i].footprint())
                .chain(self.tower_item(&st).map(|t| t.footprint))
                .collect();
            (group, nudl_model::plan_fill_bed(&mine, &others, &self.fill_params(lo, hi)))
        };
        self.paint_leave();
        self.paint_forget_history();
        let from = self.st.borrow().objects[sel].placement.position;
        match plan {
            FillPlan::Grid(cells) => {
                let added = cells.len();
                {
                    let mut st = self.st.borrow_mut();
                    let o = st.objects[sel].clone();
                    for c in cells {
                        let mut copy = o.clone();
                        copy.placement.position = c;
                        st.world.push(Arc::new(copy.world_mesh()));
                        st.objects.push(copy);
                    }
                }
                self.fill_bed_finish(sel, added, "grid", t, Some(before), &starts, from);
            }
            FillPlan::Nest(k) => {
                // As the arrange: on a bed slinger the instances turn along Y
                // first (Bambu's `align_to_y_axis` rotations).
                if self.st.borrow().profiles[0].str("printer_structure") == Some("i3") {
                    let mut st = self.st.borrow_mut();
                    for &g in &group {
                        if st.objects[g].align_to_y_axis() {
                            st.world[g] = Arc::new(st.objects[g].world_mesh());
                        }
                    }
                }
                let (items, count, origin, generation) = {
                    let mut st = self.st.borrow_mut();
                    st.filling = true;
                    st.pending = Some(before);
                    let tpl = st.objects[sel].footprint();
                    let active = st.plates.active;
                    // Objects on other plates are no obstacle here.
                    let items: Vec<ArrangeItem> = st
                        .objects
                        .iter()
                        .enumerate()
                        .map(|(i, o)| ArrangeItem {
                            footprint: if group.contains(&i) || st.plate_of(i) == Some(active) { o.footprint() } else { Vec::new() },
                            fixed: !group.contains(&i),
                        })
                        .chain((0..k).map(|_| ArrangeItem {
                            footprint: tpl.clone(),
                            fixed: false,
                        }))
                        .chain(self.tower_item(&st))
                        .collect();
                    (items, st.objects.len(), st.objects[sel].placement.position, st.plate_gen)
                };
                self.notify_keyed("fill", crate::notices::Level::Info, tr("Filling the bed…"), Vec::new());
                self.ui.set_busy(true);
                let params = self.fill_params(lo, hi);
                std::thread::spawn(move || {
                    let mut answer = fill_answer();
                    // Bambu turns the final centring off here.
                    let placed = nudl_model::arrange_with(&items, &params, false);
                    answer.disarm();
                    let _ = slint::invoke_from_event_loop(move || {
                        with_app(|app| {
                            app.fill_bed_arranged(sel, generation, count, &[(sel, origin)], &placed, &starts, t);
                        });
                    });
                });
            }
        }
    }

    /// Fill bed with several models selected: everything on the plate
    /// stays, copies of each model in turn fill the free space (the
    /// arrange, no final centring), those without room are dropped.
    fn fill_bed_mix(self: &Rc<Self>, models: Vec<usize>, before: super::history::Snapshot, starts: Vec<[f64; 2]>) {
        let (lo, hi) = self.bed_rect();
        let Some(&sel) = models.last() else { return };
        let t = Instant::now();
        self.paint_leave();
        self.paint_forget_history();
        let (items, count, templates, generation) = {
            let mut st = self.st.borrow_mut();
            st.filling = true;
            st.pending = Some(before);
            let tower = self.tower_item(&st);
            let active = st.plates.active;
            // Only the active plate's objects take room on it.
            let fixed: Vec<ArrangeItem> = st
                .objects
                .iter()
                .enumerate()
                .map(|(i, o)| ArrangeItem {
                    footprint: if st.plate_of(i) == Some(active) { o.footprint() } else { Vec::new() },
                    fixed: true,
                })
                .chain(tower)
                .collect();
            let shapes: Vec<Vec<[f64; 2]>> = models.iter().map(|&m| st.objects[m].footprint()).collect();
            let taken: f64 = fixed.iter().map(|f| area(&f.footprint)).sum();
            let bed = ((hi[0] - lo[0]) * (hi[1] - lo[1])).max(0.0);
            let areas: Vec<f64> = shapes.iter().map(|s| area(s)).collect();
            let k = mix_count(&areas, taken, bed, self.arrange_gap());
            let templates: Vec<(usize, [f64; 2])> =
                (0..k).map(|j| models[j % models.len()]).map(|m| (m, st.objects[m].placement.position)).collect();
            let copies = (0..k).map(|j| ArrangeItem {
                footprint: shapes[j % shapes.len()].clone(),
                fixed: false,
            });
            // The copies first in the list would be placed by the arrange
            // before the fixed objects are known: fixed ones lead.
            let items: Vec<ArrangeItem> = fixed.into_iter().chain(copies).collect();
            (items, st.objects.len(), templates, st.plate_gen)
        };
        let fixed_count = items.len() - templates.len();
        self.notify_keyed("fill", crate::notices::Level::Info, tr("Filling the bed…"), Vec::new());
        self.ui.set_busy(true);
        let params = self.fill_params(lo, hi);
        std::thread::spawn(move || {
            let mut answer = fill_answer();
            let mut placed = nudl_model::arrange_with(&items, &params, false);
            // Back to the plate's order: the objects, then the copies (the
            // tower, fixed, dropped).
            let copies = placed.split_off(fixed_count);
            placed.truncate(count);
            placed.extend(copies);
            answer.disarm();
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| app.fill_bed_arranged(sel, generation, count, &templates, &placed, &starts, t));
            });
        });
    }

    /// The fill-bed arrange panicked: `filling` set for good would block
    /// undo, arrange and every later fill.
    fn fill_failed(self: &Rc<Self>) {
        {
            let mut st = self.st.borrow_mut();
            if !st.filling {
                return;
            }
            st.filling = false;
            st.pending = None;
        }
        self.ui.set_busy(false);
        self.notify_keyed("fill", crate::notices::Level::Error, tr("Filling the bed stopped unexpectedly: nothing was added."), Vec::new());
        self.arrange_ended();
    }

    /// The fill-bed arrange is back: the instances move, the copies that
    /// found room come (copy `j` of `templates[j]`, which was at the given
    /// place), unless the plate changed meanwhile.
    #[allow(clippy::too_many_arguments)]
    fn fill_bed_arranged(
        self: &Rc<Self>,
        sel: usize,
        generation: u64,
        count: usize,
        templates: &[(usize, [f64; 2])],
        placed: &[Placed],
        starts: &[[f64; 2]],
        t: Instant,
    ) {
        let before = self.st.borrow_mut().pending.take();
        let added = {
            let mut st = self.st.borrow_mut();
            st.filling = false;
            if st.plate_gen != generation || st.objects.len() != count || sel >= count {
                drop(st);
                self.ui.set_busy(false);
                self.notify_keyed("fill", crate::notices::Level::Info, tr("The bed was not filled: the plate changed while arranging."), Vec::new());
                return;
            }
            let models: Vec<(Object, [f64; 2])> = templates.iter().map(|&(m, at)| (st.objects[m].clone(), at)).collect();
            for (i, p) in placed.iter().enumerate().take(count) {
                if let Placed::Moved(d) = p {
                    st.objects[i].placement.position[0] += d[0];
                    st.objects[i].placement.position[1] += d[1];
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                }
            }
            let mut added = 0;
            for (j, p) in placed.iter().skip(count).enumerate() {
                // The prime tower comes last, fixed.
                if let (Placed::Moved(d), Some((model, origin))) = (p, models.get(j % models.len().max(1))) {
                    let mut copy = model.clone();
                    copy.placement.position = [origin[0] + d[0], origin[1] + d[1]];
                    st.world.push(Arc::new(copy.world_mesh()));
                    st.objects.push(copy);
                    added += 1;
                }
            }
            added
        };
        let from = templates.first().map_or([0.0; 2], |t| t.1);
        self.fill_bed_finish(sel, added, "arrange", t, before, starts, from);
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_bed_finish(
        self: &Rc<Self>,
        sel: usize,
        added: usize,
        path: &str,
        t: Instant,
        before: Option<super::history::Snapshot>,
        starts: &[[f64; 2]],
        from: [f64; 2],
    ) {
        eprintln!(
            "[nudl-gui] fill bed ({path}): {added} copies in {:.0} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
        {
            let mut st = self.st.borrow_mut();
            st.multi = false;
            if st.selection.is_empty() {
                st.selection = vec![sel];
            }
        }
        if let Some(before) = before
            && added > 0
        {
            self.record_step(before);
        }
        if added == 0 {
            self.notify_keyed("fill", crate::notices::Level::Info, tr("No more copies fit on the bed."), Vec::new());
        } else {
            self.notify_keyed("fill", crate::notices::Level::Success, &fill(tr("Added {} copies to fill the bed."), &[&added]), Vec::new());
        }
        self.frame_plate();
        self.slide_from(starts, Some(from));
        self.plate_changed();
    }

    /// "Delete all": the active plate's objects go (Bambu's delete all
    /// acts on the plate shown), the other plates stay. With one plate,
    /// objects on no plate go too.
    pub(super) fn clear_plate(self: &Rc<Self>) {
        let gone = self.st.borrow().plate_scope();
        let marks = {
            let st = self.st.borrow();
            st.plates.list.get(st.plates.active).is_some_and(|p| !p.custom_gcodes.is_empty())
        };
        if !gone.is_empty() || marks {
            self.checkpoint();
        }
        self.paint_leave();
        self.paint_forget_history();
        {
            let mut st = self.st.borrow_mut();
            for &i in gone.iter().rev() {
                st.objects.remove(i);
                st.world.remove(i);
            }
            // The plate's G-code by layer goes with all its objects (the next
            // model must not pause there); with nothing left anywhere every
            // plate's, as Bambu's delete all (`Plater.cpp`
            // `delete_all_objects_from_model`: `plates_custom_gcodes.clear()`).
            let p = st.plates.active;
            if let Some(info) = st.plates.list.get_mut(p) {
                info.custom_gcodes = nudl_model::custom_gcode::Info::default();
            }
            if st.objects.is_empty() {
                for info in &mut st.plates.list {
                    info.custom_gcodes = nudl_model::custom_gcode::Info::default();
                }
            }
            st.selection.clear();
            st.multi = false;
            st.lay_mode = false;
            st.tower = None;
            st.drag = None;
            st.gizmo = None;
            st.twist = None;
        }
        self.ui.set_lay_mode(false);
        self.ui.set_show_paths(false);
        self.plate_changed();
    }

    /// `--screenshot` on the phone: drives the selected object as fingers
    /// would (a tap off it and back on it, a drag on it, the gizmo's Rotate
    /// tool a quarter turn of the Z ring, its Scale tool's ball, a 30°
    /// clockwise twist, an undo) and logs what came of it.
    pub(super) fn shot_touch_checks(self: &Rc<Self>) {
        let Some(i) = self.st.borrow().selected() else { return };
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let keys = super::gizmo_input::Keys::default();
        let rot_z = |app: &Self| nudl_model::euler_deg(&app.st.borrow().objects[i].placement.rotation)[2];
        let pos = |app: &Self| app.st.borrow().objects[i].placement.position;
        let center = |app: &Self| {
            let st = app.st.borrow();
            let wm = &st.world[i];
            Vec3::new(
                ((wm.min[0] + wm.max[0]) / 2.0) as f32,
                ((wm.min[1] + wm.max[1]) / 2.0) as f32,
                ((wm.min[2] + wm.max[2]) / 2.0) as f32,
            )
        };
        let screen = |app: &Self, p: Vec3| pick::project(&app.camera.borrow(), p, w, h);
        let Some((cx, cy)) = screen(self, center(self)) else { return };
        // A tap on the empty bed's corner, then on the object.
        self.pointer(0, 0, 4.0, 4.0, keys);
        self.pointer(1, 0, 4.0, 4.0, keys);
        let off = self.st.borrow().selected();
        self.pointer(0, 0, cx, cy, keys);
        self.pointer(1, 0, cx, cy, keys);
        let on = self.st.borrow().selected();
        // A drag on it, off the gizmo's centre: 40 px right.
        let p0 = pos(self);
        let (sx, sy) = (cx - 6.0, cy + 10.0);
        self.pointer(0, 0, sx, sy, keys);
        for k in 1..=8 {
            self.pointer(2, 0, sx + 5.0 * k as f32, sy, keys);
        }
        self.pointer(1, 0, sx + 40.0, sy, keys);
        let p1 = pos(self);
        // The Rotate tool: the Z ring a quarter turn.
        let z0 = rot_z(self);
        self.set_gizmo_tool(1);
        let turned = self.ring_turn(Axis::Z, 90.0);
        let z1 = rot_z(self);
        // The Scale tool: the centre ball, a shaft length right (2x).
        self.set_gizmo_tool(2);
        let s0 = self.st.borrow().objects[i].placement.scale[0];
        let ball = self.handle_spot(HandleHit::ScaleUniform);
        if let Some((bx, by)) = ball {
            self.pointer(0, 0, bx, by, keys);
            for k in 1..=6 {
                self.pointer(2, 0, bx + 10.0 * k as f32, by, keys);
            }
            self.pointer(1, 0, bx + 60.0, by, keys);
        }
        let s1 = self.st.borrow().objects[i].placement.scale[0];
        self.scene_undo(false);
        let s2 = self.st.borrow().objects[i].placement.scale[0];
        self.set_gizmo_tool(0);
        // Two fingers on it, a twist of 30° clockwise.
        let (tx, ty) = screen(self, center(self)).unwrap_or((cx, cy));
        self.twist_started(tx, ty);
        self.pinch(1.0, 15.0, 0.0, 0.0);
        self.pinch(1.0, 15.0, 0.0, 0.0);
        self.twist_ended();
        let z2 = rot_z(self);
        eprintln!(
            "[nudl-gui] touch: tap off → {off:?}, tap on → {on:?}; drag 40 px → X {:.1} → {:.1} mm, Y {:.1} → {:.1}; Z ring \
             {turned} quarter turn → Z {z0:.0}° → {z1:.0}°; ball {ball:?} 60 px → scale {s0:.2} → {s1:.2}, undo → {s2:.2}; \
             twist 30° clockwise → {z2:.0}°",
            p0[0], p1[0], p0[1], p1[1]
        );
    }

    /// Where the marks over the 3D view go: the "FRENTE" label under the
    /// bed's front edge (−Y: where one stands at the A1).
    pub(super) fn update_overlays(&self) {
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let on_screen = |p: &(f32, f32)| p.0 >= 0.0 && p.0 <= w && p.1 >= 0.0 && p.1 <= h;
        let (lo, hi) = self.bed_rect();
        let front = Vec3::new(((lo[0] + hi[0]) / 2.0) as f32, lo[1] as f32 - 9.0, 0.0);
        let at = pick::project(&self.camera.borrow(), front, w, h).filter(on_screen);
        let front_at = at;
        self.ui.set_front_visible(at.is_some());
        if let Some((x, y)) = at {
            self.ui.set_front_x(x);
            self.ui.set_front_y(y);
        }
        self.ui.set_gizmo_visible(self.gizmo_shown());
        // Each plate's name at its back left corner (with several), no
        // wider than the plate's back edge; one that would still cover
        // another (the active plate's goes first) shows its number only.
        let labels: Vec<crate::PlateLabel> = {
            let st = self.st.borrow();
            let layout = st.layout();
            let count = st.plates.count();
            if count < 2 {
                Vec::new()
            } else {
                let cam = self.camera.borrow();
                let phone = self.ui.get_phone();
                let by_plate = st.by_plate(false);
                // Every plate's floor on screen: a plate's tools cover none.
                let floors: Vec<Vec<(f32, f32)>> = (0..count)
                    .map(|q| {
                        let (lo, hi) = layout.rect(q);
                        [[lo[0], lo[1]], [hi[0], lo[1]], [hi[0], hi[1]], [lo[0], hi[1]]]
                            .iter()
                            .filter_map(|c| pick::project(&cam, Vec3::new(c[0] as f32, c[1] as f32, 0.0), w, h))
                            .collect()
                    })
                    .collect();
                let mut labels: Vec<crate::PlateLabel> = (0..count)
                    .filter_map(|p| {
                        let (lo, hi) = layout.rect(p);
                        let corner = Vec3::new(lo[0] as f32, hi[1] as f32 + 3.0, 0.0);
                        let (x, y) = pick::project(&cam, corner, w, h).filter(on_screen)?;
                        let right = pick::project(&cam, Vec3::new(hi[0] as f32, hi[1] as f32 + 3.0, 0.0), w, h);
                        // The number and the gap before the name.
                        let room = right.map_or(160.0, |r| (r.0 - x).abs()) - LABEL_NUMBER;
                        // Bambu's tools in a row behind the plate, after its
                        // label, ending at the back right corner; where that
                        // strip is another plate's (rows of plates) or would
                        // leave the name only a few letters, in a row in front
                        // of it; else behind, the name giving way down to its
                        // number; else in a column beside it. Never on a
                        // plate's floor: they cover no model (desktop).
                        let least = x + LABEL_NUMBER + LABEL_PENCIL;
                        let at = |px: f64, py: f64| pick::project(&cam, Vec3::new(px as f32, py as f32, 0.0), w, h);
                        let behind = |name: f32| right.and_then(|r| tools_row(&floors, [(x, y), r], least + name, [w, h]));
                        let mark = (p == st.plates.active).then_some(front_at).flatten().map(|(fx, fy)| {
                            [fx - FRONT_HALF.0, fy - FRONT_HALF.1, fx + FRONT_HALF.0, fy + FRONT_HALF.1]
                        });
                        let ahead = || {
                            let (l, r) = (at(lo[0], lo[1] - 3.0)?, at(hi[0], lo[1] - 3.0)?);
                            tools_front(&floors, [l, r], mark, [w, h])
                        };
                        let column = || at(hi[0], hi[1]).and_then(|c| tools_column(&floors, p, c, [w, h]));
                        let spot = if phone {
                            None
                        } else {
                            behind(LABEL_MIN_NAME)
                                .map(|s| (s, false, true))
                                .or_else(|| ahead().map(|s| (s, false, false)))
                                .or_else(|| behind(0.0).map(|s| (s, false, true)))
                                .or_else(|| column().map(|s| (s, true, false)))
                        };
                        let tools = spot.is_some();
                        let ((tx, ty), down, after_label) = spot.unwrap_or(((0.0, 0.0), false, false));
                        // Behind, the label ends before the row.
                        let name_room = if after_label { room.min(tx - TOOLS_GAP - x - LABEL_NUMBER) } else { room };
                        let info = &st.plates.list[p];
                        // "All plates": what its toolpaths show.
                        let (note, note_kind) = st.all.notes.get(p).filter(|_| st.all.on).cloned().unwrap_or_default();
                        Some(crate::PlateLabel {
                            x,
                            y,
                            label: super::plates::plate_label(info, p).into(),
                            number: i32::try_from(p + 1).unwrap_or(0),
                            active: p == st.plates.active,
                            width: name_room.clamp(0.0, 160.0),
                            faded: room < 24.0,
                            name: info.name.as_str().into(),
                            tools,
                            tools_x: tx,
                            tools_y: ty,
                            tools_down: down,
                            locked: info.locked,
                            empty: by_plate.get(p).is_none_or(Vec::is_empty),
                            note: note.into(),
                            note_kind,
                        })
                    })
                    .collect();
                // The active plate's FRONT stays readable.
                let front: Vec<(f32, f32, f32, f32)> = front_at
                    .map(|(fx, fy)| (fx - FRONT_HALF.0, fy - FRONT_HALF.1, fx + FRONT_HALF.0, fy + FRONT_HALF.1))
                    .into_iter()
                    .collect();
                fade_colliding(&mut labels, &front);
                labels
            }
        };
        // Every frame asks; the view's list changes only when they move.
        if *self.plate_labels.borrow() != labels {
            self.ui.set_plate_labels(slint::ModelRc::new(slint::VecModel::from(labels.clone())));
            *self.plate_labels.borrow_mut() = labels;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_share_the_mesh() {
        let mesh = crate::geometry::cuboid([0.0; 3], [10.0; 3]);
        let a = Object::new("a".into(), mesh.clone(), [50.0, 50.0]);
        let b = a.clone();
        let c = Object::new("c".into(), mesh, [100.0, 100.0]);
        let objects = vec![a, c, b];
        assert_eq!(group_of(&objects, 2), vec![2, 0]);
        assert_eq!(group_of(&objects, 1), vec![1]);
        // A copy and its model selected count once.
        assert_eq!(models_of(&objects, &[2, 1, 0]), vec![2, 1]);
    }

    #[test]
    fn a_mix_fills_what_is_free_with_the_models_in_turn() {
        // A 100 x 100 bed, half taken, two 10 x 10 models, no gap: 50.
        assert_eq!(mix_count(&[100.0, 100.0], 5000.0, 10_000.0, 0.0), 50);
        // With a 6 mm gap each counts as 16 x 16.
        assert_eq!(mix_count(&[100.0], 0.0, 10_000.0, 6.0), 39);
        // Full: none; nothing to copy: none.
        assert_eq!(mix_count(&[100.0], 20_000.0, 10_000.0, 0.0), 0);
        assert_eq!(mix_count(&[], 0.0, 10_000.0, 0.0), 0);
        assert!((area(&[[0.0, 0.0], [10.0, 0.0], [10.0, 5.0], [0.0, 5.0]]) - 50.0).abs() < 1e-9);
    }
}

/// A plate label's number and the gap before its name, px.
const LABEL_NUMBER: f32 = 22.0;
/// A plate label's height, px; a name's width per character, about.
const LABEL_HEIGHT: f32 = 18.0;
const LABEL_CHAR: f32 = 6.0;

/// The box a plate label takes on screen, `(x0, y0, x1, y1)`.
fn label_box(l: &crate::PlateLabel) -> (f32, f32, f32, f32) {
    let name = if l.faded { 0.0 } else { (l.label.chars().count() as f32 * LABEL_CHAR).min(l.width) };
    // "All plates": its note after the name ("62/240", "Slicing…").
    let note = if l.note.is_empty() { 0.0 } else { LABEL_CHAR * (l.note.chars().count() as f32 + 1.0) };
    (l.x, l.y - LABEL_HEIGHT, l.x + LABEL_NUMBER + name + note, l.y)
}

/// Fades the labels that would cover one already placed (the active
/// plate's first, then by number) or a mark kept clear (`clear`: the active
/// plate's FRONT): they show their number only.
fn fade_colliding(labels: &mut [crate::PlateLabel], clear: &[(f32, f32, f32, f32)]) {
    let mut order: Vec<usize> = (0..labels.len()).collect();
    order.sort_by_key(|&i| (!labels[i].active, labels[i].number));
    let mut placed: Vec<(f32, f32, f32, f32)> = Vec::with_capacity(labels.len() + clear.len());
    placed.extend_from_slice(clear);
    for i in order {
        let hits = |b: (f32, f32, f32, f32)| placed.iter().any(|p| b.0 < p.2 && p.0 < b.2 && b.1 < p.3 && p.1 < b.3);
        if hits(label_box(&labels[i])) {
            labels[i].faded = true;
        }
        placed.push(label_box(&labels[i]));
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;

    fn label(number: i32, x: f32, y: f32, active: bool) -> crate::PlateLabel {
        crate::PlateLabel {
            x,
            y,
            label: "Plate with a long name".into(),
            number,
            active,
            width: 120.0,
            faded: false,
            name: "".into(),
            tools: false,
            tools_x: 0.0,
            tools_y: 0.0,
            tools_down: false,
            locked: false,
            empty: false,
            note: "".into(),
            note_kind: 0,
        }
    }

    /// Labels that would overlap: the active plate's keeps its name, the
    /// other shows its number only; apart, both keep theirs.
    #[test]
    fn colliding_labels_fade_all_but_the_first() {
        let mut l = vec![label(1, 100.0, 100.0, false), label(2, 150.0, 105.0, true), label(3, 400.0, 100.0, false)];
        fade_colliding(&mut l, &[]);
        assert!(l[0].faded, "covers the active plate's");
        assert!(!l[1].faded && !l[2].faded);
    }

    /// A label over the active plate's FRONT mark (another plate's, in
    /// "All plates" with a note) shows its number only; one clear of it
    /// keeps its name.
    #[test]
    fn labels_keep_clear_of_the_front_mark() {
        let mut l = vec![label(8, 300.0, 120.0, false), label(9, 300.0, 300.0, false)];
        l[0].note = "239/239".into();
        let front = [(340.0, 100.0, 400.0, 116.0)];
        fade_colliding(&mut l, &front);
        assert!(l[0].faded, "covers FRONT");
        assert!(!l[1].faded);
    }
}

/// The row of a plate's tools on screen (four 22 px buttons, 3 px apart):
/// its width and height, px.
const TOOLS_ROW_WIDTH: f32 = 97.0;
const TOOLS_ROW_HEIGHT: f32 = 22.0;
/// The gap between the label and the row, px.
const TOOLS_GAP: f32 = 6.0;
/// What a label keeps beside the row: its pencil, and a few letters of
/// the name (the row goes in front rather than squeeze it further, where
/// it can), px.
const LABEL_PENCIL: f32 = 21.0;
const LABEL_MIN_NAME: f32 = 30.0;
/// The column of a plate's tools (the row stood on end), when the strip
/// behind is taken: its height and width (a button and the 6 px before
/// it), px.
const TOOLS_HEIGHT: f32 = 97.0;
const TOOLS_WIDTH: f32 = 28.0;

/// Where a plate's tools row goes (its left and top, px): behind the
/// plate, along its back `edge` (its two ends on screen, a little behind
/// the plate, where the label sits), ending at the back right corner. That
/// strip is the plate's own: no plate's floor, nothing standing there, so
/// the tools cover no model. `label` is where the label's least right end
/// lies (its number, a few letters, the pencil). `None` where the row
/// does not fit beside it, would cover a plate's floor (`floors`, every
/// plate's outline on screen) or leaves the screen.
fn tools_row(floors: &[Vec<(f32, f32)>], edge: [(f32, f32); 2], label: f32, screen: [f32; 2]) -> Option<(f32, f32)> {
    let [(lx, ly), (rx, ry)] = edge;
    let x0 = rx - TOOLS_ROW_WIDTH;
    if x0 - TOOLS_GAP < label {
        return None;
    }
    // The edge slants on screen: the row stands above it at both its ends.
    let y_at = |x: f32| if (rx - lx).abs() < 1e-3 { ry } else { ly + (ry - ly) * (x - lx) / (rx - lx) };
    let bottom = ry.min(y_at(x0)) - 1.0;
    let top = bottom - TOOLS_ROW_HEIGHT;
    let rect = [(x0, top), (rx, top), (rx, bottom), (x0, bottom)];
    let clear = floors.iter().all(|f| f.len() < 3 || !convex_overlap(&rect, f));
    (clear && x0 >= 0.0 && rx <= screen[0] && top >= 0.0 && bottom <= screen[1]).then_some((x0, top))
}

/// Half the box the "FRONT" mark takes on screen, px.
const FRONT_HALF: (f32, f32) = (30.0, 8.0);

/// Where a plate's tools row goes when the strip behind it is another
/// plate's (rows of plates): in front of it, along its front `edge` (its
/// ends on screen, a little in front of the plate), ending at the front
/// right corner. Nothing stands in front of the first row (what fits no
/// plate is parked further out); the active plate's "FRONT" mark (`mark`,
/// its box `x0, y0, x1, y1`) stays clear, the row going under it. `None`
/// where the row does not fit the edge, would cover a plate's floor or
/// leaves the screen.
fn tools_front(floors: &[Vec<(f32, f32)>], edge: [(f32, f32); 2], mark: Option<[f32; 4]>, screen: [f32; 2]) -> Option<(f32, f32)> {
    let [(lx, ly), (rx, ry)] = edge;
    let x0 = rx - TOOLS_ROW_WIDTH;
    if x0 < lx {
        return None;
    }
    let y_at = |x: f32| if (rx - lx).abs() < 1e-3 { ry } else { ly + (ry - ly) * (x - lx) / (rx - lx) };
    let mut top = ry.max(y_at(x0)) + 1.0;
    if let Some([m0, m1, m2, m3]) = mark
        && x0 < m2
        && m0 < rx
        && top < m3
        && m1 < top + TOOLS_ROW_HEIGHT
    {
        top = m3 + 2.0;
    }
    let bottom = top + TOOLS_ROW_HEIGHT;
    let rect = [(x0, top), (rx, top), (rx, bottom), (x0, bottom)];
    let clear = floors.iter().all(|f| f.len() < 3 || !convex_overlap(&rect, f));
    (clear && x0 >= 0.0 && rx <= screen[0] && top >= 0.0 && bottom <= screen[1]).then_some((x0, top))
}

/// Where plate `p`'s tools column goes (its left x, less the 6 px the view
/// adds, and its top), its top at the plate's back right `corner`: right
/// of the plate, else left of it, wherever it covers no plate's floor
/// (`floors`: in perspective the next plate's lies right beside). For a
/// plate whose strip behind is another plate's (rows of plates: the gap
/// between rows is thin on screen). `None` where neither side is clear.
fn tools_column(floors: &[Vec<(f32, f32)>], p: usize, corner: (f32, f32), screen: [f32; 2]) -> Option<(f32, f32)> {
    let own = floors.get(p)?;
    let (y0, y1) = (corner.1, corner.1 + TOOLS_HEIGHT);
    if y1 >= screen[1] {
        return None;
    }
    let right = right_of(own, y0, y1).unwrap_or(corner.0).max(corner.0);
    let left = left_of(own, y0, y1).map(|x| x - TOOLS_WIDTH - 12.0);
    [Some(right), left]
        .into_iter()
        .flatten()
        .find(|&x| {
            let rect = [(x + 6.0, y0), (x + TOOLS_WIDTH, y0), (x + TOOLS_WIDTH, y1), (x + 6.0, y1)];
            x >= 0.0 && x + TOOLS_WIDTH < screen[0] && floors.iter().all(|f| f.len() < 3 || !convex_overlap(&rect, f))
        })
        .map(|x| (x, y0))
}

/// The leftmost x of polygon `outline` between heights `y0` and `y1`.
fn left_of(outline: &[(f32, f32)], y0: f32, y1: f32) -> Option<f32> {
    let flipped: Vec<(f32, f32)> = outline.iter().map(|&(x, y)| (-x, y)).collect();
    right_of(&flipped, y0, y1).map(|x| -x)
}

/// Whether two convex polygons overlap (no axis of their edges separates
/// them).
fn convex_overlap(a: &[(f32, f32)], b: &[(f32, f32)]) -> bool {
    let separated = |p: &[(f32, f32)], q: &[(f32, f32)]| {
        (0..p.len()).any(|k| {
            let (u, v) = (p[k], p[(k + 1) % p.len()]);
            let axis = (v.1 - u.1, u.0 - v.0);
            let span = |s: &[(f32, f32)]| {
                s.iter().map(|&(x, y)| x * axis.0 + y * axis.1).fold((f32::MAX, f32::MIN), |(lo, hi), d| (lo.min(d), hi.max(d)))
            };
            let ((a0, a1), (b0, b1)) = (span(p), span(q));
            a1 <= b0 || b1 <= a0
        })
    };
    !separated(a, b) && !separated(b, a)
}

/// The rightmost x of polygon `outline` (screen points, in order) between
/// heights `y0` and `y1`; `None` when it lies wholly above or below.
fn right_of(outline: &[(f32, f32)], y0: f32, y1: f32) -> Option<f32> {
    let n = outline.len();
    let mut best: Option<f32> = None;
    for k in 0..n {
        let (a, b) = (outline[k], outline[(k + 1) % n]);
        let (lo, hi) = (a.1.min(b.1), a.1.max(b.1));
        if hi < y0 || lo > y1 {
            continue;
        }
        // The edge within the band: x where it enters and leaves it.
        for y in [lo.max(y0), hi.min(y1)] {
            let x = if (b.1 - a.1).abs() < 1e-6 { a.0.max(b.0) } else { a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1) };
            best = Some(best.map_or(x, |m: f32| m.max(x)));
        }
    }
    best
}

#[cfg(test)]
mod tools_tests {
    use super::{TOOLS_ROW_HEIGHT, TOOLS_ROW_WIDTH, convex_overlap, right_of, tools_column, tools_front, tools_row};

    fn row_rect(x: f32, y: f32) -> [(f32, f32); 4] {
        [(x, y), (x + TOOLS_ROW_WIDTH, y), (x + TOOLS_ROW_WIDTH, y + TOOLS_ROW_HEIGHT), (x, y + TOOLS_ROW_HEIGHT)]
    }

    /// Three plates side by side, as the default window shows the fan: each
    /// one's row lies behind its back edge, at its right end, on no
    /// plate's floor (the middle one's too, which had no room beside).
    #[test]
    fn the_tools_lie_behind_the_plate_on_no_floor() {
        let floors = vec![
            vec![(345.0, 512.0), (590.0, 468.0), (657.0, 598.0), (382.0, 660.0)],
            vec![(625.0, 462.0), (840.0, 424.0), (940.0, 535.0), (680.0, 588.0)],
            vec![(872.0, 410.0), (1062.0, 377.0), (1187.0, 478.0), (957.0, 522.0)],
        ];
        for (p, f) in floors.iter().enumerate() {
            // The edge a little behind the plate, as the label stands.
            let edge = [(f[0].0, f[0].1 - 3.0), (f[1].0, f[1].1 - 3.0)];
            let (x, y) = tools_row(&floors, edge, f[0].0 + 73.0, [1300.0, 900.0]).expect("room behind");
            let rect = row_rect(x, y);
            assert!(floors.iter().all(|g| !convex_overlap(&rect, g)), "plate {p}: {x}, {y}");
            assert!((x + TOOLS_ROW_WIDTH - edge[1].0).abs() < 1e-3, "at the back right corner");
            assert!(y + TOOLS_ROW_HEIGHT < edge[1].1, "behind the edge");
        }
    }

    /// The row never covers the label (it ends before the row) nor the
    /// front of a plate in the row behind; it stays on the screen.
    #[test]
    fn the_tools_row_makes_way() {
        let plate = vec![(100.0, 300.0), (300.0, 300.0), (320.0, 420.0), (80.0, 420.0)];
        let edge = [(100.0, 297.0), (300.0, 297.0)];
        assert!(tools_row(std::slice::from_ref(&plate), edge, 160.0, [800.0, 600.0]).is_some());
        // A short back edge: the label's least would meet the row.
        assert_eq!(tools_row(std::slice::from_ref(&plate), edge, 210.0, [800.0, 600.0]), None);
        // A plate of the row behind, its front edge 10 px behind this one's.
        let behind = vec![(110.0, 200.0), (290.0, 200.0), (300.0, 287.0), (100.0, 287.0)];
        assert_eq!(tools_row(&[plate.clone(), behind], edge, 160.0, [800.0, 600.0]), None);
        // At the top of the screen.
        assert_eq!(tools_row(&[plate], [(100.0, 15.0), (300.0, 15.0)], 160.0, [800.0, 600.0]), None);
    }

    /// Two rows of plates, plate 2 between plates 1 and 3, plate 6 behind:
    /// no strip behind, no side clear; its row goes in front of it, under
    /// the "FRONT" mark when it is the active plate.
    #[test]
    fn a_front_row_plate_with_one_behind_has_its_tools_in_front() {
        let p1 = vec![(105.0, 544.0), (289.0, 505.0), (340.0, 630.0), (130.0, 680.0)];
        let p2 = vec![(318.0, 500.0), (500.0, 465.0), (560.0, 580.0), (350.0, 625.0)];
        let p3 = vec![(512.0, 462.0), (690.0, 430.0), (760.0, 540.0), (568.0, 578.0)];
        let p6 = vec![(300.0, 380.0), (470.0, 352.0), (495.0, 455.0), (316.0, 488.0)];
        let floors = vec![p1, p2, p3, p6];
        let front = [(352.0, 628.0), (562.0, 583.0)];
        let (x, y) = tools_front(&floors, front, None, [984.0, 894.0]).expect("room in front");
        let rect = row_rect(x, y);
        assert!(floors.iter().all(|f| !convex_overlap(&rect, f)), "{x}, {y}");
        assert!((x + TOOLS_ROW_WIDTH - 562.0).abs() < 1e-3 && y > 583.0);
        // The FRONT mark where the row would stand: the row goes under it.
        let mark = [430.0, 600.0, 490.0, 616.0];
        let (_, y2) = tools_front(&floors, front, Some(mark), [984.0, 894.0]).unwrap();
        assert!(y2 >= 618.0, "{y2}");
        // Off the bottom of the screen: none.
        assert_eq!(tools_front(&floors, front, None, [984.0, 600.0]), None);
    }

    /// Two rows of plates: plate 1's strip behind is plate 5's front, so
    /// its tools stand beside it, on no plate's floor (left: plate 2 lies
    /// close on the right).
    #[test]
    fn a_plate_with_one_behind_has_its_tools_beside() {
        let p1 = vec![(105.0, 544.0), (289.0, 505.0), (340.0, 630.0), (130.0, 680.0)];
        let p2 = vec![(318.0, 500.0), (500.0, 465.0), (560.0, 580.0), (350.0, 625.0)];
        let p5 = vec![(80.0, 420.0), (250.0, 395.0), (282.0, 495.0), (98.0, 530.0)];
        let floors = vec![p1.clone(), p2.clone(), p5.clone()];
        let edge = [(105.0, 541.0), (289.0, 502.0)];
        assert_eq!(tools_row(&floors, edge, 148.0, [984.0, 894.0]), None, "the strip is plate 5's");
        let (x, y) = tools_column(&floors, 0, (289.0, 505.0), [984.0, 894.0]).expect("a clear side");
        let rect = [(x + 6.0, y), (x + 28.0, y), (x + 28.0, y + 97.0), (x + 6.0, y + 97.0)];
        assert!(floors.iter().all(|f| !convex_overlap(&rect, f)), "{x}, {y}");
        // Neither side clear: none (never on a floor).
        let wide = vec![(0.0, 480.0), (984.0, 480.0), (984.0, 700.0), (0.0, 700.0)];
        assert_eq!(tools_column(&[p1, wide], 0, (289.0, 505.0), [984.0, 894.0]), None);
    }

    /// A plate seen from the front right: its right edge leans out as it
    /// comes down. The tools go right of it all the way down.
    #[test]
    fn the_tools_clear_a_slanted_plate() {
        // Back left, back right (100, 50), front right (160, 200), front left.
        let plate = [(0.0, 60.0), (100.0, 50.0), (160.0, 200.0), (40.0, 220.0)];
        let x = right_of(&plate, 50.0, 150.0).unwrap();
        assert!((x - 140.0).abs() < 1e-3, "{x}");
        assert_eq!(right_of(&plate, 300.0, 400.0), None);
        // A band through the widest corner takes it.
        assert!((right_of(&plate, 190.0, 210.0).unwrap() - 160.0).abs() < 1e-3);
    }
}
