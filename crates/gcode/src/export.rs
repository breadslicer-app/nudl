//! From toolpaths to the `.gcode.3mf` file in one call: G-code, thumbnails,
//! metadata, package.

use nudl_bambu::package::{FilamentUse, PackageError, PackageInput, gcode_3mf_bytes};
pub use nudl_bambu::package::{MergePlate, SliceInfo, merge_packages};
use nudl_engine::SlicedPrint;
use nudl_profile::{PrintConfig, RawConfig};

use crate::thumbnail;
use crate::writer::{GcodeError, GcodeOutput, MultiFilament, WriterOptions, write_gcode, write_gcode_multi};

/// Why the export failed.
#[derive(Debug)]
pub enum ExportError {
    Gcode(GcodeError),
    Package(PackageError),
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gcode(e) => e.fmt(f),
            Self::Package(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ExportError {}

/// The package and what went into it.
#[derive(Debug)]
pub struct Exported {
    /// The `.gcode.3mf` bytes.
    pub package: Vec<u8>,
    pub gcode: GcodeOutput,
    /// What the package reports about the plate (for merging plates:
    /// `nudl_bambu::package::merge_packages`).
    pub info: SliceInfo,
    /// How long each export stage took.
    pub timings: Vec<(&'static str, std::time::Duration)>,
}

/// Writes the G-code of `print` and packs it, with thumbnails and metadata,
/// into a `.gcode.3mf`.
///
/// # Errors
///
/// See [`ExportError`].
pub fn export_gcode_3mf(
    print: &SlicedPrint,
    cfg: &PrintConfig,
    raw: &RawConfig,
    opts: &WriterOptions,
    object_name: &str,
) -> Result<Exported, ExportError> {
    export_inner(print, cfg, raw, opts, object_name, None, Plate::FIRST)
}

/// Which plate of a project a package holds: its files are
/// `Metadata/plate_<number>.*` (Bambu's export of one plate).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plate<'a> {
    /// 1-based.
    pub number: usize,
    /// `plater_name`; empty: "Plate n".
    pub name: &'a str,
}

impl Plate<'_> {
    /// Plate 1, unnamed: what a one-plate project exports.
    pub const FIRST: Plate<'static> = Plate { number: 1, name: "" };
}

/// [`export_gcode_3mf`] or [`export_gcode_3mf_multi`] (with `multi`) as
/// plate `plate` of a project.
///
/// # Errors
///
/// See [`ExportError`].
pub fn export_plate(
    print: &SlicedPrint,
    cfg: &PrintConfig,
    raw: &RawConfig,
    opts: &WriterOptions,
    object_name: &str,
    multi: Option<&MultiFilament<'_>>,
    plate: Plate<'_>,
) -> Result<Exported, ExportError> {
    export_inner(print, cfg, raw, opts, object_name, multi, plate)
}

/// [`export_gcode_3mf`] for several filaments (see
/// [`crate::write_gcode_multi`]): the package lists each filament's use
/// and the filaments of each layer, as Bambu's.
///
/// # Errors
///
/// See [`ExportError`].
pub fn export_gcode_3mf_multi(
    print: &SlicedPrint,
    cfg: &PrintConfig,
    raw: &RawConfig,
    opts: &WriterOptions,
    object_name: &str,
    multi: &MultiFilament<'_>,
) -> Result<Exported, ExportError> {
    export_inner(print, cfg, raw, opts, object_name, Some(multi), Plate::FIRST)
}

fn export_inner(
    print: &SlicedPrint,
    cfg: &PrintConfig,
    raw: &RawConfig,
    opts: &WriterOptions,
    object_name: &str,
    multi: Option<&MultiFilament<'_>>,
    plate: Plate<'_>,
) -> Result<Exported, ExportError> {
    let mut timings = Vec::new();
    let mut clock = std::time::Instant::now();
    let mut lap = |name: &'static str, timings: &mut Vec<_>| {
        timings.push((name, clock.elapsed()));
        clock = std::time::Instant::now();
    };

    let gcode = match multi {
        Some(m) => write_gcode_multi(print, cfg, raw, opts, m),
        None => write_gcode(print, cfg, raw, opts),
    }
    .map_err(ExportError::Gcode)?;
    lap("gcode", &mut timings);

    let color = thumbnail::parse_color(
        raw.str("filament_colour")
            .or_else(|| raw.str("default_filament_colour"))
            .filter(|c| !c.is_empty())
            .unwrap_or("#00AE42"),
    );
    let (big, small) = rayon_free_join(
        || thumbnail::encode_png(&thumbnail::render(print, 512, color)),
        || thumbnail::encode_png(&thumbnail::render(print, 128, color)),
    );
    lap("thumbnails", &mut timings);

    let ((fx0, fy0), (fx1, fy1)) = print.first_layer_bounds;
    let first_layer_area: f64 = print
        .layers
        .first()
        .map_or(0.0, |l| l.paths.iter().map(|p| p.length_mm() * p.width).sum());
    let s = &gcode.stats;
    let info = SliceInfo {
        prediction_s: s.total_time_s,
        weight_g: s.filament_weight_g,
        filament_used_m: s.filament_length_mm / 1000.0,
        object_name: object_name.to_owned(),
        first_layer_bbox: [fx0, fy0, fx1, fy1],
        first_layer_area,
        layer_height: cfg.layer_height,
        curr_bed_type: cfg.bed_type.bambu_name().to_owned(),
        filaments: Vec::new(),
        layer_filaments: Vec::new(),
    };
    let mut info = info;
    if let Some(m) = multi {
        for slot in m.plan.used() {
            let len = s.filament_lengths_mm.get(slot).copied().unwrap_or(0.0);
            info.filaments.push(FilamentUse {
                slot,
                used_m: len / 1000.0,
                used_g: s.filament_weights_g.get(slot).copied().unwrap_or(0.0),
            });
        }
        // Runs of layers with the same filaments.
        for (li, layer) in m.plan.runs.iter().enumerate() {
            let mut slots: Vec<usize> = layer.iter().map(|&(_, f)| f).collect();
            slots.sort_unstable();
            slots.dedup();
            match info.layer_filaments.last_mut() {
                Some((prev, _, end)) if *prev == slots && *end + 1 == li => *end = li,
                _ => info.layer_filaments.push((slots, li, li)),
            }
        }
    }
    let package = gcode_3mf_bytes(&PackageInput {
        plate: plate.number,
        plate_name: plate.name,
        gcode: &gcode.gcode,
        thumbnail_png: &big,
        thumbnail_small_png: &small,
        config: raw,
        info: &info,
    })
    .map_err(ExportError::Package)?;
    lap("package", &mut timings);
    Ok(Exported {
        package,
        gcode,
        info,
        timings,
    })
}

/// Runs 2 closures on 2 threads.
fn rayon_free_join<A: Send, B: Send>(a: impl FnOnce() -> A + Send, b: impl FnOnce() -> B + Send) -> (A, B) {
    std::thread::scope(|s| {
        let hb = s.spawn(b);
        let ra = a();
        (ra, hb.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
    })
}
