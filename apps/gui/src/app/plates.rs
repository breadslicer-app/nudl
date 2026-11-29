//! Several build plates in one project (Bambu's `PartPlateList`; the
//! layout and membership are `nudl_model::plates`, Breadslicer's).
//!
//! An object belongs to the plate under its footprint's centre; one that
//! is on no plate, or hangs over its plate's edge or is too tall, is flagged
//! and never sliced. The active plate is the one shown, auto-sliced and
//! exported; "Slice all" slices the others in the background.
//!
//! Each plate's slice is kept under its content key ([`plate_key`]: its
//! objects, their place on the plate and the settings), so editing one
//! plate makes only that plate stale, undo brings a kept slice back, and a
//! plate that did not change is never sliced again. A result holds the
//! plate's own package (compressed, a few MB at most) and what the UI shows;
//! its toolpath preview lives on the GPU only while it is shown or was
//! shown last (`Renderer`'s preview cache) and is rebuilt from the
//! package's G-code when needed again.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::Instant;

use glam::Vec3;
use nudl_model::Object;
use nudl_model::plates::{MAX_PLATES, PlateInfo, PlateLayout};
use slint::{ModelRc, SharedString, VecModel};

use super::{App, State};
use crate::camera::OrbitCamera;
use crate::i18n::{fill, tr};
use crate::slicer::Exported;
use crate::{PlateRow, SceneRow};

/// What a plate's key is made of, held so it stays allocated (no other
/// mesh takes its address, so its key) while a result lives.
pub(super) type Held = Weak<dyn std::any::Any + Send + Sync>;
pub(super) type Keep = Vec<Held>;
/// A plate's content key and what keeps it unique (`None`: the plate
/// prints nothing).
pub(super) type PlateKey = Option<(u64, Keep)>;

/// How many slices of plates that no longer look that way are kept (for
/// undo).
const KEEP_OLD: usize = 24;

/// A plate's slice, kept under its content key.
pub(super) struct PlateResult {
    /// What the key's `Arc`s point to stays allocated while the result
    /// lives, so no other mesh can take its address and its key.
    _keep: Keep,
    pub(super) out: Box<Exported>,
    /// When it was last the plate's (for dropping the oldest).
    pub(super) used: Instant,
}

/// The plates and their slices.
#[derive(Default)]
pub(super) struct Plates {
    /// At least one.
    pub(super) list: Vec<PlateInfo>,
    /// The plate shown, sliced and exported.
    pub(super) active: usize,
    /// Slices by content key.
    pub(super) results: HashMap<u64, PlateResult>,
    /// Keys "Slice all" asked for that have no slice yet.
    pub(super) requested: HashSet<u64>,
    /// Keys whose slice failed, and why.
    pub(super) failed: HashMap<u64, String>,
}

impl Plates {
    pub(super) fn new() -> Self {
        Self {
            list: vec![PlateInfo::default()],
            ..Self::default()
        }
    }

    pub(super) fn count(&self) -> usize {
        self.list.len().max(1)
    }
}

/// The shown name of plate `i`: its own, else "Plate N".
pub(super) fn plate_label(info: &PlateInfo, i: usize) -> String {
    if info.name.trim().is_empty() { fill(tr("Plate {}"), &[&(i + 1)]) } else { info.name.clone() }
}

