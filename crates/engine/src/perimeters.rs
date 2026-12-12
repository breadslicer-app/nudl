//! Classic walls: inward offsets of each island's outline, one per wall loop,
//! and the region left inside them for infill.
//!
//! Follows libslic3r's `PerimeterGenerator` (classic mode): the outer wall's
//! centreline sits half an outer-wall width inside the outline, the first
//! inner wall half an outer spacing plus half an inner spacing further in, and
//! every next one an inner spacing further. The outer wall is a plain offset
//! (Bambu, `detect_thin_wall` off): anything wider than its line keeps a
//! loop, and narrow, short islands get a thinner outer line and nothing
//! inside it. Every inner step is an opening (shrink, then grow back a
//! little) so parts too thin for a line drop out instead of producing
//! degenerate loops.
//!
//! Gaps: while offsetting, the strip between each wall's inner edge and the
//! next wall's outer edge that the next wall leaves unfilled is collected, and
//! one more offset past the last wall finds the strips inside it too narrow
//! for another wall. Those become gap fill (`gap_fill`), as in libslic3r's
//! classic generator; when nothing fits past the last wall, the whole inside
//! is gap fill and there is no infill.
//
//! One wall on top (`only_one_wall_top`, Bambu's `top_one_wall_type = all
//! top`): the object's topmost layer gets only the outer wall, and where a
//! layer's top surface (not covered by the layer above) is wider than the
//! top area threshold, the inner walls stop short of it so the top surface
//! fill reaches the outer wall.
//
// TODO: thin-wall detection (`detect_thin_wall`, off in the A1 profiles).

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, Paths, scaled};

// Arachne lives beside the classic generator (src/arachne/), declared here
// so the walls stay one module tree.
#[path = "arachne/mod.rs"]
pub(crate) mod arachne;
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
    /// Arachne's variable-width walls, in print order (`wall_generator =
    /// arachne`); empty for classic walls. `loops` then mirrors the closed
    /// ones, for the seam placer only.
    pub(crate) arachne: Vec<arachne::ArachneWall>,
    /// Bambu's `fuzzy_skin_allows_overhang_slowdown` for these walls: false
    /// when fuzzy skin reaches them, and then they get no overhang degrees
    /// (set by `fuzzy::apply`).
    pub(crate) overhang_degrees: bool,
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

/// The outlines of the layers next to the one being walled.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Neighbours<'a> {
    /// The layer above; `None` on the object's topmost layer.
    pub(crate) upper: Option<&'a Paths>,
    /// The layer below; `None` on the first layer.
    pub(crate) lower: Option<&'a Paths>,
}

/// Walls of every island of one layer.
pub(crate) fn make_walls(
    slices: &[ExPolygon],
    height: f64,
    widths: &LayerWidths,
    cfg: &PrintConfig,
    nb: Neighbours<'_>,
) -> Vec<IslandWalls> {
    // The layer above grown by the top area threshold, shared by every
    // island's one-wall-on-top split.
    let upper_grown = match nb.upper {
        Some(upper) if cfg.only_one_wall_top && cfg.wall_loops > 1 => {
            let ext_sp = scaled(spacing(widths.outer, height)) as f64;
            let min_width = cfg.top_area_threshold * (ext_sp / 2.0).max(scaled(widths.inner) as f64 / 2.0);
            Some(nudl_geom::offset(upper, min_width, Join::Miter))
        }
        _ => None,
    };
    slices
        .iter()
        .map(|island| {
            if cfg.arachne.enabled {
                // Bambu's `process_arachne`; classic where Arachne cannot
                // build its Voronoi diagram.
                if let Some(w) = arachne::island_walls(island, height, widths, cfg, nb, nb.lower.is_none()) {
                    return w;
                }
            }
            island_walls(island, height, widths, cfg, nb, upper_grown.as_ref())
        })
        .collect()
}

