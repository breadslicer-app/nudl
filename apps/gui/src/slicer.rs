//! Slicing in the background, plate by plate. The UI hands over the plates
//! it wants sliced, the plate shown first ([`Slicer::submit`]); each job is
//! known by its plate's content key (its objects, their placement on the
//! plate and the settings), so a plate that did not change is never sliced
//! again and a job whose key is no longer wanted stops at its next step.
//! A few plates slice at once, on the shared rayon pool (each plate's
//! slicing is parallel itself; running several fills the cores during the
//! parts that are not: the writer, the thumbnails, the check).
//!
//! Each job posts its toolpath preview as soon as the engine is done (only
//! when asked: the plate shown), then its package with its printer-safety
//! check. The steps themselves are `nudl slice`'s (`plate_job.rs`).
//!
//! The plate shown comes first: two workers take only its jobs (an edit
//! never waits for a worker to free up, not even for the slice of the
//! edit before, which stops within a layer), the others take the rest on a
//! pool of their own whose threads run at a low priority (the plate shown
//! slices on the shared pool and gets the cores first), and they start
//! nothing new while a job of the plate shown waits or runs. A plate
//! switched to while it slices in the background goes on as the plate
//! shown's, its pool raised to normal priority. A key stays taken from its
//! start until the UI says it stored the result ([`Slicer::stored`]), so a
//! submit in between never slices it twice; a job whose key leaves stops
//! (`nudl_engine::Cancel`), and if the key comes back meanwhile it slices
//! again from the start.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use nudl_gcode::WriterOptions;
use nudl_model::{Object, WorldMesh};
use nudl_profile::{BedType, RawConfig};

use crate::geometry;
use crate::render::PathSegment;

/// The engine's volumes from the objects' (`nudl slice` shares it).
#[path = "../../cli/src/volumes.rs"]
mod volumes;

/// One plate from objects to its package (`nudl slice` shares it).
#[path = "../../cli/src/plate_job.rs"]
mod plate_job;

pub(crate) use plate_job::{MultiJob, plate_name};

/// The app's G-code: at the end the head rises 15 mm above the print, then
/// parks (Bambu's A1 end G-code rises 100 mm at 10 mm/s).
const WRITER_OPTIONS: WriterOptions = WriterOptions {
    timelapse: true,
    end_lift: Some(15.0),
    objects: Vec::new(),
    not_applied: Vec::new(),
    custom_gcodes: nudl_model::custom_gcode::Info { mode: nudl_model::custom_gcode::Mode::SingleExtruder, items: Vec::new() },
    custom_mode: nudl_model::custom_gcode::Mode::SingleExtruder,
};

/// One plate to slice.
pub(crate) struct Job {
    /// The plate's content key (`app/plates.rs`): what its result is kept
    /// under.
    pub(crate) key: u64,
    /// The key of what its objects' slices depend on: `key` without the
    /// plate's G-code by layer. A job whose slices are kept ([`Stages`])
    /// redoes only what Bambu redoes for a mark edit.
    pub(crate) slice_key: u64,
    /// The plate, 0-based (its number in the package is one more).
    pub(crate) plate: usize,
    /// Its name (`plater_name`).
    pub(crate) plate_name: String,
    /// The plate's objects where they lie, and their meshes there.
    pub(crate) objects: Vec<Object>,
    pub(crate) meshes: Vec<Arc<WorldMesh>>,
    /// Where the plate lies from plate 1, mm.
    pub(crate) offset: [f64; 2],
    pub(crate) multi: Option<MultiJob>,
    /// The plate's G-code by layer (issue #48).
    pub(crate) custom_gcodes: nudl_model::custom_gcode::Info,
    pub(crate) raw: RawConfig,
    pub(crate) bed: BedType,
    pub(crate) name: String,
    /// The plate shown: sliced first, its toolpath preview built.
    pub(crate) preview: bool,
    /// Build the toolpath preview anyway, while this says so and there is
    /// room on the GPU (every plate's toolpaths are shown at once).
    pub(crate) paths: Option<Arc<PathsGate>>,
    /// When the change that caused the job happened.
    pub(crate) changed_at: Instant,
    /// The change was to the painted supports.
    pub(crate) from_paint: bool,
}

/// Whether the jobs of "All plates" still build their previews, and the GPU
/// room left for them: a preview that would not fit is not built (only
/// counted, `geometry::toolpath_mesh_bytes`), and once the mode is left none
/// is (the slices go on). The room is an early guess, set from what is on
/// the GPU at each submit: the app checks again what it uploads.
#[derive(Debug)]
pub(crate) struct PathsGate {
    open: AtomicBool,
    left: AtomicI64,
}

impl PathsGate {
    pub(crate) fn new(room: u64) -> Arc<Self> {
        Arc::new(Self { open: AtomicBool::new(true), left: AtomicI64::new(i64::try_from(room).unwrap_or(i64::MAX)) })
    }