/// What plate `p`'s slice depends on: `settings` (the configuration and
/// filaments) and each of its printed objects, its mesh, painting, volumes
/// and settings (by `Arc`, kept allocated by the result) and its place on
/// the plate (its offset taken off).
pub(super) fn plate_key(objects: &[&Object], offset: [f64; 2], settings: u64) -> (u64, Keep) {
    let mut h = std::hash::DefaultHasher::new();
    settings.hash(&mut h);
    let mut keep: Keep = Vec::with_capacity(objects.len() * 5);
    for o in objects {
        (Arc::as_ptr(&o.mesh) as usize).hash(&mut h);
        (Arc::as_ptr(&o.support_paint) as usize).hash(&mut h);
        (Arc::as_ptr(&o.volumes) as usize).hash(&mut h);
        (Arc::as_ptr(&o.settings) as usize).hash(&mut h);
        (Arc::as_ptr(&o.layer_ranges) as usize).hash(&mut h);
        let mesh: Held = Arc::downgrade(&o.mesh) as Held;
        keep.push(mesh);
        keep.push(Arc::downgrade(&o.support_paint) as Held);
        keep.push(Arc::downgrade(&o.volumes) as Held);
        keep.push(Arc::downgrade(&o.settings) as Held);
        keep.push(Arc::downgrade(&o.layer_ranges) as Held);
        o.filaments.hash(&mut h);
        o.name.hash(&mut h);
        o.brim_ears.hash(&mut h);
        let p = &o.placement;
        for v in p.rotation.iter().flatten().chain(&p.scale) {
            v.to_bits().hash(&mut h);
        }
        (p.position[0] - offset[0]).to_bits().hash(&mut h);
        (p.position[1] - offset[1]).to_bits().hash(&mut h);
    }
    (h.finish(), keep)
}

/// A plate's state for the UI (`PlateRow.status`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Empty = 0,
    /// Changed since its slice, or never sliced.
    Stale = 1,
    Slicing = 2,
    Ready = 3,
    /// Sliced, but `nudl check` says not to print it.
    NotOk = 4,
    Failed = 5,
}

impl State {
    /// Where the plates lie: the printer's bed is plate 1.
    pub(super) fn layout(&self) -> PlateLayout {
        let (lo, hi) = bed_rect_of(&self.profiles[0]);
        PlateLayout::new(lo, hi)
    }

    /// The plate object `i` belongs to (`None`: on none).
    pub(super) fn plate_of(&self, i: usize) -> Option<usize> {
        let w = self.world.get(i)?;
        self.layout().plate_of(self.plates.count(), w.min, w.max)
    }

    /// Whether object `i` prints: on its plate, within it and not too tall.
    pub(super) fn printable(&self, i: usize) -> bool {
        let top = self.profiles[0].f64_or("printable_height", 250.0);
        match (self.plate_of(i), self.world.get(i)) {
            (Some(p), Some(w)) => self.layout().holds(p, w.min, w.max, top),
            _ => false,
        }
    }

    /// The objects of plate `p` (printable or not), in object order.
    pub(super) fn objects_on(&self, p: usize) -> Vec<usize> {
        (0..self.objects.len()).filter(|&i| self.plate_of(i) == Some(p)).collect()
    }

    /// The objects of plate `p` that print.
    pub(super) fn printed_on(&self, p: usize) -> Vec<usize> {
        self.objects_on(p).into_iter().filter(|&i| self.printable(i)).collect()
    }
}

/// Hashes a configuration's options and values, without building strings.
fn hash_raw(raw: &nudl_profile::RawConfig, h: &mut std::hash::DefaultHasher) {
    struct HashInto<'a>(&'a mut std::hash::DefaultHasher);
    impl std::io::Write for HashInto<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.write(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    for (k, v) in raw.iter() {
        k.hash(h);
        let _ = serde_json::to_writer(HashInto(h), v);
    }
}

/// The printable area's bounding rectangle of a machine profile: `(min,
/// max)`.
pub(super) fn bed_rect_of(machine: &nudl_profile::RawConfig) -> ([f64; 2], [f64; 2]) {
    let pts = machine.points("printable_area");
    if pts.len() < 3 {
        return ([0.0, 0.0], [256.0, 256.0]);
    }
    let mut lo = [f64::MAX; 2];
    let mut hi = [f64::MIN; 2];
    for (x, y) in pts {
        lo = [lo[0].min(x), lo[1].min(y)];
        hi = [hi[0].max(x), hi[1].max(y)];
    }
    (lo, hi)
}

