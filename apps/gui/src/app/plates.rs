//! Several build plates in one project (Bambu's `PartPlateList`; the
//! layout and membership are `nudl_model::plates`, Breadslicer's).
//!
//! An object belongs to the plate under its footprint's centre; one that
//! is on no plate, or hangs over its plate's edge or is too tall, is flagged
//! and never sliced. The active plate is the one shown, auto-sliced and
//! exported; "Slice all" slices the others in the background.
//!
//! Each plate's slice is kept under its content key ([`plate_key`]: its
//! objects, their place on the plate to the nanometre and the settings), so
//! editing one plate makes only that plate stale, undo brings a kept slice
//! back, a plate that did not change is never sliced again, and one that
//! only moved (another plate deleted before it) keeps its slice. An
//! object's mesh, painting, volumes and settings count by their content id
//! ([`ContentIds`]: a number per allocation, never reused), not by address.
//! A result holds the plate's own package (compressed, a few MB at most)
//! and what the UI shows; its toolpath preview lives on the GPU only while
//! it is shown or was shown last (`Renderer`'s preview cache) and is
//! rebuilt from the package's G-code when needed again.
//!
//! Membership (the plate of each object, whether it prints) is worked out
//! once per object change ([`Members`], checked against its bounds), not on
//! every question: a drag over 32 plates of 10 objects asked it thousands
//! of times per pointer move.

use std::cell::{Cell, RefCell};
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
use crate::{PlateAction, PlateRow, SceneRow};

/// A plate's content key (`None`: the plate prints nothing).
pub(super) type PlateKey = Option<u64>;

/// How many slices of plates that no longer look that way are kept (for
/// undo).
const KEEP_OLD: usize = 24;

/// An allocation, held without keeping its content alive.
type Held = Weak<dyn std::any::Any + Send + Sync>;

/// A number for each allocation an object shares by `Arc` (its mesh,
/// painting, volumes, settings): the same while it lives, never given
/// again. A slice kept for content that is gone can never be taken for new
/// content that happens to land at the same address.
#[derive(Default)]
pub(super) struct ContentIds {
    next: Cell<u64>,
    /// By address: the allocation (held, so the address stays its own
    /// while listed) and its number.
    ids: RefCell<HashMap<usize, (Held, u64)>>,
}

impl ContentIds {
    /// The number of `a`'s allocation.
    pub(super) fn of<T: std::any::Any + Send + Sync>(&self, a: &Arc<T>) -> u64 {
        let at = Arc::as_ptr(a).cast::<()>() as usize;
        let mut ids = self.ids.borrow_mut();
        // Listed and alive: it. (A dead entry still holds its address, so a
        // live `a` there is only possible once the entry is pruned.)
        if let Some((held, id)) = ids.get(&at)
            && held.strong_count() > 0
        {
            return *id;
        }
        let id = self.next.get() + 1;
        self.next.set(id);
        let held: Held = Arc::downgrade(a) as Held;
        ids.insert(at, (held, id));
        id
    }

    /// Forgets allocations nothing uses any more (their addresses free).
    pub(super) fn prune(&self) {
        self.ids.borrow_mut().retain(|_, (held, _)| held.strong_count() > 0);
    }
}

/// Where an object stands among the plates, for the bounds it had.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Member {
    min: [f64; 3],
    max: [f64; 3],
    /// How many plates there were.
    count: usize,
    plate: Option<usize>,
    printable: bool,
}

/// Each object's plate and whether it prints, kept until its bounds or the
/// plate count change, and the plates' layout until the machine changes.
#[derive(Default)]
pub(super) struct Members {
    /// The layout and the printable height.
    geometry: Cell<Option<(PlateLayout, f64)>>,
    entries: RefCell<Vec<Option<Member>>>,
}

impl Members {
    /// The machine changed: its bed and height are read again.
    pub(super) fn forget_machine(&self) {
        self.geometry.set(None);
        self.entries.borrow_mut().clear();
    }
}