/// Bambu's "only one wall on top": splits the region inside the outer wall
/// (`last`, the outer wall's centreline region) into what keeps the inner
/// walls and the top surface they leave to the top fill. Returns the new
/// `last` and the top fill region (bounded by the outer wall's inner edge).
#[allow(clippy::too_many_arguments)]
fn one_wall_top(
    last: &ExPolygons,
    upper_grown: &Paths,
    lower: Option<&Paths>,
    widths: &LayerWidths,
    ext_spacing: f64,
    inner_spacing: f64,
    has_gap_fill: bool,
    cfg: &PrintConfig,
) -> (ExPolygons, Paths) {
    let wall_loops = f64::from(cfg.wall_loops);
    let ext_sp = scaled(ext_spacing) as f64;
    let in_sp = scaled(inner_spacing) as f64;
    let mut offset_top = 1.5 * (scaled(widths.outer) as f64 + in_sp * (wall_loops - 1.0));
    let inner_part = 0.9 * if cfg.wall_loops <= 1 { 0.0 } else { in_sp * (wall_loops - 1.0) };
    offset_top = if offset_top > inner_part { offset_top - inner_part } else { 0.0 };
    let min_width = cfg.top_area_threshold * (ext_sp / 2.0).max(scaled(widths.inner) as f64 / 2.0);

    let last_paths = nudl_geom::to_paths(last);
    let fill_clip = nudl_geom::offset(&last_paths, -ext_sp, Join::Miter);
    let top = nudl_geom::difference(&last_paths, upper_grown);
    if top.is_empty() {
        return (last.clone(), Paths::new());
    }
    let temp_gap = nudl_geom::difference(&top, &fill_clip);
    let mut inner = nudl_geom::difference(
        &last_paths,
        &nudl_geom::offset(&top, offset_top + min_width - ext_sp / 2.0, Join::Miter),
    );
    if let Some(lower) = lower {
        let bridge_offset = ext_sp.max(scaled(widths.inner) as f64);
        let over_air = nudl_geom::difference(&last_paths, lower);
        if !over_air.is_empty() {
            let checker = nudl_geom::offset(&over_air, 1.5 * bridge_offset, Join::Miter);
            if !nudl_geom::intersection(&checker, &inner).is_empty() {
                inner.extend(checker);
                inner = nudl_geom::union(&inner);
            }
        }
    }
    let top_fill = nudl_geom::difference(&fill_clip, &inner);
    let mut new_last = nudl_geom::intersection(&inner, &last_paths);
    if has_gap_fill {
        new_last.extend(temp_gap);
    }
    // The top fill reaches the outer wall's inner edge.
    let edge = nudl_geom::offset(&last_paths, -ext_sp / 2.0, Join::Miter);
    let top_region = nudl_geom::intersection(&edge, &nudl_geom::offset(&top_fill, ext_sp / 2.0, Join::Miter));
    (nudl_geom::union_ex(&new_last), top_region)
}

/// Bambu's tolerance for the narrow-island test of the outer wall
/// (`SMALLER_EXT_INSET_OVERLAP_TOLERANCE`).
const SMALLER_EXT_INSET_OVERLAP_TOLERANCE: f64 = 0.22;
/// Bambu's `narrow_loop_length_threshold`, mm: a narrow island shorter than
/// this gets the thinner outer line.
const NARROW_LOOP_LENGTH_THRESHOLD: f64 = 10.0;

/// The thinner outer wall line of narrow islands, mm (Bambu's
/// `smaller_ext_perimeter_flow`).
pub(crate) fn smaller_outer_width(outer: f64, ext_spacing: f64) -> f64 {
    outer - 0.5 * SMALLER_EXT_INSET_OVERLAP_TOLERANCE * ext_spacing
}