    /// The room left, as the GPU holds it now.
    pub(crate) fn set_room(&self, room: u64) {
        self.left.store(i64::try_from(room).unwrap_or(i64::MAX), Ordering::Relaxed);
    }

    /// The mode was left: no preview more.
    pub(crate) fn close(&self) {
        self.open.store(false, Ordering::Relaxed);
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }

    /// The active plate's preview, built whatever the room: what is left
    /// for the others (it slices before them).
    fn spend(&self, bytes: u64) {
        self.left.fetch_sub(i64::try_from(bytes).unwrap_or(i64::MAX), Ordering::Relaxed);
    }

    /// Takes `bytes` of the room; `false` (taking nothing) when they do not
    /// fit.
    fn take(&self, bytes: u64) -> bool {
        let b = i64::try_from(bytes).unwrap_or(i64::MAX);
        self.left.try_update(Ordering::Relaxed, Ordering::Relaxed, |l| (l >= b).then(|| l - b)).is_ok()
    }
}

/// The prime tower's box: `(min, max)` corners, mm, and its height.
pub(crate) type TowerBox = ((f64, f64), (f64, f64), f64);

/// What a plate's slice says to tell the user, and the facts behind it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Told {
    /// Settings nudl could not honour and Bambu's warnings, as shown.
    pub(crate) notes: Vec<String>,
    /// The plate has painted support enforcers but supports are off.
    pub(crate) paint_supports_off: bool,
    /// The plate has support enforcer volumes but supports are off.
    pub(crate) volume_supports_off: bool,
    /// Supports are on and manual but nothing is painted to enforce.
    pub(crate) manual_unpainted: bool,
}

pub(crate) struct Preview {
    pub(crate) key: u64,
    pub(crate) segments: Vec<PathSegment>,
    pub(crate) layer_starts: Vec<u32>,
    pub(crate) layer_z: Vec<f64>,
    /// The prime tower, with its brim (on plate 1).
    pub(crate) tower: Option<TowerBox>,
    pub(crate) merge_ms: f64,
    pub(crate) slice_ms: f64,
    pub(crate) build_ms: f64,
    pub(crate) changed_at: Instant,
    pub(crate) from_paint: bool,
    pub(crate) told: Told,
    /// Not built: it would take these bytes, past the room left for every
    /// plate's at once (the mesh is empty).
    pub(crate) left_out: Option<u64>,
    /// The same toolpaths as the preview kept under this key (a mark edit
    /// that changes no path): shared, not built (the mesh is empty).
    pub(crate) same_as: Option<u64>,
}

pub(crate) struct Exported {
    pub(crate) key: u64,
    pub(crate) plate: usize,
    /// The plate's own package (its files `Metadata/plate_<plate + 1>.*`),
    /// or a plain `.gcode` for another vendor's printer.
    pub(crate) package: Arc<Vec<u8>>,
    /// What the package reports, for merging plates into one.
    pub(crate) info: nudl_gcode::export::SliceInfo,
    pub(crate) time_s: f64,
    pub(crate) grams: f64,
    /// Grams per slot used, `(slot, g)`, with several filaments.
    pub(crate) slot_grams: Vec<(usize, f64)>,
    pub(crate) changes: usize,
    pub(crate) layers: usize,
    pub(crate) layer_z: Vec<f64>,
    pub(crate) tower: Option<TowerBox>,
    pub(crate) ok: bool,
    /// The first error (or warning) of the check, empty when there is none.
    pub(crate) finding: String,
    pub(crate) told: Told,
    pub(crate) slice_ms: f64,
    pub(crate) export_ms: f64,
    pub(crate) check_ms: f64,
}

pub(crate) enum Outcome {
    Preview(Box<Preview>),
    Exported(Box<Exported>),
    Failed { key: u64, message: String },
}

/// What the queue needs to know of a job.
trait Queued {
    fn key(&self) -> u64;
    /// A job of the plate shown.
    fn front(&self) -> bool;
}

impl Queued for Job {
    fn key(&self) -> u64 {
        self.key
    }
    fn front(&self) -> bool {
        self.preview
    }
}

/// What a job is told while it runs.
#[derive(Debug, Default)]
struct Flags {
    /// Its key is no longer wanted: it stops at its next step. Never
    /// cleared (a stage cut short leaves nothing usable).
    cancel: AtomicBool,
    /// It is the plate shown's (from the start, or since a switch to its
    /// plate while it ran in the background).
    front: AtomicBool,
    /// It runs on the background pool.
    background: bool,
}

