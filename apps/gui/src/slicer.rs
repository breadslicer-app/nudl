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

/// The app's G-code: at the end the head rises 15 mm above the print, then
/// parks (Bambu's A1 end G-code rises 100 mm at 10 mm/s).
const WRITER_OPTIONS: WriterOptions = WriterOptions {
    timelapse: true,
    end_lift: Some(15.0),
    objects: Vec::new(),
    not_applied: Vec::new(),
};
use rayon::prelude::*;
use nudl_model::WorldMesh;
use nudl_profile::{BedType, PrintConfig, RawConfig};

use crate::geometry;
use crate::render::Vertex;

/// The engine's volumes from the objects' (`nudl slice` shares it).
#[path = "../../cli/src/volumes.rs"]
mod volumes;

/// Several filaments (two or more slots): what each slot prints with and
/// which faces of each object it prints.
pub(crate) struct MultiJob {
    /// Each slot's merged configuration (machine, process, that filament).
    pub(crate) slot_raws: Vec<RawConfig>,
    pub(crate) flush: Vec<f64>,
    /// Per object (parallel to `Job::meshes`): `(first face, slot)` runs.
    pub(crate) runs: Vec<Vec<(usize, usize)>>,
    /// Slot colours, for the preview by filament.
    pub(crate) colours: Vec<[u8; 4]>,
    pub(crate) by_filament: bool,
    /// Filament changes by height, `(z, slot)`, applied when the plate
    /// prints with one filament (see `nudl_gcode::multi::split_by_height`).
    pub(crate) height_changes: Vec<(f64, usize)>,
}

pub(crate) struct Job {
    pub(crate) generation: u64,
    pub(crate) multi: Option<MultiJob>,
    /// The plate's objects in bed space, merged into one mesh for the
    /// engine on the worker.
    pub(crate) meshes: Vec<Arc<WorldMesh>>,
    /// Each object's painted supports (parallel to `meshes`).
    pub(crate) support_paint: Vec<Arc<nudl_model::nudl_paint::PaintData>>,
    /// The plate's objects (parallel to `meshes`), for their modifiers,
    /// negative and support volumes, put on the bed on the worker.
    pub(crate) objects: Vec<nudl_model::Object>,
    pub(crate) raw: RawConfig,
    pub(crate) bed: BedType,
    pub(crate) name: String,
    /// When the change that caused the job happened.
    pub(crate) changed_at: Instant,
    /// The change was to the painted supports.
    pub(crate) from_paint: bool,
}

/// The prime tower's box: `(min, max)` corners, mm, and its height.
pub(crate) type TowerBox = ((f64, f64), (f64, f64), f64);

pub(crate) struct Preview {
    pub(crate) generation: u64,
    pub(crate) vertices: Vec<Vertex>,
    pub(crate) indices: Vec<u32>,
    pub(crate) layer_starts: Vec<u32>,
    pub(crate) layer_z: Vec<f64>,
    /// The prime tower, with its brim.
    pub(crate) tower: Option<TowerBox>,
    pub(crate) merge_ms: f64,
    pub(crate) slice_ms: f64,
    pub(crate) build_ms: f64,
    pub(crate) changed_at: Instant,
    pub(crate) from_paint: bool,
    /// Settings nudl could not honour, as shown to the user.
    pub(crate) notes: Vec<String>,
    /// The plate has painted support enforcers but supports are off.
    pub(crate) paint_supports_off: bool,
    /// The plate has support enforcer volumes but supports are off.
    pub(crate) volume_supports_off: bool,
    /// Supports are on and manual (`normal(manual)`, `tree(manual)`) but
    /// nothing is painted to enforce: nothing gets supports.
    pub(crate) manual_unpainted: bool,
}

