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
//! The plate shown comes first: one worker takes only its jobs (an edit
//! never waits for a worker to free up), the others take the rest on a
//! pool of their own whose threads run at a low priority (the plate shown
//! slices on the shared pool and gets the cores first), and they start
//! nothing new while a job of the plate shown waits or runs. A key stays
//! taken from its start until the UI says it stored the result
//! ([`Slicer::stored`]), so a submit in between never slices it twice.

use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use nudl_gcode::WriterOptions;
use nudl_model::{Object, WorldMesh};
use nudl_profile::{BedType, RawConfig};

use crate::geometry;
use crate::render::Vertex;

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
};

/// One plate to slice.
pub(crate) struct Job {
    /// The plate's content key (`app/plates.rs`): what its result is kept
    /// under.
    pub(crate) key: u64,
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
    pub(crate) raw: RawConfig,
    pub(crate) bed: BedType,
    pub(crate) name: String,
    /// Build the toolpath preview: the plate shown.
    pub(crate) preview: bool,
    /// When the change that caused the job happened.
    pub(crate) changed_at: Instant,
    /// The change was to the painted supports.
    pub(crate) from_paint: bool,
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
    pub(crate) vertices: Vec<Vertex>,
    pub(crate) indices: Vec<u32>,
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

/// What waits and what runs.
struct Queue<J> {
    /// Most wanted first.
    pending: Vec<J>,
    /// Keys being sliced, and whether each is the plate shown's.
    running: Vec<(u64, bool)>,
    /// Keys whose result is posted but not yet stored by the UI: not
    /// sliced again meanwhile.
    delivered: HashSet<u64>,
    /// Keys the UI still wants; a running job whose key left stops.
    wanted: HashSet<u64>,
}

impl<J> Default for Queue<J> {
    fn default() -> Self {
        Self { pending: Vec::new(), running: Vec::new(), delivered: HashSet::new(), wanted: HashSet::new() }
    }
}

impl<J: Queued> Queue<J> {
    /// The jobs wanted now, most wanted first: they replace what waits. A
    /// key being sliced, or sliced and not yet stored, is not started again.
    fn submit(&mut self, jobs: Vec<J>) {
        self.wanted = jobs.iter().map(Queued::key).collect();
        let (running, delivered) = (&self.running, &self.delivered);
        self.pending = jobs
            .into_iter()
            .filter(|j| !running.iter().any(|r| r.0 == j.key()) && !delivered.contains(&j.key()))
            .collect();
    }

    /// The next job for a worker: the front worker takes only the plate
    /// shown's; the others take the rest, and nothing while a job of the
    /// plate shown waits or runs.
    fn take(&mut self, front: bool) -> Option<J> {
        let at = if front {
            self.pending.iter().position(Queued::front)?
        } else {
            if self.running.iter().any(|r| r.1) || self.pending.iter().any(Queued::front) {
                return None;
            }
            self.pending.iter().position(|j| !j.front())?
        };
        let job = self.pending.remove(at);
        self.running.push((job.key(), job.front()));
        Some(job)
    }

    /// A job's result (or its failure) is about to go to the UI, which
    /// says when it stored it ([`Slicer::stored`]): marked before it goes,
    /// so the UI can never store it first.
    fn deliver(&mut self, key: u64) {
        self.delivered.insert(key);
    }

    /// A job ended (done, or stopped because its key is no longer wanted).
    fn finish(&mut self, key: u64) {
        if let Some(i) = self.running.iter().position(|r| r.0 == key) {
            self.running.remove(i);
        }
        self.wanted.remove(&key);
    }

    /// Whether a key waits, runs, or has its result on the way.
    fn has(&self, key: u64) -> bool {
        self.wanted.contains(&key) || self.delivered.contains(&key)
    }
}

struct Shared {
    queue: Mutex<Queue<Job>>,
    ready: Condvar,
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
/// slices' threads): Windows' lowest priority, nice 10 on Android.
fn lower_priority() {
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
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST);
        }
    }
    #[cfg(target_os = "android")]
    {
        // Safe: Linux sets the calling thread's nice value with `who` 0.
        #[allow(unsafe_code)]
        unsafe {
            let _ = libc::setpriority(libc::PRIO_PROCESS, 0, 10);
        }
    }
}

