//! "All plates" in the Toolpaths view: every plate's toolpaths at once, each
//! on its own plate of the layout, as the Model view shows every plate.
//! Bambu Studio's Preview shows one plate's G-code at a time (the plate
//! picked, even after "Slice all"); this is nudl's own.
//!
//! - Every plate with something to print is asked for (the slicer's usual
//!   queue: the active plate first, the others in the background), each job
//!   building its preview; a plate sliced earlier without one gets it back
//!   from its package's G-code. A plate slicing, failed, or still loading
//!   shows that on its label, never paths of another key.
//! - The layer slider goes by height: its steps are every height some plate
//!   prints at ([`heights`]), and each plate shows its own layers within the
//!   chosen range ([`layers_in`]). The range is kept as heights, so it stays
//!   put while plates come in, and carries over to one plate's layers and
//!   back.
//! - The previews already on the GPU are drawn where they are
//!   (`Renderer::set_all`); what all of them may take is capped
//!   (`render::SHOWN_BUDGET`): a plate past it says so instead.
//! - The result card shows the totals, each plate's line and the verdict
//!   over every plate; "Export all plates" exports them all, "Send" sends
//!   the active plate (amber, named on the button). A click on a plate makes
//!   it the active one.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use slint::{ModelRc, SharedString, VecModel};

use super::plates::{PlateKey, Status};
use super::{App, State, hms, with_app};
use crate::i18n::{fill, tr};
use crate::render::ShownPaths;

/// Two heights closer than this are one step of the slider, mm (heights are
/// written with 2-3 decimals; floating point noise is far below).
const SAME_Z: f64 = 1e-4;

/// Every height some plate prints at, low to high, each once: the slider's
/// steps.
pub(super) fn heights<'a>(plates: impl IntoIterator<Item = &'a [f64]>) -> Vec<f64> {
    let mut all: Vec<f64> = plates.into_iter().flatten().copied().filter(|z| z.is_finite()).collect();
    all.sort_by(f64::total_cmp);
    all.dedup_by(|a, b| (*a - *b).abs() < SAME_Z);
    all
}

/// A plate's layers (inclusive) within heights `lo`..`hi`, mm; `None` when
/// none of them is (the range is under its first layer or over its last).
/// `layer_z` goes up.
pub(super) fn layers_in(layer_z: &[f64], lo: f64, hi: f64) -> Option<(usize, usize)> {
    let a = layer_z.partition_point(|&z| z < lo - SAME_Z);
    let b = layer_z.partition_point(|&z| z <= hi + SAME_Z);
    (a < b).then(|| (a, b - 1))
}

/// The step of `steps` (heights going up) at height `z`: the last one not
/// above it (the first when all are); infinite is the last.
pub(super) fn step_at(steps: &[f64], z: f64) -> usize {
    steps.partition_point(|&s| s <= z + SAME_Z).saturating_sub(1)
}

/// The chosen range as heights from the slider's steps: the top step is
/// "everything" and the bottom one "from the start", so plates taller or
/// starting lower than those seen so far show whole.
pub(super) fn range_of(steps: &[f64], lo: usize, hi: usize) -> (f64, f64) {
    let last = steps.len().saturating_sub(1);
    let lo_z = if lo == 0 { f64::NEG_INFINITY } else { steps.get(lo).copied().unwrap_or(f64::NEG_INFINITY) };
    let hi_z = if hi >= last { f64::INFINITY } else { steps.get(hi).copied().unwrap_or(f64::INFINITY) };
    (lo_z, hi_z)
}

/// The slider's indices for heights `lo`..`hi` on `steps`.
pub(super) fn indices_of(steps: &[f64], (lo, hi): (f64, f64)) -> (usize, usize) {
    let last = steps.len().saturating_sub(1);
    let hi_i = if hi.is_infinite() { last } else { step_at(steps, hi) };
    let lo_i = if lo == f64::NEG_INFINITY { 0 } else { steps.partition_point(|&s| s < lo - SAME_Z).min(last) };
    (lo_i.min(hi_i), hi_i)
}