impl Flags {
    fn stopping(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    fn front(&self) -> bool {
        self.front.load(Ordering::Relaxed)
    }
}

/// What waits and what runs.
struct Queue<J> {
    /// Most wanted first.
    pending: Vec<J>,
    /// Jobs being sliced, by key.
    running: Vec<(u64, Arc<Flags>)>,
    /// Keys whose result is posted but not yet stored by the UI: not
    /// sliced again meanwhile.
    delivered: HashSet<u64>,
}

impl<J> Default for Queue<J> {
    fn default() -> Self {
        Self { pending: Vec::new(), running: Vec::new(), delivered: HashSet::new() }
    }
}

impl<J: Queued> Queue<J> {
    /// The jobs wanted now, most wanted first: they replace what waits. A
    /// running job whose key is not among them stops; a key being sliced,
    /// or sliced and not yet stored, is not started again (one that is
    /// stopping is: it ends with nothing). Returns whether a background job
    /// became the plate shown's (its pool should run at normal priority).
    fn submit(&mut self, jobs: Vec<J>) -> bool {
        let wanted: HashSet<u64> = jobs.iter().map(Queued::key).collect();
        let mut promoted = false;
        for (key, flags) in &self.running {
            if !wanted.contains(key) {
                flags.cancel.store(true, Ordering::Relaxed);
            } else if jobs.iter().any(|j| j.front() && j.key() == *key) && !flags.stopping() && !flags.front.swap(true, Ordering::Relaxed) {
                promoted |= flags.background;
            }
        }
        let (running, delivered) = (&self.running, &self.delivered);
        self.pending = jobs
            .into_iter()
            .filter(|j| !running.iter().any(|r| r.0 == j.key() && !r.1.stopping()) && !delivered.contains(&j.key()))
            .collect();
        promoted
    }

    /// The next job for a worker: the front workers take only the plate
    /// shown's; the others take the rest, and nothing while a job of the
    /// plate shown waits or runs.
    fn take(&mut self, front: bool) -> Option<(J, Arc<Flags>)> {
        let at = if front {
            self.pending.iter().position(Queued::front)?
        } else {
            if self.running.iter().any(|r| r.1.front() && !r.1.stopping()) || self.pending.iter().any(Queued::front) {
                return None;
            }
            self.pending.iter().position(|j| !j.front())?
        };
        let job = self.pending.remove(at);
        let flags = Arc::new(Flags { cancel: AtomicBool::new(false), front: AtomicBool::new(job.front()), background: !front });
        self.running.push((job.key(), flags.clone()));
        Some((job, flags))
    }

    /// A job's result (or its failure) is about to go to the UI, which
    /// says when it stored it ([`Slicer::stored`]): marked before it goes,
    /// so the UI can never store it first.
    fn deliver(&mut self, key: u64) {
        self.delivered.insert(key);
    }

    /// A job ended (done, or stopped because its key was no longer wanted).
    /// Returns whether no job promoted to the plate shown's runs on the
    /// background pool any more (its priority goes back down).
    fn finish(&mut self, flags: &Arc<Flags>) -> bool {
        if let Some(i) = self.running.iter().position(|r| Arc::ptr_eq(&r.1, flags)) {
            self.running.remove(i);
        }
        !self.running.iter().any(|r| r.1.background && r.1.front())
    }

    /// Whether a key waits, runs, or has its result on the way.
    fn has(&self, key: u64) -> bool {
        self.pending.iter().any(|j| j.key() == key)
            || self.running.iter().any(|r| r.0 == key && !r.1.stopping())
            || self.delivered.contains(&key)
    }
}

struct Shared {
    queue: Mutex<Queue<Job>>,
    ready: Condvar,
    /// The background slices' pool, its threads at a low priority.
    pool: Option<Arc<rayon::ThreadPool>>,
    stages: Mutex<Stages>,
}

/// The plate shown's slices kept between jobs, as Bambu's `Print` keeps
/// its steps: a G-code-by-layer edit invalidates only `psGCodeExport`, or
/// with filament changes by height `psWipeTower` too (`Print::apply`,
/// `PrintApply.cpp`), never the objects' steps.
#[derive(Default)]
struct Stages {
    /// Objects' slices by slice key (several filaments only: with one, the
    /// assembled print is the same).
    objects: Vec<(u64, Arc<plate_job::Objects>)>,
    /// Filament plan and tower on them by slice key and filament changes
    /// (`psWipeTower`), with the plate key its preview was first sent under.
    assembled: Vec<(u64, u64, u64, Arc<plate_job::Sliced>)>,
}

/// How many of each [`Stages`] keeps: the plate shown and the one before
/// (an undo, a plate switched back to).
const STAGES_KEPT: usize = 2;

impl Stages {
    fn objects(&self, slice: u64) -> Option<Arc<plate_job::Objects>> {
        self.objects.iter().find(|e| e.0 == slice).map(|e| e.1.clone())
    }

