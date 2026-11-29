//! Selecting several objects. On the desktop: Shift or Ctrl + click adds or
//! takes an object, Shift + drag draws a box (an object only has to touch
//! it, `box_select.rs`), the object list takes Shift and Ctrl as a file
//! explorer does, Ctrl+A selects all and Esc clears. On the phone: its
//! multi-select mode (a double tap on an object starts it, taps add or take
//! objects, a tap off them ends it) and "Todos". What is selected shows in
//! the amber of Breadslicer's selection (a wash and the silhouette, `fs_lit`)
//! and in the list, and the gizmo (`gizmo_input.rs`) stands at the
//! selection's box centre and moves, turns or scales it as one piece.
//!
//! `State::selection` keeps the objects in the order they were picked; the
//! last one is the main object (what the panel's fields and the phone's
//! sheet show). Indices are positions in `State::objects` (one plate).

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nudl_model::WorldMesh;

use super::box_select::{self, ScreenRect};
use super::{ANIM, Anim, App, State};
use crate::gizmo::drag::HandleHit;
use crate::pick;

/// A second tap on the same object within this is a double tap.
const DOUBLE_TAP: Duration = Duration::from_millis(400);

impl State {
    /// The main selected object: the last one picked.
    pub(super) fn selected(&self) -> Option<usize> {
        self.selection.last().copied()
    }
}

/// The bounding box (bed space) of the selected objects.
pub(super) fn bounds(st: &State) -> Option<([f64; 3], [f64; 3])> {
    bounds_of(&st.world, &st.selection)
}

fn bounds_of(world: &[Arc<WorldMesh>], which: &[usize]) -> Option<([f64; 3], [f64; 3])> {
    let mut it = which.iter().filter_map(|&i| world.get(i));
    let first = it.next()?;
    let (mut lo, mut hi) = (first.min, first.max);
    for w in it {
        for k in 0..3 {
            lo[k] = lo[k].min(w.min[k]);
            hi[k] = hi[k].max(w.max[k]);
        }
    }
    Some((lo, hi))
}

/// A click on row `i` of the object list, as a file explorer takes it: alone
/// it selects `i`; Ctrl adds or takes `i`; Shift selects the rows from the
/// anchor to `i` (with Ctrl, on top of the selection). Returns the new
/// selection (`i`, when selected, last: the main object) and anchor.
pub(super) fn explorer_click(
    selection: &[usize],
    anchor: Option<usize>,
    i: usize,
    shift: bool,
    ctrl: bool,
) -> (Vec<usize>, Option<usize>) {
    if shift {
        let a = anchor.unwrap_or(i);
        let range: Vec<usize> = if a <= i { (a..=i).collect() } else { (i..=a).rev().collect() };
        let mut out: Vec<usize> = if ctrl { selection.iter().copied().filter(|j| !range.contains(j)).collect() } else { Vec::new() };
        out.extend(range.into_iter().filter(|&j| j != i));
        out.push(i);
        return (out, Some(a));
    }
    if ctrl {
        let mut out = selection.to_vec();
        if let Some(k) = out.iter().position(|&j| j == i) {
            out.remove(k);
        } else {
            out.push(i);
        }
        return (out, Some(i));
    }
    (vec![i], Some(i))
}

impl App {
    /// A tap on the phone's 3D view, on object `hit` or off every object.
    /// Out of multi-select: a tap selects what is under it (or nothing) and
    /// a double tap on an object starts multi-select with it. In it: a tap
    /// on an object adds or takes it, a tap off them ends the mode and keeps
    /// the selection.
    pub(super) fn phone_tap(self: &Rc<Self>, hit: Option<usize>) {
        let now = Instant::now();
        let (multi, last) = {
            let mut st = self.st.borrow_mut();
            (st.multi, st.last_tap.replace((hit, now)))
        };
        if multi {
            match hit {
                Some(i) => self.toggle_selected(i),
                None => self.end_multi(),
            }
            return;
        }
        let double = hit.is_some() && last.is_some_and(|(h, t)| h == hit && now.duration_since(t) < DOUBLE_TAP);
        if let (true, Some(i)) = (double, hit) {
            {
                let mut st = self.st.borrow_mut();
                st.multi = true;
                st.last_tap = None;
            }
            self.set_selection(vec![i]);
            return;
        }
        self.select(hit);
    }

