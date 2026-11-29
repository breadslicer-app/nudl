//! Selecting several objects: the phone's multi-select mode (a double tap
//! on an object starts it, taps add or take objects, a tap off them ends
//! it), "Todos", and what moves the whole selection (a drag, the phone's
//! move handle, "Centrar" as a group).

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nudl_model::{Object, WorldMesh};
use slint::SharedString;

use super::{App, Drag, State};
use crate::i18n::{fill, tr};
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

/// The selection's centre on the bed (its bounding box's) and a radius
/// that holds every selected object however the selection turns about it.
pub(super) fn reach(st: &State) -> Option<([f64; 2], f64)> {
    reach_of(&st.objects, &st.world, &st.selection)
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

fn reach_of(objects: &[Object], world: &[Arc<WorldMesh>], which: &[usize]) -> Option<([f64; 2], f64)> {
    let (lo, hi) = bounds_of(world, which)?;
    let c = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
    let r = which
        .iter()
        .map(|&i| {
            let (o, w) = (&objects[i], &world[i]);
            let oc = [(w.min[0] + w.max[0]) / 2.0, (w.min[1] + w.max[1]) / 2.0];
            let raw = o.raw_size();
            let s = o.placement.scale;
            (oc[0] - c[0]).hypot(oc[1] - c[1]) + 0.5 * (raw[0] * s[0]).hypot(raw[1] * s[1]).hypot(raw[2] * s[2])
        })
        .fold(0.0, f64::max);
    Some((c, r))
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
                Some(i) => {
                    let mut which = self.st.borrow().selection.clone();
                    if let Some(k) = which.iter().position(|&j| j == i) {
                        which.remove(k);
                    } else {
                        which.push(i);
                    }
                    self.set_selection(which);
                }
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

    /// Leaves multi-select, keeping what is selected.
    pub(super) fn end_multi(self: &Rc<Self>) {
        self.st.borrow_mut().multi = false;
        self.refresh_scene();
        self.request_render();
    }

    /// "Todos": every object selected. On the phone it goes on in
    /// multi-select, so a tap takes one out.
    pub(super) fn select_all(self: &Rc<Self>) {
        let (n, main) = {
            let st = self.st.borrow();
            (st.objects.len(), st.selected())
        };
        if n == 0 {
            return;
        }
        // The main object stays the main one.
        let which: Vec<usize> = (0..n).filter(|&i| Some(i) != main).chain(main).collect();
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

    /// Moves the selection by `(dx, dy)` mm on the bed while a finger drags
    /// it (object `grabbed` was under the finger; it alone when it is not
    /// selected): the meshes shift, no rebuild.
    pub(super) fn move_selection(&self, grabbed: usize, dx: f32, dy: f32) {
        let (pos, n) = {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            let which = if st.selection.contains(&grabbed) { st.selection.clone() } else { vec![grabbed] };
            let (fx, fy) = (f64::from(dx), f64::from(dy));
            for &i in &which {
                let o = &mut st.objects[i];
                o.placement.position[0] += fx;
                o.placement.position[1] += fy;
                let w = Arc::make_mut(&mut st.world[i]);
                for v in &mut w.mesh.vertices {
                    v[0] += dx;
                    v[1] += dy;
                }
                w.min[0] += fx;
                w.max[0] += fx;
                w.min[1] += fy;
                w.max[1] += fy;
            }
            (st.objects[grabbed].placement.position, which.len())
        };
        let hint = if n > 1 {
            fill(tr("{} objects · X {} mm · Y {} mm"), &[&n, &format!("{:.1}", pos[0]), &format!("{:.1}", pos[1])])
        } else {
            format!("X {:.1} mm · Y {:.1} mm", pos[0], pos[1])
        };
        self.ui.set_hint(hint.into());
        self.refresh_scene();
        self.upload_model();
        self.request_render();
    }

    /// The phone's move handle: `kind` 0 down, 1 up, 2 moved (viewport
    /// pixels). Dragging it moves the selection on the bed.
    pub(super) fn move_handle(self: &Rc<Self>, kind: i32, x: f32, y: f32) {
        match kind {
            0 => {
                let Some(i) = self.st.borrow().selected() else { return };
                let Some(p) = pick::on_plane(self.view_ray(x, y), 0.0) else { return };
                self.st.borrow_mut().drag = Some(Drag::Object {
                    index: i,
                    z: 0.0,
                    last: p,
                    moved: false,
                    sx: x,
                    sy: y,
                    at: (x, y),
                    grip: true,
                });
                self.request_render();
            }
            1 => {
                let drag = self.st.borrow_mut().drag.take();
                self.ui.set_hint(SharedString::new());
                if matches!(drag, Some(Drag::Object { moved: true, .. })) {
                    self.plate_changed();
                } else {
                    self.request_render();
                }
            }
            _ => self.pointer_move(x, y),
        }
    }

    /// `--screenshot` on the phone, with several objects on the plate:
    /// multi-select by taps (a double tap on an object, a tap on another, a
    /// tap off them), the move handle 40 px right, a 30° twist of the pair,
    /// "Centrar" as a group; logs what came of each.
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
            app.pointer(0, 0, x, y, false);
            app.pointer(1, 0, x, y, false);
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
        let pos = |app: &Self, i: usize| app.st.borrow().objects[i].placement.position;
        let (p0, q0) = (pos(self, ia), pos(self, ib));
        // The move handle, 40 px right.
        self.update_overlays();
        let shown = self.ui.get_move_handle_visible();
        let (gx, gy) = (self.ui.get_move_handle_x(), self.ui.get_move_handle_y());
        let (tx, ty) = (self.ui.get_handle_x(), self.ui.get_handle_y());
        self.move_handle(0, gx, gy);
        for k in 1..=8 {
            self.move_handle(2, gx + 5.0 * k as f32, gy);
        }
        self.move_handle(1, gx + 40.0, gy);
        let (p1, q1) = (pos(self, ia), pos(self, ib));
        // Two fingers on the first: a 30° twist turns the pair as one.
        let gap = |p: [f64; 2], q: [f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]);
        let before = gap(p1, q1);
        let a1 = on_screen(self, ia).unwrap_or(a);
        self.twist_started(a1.0, a1.1);
        self.pinch(1.0, 15.0, 0.0, 0.0);
        self.pinch(1.0, 15.0, 0.0, 0.0);
        self.twist_ended();
        let after = gap(pos(self, ia), pos(self, ib));
        let z = |app: &Self, i: usize| nudl_model::euler_deg(&app.st.borrow().objects[i].placement.rotation)[2];
        // "Centrar": the pair's box to the bed's centre.
        self.center_selection();
        let centre = {
            let st = self.st.borrow();
            bounds(&st).map(|(lo, hi)| [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0])
        };
        eprintln!(
            "[nudl-gui] touch multi: double tap → multi {} {:?}; tap another → {added:?}; tap off → multi {} {:?}; \
             handles turn ({tx:.0}, {ty:.0}) move ({gx:.0}, {gy:.0}) shown {shown}; move handle 40 px → {ia}: X {:.1} → {:.1}, \
             {ib}: X {:.1} → {:.1}; twist 30° → Z {:.0}° / {:.0}°, gap {before:.1} → {after:.1} mm; centre → {centre:?} (bed {:?})",
            double.0,
            double.1,
            ended.0,
            ended.1,
            p0[0],
            p1[0],
            q0[0],
            q1[0],
            z(self, ia),
            z(self, ib),
            self.bed_center(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_cover_the_selection() {
        let mesh = crate::geometry::cuboid([0.0; 3], [10.0; 3]);
        let objects: Vec<Object> = [[20.0, 20.0], [100.0, 60.0], [200.0, 200.0]]
            .into_iter()
            .map(|p| Object::new("c".into(), mesh.clone(), p))
            .collect();
        let world: Vec<Arc<WorldMesh>> = objects.iter().map(|o| Arc::new(o.world_mesh())).collect();
        let which = [1, 0];
        let (lo, hi) = bounds_of(&world, &which).unwrap();
        assert!((lo[0] - 15.0).abs() < 1e-6 && (hi[0] - 105.0).abs() < 1e-6, "{lo:?} {hi:?}");
        assert!((lo[1] - 15.0).abs() < 1e-6 && (hi[1] - 65.0).abs() < 1e-6, "{lo:?} {hi:?}");
        let (c, r) = reach_of(&objects, &world, &which).unwrap();
        assert!((c[0] - 60.0).abs() < 1e-6 && (c[1] - 40.0).abs() < 1e-6);
        // Object 1's centre is 44.7 mm off, plus half its diagonal.
        assert!((r - (40f64.hypot(20.0) + 0.5 * 300f64.sqrt())).abs() < 1e-6, "{r}");
    }
}