/// The plates "All plates" still has to ask for: every plate's current key
/// with neither a slice nor a failure (`done`), and whether any of them was
/// not asked for yet (`requested`). A plate edited has a new key: asked
/// again; its old slice and preview stay under the old key, never shown.
pub(super) fn to_ask(keys: &[PlateKey], done: impl Fn(u64) -> bool, requested: &HashSet<u64>) -> (Vec<u64>, bool) {
    let ask: Vec<u64> = keys.iter().flatten().copied().filter(|k| !done(*k)).collect();
    let new = ask.iter().any(|k| !requested.contains(k));
    (ask, new)
}

/// What a plate shows in "All plates".
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Shown {
    /// Nothing prints on it.
    Empty,
    /// Waiting for its slice, or slicing.
    Slicing,
    Failed,
    /// Sliced; its preview is being read back from its G-code.
    Loading,
    /// Not shown: all plates together would take too much GPU memory.
    TooBig,
    /// Its layers `lo`..`hi` of `0..=last`.
    Layers { lo: usize, hi: usize, last: usize },
    /// The range is under its first layer (at this height).
    Starts(f64),
    /// The range is over its last layer (at this height).
    Ends(f64),
}

/// A plate's state in "All plates": its key, its status, whether its preview
/// is on the GPU (with its layers' heights) or too big to add, and the range
/// chosen.
pub(super) fn shown(key: PlateKey, status: Status, preview: Option<&[f64]>, too_big: bool, (lo, hi): (f64, f64)) -> Shown {
    if key.is_none() || status == Status::Empty {
        return Shown::Empty;
    }
    if status == Status::Failed {
        return Shown::Failed;
    }
    // A preview on the GPU is this key's (they are kept by key): shown,
    // even while its package is still being written.
    if let Some(z) = preview.filter(|z| !z.is_empty()) {
        return match layers_in(z, lo, hi) {
            Some((a, b)) => Shown::Layers { lo: a, hi: b, last: z.len() - 1 },
            None if z[0] > hi => Shown::Starts(z[0]),
            None => Shown::Ends(z[z.len() - 1]),
        };
    }
    match status {
        _ if too_big => Shown::TooBig,
        Status::Ready | Status::NotOk => Shown::Loading,
        _ => Shown::Slicing,
    }
}

impl Shown {
    /// The plate label's note and its kind (0 plain, 1 under way, 2 wrong).
    fn note(self) -> (String, i32) {
        match self {
            Shown::Empty => (String::new(), 0),
            Shown::Slicing => (tr("Slicing…").to_owned(), 1),
            Shown::Failed => (tr("Could not slice").to_owned(), 2),
            Shown::Loading => (tr("Loading…").to_owned(), 1),
            Shown::TooBig => (tr("Not shown: too many toolpaths at once").to_owned(), 2),
            Shown::Layers { lo: 0, hi, last } => (format!("{hi}/{last}"), 0),
            Shown::Layers { lo, hi, last } => (format!("{lo}–{hi}/{last}"), 0),
            Shown::Starts(z) => (fill(tr("Starts at {} mm"), &[&format!("{z:.2}")]), 0),
            Shown::Ends(z) => (fill(tr("Ends at {} mm"), &[&format!("{z:.2}")]), 0),
        }
    }
}

/// Every plate's result together, for the result card.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Totals {
    pub(super) time_s: f64,
    pub(super) grams: f64,
    /// Plates sliced, and plates with something to print.
    pub(super) sliced: usize,
    pub(super) printing: usize,
    pub(super) slicing: usize,
    /// The first plate (0-based) the check says not to print, and why.
    pub(super) not_ok: Option<(usize, String)>,
    /// The first plate that could not be sliced, and why.
    pub(super) failed: Option<(usize, String)>,
}

/// Sums each plate's slice: `(status, time, grams, finding)` per plate, the
/// failures' reasons by plate.
pub(super) fn totals(plates: &[(Status, f64, f64, String)], failed: &HashMap<usize, String>) -> Totals {
    let mut t = Totals::default();
    for (p, (status, time, grams, finding)) in plates.iter().enumerate() {
        match status {
            Status::Empty => continue,
            Status::Ready | Status::NotOk => {
                t.sliced += 1;
                t.time_s += time;
                t.grams += grams;
                if *status == Status::NotOk && t.not_ok.is_none() {
                    t.not_ok = Some((p, finding.clone()));
                }
            }
            Status::Failed => {
                if t.failed.is_none() {
                    t.failed = Some((p, failed.get(&p).cloned().unwrap_or_default()));
                }
            }
            Status::Slicing | Status::Stale => t.slicing += 1,
        }
        t.printing += 1;
    }
    t
}

