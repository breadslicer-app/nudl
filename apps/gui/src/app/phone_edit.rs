//! Editing the plate by touch (the phone layout): turning the selected
//! object with its handle or a two-finger twist, its number of copies,
//! filling the bed with copies (Bambu's `FillBedJob`, planned by
//! `nudl_model::plan_fill_bed`), clearing the plate, and the marks drawn over
//! the 3D view (the handle, the bed's front).
//!
//! Copies are objects that share the selected one's mesh (`Arc::ptr_eq`):
//! what duplicating makes, Bambu's instances of one object.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use glam::Vec3;
use nudl_model::{ArrangeItem, FillPlan, Object, Placed};
use slint::SharedString;

use super::{App, Drag, arrange_params, outside, with_app};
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

/// A handle's centre in the view, pixels.
type Spot = (f32, f32);

/// Half a handle's reach from the view's sides (the handles are 48 px).
const HANDLE_MARGIN: f32 = 30.0;
/// What the top controls (Modelo/Recorridos, Todos, Acomodar) take.
const HANDLE_TOP: f32 = 50.0;
/// What the action bar takes at the bottom.
const HANDLE_BOTTOM: f32 = 68.0;
/// The least distance between the two handles' centres.
const HANDLE_GAP: f32 = 60.0;

/// A handle's spot kept in the view: off the sides, under the top
/// controls, above the action bar.
fn clamp_spot(x: f32, y: f32, w: f32, h: f32) -> (f32, f32) {
    let m = HANDLE_MARGIN;
    let top = m + HANDLE_TOP - 6.0;
    (x.clamp(m, (w - m).max(m)), y.clamp(top, (h - m - HANDLE_BOTTOM).max(top)))
}

/// The move handle's spot `g`, pushed off the turning handle's `t` when
/// the view's edges brought them together: beside it, on whichever side
/// has room, else above or below it.
fn apart(t: (f32, f32), g: (f32, f32), w: f32, h: f32) -> (f32, f32) {
    if (t.0 - g.0).hypot(t.1 - g.1) >= HANDLE_GAP {
        return g;
    }
    let candidates = [
        (t.0 - HANDLE_GAP, t.1),
        (t.0 + HANDLE_GAP, t.1),
        (t.0, t.1 + HANDLE_GAP),
        (t.0, t.1 - HANDLE_GAP),
    ];
    candidates
        .into_iter()
        .map(|(x, y)| clamp_spot(x, y, w, h))
        .find(|c| (t.0 - c.0).hypot(t.1 - c.1) >= HANDLE_GAP - 0.5)
        .unwrap_or(g)
}