    fn assembled(&self, slice: u64, changes: u64) -> Option<(u64, Arc<plate_job::Sliced>)> {
        self.assembled.iter().find(|e| e.0 == slice && e.1 == changes).map(|e| (e.2, e.3.clone()))
    }

    fn keep_objects(&mut self, slice: u64, o: Arc<plate_job::Objects>) {
        self.objects.retain(|e| e.0 != slice);
        self.objects.push((slice, o));
        if self.objects.len() > STAGES_KEPT {
            self.objects.remove(0);
        }
    }

    fn keep_assembled(&mut self, slice: u64, changes: u64, key: u64, s: Arc<plate_job::Sliced>) {
        self.assembled.retain(|e| !(e.0 == slice && e.1 == changes));
        self.assembled.push((slice, changes, key, s));
        if self.assembled.len() > STAGES_KEPT {
            self.assembled.remove(0);
        }
    }
}

/// A job's filament changes by height, as a key.
fn changes_key(job: &Job) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::hash::DefaultHasher::new();
    for (z, s) in job.multi.as_ref().map_or(&[][..], |m| m.height_changes.as_slice()) {
        z.to_bits().hash(&mut h);
        s.hash(&mut h);
    }
    h.finish()
}

/// The slicing workers.
#[derive(Clone)]
pub(crate) struct Slicer {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Slicer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Slicer").finish_non_exhaustive()
    }
}

/// How many plates slice at once in the background: each is parallel
/// itself, so a few fill the cores (10 Benchy plates on 16 threads: 4.4 s
/// one at a time, 2.9 s two, 2.7 s three, 2.7 s four; `NUDL_SLICE_WORKERS`
/// overrides). The plate shown has a worker of its own besides.
fn workers() -> usize {
    if let Some(n) = std::env::var("NUDL_SLICE_WORKERS").ok().and_then(|v| v.parse::<usize>().ok()) {
        return n.clamp(1, 16);
    }
    let cores = std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
    (cores / 5).clamp(1, 3)
}

/// The calling thread yields the cores to the others (the background
/// slices' threads, `true`: Windows' lowest priority, nice 10 on Android),
/// or takes them back (`false`: normal; on Android only where the system
/// lets an app lower its nice value again).
fn set_low_priority(low: bool) {
    #[cfg(windows)]
    {
        // Safe: plain Win32 calls on the current thread's pseudo-handle.
        #[allow(unsafe_code)]
        unsafe {
            unsafe extern "system" {
                fn GetCurrentThread() -> isize;
                fn SetThreadPriority(thread: isize, priority: i32) -> i32;
            }
            const THREAD_PRIORITY_LOWEST: i32 = -2;
            const THREAD_PRIORITY_NORMAL: i32 = 0;
            let _ = SetThreadPriority(GetCurrentThread(), if low { THREAD_PRIORITY_LOWEST } else { THREAD_PRIORITY_NORMAL });
        }
    }
    #[cfg(target_os = "android")]
    {
        // Safe: Linux sets the calling thread's nice value with `who` 0.
        #[allow(unsafe_code)]
        unsafe {
            let _ = libc::setpriority(libc::PRIO_PROCESS, 0, if low { 10 } else { 0 });
        }
    }
    #[cfg(not(any(windows, target_os = "android")))]
    let _ = low;
}

/// Every thread of the background pool to a low priority, or back to
/// normal while a job of the plate shown runs there.
fn set_pool_low(pool: Option<&rayon::ThreadPool>, low: bool) {
    if let Some(pool) = pool {
        pool.spawn_broadcast(move |_| set_low_priority(low));
    }
}

impl Slicer {
    /// Starts the workers; `post` delivers outcomes to the UI thread.
    pub(crate) fn spawn(post: impl Fn(Outcome) + Send + Sync + 'static) -> Self {
        // The background slices' own pool, its threads at a low priority.
        let cores = std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(cores)
            .thread_name(|n| format!("nudl-slice-bg-{n}"))
            .start_handler(|_| set_low_priority(true))
            .build()
            .ok()
            .map(Arc::new);
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            ready: Condvar::new(),
            pool,
            stages: Mutex::new(Stages::default()),
        });
        let post: Arc<dyn Fn(Outcome) + Send + Sync> = Arc::new(post);
        // Two front workers: a new edit of the plate shown starts at once
        // while the slice of the edit before stops.
        const FRONT: usize = 2;
        for n in 0..FRONT + workers() {
            let shared = shared.clone();
            let post = post.clone();
            let front = n < FRONT;
            let _ = std::thread::Builder::new()
                .name(if front { format!("nudl-slicer-front-{n}") } else { format!("nudl-slicer-{n}") })
                .spawn(move || {
                    if !front {
                        set_low_priority(true);
                    }
                    worker(&shared, &*post, front);
                });
        }
        Self { shared }
    }

    /// The plates to slice, most wanted first (the plate shown): replaces
    /// what waits. A key already being sliced is not started again; a job
    /// whose key is not among these stops at its next step.
    pub(crate) fn submit(&self, jobs: Vec<Job>) {
        let Ok(mut q) = self.shared.queue.lock() else { return };
        if q.submit(jobs) {
            // A plate switched to while it slices in the background.
            set_pool_low(self.shared.pool.as_deref(), false);
        }
        drop(q);
        self.shared.ready.notify_all();
    }

    /// Whether a plate with this key is waiting, being sliced, or has its
    /// result on the way.
    pub(crate) fn has(&self, key: u64) -> bool {
        self.shared.queue.lock().is_ok_and(|q| q.has(key))
    }

    /// The UI stored the result (or the failure) of `key`: it may be
    /// sliced again when wanted (once its result is dropped).
    pub(crate) fn stored(&self, key: u64) {
        if let Ok(mut q) = self.shared.queue.lock() {
            q.delivered.remove(&key);
        }
    }
}

