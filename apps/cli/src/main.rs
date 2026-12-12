//! `nudl`: slice a model into a Bambu `.gcode.3mf` from the command line.


// mimalloc: the engine allocates many small polygons from many threads; the
// system allocator costs ~15% of slice time there.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// `print!` that ignores a closed stdout (for example `nudl ... | head`).
macro_rules! out {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let _ = write!(std::io::stdout().lock(), $($t)*);
    }};
}

/// `println!` that ignores a closed stdout.
macro_rules! outln {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout().lock(), $($t)*);
    }};
}

mod bridge;
// Shared with the app (`apps/gui/src/slicer.rs`), which reads what the CLI does not.
#[allow(dead_code)]
mod plate_job;
#[cfg(test)]
mod plate_job_tests;
mod plates;
mod printers;
mod volumes;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use nudl_gcode::WriterOptions;
use nudl_profile::{BedType, Kind, PrintConfig, ProfileSet, VendorDir};

const USAGE: &str = "\
nudl: a fast FDM slicer for Bambu Lab printers

USAGE:
  nudl slice <model.stl|.obj|.3mf|.bread> [options]
  nudl bench <model> [--runs N] [options]
  nudl profiles import <Bambu vendor dir|bundled> <out dir> [machine] [process] [filament]
  nudl profiles list [machine|process|filament] [--for <machine>]
  nudl profiles defaults <machine>   (the process and filament it starts with)
  nudl profiles vendor <machine>     (BBL, Creality...)
  nudl profiles import-file <preset.json|.bbscfg|.bbsflmt|.zip>...   (into %APPDATA%/nudl/presets)
  nudl profiles delete-imported <machine|process|filament> <name>
  nudl check <file.gcode.3mf|.gcode>...
  nudl compare <reference> <candidate> [--strict] [--rounding <mm>]
  nudl printers | send | status    Print over the LAN (`nudl printers` for help)
  nudl bridge | remote             The daemon that keeps the printers connected (`nudl bridge help`)

CHECK / COMPARE:
  Checks what would make a print fail (package integrity, MD5, extrusion
  outside the bed or in the air, cold extrusion, layer counts, flow limits...).
  Exit code 1 when a file should not be printed. `compare` also lists what
  must match the reference (printer, nozzle, start/end G-code, commands) and
  what changed (time, filament, travel, retractions, size). --strict fails
  on warnings too.

SLICE OPTIONS:
  -o, --output <file>    Output .gcode.3mf (default: next to the model)
      --gcode <file>     Also write the plain G-code
      --profiles <dir>   Flattened machine.json/process.json/filament.json
                         (default: bundled A1 0.4 / 0.20mm Standard / PLA Basic)
      --machine <name>   A profile by name: Bambu's system profiles (bundled
      --process <name>   in nudl) or your own Bambu Studio presets (replaces
      --filament <name>  that one of the bundled or --profiles set). A new
                         machine alone brings the same process and filament
                         for it (e.g. --machine \"Bambu Lab A1 mini 0.4 nozzle\")
      --bed <plate>      textured (default), smooth, cool, engineering
      --set key=value    Override a profile option (repeatable), e.g. --set sparse_infill_density=20%
      --no-timelapse     Leave out the timelapse moves
      --end-lift <mm>    Rise this far above the print at the end, then park
                         (default: the profile's end G-code, 100 mm on the A1)
      --no-check         Skip the printer-safety check of the output
                         (on by default; exit code 1 when it fails)
      --no-caliper       Repair a broken mesh with nudl's own repair only
                         (by default Caliper repairs it first when installed)
      --center X,Y       Where to place the model on the bed, mm (default: bed centre)
      --filaments <list> AMS slots, comma-separated: a colour (#RRGGBB, the
                         profile's filament in that colour), a filament
                         .json, or file.json@#RRGGBB. Two or more slots slice
                         each object with its filament (a 3MF's own
                         assignment, mapped onto these slots), with filament
                         changes and a prime tower.
      --object-filaments 1,2,..  Slot of each object of the model, in file order
      --plate <n>        A project's plate n alone, as Bambu Studio exports one
                         plate: its files are Metadata/plate_<n>.* and every
                         plate is listed
      --all-plates       Every plate of the project in one .gcode.3mf, as
                         Bambu's export all (what a project of several plates
                         slices without --plate); with --gcode, one
                         <name>_plate_<n>.gcode each
";

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("slice") => slice_cmd(&args[1..], false),
        Some("bench") => slice_cmd(&args[1..], true),
        Some("profiles") if args.get(1).map(String::as_str) == Some("import") => {
            profiles_import(&args[2..])
        }
        Some("profiles") if args.get(1).map(String::as_str) == Some("list") => profiles_list(&args[2..]),
        Some("profiles") if args.get(1).map(String::as_str) == Some("defaults") => profiles_defaults(&args[2..]),
        Some("profiles") if args.get(1).map(String::as_str) == Some("vendor") => {
            let machine = args.get(2).context("usage: nudl profiles vendor <machine>")?;
            let vendor = VendorDir::standard().system_vendor(Kind::Machine, machine);
            outln!("{}", vendor.with_context(|| format!("{machine:?} is not a system machine"))?);
            Ok(())
        }
        Some("profiles") if args.get(1).map(String::as_str) == Some("import-file") => profiles_import_file(&args[2..]),
        Some("profiles") if args.get(1).map(String::as_str) == Some("delete-imported") => {
            profiles_delete_imported(&args[2..])
        }
        Some("check") => check_cmd(&args[1..]),
        Some("compare") => compare_cmd(&args[1..]),
        Some("printers") => printers::printers_cmd(&args[1..]),
        Some("send") => printers::send_cmd(&args[1..]),
        Some("status") => printers::status_cmd(&args[1..]),
        Some("bridge") => bridge::bridge_cmd(&args[1..]),
        Some("remote") => bridge::remote_cmd(&args[1..]),
        Some("-h" | "--help" | "help") | None => {
            out!("{USAGE}");
            Ok(())
        }
        Some(other) => bail!("unknown command {other:?}\n\n{USAGE}"),
    }
}