impl Totals {
    /// The verdict over every plate: `None` while plates are still slicing
    /// and none is wrong; else whether all may print and why not.
    fn verdict(&self) -> Option<(bool, String)> {
        let plate = |p: usize| fill(tr("Plate {}"), &[&(p + 1)]);
        if let Some((p, why)) = &self.failed {
            let head = fill(tr("{} could not be sliced"), &[&plate(*p)]);
            return Some((false, if why.is_empty() { head } else { format!("{head}: {why}") }));
        }
        if let Some((p, finding)) = &self.not_ok {
            return Some((false, if finding.is_empty() { plate(*p) } else { format!("{}: {finding}", plate(*p)) }));
        }
        (self.sliced == self.printing && self.printing > 0).then(|| (true, fill(tr("all {} plates"), &[&self.printing])))
    }
}

/// The preview of `key` read back from its package, for "All plates".
struct Rebuilt {
    key: u64,
    preview: Option<crate::sliced::PlatePreview>,
    ms: f64,
}

impl App {
    /// "All plates" is on: the Toolpaths view, the switch on, several
    /// plates of a project (a sliced file shows its plates one at a time).
    pub(super) fn all_on(&self) -> bool {
        self.ui.get_show_paths() && self.ui.get_all_plates() && self.st.borrow().sliced.is_none() && self.st.borrow().plates.count() > 1
    }

    /// The switch between "This plate" and "All plates" (remembered).
    pub(super) fn all_plates_picked(self: &Rc<Self>, on: bool) {
        self.st.borrow_mut().saved.all_plates = on;
        self.ui.set_all_plates(on);
        self.persist();
        if self.ui.get_show_paths() {
            self.frame_plates(on);
        }
        self.all_paths_refresh();
        self.request_render();
    }

    /// The plates' layers' heights known: a preview's own, else its slice's.
    fn plate_z(st: &State, key: u64) -> Option<&[f64]> {
        st.all.preview_z
            .get(&key)
            .map(Vec::as_slice)
            .or_else(|| st.plates.results.get(&key).map(|r| r.out.layer_z.as_slice()))
    }

    /// Brings "All plates" up to date (or leaves it): asks for the plates
    /// not sliced yet, reads back the previews not on the GPU, then the
    /// slider, the labels and the result card.
    pub(super) fn all_paths_refresh(self: &Rc<Self>) {
        let on = self.all_on();
        let was = std::mem::replace(&mut self.st.borrow_mut().all.on, on);
        if !on {
            if was {
                self.all_paths_left();
            }
            return;
        }
        if !was {
            // From one plate's layers to heights.
            let st = self.st.borrow();
            let n = st.layer_z.len();
            let (lo, hi) = (usize::try_from(self.ui.get_layer_lo()).unwrap_or(0), usize::try_from(self.ui.get_layer_hi()).unwrap_or(0));
            let range = if n == 0 { (f64::NEG_INFINITY, f64::INFINITY) } else { range_of(&st.layer_z, lo.min(n - 1), hi.min(n - 1)) };
            drop(st);
            self.st.borrow_mut().all.range = range;
        }
        let keys = self.plate_keys();
        // Every plate with something to print, sliced: those not asked yet.
        let wanted = {
            let mut st = self.st.borrow_mut();
            let (ask, new) = {
                let p = &st.plates;
                to_ask(&keys, |k| p.results.contains_key(&k) || p.failed.contains_key(&k), &p.requested)
            };
            st.plates.requested.extend(ask);
            new
        };
        if wanted {
            // After the usual pause: an edit's own slice asks for them too.
            self.schedule_slice();
        }
        self.all_rebuild_missing(&keys);
        self.all_paths_update(&keys);
    }