fn worker(shared: &Shared, post: &(dyn Fn(Outcome) + Send + Sync), front: bool) {
    let pool = shared.pool.as_deref().filter(|_| !front);
    loop {
        let (job, flags) = {
            let Ok(mut q) = shared.queue.lock() else { return };
            loop {
                if let Some(taken) = q.take(front) {
                    break taken;
                }
                q = match shared.ready.wait(q) {
                    Ok(q) => q,
                    Err(_) => return,
                };
            }
        };
        let key = job.key;
        // A result or a failure is the job's last word: delivered first.
        let send = |o: Outcome| {
            if !matches!(o, Outcome::Preview(_))
                && let Ok(mut q) = shared.queue.lock()
            {
                q.deliver(key);
            }
            post(o);
        };
        match pool {
            Some(pool) => pool.install(|| run(&job, &flags, &send, &shared.stages)),
            None => run(&job, &flags, &send, &shared.stages),
        }
        if let Ok(mut q) = shared.queue.lock()
            && q.finish(&flags)
            && flags.background
            && flags.front()
        {
            // The plate switched to is done: the background yields again.
            set_pool_low(pool, true);
        }
        // The plate shown's job ended: the background may start again.
        shared.ready.notify_all();
    }
}

/// Slices one plate, unless its key is no longer wanted: then it stops at
/// its next step, posting nothing.
fn run(job: &Job, flags: &Flags, post: &dyn Fn(Outcome), stages: &Mutex<Stages>) {
    let wanted = || !flags.stopping();
    if !wanted() {
        return;
    }
    let key = job.key;
    let (objects, meshes) = plate_job::on_plate_one(&job.objects, &job.meshes, job.offset);
    let input = plate_job::PlateInput {
        objects: &objects,
        meshes: &meshes,
        raw: &job.raw,
        bed: job.bed,
        multi: job.multi.as_ref(),
        cancel: nudl_engine::Cancel::on(&flags.cancel),
    };
    let stop = |stop: plate_job::Stop| {
        let message = match stop {
            plate_job::Stop::Cancelled => return,
            plate_job::Stop::Config(m) | plate_job::Stop::Failed(m) => m,
            plate_job::Stop::Refused(r) => refusal_text(&r),
            plate_job::Stop::Empty => crate::i18n::tr("Nothing to print.").to_owned(),
        };
        post(Outcome::Failed { key, message });
    };
    // Only the plate shown keeps its steps (memory: a slice can take
    // hundreds of MB); `NUDL_NO_KEEP_STEPS` (timing) keeps none.
    let keep = job.preview && std::env::var_os("NUDL_NO_KEEP_STEPS").is_none();
    let changes = changes_key(job);
    let kept = if keep { stages.lock().ok().and_then(|s| s.assembled(job.slice_key, changes)) } else { None };
    let fresh = kept.is_none();
    let (sliced, same_as) = if let Some((first_key, s)) = kept {
        // Only the G-code export again (`psGCodeExport`).
        (s, Some(first_key).filter(|k| *k != key))
    } else {
        let objects = if keep { stages.lock().ok().and_then(|s| s.objects(job.slice_key)) } else { None };
        let objects = match objects {
            // The filament plan again on the objects' slices (`psWipeTower`).
            Some(o) => (*o).clone(),
            None => match plate_job::slice_objects(&input) {
                Ok(o) => {
                    if keep && job.multi.is_some()
                        && let Ok(mut s) = stages.lock()
                    {
                        s.keep_objects(job.slice_key, Arc::new(o.clone()));
                    }
                    o
                }
                Err(e) => return stop(e),
            },
        };
        if !wanted() {
            return;
        }
        let s = match plate_job::assemble(objects, job.multi.as_ref()) {
            Ok(s) => Arc::new(s),
            Err(e) => return stop(e),
        };
        if keep && let Ok(mut st) = stages.lock() {
            st.keep_assembled(job.slice_key, changes, key, s.clone());
        }
        (s, None)
    };
    if !wanted() {
        return;
    }
    let told = Told {
        notes: sliced
            .warnings
            .iter()
            .map(warning_text)
            .chain(sliced.substitutions.iter().map(|s| {
                let used = format!("{} = {}", s.key, s.used);
                match &s.object {
                    Some(o) => crate::i18n::fill(
                        crate::i18n::tr("{}: its {} = {}: nudl does not have it yet, it prints with {}."),
                        &[o, &s.key, &s.requested, &used],
                    ),
                    None => crate::i18n::fill(crate::i18n::tr("{} = {}: nudl does not have it yet, it prints with {}."), &[&s.key, &s.requested, &used]),
                }
            }))
            .collect(),
        paint_supports_off: sliced.paint_supports_off,
        volume_supports_off: sliced.volume_supports_off,
        manual_unpainted: sliced.manual_unpainted,
    };
    let tower: Option<TowerBox> = sliced.tower.as_ref().map(|(t, top)| {
        let ((x0, y0), (x1, y1)) = t.bounds();
        ((x0, y0), (x1, y1), sliced.print.layers.get(*top).map_or(0.0, |l| l.print_z))
    });
    let layer_z: Vec<f64> = sliced.print.layers.iter().map(|l| l.print_z).collect();
    // The plate shown's, the plate switched to while it sliced, or every
    // plate's when they are all shown and it fits.
    let tower_rect = sliced.tower.as_ref().map(|(t, top)| (t.x0, t.y0, t.x0 + t.width, t.y0 + t.depth, *top));
    let gate = job.paths.as_ref().filter(|g| g.is_open() && !flags.front());
    let left_out = gate.filter(|_| same_as.is_none()).and_then(|g| {
        let bytes = geometry::toolpath_mesh_bytes(&sliced.print, tower_rect);
        (!g.take(bytes)).then_some(bytes)
    });
    if let Some(same) = same_as.filter(|_| flags.front() || gate.is_some()) {
        post(Outcome::Preview(Box::new(Preview {
            key,
            segments: Vec::new(),
            layer_starts: Vec::new(),
            layer_z: layer_z.clone(),
            tower,
            merge_ms: 0.0,
            slice_ms: 0.0,
            build_ms: 0.0,
            changed_at: job.changed_at,
            from_paint: job.from_paint,
            told: told.clone(),
            left_out: None,
            same_as: Some(same),
        })));
    } else if let Some(bytes) = left_out {
        post(Outcome::Preview(Box::new(Preview {
            key,
            segments: Vec::new(),
            layer_starts: Vec::new(),
            layer_z: layer_z.clone(),
            tower,
            merge_ms: if fresh { sliced.merge_ms } else { 0.0 },
            slice_ms: if fresh { sliced.slice_ms } else { 0.0 },
            build_ms: 0.0,
            changed_at: job.changed_at,
            from_paint: job.from_paint,
            told: told.clone(),
            left_out: Some(bytes),
            same_as: None,
        })));
    } else if flags.front() || gate.is_some() {
        let t = Instant::now();
        let (segments, layer_starts) = geometry::toolpath_mesh(&sliced.print, sliced.plan.as_ref(), tower_rect);
        if flags.front()
            && let Some(g) = job.paths.as_ref()
        {
            g.spend(size_of_val(segments.as_slice()) as u64);
        }
        post(Outcome::Preview(Box::new(Preview {
            key,
            segments,
            layer_starts,
            layer_z: layer_z.clone(),
            tower,
            merge_ms: if fresh { sliced.merge_ms } else { 0.0 },
            slice_ms: if fresh { sliced.slice_ms } else { 0.0 },
            build_ms: ms(t),
            changed_at: job.changed_at,
            from_paint: job.from_paint,
            told: told.clone(),
            left_out: None,
            same_as: None,
        })));
    }
    if !wanted() {
        return;
    }
    let t = Instant::now();
    let plate = nudl_gcode::Plate::new(job.plate + 1, &job.plate_name);
    let filaments = job.multi.as_ref().map_or(1, |m| m.slot_raws.len());
    let writer = WriterOptions {
        custom_gcodes: job.custom_gcodes.clone(),
        custom_mode: nudl_model::custom_gcode::Mode::of_print(filaments, plate_job::object_filaments(&job.objects)),
        ..WRITER_OPTIONS
    };
    let exported = match plate_job::export(&input, &sliced, &writer, &job.name, plate) {
        Ok(e) => e,
        Err(message) => {
            post(Outcome::Failed { key, message });
            return;
        }
    };
    let export_ms = ms(t);
    let t = Instant::now();
    let s = exported.gcode.stats.clone();
    let info = exported.info.clone();
    let bytes = plate_job::output_bytes(&sliced.raw, exported);
    let (ok, finding) = plate_job::check(&bytes);
    let finding = finding.map_or_else(String::new, |i| crate::check_text::issue_text(&i));
    post(Outcome::Exported(Box::new(Exported {
        key,
        plate: job.plate,
        time_s: s.total_time_s,
        grams: s.filament_weight_g,
        slot_grams: sliced.plan.as_ref().map_or_else(Vec::new, |p| {
            p.used()
                .into_iter()
                .map(|i| (i, s.filament_weights_g.get(i).copied().unwrap_or(0.0)))
                .collect()
        }),
        changes: s.tool_changes,
        layers: s.layer_count,
        layer_z,
        tower,
        package: Arc::new(bytes),
        info,
        ok,
        finding,
        told,
        slice_ms: if fresh { sliced.slice_ms } else { 0.0 },
        export_ms,
        check_ms: ms(t),
    })));
}

