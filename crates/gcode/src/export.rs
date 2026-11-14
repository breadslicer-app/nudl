//! From toolpaths to the `.gcode.3mf` file in one call: G-code, thumbnails,
//! metadata, package.

use nudl_bambu::package::{PackageError, PackageInput, SliceInfo, gcode_3mf_bytes};
use nudl_engine::SlicedPrint;
use nudl_profile::{PrintConfig, RawConfig};

use crate::thumbnail;
use crate::writer::{GcodeError, GcodeOutput, WriterOptions, write_gcode};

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
    let mut timings = Vec::new();
    let mut clock = std::time::Instant::now();
    let mut lap = |name: &'static str, timings: &mut Vec<_>| {
        timings.push((name, clock.elapsed()));
        clock = std::time::Instant::now();
    };

    let gcode = write_gcode(print, cfg, raw, opts).map_err(ExportError::Gcode)?;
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
    };
    let package = gcode_3mf_bytes(&PackageInput {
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
