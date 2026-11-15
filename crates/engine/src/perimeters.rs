//! Classic walls: inward offsets of each island's outline, one per wall loop,
//! and the region left inside them for infill.
//!
//! Follows libslic3r's `PerimeterGenerator` (classic mode): the outer wall's
//! centreline sits half an outer-wall width inside the outline, the first
//! inner wall half an outer spacing plus half an inner spacing further in, and
//! every next one an inner spacing further. Each step is an opening
//! (shrink, then grow back a little) so parts too thin for a line drop out
//! instead of producing degenerate loops.
//!
//! Gaps: while offsetting, the strip between each wall's inner edge and the
//! next wall's outer edge that the next wall leaves unfilled is collected, and
//! one more offset past the last wall finds the strips inside it too narrow
//! for another wall. Those become gap fill (`gap_fill`), as in libslic3r's
//! classic generator; when nothing fits past the last wall, the whole inside
//! is gap fill and there is no infill.
//
// TODO: only_one_wall_top, Arachne (variable-width walls), thin-wall
// detection, Bambu's narrower outer wall for small islands.

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, scaled};
use nudl_profile::PrintConfig;

use crate::gap_fill::{GapParams, make_gap_fill};
use crate::toolpath::ExtrusionPath;

/// How much thinner than a line's spacing a strip may be and still get the
/// line (libslic3r's INSET_OVERLAP_TOLERANCE).
pub(crate) const INSET_OVERLAP_TOLERANCE: f64 = 0.4;
/// libslic3r's `ClipperSafetyOffset`.
const SAFETY: f64 = 10.0;
/// Gaps smaller than this (0.001 mm², units²) cannot hold a gap fill line.
const MIN_GAP_AREA: f64 = 1.0e9;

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
    /// Gap fill between and inside the walls, printed after the walls.
    pub(crate) gap_fill: Vec<ExtrusionPath>,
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
    let has_gap_fill = cfg.gap_infill.speed > 0.0;
    let look_past_last = has_gap_fill && cfg.sparse_infill_density > 0.0;
    let loop_number = cfg.wall_loops as usize;
    let mut loops = Vec::new();
    let mut gaps: ExPolygons = Vec::new();
    let mut last: ExPolygons = vec![island.clone()];
    let mut made = 0usize;
    let mut nothing_left = false;
    // Pass `loop_number` (one past the last wall) only looks for gaps.
    let passes = if loop_number == 0 {
        0
    } else {
        loop_number + usize::from(look_past_last)
    };
    for i in 0..passes {
        let (dist, min_spacing, width) = match i {
            0 => (widths.outer / 2.0, ext_spacing, widths.outer),
            1 => (
                (ext_spacing + inner_spacing) / 2.0,
                inner_spacing,
                widths.inner,
            ),
            _ => (inner_spacing, inner_spacing, widths.inner),
        };
        let min_half = scaled(min_spacing * (1.0 - INSET_OVERLAP_TOLERANCE) / 2.0) as f64;
        let d = scaled(dist) as f64;
        let next = nudl_geom::offset2_ex(&last, -(d + min_half - 1.0), min_half - 1.0, Join::Miter);
        if i >= 1 && has_gap_fill {
            // Between the previous wall's inner edge and this one's outer
            // edge (the safety offset keeps hairline slivers out).
            let inner_edge = nudl_geom::offset(&nudl_geom::to_paths(&last), -0.5 * d, Join::Miter);
            let next_edge =
                nudl_geom::offset(&nudl_geom::to_paths(&next), 0.5 * d + SAFETY, Join::Miter);
            // The next wall's outer edge lies inside the previous wall's
            // inner edge; when their areas match there is no gap to find.
            let spare: f64 = inner_edge.iter().map(nudl_geom::area).sum::<f64>()
                - next_edge.iter().map(nudl_geom::area).sum::<f64>();
            if spare > MIN_GAP_AREA {
                gaps.extend(nudl_geom::difference_ex(&inner_edge, &next_edge));
            }
        }
        if next.is_empty() {
            nothing_left = true;
            break;
        }
        if i >= loop_number {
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

    let gap_params = GapParams {
        perimeter_width: widths.inner,
        perimeter_spacing: inner_spacing,
        height,
        resolution: cfg.resolution,
        filter_length: cfg.filter_out_gap_fill,
    };
    let (gap_fill, covered) = make_gap_fill(&gaps, &gap_params);

    let fill_base = if cfg.wall_loops == 0 {
        vec![island.clone()]
    } else if made == 0 || nothing_left {
        Vec::new()
    } else {
        let region = if covered.is_empty() {
            last
        } else {
            nudl_geom::difference_ex(&nudl_geom::to_paths(&last), &covered)
        };
        let last_spacing = if made == 1 {
            ext_spacing
        } else {
            inner_spacing
        };
        let min_fill_half =
            scaled(spacing(widths.solid, height) * (1.0 - INSET_OVERLAP_TOLERANCE) / 2.0) as f64;
        nudl_geom::offset2_ex(
            &region,
            -(scaled(last_spacing / 2.0) as f64 + min_fill_half - 1.0),
            min_fill_half - 1.0,
            Join::Miter,
        )
    };

    IslandWalls {
        outline: island.clone(),
        loops,
        fill_base,
        gap_fill,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolpath::Role;
    use nudl_geom::point_mm;
    use nudl_profile::{BedType, bundled};

    fn cfg() -> PrintConfig {
        let set = bundled::a1_standard_pla().unwrap();
        PrintConfig::from_raw(&set.merged(), BedType::TexturedPei).unwrap()
    }

    fn rect(w: f64, h: f64) -> ExPolygon {
        ExPolygon {
            contour: vec![
                point_mm(0.0, 0.0),
                point_mm(w, 0.0),
                point_mm(w, h),
                point_mm(0.0, h),
            ],
            holes: Vec::new(),
        }
    }

    fn walls_of(w: f64, h: f64) -> IslandWalls {
        let c = cfg();
        let widths = LayerWidths::for_layer(&c, false);
        make_walls(&[rect(w, h)], 0.2, &widths, &c).remove(0)
    }

    fn gap_length(w: &IslandWalls) -> f64 {
        w.gap_fill.iter().map(ExtrusionPath::length_mm).sum()
    }

    #[test]
    fn a_wall_too_thin_for_an_inner_wall_gets_gap_fill_inside_the_outer_one() {
        // 1.2 mm: the outer wall fits, an inner wall does not; the 0.39 mm
        // left between the outer wall's sides is gap fill, with no infill.
        let w = walls_of(20.0, 1.2);
        assert!(w.loops.iter().all(|l| l.depth == 0), "only the outer wall");
        assert!(w.fill_base.is_empty());
        let len = gap_length(&w);
        assert!(len > 18.0, "gap fill along the wall: {len} mm");
        for p in &w.gap_fill {
            assert_eq!(p.role, Role::GapFill);
            assert!(p.width > 0.3 && p.width < 0.5, "width {}", p.width);
        }
    }

    #[test]
    fn a_slot_too_narrow_for_infill_between_the_walls_is_gap_filled() {
        // 2.2 mm: both walls fit and leave a ~0.59 mm strip inside: too
        // narrow for another wall or infill, so one gap fill line.
        let w = walls_of(20.0, 2.2);
        assert_eq!(w.loops.iter().filter(|l| l.depth == 1).count(), 1);
        assert!(w.fill_base.is_empty());
        let len = gap_length(&w);
        assert!(len > 18.0, "gap fill along the slot: {len} mm");
        let widest = w.gap_fill.iter().map(|p| p.width).fold(0.0, f64::max);
        assert!(widest > 0.55 && widest < 0.7, "width {widest}");
    }

    #[test]
    fn a_gap_under_the_minimum_width_is_left_empty() {
        // 1.64 mm leaves ~0.03 mm inside the inner wall: below the minimum
        // gap fill width (0.054 mm), so nothing is printed there.
        let w = walls_of(20.0, 1.641);
        assert_eq!(w.loops.iter().filter(|l| l.depth == 1).count(), 1);
        assert!(w.gap_fill.is_empty(), "{} mm of gap fill", gap_length(&w));
    }

    #[test]
    fn a_wide_island_has_infill_and_no_gap_fill() {
        let w = walls_of(20.0, 10.0);
        assert!(!w.fill_base.is_empty());
        assert!(w.gap_fill.is_empty(), "{} mm of gap fill", gap_length(&w));
    }
}
