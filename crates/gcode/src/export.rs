//! From toolpaths to the `.gcode.3mf` file in one call: G-code, thumbnails,
//! metadata, package.

use nudl_bambu::package::{FIRST_IDENTIFY_ID, FilamentUse, ObjectInfo, PackageError};
pub use nudl_bambu::package::{
    BAMBU_3MF_VERSION, BAMBU_APPLICATION, BAMBU_NAMESPACE, MergePlate, PackageInput, SliceInfo, gcode_3mf_bytes, merge_packages,
    project_settings_config,
};
use nudl_engine::SlicedPrint;
use nudl_profile::{PrintConfig, RawConfig};

use crate::thumbnail;
use crate::writer::{GcodeError, GcodeOutput, MultiFilament, ObjectLabel, WriterOptions, write_gcode, write_gcode_multi};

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
#[derive(Clone, Copy, Debug)]
pub struct Plate<'a> {
    /// 1-based.
    pub number: usize,
    /// `plater_name`; empty: "Plate n".
    pub name: &'a str,
    /// Its objects, named, with their footprints (bed mm): what the package
    /// lists (`identify_id`s, the pick picture). Empty: the package lists
    /// one object, the plate's name for it.
    pub objects: &'a [ObjectLabel],
    /// The meshes the pictures are drawn from, as Bambu draws them; parallel
    /// to `objects` for the pick picture to be their silhouettes. Empty:
    /// drawn from the extrusions, the pick picture from the footprints.
    pub solids: &'a [thumbnail::Solid<'a>],
}

impl<'a> Plate<'a> {
    /// Plate 1, unnamed: what a one-plate project exports.
    pub const FIRST: Plate<'static> = Plate { number: 1, name: "", objects: &[], solids: &[] };

    /// Plate `number` (1-based), named `name`.
    #[must_use]
    pub const fn new(number: usize, name: &'a str) -> Self {
        Self { number, name, objects: &[], solids: &[] }
    }
}

/// A footprint's bounds `[min x, min y, max x, max y]` and area.
fn footprint_box(hull: &[[f64; 2]]) -> ([f64; 4], f64) {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    let mut twice = 0.0;
    for (k, p) in hull.iter().enumerate() {
        b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
        let q = hull[(k + 1) % hull.len()];
        twice += p[0] * q[1] - q[0] * p[1];
    }
    if hull.is_empty() {
        b = [0.0; 4];
    }
    (b, twice.abs() / 2.0)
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

    let color = thumbnail::parse_color(
        raw.str("filament_colour")
            .or_else(|| raw.str("default_filament_colour"))
            .filter(|c| !c.is_empty())
            .unwrap_or("#00AE42"),
    );
    // The bed from above, as Bambu frames `top_<n>.png` and `pick_<n>.png`.
    let area = raw.points("printable_area");
    let bed = if area.len() >= 3 {
        area.iter().fold(([f64::MAX; 2], [f64::MIN; 2]), |(lo, hi), &(x, y)| ([lo[0].min(x), lo[1].min(y)], [hi[0].max(x), hi[1].max(y)]))
    } else {
        ([0.0, 0.0], [256.0, 256.0])
    };
    let view = thumbnail::TopView::new(bed, 512);
    let id = |k: usize| FIRST_IDENTIFY_ID + u32::try_from(k).unwrap_or(0);
    let picks: Vec<(u32, &[[f64; 2]])> = plate.objects.iter().enumerate().map(|(k, o)| (id(k), o.hull.as_slice())).collect();
    // Each slot's colour, for the pictures drawn from the meshes.
    let colours: Vec<[u8; 3]> = match multi {
        Some(m) => m.slots.iter().map(|r| r.str("filament_colour").filter(|c| !c.is_empty()).map_or(color, thumbnail::parse_color)).collect(),
        None => vec![color],
    };
    let solids = plate.solids;
    let solid_picks: Vec<(u32, thumbnail::Solid<'_>)> =
        if solids.len() == plate.objects.len() { solids.iter().enumerate().map(|(k, &s)| (id(k), s)).collect() } else { Vec::new() };
    // The pictures need only the meshes or the paths: drawn on threads of
    // their own while the G-code is written (the writer takes longer than
    // all of them together).
    let (gcode, pictures) = std::thread::scope(|scope| {
        let big = scope.spawn(|| {
            if solids.is_empty() {
                (thumbnail::encode_png(&thumbnail::render(print, 512, color)), thumbnail::encode_png(&thumbnail::render_flat(print, 512, color)))
            } else {
                let (lit, flat) = thumbnail::render_solids(solids, 512, &colours);
                (thumbnail::encode_png(&lit), thumbnail::encode_png(&flat))
            }
        });
        let rest = scope.spawn(|| {
            let small = if solids.is_empty() { thumbnail::render(print, 128, color) } else { thumbnail::render_solids_lit(solids, 128, &colours) };
            let above = (!picks.is_empty()).then(|| {
                let top = if solids.is_empty() { thumbnail::render_top(print, view, color) } else { thumbnail::render_solids_top(solids, view, &colours) };
                let pick = if solid_picks.is_empty() { thumbnail::render_pick(&picks, view) } else { thumbnail::render_solids_pick(&solid_picks, view) };
                (thumbnail::encode_png(&top), thumbnail::encode_png(&pick))
            });
            (thumbnail::encode_png(&small), above)
        });
        let gcode = match multi {
            Some(m) => write_gcode_multi(print, cfg, raw, opts, m),
            None => write_gcode(print, cfg, raw, opts),
        };
        (gcode, (joined(big), joined(rest)))
    });
    let gcode = gcode.map_err(ExportError::Gcode)?;
    let ((big, no_light), (small, above)) = pictures;
    let (top, pick) = above.unzip();
    lap("gcode and thumbnails", &mut timings);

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
        layer_count: print.layers.len(),
        objects: plate
            .objects
            .iter()
            .map(|o| {
                let (bbox, area) = footprint_box(&o.hull);
                ObjectInfo { name: o.name.clone(), bbox, area }
            })
            .collect(),
    };
    let mut info = info;
    if info.objects.is_empty() {
        info.objects.push(ObjectInfo { name: object_name.to_owned(), bbox: info.first_layer_bbox, area: first_layer_area });
    }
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
        thumbnail_no_light_png: &no_light,
        thumbnail_small_png: &small,
        top_png: top.as_deref().unwrap_or_default(),
        pick_png: pick.as_deref().unwrap_or_default(),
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

/// A scoped thread's result (its panic goes on).
fn joined<T>(h: std::thread::ScopedJoinHandle<'_, T>) -> T {
    h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
}