    /// Adds object `i` to the selection, or takes it out.
    pub(super) fn toggle_selected(self: &Rc<Self>, i: usize) {
        let (which, _) = {
            let st = self.st.borrow();
            explorer_click(&st.selection, st.anchor, i, false, true)
        };
        self.st.borrow_mut().anchor = Some(i);
        self.set_selection(which);
    }

    /// A click on row `i` of the object list (`explorer_click`).
    pub(super) fn list_click(self: &Rc<Self>, i: usize, shift: bool, ctrl: bool) {
        let (which, anchor) = {
            let st = self.st.borrow();
            explorer_click(&st.selection, st.anchor, i, shift, ctrl)
        };
        {
            let mut st = self.st.borrow_mut();
            st.anchor = anchor;
            st.multi = false;
        }
        self.set_selection(which);
    }

    /// A selection box was drawn: what it touches joins the selection.
    pub(super) fn box_select(self: &Rc<Self>, rect: ScreenRect) {
        let touched = {
            let st = self.st.borrow();
            let view = [self.ui.get_vp_width(), self.ui.get_vp_height()];
            box_select::touching(&st.world, &self.camera.borrow(), view, rect)
        };
        if touched.is_empty() {
            return;
        }
        let mut which = self.st.borrow().selection.clone();
        for i in touched {
            if !which.contains(&i) {
                which.push(i);
            }
        }
        self.set_selection(which);
    }

    /// Leaves multi-select, keeping what is selected.
    pub(super) fn end_multi(self: &Rc<Self>) {
        self.st.borrow_mut().multi = false;
        self.refresh_scene();
        self.request_render();
    }

    /// "Select all" and Ctrl+A: every object of the active plate selected,
    /// as Bambu's (with one plate, those on no plate too). On the phone it
    /// goes on in multi-select, so a tap takes one out.
    pub(super) fn select_all(self: &Rc<Self>) {
        let (on, main) = {
            let st = self.st.borrow();
            (st.plate_scope(), st.selected())
        };
        if on.is_empty() {
            return;
        }
        // The main object stays the main one when it is among them.
        let main = main.filter(|m| on.contains(m));
        let which: Vec<usize> = on.iter().copied().filter(|&i| Some(i) != main).chain(main).collect();
        self.st.borrow_mut().multi = self.ui.get_phone();
        self.set_selection(which);
    }

    /// "Centrar": the selection's bounding box to the bed's centre, as a
    /// group (the objects keep where they are to each other).
    pub(super) fn center_selection(self: &Rc<Self>) {
        let c = self.bed_center();
        let d = {
            let st = self.st.borrow();
            let Some((lo, hi)) = bounds(&st) else { return };
            [c[0] - (lo[0] + hi[0]) / 2.0, c[1] - (lo[1] + hi[1]) / 2.0]
        };
        self.edit_selected(|o| {
            o.placement.position[0] += d[0];
            o.placement.position[1] += d[1];
        });
    }

    /// The objects slide to where they are now from `starts` (their places
    /// before, by index; objects past the list come from `new_from`): an
    /// arrange or a fill, seen. Returns how many move.
    pub(super) fn slide_from(self: &Rc<Self>, starts: &[[f64; 2]], new_from: Option<[f64; 2]>) -> usize {
        let offsets: Vec<(usize, [f32; 2])> = {
            let st = self.st.borrow();
            st.objects
                .iter()
                .enumerate()
                .filter_map(|(i, o)| {
                    let from = starts.get(i).copied().or(new_from)?;
                    let d = [(from[0] - o.placement.position[0]) as f32, (from[1] - o.placement.position[1]) as f32];
                    (d[0].abs() + d[1].abs() > 0.05).then_some((i, d))
                })
                .collect()
        };
        let n = offsets.len();
        // Screenshot runs take the end state.
        if n == 0 || self.shots.borrow().is_some() {
            return n;
        }
        self.st.borrow_mut().anim = Some(Anim {
            started: Instant::now(),
            offsets,
        });
        let weak = Rc::downgrade(self);
        self.anim_timer.start(slint::TimerMode::Repeated, Duration::from_millis(16), move || {
            let Some(app) = weak.upgrade() else { return };
            let done = app.st.borrow().anim.as_ref().is_none_or(|a| a.started.elapsed() >= ANIM);
            if done {
                app.st.borrow_mut().anim = None;
                app.anim_timer.stop();
            }
            app.upload_model();
            app.request_render();
        });
        n
    }

