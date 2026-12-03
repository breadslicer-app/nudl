//! Scene undo and redo (issue #68): Ctrl+Z / Ctrl+Y on the desktop, the
//! phone's buttons.
//!
//! A step is a snapshot of the plate taken just before an edit: the objects
//! and the selection. Objects are cheap to copy (their mesh, paint and
//! volumes are `Arc`s), so a snapshot holds no geometry of its own; the
//! bed-space meshes are rebuilt on restore, reusing those of objects that
//! did not change. Every edit of the plate takes one (`App::checkpoint`): a
//! gizmo drag, a body drag or a twist (one step for the whole gesture),
//! the transform fields, mirror, centre, drop, orient, lay on face, add,
//! delete, duplicate, copies, arrange, fill bed, clear, a filament change,
//! and a painting session (its strokes undo one by one in paint mode, with
//! the painter's own `paint::History`; out of it the session is one step).
//! Opening a model in place of the plate starts a fresh history.
//!
//! A snapshot holds the plates too (their names and which is active), so
//! adding, deleting and renaming plates undo as any edit; a plate's slice
//! comes back with it (`app/plates.rs` keeps slices by content).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use nudl_model::plates::PlateInfo;
use nudl_model::{Object, Placement, WorldMesh};
use rayon::prelude::*;

use super::App;
use crate::i18n::tr;

/// The most steps kept.
const DEPTH: usize = 100;

/// The plate at one point.
#[derive(Clone, Debug)]
pub(super) struct Snapshot {
    pub(super) objects: Vec<Object>,
    pub(super) selection: Vec<usize>,
    pub(super) plates: Vec<PlateInfo>,
    pub(super) active: usize,
}

/// The undo and redo stacks.
#[derive(Debug, Default)]
pub(super) struct SceneHistory {
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
}

impl SceneHistory {
    /// The objects of every undo and redo step.
    pub(super) fn objects_mut(&mut self) -> impl Iterator<Item = &mut Object> {
        self.undo.iter_mut().chain(&mut self.redo).flat_map(|s| s.objects.iter_mut())
    }

    /// An edit is about to change the plate from `before`: it can be undone,
    /// and what was undone can no longer be redone.
    pub(super) fn record(&mut self, before: Snapshot) {
        self.undo.push(before);
        if self.undo.len() > DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// The plate to go back to, `current` kept for redo.
    pub(super) fn undo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let back = self.undo.pop()?;
        self.redo.push(current);
        Some(back)
    }

    /// The plate to go forward to, `current` kept for undo.
    pub(super) fn redo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        Some(next)
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

/// What tells two objects' bed-space meshes apart: the mesh and the
/// placement.
type MeshKey = (usize, [u64; 14]);

fn key(o: &Object) -> MeshKey {
    let p: &Placement = &o.placement;
    let mut bits = [0u64; 14];
    for (i, v) in p
        .rotation
        .iter()
        .flatten()
        .chain(&p.scale)
        .chain(&p.position)
        .enumerate()
    {
        bits[i] = v.to_bits();
    }
    (Arc::as_ptr(&o.mesh) as usize, bits)
}

/// The bed-space meshes of `objects`, reusing those of `current` that have
/// the same mesh and placement.
pub(super) fn world_meshes(objects: &[Object], current: &[Object], world: &[Arc<WorldMesh>]) -> Vec<Arc<WorldMesh>> {
    let known: HashMap<MeshKey, Arc<WorldMesh>> =
        current.iter().zip(world).map(|(o, w)| (key(o), Arc::clone(w))).collect();
    objects
        .par_iter()
        .map(|o| known.get(&key(o)).cloned().unwrap_or_else(|| Arc::new(o.world_mesh())))
        .collect()
}

impl App {
    /// The plate as it is now. Every edit of the plate starts here (an undo
    /// step, a gesture's press, an arrange, an orient): a variable layer
    /// height stroke under way is dropped first.
    pub(super) fn snapshot(&self) -> Snapshot {
        self.layer_paint_abort();
        let st = self.st.borrow();
        Snapshot {
            objects: st.objects.clone(),
            selection: st.selection.clone(),
            plates: st.plates.list.clone(),
            active: st.plates.active,
        }
    }

    /// An edit of the plate is about to start: the plate as it is becomes an
    /// undo step.
    pub(super) fn checkpoint(&self) {
        let snap = self.snapshot();
        self.st.borrow_mut().history.record(snap);
        self.refresh_history();
    }

    /// `before` (taken when a gesture began) becomes an undo step, the
    /// gesture having changed the plate.
    pub(super) fn record_step(&self, before: Snapshot) {
        self.st.borrow_mut().history.record(before);
        self.refresh_history();
    }

    /// Starts a fresh history (a new plate opened).
    pub(super) fn forget_scene_history(&self) {
        self.layer_paint_abort();
        self.st.borrow_mut().history.clear();
        self.refresh_history();
    }