#[derive(Debug)]
struct SliceArgs {
    model: PathBuf,
    output: Option<PathBuf>,
    gcode: Option<PathBuf>,
    profiles: Option<PathBuf>,
    /// `--machine`, `--process`, `--filament`: profiles by name from the installed Bambu Studio.
    named: [Option<String>; 3],
    bed: BedType,
    /// `--bed` was given (else the printer's first plate when it does not
    /// take the Textured PEI).
    bed_given: bool,
    sets: Vec<(String, String)>,
    timelapse: bool,
    end_lift: Option<f64>,
    center: Option<(f64, f64)>,
    runs: usize,
    check: bool,
    /// A broken mesh goes to Caliper first when it is installed.
    caliper: bool,
    filaments: Vec<String>,
    object_filaments: Vec<usize>,
    /// `--plate N` (1-based).
    plate: Option<usize>,
    all_plates: bool,
}

fn parse_slice_args(args: &[String]) -> Result<SliceArgs> {
    let mut out = SliceArgs {
        model: PathBuf::new(),
        output: None,
        gcode: None,
        profiles: None,
        named: [None, None, None],
        bed: BedType::TexturedPei,
        bed_given: false,
        sets: Vec::new(),
        timelapse: true,
        end_lift: None,
        center: None,
        runs: 5,
        check: true,
        caliper: true,
        filaments: Vec::new(),
        object_filaments: Vec::new(),
        plate: None,
        all_plates: false,
    };
    let mut it = args.iter();
    let mut model = None;
    while let Some(a) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .with_context(|| format!("{name} needs a value"))
        };
        match a.as_str() {
            "-o" | "--output" => out.output = Some(value(a)?.into()),
            "--gcode" => out.gcode = Some(value(a)?.into()),
            "--profiles" => out.profiles = Some(value(a)?.into()),
            "--machine" => out.named[0] = Some(value(a)?),
            "--process" => out.named[1] = Some(value(a)?),
            "--filament" => out.named[2] = Some(value(a)?),
            "--bed" => {
                out.bed_given = true;
                out.bed = match value(a)?.as_str() {
                    "textured" => BedType::TexturedPei,
                    "smooth" => BedType::SmoothPei,
                    "cool" => BedType::CoolPlate,
                    "engineering" => BedType::EngineeringPlate,
                    other => bail!("unknown bed {other:?}"),
                }
            }
            "--set" => {
                let kv = value(a)?;
                let (k, v) = kv.split_once('=').context("--set takes key=value")?;
                out.sets.push((k.to_owned(), v.to_owned()));
            }
            "--no-timelapse" => out.timelapse = false,
            "--end-lift" => out.end_lift = Some(value(a)?.parse().context("--end-lift takes mm")?),
            "--no-check" => out.check = false,
            "--no-caliper" => out.caliper = false,
            "--center" => {
                let v = value(a)?;
                let (x, y) = v.split_once(',').context("--center takes X,Y")?;
                out.center = Some((x.trim().parse()?, y.trim().parse()?));
            }
            "--runs" => out.runs = value(a)?.parse()?,
            "--plate" => out.plate = Some(value(a)?.parse().context("--plate takes a plate number, 1 or more")?),
            "--all-plates" => out.all_plates = true,
            "--filaments" => {
                out.filaments = value(a)?.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
                if out.filaments.len() > nudl_profile::MAX_SLOTS {
                    bail!("the A1 takes up to {} filaments (one AMS Lite)", nudl_profile::MAX_SLOTS);
                }
            }
            "--object-filaments" => {
                out.object_filaments = value(a)?
                    .split(',')
                    .map(|s| s.trim().parse::<usize>().context("--object-filaments takes slot numbers, 1-4"))
                    .collect::<Result<_>>()?;
            }
            s if s.starts_with('-') => bail!("unknown option {s:?}\n\n{USAGE}"),
            s => {
                if model.is_some() {
                    bail!("only one model per slice for now");
                }
                model = Some(PathBuf::from(s));
            }
        }
    }
    out.model = model.context("which model? (nudl slice <model>)")?;
    Ok(out)
}

/// Applies `--set key=value` ([`nudl_profile::RawConfig::set_text`]): an
/// array option takes `a,b` as one entry each, or one value in every entry.
fn apply_sets(raw: &mut nudl_profile::RawConfig, sets: &[(String, String)]) {
    for (k, v) in sets {
        raw.set_text(k, v);
    }
}