/// Why Bambu Studio (and so nudl) does not slice the plate, for the note.
fn refusal_text(r: &nudl_profile::Refusal) -> String {
    use crate::i18n::{fill, tr};
    use nudl_profile::Refusal as R;
    match r {
        R::SpiralSeveralObjects => tr("Spiral vase prints one object at a time: set the print sequence to \"By object\" to print several.").to_owned(),
        R::SpiralSeveralMaterials => tr("Spiral vase does not work on an object with more than one filament or modifier.").to_owned(),
        R::SmoothTimelapseByObject => tr("The smooth timelapse does not work with the \"By object\" print sequence.").to_owned(),
        R::LayerAboveNozzle { key } => fill(tr("The layer height cannot exceed the nozzle diameter ({})."), &[key]),
        R::LineTooThin { key } => fill(tr("Too small line width ({}): it must be wider than the layer height."), &[key]),
        R::LineTooWide { key } => fill(tr("Too large line width ({}): at most 2.5 times the nozzle."), &[key]),
        R::TowerFilamentDiameters => tr("The prime tower needs filaments of the same diameter.").to_owned(),
        R::TowerAbsoluteE => tr("The prime tower needs relative extrusion (use_relative_e_distances = 1).").to_owned(),
        R::TowerOozePrevention => tr("Ooze prevention does not work with the prime tower.").to_owned(),
        R::BedTypeFilament { bed, filament } => {
            fill(tr("The {} does not take filament {}: its bed temperature there is 0. Pick another plate."), &[&bed.bambu_name(), filament])
        }
        R::HighLowTemperatures => {
            tr("High- and low-temperature filaments together may clog the nozzle or damage the printer: nudl does not slice them, as Bambu Studio.")
                .to_owned()
        }        R::ObjectLayerHeight { object, value, .. } => fill(tr("{}: its layer height {} mm is not a layer height (it must be above 0)."), &[object, value]),
        R::ObjectLayerAboveNozzle { object, value, .. } => {
            fill(tr("{}: its layer height {} mm is more than the nozzle diameter."), &[object, value])
        }
        R::TowerLayerHeights { object } => fill(
            tr("The prime tower needs every object at the same layer height ({} has its own): give them one, or print with one filament."),
            &[object],
        ),
        R::ObjectsPrintNothing { objects } => fill(tr("Nothing of {} would print: move it onto the bed or check its settings."), &[objects]),
        R::OrganicVariableLayers { object } => fill(
            tr("{}: organic supports do not work with layer ranges of another height. Use the default tree style or remove the ranges."),
            &[object],
        ),
    }
}

