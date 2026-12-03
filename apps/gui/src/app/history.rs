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
//!
//! The history also says whether the project has changes not saved, and
//! not backed up (issue #87), as Bambu's undo stack does: each state of the
//! plate has a number no other state had (Bambu's snapshot time,
//! `UndoRedo::StackImpl::m_active_snapshot_time`), and the project is
//! unchanged while the plate is at the state last saved
//! (`Plater::priv::up_to_date`, `has_real_change_from`): undoing back to it
//! is unchanged again. A change that is no step (the settings, Bambu's
//! `put_other_changes`) counts until the next save.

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
    /// The state's number (set when it is kept as a step).
    pub(super) time: u64,
}

/// The project at one point, to say later that it was saved or backed up
/// then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    time: u64,
    other: u64,
}

/// The undo and redo stacks, and where the plate stands against its last
/// save and backup.
#[derive(Debug, Default)]
pub(super) struct SceneHistory {
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The plate's state now (Bambu's `active_snapshot_time`).
    now: u64,
    /// The last number given to a state.
    last: u64,
    /// The state last saved and last backed up (`m_saved_timestamp`,
    /// `m_backup_timestamp`).
    saved: u64,
    backed_up: u64,
    /// Changes that are no step since the save and since the backup
    /// (`m_other_changes`, `m_other_changes_backup`), and how many there
    /// have been.
    other: bool,
    other_backup: bool,
    others: u64,
}

impl SceneHistory {
    /// The objects of every undo and redo step.
    pub(super) fn objects_mut(&mut self) -> impl Iterator<Item = &mut Object> {
        self.undo.iter_mut().chain(&mut self.redo).flat_map(|s| s.objects.iter_mut())
    }

    /// An edit is about to change the plate from `before`: it can be undone,
    /// and what was undone can no longer be redone.
    pub(super) fn record(&mut self, mut before: Snapshot) {
        before.time = self.now;
        self.undo.push(before);
        if self.undo.len() > DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.touch();
    }

    /// The plate to go back to, `current` kept for redo.
    pub(super) fn undo(&mut self, mut current: Snapshot) -> Option<Snapshot> {
        let back = self.undo.pop()?;
        current.time = self.now;
        self.redo.push(current);
        self.now = back.time;
        Some(back)
    }

    /// The plate to go forward to, `current` kept for undo.
    pub(super) fn redo(&mut self, mut current: Snapshot) -> Option<Snapshot> {
        let next = self.redo.pop()?;
        current.time = self.now;
        self.undo.push(current);
        self.now = next.time;
        Some(next)
    }

    /// The plate changed with no step of its own (a stroke of a painting
    /// session, which is one step): a state no other was.
    pub(super) fn touch(&mut self) {
        self.last += 1;
        self.now = self.last;
    }

    /// A change outside the plate's steps (the settings): Bambu's
    /// `put_other_changes`.
    pub(super) fn put_other_changes(&mut self) {
        self.other = true;
        self.other_backup = true;
        self.others += 1;
    }

    /// The project as it is now, for [`saved`](Self::saved) or
    /// [`backed_up`](Self::backed_up) once written.
    pub(super) fn mark(&self) -> Mark {
        Mark { time: self.now, other: self.others }
    }

    /// The project was saved as it was at `at`: unchanged while the plate
    /// stays there, and backed up too (Bambu's `save_project`:
    /// `up_to_date(true, false)` and `up_to_date(true, true)`). A change
    /// to the settings since `at` still counts.
    pub(super) fn saved(&mut self, at: Mark) {
        self.saved = at.time;
        if self.others == at.other {
            self.other = false;
        }
        self.backed_up(at);
    }

    /// A backup holds the project as it was at `at`.
    pub(super) fn backed_up(&mut self, at: Mark) {
        self.backed_up = at.time;
        if self.others == at.other {
            self.other_backup = false;
        }
    }

    /// The backup was deleted (the project replaced, or closed): no state
    /// is backed up, so a plate still shown is written again.
    pub(super) fn backup_dropped(&mut self) {
        // `now` counts up from 0: it never gets here.
        self.backed_up = u64::MAX;
    }