pub(crate) struct Exported {
    pub(crate) generation: u64,
    pub(crate) package: Arc<Vec<u8>>,
    pub(crate) time_s: f64,
    pub(crate) grams: f64,
    /// Grams per slot used, `(slot, g)`, with several filaments.
    pub(crate) slot_grams: Vec<(usize, f64)>,
    pub(crate) changes: usize,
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
        let mut cfg = match PrintConfig::from_raw(&job.raw, job.bed) {
            Ok(c) => c,
            Err(e) => {
                post(Outcome::Failed { generation: g, message: e.to_string() });
                continue;
            }
        };
        let t = Instant::now();
        let parts = by_slot(&job);
        let merge_ms = ms(t);
        // Bambu's checks before slicing: refuse what it refuses, tell what
        // it warns about.
        let facts = nudl_profile::Plate {
            objects: job.objects.len(),
            filaments: parts.len(),
            multi_material_object: job.objects.iter().any(|o| o.slots().len() > 1 || o.has_volumes()),
            brim_ear_points: job.objects.iter().any(|o| o.brim_ears),
        };
        let warnings = match nudl_profile::validate(&job.raw, job.bed, &facts) {
            Ok(w) => w,
            Err(r) => {
                post(Outcome::Failed { generation: g, message: refusal_text(&r) });
                continue;
            }
        };
        // Settings and patterns nudl lacks are printed otherwise: say so,
        // and record what was used in the package.
        let substitutions = nudl_engine::not_applied(&cfg, &job.raw, &facts);
        if !substitutions.is_empty() {
            nudl_engine::record_substitutions(&mut job.raw, &substitutions);
            if let Ok(c) = PrintConfig::from_raw(&job.raw, job.bed) {
                cfg = c;
            }
        }
        let t = Instant::now();
        // Every object, for what the engine decides per object (the auto
        // brim); one object needs nothing.
        let plate: Vec<nudl_engine::PlateObject> = if job.meshes.len() > 1 {
            job.meshes
                .par_iter()
                .map(|w| nudl_engine::PlateObject {
                    footprint: nudl_model::footprint_of(&w.mesh).hull,
                    bounds: (w.min, w.max),
                })
                .collect()
        } else {
            Vec::new()
        };
        // Painted supports per slot (one filament: everything is slot 0).
        const ONE_SLOT: &[(usize, usize)] = &[(0, 0)];
        let paint = nudl_model::support_facets_by_slot(job.meshes.iter().zip(&job.support_paint).enumerate().map(|(i, (w, p))| {
            let runs = job.multi.as_ref().and_then(|m| m.runs.get(i)).map_or(ONE_SLOT, Vec::as_slice);
            (&w.mesh, &**p, runs)
        }));
        let paint_supports_off = paint.iter().any(|(_, f)| nudl_engine::support_paint_note(&cfg, f).is_some());
        // Modifiers, negative and support volumes, as `nudl slice` takes
        // them: with one filament all of them; with several, each slot's.
        let bed_volumes: Vec<(usize, Vec<nudl_model::BedVolume>)> =
            job.objects.par_iter().map(|o| (o.slot(), o.bed_volumes())).collect();
        let slot_volumes: Vec<nudl_engine::Volumes> = if job.multi.is_some() {
            volumes::slot_volumes(&bed_volumes, parts.iter().map(|(s, _)| *s), &job.raw, job.bed)
        } else {
            vec![volumes::engine_volumes(bed_volumes.iter().flat_map(|(_, v)| v.iter()), &job.raw, job.bed, true)]
        };
        let volume_supports_off = slot_volumes.iter().any(|v| nudl_engine::support_volume_note(&cfg, v).is_some());
        let manual_unpainted = job.raw.bool_or("enable_support", false)
            && job.raw.str("support_type").is_some_and(|t| t.ends_with("(manual)"))
            && paint.iter().all(|(_, f)| f.enforcers.is_empty())
            && slot_volumes.iter().all(|v| v.enforcers.is_empty());
        let no_paint = nudl_engine::SupportFacets::default();
        let sliced: Result<Vec<(usize, nudl_engine::SlicedPrint)>, _> = parts
            .par_iter()
            .zip(&slot_volumes)
            .map(|((slot, mesh), volumes)| {
                let painted = paint.iter().find(|(s, _)| s == slot).map_or(&no_paint, |(_, f)| f);
                nudl_engine::slice_plate_volumes(mesh, &plate, painted, volumes, &cfg).map(|p| (*slot, p))
            })
            .collect();
        let sliced = match sliced {
            Ok(p) => p,
            Err(e) => {
                post(Outcome::Failed { generation: g, message: e.to_string() });
                continue;
            }
        };
        let (print, plan) = match &job.multi {
            Some(m) => {
                let sliced = nudl_gcode::multi::split_by_height(sliced, &m.height_changes);
                let (p, plan) = nudl_gcode::multi::merge(sliced, &m.flush, m.slot_raws.len());
                (p, Some(plan))
            }
            None => (sliced.into_iter().next().map(|(_, p)| p).unwrap_or_default(), None),
        };
        let slice_ms = ms(t);
        if print.layers.is_empty() {
            post(Outcome::Failed { generation: g, message: "nothing to print".into() });
            continue;
        }
        let tower = match (&job.multi, &plan) {
            (Some(m), Some(plan)) => tower_of(&job.raw, m, plan, &print),
            _ => None,
        };
        if stale(g) {
            continue;
        }
        let t = Instant::now();
        let colours = match (&job.multi, &plan) {
            (Some(m), Some(plan)) if m.by_filament => Some((plan, m.colours.as_slice())),
            _ => None,
        };
        let tower_rect = tower.as_ref().map(|(t, top)| {
            let ((x0, y0), (x1, y1)) = ((t.x0, t.y0), (t.x0 + t.width, t.y0 + t.depth));
            (x0, y0, x1, y1, *top)
        });
        let (vertices, indices, layer_starts) = geometry::toolpath_mesh(&print, colours, tower_rect);
        let layer_z = print.layers.iter().map(|l| l.print_z).collect();
        post(Outcome::Preview(Box::new(Preview {
            generation: g,
            vertices,
            indices,
            layer_starts,
            layer_z,
            tower: tower.as_ref().map(|(t, top)| {
                let ((x0, y0), (x1, y1)) = t.bounds();
                ((x0, y0), (x1, y1), print.layers.get(*top).map_or(0.0, |l| l.print_z))
            }),
            merge_ms,
            slice_ms,
            build_ms: ms(t),
            changed_at: job.changed_at,
            from_paint: job.from_paint,
            notes: warnings
                .iter()
                .map(warning_text)
                .chain(substitutions.iter().map(|s| {
                    let used = format!("{} = {}", s.key, s.used);
                    crate::i18n::fill(crate::i18n::tr("{} = {}: nudl does not have it yet, it prints with {}."), &[&s.key, &s.requested, &used])
                }))
                .collect(),
            paint_supports_off,
            volume_supports_off,
            manual_unpainted,
        })));