    pub(super) fn refresh_history(&self) {
        let st = self.st.borrow();
        self.ui.set_scene_can_undo(st.history.can_undo());
        self.ui.set_scene_can_redo(st.history.can_redo());
    }

    /// Ctrl+Z / Ctrl+Y: in paint mode the painter's own steps, else the
    /// plate's.
    pub(super) fn undo_redo(self: &Rc<Self>, redo: bool) {
        if self.painting() {
            self.paint_undo(redo);
            return;
        }
        self.scene_undo(redo);
    }

    /// Undoes (or redoes) one edit of the plate.
    pub(super) fn scene_undo(self: &Rc<Self>, redo: bool) {
        if self.st.borrow().arranging || self.st.borrow().filling {
            return;
        }
        self.gizmo_abort();
        self.layer_paint_abort();
        let current = self.snapshot();
        let step = {
            let mut st = self.st.borrow_mut();
            if redo { st.history.redo(current) } else { st.history.undo(current) }
        };
        let Some(snap) = step else { return };
        self.paint_leave();
        self.paint_forget_history();
        {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            let world = world_meshes(&snap.objects, &st.objects, &st.world);
            st.objects = snap.objects;
            st.world = world;
            if !snap.plates.is_empty() {
                st.plates.list = snap.plates;
            }
            st.plates.active = snap.active.min(st.plates.list.len().saturating_sub(1));
            let n = st.objects.len();
            st.selection = snap.selection.into_iter().filter(|&i| i < n).collect();
            st.anchor = st.selection.last().copied();
            st.multi = st.multi && !st.selection.is_empty();
            st.drag = None;
            st.twist = None;
            st.pending = None;
        }
        self.refresh_history();
        self.ui.set_hint((if redo { tr("Redone") } else { tr("Undone") }).into());
        self.clear_hint_later();
        self.plate_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn objects(xs: &[f64]) -> Vec<Object> {
        let mesh = crate::geometry::cuboid([0.0; 3], [10.0; 3]);
        xs.iter().map(|&x| Object::new("c".into(), mesh.clone(), [x, 50.0])).collect()
    }

    fn snap(xs: &[f64], selection: Vec<usize>) -> Snapshot {
        Snapshot {
            objects: objects(xs),
            selection,
            plates: vec![PlateInfo::default()],
            active: 0,
        }
    }

    fn xs(s: &Snapshot) -> Vec<f64> {
        s.objects.iter().map(|o| o.placement.position[0]).collect()
    }

    #[test]
    fn undo_goes_back_and_redo_forward_and_a_new_edit_drops_the_redo() {
        let mut h = SceneHistory::default();
        assert!(!h.can_undo() && !h.can_redo());
        // A move of object 0 from 10 to 20, then a duplicate.
        h.record(snap(&[10.0], vec![0]));
        h.record(snap(&[20.0], vec![0]));
        let now = snap(&[20.0, 40.0], vec![1]);
        let back = h.undo(now).unwrap();
        assert_eq!(xs(&back), vec![20.0]);
        let back2 = h.undo(back).unwrap();
        assert_eq!((xs(&back2), back2.selection.clone()), (vec![10.0], vec![0]));
        assert!(h.undo(back2.clone()).is_none());
        let fwd = h.redo(back2).unwrap();
        assert_eq!(xs(&fwd), vec![20.0]);
        assert!(h.can_redo());
        // A new edit: the redo is gone.
        h.record(fwd);
        assert!(!h.can_redo());
    }

    #[test]
    fn the_history_keeps_its_depth() {
        let mut h = SceneHistory::default();
        for i in 0..(DEPTH + 20) {
            h.record(snap(&[i as f64], vec![]));
        }
        let mut n = 0;
        let mut cur = snap(&[], vec![]);
        while let Some(s) = h.undo(cur.clone()) {
            cur = s;
            n += 1;
        }
        assert_eq!(n, DEPTH);
        // The oldest kept is the 21st recorded.
        assert_eq!(xs(&cur), vec![20.0]);
    }

    #[test]
    fn restoring_reuses_the_meshes_of_objects_that_did_not_change() {
        let now = objects(&[10.0, 30.0]);
        let world: Vec<Arc<WorldMesh>> = now.iter().map(|o| Arc::new(o.world_mesh())).collect();
        // Back to a plate where object 1 was elsewhere and object 0 the same.
        let mut back = now.clone();
        back[1].placement.position[0] = 90.0;
        let rebuilt = world_meshes(&back, &now, &world);
        assert!(Arc::ptr_eq(&rebuilt[0], &world[0]));
        assert!(!Arc::ptr_eq(&rebuilt[1], &world[1]));
        assert!((rebuilt[1].min[0] - 85.0).abs() < 1e-6, "{:?}", rebuilt[1].min);
    }
}
