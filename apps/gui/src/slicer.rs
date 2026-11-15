//! Slicing in the background. The UI sends a [`Job`] for every change (after
//! a short debounce); the worker always takes the newest job, and results of
//! a job that a newer one replaced are dropped.
//!
//! Each job posts 2 outcomes: the toolpath preview as soon as the engine is
//! done, then the exported package with its printer-safety check.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use nudl_gcode::WriterOptions;
use nudl_model::WorldMesh;
use nudl_profile::{BedType, PrintConfig, RawConfig};

use crate::geometry;
use crate::render::Vertex;

pub(crate) struct Job {
    pub(crate) generation: u64,
    /// The plate's objects in bed space, merged into one mesh for the
    /// engine on the worker.
    pub(crate) meshes: Vec<Arc<WorldMesh>>,
    pub(crate) raw: RawConfig,
    pub(crate) bed: BedType,
    pub(crate) name: String,
    /// When the change that caused the job happened.
    pub(crate) changed_at: Instant,
}

pub(crate) struct Preview {
    pub(crate) generation: u64,
    pub(crate) vertices: Vec<Vertex>,
    pub(crate) indices: Vec<u32>,
    pub(crate) layer_starts: Vec<u32>,
    pub(crate) layer_z: Vec<f64>,
    pub(crate) merge_ms: f64,
    pub(crate) slice_ms: f64,
    pub(crate) build_ms: f64,
    pub(crate) changed_at: Instant,
}

pub(crate) struct Exported {
    pub(crate) generation: u64,
    pub(crate) package: Arc<Vec<u8>>,
    pub(crate) time_s: f64,
    pub(crate) grams: f64,
    pub(crate) layers: usize,
    pub(crate) ok: bool,
    /// The first error (or warning) of the check, empty when there is none.
    pub(crate) finding: String,
    pub(crate) export_ms: f64,
    pub(crate) check_ms: f64,
}

pub(crate) enum Outcome {
    Preview(Box<Preview>),
    Exported(Box<Exported>),
    Failed { generation: u64, message: String },
}

/// Starts the worker thread. `latest` is the newest generation the UI has
/// asked for; `post` delivers outcomes to the UI thread.
pub(crate) fn spawn(latest: Arc<AtomicU64>, post: impl Fn(Outcome) + Send + 'static) -> Sender<Job> {
    let (tx, rx) = channel::<Job>();
    std::thread::Builder::new()
        .name("nudl-slicer".into())
        .spawn(move || run(&rx, &latest, &post))
        .ok();
    tx
}

fn run(rx: &Receiver<Job>, latest: &AtomicU64, post: &dyn Fn(Outcome)) {
    while let Ok(mut job) = rx.recv() {
        while let Ok(newer) = rx.try_recv() {
            job = newer;
        }
        let stale = |g: u64| g < latest.load(Ordering::Acquire);
        if stale(job.generation) {
            continue;
        }
        let g = job.generation;
        let cfg = match PrintConfig::from_raw(&job.raw, job.bed) {
            Ok(c) => c,
            Err(e) => {
                post(Outcome::Failed { generation: g, message: e.to_string() });
                continue;
            }
        };
        let t = Instant::now();
        let mesh = nudl_model::merge(job.meshes.iter().map(|m| &m.mesh));
        let merge_ms = ms(t);
        let t = Instant::now();
        let print = match nudl_engine::slice(&mesh, &cfg) {
            Ok(p) => p,
            Err(e) => {
                post(Outcome::Failed { generation: g, message: e.to_string() });
                continue;
            }
        };
        let slice_ms = ms(t);
        if stale(g) {
            continue;
        }
        let t = Instant::now();
        let (vertices, indices, layer_starts) = geometry::toolpath_mesh(&print);
        let layer_z = print.layers.iter().map(|l| l.print_z).collect();
        post(Outcome::Preview(Box::new(Preview {
            generation: g,
            vertices,
            indices,
            layer_starts,
            layer_z,
            merge_ms,
            slice_ms,
            build_ms: ms(t),
            changed_at: job.changed_at,
        })));

        let t = Instant::now();
        let exported = match nudl_gcode::export::export_gcode_3mf(
            &print,
            &cfg,
            &job.raw,
            &WriterOptions::default(),
            &job.name,
        ) {
            Ok(e) => e,
            Err(e) => {
                post(Outcome::Failed { generation: g, message: e.to_string() });
                continue;
            }
        };
        let export_ms = ms(t);
        let t = Instant::now();
        let (ok, finding) = match nudl_check::check_bytes(&exported.package) {
            Ok(report) => {
                let mut issues = report.issues.clone();
                issues.sort_by_key(|i| std::cmp::Reverse(i.severity));
                let first = issues
                    .iter()
                    .find(|i| i.severity >= nudl_check::Severity::Warning)
                    .map_or_else(String::new, |i| i.message.clone());
                (report.passes(), first)
            }
            Err(e) => (false, e.to_string()),
        };
        let s = &exported.gcode.stats;
        post(Outcome::Exported(Box::new(Exported {
            generation: g,
            time_s: s.total_time_s,
            grams: s.filament_weight_g,
            layers: s.layer_count,
            package: Arc::new(exported.package),
            ok,
            finding,
            export_ms,
            check_ms: ms(t),
        })));
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}
