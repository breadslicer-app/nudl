//! One plate from objects to its package: Bambu's checks, slicing (each
//! filament's meshes apart), the prime tower, export and `nudl check`.
//! Shared by the app (`apps/gui/src/slicer.rs` includes this file with
//! `#[path]`, as it does `volumes.rs`) and `nudl slice --plate` /
//! `--all-plates`, so a plate gives the same package from either.
//!
//! The objects are in bed space: a plate's objects moved from where the
//! plate lies onto plate 1 ([`on_plate_one`]).

use std::sync::Arc;
use std::time::Instant;

use nudl_gcode::WriterOptions;
use nudl_model::{Object, WorldMesh};
use nudl_profile::{BedType, PrintConfig, RawConfig};
use rayon::prelude::*;

use super::volumes;

/// Several filaments (two or more slots): what each slot prints with and
/// which faces of each object it prints.
#[derive(Clone, Debug)]
pub(crate) struct MultiJob {
    /// Each slot's merged configuration (machine, process, that filament).
    pub(crate) slot_raws: Vec<RawConfig>,
    pub(crate) flush: Vec<f64>,
    /// Per object (parallel to the plate's objects): `(first face, slot)`
    /// runs.
    pub(crate) runs: Vec<Vec<(usize, usize)>>,
    /// Slot colours, for the preview by filament.
    pub(crate) colours: Vec<[u8; 4]>,
    pub(crate) by_filament: bool,
    /// Filament changes by height, `(z, slot)`, applied when the plate
    /// prints with one filament (see `nudl_gcode::multi::split_by_height`).
    pub(crate) height_changes: Vec<(f64, usize)>,
}

/// A plate to slice.
pub(crate) struct PlateInput<'a> {
    /// The plate's objects, in bed space.
    pub(crate) objects: &'a [Object],
    /// Their meshes in bed space, parallel to `objects`.
    pub(crate) meshes: &'a [Arc<WorldMesh>],
    pub(crate) raw: &'a RawConfig,
    pub(crate) bed: BedType,
    pub(crate) multi: Option<&'a MultiJob>,
    /// Stops the slice early (its result no longer wanted).
    pub(crate) cancel: nudl_engine::Cancel<'a>,
}

/// Why a plate was not sliced.
#[derive(Debug)]
pub(crate) enum Stop {
    /// The configuration does not make a print configuration.
    Config(String),
    /// Bambu Studio refuses it too (`nudl_profile::validate`).
    Refused(nudl_profile::Refusal),
    /// The engine or the writer failed.
    Failed(String),
    /// Nothing to print.
    Empty,
    /// Stopped early: [`PlateInput::cancel`] asked for it.
    Cancelled,
}

/// A plate sliced, ready to export.
pub(crate) struct Sliced {
    pub(crate) cfg: PrintConfig,
    /// The configuration, saying what was printed in place of what nudl
    /// lacks (`nudl_engine::record_substitutions`).
    pub(crate) raw: RawConfig,
    pub(crate) print: nudl_engine::SlicedPrint,
    /// The filament plan, with several filaments.
    pub(crate) plan: Option<nudl_gcode::multi::ToolPlan>,
    /// The prime tower the writer prints, and its last layer.
    pub(crate) tower: Option<(nudl_gcode::tower::Tower, usize)>,
    /// What Bambu Studio warns about before slicing.
    pub(crate) warnings: Vec<nudl_profile::PrintWarning>,
    /// Settings nudl does not apply, printed otherwise.
    pub(crate) substitutions: Vec<nudl_profile::Substitution>,
    /// Painted support enforcers, or enforcer volumes, with supports off.
    pub(crate) paint_supports_off: bool,
    pub(crate) volume_supports_off: bool,
    /// Supports on and manual but nothing painted to enforce.
    pub(crate) manual_unpainted: bool,
    pub(crate) merge_ms: f64,
    pub(crate) slice_ms: f64,
}

/// `objects` (on their plate, `offset` from plate 1) moved onto plate 1,
/// with their bed-space meshes: what slicing a plate takes. Their places are
/// rounded to the nanometre (the engine's unit), so a plate gives the same
/// G-code wherever it lies (`424 - 296` is not always `128` in floating
/// point). Meshes whose place does not change are kept.
pub(crate) fn on_plate_one(objects: &[Object], meshes: &[Arc<WorldMesh>], offset: [f64; 2]) -> (Vec<Object>, Vec<Arc<WorldMesh>>) {
    let nm = |v: f64| (v * 1e6).round() / 1e6;
    objects
        .par_iter()
        .zip(meshes)
        .map(|(o, w)| {
            let at = [nm(o.placement.position[0] - offset[0]), nm(o.placement.position[1] - offset[1])];
            if offset == [0.0, 0.0] && at == o.placement.position {
                return (o.clone(), w.clone());
            }
            let mut o = o.clone();
            o.placement.position = at;
            let w = Arc::new(o.world_mesh());
            (o, w)
        })
        .unzip()
}