    /// Left "All plates": the active plate's layers again, at the heights
    /// chosen.
    fn all_paths_left(self: &Rc<Self>) {
        let key = self.active_key();
        let range = self.st.borrow().all.range;
        let shown = key.is_some_and(|k| {
            let offset = {
                let st = self.st.borrow();
                st.layout().offset(st.plates.active)
            };
            let mut r = self.renderer.borrow_mut();
            r.set_paths_offset(offset);
            r.show_paths(k)
        });
        let n = if shown { self.st.borrow().layer_z.len() } else { 0 };
        let count = i32::try_from(n).unwrap_or(0);
        self.ui.set_layer_count(count);
        if n > 0 {
            let (lo, hi) = indices_of(&self.st.borrow().layer_z, range);
            self.ui.set_layer_lo(i32::try_from(lo).unwrap_or(0));
            self.ui.set_layer_hi(i32::try_from(hi).unwrap_or(0));
        }
        self.ui.set_height_labels(ModelRc::default());
        // The other plates' previews stay within the budget only.
        self.renderer.borrow_mut().set_pinned(Vec::new());
        self.update_layer_label();
        self.request_render();
    }

    /// Plates sliced whose preview is not on the GPU: read back from their
    /// packages' G-code, off the UI thread (several at once).
    fn all_rebuild_missing(&self, keys: &[PlateKey]) {
        let jobs: Vec<(u64, Arc<Vec<u8>>, usize)> = {
            let mut st = self.st.borrow_mut();
            let renderer = self.renderer.borrow();
            let current: HashSet<u64> = keys.iter().flatten().copied().collect();
            st.all.rebuilding.retain(|k| current.contains(k));
            let mut jobs = Vec::new();
            for k in &current {
                if renderer.has_paths(*k) || st.all.rebuilding.contains(k) || st.all.too_big.contains_key(k) {
                    continue;
                }
                let Some(r) = st.plates.results.get(k) else { continue };
                if !r.out.package.starts_with(b"PK") {
                    continue;
                }
                jobs.push((*k, r.out.package.clone(), r.out.plate));
            }
            for j in &jobs {
                st.all.rebuilding.insert(j.0);
            }
            jobs
        };
        if jobs.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            use rayon::prelude::*;
            jobs.into_par_iter().for_each(|(key, package, plate)| {
                let t = Instant::now();
                let preview = crate::sliced::plate_preview(&package, plate + 1);
                let done = Rebuilt { key, preview, ms: t.elapsed().as_secs_f64() * 1000.0 };
                let _ = slint::invoke_from_event_loop(move || with_app(|app| app.all_rebuilt(done)));
            });
        });
    }

    fn all_rebuilt(self: &Rc<Self>, done: Rebuilt) {
        self.st.borrow_mut().all.rebuilding.remove(&done.key);
        let Some(p) = done.preview else { return };
        if !self.all_on() || !self.plate_keys().contains(&Some(done.key)) {
            return;
        }
        if self.all_upload(done.key, &p.vertices, &p.indices, &p.layer_starts, p.layer_z) {
            eprintln!("[nudl-gui] all plates: a plate's preview read back from its G-code in {:.0} ms", done.ms);
        }
        let keys = self.plate_keys();
        self.all_paths_update(&keys);
        self.shot_all_done();
    }

    /// A plate's preview came from the slicer while it is not the active
    /// one: kept for "All plates" (dropped otherwise: one plate is shown).
    pub(super) fn all_preview_came(self: &Rc<Self>, p: &crate::slicer::Preview) {
        if !self.all_on() || !self.plate_keys().contains(&Some(p.key)) {
            return;
        }
        let t = Instant::now();
        if self.all_upload(p.key, &p.vertices, &p.indices, &p.layer_starts, p.layer_z.clone()) {
            let (n, bytes) = self.renderer.borrow().preview_memory();
            eprintln!(
                "[nudl-gui] all plates: a plate's preview in {:.0} ms from its change (upload {:.0} ms; {n} preview(s) on the GPU, {:.0} MB)",
                p.changed_at.elapsed().as_secs_f64() * 1000.0,
                t.elapsed().as_secs_f64() * 1000.0,
                bytes as f64 / 1e6
            );
        }
        let keys = self.plate_keys();
        self.all_paths_update(&keys);
        self.shot_all_done();
    }

    /// Uploads a plate's preview when every plate's together stays under
    /// the budget; else marks it too big. Returns whether it is on the GPU.
    fn all_upload(&self, key: u64, vertices: &[crate::render::Vertex], indices: &[u32], starts: &[u32], layer_z: Vec<f64>) -> bool {
        let bytes = (size_of_val(vertices) + size_of_val(indices)) as u64;
        let current: Vec<u64> = self.plate_keys().into_iter().flatten().collect();
        // Every plate's stays on the GPU while all are shown, drawn or not.
        self.renderer.borrow_mut().set_pinned(current.clone());
        let shown: Vec<u64> = current.into_iter().filter(|k| *k != key).collect();
        if !self.renderer.borrow().fits_shown(&shown, bytes) {
            self.st.borrow_mut().all.too_big.insert(key, bytes);
            eprintln!("[nudl-gui] all plates: a plate's preview of {:.0} MB left out (over the budget for all plates at once)", bytes as f64 / 1e6);
            return false;
        }
        let kept = self.renderer.borrow_mut().add_paths(key, vertices, indices, starts);
        if kept {
            self.st.borrow_mut().all.preview_z.insert(key, layer_z);
        }
        kept
    }

    /// The slider (by height), the labels and the result card, from what is
    /// on the GPU now.
    fn all_paths_update(&self, keys: &[PlateKey]) {
        let statuses = self.plate_statuses(keys);
        let current: HashSet<u64> = keys.iter().flatten().copied().collect();
        {
            let mut st = self.st.borrow_mut();
            st.all.preview_z.retain(|k, _| current.contains(k));
            st.all.too_big.retain(|k, _| current.contains(k));
            keys.clone_into(&mut st.all.keys);
        }
        self.renderer.borrow_mut().set_pinned(current.iter().copied().collect());
        // A plate left out for the budget comes back once there is room.
        let retry: Vec<u64> = {
            let st = self.st.borrow();
            let r = self.renderer.borrow();
            let on: Vec<u64> = current.iter().copied().filter(|k| r.has_paths(*k)).collect();
            st.all.too_big.iter().filter(|(_, b)| r.fits_shown(&on, **b)).map(|(k, _)| *k).collect()
        };
        if !retry.is_empty() {
            let mut st = self.st.borrow_mut();
            for k in &retry {
                st.all.too_big.remove(k);
            }
            drop(st);
            self.all_rebuild_missing(keys);
        }
        // The steps: every height of the plates drawn.
        let steps = {
            let st = self.st.borrow();
            let r = self.renderer.borrow();
            heights(current.iter().filter(|k| r.has_paths(**k)).filter_map(|k| Self::plate_z(&st, *k)))
        };
        let range = self.st.borrow().all.range;
        let (lo, hi) = indices_of(&steps, range);
        let changed = self.st.borrow().all.steps != steps;
        if changed {
            let labels: Vec<SharedString> = steps.iter().map(|z| format!("{z:.2}").into()).collect();
            self.ui.set_height_labels(ModelRc::new(VecModel::from(labels)));
            self.ui.set_layer_count(i32::try_from(steps.len()).unwrap_or(0));
            self.st.borrow_mut().all.steps = steps;
        }
        self.ui.set_layer_lo(i32::try_from(lo).unwrap_or(0));
        self.ui.set_layer_hi(i32::try_from(hi).unwrap_or(0));
        self.all_notes(keys, &statuses);
        self.all_results(keys, &statuses);
        self.update_layer_label();
        self.request_render();
    }

    /// The slider moved in "All plates": the range is kept as heights.
    pub(super) fn all_layers_moved(&self) {
        let (lo, hi) = (usize::try_from(self.ui.get_layer_lo()).unwrap_or(0), usize::try_from(self.ui.get_layer_hi()).unwrap_or(0));
        let range = range_of(&self.st.borrow().all.steps, lo, hi);
        self.st.borrow_mut().all.range = range;
        let keys = self.plate_keys();
        let statuses = self.plate_statuses(&keys);
        self.all_notes(&keys, &statuses);
    }

    /// Each plate's state on its label in the view.
    fn all_notes(&self, keys: &[PlateKey], statuses: &[Status]) {
        let notes: Vec<(String, i32)> = {
            let st = self.st.borrow();
            let r = self.renderer.borrow();
            keys.iter()
                .enumerate()
                .map(|(p, k)| {
                    let preview = k.filter(|k| r.has_paths(*k)).and_then(|k| Self::plate_z(&st, k));
                    let too_big = k.is_some_and(|k| st.all.too_big.contains_key(&k));
                    shown(*k, statuses.get(p).copied().unwrap_or(Status::Empty), preview, too_big, st.all.range).note()
                })
                .collect()
        };
        self.st.borrow_mut().all.notes = notes;
        self.update_overlays();
    }

    /// The result card over every plate.
    fn all_results(&self, keys: &[PlateKey], statuses: &[Status]) {
        let t = {
            let st = self.st.borrow();
            let plates: Vec<(Status, f64, f64, String)> = keys
                .iter()
                .enumerate()
                .map(|(p, k)| {
                    let status = statuses.get(p).copied().unwrap_or(Status::Empty);
                    match k.and_then(|k| st.plates.results.get(&k)) {
                        Some(r) => (status, r.out.time_s, r.out.grams, r.out.finding.clone()),
                        None => (status, 0.0, 0.0, String::new()),
                    }
                })
                .collect();
            let failed: HashMap<usize, String> = keys
                .iter()
                .enumerate()
                .filter_map(|(p, k)| Some((p, st.plates.failed.get(&(*k)?)?.clone())))
                .collect();
            totals(&plates, &failed)
        };
        self.ui.set_all_time_text(if t.sliced > 0 { hms(t.time_s).into() } else { SharedString::new() });
        self.ui.set_all_weight_text(if t.sliced > 0 { format!("{:.1} g", t.grams).into() } else { SharedString::new() });
        self.ui.set_all_count_text(format!("{}/{}", t.sliced, t.printing).into());
        self.ui.set_all_busy(t.slicing > 0);
        self.ui.set_all_progress(if t.printing > 0 { t.sliced as f32 / t.printing as f32 } else { 0.0 });
        match t.verdict() {
            Some((ok, why)) => {
                self.ui.set_all_has_verdict(true);
                self.ui.set_all_verdict_ok(ok);
                self.ui.set_all_verdict_detail(why.into());
            }
            None => self.ui.set_all_has_verdict(false),
        }
    }

    /// The toolpaths of every plate to draw this frame, with the layers each
    /// shows (`None`: one plate's).
    pub(super) fn all_shown(&self) -> Option<Vec<ShownPaths>> {
        if !self.all_on() {
            return None;
        }
        // The keys as of the last refresh (every edit refreshes): hashing
        // every plate's objects and settings each frame would cost more than
        // drawing them.
        let st = self.st.borrow();
        let keys = &st.all.keys;
        let r = self.renderer.borrow();
        let layout = st.layout();
        let active = st.plates.active;
        // The active plate first: it is drawn whatever the budget.
        let order = std::iter::once(active).chain((0..keys.len()).filter(|&p| p != active));
        Some(
            order
                .filter_map(|p| {
                    let k = keys.get(p).copied().flatten()?;
                    if !r.has_paths(k) {
                        return None;
                    }
                    let layers = layers_in(Self::plate_z(&st, k)?, st.all.range.0, st.all.range.1)?;
                    let o = layout.offset(p);
                    Some(ShownPaths { key: k, offset: [o[0] as f32, o[1] as f32], layers })
                })
                .collect(),
        )
    }

    /// The status bar's readout in "All plates": the heights shown.
    pub(super) fn all_layer_label(&self) -> Option<String> {
        if !self.st.borrow().all.on {
            return None;
        }
        let st = self.st.borrow();
        let steps = &st.all.steps;
        let (Some(first), Some(top)) = (steps.first(), steps.last()) else { return Some(String::new()) };
        let lo = usize::try_from(self.ui.get_layer_lo()).unwrap_or(0).min(steps.len() - 1);
        let hi = usize::try_from(self.ui.get_layer_hi()).unwrap_or(0).min(steps.len() - 1);
        let plates = st.plates.count();
        Some(fill(
            tr("Z {}–{} mm of {}–{} · {} plates"),
            &[&format!("{:.2}", steps[lo]), &format!("{:.2}", steps[hi]), &format!("{first:.2}"), &format!("{top:.2}"), &plates],
        ))
    }
}

