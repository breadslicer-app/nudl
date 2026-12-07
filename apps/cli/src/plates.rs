//! `nudl slice` of a project's plates: `--plate N` (Bambu's export of plate
//! n: its files `Metadata/plate_<n>.*`, every plate listed) and
//! `--all-plates` (Bambu's export all; also what a project of several plates
//! slices without either, as Bambu's CLI `--slice 0`). Each plate goes
//! through `plate_job.rs`, the app's own steps, the plates in parallel;
//! their packages merge into one (`nudl_bambu::package::merge_packages`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use nudl_gcode::WriterOptions;
use nudl_model::plates::{PlateLayout, load_project};
use nudl_profile::{PrintConfig, ProfileSet};
use rayon::prelude::*;

use super::plate_job::{self, MultiJob, PlateInput, Stop};
use super::{SliceArgs, apply_sets, hms, ms, parse_slot};

/// A plate sliced: its number, what went in, and its package.
struct Done {
    plate: usize,
    name: String,
    objects: usize,
    exported: nudl_gcode::export::Exported,
    notes: Vec<String>,
}

pub(crate) fn slice_plates(a: &SliceArgs, set: &ProfileSet, t_total: Instant) -> Result<()> {
    let slots: Vec<nudl_profile::Slot> = a.filaments.iter().map(|s| parse_slot(s, set)).collect::<Result<_>>()?;
    let mut raw = if slots.len() > 1 { set.merged_slots(&slots) } else { set.merged() };
    apply_sets(&mut raw, &a.sets);
    let cfg = PrintConfig::from_raw(&raw, a.bed)?;
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for &(x, y) in &cfg.bed_shape {
        lo = [lo[0].min(x), lo[1].min(y)];
        hi = [hi[0].max(x), hi[1].max(y)];
    }
    if lo[0] > hi[0] {
        (lo, hi) = ([0.0, 0.0], [256.0, 256.0]);
    }
    let layout = PlateLayout::new(lo, hi);
    let t = Instant::now();
    let mut project = load_project(&a.model, &layout)?;
    for note in project.notes.iter().chain(&nudl_model::repair_notes(&project.objects)) {
        eprintln!("note: {note}");
    }
    // Objects' own settings that only the plate's print with (the writer's).
    let object_only = nudl_model::volumes::object_only_settings(
        project.objects.iter().map(|o| (o.name.as_str(), o.settings.as_slice(), o.layer_ranges.as_slice())),
    );
    for (name, keys) in &object_only {
        eprintln!("note: {name}: its own {} not applied (nudl prints them with the plate's)", keys.join(", "));
    }
    for (o, &f) in project.objects.iter_mut().zip(&a.object_filaments) {
        o.set_filament(f.max(1) - 1);
    }
    let n_slots = slots.len().max(1);
    for o in &mut project.objects {
        o.clamp_slots(n_slots);
    }
    let world: Vec<Arc<nudl_model::WorldMesh>> = project.objects.par_iter().map(|o| Arc::new(o.world_mesh())).collect();
    let t_load = t.elapsed();
    let count = project.plates.len().max(1);
    let which: Vec<usize> = match a.plate {
        Some(n) if n >= 1 && n <= count => vec![n - 1],
        Some(n) => bail!("{} has {count} plate(s): there is no plate {n}", a.model.display()),
        None => (0..count).collect(),
    };
    let top = raw.f64_or("printable_height", 250.0);
    let plate_of: Vec<Option<usize>> = world.iter().map(|w| layout.plate_of(count, w.min, w.max)).collect();
    let printed = |p: usize| -> Vec<usize> {
        (0..project.objects.len())
            .filter(|&i| plate_of[i] == Some(p) && layout.holds(p, world[i].min, world[i].max, top))
            .collect()
    };
    for p in &which {
        let off = (0..project.objects.len()).filter(|&i| plate_of[i] == Some(*p)).count() - printed(*p).len();
        if off > 0 {
            eprintln!("warning: plate {}: {off} object(s) over the plate's edge or too tall are not printed", p + 1);
        }
    }
    let outside = plate_of.iter().filter(|p| p.is_none()).count();
    if outside > 0 {
        eprintln!("note: {outside} object(s) on no plate are not printed");
    }
    // Several filaments: each slot's configuration, the flush matrix.
    let multi_base = (slots.len() > 1).then(|| {
        let slot_raws: Vec<nudl_profile::RawConfig> = slots
            .iter()
            .map(|s| {
                let mut r = set.merged_with(&s.filament);
                apply_sets(&mut r, &a.sets);
                r
            })
            .collect();
        (slot_raws, set.flush_matrix(&slots))
    });
    let writer = WriterOptions {
        timelapse: a.timelapse,
        end_lift: a.end_lift,
        ..WriterOptions::default()
    };
    let t = Instant::now();
    let done: Vec<Result<Option<Done>>> = which
        .par_iter()
        .map(|&p| {
            let on = printed(p);
            if on.is_empty() {
                return Ok(None);
            }
            let objects: Vec<nudl_model::Object> = on.iter().map(|&i| project.objects[i].clone()).collect();
            let meshes: Vec<Arc<nudl_model::WorldMesh>> = on.iter().map(|&i| world[i].clone()).collect();
            let (objects, meshes) = plate_job::on_plate_one(&objects, &meshes, layout.offset(p));
            // The plate's G-code by layer and filament changes by height.
            let codes = project.plates.get(p).map(|i| i.custom_gcodes.clone()).unwrap_or_default();
            let object_filaments = plate_job::object_filaments(&objects);
            let height_changes = codes.tool_changes(slots.len(), object_filaments);
            super::tool_change_notes(&codes, slots.len(), object_filaments, &format!("plate {}: ", p + 1));
            let writer = WriterOptions {
                custom_mode: nudl_model::custom_gcode::Mode::of_print(slots.len(), object_filaments),
                custom_gcodes: codes,
                ..writer.clone()
            };
            let multi = multi_base.as_ref().map(|(slot_raws, flush)| MultiJob {
                slot_raws: slot_raws.clone(),
                flush: flush.clone(),
                runs: objects.iter().map(|o| o.filaments.clone()).collect(),
                colours: Vec::new(),
                by_filament: false,
                height_changes,
            });
            let input = PlateInput {
                objects: &objects,
                meshes: &meshes,
                raw: &raw,
                bed: a.bed,
                multi: multi.as_ref(),
                cancel: nudl_engine::Cancel::NEVER,
            };
            let sliced = plate_job::slice(&input).map_err(|stop| match stop {
                Stop::Refused(r) => anyhow::anyhow!("plate {}: Bambu Studio does not slice this either: {r}", p + 1),
                Stop::Config(m) | Stop::Failed(m) => anyhow::anyhow!("plate {}: {m}", p + 1),
                Stop::Empty => anyhow::anyhow!("plate {}: nothing to print", p + 1),
                Stop::Cancelled => anyhow::anyhow!("plate {}: stopped", p + 1),
            })?;
            let notes: Vec<String> = sliced
                .warnings
                .iter()
                .map(ToString::to_string)
                .chain(sliced.substitutions.iter().map(ToString::to_string))
                .collect();
            let name = plate_job::plate_name(&objects);
            let plate_name = project.plates.get(p).map(|i| i.name.as_str()).unwrap_or("");
            let exported = plate_job::export(&input, &sliced, &writer, &name, nudl_gcode::Plate::new(p + 1, plate_name))
                .map_err(|e| anyhow::anyhow!("plate {}: {e}", p + 1))?;
            Ok(Some(Done {
                plate: p,
                name,
                objects: objects.len(),
                exported,
                notes,
            }))
        })
        .collect();
    let done: Vec<Done> = done.into_iter().collect::<Result<Vec<_>>>()?.into_iter().flatten().collect();
    if done.is_empty() {
        bail!("nothing to print on the plate(s) asked for");
    }
    let t_slice = t.elapsed();
    for d in &done {
        for n in &d.notes {
            eprintln!("warning: plate {}: {n}", d.plate + 1);
        }
    }
    // One package: the plate asked for (every plate listed), or all of them.
    let t = Instant::now();
    let names: Vec<String> = project.plates.iter().map(|p| p.name.clone()).collect();
    let listed: Vec<nudl_gcode::export::MergePlate<'_>> = (0..count)
        .map(|p| nudl_gcode::export::MergePlate {
            plate: p + 1,
            name: names.get(p).map_or("", String::as_str),
            sliced: done.iter().find(|d| d.plate == p).map(|d| (d.exported.package.as_slice(), &d.exported.info)),
        })
        .collect();
    let package = nudl_gcode::export::merge_packages(&listed).context("cannot write the .gcode.3mf")?;
    let t_export = t.elapsed();
    let output = a.output.clone().unwrap_or_else(|| super::default_output(&a.model));
    std::fs::write(&output, &package).with_context(|| format!("cannot write {}", output.display()))?;
    if let Some(g) = &a.gcode {
        for d in &done {
            let path = if done.len() == 1 { g.clone() } else { plate_gcode_path(g, d.plate + 1) };
            std::fs::write(&path, &d.exported.gcode.gcode).with_context(|| format!("cannot write {}", path.display()))?;
        }
    }
    outln!("{}", output.display());
    for d in &done {
        let s = &d.exported.gcode.stats;
        outln!(
            "  plate {} ({}, {} object(s)): {} layers, {:.2} g, {} estimated",
            d.plate + 1,
            d.name,
            d.objects,
            s.layer_count,
            s.filament_weight_g,
            hms(s.total_time_s)
        );
    }
    outln!(
        "  {} plate(s), {} KB; load {}  slice {}  merge {}  total {}",
        done.len(),
        package.len() / 1024,
        ms(t_load),
        ms(t_slice),
        ms(t_export),
        ms(t_total.elapsed())
    );
    if a.check {
        let report = nudl_check::check_bytes(&package)?;
        if report.passes() {
            outln!("  check: OK to print ({} warnings)", report.count(nudl_check::Severity::Warning));
        } else {
            out!("{}", nudl_check::compare::render_check(&output.display().to_string(), &report));
            bail!(
                "the output failed the printer-safety check ({} errors); do not print it",
                report.count(nudl_check::Severity::Error)
            );
        }
    }
    Ok(())
}

/// `out.gcode` -> `out_plate_3.gcode`.
fn plate_gcode_path(g: &std::path::Path, n: usize) -> PathBuf {
    let stem = g.file_stem().and_then(|s| s.to_str()).unwrap_or("plate");
    let ext = g.extension().and_then(|s| s.to_str()).unwrap_or("gcode");
    g.with_file_name(format!("{stem}_plate_{n}.{ext}"))
}

/// Whether `model` is a project of several plates (sliced plate by plate
/// even without `--plate` / `--all-plates`).
pub(crate) fn has_plates(model: &std::path::Path) -> bool {
    nudl_model::is_project_file(model) && nudl_model::plates::read_plates(model).is_some_and(|f| f.plates.len() > 1)
}