        let t = Instant::now();
        let exported = match (&job.multi, &plan) {
            (Some(m), Some(plan)) => nudl_gcode::export::export_gcode_3mf_multi(
                &print,
                &cfg,
                &job.raw,
                &WriterOptions {
                    not_applied: substitutions.clone(),
                    ..WRITER_OPTIONS
                },
                &job.name,
                &nudl_gcode::MultiFilament {
                    plan,
                    slots: &m.slot_raws,
                    flush: &m.flush,
                },
            ),
            _ => {
                // Klipper's object label for a plate of one object.
                let options = WriterOptions {
                    objects: match (job.objects.as_slice(), job.meshes.as_slice()) {
                        ([o], [w]) => vec![nudl_gcode::ObjectLabel {
                            name: o.name.clone(),
                            hull: nudl_model::footprint_of(&w.mesh).hull,
                        }],
                        _ => Vec::new(),
                    },
                    not_applied: substitutions.clone(),
                    ..WRITER_OPTIONS
                };
                nudl_gcode::export::export_gcode_3mf(&print, &cfg, &job.raw, &options, &job.name)
            }
        };
        let exported = match exported {
            Ok(e) => e,
            Err(e) => {
                post(Outcome::Failed { generation: g, message: e.to_string() });
                continue;
            }
        };
        let export_ms = ms(t);
        let t = Instant::now();
        // Bambu Lab's printers take the .gcode.3mf; others a plain .gcode,
        // as Bambu Studio exports for them.
        let bytes = if nudl_profile::is_bambu_machine(&job.raw) { exported.package } else { exported.gcode.gcode.clone() };
        let (ok, finding) = match nudl_check::check_bytes(&bytes) {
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
            slot_grams: plan.as_ref().map_or_else(Vec::new, |p| {
                p.used()
                    .into_iter()
                    .map(|i| (i, s.filament_weights_g.get(i).copied().unwrap_or(0.0)))
                    .collect()
            }),
            changes: s.tool_changes,
            layers: s.layer_count,
            package: Arc::new(bytes),
            ok,
            finding,
            export_ms,
            check_ms: ms(t),
        })));
    }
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
        W::BrimEarsNonePlaced => {
            tr("Brim ears: no ears are placed on the model, so no brim is printed (as in Bambu Studio). Pick an outer brim for one.").to_owned()
        }
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// The meshes to slice, per slot: one merged mesh with one filament.
fn by_slot(job: &Job) -> Vec<(usize, sc_mesh_core::IndexedMesh)> {
    let Some(m) = &job.multi else {
        return vec![(0, nudl_model::merge(job.meshes.iter().map(|w| &w.mesh)))];
    };
    let per: Vec<Vec<(usize, sc_mesh_core::IndexedMesh)>> = job
        .meshes
        .par_iter()
        .zip(&m.runs)
        .map(|(w, runs)| nudl_model::split_by_slot(&w.mesh, runs))
        .collect();
    let mut slots: Vec<usize> = per.iter().flatten().map(|(s, _)| *s).collect();
    slots.sort_unstable();
    slots.dedup();
    slots
        .into_iter()
        .map(|s| (s, nudl_model::merge(per.iter().flatten().filter(|(k, _)| *k == s).map(|(_, m)| m))))
        .collect()
}

/// The prime tower the writer will print, and its last layer.
fn tower_of(
    raw: &RawConfig,
    m: &MultiJob,
    plan: &nudl_gcode::multi::ToolPlan,
    print: &nudl_engine::SlicedPrint,
) -> Option<(nudl_gcode::tower::Tower, usize)> {
    let mut cur = plan.first_filament;
    let changes: Vec<usize> = plan
        .runs
        .iter()
        .map(|layer| {
            let mut n = 0;
            for &(_, f) in layer {
                if f != cur {
                    n += 1;
                    cur = f;
                }
            }
            n
        })
        .collect();
    let heights: Vec<f64> = print.layers.iter().map(|l| l.height).collect();
    let prime = m
        .slot_raws
        .iter()
        .map(|r| r.f64_or("filament_prime_volume", 30.0))
        .fold(0.0, f64::max);
    let t = nudl_gcode::tower::Tower::plan(raw, &changes, &heights, prime)?;
    let top = t.top_layer;
    Some((t, top))
}