/// Bambu Studio's checks before slicing (`nudl_profile::validate`) and the
/// settings nudl does not apply (`nudl_engine::not_applied`): refuses what
/// Bambu refuses, with its reason, warns about the rest, records in `raw`
/// what is printed instead (so the package says what was used; `cfg` is
/// read again from it) and returns those settings for the G-code header.
fn settings_checks(
    raw: &mut nudl_profile::RawConfig,
    cfg: &mut PrintConfig,
    bed: BedType,
    plate: &nudl_profile::Plate,
) -> Result<Vec<nudl_profile::Substitution>> {
    let warnings = nudl_profile::validate(raw, bed, plate).map_err(|r| anyhow::anyhow!("Bambu Studio does not slice this either: {r}"))?;
    for w in &warnings {
        eprintln!("warning: {w}");
    }
    let subs = nudl_engine::not_applied(cfg, raw, plate);
    for s in &subs {
        eprintln!("warning: {s}");
    }
    if !subs.is_empty() {
        nudl_engine::record_substitutions(raw, &subs);
        *cfg = PrintConfig::from_raw(raw, bed)?;
    }
    Ok(subs)
}

/// What a project asks for about colours that nudl does not print as
/// asked, told on stderr; `slots` is the number of filaments in use,
/// `object_filaments` how many of them the objects print with.
fn colour_notes(model: &Path, slots: usize, object_filaments: usize) -> nudl_model::filaments::ColourInfo {
    if !nudl_model::is_project_file(model) {
        return nudl_model::filaments::ColourInfo::default();
    }
    let info = nudl_model::filaments::read_3mf_colours(model);
    if info.painted {
        eprintln!("warning: the model has painted colours; nudl does not print painting yet (each object prints with its own filament)");
    }
    tool_change_notes(&info.plate(1), slots, object_filaments, "");
    info
}

/// What a plate's filament changes by height print instead of what they ask
/// (Bambu's `custom_tool_changes` rule, `Info::tool_changes`), told on
/// stderr; `prefix` names the plate ("plate 2: ") or is empty.
pub(crate) fn tool_change_notes(codes: &nudl_model::custom_gcode::Info, slots: usize, object_filaments: usize, prefix: &str) {
    use nudl_model::custom_gcode::{Kind, Skipped, tool_change_slot};
    let changes: Vec<&nudl_model::custom_gcode::Item> = codes.items.iter().filter(|i| i.kind == Kind::ToolChange).collect();
    if changes.is_empty() {
        return;
    }
    let n = changes.len();
    match codes.tool_changes_skipped(slots, object_filaments) {
        Some(Skipped::OneFilament) => eprintln!(
            "warning: {prefix}the model changes filament at {n} heights; give several filaments (--filaments a,b,...) to print them, or it prints in one colour"
        ),
        Some(Skipped::ObjectsOnSeveral) => {
            eprintln!("note: {prefix}the model's filament changes by height do not apply: its objects print with several filaments (Bambu's rule)");
        }
        Some(Skipped::OtherMode) => {
            eprintln!("note: {prefix}the model's filament changes by height were made for objects on several filaments; they do not apply (Bambu's rule)");
        }
        None => {
            for c in changes.iter().filter(|c| tool_change_slot(c, slots) + 1 != c.extruder) {
                eprintln!(
                    "note: {prefix}the filament change at Z {} mm asks for filament {}, not among the {slots} given; it prints with filament 1 (Bambu's rule)",
                    c.print_z, c.extruder
                );
            }
        }
    }
}

/// Painted supports that will not print as painted, told on stderr.
fn support_paint_notes(cfg: &PrintConfig, paint: &nudl_engine::SupportFacets) {
    if let Some(note) = nudl_engine::support_paint_note(cfg, paint) {
        eprintln!("warning: {note}");
    }
}