    /// Whether the project has changes not saved (Bambu's
    /// `!Plater::up_to_date(false, false)`): an empty plate never has.
    pub(super) fn changed(&self, empty: bool) -> bool {
        !empty && (self.now != self.saved || self.other)
    }

    /// Whether the project has changes the backup lacks
    /// (`!Plater::up_to_date(false, true)`).
    pub(super) fn needs_backup(&self, empty: bool) -> bool {
        !empty && (self.now != self.backed_up || self.other_backup)
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// A new plate: no steps, and a state no other was.
    pub(super) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.touch();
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
            time: 0,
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

    /// Whether the project has changes not saved (Bambu's
    /// `Plater::is_project_dirty`, as `close_with_confirm` asks it).
    pub(crate) fn project_changed(&self) -> bool {
        let st = self.st.borrow();
        st.history.changed(st.objects.is_empty())
    }

    /// The settings changed (a profile, a filament, a value, the plate
    /// type): the project has changes until saved, as Bambu's
    /// `update_project_dirty_from_presets` (`put_other_changes`).
    pub(super) fn put_other_changes(&self) {
        self.st.borrow_mut().history.put_other_changes();
    }

    /// The plate changed with no step of its own (a stroke of a painting
    /// session after its first, a painting undo).
    pub(super) fn touch_scene(&self) {
        self.st.borrow_mut().history.touch();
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
            time: 0,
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

    /// Bambu's `up_to_date`: unchanged at the state saved, undoing back to
    /// it unchanged again, a new edit after undoing past it changed for
    /// good; an empty plate never asks.
    #[test]
    fn the_project_is_unchanged_at_the_state_saved() {
        let mut h = SceneHistory::default();
        assert!(!h.changed(false), "a new project");
        // An edit: changed; saved: not.
        h.record(snap(&[10.0], vec![]));
        assert!(h.changed(false));
        assert!(!h.changed(true), "an empty plate has nothing to save");
        h.saved(h.mark());
        assert!(!h.changed(false));
        // Two edits, then both undone: back at the save.
        h.record(snap(&[20.0], vec![]));
        h.record(snap(&[30.0], vec![]));
        assert!(h.changed(false));
        let a = h.undo(snap(&[40.0], vec![])).unwrap();
        assert!(h.changed(false));
        let b = h.undo(a).unwrap();
        assert!(!h.changed(false), "undone back to the save");
        // Redone: changed again; undone: not.
        let c = h.redo(b).unwrap();
        assert!(h.changed(false));
        let d = h.undo(c).unwrap();
        assert!(!h.changed(false));
        // Undo past the save, then a new edit: the saved state can't come back.
        let e = h.undo(d).unwrap();
        assert!(h.changed(false));
        h.record(e);
        assert!(h.changed(false));
        let f = h.undo(snap(&[50.0], vec![])).unwrap();
        assert!(h.changed(false), "{:?}", xs(&f));
        // A change with no step (a painting stroke) is a change.
        h.saved(h.mark());
        h.touch();
        assert!(h.changed(false));
    }

    /// The settings (Bambu's `put_other_changes`) count until the save,
    /// and the backup has its own mark.
    #[test]
    fn settings_count_until_saved_and_the_backup_has_its_own_mark() {
        let mut h = SceneHistory::default();
        h.put_other_changes();
        assert!(h.changed(false) && h.needs_backup(false));
        h.backed_up(h.mark());
        assert!(h.changed(false) && !h.needs_backup(false));
        h.saved(h.mark());
        assert!(!h.changed(false) && !h.needs_backup(false));
        // A save that began before a change of settings leaves it to count.
        let at = h.mark();
        h.put_other_changes();
        h.saved(at);
        assert!(h.changed(false) && h.needs_backup(false));
        // An edit while a backup was being written: still to back up.
        let at = h.mark();
        h.record(snap(&[1.0], vec![]));
        h.backed_up(at);
        assert!(h.needs_backup(false));
        h.backed_up(h.mark());
        assert!(!h.needs_backup(false) && h.changed(false));
        // A new plate (opened in place): a state of its own.
        h.saved(h.mark());
        h.clear();
        assert!(h.changed(false));
        // The backup deleted under a plate still shown: written again.
        h.backed_up(h.mark());
        assert!(!h.needs_backup(false));
        h.backup_dropped();
        assert!(h.needs_backup(false));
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
