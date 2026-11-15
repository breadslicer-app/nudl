//! The FDM slicing engine.
//!
//! [`slice`] takes a mesh already placed on the bed and the typed print
//! configuration, and returns per-layer toolpaths ([`SlicedPrint`]) for the
//! G-code writer. The stages follow libslic3r's order:
//!
//! 1. `layers`: the layer heights (first layer, then uniform).
//! 2. `slicing`: mesh to polygons per layer (the vendored `sc-sl1cer`).
//! 3. `perimeters`: classic walls by inward offsets, and the region left for
//!    infill.
//! 4. `surfaces`: top, bottom and internal regions by comparing each layer
//!    with the shells above and below.
//! 5. `infill`: solid (monotonic lines) and sparse (grid/rectilinear) fill.
//! 6. `ordering`: print order inside each layer, to keep travel short.
//!
//! Every stage is parallel over layers where the data allows it.

mod gap_fill;
mod infill;
mod layers;
mod medial_axis;
mod ordering;
mod perimeters;
mod regions;
mod surfaces;
pub mod toolpath;

#[cfg(test)]
mod tests;

pub use toolpath::{ExtrusionPath, LayerToolpaths, Role, SlicedPrint};

use std::time::{Duration, Instant};

use nudl_geom::{Paths, Point};
use nudl_profile::PrintConfig;
use perimeters::LayerWidths;
use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;

/// Why slicing failed.
#[derive(Debug)]
pub enum SliceError {
    /// The mesh could not be sliced (not closed, or broken topology).
    Mesh(sc_sl1cer::error::SliceError),
    /// Nothing to print: the mesh is empty or below the bed.
    Empty,
}

impl std::fmt::Display for SliceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mesh(e) => write!(f, "the mesh cannot be sliced: {e}"),
            Self::Empty => write!(f, "nothing to print"),
        }
    }
}

impl std::error::Error for SliceError {}

/// Slices `mesh` (bed coordinates, mm, resting on Z = 0) into toolpaths.
///
/// # Errors
///
/// See [`SliceError`].
pub fn slice(mesh: &IndexedMesh, cfg: &PrintConfig) -> Result<SlicedPrint, SliceError> {
    let mut timings = Vec::new();
    let mut clock = Instant::now();
    let mut lap = |name: &'static str, timings: &mut Vec<(&'static str, Duration)>| {
        timings.push((name, clock.elapsed()));
        clock = Instant::now();
    };

    let max_z = mesh
        .vertices()
        .iter()
        .map(|v| f64::from(v[2]))
        .fold(f64::NEG_INFINITY, f64::max);
    let mut specs = layers::plan(max_z, cfg);
    if specs.is_empty() {
        return Err(SliceError::Empty);
    }
    let mut slices = layers::slice_layers(mesh, &specs, cfg)?;
    // Layers above the last one with anything in it are not printed.
    while slices.last().is_some_and(Vec::is_empty) {
        slices.pop();
        specs.pop();
    }
    if slices.is_empty() {
        return Err(SliceError::Empty);
    }
    lap("slice", &mut timings);

    let widths: Vec<LayerWidths> = (0..specs.len())
        .map(|i| LayerWidths::for_layer(cfg, i == 0))
        .collect();
    let walls: Vec<Vec<perimeters::IslandWalls>> = slices
        .par_iter()
        .zip(specs.par_iter())
        .zip(widths.par_iter())
        .map(|((s, spec), w)| perimeters::make_walls(s, spec.height(), w, cfg))
        .collect();
    lap("perimeters", &mut timings);

    let outlines: Vec<Paths> = slices.par_iter().map(|s| nudl_geom::to_paths(s)).collect();
    let fills: Vec<Paths> = walls
        .par_iter()
        .map(|islands| islands.iter().flat_map(|i| nudl_geom::to_paths(&i.fill_base)).collect())
        .collect();
    let heights: Vec<f64> = specs.iter().map(layers::LayerSpec::height).collect();
    let surfaces = surfaces::classify(&outlines, &fills, &heights, cfg);
    lap("surfaces", &mut timings);

    let infill: Vec<Vec<Vec<ExtrusionPath>>> = (0..specs.len())
        .into_par_iter()
        .map(|i| infill::make_fills(i, specs[i].height(), &walls[i], &surfaces[i], &widths[i], cfg))
        .collect();
    lap("infill", &mut timings);

    let layers: Vec<LayerToolpaths> = walls
        .par_iter()
        .zip(infill)
        .enumerate()
        .map(|(i, (islands, fills))| LayerToolpaths {
            index: i,
            print_z: specs[i].top,
            height: specs[i].height(),
            paths: ordering::order_layer(islands, fills, specs[i].height(), Point::new(0, 0)),
            internal_regions: regions::internal(&outlines, i, cfg.outer_wall_line_width),
            overhang_regions: regions::overhangs(&outlines, i, cfg.outer_wall_line_width),
        })
        .collect();
    lap("ordering", &mut timings);

    let first_layer_bounds = layers
        .first()
        .map_or(((0.0, 0.0), (0.0, 0.0)), |l| xy_bounds(&l.paths));
    let all = layers.iter().map(|l| xy_bounds(&l.paths)).fold(
        ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN)),
        |(lo, hi), (a, b)| ((lo.0.min(a.0), lo.1.min(a.1)), (hi.0.max(b.0), hi.1.max(b.1))),
    );
    let top = layers.last().map_or(0.0, |l| l.print_z);
    Ok(SlicedPrint {
        layers,
        first_layer_bounds,
        bounds: ((all.0.0, all.0.1, 0.0), (all.1.0, all.1.1, top)),
        timings,
    })
}

/// Bounds of every point of `paths`, mm: `(min, max)`.
fn xy_bounds(paths: &[ExtrusionPath]) -> ((f64, f64), (f64, f64)) {
    let mut lo = (f64::MAX, f64::MAX);
    let mut hi = (f64::MIN, f64::MIN);
    for p in paths.iter().flat_map(|p| p.points.iter()) {
        let (x, y) = (nudl_geom::unscaled(p.x), nudl_geom::unscaled(p.y));
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    (lo, hi)
}

/// Slic3r's extruded volume per millimetre of a line of `width` x `height`
/// (mm): a rectangle with semicircular sides, mm³/mm.
#[must_use]
pub fn mm3_per_mm(width: f64, height: f64) -> f64 {
    height * (width - height * (1.0 - std::f64::consts::FRAC_PI_4))
}