impl App {
    /// The content key of every plate (`None`: nothing prints on it), with
    /// what keeps its `Arc`s allocated.
    pub(super) fn plate_keys(&self) -> Vec<PlateKey> {
        let settings = self.settings_key();
        let st = self.st.borrow();
        let layout = st.layout();
        (0..st.plates.count())
            .map(|p| {
                let on = st.printed_on(p);
                if on.is_empty() {
                    return None;
                }
                let objects: Vec<&Object> = on.iter().map(|&i| &st.objects[i]).collect();
                Some(plate_key(&objects, layout.offset(p), settings))
            })
            .collect()
    }

    /// What every plate's slice depends on besides its objects: what the
    /// configuration and the filaments are made of (the profiles, the
    /// overrides, the slots, the plate type, the filament changes by height;
    /// `effective` and `multi_job` read nothing else).
    pub(super) fn settings_key(&self) -> u64 {
        let st = self.st.borrow();
        let mut h = std::hash::DefaultHasher::new();
        for raw in &st.profiles {
            hash_raw(raw, &mut h);
        }
        st.overrides.map.hash(&mut h);
        (st.bed as u8).hash(&mut h);
        for (name, raw, colour) in &st.extra_slots {
            name.hash(&mut h);
            hash_raw(raw, &mut h);
            colour.hash(&mut h);
        }
        st.slot1_colour.hash(&mut h);
        st.by_filament.hash(&mut h);
        for (z, n) in &st.height_changes {
            z.to_bits().hash(&mut h);
            n.hash(&mut h);
        }
        h.finish()
    }

    /// The active plate's key, if anything prints on it.
    pub(super) fn active_key(&self) -> Option<u64> {
        let active = self.st.borrow().plates.active;
        self.plate_keys().get(active).and_then(|k| k.as_ref().map(|k| k.0))
    }

    /// Each plate's state, from its key.
    pub(super) fn plate_statuses(&self, keys: &[PlateKey]) -> Vec<Status> {
        let st = self.st.borrow();
        keys.iter()
            .map(|k| match k {
                None => Status::Empty,
                Some((key, _)) => match st.plates.results.get(key) {
                    Some(r) if r.out.ok => Status::Ready,
                    Some(_) => Status::NotOk,
                    None if self.slicer.has(*key) => Status::Slicing,
                    None if st.plates.failed.contains_key(key) => Status::Failed,
                    None => Status::Stale,
                },
            })
            .collect()
    }