    /// Clears the hint shortly ("Undone", "Arranged…").
    pub(super) fn clear_hint_later(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.hint_timer.start(slint::TimerMode::SingleShot, Duration::from_millis(1600), move || {
            if let Some(app) = weak.upgrade()
                && app.st.borrow().gizmo.is_none()
                && app.st.borrow().twist.is_none()
            {
                app.ui.set_hint(slint::SharedString::new());
            }
        });
    }

    /// `--screenshot` on the phone, with several objects on the plate:
    /// multi-select by taps (a double tap on an object, a tap on another, a
    /// tap off them), the gizmo's XY square dragged 40 px right by a finger,
    /// the Rotate tool's Z ring a quarter turn, a 30° twist of the pair,
    /// "Centrar" as a group, then an undo; logs what came of each.
    pub(super) fn shot_multi_checks(self: &Rc<Self>) {
        if self.st.borrow().objects.len() < 2 {
            return;
        }
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let on_screen = |app: &Self, i: usize| {
            let st = app.st.borrow();
            let m = &st.world[i];
            let c = glam::Vec3::new(
                ((m.min[0] + m.max[0]) / 2.0) as f32,
                ((m.min[1] + m.max[1]) / 2.0) as f32,
                ((m.min[2] + m.max[2]) / 2.0) as f32,
            );
            pick::project(&app.camera.borrow(), c, w, h)
        };
        let tap = |app: &Rc<Self>, (x, y): (f32, f32)| {
            app.pointer(0, 0, x, y, super::gizmo_input::Keys::default());
            app.pointer(1, 0, x, y, super::gizmo_input::Keys::default());
        };
        // Two objects a tap at their centre reaches (not hidden behind
        // another, not hollow there).
        let reachable: Vec<(usize, (f32, f32))> = (0..self.st.borrow().objects.len())
            .filter_map(|i| on_screen(self, i).map(|p| (i, p)))
            .filter(|&(i, (x, y))| self.pick(x, y).is_some_and(|(j, _, _)| j == i))
            .take(2)
            .collect();
        let [(ia, a), (ib, b)] = reachable[..] else {
            eprintln!("[nudl-gui] touch multi: no two objects to tap");
            return;
        };
        let off = (4.0, 4.0);
        tap(self, off);
        tap(self, a);
        tap(self, a);
        let double = (self.st.borrow().multi, self.st.borrow().selection.clone());
        tap(self, b);
        let added = self.st.borrow().selection.clone();
        tap(self, off);
        let ended = (self.st.borrow().multi, self.st.borrow().selection.clone());
        let pos = |app: &Self, i: usize| app.st.borrow().objects.get(i).map_or([f64::NAN; 2], |o| o.placement.position);
        let (p0, q0) = (pos(self, ia), pos(self, ib));
        // The gizmo's XY square, 40 px right, by a finger.
        self.set_gizmo_tool(0);
        let square = self.handle_spot(HandleHit::Plane(crate::gizmo::axis::Axis::Z));
        let mut dragged = false;
        if let Some((gx, gy)) = square {
            self.pointer(0, 0, gx, gy, super::gizmo_input::Keys::default());
            dragged = self.st.borrow().gizmo.is_some();
            for k in 1..=8 {
                self.pointer(2, 0, gx + 5.0 * k as f32, gy, super::gizmo_input::Keys::default());
            }
            self.pointer(1, 0, gx + 40.0, gy, super::gizmo_input::Keys::default());
        }
        let (p1, q1) = (pos(self, ia), pos(self, ib));
        // The Rotate tool: the Z ring a quarter turn about the pair's centre.
        let z = |app: &Self, i: usize| {
            app.st.borrow().objects.get(i).map_or(f64::NAN, |o| nudl_model::euler_deg(&o.placement.rotation)[2])
        };
        let after_square = self.st.borrow().selection.clone();
        let z0 = z(self, ia);
        self.set_gizmo_tool(1);
        let ring = self.ring_turn(crate::gizmo::axis::Axis::Z, 90.0);
        let z1 = z(self, ia);
        self.set_gizmo_tool(0);
        // Two fingers on the first: a 30° twist turns the pair as one.
        let gap = |p: [f64; 2], q: [f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]);
        let before = gap(pos(self, ia), pos(self, ib));
        let a1 = on_screen(self, ia).unwrap_or(a);
        self.twist_started(a1.0, a1.1);
        self.pinch(1.0, 15.0, 0.0, 0.0);
        self.pinch(1.0, 15.0, 0.0, 0.0);
        self.twist_ended();
        let after = gap(pos(self, ia), pos(self, ib));
        // "Centrar": the pair's box to the bed's centre; then undo it.
        self.center_selection();
        let centre = {
            let st = self.st.borrow();
            bounds(&st).map(|(lo, hi)| [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0])
        };
        let centred = pos(self, ia);
        self.scene_undo(false);
        let undone = pos(self, ia);
        eprintln!(
            "[nudl-gui] touch multi: double tap → multi {} {:?}; tap another → {added:?}; tap off → multi {} {:?}; \
             XY square {:?} grabbed {dragged}, selection after {after_square:?}: 40 px → {ia}: X {:.1} → {:.1}, {ib}: X {:.1} → {:.1}; Z ring {ring} → \
             Z {z0:.0}° → {z1:.0}°; twist 30° → Z {:.0}° / {:.0}°, gap {before:.1} → {after:.1} mm; centre → {centre:?} \
             (bed {:?}); undo → X {:.1} → {:.1}",
            double.0,
            double.1,
            ended.0,
            ended.1,
            square,
            p0[0],
            p1[0],
            q0[0],
            q1[0],
            z(self, ia),
            z(self, ib),
            self.bed_center(),
            centred[0],
            undone[0],
        );
    }

    /// `--screenshot` on the desktop, with three objects: selects as a mouse
    /// would (a click, Shift+click, Ctrl+click, a Shift box over the view,
    /// Esc, Ctrl+A, the list with Shift), ends with two selected and logs
    /// each step.
    pub(super) fn shot_desktop_selection(self: &Rc<Self>) {
        use super::gizmo_input::Keys;
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let n = self.st.borrow().objects.len();
        let spot = |app: &Self, i: usize| {
            let st = app.st.borrow();
            let m = &st.world[i];
            let c = glam::Vec3::new(
                ((m.min[0] + m.max[0]) / 2.0) as f32,
                ((m.min[1] + m.max[1]) / 2.0) as f32,
                ((m.min[2] + m.max[2]) / 2.0) as f32,
            );
            pick::project(&app.camera.borrow(), c, w, h)
        };
        let spots: Vec<Option<(f32, f32)>> = (0..n)
            .map(|i| spot(self, i).filter(|&(x, y)| self.pick(x, y).is_some_and(|(j, _, _)| j == i)))
            .collect();
        let click = |app: &Rc<Self>, i: usize, keys: Keys| {
            if let Some((x, y)) = spots.get(i).copied().flatten() {
                app.pointer(0, 0, x, y, keys);
                app.pointer(1, 0, x, y, keys);
            }
        };
        let sel = |app: &Self| app.st.borrow().selection.clone();
        let shift = Keys { shift: true, ctrl: false };
        let ctrl = Keys { shift: false, ctrl: true };
        self.select(None);
        click(self, 2, Keys::default());
        let plain = sel(self);
        click(self, 0, shift);
        let shifted = sel(self);
        click(self, 0, ctrl);
        let ctrled = sel(self);
        // A Shift box over the whole view.
        self.pointer(0, 0, 2.0, 2.0, shift);
        for k in 1..=4 {
            self.pointer(2, 0, w * k as f32 / 4.0 - 2.0, h * k as f32 / 4.0 - 2.0, shift);
        }
        self.pointer(1, 0, w - 2.0, h - 2.0, shift);
        let boxed = sel(self);
        self.ui.invoke_escape();
        let escaped = sel(self);
        self.select_all();
        let all = sel(self);
        // The list: row 0, then Shift on row 2.
        self.list_click(0, false, false);
        self.list_click(2, true, false);
        let listed = sel(self);
        // Two selected for the shots: object 1, then Ctrl+click object 0.
        self.select(None);
        click(self, 1, Keys::default());
        click(self, 0, ctrl);
        eprintln!(
            "[nudl-gui] select: click → {plain:?}; Shift+click → {shifted:?}; Ctrl+click → {ctrled:?}; Shift box → \
             {boxed:?}; Esc → {escaped:?}; Ctrl+A → {all:?}; list 0, Shift 2 → {listed:?}; click 1, Ctrl+click 0 → {:?}",
            sel(self)
        );
    }

    /// Drags the gizmo's ring about `axis` by `degrees` on screen, as a
    /// mouse or a finger would (press on its front, a circle around the
    /// pivot, release); `keep` leaves the button down. Returns whether the
    /// ring took the press.
    pub(super) fn ring_turn_keep(self: &Rc<Self>, axis: crate::gizmo::axis::Axis, degrees: f32, keep: bool) -> bool {
        let keys = super::gizmo_input::Keys::default();
        let Some(spot) = self.handle_spot(HandleHit::Rotate(axis)) else { return false };
        let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
        let Some(c) = self.selection_pivot().and_then(|p| pick::project(&self.camera.borrow(), p, w, h)) else {
            return false;
        };
        self.pointer(0, 0, spot.0, spot.1, keys);
        if self.st.borrow().gizmo.is_none() {
            self.pointer(1, 0, spot.0, spot.1, keys);
            return false;
        }
        let r = (spot.0 - c.0).hypot(spot.1 - c.1);
        let a0 = (spot.1 - c.1).atan2(spot.0 - c.0);
        let steps = 12;
        let mut last = spot;
        for k in 1..=steps {
            // Counter-clockwise on screen (y down: minus).
            let a = a0 - (degrees.to_radians() * k as f32 / steps as f32);
            last = (c.0 + r * a.cos(), c.1 + r * a.sin());
            self.pointer(2, 0, last.0, last.1, keys);
        }
        if !keep {
            self.pointer(1, 0, last.0, last.1, keys);
        }
        true
    }

    pub(super) fn ring_turn(self: &Rc<Self>, axis: crate::gizmo::axis::Axis, degrees: f32) -> bool {
        self.ring_turn_keep(axis, degrees, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_model::Object;

    #[test]
    fn bounds_cover_the_selection() {
        let mesh = crate::geometry::cuboid([0.0; 3], [10.0; 3]);
        let objects: Vec<Object> = [[20.0, 20.0], [100.0, 60.0], [200.0, 200.0]]
            .into_iter()
            .map(|p| Object::new("c".into(), mesh.clone(), p))
            .collect();
        let world: Vec<Arc<WorldMesh>> = objects.iter().map(|o| Arc::new(o.world_mesh())).collect();
        let (lo, hi) = bounds_of(&world, &[1, 0]).unwrap();
        assert!((lo[0] - 15.0).abs() < 1e-6 && (hi[0] - 105.0).abs() < 1e-6, "{lo:?} {hi:?}");
        assert!((lo[1] - 15.0).abs() < 1e-6 && (hi[1] - 65.0).abs() < 1e-6, "{lo:?} {hi:?}");
        assert!(bounds_of(&world, &[]).is_none());
    }

    #[test]
    fn the_list_takes_shift_and_ctrl_as_a_file_explorer() {
        // A plain click: that row alone, the anchor there.
        assert_eq!(explorer_click(&[0, 3], Some(0), 2, false, false), (vec![2], Some(2)));
        // Ctrl adds, and takes out what is in; the anchor follows.
        assert_eq!(explorer_click(&[2], Some(2), 5, false, true), (vec![2, 5], Some(5)));
        assert_eq!(explorer_click(&[2, 5], Some(5), 2, false, true), (vec![5], Some(2)));
        // Shift: the rows from the anchor, either way, the clicked one main.
        assert_eq!(explorer_click(&[2], Some(2), 5, true, false), (vec![2, 3, 4, 5], Some(2)));
        assert_eq!(explorer_click(&[5], Some(5), 2, true, false), (vec![5, 4, 3, 2], Some(5)));
        // Ctrl+Shift: the range on top of the selection.
        assert_eq!(explorer_click(&[0, 7], Some(3), 4, true, true), (vec![0, 7, 3, 4], Some(3)));
        // No anchor yet: Shift takes the row alone.
        assert_eq!(explorer_click(&[], None, 1, true, false), (vec![1], Some(1)));
    }
}