/// What Bambu Studio warns about before slicing, for the note.
fn warning_text(w: &nudl_profile::PrintWarning) -> String {
    use crate::i18n::{fill, tr};
    use nudl_profile::PrintWarning as W;
    match w {
        W::PreciseOuterWallIgnored => tr("Precise outer wall only works with the inner/outer wall order: it is ignored.").to_owned(),
        W::HighMidTemperatures | W::MidLowTemperatures => {
            tr("Filaments of different temperatures together may clog the nozzle or damage the printer.").to_owned()
        }
        W::NozzleTooSoft { filament, nozzle } => fill(
            tr("{} is harder than the {} nozzle can take: it wears the nozzle, which may leak and print unevenly."),
            &[filament, nozzle],
        ),
        W::LayerHeightOutsideLimits { object, value, min, max } => fill(
            tr("{}: its layer height {} mm is outside the printer's {} to {} mm; it may print poorly."),
            &[object, value, min, max],
        ),
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    struct J(u64, bool);
    impl Queued for J {
        fn key(&self) -> u64 {
            self.0
        }
        fn front(&self) -> bool {
            self.1
        }
    }

    /// A slice done but not yet stored by the UI is not sliced again when
    /// the UI asks for its key meanwhile (a change, then its undo).
    #[test]
    fn a_key_is_not_sliced_again_before_its_result_is_stored() {
        let mut q: Queue<J> = Queue::default();
        q.submit(vec![J(7, true)]);
        let (job, flags) = q.take(true).unwrap();
        assert!(q.take(true).is_none());
        // Done and posted; the UI asks again before it stored it.
        q.deliver(job.0);
        q.finish(&flags);
        q.submit(vec![J(7, true)]);
        assert!(q.take(true).is_none(), "sliced twice");
        assert!(q.has(7));
        // Stored: wanted again later (its result was dropped), it slices.
        q.delivered.remove(&7);
        q.submit(vec![J(7, true)]);
        let (_, flags) = q.take(true).unwrap();
        // A job that stopped (not wanted any more) posted nothing: free at
        // once.
        q.submit(Vec::new());
        assert!(flags.stopping());
        assert!(!q.has(7));
        q.finish(&flags);
        q.submit(vec![J(7, true)]);
        assert!(q.take(true).is_some());
    }

    /// A key that leaves while it slices, then comes back (an edit and its
    /// undo) before the job noticed: the job stops (its stages may be cut
    /// short) and the key slices again from the start, also when the job
    /// ends after the key came back.
    #[test]
    fn a_key_wanted_again_while_its_job_stops_slices_again() {
        let mut q: Queue<J> = Queue::default();
        q.submit(vec![J(7, true)]);
        let (_, old) = q.take(true).unwrap();
        q.submit(vec![J(8, true)]);
        assert!(old.stopping(), "the edit stops it");
        q.submit(vec![J(7, true)]);
        assert!(q.has(7));
        let (again, new) = q.take(true).expect("sliced again");
        assert_eq!(again.0, 7);
        assert!(!new.stopping());
        // The old job ends only now: the new one goes on.
        q.finish(&old);
        assert!(q.has(7));
        assert_eq!(q.running.len(), 1);
        assert!(Arc::ptr_eq(&q.running[0].1, &new));
    }

    /// Switching to a plate that slices in the background makes its job
    /// the plate shown's (its preview is built, its pool raised) and the
    /// background starts nothing new meanwhile.
    #[test]
    fn a_plate_switched_to_while_it_slices_goes_first() {
        let mut q: Queue<J> = Queue::default();
        q.submit(vec![J(1, false), J(2, false)]);
        let (_, bg) = q.take(false).unwrap();
        assert!(!bg.front());
        // The user switches to plate 1: its key is now the plate shown's.
        assert!(q.submit(vec![J(1, true), J(2, false)]), "promoted");
        assert!(bg.front() && !bg.stopping());
        assert!(q.take(true).is_none(), "not sliced twice");
        assert!(q.take(false).is_none(), "the background waits for it");
        assert!(!q.submit(vec![J(1, true), J(2, false)]), "promoted once");
        assert!(q.finish(&bg), "no promoted job left: the pool goes back down");
        assert_eq!(q.take(false).map(|(j, _)| j.0), Some(2));
    }

    /// The room of "All plates": a preview past it is not built, the room
    /// stays for one that fits; closed, none is.
    #[test]
    fn the_gate_takes_only_what_fits() {
        let g = PathsGate::new(100);
        assert!(g.take(60));
        assert!(!g.take(60), "past the room");
        assert!(g.take(40));
        assert!(!g.take(1));
        g.set_room(10);
        g.spend(4);
        assert!(!g.take(10), "the active plate's came first");
        assert!(g.take(6));
        assert!(g.is_open());
        g.close();
        assert!(!g.is_open());
    }

    /// The plate shown has its own workers, and the background starts
    /// nothing while a job of it waits or runs.
    #[test]
    fn the_plate_shown_goes_first() {
        let mut q: Queue<J> = Queue::default();
        q.submit(vec![J(1, false), J(2, false), J(3, true)]);
        assert!(q.take(false).is_none(), "the background waits for the plate shown");
        let (j, f3) = q.take(true).unwrap();
        assert_eq!(j.0, 3);
        assert!(q.take(false).is_none(), "nor while it runs");
        assert!(q.take(true).is_none(), "the front workers take only the plate shown");
        q.deliver(3);
        q.finish(&f3);
        assert_eq!(q.take(false).map(|(j, _)| j.0), Some(1));
        // An edit of the plate shown while the background runs: a front
        // worker takes it at once, the background starts nothing new.
        q.submit(vec![J(4, true), J(2, false)]);
        assert!(q.take(false).is_none());
        let (j, f4) = q.take(true).unwrap();
        assert_eq!(j.0, 4);
        // A second edit: the first one's job stops and a front worker takes
        // the new one at once; the stopping job holds the background back
        // no more.
        q.submit(vec![J(5, true), J(2, false)]);
        assert!(f4.stopping());
        assert_eq!(q.take(true).map(|(j, _)| j.0), Some(5));
    }
}