/// "All plates"' own state.
#[derive(Default)]
pub(super) struct AllPlates {
    /// It was on at the last refresh.
    pub(super) on: bool,
    /// The heights chosen, mm (infinite: from the start / to the end).
    pub(super) range: (f64, f64),
    /// The slider's steps: every height of the plates drawn.
    pub(super) steps: Vec<f64>,
    /// Each preview's layers' heights, by key, as uploaded.
    pub(super) preview_z: HashMap<u64, Vec<f64>>,
    /// Previews being read back from their G-code.
    pub(super) rebuilding: HashSet<u64>,
    /// Previews left out for the budget, and their bytes.
    pub(super) too_big: HashMap<u64, u64>,
    /// Each plate's note on its label and its kind.
    pub(super) notes: Vec<(String, i32)>,
    /// Each plate's key at the last refresh (what a frame draws).
    pub(super) keys: Vec<PlateKey>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const INF: f64 = f64::INFINITY;

    /// 0.2 mm layers to 1.0 and 0.12 mm to 0.6 (another layer height, a
    /// lower first layer): one step per height, each once.
    #[test]
    fn the_steps_are_every_plates_heights() {
        let a = [0.2, 0.4, 0.6, 0.8, 1.0];
        let b = [0.12, 0.24, 0.36, 0.48, 0.6];
        let noisy = [0.2 + 1e-9, 0.400_000_000_1];
        let steps = heights([a.as_slice(), b.as_slice(), noisy.as_slice()]);
        assert_eq!(steps, vec![0.12, 0.2, 0.24, 0.36, 0.4, 0.48, 0.6, 0.8, 1.0]);
        assert!(heights(std::iter::empty()).is_empty());
    }