fn slice_cmd(args: &[String], bench: bool) -> Result<()> {
    let mut a = parse_slice_args(args)?;
    let t_total = Instant::now();
    nudl_model::use_caliper(a.caliper);

    let t = Instant::now();
    let mut set = match &a.profiles {
        Some(dir) => ProfileSet::read_dir(dir)?,
        None => nudl_profile::bundled::a1_standard_pla()?,
    };
    apply_named_profiles(&mut set, &a.named)?;
    let plates = BedType::supported_by(&set.machine);
    if !a.bed_given && !plates.contains(&a.bed) && !plates.is_empty() {
        a.bed = plates[0];
    }
    if !plates.contains(&a.bed) {
        eprintln!(
            "warning: {} does not take the {} (Bambu's not_support_bed_type)",
            set.machine.str("printer_model").unwrap_or("this printer"),
            a.bed.bambu_name()
        );
    }
    if a.filaments.len() > 1 && !nudl_profile::is_bambu_machine(&set.machine) {
        bail!("several filaments (filament changes, the AMS) only on Bambu Lab printers; this one prints one");
    }
    // A project's plates (Bambu's CLI slices every plate with `--slice 0`).
    if !bench && (a.plate.is_some() || a.all_plates || plates::has_plates(&a.model)) {
        return plates::slice_plates(&a, &set, t_total);
    }
    if a.filaments.len() > 1 && !bench {
        return slice_multi(&a, &set, t_total);
    }
    let mut raw = set.merged();
    apply_sets(&mut raw, &a.sets);
    let mut cfg = PrintConfig::from_raw(&raw, a.bed)?;
    let t_profile = t.elapsed();

    let t = Instant::now();
    let center = a.center.unwrap_or_else(|| nudl_model::bed_center(&cfg.bed_shape));
    let model = nudl_model::load_on_bed_volumes(&a.model, center)?;
    // Objects with settings of their own slice apart, which the plate path
    // does (its objects keep their meshes and settings).
    if model.own_settings && !bench {
        return plates::slice_plates(&a, &set, t_total);
    }
    let (mesh, parts) = (model.mesh, model.parts);
    let paint = nudl_model::mesh_paint_facets(&mesh, &model.paint, &model.fuzzy_paint);
    let volumes = volumes::engine_volumes(model.volumes.iter(), &raw, a.bed, true);
    let t_load = t.elapsed();
    for note in &model.notes {
        eprintln!("note: {note}");
    }
    let facts = nudl_profile::Plate {
        objects: parts.len().max(1),
        filaments: 1,
        multi_material_object: model.volumes.iter().any(|v| v.kind == nudl_model::VolumeKind::Modifier),
        brim_ear_points: model.brim_ear_points,
    };
    let not_applied = settings_checks(&mut raw, &mut cfg, a.bed, &facts)?;
    let codes = colour_notes(&a.model, 1, 1).plate(1);
    support_paint_notes(&cfg, &paint);
    volume_notes(&cfg, &volumes, &model.object_only);

    let name = a
        .model
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("model")
        .to_owned();
    let options = WriterOptions {
        timelapse: a.timelapse,
        end_lift: a.end_lift,
        // Klipper's object labels (one object only).
        objects: match parts.as_slice() {
            [one] => vec![nudl_gcode::ObjectLabel {
                name: name.clone(),
                hull: one.hull.clone(),
            }],
            _ => Vec::new(),
        },
        not_applied,
        custom_gcodes: codes,
        custom_mode: nudl_model::custom_gcode::Mode::SingleExtruder,
    };

    if bench {
        return bench_runs(&mesh, &paint, &volumes, &cfg, &raw, &options, &name, a.runs, t_load);
    }

    let t = Instant::now();
    let print = nudl_engine::slice_plate_volumes(&mesh, &plate_objects(&parts), &paint, &volumes, &cfg)?;
    let t_slice = t.elapsed();

    let t = Instant::now();
    let solids = [nudl_gcode::thumbnail::Solid::new(&mesh)];
    let plate = nudl_gcode::Plate { solids: &solids, ..nudl_gcode::Plate::FIRST };
    let exported = nudl_gcode::export_plate(&print, &cfg, &raw, &options, &name, None, plate)?;
    let t_export = t.elapsed();

    let output = a
        .output
        .clone()
        .unwrap_or_else(|| default_output(&a.model));
    std::fs::write(&output, &exported.package)
        .with_context(|| format!("cannot write {}", output.display()))?;
    if let Some(g) = &a.gcode {
        std::fs::write(g, &exported.gcode.gcode)
            .with_context(|| format!("cannot write {}", g.display()))?;
    }

    let s = &exported.gcode.stats;
    outln!("{}", output.display());
    outln!(
        "  {} layers, {:.2} g ({:.2} m), {} estimated, {} KB",
        s.layer_count,
        s.filament_weight_g,
        s.filament_length_mm / 1000.0,
        hms(s.total_time_s),
        exported.package.len() / 1024
    );
    if std::env::var_os("NUDL_TIMES").is_some() {
        // Debug: the estimate by feature, s (Bambu's result.json has its own).
        let parts: Vec<String> = s.feature_times_s.iter().map(|(r, t)| format!("{}={t:.0}", r.bambu_feature())).collect();
        outln!(
            "  times: travel={:.0} custom={:.0} model={:.0} {}",
            s.travel_time_s,
            s.custom_time_s,
            s.model_time_s,
            parts.join(" ")
        );
    }
    outln!(
        "  profiles {}  load {}  slice {}  export {}  total {}",
        ms(t_profile),
        ms(t_load),
        ms(t_slice),
        ms(t_export),
        ms(t_total.elapsed())
    );
    if a.check {
        let t = Instant::now();
        let report = nudl_check::check_bytes(&exported.package)?;
        let errors = report.count(nudl_check::Severity::Error);
        let warnings = report.count(nudl_check::Severity::Warning);
        if report.passes() {
            outln!(
                "  check: OK to print ({warnings} warnings) in {}",
                ms(t.elapsed())
            );
        } else {
            out!(
                "{}",
                nudl_check::compare::render_check(&output.display().to_string(), &report)
            );
            bail!("the output failed the printer-safety check ({errors} errors); do not print it");
        }
    }
    Ok(())
}

/// A slot from `--filaments`: a colour, a filament profile, or both.
fn parse_slot(spec: &str, set: &ProfileSet) -> Result<nudl_profile::Slot> {
    let (file, colour) = match spec.rsplit_once('@') {
        Some((f, c)) => (Some(f), c.to_owned()),
        None if spec.starts_with('#') => (None, spec.to_owned()),
        None => (Some(spec), String::new()),
    };
    let filament = match file {
        Some(f) => nudl_profile::RawConfig::read(Path::new(f))?,
        None => set.filament.clone(),
    };
    if !colour.is_empty() && nudl_profile::flush::parse_colour(&colour).is_none() {
        bail!("{colour:?} is not a colour (#RRGGBB)");
    }
    Ok(nudl_profile::Slot { filament, colour })
}