impl Slicer {
    /// Starts the workers; `post` delivers outcomes to the UI thread.
    pub(crate) fn spawn(post: impl Fn(Outcome) + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            ready: Condvar::new(),
        });
        let post: Arc<dyn Fn(Outcome) + Send + Sync> = Arc::new(post);
        // The background slices' own pool, its threads at a low priority.
        let cores = std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(cores)
            .thread_name(|n| format!("nudl-slice-bg-{n}"))
            .start_handler(|_| lower_priority())
            .build()
            .ok()
            .map(Arc::new);
        for n in 0..=workers() {
            let shared = shared.clone();
            let post = post.clone();
            let pool = pool.clone();
            let front = n == 0;
            let _ = std::thread::Builder::new()
                .name(if front { "nudl-slicer-front".into() } else { format!("nudl-slicer-{n}") })
                .spawn(move || {
                    if !front {
                        lower_priority();
                    }
                    worker(&shared, &*post, front, pool.as_deref().filter(|_| !front));
                });
        }
        Self { shared }
    }

    /// The plates to slice, most wanted first (the plate shown): replaces
    /// what waits. A key already being sliced is not started again; a job
    /// whose key is not among these stops at its next step.
    pub(crate) fn submit(&self, jobs: Vec<Job>) {
        let Ok(mut q) = self.shared.queue.lock() else { return };
        q.submit(jobs);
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

fn worker(shared: &Shared, post: &(dyn Fn(Outcome) + Send + Sync), front: bool, pool: Option<&rayon::ThreadPool>) {
    loop {
        let job = {
            let Ok(mut q) = shared.queue.lock() else { return };
            loop {
                if let Some(job) = q.take(front) {
                    break job;
                }
                q = match shared.ready.wait(q) {
                    Ok(q) => q,
                    Err(_) => return,
                };
            }
        };
        let key = job.key;
        let wanted = || shared.queue.lock().is_ok_and(|q| q.wanted.contains(&key));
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
            Some(pool) => pool.install(|| run(job, &wanted, &send)),
            None => run(job, &wanted, &send),
        }
        if let Ok(mut q) = shared.queue.lock() {
            q.finish(key);
        }
        // The plate shown's job ended: the background may start again.
        shared.ready.notify_all();
    }
}

/// Slices one plate, unless its key is no longer wanted.
fn run(job: Job, wanted: &dyn Fn() -> bool, post: &dyn Fn(Outcome)) {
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
    };
    let sliced = match plate_job::slice(&input) {
        Ok(s) => s,
        Err(stop) => {
            let message = match stop {
                plate_job::Stop::Config(m) | plate_job::Stop::Failed(m) => m,
                plate_job::Stop::Refused(r) => refusal_text(&r),
                plate_job::Stop::Empty => crate::i18n::tr("Nothing to print.").to_owned(),
            };
            post(Outcome::Failed { key, message });
            return;
        }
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
                crate::i18n::fill(crate::i18n::tr("{} = {}: nudl does not have it yet, it prints with {}."), &[&s.key, &s.requested, &used])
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
    if job.preview {
        let t = Instant::now();
        let colours = match (&job.multi, &sliced.plan) {
            (Some(m), Some(plan)) if m.by_filament => Some((plan, m.colours.as_slice())),
            _ => None,
        };
        let tower_rect = sliced.tower.as_ref().map(|(t, top)| (t.x0, t.y0, t.x0 + t.width, t.y0 + t.depth, *top));
        let (vertices, indices, layer_starts) = geometry::toolpath_mesh(&sliced.print, colours, tower_rect);
        post(Outcome::Preview(Box::new(Preview {
            key,
            vertices,
            indices,
            layer_starts,
            layer_z: layer_z.clone(),
            tower,
            merge_ms: sliced.merge_ms,
            slice_ms: sliced.slice_ms,
            build_ms: ms(t),
            changed_at: job.changed_at,
            from_paint: job.from_paint,
            told: told.clone(),
        })));
    }
    if !wanted() {
        return;
    }
    let t = Instant::now();
    let plate = nudl_gcode::Plate {
        number: job.plate + 1,
        name: &job.plate_name,
    };
    let exported = match plate_job::export(&input, &sliced, &WRITER_OPTIONS, &job.name, plate) {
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
        slice_ms: sliced.slice_ms,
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
        }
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
        let job = q.take(true).unwrap();
        assert!(q.take(true).is_none());
        // Done and posted; the UI asks again before it stored it.
        q.deliver(job.0);
        q.finish(job.0);
        q.submit(vec![J(7, true)]);
        assert!(q.take(true).is_none(), "sliced twice");
        assert!(q.has(7));
        // Stored: wanted again later (its result was dropped), it slices.
        q.delivered.remove(&7);
        q.submit(vec![J(7, true)]);
        assert!(q.take(true).is_some());
        // A job that stopped (not wanted any more) posted nothing: free at
        // once.
        q.finish(7);
        q.submit(vec![J(7, true)]);
        assert!(q.take(true).is_some());
    }

    /// The plate shown has its own worker, and the background starts
    /// nothing while a job of it waits or runs.
    #[test]
    fn the_plate_shown_goes_first() {
        let mut q: Queue<J> = Queue::default();
        q.submit(vec![J(1, false), J(2, false), J(3, true)]);
        assert!(q.take(false).is_none(), "the background waits for the plate shown");
        assert_eq!(q.take(true).map(|j| j.0), Some(3));
        assert!(q.take(false).is_none(), "nor while it runs");
        assert!(q.take(true).is_none(), "the front worker takes only the plate shown");
        q.deliver(3);
        q.finish(3);
        assert_eq!(q.take(false).map(|j| j.0), Some(1));
        // An edit of the plate shown while the background runs: the front
        // worker takes it at once, the background starts nothing new.
        q.submit(vec![J(4, true), J(2, false)]);
        assert!(q.take(false).is_none());
        assert_eq!(q.take(true).map(|j| j.0), Some(4));
    }
}