    /// Each plate shows its own layers up to the height chosen, from the
    /// lower bound; a plate under or over the range shows nothing.
    #[test]
    fn each_plate_shows_its_layers_by_height() {
        let a = [0.2, 0.4, 0.6, 0.8, 1.0];
        let b = [0.12, 0.24, 0.36, 0.48, 0.6];
        assert_eq!(layers_in(&a, -INF, 0.36), Some((0, 0)));
        assert_eq!(layers_in(&b, -INF, 0.36), Some((0, 2)));
        // Exactly on a layer, give or take noise.
        assert_eq!(layers_in(&a, -INF, 0.6 - 1e-9), Some((0, 2)));
        assert_eq!(layers_in(&a, 0.4, 0.8), Some((1, 3)));
        assert_eq!(layers_in(&b, 0.4, 0.8), Some((3, 4)));
        // Under its first layer; over its last.
        assert_eq!(layers_in(&a, -INF, 0.12), None);
        assert_eq!(layers_in(&b, 0.8, INF), None);
        assert_eq!(layers_in(&a, -INF, INF), Some((0, 4)));
        assert_eq!(layers_in(&[], -INF, INF), None);
    }

    /// The range is kept as heights: plates coming in (new steps) leave it
    /// where it was; the top and the bottom stay the ends.
    #[test]
    fn the_range_stays_put_as_plates_come_in() {
        let a = [0.2, 0.4, 0.6, 0.8, 1.0];
        let steps = heights([a.as_slice()]);
        assert_eq!(range_of(&steps, 0, 4), (-INF, INF));
        let r = range_of(&steps, 1, 2);
        assert_eq!(r, (0.4, 0.6));
        // A plate of 0.12 mm layers to 2 mm comes in.
        let b: Vec<f64> = (1..=16).map(|i| f64::from(i) * 0.12).collect();
        let more = heights([a.as_slice(), b.as_slice()]);
        let (lo, hi) = indices_of(&more, r);
        assert!((more[lo] - 0.4).abs() < 1e-9 && (more[hi] - 0.6).abs() < 1e-9, "{} {}", more[lo], more[hi]);
        // "Everything" stays everything, also on the taller set.
        assert_eq!(indices_of(&more, (-INF, INF)), (0, more.len() - 1));
        // A height between two steps: the step under it.
        assert_eq!(step_at(&more, 0.5), more.iter().rposition(|&z| z <= 0.5).unwrap());
        // From all plates back to one: the same heights on its layers.
        assert_eq!(indices_of(&a, r), (1, 2));
        assert_eq!(indices_of(&a, (0.5, 0.9)), (2, 3));
        assert_eq!(indices_of(&[], r), (0, 0));
    }