/// A plate's slice, kept under its content key.
pub(super) struct PlateResult {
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
    /// The content ids keys are made of.
    pub(super) ids: ContentIds,
    /// Each object's plate.
    pub(super) members: Members,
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

/// What an orient or an arrange of the selection `selection` acts on, by
/// each object's plate (`members`): the selected objects not on a locked
/// plate, as Bambu's `OrientJob`/`ArrangeJob` skip those; `None` when every
/// selected object is on one (Bambu then warns and does nothing).
pub(super) fn unlocked_selection(selection: &[usize], members: &[Option<usize>], locked: &[bool]) -> Option<Vec<usize>> {
    let free: Vec<usize> = selection
        .iter()
        .copied()
        .filter(|&i| members.get(i).copied().flatten().is_none_or(|p| !locked.get(p).copied().unwrap_or(false)))
        .collect();
    (free.is_empty() == selection.is_empty()).then_some(free)
}

/// What "Select all" and "Delete all" take, by each object's plate
/// (`members`): the active plate's objects, as Bambu's act on the plate
/// shown, and with one plate those on no plate too (in object order).
pub(super) fn plate_scope(members: &[Option<usize>], active: usize, count: usize) -> Vec<usize> {
    members
        .iter()
        .enumerate()
        .filter(|(_, m)| match m {
            Some(p) => *p == active,
            None => count == 1,
        })
        .map(|(i, _)| i)
        .collect()
}

/// The plates "Export all" still has to ask for: every plate key with
/// neither a slice nor a failure (a plate edited while it waits has a new
/// key, which nothing else would ask for).
pub(super) fn export_wants(keys: &[PlateKey], results: &HashMap<u64, PlateResult>, failed: &HashMap<u64, String>) -> Vec<u64> {
    keys.iter().flatten().copied().filter(|k| !results.contains_key(k) && !failed.contains_key(k)).collect()
}

/// The active plate once plate `deleted` is gone, `left` plates on: the
/// same plate when it stays (one slot back when it was past the deleted
/// one), else the one now in the deleted one's slot (the last, at the end).
pub(super) fn active_after_delete(active: usize, deleted: usize, left: usize) -> usize {
    let active = if active > deleted { active - 1 } else { active };
    active.min(left.saturating_sub(1))
}

/// The active plate's package for export or sending: its plate's number,
/// name and the project's other plates (`names`) as they are now, written
/// over what its slice says (a plate renamed or moved since), as Bambu
/// exports plate n.
///
/// # Errors
///
/// When `bytes` is not a package `merge_packages` takes.
pub(super) fn plate_package(
    bytes: &[u8],
    info: &nudl_gcode::export::SliceInfo,
    names: &[String],
    active: usize,
) -> Result<Vec<u8>, String> {
    let plates: Vec<nudl_gcode::export::MergePlate<'_>> = names
        .iter()
        .enumerate()
        .map(|(i, name)| nudl_gcode::export::MergePlate {
            plate: i + 1,
            name,
            sliced: (i == active).then_some((bytes, info)),
        })
        .collect();
    nudl_gcode::export::merge_packages(&plates).map_err(|e| e.to_string())
}

/// `name` as part of a file name: what Windows, Android or a printer's SD
/// card refuse (`/ \ : * ? " < > |`, control characters) becomes `_`, no
/// dots or spaces at the ends, at most 80 characters; empty: "plate".
pub(super) fn file_safe(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .take(80)
        .collect();
    let s = s.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if s.is_empty() { "plate".to_owned() } else { s.to_owned() }
}

/// Each plate's label in file names: made safe ([`file_safe`]), and plates
/// whose labels match numbered on (`Lid`, `Lid (2)`), as the files would
/// otherwise overwrite each other.
pub(super) fn file_labels(list: &[PlateInfo]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(list.len());
    for (i, p) in list.iter().enumerate() {
        let base = file_safe(&plate_label(p, i));
        let taken = |s: &str, out: &[String]| out.iter().any(|o| o.eq_ignore_ascii_case(s));
        let mut name = base.clone();
        let mut n = 1;
        while taken(&name, &out) {
            n += 1;
            name = format!("{base} ({n})");
        }
        out.push(name);
    }
    out
}

/// The open sliced file's plates as the switcher and the lists show them.
pub(super) fn sliced_rows(st: &State) -> Vec<PlateRow> {
    st.sliced_plates
        .iter()
        .enumerate()
        .map(|(i, p)| PlateRow {
            number: i32::try_from(p.number).unwrap_or(0),
            name: p.name.clone().into(),
            label: if p.name.trim().is_empty() { fill(tr("Plate {}"), &[&p.number]).into() } else { p.name.clone().into() },
            active: i == st.sliced_active,
            status: if p.ok { Status::Ready as i32 } else { Status::NotOk as i32 },
            objects: 1,
            detail: format!("{} · {:.1} g", super::hms(p.time_s), p.grams).into(),
            locked: false,
            short: SharedString::new(),
        })
        .map(|mut r| {
            r.short = short_label(&r.label).into();
            r
        })
        .collect()
}

/// A plate's label for a title: at most 28 characters, the rest "…".
pub(super) fn short_label(label: &str) -> String {
    const MAX: usize = 28;
    if label.chars().count() <= MAX {
        return label.to_owned();
    }
    let mut s: String = label.chars().take(MAX - 1).collect();
    s.truncate(s.trim_end().len());
    s.push('…');
    s
}

/// Where the plates go when plate `from` moves to slot `to`: each plate's
/// new index (the ones between shift one slot).
pub(super) fn moved_order(count: usize, from: usize, to: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..count).collect();
    let p = order.remove(from);
    order.insert(to, p);
    // `order[k]` is the plate now at k; invert it.
    let mut new_of = vec![0; count];
    for (k, &p) in order.iter().enumerate() {
        new_of[p] = k;
    }
    new_of
}