    /// The active plate's slice, when it is up to date.
    pub(super) fn active_result(&self) -> Option<std::cell::Ref<'_, PlateResult>> {
        let key = self.active_key()?;
        let st = self.st.borrow();
        std::cell::Ref::filter_map(st, |st| st.plates.results.get(&key)).ok()
    }

    /// Drops the slices of plates that no longer look that way, but the
    /// newest few (undo brings them back).
    pub(super) fn prune_results(&self) {
        let current: HashSet<u64> = self.plate_keys().into_iter().flatten().map(|k| k.0).collect();
        let mut st = self.st.borrow_mut();
        let now = Instant::now();
        for k in &current {
            if let Some(r) = st.plates.results.get_mut(k) {
                r.used = now;
            }
        }
        let mut old: Vec<(u64, Instant)> = st
            .plates
            .results
            .iter()
            .filter(|(k, _)| !current.contains(k))
            .map(|(k, r)| (*k, r.used))
            .collect();
        if old.len() > KEEP_OLD {
            old.sort_by_key(|o| std::cmp::Reverse(o.1));
            for (k, _) in old.split_off(KEEP_OLD) {
                st.plates.results.remove(&k);
            }
        }
        st.plates.requested.retain(|k| current.contains(k));
        st.plates.failed.retain(|k, _| current.contains(k));
    }

    /// A plate's slice came in.
    pub(super) fn keep_result(&self, out: Box<Exported>) {
        let keys = self.plate_keys();
        let keep = keys.iter().flatten().find(|k| k.0 == out.key).map(|k| k.1.clone());
        // A plate that changed meanwhile: its old look is kept too (undo).
        let keep = keep.unwrap_or_default();
        let mut st = self.st.borrow_mut();
        st.plates.requested.remove(&out.key);
        st.plates.failed.remove(&out.key);
        st.plates.results.insert(out.key, PlateResult { _keep: keep, out, used: Instant::now() });
    }

    // ---------- Plate operations (each one undo step) ----------

    /// "+": a new empty plate after the last; it becomes the active one
    /// (Bambu's add plate), and the view shows it.
    pub(super) fn add_plate(self: &Rc<Self>) {
        if self.st.borrow().plates.count() >= MAX_PLATES {
            self.set_note(fill(tr("A project has at most {} plates."), &[&MAX_PLATES]));
            return;
        }
        self.checkpoint();
        let n = {
            let mut st = self.st.borrow_mut();
            st.plates.list.push(PlateInfo::default());
            st.plates.active = st.plates.list.len() - 1;
            st.plates.list.len()
        };
        self.ui.set_hint(fill(tr("Plate {} added"), &[&n]).into());
        self.clear_hint_later();
        self.frame_plates(true);
        self.plate_changed();
    }

    /// Deletes plate `p` with its objects (Bambu's delete plate); the plates
    /// after it move up one, their objects with them. The last plate stays.
    pub(super) fn delete_plate(self: &Rc<Self>, p: usize) {
        let count = self.st.borrow().plates.count();
        if count <= 1 || p >= count {
            return;
        }
        self.checkpoint();
        self.paint_leave();
        self.paint_forget_history();
        let gone = {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            let layout = st.layout();
            let members: Vec<Option<usize>> = (0..st.objects.len()).map(|i| st.plate_of(i)).collect();
            let mut keep = Vec::with_capacity(st.objects.len());
            let mut gone = 0;
            for (i, m) in members.iter().enumerate() {
                match m {
                    Some(q) if *q == p => gone += 1,
                    Some(q) if *q > p => {
                        let (a, b) = (layout.offset(*q), layout.offset(q - 1));
                        let o = &mut st.objects[i];
                        o.placement.position[0] += b[0] - a[0];
                        o.placement.position[1] += b[1] - a[1];
                        keep.push(i);
                    }
                    _ => keep.push(i),
                }
            }
            let moved: Vec<bool> = members.iter().map(|m| m.is_some_and(|q| q > p)).collect();
            let objects = std::mem::take(&mut st.objects);
            let world = std::mem::take(&mut st.world);
            for (i, (o, w)) in objects.into_iter().zip(world).enumerate() {
                if !keep.contains(&i) {
                    continue;
                }
                let w = if moved[i] { Arc::new(o.world_mesh()) } else { w };
                st.objects.push(o);
                st.world.push(w);
            }
            st.selection.clear();
            st.multi = false;
            st.plates.list.remove(p);
            st.plates.active = st.plates.active.min(st.plates.list.len() - 1);
            if st.plates.active > p {
                st.plates.active -= 1;
            }
            gone
        };
        self.ui.set_hint(
            (if gone > 0 {
                fill(tr("Plate {} deleted with its {} object(s) (Ctrl+Z brings it back)"), &[&(p + 1), &gone])
            } else {
                fill(tr("Plate {} deleted"), &[&(p + 1)])
            })
            .into(),
        );
        self.clear_hint_later();
        self.plate_changed();
    }

    /// Renames plate `p` (empty: "Plate N" again).
    pub(super) fn rename_plate(self: &Rc<Self>, p: usize, name: &str) {
        let name = name.trim();
        if self.st.borrow().plates.list.get(p).is_none_or(|i| i.name == name) {
            return;
        }
        self.checkpoint();
        if let Some(info) = self.st.borrow_mut().plates.list.get_mut(p) {
            name.clone_into(&mut info.name);
        }
        // The name rides in the package: the plate's package is renamed on
        // export, its slice stays.
        self.refresh_scene();
        self.request_render();
    }

    /// Plate `p` becomes the active one: shown, sliced and exported. Not an
    /// edit (no undo step).
    pub(super) fn set_active_plate(self: &Rc<Self>, p: usize) {
        {
            let mut st = self.st.borrow_mut();
            if p >= st.plates.count() || st.plates.active == p {
                return;
            }
            st.plates.active = p;
        }
        self.active_plate_changed();
    }

    /// The active plate changed: its result, its preview, its slice.
    pub(super) fn active_plate_changed(self: &Rc<Self>) {
        self.refresh_scene();
        self.upload_model();
        self.show_active_result();
        self.schedule_slice();
        self.request_render();
    }

    /// The camera on the active plate (`false`) or on every plate.
    pub(super) fn frame_plates(&self, all: bool) {
        let (lo, hi, top) = {
            let st = self.st.borrow();
            let layout = st.layout();
            let (lo, hi) = if all { layout.extent(st.plates.count()) } else { layout.rect(st.plates.active) };
            // As tall as what stands there, at least a little.
            let tallest = st
                .world
                .iter()
                .filter(|w| all || st.layout().plate_of(st.plates.count(), w.min, w.max) == Some(st.plates.active))
                .map(|w| w.max[2])
                .fold(20.0_f64, f64::max);
            (lo, hi, tallest)
        };
        *self.camera.borrow_mut() = OrbitCamera::framing(
            Vec3::new(lo[0] as f32, lo[1] as f32, 0.0),
            Vec3::new(hi[0] as f32, hi[1] as f32, top.min(120.0) as f32),
        );
        self.request_render();
    }

    /// The plate whose bed is under `(x, y)` of the view (`None`: no plate
    /// there).
    pub(super) fn plate_under(&self, x: f32, y: f32) -> Option<usize> {
        let ray = self.view_ray(x, y);
        if ray.dir.z.abs() < 1e-6 {
            return None;
        }
        let t = -ray.origin.z / ray.dir.z;
        if t <= 0.0 {
            return None;
        }
        let p = ray.origin + ray.dir * t;
        let st = self.st.borrow();
        st.layout().plate_at(st.plates.count(), [f64::from(p.x), f64::from(p.y)])
    }

    /// "Slice all": every plate with something to print, in the background,
    /// the active one first.
    pub(super) fn slice_all(self: &Rc<Self>) {
        let keys = self.plate_keys();
        {
            let mut st = self.st.borrow_mut();
            for (key, _) in keys.iter().flatten() {
                if !st.plates.results.contains_key(key) {
                    st.plates.requested.insert(*key);
                    st.plates.failed.remove(key);
                }
            }
        }
        self.submit_slices();
        self.refresh_scene();
    }

    /// The UI rows of the plates and the grouped object list.
    pub(super) fn refresh_plate_rows(&self) {
        let keys = self.plate_keys();
        let statuses = self.plate_statuses(&keys);
        let st = self.st.borrow();
        let rows: Vec<PlateRow> = st
            .plates
            .list
            .iter()
            .enumerate()
            .map(|(i, info)| {
                let status = statuses.get(i).copied().unwrap_or(Status::Empty);
                let result = keys.get(i).and_then(|k| k.as_ref()).and_then(|(k, _)| st.plates.results.get(k));
                PlateRow {
                    number: i32::try_from(i + 1).unwrap_or(0),
                    name: info.name.clone().into(),
                    label: plate_label(info, i).into(),
                    active: i == st.plates.active,
                    status: status as i32,
                    objects: i32::try_from(st.objects_on(i).len()).unwrap_or(0),
                    detail: result.map_or_else(SharedString::new, |r| {
                        format!("{} · {:.1} g", super::hms(r.out.time_s), r.out.grams).into()
                    }),
                }
            })
            .collect();
        // The list: each plate's header and its objects, then those on no
        // plate.
        let mut scene: Vec<SceneRow> = Vec::with_capacity(st.objects.len() + rows.len() + 1);
        let several = st.plates.count() > 1;
        let members: Vec<Option<usize>> = (0..st.objects.len()).map(|i| st.plate_of(i)).collect();
        for p in 0..st.plates.count() {
            if several {
                scene.push(SceneRow { header: true, plate: i32::try_from(p).unwrap_or(0), object: -1 });
            }
            for (i, m) in members.iter().enumerate() {
                if *m == Some(p) {
                    scene.push(SceneRow { header: false, plate: i32::try_from(p).unwrap_or(0), object: i32::try_from(i).unwrap_or(-1) });
                }
            }
        }
        if members.iter().any(Option::is_none) {
            scene.push(SceneRow { header: true, plate: -1, object: -1 });
            for (i, m) in members.iter().enumerate() {
                if m.is_none() {
                    scene.push(SceneRow { header: false, plate: -1, object: i32::try_from(i).unwrap_or(-1) });
                }
            }
        }
        let stale = statuses.iter().filter(|s| matches!(s, Status::Stale | Status::Failed)).count();
        let slicing = statuses.iter().filter(|s| **s == Status::Slicing).count();
        let ready = statuses.iter().filter(|s| matches!(s, Status::Ready | Status::NotOk)).count();
        let names: Vec<SharedString> = rows.iter().map(|r| r.label.clone()).collect();
        let sliced = st.sliced.is_some();
        drop(st);
        if sliced {
            self.ui.set_scene_rows(ModelRc::default());
            self.ui.set_plates_stale(0);
            self.ui.set_plates_slicing(0);
            self.ui.set_plates_ready(0);
            let names: Vec<SharedString> = self
                .st
                .borrow()
                .sliced_plates
                .iter()
                .map(|p| if p.name.is_empty() { fill(tr("Plate {}"), &[&p.number]).into() } else { p.name.clone().into() })
                .collect();
            self.ui.set_plate_names_list(ModelRc::new(VecModel::from(names)));
            return;
        }
        self.ui.set_plate_names_list(ModelRc::new(VecModel::from(names)));
        self.ui.set_plates(ModelRc::new(VecModel::from(rows)));
        self.ui.set_scene_rows(ModelRc::new(VecModel::from(scene)));
        self.ui.set_active_plate(i32::try_from(self.st.borrow().plates.active).unwrap_or(0));
        self.ui.set_plates_stale(i32::try_from(stale).unwrap_or(0));
        self.ui.set_plates_slicing(i32::try_from(slicing).unwrap_or(0));
        self.ui.set_plates_ready(i32::try_from(ready).unwrap_or(0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(at: [f64; 2]) -> Object {
        Object::new("c".into(), crate::geometry::cuboid([0.0; 3], [10.0; 3]), at)
    }

    #[test]
    fn the_key_follows_the_plate_not_where_it_lies() {
        let a = cube([50.0, 50.0]);
        let (k1, _) = plate_key(&[&a], [0.0, 0.0], 7);
        // The same object on plate 2, at the same place on it.
        let mut b = a.clone();
        b.placement.position[0] += 296.0;
        let (k2, _) = plate_key(&[&b], [296.0, 0.0], 7);
        assert_eq!(k1, k2);
        // Moved on its plate, other settings, another mesh: another key.
        let mut c = a.clone();
        c.placement.position[1] += 1.0;
        assert_ne!(plate_key(&[&c], [0.0, 0.0], 7).0, k1);
        assert_ne!(plate_key(&[&a], [0.0, 0.0], 8).0, k1);
        let d = cube([50.0, 50.0]);
        assert_ne!(plate_key(&[&d], [0.0, 0.0], 7).0, k1, "a mesh of its own");
        // Its copy (same mesh, same place) is the same plate.
        assert_eq!(plate_key(&[&a.clone()], [0.0, 0.0], 7).0, k1);
    }

    #[test]
    fn plates_are_named_or_numbered() {
        assert_eq!(plate_label(&PlateInfo::default(), 2), "Plate 3");
        let named = PlateInfo { name: "Lid".into(), ..PlateInfo::default() };
        assert_eq!(plate_label(&named, 0), "Lid");
    }
}