    /// What each plate shows: never paths of another key; a plate slicing,
    /// failed, loading or over the budget says so.
    #[test]
    fn a_plate_shows_its_state_not_stale_paths() {
        let z = [0.2, 0.4, 0.6];
        let all = (-INF, INF);
        assert_eq!(shown(None, Status::Empty, None, false, all), Shown::Empty);
        assert_eq!(shown(Some(1), Status::Slicing, None, false, all), Shown::Slicing);
        assert_eq!(shown(Some(1), Status::Stale, None, false, all), Shown::Slicing);
        assert_eq!(shown(Some(1), Status::Failed, Some(&z), false, all), Shown::Failed);
        assert_eq!(shown(Some(1), Status::Ready, None, false, all), Shown::Loading);
        assert_eq!(shown(Some(1), Status::Ready, None, true, all), Shown::TooBig);
        // Its preview came before its package.
        assert_eq!(shown(Some(1), Status::Slicing, Some(&z), false, all), Shown::Layers { lo: 0, hi: 2, last: 2 });
        assert_eq!(shown(Some(1), Status::Ready, Some(&z), false, (-INF, 0.1)), Shown::Starts(0.2));
        assert_eq!(shown(Some(1), Status::NotOk, Some(&z), false, (0.8, INF)), Shown::Ends(0.6));
    }

