//! Classic walls: inward offsets of each island's outline, one per wall loop,
//! and the region left inside them for infill.
//!
//! Follows libslic3r's `PerimeterGenerator` (classic mode): the outer wall's
//! centreline sits half an outer-wall width inside the outline, the first
//! inner wall half an outer spacing plus half an inner spacing further in, and
//! every next one an inner spacing further. Each step is an opening
//! (shrink, then grow back a little) so parts too thin for a line drop out
//! instead of producing degenerate loops.
//
// TODO: gap fill between walls that vanish, only_one_wall_top, Arachne
// (variable-width walls), thin-wall detection.

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, scaled};
use nudl_profile::PrintConfig;

/// How much thinner than a line's spacing a strip may be and still get the
/// line (libslic3r's INSET_OVERLAP_TOLERANCE).
const INSET_OVERLAP_TOLERANCE: f64 = 0.4;

/// Slic3r's spacing between the centrelines of 2 adjacent lines of `width`
/// and `height` (mm): the rounded sides overlap.
pub(crate) fn spacing(width: f64, height: f64) -> f64 {
    width - height * (1.0 - std::f64::consts::FRAC_PI_4)
}

/// One wall loop: a closed centreline.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WallLoop {
    pub(crate) path: Path,
    /// 0 is the outer wall.
    pub(crate) depth: usize,
    /// Line width, mm.
    pub(crate) width: f64,
}

/// An island (one connected outline) with its walls and the area left for
/// infill.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct IslandWalls {
    pub(crate) outline: ExPolygon,
    pub(crate) loops: Vec<WallLoop>,
    /// Inside the innermost wall: touches the inner edge of that wall.
    pub(crate) fill_base: ExPolygons,
}

/// Line widths of the walls and infill on a layer, mm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LayerWidths {
    pub(crate) outer: f64,
    pub(crate) inner: f64,
    pub(crate) sparse: f64,
    pub(crate) solid: f64,
    pub(crate) top: f64,
    pub(crate) bottom: f64,
}

impl LayerWidths {
    pub(crate) fn for_layer(cfg: &PrintConfig, first: bool) -> Self {
        if first {
            let w = cfg.first_layer_line_width;
            Self {
                outer: w,
                inner: w,
                sparse: w,
                solid: w,
                top: w,
                bottom: w,
            }
        } else {
            Self {
                outer: cfg.outer_wall_line_width,
                inner: cfg.inner_wall_line_width,
                sparse: cfg.sparse_infill_line_width,
                solid: cfg.solid_infill_line_width,
                top: cfg.top_surface_line_width,
                bottom: cfg.solid_infill_line_width,
            }
        }
    }
}

/// Walls of every island of one layer.
pub(crate) fn make_walls(
    slices: &[ExPolygon],
    height: f64,
    widths: &LayerWidths,
    cfg: &PrintConfig,
) -> Vec<IslandWalls> {
    slices
        .iter()
        .map(|island| island_walls(island, height, widths, cfg))
        .collect()
}

fn island_walls(
    island: &ExPolygon,
    height: f64,
    widths: &LayerWidths,
    cfg: &PrintConfig,
) -> IslandWalls {
    let ext_spacing = spacing(widths.outer, height);
    let inner_spacing = spacing(widths.inner, height);
    let mut loops = Vec::new();
    let mut last: ExPolygons = vec![island.clone()];
    let mut made = 0usize;
    for i in 0..cfg.wall_loops as usize {
        let (dist, min_spacing, width) = match i {
            0 => (widths.outer / 2.0, ext_spacing, widths.outer),
            1 => ((ext_spacing + inner_spacing) / 2.0, inner_spacing, widths.inner),
            _ => (inner_spacing, inner_spacing, widths.inner),
        };
        let min_half = scaled(min_spacing * (1.0 - INSET_OVERLAP_TOLERANCE) / 2.0) as f64;
        let next = nudl_geom::offset2_ex(
            &last,
            -(scaled(dist) as f64 + min_half - 1.0),
            min_half - 1.0,
            Join::Miter,
        );
        if next.is_empty() {
            break;
        }
        for poly in &next {
            loops.push(WallLoop {
                path: poly.contour.clone(),
                depth: i,
                width,
            });
            for hole in &poly.holes {
                loops.push(WallLoop {
                    path: hole.clone(),
                    depth: i,
                    width,
                });
            }
        }
        last = next;
        made += 1;
    }

    let fill_base = if cfg.wall_loops == 0 {
        vec![island.clone()]
    } else if made == 0 {
        Vec::new()
    } else {
        let last_spacing = if made == 1 { ext_spacing } else { inner_spacing };
        let min_fill_half = scaled(spacing(widths.solid, height) * (1.0 - INSET_OVERLAP_TOLERANCE) / 2.0) as f64;
        nudl_geom::offset2_ex(
            &last,
            -(scaled(last_spacing / 2.0) as f64 + min_fill_half - 1.0),
            min_fill_half - 1.0,
            Join::Miter,
        )
    };

    IslandWalls {
        outline: island.clone(),
        loops,
        fill_base,
    }
}