/// The name a plate's package gives its objects: its object's, or the first
/// one's with how many more.
pub(crate) fn plate_name(objects: &[Object]) -> String {
    match objects {
        [] => String::new(),
        [o] => o.name.clone(),
        [o, rest @ ..] => format!("{} +{}", o.name, rest.len()),
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// The meshes to slice, per slot: one merged mesh with one filament.
fn by_slot(input: &PlateInput<'_>) -> Vec<(usize, sc_mesh_core::IndexedMesh)> {
    let Some(m) = input.multi else {
        return vec![(0, nudl_model::merge(input.meshes.iter().map(|w| &w.mesh)))];
    };
    let per: Vec<Vec<(usize, sc_mesh_core::IndexedMesh)>> = input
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

/// Bambu's checks, then the plate sliced (each filament's meshes apart and
/// merged in Bambu's order), and the prime tower it needs.
///
/// # Errors
///
/// See [`Stop`].
pub(crate) fn slice(input: &PlateInput<'_>) -> Result<Sliced, Stop> {
    let mut raw = input.raw.clone();
    let mut cfg = PrintConfig::from_raw(&raw, input.bed).map_err(|e| Stop::Config(e.to_string()))?;
    let t = Instant::now();
    let parts = by_slot(input);
    let merge_ms = ms(t);
    // Bambu's checks before slicing: refuse what it refuses, tell what it
    // warns about.
    let facts = nudl_profile::Plate {
        objects: input.objects.len(),
        filaments: parts.len(),
        multi_material_object: input.objects.iter().any(|o| o.slots().len() > 1 || o.has_volumes()),
        brim_ear_points: input.objects.iter().any(|o| o.brim_ears),
    };
    let warnings = nudl_profile::validate(&raw, input.bed, &facts).map_err(Stop::Refused)?;
    // Settings and patterns nudl lacks are printed otherwise: said, and
    // recorded in the package.
    let substitutions = nudl_engine::not_applied(&cfg, &raw, &facts);
    if !substitutions.is_empty() {
        nudl_engine::record_substitutions(&mut raw, &substitutions);
        if let Ok(c) = PrintConfig::from_raw(&raw, input.bed) {
            cfg = c;
        }
    }
    let t = Instant::now();
    // Every object, for what the engine decides per object (the auto
    // brim); one object needs nothing.
    let plate: Vec<nudl_engine::PlateObject> = if input.meshes.len() > 1 {
        input
            .meshes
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
    let paint = nudl_model::support_facets_by_slot(input.meshes.iter().zip(input.objects).enumerate().map(|(i, (w, o))| {
        let runs = input.multi.and_then(|m| m.runs.get(i)).map_or(ONE_SLOT, Vec::as_slice);
        (&w.mesh, &*o.support_paint, runs)
    }));
    let paint_supports_off = paint.iter().any(|(_, f)| nudl_engine::support_paint_note(&cfg, f).is_some());
    // Modifiers, negative and support volumes, as `nudl slice` takes them:
    // with one filament all of them; with several, each slot's.
    let bed_volumes: Vec<(usize, Vec<nudl_model::BedVolume>)> = input.objects.par_iter().map(|o| (o.slot(), o.bed_volumes())).collect();
    let slot_volumes: Vec<nudl_engine::Volumes> = if input.multi.is_some() {
        volumes::slot_volumes(&bed_volumes, parts.iter().map(|(s, _)| *s), &raw, input.bed)
    } else {
        vec![volumes::engine_volumes(bed_volumes.iter().flat_map(|(_, v)| v.iter()), &raw, input.bed, true)]
    };
    let volume_supports_off = slot_volumes.iter().any(|v| nudl_engine::support_volume_note(&cfg, v).is_some());
    let manual_unpainted = raw.bool_or("enable_support", false)
        && raw.str("support_type").is_some_and(|t| t.ends_with("(manual)"))
        && paint.iter().all(|(_, f)| f.enforcers.is_empty())
        && slot_volumes.iter().all(|v| v.enforcers.is_empty());
    let no_paint = nudl_engine::SupportFacets::default();
    let sliced: Vec<(usize, nudl_engine::SlicedPrint)> = parts
        .par_iter()
        .zip(&slot_volumes)
        .map(|((slot, mesh), volumes)| {
            let painted = paint.iter().find(|(s, _)| s == slot).map_or(&no_paint, |(_, f)| f);
            nudl_engine::slice_plate_until(mesh, &plate, painted, volumes, &cfg, input.cancel).map(|p| (*slot, p))
        })
        .collect::<Result<_, _>>()
        .map_err(|e| match e {
            nudl_engine::SliceError::Cancelled => Stop::Cancelled,
            e => Stop::Failed(e.to_string()),
        })?;
    let (print, plan) = match input.multi {
        Some(m) => {
            let sliced = nudl_gcode::multi::split_by_height(sliced, &m.height_changes);
            let (p, plan) = nudl_gcode::multi::merge(sliced, &m.flush, m.slot_raws.len());
            (p, Some(plan))
        }
        None => (sliced.into_iter().next().map(|(_, p)| p).unwrap_or_default(), None),
    };
    let slice_ms = ms(t);
    if print.layers.is_empty() {
        return Err(Stop::Empty);
    }
    let tower = match (input.multi, &plan) {
        (Some(m), Some(plan)) => tower_of(&raw, m, plan, &print),
        _ => None,
    };
    Ok(Sliced {
        cfg,
        raw,
        print,
        plan,
        tower,
        warnings,
        substitutions,
        paint_supports_off,
        volume_supports_off,
        manual_unpainted,
        merge_ms,
        slice_ms,
    })
}

/// The plate's G-code and package, as plate `plate` of its project.
/// `writer` gives the timelapse and the end lift; the object labels and the
/// settings not applied come from the plate.
///
/// # Errors
///
/// When the writer or the package fails.
pub(crate) fn export(
    input: &PlateInput<'_>,
    sliced: &Sliced,
    writer: &WriterOptions,
    name: &str,
    plate: nudl_gcode::Plate<'_>,
) -> Result<nudl_gcode::export::Exported, String> {
    // Every object, named, with its footprint: what the package lists.
    let objects: Vec<nudl_gcode::ObjectLabel> = input
        .objects
        .par_iter()
        .zip(input.meshes)
        .map(|(o, w)| nudl_gcode::ObjectLabel { name: o.name.clone(), hull: nudl_model::footprint_of(&w.mesh).hull })
        .collect();
    let options = WriterOptions {
        // Klipper's object label for a plate of one object (one filament).
        objects: match (objects.as_slice(), input.multi) {
            ([one], None) => vec![one.clone()],
            _ => Vec::new(),
        },
        not_applied: sliced.substitutions.clone(),
        ..writer.clone()
    };
    let multi = match (input.multi, &sliced.plan) {
        (Some(m), Some(plan)) => Some(nudl_gcode::MultiFilament {
            plan,
            slots: &m.slot_raws,
            flush: &m.flush,
        }),
        _ => None,
    };
    // The pictures are drawn from the meshes, each face in its slot's colour.
    let solids: Vec<nudl_gcode::thumbnail::Solid<'_>> = input
        .meshes
        .iter()
        .enumerate()
        .map(|(i, w)| nudl_gcode::thumbnail::Solid {
            mesh: &w.mesh,
            runs: input.multi.and_then(|m| m.runs.get(i)).map_or(&[][..], Vec::as_slice),
        })
        .collect();
    let plate = nudl_gcode::Plate { objects: &objects, solids: &solids, ..plate };
    nudl_gcode::export_plate(&sliced.print, &sliced.cfg, &sliced.raw, &options, name, multi.as_ref(), plate).map_err(|e| e.to_string())
}

/// What goes to the printer: Bambu Lab's printers take the `.gcode.3mf`,
/// others a plain `.gcode`, as Bambu Studio exports for them.
pub(crate) fn output_bytes(raw: &RawConfig, exported: nudl_gcode::export::Exported) -> Vec<u8> {
    if nudl_profile::is_bambu_machine(raw) { exported.package } else { exported.gcode.gcode }
}

/// `nudl check` on an output: whether it may print, and its first error
/// (or warning), empty when there is none.
pub(crate) fn check(bytes: &[u8]) -> (bool, String) {
    match nudl_check::check_bytes(bytes) {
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
    }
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