/// The angle `a` brought into (−π, π].
fn wrap(a: f64) -> f64 {
    let t = std::f64::consts::TAU;
    let r = a.rem_euclid(t);
    if r > std::f64::consts::PI { r - t } else { r }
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

    /// The bed-space angle of the point under `(x, y)` around `center`.
    fn angle_at(&self, x: f32, y: f32, center: [f64; 2]) -> Option<f64> {
        let p = pick::on_plane(self.view_ray(x, y), 0.0)?;
        Some((f64::from(p.y) - center[1]).atan2(f64::from(p.x) - center[0]))
    }

    /// The handle's angle when it is not being dragged: to the right of the
    /// object as seen.
    fn handle_rest_angle(&self) -> f64 {
        let yaw = f64::from(self.camera.borrow().yaw);
        yaw.cos().atan2(-yaw.sin())
    }

    /// The turning handle: `kind` 0 down, 1 up, 2 moved (viewport pixels).
    pub(super) fn rotate_handle(self: &Rc<Self>, kind: i32, x: f32, y: f32) {
        match kind {
            0 => {
                let Some(center) = self.turn_center() else { return };
                let angle = self.angle_at(x, y, center).unwrap_or_else(|| self.handle_rest_angle());
                self.st.borrow_mut().drag = Some(Drag::Turn {
                    center,
                    angle,
                    at: (x, y),
                    moved: false,
                });
            }
            1 => {
                let drag = self.st.borrow_mut().drag.take();
                self.ui.set_hint(SharedString::new());
                if matches!(drag, Some(Drag::Turn { moved: true, .. })) {
                    self.plate_changed();
                } else {
                    self.request_render();
                }
            }
            _ => self.turn_drag(x, y),
        }
    }

    /// The handle moved to `(x, y)`: the selection turns by the angle it
    /// swept.
    pub(super) fn turn_drag(&self, x: f32, y: f32) {
        let Some(Drag::Turn { center, angle, .. }) = self.st.borrow().drag else { return };
        let Some(a) = self.angle_at(x, y, center) else { return };
        self.st.borrow_mut().drag = Some(Drag::Turn {
            center,
            angle: a,
            at: (x, y),
            moved: true,
        });
        self.turn_selection(wrap(a - angle), center);
    }

    /// Two fingers came down at `(x, y)` (their centre): they end what one
    /// finger started, and turn the selection when they are on a selected
    /// object.
    pub(super) fn twist_started(self: &Rc<Self>, x: f32, y: f32) {
        let drag = self.st.borrow_mut().drag.take();
        if matches!(drag, Some(Drag::Object { moved: true, .. } | Drag::Turn { moved: true, .. })) {
            self.ui.set_hint(SharedString::new());
            self.plate_changed();
        }
        let on = !self.ui.get_show_paths()
            && !self.painting()
            && self.pick(x, y).is_some_and(|(i, _, _)| self.st.borrow().selection.contains(&i));
        let center = self.turn_center().filter(|_| on);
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

    pub(super) fn twist_ended(self: &Rc<Self>) {
        let twist = self.st.borrow_mut().twist.take();
        if matches!(twist, Some((_, true))) {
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
        self.paint_leave();
        self.paint_forget_history();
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
            self.arrange(first_new);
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
    }

    /// "Llenar la cama": as many copies of the selected object as fit,
    /// Bambu's "Fill bed with copies" (`nudl_model::plan_fill_bed`). The
    /// selected object stays selected. Its arrange path runs on a thread
    /// (seconds on a phone), the grid path at once.
    pub(super) fn fill_bed(self: &Rc<Self>) {
        let Some(sel) = self.st.borrow().selected() else { return };
        if self.st.borrow().filling || self.st.borrow().arranging {
            return;
        }
        let (lo, hi) = self.bed_rect();
        let top = self.max_height();
        let t = Instant::now();
        let (group, plan) = {
            let st = self.st.borrow();
            let group = group_of(&st.objects, sel);
            let mine: Vec<Vec<[f64; 2]>> = group.iter().map(|&i| st.objects[i].footprint()).collect();
            // Bambu's unselected objects on the plate (those off it are
            // left out), and the prime tower.
            let others: Vec<Vec<[f64; 2]>> = (0..st.objects.len())
                .filter(|i| !group.contains(i) && !outside(&st.world[*i], lo, hi, top))
                .map(|i| st.objects[i].footprint())
                .chain(self.tower_item(&st).map(|t| t.footprint))
                .collect();
            (group, nudl_model::plan_fill_bed(&mine, &others, &arrange_params(lo, hi)))
        };
        self.paint_leave();
        self.paint_forget_history();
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
                self.fill_bed_finish(sel, added, "grid", t);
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
                    let tpl = st.objects[sel].footprint();
                    let items: Vec<ArrangeItem> = st
                        .objects
                        .iter()
                        .enumerate()
                        .map(|(i, o)| ArrangeItem {
                            footprint: o.footprint(),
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
                self.set_note(tr("Filling the bed…").into());
                self.ui.set_busy(true);
                let params = arrange_params(lo, hi);
                std::thread::spawn(move || {
                    // Bambu turns the final centring off here.
                    let placed = nudl_model::arrange_with(&items, &params, false);
                    let _ = slint::invoke_from_event_loop(move || {
                        with_app(|app| app.fill_bed_arranged(sel, generation, count, origin, &placed, t));
                    });
                });
            }
        }
    }

    /// The fill-bed arrange is back: the instances move, the copies that
    /// found room come, unless the plate changed meanwhile.
    fn fill_bed_arranged(self: &Rc<Self>, sel: usize, generation: u64, count: usize, origin: [f64; 2], placed: &[Placed], t: Instant) {
        let added = {
            let mut st = self.st.borrow_mut();
            st.filling = false;
            if st.plate_gen != generation || st.objects.len() != count || sel >= count {
                drop(st);
                self.ui.set_busy(false);
                self.set_note(tr("The bed was not filled: the plate changed while arranging.").into());
                return;
            }
            let template = st.objects[sel].clone();
            for (i, p) in placed.iter().enumerate().take(count) {
                if let Placed::Moved(d) = p {
                    st.objects[i].placement.position[0] += d[0];
                    st.objects[i].placement.position[1] += d[1];
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                }
            }
            let mut added = 0;
            for p in placed.iter().skip(count) {
                // The prime tower comes last, fixed.
                if let Placed::Moved(d) = p {
                    let mut copy = template.clone();
                    copy.placement.position = [origin[0] + d[0], origin[1] + d[1]];
                    st.world.push(Arc::new(copy.world_mesh()));
                    st.objects.push(copy);
                    added += 1;
                }
            }
            added
        };
        self.fill_bed_finish(sel, added, "arrange", t);
    }

    fn fill_bed_finish(self: &Rc<Self>, sel: usize, added: usize, path: &str, t: Instant) {
        eprintln!(
            "[nudl-gui] fill bed ({path}): {added} copies in {:.0} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
        {
            let mut st = self.st.borrow_mut();
            st.selection = vec![sel];
            st.multi = false;
        }
        if added == 0 {
            self.set_note(tr("No more copies fit on the bed.").into());
        } else {
            self.set_note(fill(tr("Added {} copies to fill the bed."), &[&added]));
        }
        self.frame_plate();
        self.plate_changed();
    }

    /// "Borrar todo": an empty plate.
    pub(super) fn clear_plate(self: &Rc<Self>) {
        self.paint_leave();
        self.paint_forget_history();
        {
            let mut st = self.st.borrow_mut();
            st.objects.clear();
            st.world.clear();
            st.selection.clear();
            st.multi = false;
            st.lay_mode = false;
            st.height_changes.clear();
            st.tower = None;
            st.drag = None;
            st.twist = None;
        }
        self.ui.set_lay_mode(false);
        self.ui.set_show_paths(false);
        self.plate_changed();
    }

    /// `--screenshot` on the phone: drives the selected object as fingers
    /// would (a tap off it and back on it, a drag, the handle a quarter turn
    /// counter-clockwise, a 30° clockwise twist) and logs what came of it.
    pub(super) fn shot_touch_checks(self: &Rc<Self>) {
        let Some(i) = self.st.borrow().selected() else { return };
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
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
        self.pointer(0, 0, 4.0, 4.0, false);
        self.pointer(1, 0, 4.0, 4.0, false);
        let off = self.st.borrow().selected();
        self.pointer(0, 0, cx, cy, false);
        self.pointer(1, 0, cx, cy, false);
        let on = self.st.borrow().selected();
        // A drag on it: 40 px right.
        let p0 = pos(self);
        self.pointer(0, 0, cx, cy, false);
        for k in 1..=8 {
            self.pointer(2, 0, cx + 5.0 * k as f32, cy, false);
        }
        self.pointer(1, 0, cx + 40.0, cy, false);
        let p1 = pos(self);
        // The handle, a quarter turn.
        self.update_overlays();
        let z0 = rot_z(self);
        let (hx, hy) = (self.ui.get_handle_x(), self.ui.get_handle_y());
        self.rotate_handle(0, hx, hy);
        let turn = self.st.borrow().drag;
        if let Some(Drag::Turn { center: c, angle, .. }) = turn
            && let Some(at) = pick::on_plane(self.view_ray(hx, hy), 0.0)
        {
            let r = (f64::from(at.x) - c[0]).hypot(f64::from(at.y) - c[1]);
            for k in 1..=9 {
                let a = angle + f64::from(k) * 10f64.to_radians();
                let q = Vec3::new((c[0] + r * a.cos()) as f32, (c[1] + r * a.sin()) as f32, 0.0);
                if let Some((x, y)) = screen(self, q) {
                    self.rotate_handle(2, x, y);
                }
            }
        }
        self.rotate_handle(1, 0.0, 0.0);
        let z1 = rot_z(self);
        // Two fingers on it, a twist of 30° clockwise.
        let (tx, ty) = screen(self, center(self)).unwrap_or((cx, cy));
        self.twist_started(tx, ty);
        self.pinch(1.0, 15.0, 0.0, 0.0);
        self.pinch(1.0, 15.0, 0.0, 0.0);
        self.twist_ended();
        let z2 = rot_z(self);
        eprintln!(
            "[nudl-gui] touch: tap off → {off:?}, tap on → {on:?}; drag 40 px → X {:.1} → {:.1} mm, Y {:.1} → {:.1}; handle \
             quarter turn → Z {z0:.0}° → {z1:.0}°; twist 30° clockwise → {z2:.0}°",
            p0[0], p1[0], p0[1], p1[1]
        );
    }

    /// Where the marks over the 3D view go: the "FRENTE" label under the
    /// bed's front edge (−Y: where one stands at the A1) and, on the phone,
    /// the selected object's turning handle.
    pub(super) fn update_overlays(&self) {
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let on_screen = |p: &(f32, f32)| p.0 >= 0.0 && p.0 <= w && p.1 >= 0.0 && p.1 <= h;
        let (lo, hi) = self.bed_rect();
        let front = Vec3::new(((lo[0] + hi[0]) / 2.0) as f32, lo[1] as f32 - 9.0, 0.0);
        let at = pick::project(&self.camera.borrow(), front, w, h).filter(on_screen);
        self.ui.set_front_visible(at.is_some());
        if let Some((x, y)) = at {
            self.ui.set_front_x(x);
            self.ui.set_front_y(y);
        }

        let (turn, grip) = self.handle_spots(w, h);
        self.ui.set_handle_visible(turn.is_some());
        if let Some((x, y)) = turn {
            self.ui.set_handle_x(x);
            self.ui.set_handle_y(y);
        }
        self.ui.set_move_handle_visible(grip.is_some());
        if let Some((x, y)) = grip {
            self.ui.set_move_handle_x(x);
            self.ui.set_move_handle_y(y);
        }
    }

    /// Where the phone's two handles go (viewport pixels): the turning one
    /// to the right of the selection as seen, the move one to its left,
    /// both out of a circle that holds the selection however it turns (so
    /// they stay put as it turns), kept in the view under the top controls
    /// and above the action bar, and apart. The one a finger drags sits
    /// under it, and the other hides meanwhile.
    fn handle_spots(&self, w: f32, h: f32) -> (Option<Spot>, Option<Spot>) {
        let st = self.st.borrow();
        let shown = self.ui.get_phone() && !self.ui.get_show_paths() && st.paint.is_none() && !st.lay_mode;
        if !shown || st.selection.is_empty() {
            return (None, None);
        }
        match st.drag {
            Some(Drag::Turn { at, .. }) => return (Some(at), None),
            Some(Drag::Object { at, grip: true, .. }) => return (None, Some(at)),
            _ => {}
        }
        let Some((center, reach)) = super::selection::reach(&st) else { return (None, None) };
        drop(st);
        let r = reach + 8.0;
        let angle = self.handle_rest_angle();
        let cam = self.camera.borrow();
        let spot = |a: f64| {
            let p = Vec3::new((center[0] + r * a.cos()) as f32, (center[1] + r * a.sin()) as f32, 0.0);
            pick::project(&cam, p, w, h).map(|(x, y)| clamp_spot(x, y, w, h))
        };
        let turn = spot(angle);
        let grip = spot(angle + std::f64::consts::PI);
        match (turn, grip) {
            (Some(t), Some(g)) => (Some(t), Some(apart(t, g, w, h))),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_angles() {
        assert!((wrap(3.5 * std::f64::consts::PI) + 0.5 * std::f64::consts::PI).abs() < 1e-9);
        assert!((wrap(-0.25) + 0.25).abs() < 1e-12);
    }

    #[test]
    fn copies_share_the_mesh() {
        let mesh = crate::geometry::cuboid([0.0; 3], [10.0; 3]);
        let a = Object::new("a".into(), mesh.clone(), [50.0, 50.0]);
        let b = a.clone();
        let c = Object::new("c".into(), mesh, [100.0, 100.0]);
        let objects = vec![a, c, b];
        assert_eq!(group_of(&objects, 2), vec![2, 0]);
        assert_eq!(group_of(&objects, 1), vec![1]);
    }

    #[test]
    fn handles_keep_apart_at_the_edges() {
        let (w, h) = (412.0, 400.0);
        // Both pushed to the right edge, at the same height.
        let t = clamp_spot(500.0, 200.0, w, h);
        let g = apart(t, clamp_spot(480.0, 205.0, w, h), w, h);
        assert!((t.0 - g.0).hypot(t.1 - g.1) >= HANDLE_GAP - 0.5, "{t:?} {g:?}");
        assert!(g.0 >= HANDLE_MARGIN && g.0 <= w - HANDLE_MARGIN);
        // In a corner: still apart and in the view.
        let t = clamp_spot(-50.0, 900.0, w, h);
        let g = apart(t, clamp_spot(-40.0, 950.0, w, h), w, h);
        assert!((t.0 - g.0).hypot(t.1 - g.1) >= HANDLE_GAP - 0.5, "{t:?} {g:?}");
        assert!(g.1 <= h - HANDLE_MARGIN - HANDLE_BOTTOM);
        // Far apart already: left as they are.
        assert_eq!(apart((100.0, 200.0), (300.0, 200.0), w, h), (300.0, 200.0));
    }
}