/// `nudl slice --filaments a,b,...`: each filament's objects sliced on their
/// own, laid together with filament changes and the prime tower.
fn slice_multi(a: &SliceArgs, set: &ProfileSet, t_total: Instant) -> Result<()> {
    use rayon::prelude::*;
    let slots: Vec<nudl_profile::Slot> = a.filaments.iter().map(|s| parse_slot(s, set)).collect::<Result<_>>()?;
    let mut raw = set.merged_slots(&slots);
    apply_sets(&mut raw, &a.sets);
    let per_slot: Vec<nudl_profile::RawConfig> = slots
        .iter()
        .map(|s| {
            let mut r = set.merged_with(&s.filament);
            apply_sets(&mut r, &a.sets);
            r
        })
        .collect();
    let mut cfg = PrintConfig::from_raw(&raw, a.bed)?;
    let center = a.center.unwrap_or_else(|| nudl_model::bed_center(&cfg.bed_shape));
    let (mut objects, notes) = nudl_model::load_objects_noted(&a.model, [center.0, center.1])?;
    // Objects with settings of their own slice apart: the plate path does
    // that, with several filaments too.
    if objects.iter().any(|o| nudl_model::volumes::has_object_settings(&o.settings, &o.layer_ranges, &o.layer_height_profile)) {
        return plates::slice_plates(a, set, t_total);
    }
    for note in notes.iter().chain(&nudl_model::repair_notes(&objects)) {
        eprintln!("note: {note}");
    }
    for (o, &f) in objects.iter_mut().zip(&a.object_filaments) {
        o.set_filament(f.max(1) - 1);
    }
    let clamped = objects.iter().any(|o| o.slots().iter().any(|&s| s >= slots.len()));
    for o in &mut objects {
        o.clamp_slots(slots.len());
    }
    if clamped {
        eprintln!("note: the model asks for more filaments than the {} given; the extra ones print with the last", slots.len());
    }
    let t = Instant::now();
    let by_slot = nudl_model::merge_by_slot(&objects);
    let facts = nudl_profile::Plate {
        objects: objects.len(),
        filaments: by_slot.len(),
        multi_material_object: objects.iter().any(|o| o.slots().len() > 1 || o.has_volumes()),
        brim_ear_points: objects.iter().any(|o| o.brim_ears),
    };
    let not_applied = settings_checks(&mut raw, &mut cfg, a.bed, &facts)?;
    // Every object, for what the engine decides per object (the auto brim).
    let plate: Vec<nudl_engine::PlateObject> = if objects.len() > 1 {
        objects
            .iter()
            .map(|o| nudl_engine::PlateObject {
                footprint: o.footprint(),
                bounds: o.world_bounds(),
            })
            .collect()
    } else {
        Vec::new()
    };
    let paint = nudl_model::plate_support_facets(&objects);
    let mut all_paint = nudl_engine::SupportFacets::default();
    for (_, f) in &paint {
        all_paint.extend(f.clone());
    }
    support_paint_notes(&cfg, &all_paint);
    // Modifiers and negative volumes act on every slot's parts they meet;
    // an object's support volumes go with its own slot.
    let bed_volumes: Vec<(usize, Vec<nudl_model::BedVolume>)> = objects.iter().map(|o| (o.slot(), o.bed_volumes())).collect();
    let object_only = nudl_model::volumes::object_only_settings(
        objects.iter().map(|o| (o.name.as_str(), o.settings.as_slice(), o.layer_ranges.as_slice())),
    );
    let slot_volumes = volumes::slot_volumes(&bed_volumes, by_slot.iter().map(|(s, _)| *s), &raw, a.bed);
    if let Some(v) = slot_volumes.first() {
        let mut all = v.clone();
        all.enforcers = slot_volumes.iter().flat_map(|v| v.enforcers.iter().cloned()).collect();
        volume_notes(&cfg, &all, &object_only);
    }
    let no_paint = nudl_engine::SupportFacets::default();
    let prints: Vec<(usize, nudl_engine::SlicedPrint)> = by_slot
        .par_iter()
        .zip(&slot_volumes)
        .map(|((slot, mesh), volumes)| {
            let painted = paint.iter().find(|(s, _)| s == slot).map_or(&no_paint, |(_, f)| f);
            nudl_engine::slice_plate_volumes(mesh, &plate, painted, volumes, &cfg).map(|p| (*slot, p))
        })
        .collect::<Result<_, _>>()?;
    // A project's filament changes by height (one filament per object).
    let codes = colour_notes(&a.model, slots.len(), by_slot.len()).plate(1);
    let changes = codes.tool_changes(slots.len(), by_slot.len());
    plate_job::no_tower_for_height_changes(&mut raw, &changes, by_slot.len());
    let prints = nudl_gcode::multi::split_by_height(prints, &changes);
    let flush = set.flush_matrix(&slots);
    let (print, plan) = nudl_gcode::multi::merge(prints, &flush, slots.len());
    let t_slice = t.elapsed();
    let name = a.model.file_name().and_then(|n| n.to_str()).unwrap_or("model").to_owned();
    let options = WriterOptions {
        timelapse: a.timelapse,
        end_lift: a.end_lift,
        objects: Vec::new(),
        not_applied,
        custom_mode: nudl_model::custom_gcode::Mode::of_print(slots.len(), by_slot.len()),
        custom_gcodes: codes,
    };
    let t = Instant::now();
    let multi = nudl_gcode::MultiFilament {
        plan: &plan,
        slots: &per_slot,
        flush: &flush,
    };
    // The pictures from the meshes, each slot's in its colour.
    let slot_runs: Vec<[(usize, usize); 1]> = by_slot.iter().map(|(s, _)| [(0, *s)]).collect();
    let solids: Vec<nudl_gcode::thumbnail::Solid<'_>> =
        by_slot.iter().zip(&slot_runs).map(|((_, mesh), runs)| nudl_gcode::thumbnail::Solid { mesh, runs }).collect();
    let plate = nudl_gcode::Plate { solids: &solids, ..nudl_gcode::Plate::FIRST };
    let exported = nudl_gcode::export_plate(&print, &cfg, &raw, &options, &name, Some(&multi), plate)?;
    let t_export = t.elapsed();
    let output = a.output.clone().unwrap_or_else(|| default_output(&a.model));
    std::fs::write(&output, &exported.package).with_context(|| format!("cannot write {}", output.display()))?;
    if let Some(g) = &a.gcode {
        std::fs::write(g, &exported.gcode.gcode).with_context(|| format!("cannot write {}", g.display()))?;
    }
    let s = &exported.gcode.stats;
    outln!("{}", output.display());
    let grams: Vec<String> = plan
        .used()
        .iter()
        .map(|&i| format!("{}: {:.2} g", i + 1, s.filament_weights_g.get(i).copied().unwrap_or(0.0)))
        .collect();
    outln!(
        "  {} layers, {} filament changes, {} ({:.2} g), {} estimated, {} KB",
        s.layer_count,
        s.tool_changes,
        grams.join(", "),
        s.filament_weight_g,
        hms(s.total_time_s),
        exported.package.len() / 1024
    );
    outln!("  slice {}  export {}  total {}", ms(t_slice), ms(t_export), ms(t_total.elapsed()));
    if a.check {
        let report = nudl_check::check_bytes(&exported.package)?;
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

/// Tells what of a 3MF's volumes and settings cannot take effect.
fn volume_notes(cfg: &PrintConfig, volumes: &nudl_engine::Volumes, object_only: &[(String, Vec<String>)]) {
    if let Some(note) = nudl_engine::support_volume_note(cfg, volumes) {
        eprintln!("warning: {note}");
    }
    for (name, keys) in object_only {
        eprintln!(
            "note: {name}: its own {} not applied (nudl prints them with the plate's)",
            keys.join(", ")
        );
    }
}

/// The engine's objects from the file's parts (none for a single part: the
/// whole mesh is one object).
fn plate_objects(parts: &[nudl_model::Footprint]) -> Vec<nudl_engine::PlateObject> {
    if parts.len() < 2 {
        return Vec::new();
    }
    parts
        .iter()
        .map(|p| nudl_engine::PlateObject {
            footprint: p.hull.clone(),
            bounds: (p.min, p.max),
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn bench_runs(
    mesh: &sc_mesh_core::IndexedMesh,
    paint: &nudl_engine::SupportFacets,
    volumes: &nudl_engine::Volumes,
    cfg: &PrintConfig,
    raw: &nudl_profile::RawConfig,
    options: &WriterOptions,
    name: &str,
    runs: usize,
    t_load: Duration,
) -> Result<()> {
    let mut best: Option<(Duration, Vec<(&'static str, Duration)>)> = None;
    let mut totals = Vec::with_capacity(runs);
    for _ in 0..runs.max(1) {
        let t = Instant::now();
        let print = nudl_engine::slice_plate_volumes(mesh, &[], paint, volumes, cfg)?;
        let solids = [nudl_gcode::thumbnail::Solid::new(mesh)];
        let plate = nudl_gcode::Plate { solids: &solids, ..nudl_gcode::Plate::FIRST };
        let exported = nudl_gcode::export_plate(&print, cfg, raw, options, name, None, plate)?;
        let total = t.elapsed();
        totals.push(total);
        if best.as_ref().is_none_or(|(b, _)| total < *b) {
            let mut stages = print.timings.clone();
            stages.extend(exported.timings.iter().copied());
            best = Some((total, stages));
        }
    }
    let Some((best_total, stages)) = best else {
        return Ok(());
    };
    totals.sort();
    let median = totals[totals.len() / 2];
    outln!("load {} (once)", ms(t_load));
    outln!(
        "slice + export: best {}  median {}  ({} runs)",
        ms(best_total),
        ms(median),
        totals.len()
    );
    for (stage, d) in stages {
        outln!("  {stage:<14} {}", ms(d));
    }
    Ok(())
}

/// `--machine`, `--process`, `--filament`: profiles by name from Bambu's
/// system profiles (bundled) and the user's own Bambu Studio presets. A
/// machine given alone brings the process and filament of the same name for
/// it (`@BBL A1` -> `@BBL A1M`), else its default ones.
fn apply_named_profiles(set: &mut ProfileSet, named: &[Option<String>; 3]) -> Result<()> {
    if named.iter().all(Option::is_none) {
        return Ok(());
    }
    let vendor = VendorDir::standard();
    let mut named = named.clone();
    if let Some(machine) = &named[0] {
        vendor
            .flatten(Kind::Machine, machine)
            .with_context(|| format!("profile {machine:?} not found in Bambu's machine profiles or your presets"))?;
        let system = vendor
            .inherited_value(Kind::Machine, machine, "inherits")
            .filter(|_| vendor.is_user_preset(Kind::Machine, machine))
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| machine.clone());
        for (i, kind, current) in [(1, Kind::Process, &set.process), (2, Kind::Filament, &set.filament)] {
            if named[i].is_some() {
                continue;
            }
            let name = current.str("name").unwrap_or_default();
            let base = name.split(" @").next().unwrap_or_default().trim();
            let same = nudl_profile::compat_suffix(&system)
                .map(|suffix| format!("{base} {suffix}"))
                .filter(|n| vendor.system_profile(kind, n).is_ok());
            // Else what Bambu Studio starts the machine with (its defaults when
            // they exist and fit, else the first that fits).
            named[i] = same.or_else(|| {
                nudl_profile::default_profiles(&vendor, &system).map(|(p, f)| if i == 1 { p } else { f })
            });
        }
    }
    let slots = [(Kind::Machine, &mut set.machine), (Kind::Process, &mut set.process), (Kind::Filament, &mut set.filament)];
    for ((kind, raw), name) in slots.into_iter().zip(&named) {
        if let Some(name) = name {
            *raw = vendor
                .flatten(kind, name)
                .with_context(|| format!("profile {name:?} not found in Bambu's {} profiles or your presets", kind.folder()))?;
        }
    }
    let machine = set.machine.str("name").unwrap_or_default().to_owned();
    for (kind, raw) in [(Kind::Process, &set.process), (Kind::Filament, &set.filament)] {
        let name = raw.str("name").unwrap_or_default();
        let fits = match raw.get("compatible_printers").and_then(|v| v.as_array()).filter(|a| !a.is_empty()) {
            Some(list) => list.iter().any(|m| m.as_str() == Some(machine.as_str())),
            None => true,
        };
        if !fits {
            eprintln!("warning: the {} {name:?} is not made for {machine:?}", kind.folder());
        }
    }
    Ok(())
}

/// `nudl profiles defaults <machine>`: the process and filament a system
/// machine starts with (Bambu Studio's defaults), one per line.
fn profiles_defaults(args: &[String]) -> Result<()> {
    let machine = args.first().context("usage: nudl profiles defaults <machine>")?;
    let vendor = VendorDir::standard();
    let (process, filament) =
        nudl_profile::default_profiles(&vendor, machine).with_context(|| format!("no process or filament fits {machine:?}"))?;
    outln!("{process}");
    outln!("{filament}");
    Ok(())
}

/// `nudl profiles list [kind] [--for <machine>]`: the system profiles nudl
/// carries that can be picked (no bases or templates), then the user's own
/// Bambu Studio presets; with `--for`, the processes and filaments made for
/// that machine.
fn profiles_list(args: &[String]) -> Result<()> {
    let at = args.iter().position(|a| a == "--for");
    let machine = at.and_then(|i| args.get(i + 1));
    let kind_arg = args.iter().enumerate().find(|(i, _)| at.is_none_or(|f| *i != f && *i != f + 1)).map(|(_, a)| a);
    let kind = match kind_arg.map(String::as_str) {
        None | Some("machine") => Kind::Machine,
        Some("process") => Kind::Process,
        Some("filament") => Kind::Filament,
        Some(other) => bail!("usage: nudl profiles list [machine|process|filament] [--for <machine>] (not {other:?})"),
    };
    let vendor = VendorDir::standard();
    for v in nudl_profile::system::bundled().vendors() {
        outln!("{} profiles {} (bundled)", v.name, v.version);
    }
    for name in vendor.system_names(kind) {
        let raw = vendor.system_profile(kind, &name)?;
        if raw.str("instantiation") != Some("true") {
            continue;
        }
        if let Some(m) = machine.filter(|_| kind != Kind::Machine) {
            let list = vendor.inherited_value(kind, &name, "compatible_printers");
            let fits = list.as_ref().and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(|x| x.as_str() == Some(m)));
            if !fits {
                continue;
            }
        }
        outln!("{name}");
    }
    for name in vendor.user_presets(kind) {
        outln!("{name} (your preset)");
    }
    Ok(())
}

/// `nudl profiles import-file <file>...`: the user's own presets (a Bambu
/// Studio preset `.json`, a `.bbscfg`/`.bbsflmt` bundle or a `.zip`) into
/// nudl's preset folder, where the app and `--machine/--process/--filament`
/// find them.
fn profiles_import_file(args: &[String]) -> Result<()> {
    use nudl_profile::import::Skip;
    if args.is_empty() {
        bail!("usage: nudl profiles import-file <preset.json|.bbscfg|.bbsflmt|.zip>...");
    }
    let vendor = VendorDir::standard();
    let dir = vendor.imported_dir().context("APPDATA is not set: no folder for imported presets")?.to_path_buf();
    for file in args {
        let report = nudl_profile::import::import_file(Path::new(file), &dir, &vendor)
            .with_context(|| format!("cannot read {file}"))?;
        outln!("{file}:");
        for (kind, name) in &report.imported {
            outln!("  imported {} {name:?}", kind.folder());
        }
        for (name, printer) in &report.not_offered {
            outln!("  note: {name:?} is for the {printer}, which nudl does not offer yet");
        }
        for (name, why) in &report.skipped {
            let why = match why {
                Skip::NotAPreset => "not a preset".to_owned(),
                Skip::SystemName => "a Bambu system profile has that name".to_owned(),
                Skip::BadName => "its name cannot be a file name".to_owned(),
                Skip::UnknownParent(p) => format!("it inherits {p:?}, which is not a Bambu system profile"),
                Skip::Io(e) => e.clone(),
            };
            outln!("  skipped {name:?}: {why}");
        }
    }
    outln!("presets in {}", dir.display());
    Ok(())
}

/// `nudl profiles delete-imported <kind> <name>`.
fn profiles_delete_imported(args: &[String]) -> Result<()> {
    let [kind, name] = args else {
        bail!("usage: nudl profiles delete-imported <machine|process|filament> <name>");
    };
    let kind = match kind.as_str() {
        "machine" => Kind::Machine,
        "process" => Kind::Process,
        "filament" => Kind::Filament,
        other => bail!("unknown kind {other:?} (machine, process or filament)"),
    };
    let vendor = VendorDir::standard();
    let dir = vendor.imported_dir().context("APPDATA is not set: no folder for imported presets")?;
    nudl_profile::import::delete(dir, kind, name).with_context(|| format!("no imported {} {name:?}", kind.folder()))?;
    outln!("deleted {} {name:?}", kind.folder());
    Ok(())
}

fn profiles_import(args: &[String]) -> Result<()> {
    let [vendor, out, rest @ ..] = args else {
        bail!("usage: nudl profiles import <Bambu vendor dir|bundled> <out dir> [machine] [process] [filament]");
    };
    let names = [
        rest.first().map_or(nudl_profile::bundled::A1_MACHINE, String::as_str),
        rest.get(1).map_or(nudl_profile::bundled::A1_PROCESS, String::as_str),
        rest.get(2).map_or(nudl_profile::bundled::A1_FILAMENT, String::as_str),
    ];
    let user = nudl_profile::bambu_user_dirs(&nudl_profile::bambu_user_root());
    let vendor = if vendor == "bundled" { VendorDir::bundled() } else { VendorDir::new(vendor) }.with_user(user);
    let set = ProfileSet {
        machine: vendor.flatten(Kind::Machine, names[0])?,
        process: vendor.flatten(Kind::Process, names[1])?,
        filament: vendor.flatten(Kind::Filament, names[2])?,
    };
    let out = Path::new(out);
    std::fs::create_dir_all(out)?;
    set.write_dir(out)?;
    outln!(
        "{}: machine {} / process {} / filament {} options",
        out.display(),
        set.machine.len(),
        set.process.len(),
        set.filament.len()
    );
    Ok(())
}

fn check_cmd(args: &[String]) -> Result<()> {
    if args.is_empty() {
        bail!("usage: nudl check <file.gcode.3mf|.gcode>...");
    }
    let mut all_ok = true;
    for f in args {
        let t = Instant::now();
        let report = nudl_check::check_file(Path::new(f))
            .with_context(|| format!("cannot check {f}"))?;
        out!("{}", nudl_check::compare::render_check(f, &report));
        outln!("  checked in {}", ms(t.elapsed()));
        all_ok &= report.passes();
    }
    if !all_ok {
        std::process::exit(1);
    }
    Ok(())
}

fn compare_cmd(args: &[String]) -> Result<()> {
    let strict = args.iter().any(|a| a == "--strict");
    let rounding_at = args.iter().position(|a| a == "--rounding");
    let rounding: f64 = match rounding_at {
        Some(i) => args.get(i + 1).and_then(|v| v.parse().ok()).context("--rounding takes a number (mm)")?,
        None => 0.0,
    };
    let files: Vec<&String> = args
        .iter()
        .enumerate()
        .filter(|(i, a)| !a.starts_with("--") && rounding_at.is_none_or(|r| *i != r + 1))
        .map(|(_, a)| a)
        .collect();
    let [reference, candidate] = files.as_slice() else {
        bail!("usage: nudl compare <reference> <candidate> [--strict] [--rounding <mm>]");
    };
    let t = Instant::now();
    let r = nudl_check::check_file(Path::new(reference.as_str()))
        .with_context(|| format!("cannot check {reference}"))?;
    let c = nudl_check::check_file(Path::new(candidate.as_str()))
        .with_context(|| format!("cannot check {candidate}"))?;
    let cmp = nudl_check::compare::compare_within(r, c, rounding);
    out!(
        "{}",
        nudl_check::compare::render_compare(reference, candidate, &cmp, strict)
    );
    outln!("
compared in {}", ms(t.elapsed()));
    if !cmp.passes(strict) {
        std::process::exit(1);
    }
    Ok(())
}

fn default_output(model: &Path) -> PathBuf {
    let stem = model.file_stem().and_then(|s| s.to_str()).unwrap_or("model");
    model.with_file_name(format!("{stem}.gcode.3mf"))
}

fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}

fn hms(s: f64) -> String {
    let s = s.round() as u64;
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    } else {
        format!("{}m {:02}s", s / 60, s % 60)
    }
}