    /// Which plates are asked for: those with neither a slice nor a
    /// failure; an edited plate (a new key) again, once.
    #[test]
    fn every_plate_without_a_slice_is_asked_for_once() {
        let done = |k: u64| k == 1 || k == 3;
        let mut requested = HashSet::new();
        let keys = [Some(1), None, Some(2), Some(3)];
        let (ask, new) = to_ask(&keys, done, &requested);
        assert_eq!((ask.clone(), new), (vec![2], true));
        requested.extend(ask);
        assert_eq!(to_ask(&keys, done, &requested), (vec![2], false), "asked already");
        // Plate 1 edited: its key changes, its old slice does not count.
        let edited = [Some(4), None, Some(2), Some(3)];
        assert_eq!(to_ask(&edited, done, &requested), (vec![4, 2], true));
    }

    /// The totals and the verdict: every plate sliced and fine; one still
    /// slicing (no verdict yet); one not to print; one that failed.
    #[test]
    fn the_verdict_covers_every_plate() {
        let ready = |t: f64, g: f64| (Status::Ready, t, g, String::new());
        let none = HashMap::new();
        let t = totals(&[ready(60.0, 2.0), (Status::Empty, 0.0, 0.0, String::new()), ready(30.0, 1.5)], &none);
        assert_eq!((t.sliced, t.printing, t.slicing), (2, 2, 0));
        assert!((t.time_s - 90.0).abs() < 1e-9 && (t.grams - 3.5).abs() < 1e-9);
        assert_eq!(t.verdict().map(|v| v.0), Some(true));
        let t = totals(&[ready(60.0, 2.0), (Status::Slicing, 0.0, 0.0, String::new())], &none);
        assert_eq!((t.sliced, t.printing, t.slicing), (1, 2, 1));
        assert_eq!(t.verdict(), None, "no verdict while a plate slices");
        let t = totals(&[ready(60.0, 2.0), (Status::NotOk, 10.0, 1.0, "floating".into()), (Status::Slicing, 0.0, 0.0, String::new())], &none);
        let (ok, why) = t.verdict().unwrap();
        assert!(!ok && why.contains('2') && why.contains("floating"), "{why}");
        let failed = HashMap::from([(0, "nothing to print".to_owned())]);
        let t = totals(&[(Status::Failed, 0.0, 0.0, String::new()), ready(5.0, 1.0)], &failed);
        let (ok, why) = t.verdict().unwrap();
        assert!(!ok && why.contains('1') && why.contains("nothing to print"), "{why}");
        assert_eq!(t.sliced, 1);
    }
}