/// The shown name of plate `i`: its own, else "Plate N".
pub(super) fn plate_label(info: &PlateInfo, i: usize) -> String {
    if info.name.trim().is_empty() { fill(tr("Plate {}"), &[&(i + 1)]) } else { info.name.clone() }
}

/// What plate `p`'s slice depends on: `settings` (the configuration and
/// filaments) and each of its printed objects, its mesh, painting, volumes,
/// settings, layer ranges and layer height profile (by content id) and its
/// place on the plate (its offset taken off, to the nanometre as it is
/// sliced: `plate_job::on_plate_one`), so a plate that moves to another
/// slot keeps its key.
/// The settings part of a plate's key with its G-code by layer (issue #48),
/// which the slice writes: unchanged for a plate without any, so their
/// slices keep their keys.
pub(super) fn with_codes(settings: u64, plate: Option<&PlateInfo>) -> u64 {
    match plate {
        Some(p) if !p.custom_gcodes.is_empty() => {
            let mut h = std::hash::DefaultHasher::new();
            settings.hash(&mut h);
            p.custom_gcodes.hash_into(&mut h);
            h.finish()
        }
        _ => settings,
    }
}

pub(super) fn plate_key(objects: &[&Object], offset: [f64; 2], settings: u64, ids: &ContentIds) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    settings.hash(&mut h);
    let nm = |v: f64| (v * 1e6).round() as i64;
    for o in objects {
        ids.of(&o.mesh).hash(&mut h);
        ids.of(&o.support_paint).hash(&mut h);
        ids.of(&o.fuzzy_paint).hash(&mut h);
        ids.of(&o.volumes).hash(&mut h);
        ids.of(&o.settings).hash(&mut h);
        ids.of(&o.layer_ranges).hash(&mut h);
        ids.of(&o.layer_height_profile).hash(&mut h);
        o.filaments.hash(&mut h);
        o.name.hash(&mut h);
        o.brim_ears.hash(&mut h);
        let p = &o.placement;
        for v in p.rotation.iter().flatten().chain(&p.scale) {
            v.to_bits().hash(&mut h);
        }
        nm(p.position[0] - offset[0]).hash(&mut h);
        nm(p.position[1] - offset[1]).hash(&mut h);
    }
    h.finish()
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
    /// The plates' layout and the printable height, read from the machine
    /// once.
    fn geometry(&self) -> (PlateLayout, f64) {
        if let Some(g) = self.plates.members.geometry.get() {
            return g;
        }
        let (lo, hi) = bed_rect_of(&self.profiles[0]);
        let g = (PlateLayout::new(lo, hi), self.profiles[0].f64_or("printable_height", 250.0));
        self.plates.members.geometry.set(Some(g));
        g
    }

    /// Where the plates lie: the printer's bed is plate 1.
    pub(super) fn layout(&self) -> PlateLayout {
        self.geometry().0
    }

    /// Object `i`'s plate (`None`: on none) and whether it prints there (on
    /// its plate, within it and not too tall); worked out again only when
    /// its bounds or the plate count changed.
    pub(super) fn member(&self, i: usize) -> (Option<usize>, bool) {
        let Some(w) = self.world.get(i) else { return (None, false) };
        let count = self.plates.count();
        let mut entries = self.plates.members.entries.borrow_mut();
        if entries.len() < self.world.len() {
            entries.resize(self.world.len(), None);
        }
        if let Some(m) = entries[i]
            && m.min == w.min
            && m.max == w.max
            && m.count == count
        {
            return (m.plate, m.printable);
        }
        let (layout, top) = self.geometry();
        let plate = layout.plate_of(count, w.min, w.max);
        let printable = plate.is_some_and(|p| layout.holds(p, w.min, w.max, top));
        entries[i] = Some(Member { min: w.min, max: w.max, count, plate, printable });
        (plate, printable)
    }

    /// The plate object `i` belongs to (`None`: on none).
    pub(super) fn plate_of(&self, i: usize) -> Option<usize> {
        self.member(i).0
    }

    /// Whether object `i` prints: on its plate, within it and not too tall.
    pub(super) fn printable(&self, i: usize) -> bool {
        self.member(i).1
    }

    /// Every object's plate, in object order.
    pub(super) fn members(&self) -> Vec<Option<usize>> {
        (0..self.objects.len()).map(|i| self.plate_of(i)).collect()
    }

    /// Each plate's objects (printable or not, in object order), and, with
    /// `printed`, only those that print.
    pub(super) fn by_plate(&self, printed: bool) -> Vec<Vec<usize>> {
        let mut on = vec![Vec::new(); self.plates.count()];
        for i in 0..self.objects.len() {
            if let (Some(p), ok) = self.member(i)
                && (ok || !printed)
                && let Some(list) = on.get_mut(p)
            {
                list.push(i);
            }
        }
        on
    }

    /// The objects of plate `p` (printable or not), in object order.
    pub(super) fn objects_on(&self, p: usize) -> Vec<usize> {
        (0..self.objects.len()).filter(|&i| self.plate_of(i) == Some(p)).collect()
    }

    /// The selection an orient or arrange acts on ([`unlocked_selection`]).
    pub(super) fn unlocked_selection(&self) -> Option<Vec<usize>> {
        let locked: Vec<bool> = self.plates.list.iter().map(|p| p.locked).collect();
        unlocked_selection(&self.selection, &self.members(), &locked)
    }

    /// What "Select all" and "Delete all" take ([`plate_scope`]).
    pub(super) fn plate_scope(&self) -> Vec<usize> {
        plate_scope(&self.members(), self.plates.active, self.plates.count())
    }

    /// The objects of plate `p` that print.
    pub(super) fn printed_on(&self, p: usize) -> Vec<usize> {
        (0..self.objects.len()).filter(|&i| self.member(i) == (Some(p), true)).collect()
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
        st.by_plate(true)
            .iter()
            .enumerate()
            .map(|(p, on)| {
                if on.is_empty() {
                    return None;
                }
                let objects: Vec<&Object> = on.iter().map(|&i| &st.objects[i]).collect();
                Some(plate_key(&objects, layout.offset(p), with_codes(settings, st.plates.list.get(p)), &st.plates.ids))
            })
            .collect()
    }

    /// Each plate's key without its G-code by layer: what its objects'
    /// slices depend on (`slicer::Job::slice_key`).
    pub(super) fn plate_slice_keys(&self) -> Vec<PlateKey> {
        let settings = self.settings_key();
        let st = self.st.borrow();
        let layout = st.layout();
        st.by_plate(true)
            .iter()
            .enumerate()
            .map(|(p, on)| {
                if on.is_empty() {
                    return None;
                }
                let objects: Vec<&Object> = on.iter().map(|&i| &st.objects[i]).collect();
                Some(plate_key(&objects, layout.offset(p), settings, &st.plates.ids))
            })
            .collect()
    }

    /// What every plate's slice depends on besides its objects: what the
    /// configuration and the filaments are made of (the profiles, the
    /// overrides, the slots, the plate type; `effective` and `multi_job`
    /// read nothing else; each plate's G-code by layer is in its key,
    /// [`with_codes`], not in its slice key; colouring by filament is a
    /// view, in neither).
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
        h.finish()
    }

    /// The active plate's key, if anything prints on it.
    pub(super) fn active_key(&self) -> Option<u64> {
        let settings = self.settings_key();
        let st = self.st.borrow();
        let p = st.plates.active;
        let on = st.printed_on(p);
        if on.is_empty() {
            return None;
        }
        let objects: Vec<&Object> = on.iter().map(|&i| &st.objects[i]).collect();
        Some(plate_key(&objects, st.layout().offset(p), with_codes(settings, st.plates.list.get(p)), &st.plates.ids))
    }

    /// Each plate's state, from its key.
    pub(super) fn plate_statuses(&self, keys: &[PlateKey]) -> Vec<Status> {
        let st = self.st.borrow();
        keys.iter()
            .map(|k| match k {
                None => Status::Empty,
                Some(key) => match st.plates.results.get(key) {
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
        let current: HashSet<u64> = self.plate_keys().into_iter().flatten().collect();
        let mut st = self.st.borrow_mut();
        st.plates.ids.prune();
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

    /// A plate's slice came in (a plate that changed meanwhile: its old
    /// look, kept for undo; its key can never be taken by other content).
    pub(super) fn keep_result(&self, out: Box<Exported>) {
        let key = out.key;
        {
            let mut st = self.st.borrow_mut();
            st.plates.requested.remove(&key);
            st.plates.failed.remove(&key);
            st.plates.results.insert(key, PlateResult { out, used: Instant::now() });
        }
        self.slicer.stored(key);
    }

    // ---------- Plate operations (each one undo step) ----------

    /// "+": a new empty plate after the last; it becomes the active one
    /// (Bambu's add plate), and the view shows it.
    pub(super) fn add_plate(self: &Rc<Self>) {
        if self.st.borrow().plates.count() >= MAX_PLATES {
            self.notify(crate::notices::Level::Warning, &fill(tr("A project has at most {} plates."), &[&MAX_PLATES]));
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
            st.plates.active = active_after_delete(st.plates.active, p, st.plates.list.len());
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

    /// A plate's action from its menu, the list's tools or the phone's sheet.
    pub(super) fn plate_act(self: &Rc<Self>, p: usize, action: PlateAction) {
        if p >= self.st.borrow().plates.count() || self.st.borrow().sliced.is_some() {
            return;
        }
        match action {
            PlateAction::Rename => {}
            PlateAction::Lock => self.toggle_lock(p),
            PlateAction::Arrange => {
                self.set_active_plate(p);
                self.select(None);
                self.arrange_all();
            }
            PlateAction::Orient => self.orient_plate(p),
            PlateAction::MoveLeft => self.move_plate(p, p.wrapping_sub(1)),
            PlateAction::MoveRight => self.move_plate(p, p + 1),
            PlateAction::Delete => self.delete_plate(p),
            // As Bambu's plate tools: the plate shown, then sliced,
            // exported (once sliced) or sent.
            PlateAction::Slice => {
                self.set_active_plate(p);
                self.slice_active();
            }
            PlateAction::Export => {
                self.set_active_plate(p);
                if self.active_result().is_some() {
                    self.export();
                } else {
                    self.st.borrow_mut().export_plate_pending = true;
                    self.slice_active();
                }
            }
            PlateAction::Send => {
                self.set_active_plate(p);
                self.ui.invoke_show_printer();
            }
        }
    }

    /// Locks or unlocks plate `p` (Bambu's lock: arrange and orient leave a
    /// locked plate alone). One undo step.
    pub(super) fn toggle_lock(self: &Rc<Self>, p: usize) {
        self.checkpoint();
        let locked = {
            let mut st = self.st.borrow_mut();
            let Some(info) = st.plates.list.get_mut(p) else { return };
            info.locked = !info.locked;
            info.locked
        };
        let text = if locked { tr("Plate {} locked: arrange and orient leave it alone") } else { tr("Plate {} unlocked") };
        self.ui.set_hint(fill(text, &[&(p + 1)]).into());
        self.clear_hint_later();
        self.refresh_scene();
    }

    /// Whether plate `p` is locked; says so when it is (an arrange or an
    /// orient of it does nothing).
    pub(super) fn refuse_locked(&self, p: usize) -> bool {
        let locked = self.st.borrow().plates.list.get(p).is_some_and(|i| i.locked);
        if locked {
            self.notify(crate::notices::Level::Info, &fill(tr("Plate {} is locked: unlock it to arrange or orient it."), &[&(p + 1)]));
        }
        locked
    }

    /// Moves plate `from` to slot `to` with its objects (Bambu's move
    /// plate); the plates between shift one slot. Their slices stay (a
    /// plate's key does not depend on its slot). One undo step.
    pub(super) fn move_plate(self: &Rc<Self>, from: usize, to: usize) {
        let count = self.st.borrow().plates.count();
        if from >= count || to >= count || from == to {
            return;
        }
        self.checkpoint();
        self.paint_leave();
        {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            let layout = st.layout();
            let new_of = moved_order(count, from, to);
            let members = st.members();
            for (i, m) in members.into_iter().enumerate() {
                let Some(q) = m else { continue };
                if new_of[q] == q {
                    continue;
                }
                let (a, b) = (layout.offset(q), layout.offset(new_of[q]));
                let o = &mut st.objects[i];
                o.placement.position[0] += b[0] - a[0];
                o.placement.position[1] += b[1] - a[1];
                st.world[i] = Arc::new(st.objects[i].world_mesh());
            }
            let info = st.plates.list.remove(from);
            st.plates.list.insert(to, info);
            st.plates.active = new_of[st.plates.active];
        }
        self.ui.set_hint(fill(tr("Plate {} is now plate {}"), &[&(from + 1), &(to + 1)]).into());
        self.clear_hint_later();
        self.plate_changed();
    }

    /// "Orient this plate": every object of plate `p` turned so its best
    /// side is down (Bambu's auto-orient of the current plate), on a thread;
    /// one undo step.
    pub(super) fn orient_plate(self: &Rc<Self>, p: usize) {
        if self.refuse_locked(p) || self.st.borrow().arranging || self.st.borrow().filling {
            return;
        }
        let on = self.st.borrow().objects_on(p);
        if on.is_empty() {
            return;
        }
        self.set_active_plate(p);
        let angle = self.effective().f64_or("support_threshold_angle", 30.0);
        let before = self.snapshot();
        let (objects, generation) = {
            let mut st = self.st.borrow_mut();
            st.arranging = true;
            st.arrange_run += 1;
            st.arrange_scope = Some(super::ArrangeScope::Orient);
            let objects: Vec<(usize, Object)> = on.iter().map(|&i| (i, st.objects[i].clone())).collect();
            (objects, (st.plate_gen, st.arrange_run, st.objects.len()))
        };
        self.ui.set_busy(true);
        let t = Instant::now();
        let run = generation.1;
        std::thread::spawn(move || {
            use rayon::prelude::*;
            // A panic turning one still answers: `arranging` set for good
            // blocks undo, arrange and pack.
            let mut answer = crate::guard::Answer::new(move || {
                let _ = slint::invoke_from_event_loop(move || super::with_app(|app| app.arrange_failed(run)));
            });
            let turned: Vec<(usize, nudl_model::Placement, Arc<nudl_model::WorldMesh>)> = objects
                .into_par_iter()
                .filter_map(|(i, mut o)| o.auto_orient(angle).then(|| (i, o.placement, Arc::new(o.world_mesh()))))
                .collect();
            answer.disarm();
            let _ = slint::invoke_from_event_loop(move || {
                super::with_app(|app| app.orient_plate_done(generation, before, &turned, t));
            });
        });
    }

    fn orient_plate_done(
        self: &Rc<Self>,
        generation: (u64, u64, usize),
        before: super::history::Snapshot,
        turned: &[(usize, nudl_model::Placement, Arc<nudl_model::WorldMesh>)],
        t: Instant,
    ) {
        {
            let mut st = self.st.borrow_mut();
            // A load took over (and said so): its arrange's result comes.
            if st.arrange_run != generation.1 {
                return;
            }
            st.arranging = false;
            st.arrange_scope = None;
        }
        let same = {
            let st = self.st.borrow();
            st.plate_gen == generation.0 && st.objects.len() == generation.2
        };
        eprintln!("[nudl-gui] orient plate: {} turned in {:.0} ms (background)", turned.len(), t.elapsed().as_secs_f64() * 1000.0);
        if !same {
            self.notify(crate::notices::Level::Info, tr("Not oriented: the plate changed meanwhile."));
            self.arrange_ended();
            return;
        }
        if turned.is_empty() {
            self.notify(crate::notices::Level::Info, tr("It was already in the best orientation."));
            self.arrange_ended();
            return;
        }
        {
            let mut st = self.st.borrow_mut();
            for (i, placement, world) in turned {
                st.objects[*i].placement = *placement;
                st.world[*i] = world.clone();
            }
        }
        self.record_step(before);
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
    /// Opens plate `p`'s menu at `(x, y)` in the 3D view (a right click on
    /// its floor).
    pub(super) fn show_plate_menu(&self, p: usize, x: f32, y: f32) {
        self.ui.set_view_menu_plate(i32::try_from(p).unwrap_or(-1));
        self.ui.set_view_menu_x(x);
        self.ui.set_view_menu_y(y);
        self.ui.set_view_menu_asked(self.ui.get_view_menu_asked().wrapping_add(1));
        eprintln!("[nudl-gui] view menu: plate {} at {x:.0}, {y:.0}", p + 1);
    }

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
            for key in keys.iter().flatten() {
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
                let result = keys.get(i).copied().flatten().and_then(|k| st.plates.results.get(&k));
                let label = plate_label(info, i);
                PlateRow {
                    number: i32::try_from(i + 1).unwrap_or(0),
                    name: info.name.clone().into(),
                    short: short_label(&label).into(),
                    label: label.into(),
                    locked: info.locked,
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
            let names: Vec<SharedString> = sliced_rows(&self.st.borrow()).into_iter().map(|r| r.label).collect();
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

    /// An orient or arrange of a selection leaves the objects on locked
    /// plates alone, and does nothing when all of them are (Bambu's).
    #[test]
    fn locked_plates_keep_their_selected_objects() {
        // Objects 0, 1 on plate 1 (locked), 2 on plate 2, 3 on no plate.
        let members = [Some(0), Some(0), Some(1), None];
        let locked = [true, false];
        assert_eq!(unlocked_selection(&[0, 2, 3], &members, &locked), Some(vec![2, 3]));
        assert_eq!(unlocked_selection(&[0, 1], &members, &locked), None);
        assert_eq!(unlocked_selection(&[], &members, &locked), Some(Vec::new()));
        assert_eq!(unlocked_selection(&[0, 1], &members, &[false, false]), Some(vec![0, 1]));
    }

    #[test]
    fn the_key_follows_the_plate_not_where_it_lies() {
        let ids = ContentIds::default();
        let a = cube([50.0, 50.0]);
        let k1 = plate_key(&[&a], [0.0, 0.0], 7, &ids);
        // The same object on plate 2, at the same place on it.
        let mut b = a.clone();
        b.placement.position[0] += 296.0;
        assert_eq!(plate_key(&[&b], [296.0, 0.0], 7, &ids), k1);
        // Moved on its plate, other settings, another mesh: another key.
        let mut c = a.clone();
        c.placement.position[1] += 1.0;
        assert_ne!(plate_key(&[&c], [0.0, 0.0], 7, &ids), k1);
        assert_ne!(plate_key(&[&a], [0.0, 0.0], 8, &ids), k1);
        let d = cube([50.0, 50.0]);
        assert_ne!(plate_key(&[&d], [0.0, 0.0], 7, &ids), k1, "a mesh of its own");
        // Its copy (same mesh, same place) is the same plate.
        assert_eq!(plate_key(&[&a.clone()], [0.0, 0.0], 7, &ids), k1);
    }

    /// Deleting a plate moves the plates after it one slot back: their
    /// objects move by the difference of two offsets, which floating point
    /// does not always undo exactly. The key, to the nanometre as the slice,
    /// stays: the plate keeps its slice.
    #[test]
    fn a_plate_moved_to_another_slot_keeps_its_key() {
        let ids = ContentIds::default();
        let layout = PlateLayout::new([0.0, 0.0], [256.0, 256.0]);
        let mut differs = 0;
        for k in 0..200 {
            let d = [0.1 + 0.37 * f64::from(k), 13.3 - 0.11 * f64::from(k)];
            let (from, to) = (5 + k as usize % 7, 4 + k as usize % 7);
            let c = layout.centre(from);
            let a = cube([c[0] + d[0], c[1] + d[1]]);
            let mut b = a.clone();
            let (o1, o2) = (layout.offset(from), layout.offset(to));
            b.placement.position[0] += o2[0] - o1[0];
            b.placement.position[1] += o2[1] - o1[1];
            if (a.placement.position[0] - o1[0]).to_bits() != (b.placement.position[0] - o2[0]).to_bits()
                || (a.placement.position[1] - o1[1]).to_bits() != (b.placement.position[1] - o2[1]).to_bits()
            {
                differs += 1;
            }
            assert_eq!(plate_key(&[&a], o1, 7, &ids), plate_key(&[&b], o2, 7, &ids), "plate {} to {}, {d:?}", from + 1, to + 1);
        }
        assert!(differs > 0, "no case where the move is not exact in floating point");
    }

    /// A slice kept for content that is gone (a result that came in after
    /// its plate changed) is never taken for new content at the same
    /// address.
    #[test]
    fn new_content_where_old_content_was_is_another_key() {
        let ids = ContentIds::default();
        let a = cube([50.0, 50.0]);
        let old = plate_key(&[&a], [0.0, 0.0], 7, &ids);
        let at = Arc::as_ptr(&a.mesh) as usize;
        drop(a);
        ids.prune();
        // New meshes until one lands where the old one was.
        let mut reused = false;
        let mut kept = Vec::new();
        let mut b = cube([50.0, 50.0]);
        for _ in 0..256 {
            if Arc::as_ptr(&b.mesh) as usize == at {
                reused = true;
                break;
            }
            kept.push(b);
            b = cube([50.0, 50.0]);
        }
        assert_ne!(plate_key(&[&b], [0.0, 0.0], 7, &ids), old, "reused address: {reused}");
        // A live allocation keeps its number.
        assert_eq!(ids.of(&b.mesh), ids.of(&b.mesh));
    }

    /// With plates 1-3 and plate 3 active, deleting plate 1 leaves plate 3
    /// active (now the second); deleting the active plate shows the one
    /// that took its slot, or the last.
    #[test]
    fn the_active_plate_stays_when_another_goes() {
        assert_eq!(active_after_delete(2, 0, 2), 1);
        assert_eq!(active_after_delete(2, 1, 2), 1);
        assert_eq!(active_after_delete(0, 2, 2), 0);
        assert_eq!(active_after_delete(1, 1, 2), 1, "the next plate takes its slot");
        assert_eq!(active_after_delete(2, 2, 2), 1, "the last went: the new last");
        assert_eq!(active_after_delete(0, 0, 1), 0);
    }

    /// A plate's slice written as "Old", plate 3: exported after it was
    /// renamed (and moved to slot 2, a plate before it deleted), the package
    /// says what the project says now, its one plate or several.
    #[test]
    fn an_export_says_the_plates_names_now() {
        use std::io::Read as _;
        let config = nudl_profile::bundled::a1_standard_pla().unwrap().merged();
        let info = nudl_gcode::export::SliceInfo {
            prediction_s: 60.0,
            weight_g: 1.0,
            filament_used_m: 0.3,
            object_name: "cube".into(),
            first_layer_bbox: [0.0; 4],
            first_layer_area: 1.0,
            layer_height: 0.2,
            curr_bed_type: "Textured PEI Plate".into(),
            filaments: Vec::new(),
            layer_filaments: Vec::new(),
            layer_count: 1,
            objects: Vec::new(),
        };
        let png = [0x89, b'P', b'N', b'G'];
        let sliced = nudl_gcode::export::gcode_3mf_bytes(&nudl_gcode::export::PackageInput {
            plate: 3,
            plate_name: "Old",
            gcode: b"G28\n",
            thumbnail_png: &png,
            thumbnail_no_light_png: &png,
            thumbnail_small_png: &png,
            top_png: &[],
            pick_png: &[],
            config: &config,
            info: &info,
        })
        .unwrap();
        let read = |bytes: &[u8], name: &str| {
            let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
            let mut s = String::new();
            z.by_name(name).unwrap_or_else(|e| panic!("{name}: {e}")).read_to_string(&mut s).unwrap();
            s
        };
        let one = plate_package(&sliced, &info, &["New".to_owned()], 0).unwrap();
        let ms = read(&one, "Metadata/model_settings.config");
        assert!(ms.contains(r#"<metadata key="plater_name" value="New"/>"#) && !ms.contains("Old"), "{ms}");
        assert_eq!(read(&one, "Metadata/plate_1.gcode"), "G28\n");
        let two = plate_package(&sliced, &info, &["A".to_owned(), "New".to_owned()], 1).unwrap();
        let ms = read(&two, "Metadata/model_settings.config");
        assert!(ms.contains(r#"<metadata key="plater_id" value="2"/>
    <metadata key="plater_name" value="New"/>"#), "{ms}");
        assert_eq!(read(&two, "Metadata/plate_2.gcode"), "G28\n");
    }

    #[test]
    fn plate_names_make_safe_and_distinct_file_names() {
        let named = |n: &str| PlateInfo { name: n.into(), ..PlateInfo::default() };
        assert_eq!(file_safe("Lid / top: v2?"), "Lid _ top_ v2_");
        assert_eq!(file_safe(" ..A<b>.. "), "A_b_");
        assert_eq!(file_safe("..."), "plate");
        assert_eq!(file_safe(&"x".repeat(300)).len(), 80);
        let list = [named("Lid"), named("lid"), named("Lid (2)"), PlateInfo::default(), named("a|b"), named("a:b")];
        assert_eq!(file_labels(&list), ["Lid", "lid (2)", "Lid (2) (2)", "Plate 4", "a_b", "a_b (2)"]);
    }

    #[test]
    fn a_moved_plate_takes_its_slot_and_the_others_shift() {
        // Plate 1 to slot 3: plates 2 and 3 move back one.
        assert_eq!(moved_order(4, 0, 2), vec![2, 0, 1, 3]);
        // Plate 4 to slot 2.
        assert_eq!(moved_order(4, 3, 1), vec![0, 2, 3, 1]);
        assert_eq!(moved_order(3, 1, 1), vec![0, 1, 2]);
        assert_eq!(short_label("Lid"), "Lid");
        let long = short_label("Plate with a rather long descriptive name number 16");
        assert_eq!(long.chars().count(), 28);
        assert!(long.ends_with('…'));
    }

    /// Ctrl+A and "Delete all" take the plate shown's objects, not every
    /// plate's (Bambu's); with one plate the stray ones too.
    #[test]
    fn select_all_and_delete_all_take_the_plate_shown() {
        let members = [Some(0), Some(1), None, Some(1), Some(2)];
        assert_eq!(plate_scope(&members, 1, 3), vec![1, 3]);
        assert_eq!(plate_scope(&members, 0, 3), vec![0]);
        assert_eq!(plate_scope(&[Some(0), None, Some(0)], 0, 1), vec![0, 1, 2]);
    }

    /// "Export all" waits for plate 2; plate 3 is edited meanwhile (a new
    /// key): it is asked for too, so the export does not wait forever.
    #[test]
    fn export_all_asks_for_a_plate_edited_while_it_waits() {
        let results: HashMap<u64, PlateResult> = HashMap::new();
        let mut failed = HashMap::new();
        failed.insert(5, "no".to_owned());
        let keys: Vec<PlateKey> = vec![Some(1), None, Some(9), Some(5)];
        assert_eq!(export_wants(&keys, &results, &failed), vec![1, 9]);
    }

    #[test]
    fn plates_are_named_or_numbered() {
        assert_eq!(plate_label(&PlateInfo::default(), 2), "Plate 3");
        let named = PlateInfo { name: "Lid".into(), ..PlateInfo::default() };
        assert_eq!(plate_label(&named, 0), "Lid");
    }
}