/// The outer wall's centreline regions of `last` (pass 0 of Bambu's
/// `process_classic` with `detect_thin_wall` off): `(normal, narrow)`.
/// Each island is offset by half the outer width with no opening, unless it
/// is too narrow for two lines (an opening with the smaller tolerance leaves
/// nothing) and shorter than [`NARROW_LOOP_LENGTH_THRESHOLD`]: then it gets
/// the thinner line.
fn outer_offsets(last: &[ExPolygon], outer: f64, ext_spacing: f64) -> (ExPolygons, ExPolygons) {
    let w = scaled(outer) as f64;
    let min_smaller = (scaled(ext_spacing) as f64 * (1.0 - SMALLER_EXT_INSET_OVERLAP_TOLERANCE)).trunc();
    let smaller_w = scaled(smaller_outer_width(outer, ext_spacing)) as f64;
    let mut normal = Vec::new();
    let mut narrow = Vec::new();
    for poly in last {
        let one = std::slice::from_ref(poly);
        let opened = nudl_geom::offset2_ex(one, -(w / 2.0 + min_smaller / 2.0), min_smaller / 2.0, Join::Miter);
        if opened.is_empty() && poly.area() < (w + min_smaller) * scaled(NARROW_LOOP_LENGTH_THRESHOLD) as f64 {
            narrow.extend(nudl_geom::offset_ex(one, -smaller_w / 2.0, Join::Miter));
        } else {
            normal.extend(nudl_geom::offset_ex(one, -w / 2.0, Join::Miter));
        }
    }
    (normal, narrow)
}

fn island_walls(
    island: &ExPolygon,
    height: f64,
    widths: &LayerWidths,
    cfg: &PrintConfig,
    nb: Neighbours<'_>,
    upper_grown: Option<&Paths>,
) -> IslandWalls {
    let ext_spacing = spacing(widths.outer, height);
    let inner_spacing = spacing(widths.inner, height);
    let has_gap_fill = cfg.gap_infill.speed > 0.0;
    let look_past_last = has_gap_fill && cfg.sparse_infill_density > 0.0;
    let mut loop_number = cfg.wall_loops as usize;
    // Bambu: the object's topmost layer gets only the outer wall.
    if cfg.only_one_wall_top && nb.upper.is_none() && loop_number > 1 {
        loop_number = 1;
    }
    let mut top_region = Paths::new();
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
        // Bambu's outer wall (`process_classic`, `detect_thin_wall` off): a
        // plain offset with no opening, so anything wider than the line
        // keeps its loop; narrow, short islands get a thinner line and no
        // inner walls (they do not feed `last`).
        let (next, narrow) = if i == 0 {
            outer_offsets(&last, widths.outer, ext_spacing)
        } else {
            (
                nudl_geom::offset2_ex(&last, -(d + min_half - 1.0), min_half - 1.0, Join::Miter),
                Vec::new(),
            )
        };
        if i == 0 && !narrow.is_empty() {
            let w = smaller_outer_width(widths.outer, ext_spacing);
            for poly in &narrow {
                loops.push(WallLoop {
                    path: poly.contour.clone(),
                    depth: 0,
                    width: w,
                });
                for hole in &poly.holes {
                    loops.push(WallLoop {
                        path: hole.clone(),
                        depth: 0,
                        width: w,
                    });
                }
            }
            if next.is_empty() {
                // Only the thin loop: nothing inside it.
                made = 1;
                last = Vec::new();
                break;
            }
        }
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
        if i == 0
            && loop_number > 1
            && cfg.only_one_wall_top
            && let Some(upper) = upper_grown
        {
            {
                let (new_last, top) = one_wall_top(
                    &last,
                    upper,
                    nb.lower,
                    widths,
                    ext_spacing,
                    inner_spacing,
                    has_gap_fill,
                    cfg,
                );
                last = new_last;
                top_region = top;
            }
        }
    }

    let gap_params = GapParams {
        perimeter_width: widths.inner,
        perimeter_spacing: inner_spacing,
        height,
        resolution: cfg.resolution,
        filter_length: cfg.filter_out_gap_fill,
    };
    let (gap_fill, covered) = make_gap_fill(&gaps, &gap_params);

    let mut fill_base = if cfg.wall_loops == 0 {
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

    if !top_region.is_empty() {
        let mut all = nudl_geom::to_paths(&fill_base);
        all.extend(top_region);
        fill_base = nudl_geom::union_ex(&all);
    }

    IslandWalls {
        outline: island.clone(),
        loops,
        fill_base,
        gap_fill,
        arachne: Vec::new(),
        overhang_degrees: true,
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
        // A layer in the middle of a prism: the same outline above and below.
        let same = rect(w, h).to_paths();
        let nb = Neighbours {
            upper: Some(&same),
            lower: Some(&same),
        };
        make_walls(&[rect(w, h)], 0.2, &widths, &c, nb).remove(0)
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
