//! Concentric fill: loops following the region's outline inwards, for narrow
//! internal solid and the floating vertical shell (Bambu's
//! `ipConcentricInternal` / `ipFloatingConcentric`). Bambu builds these with
//! Arachne's variable widths; here the loops have the line's width and what
//! is too narrow for a loop (thinner than 2 lines) gets a single line along
//! its middle, as wide as the strip (the gap fill medial axis), which is
//! what Arachne prints there too.

use nudl_geom::{ExPolygons, Join, Paths};

use crate::gap_fill::{GapParams, make_gap_fill};
use crate::toolpath::{ExtrusionPath, Role};

/// Keeps hairline slivers out of the thin rest (units).
const SAFETY: f64 = 10.0;

/// Loops and centre lines for `material`, the region the extrusions cover
/// (out to the walls, overlap included). `spacing` and `width` are in mm.
pub(crate) fn concentric(
    material: &ExPolygons,
    role: Role,
    width: f64,
    height: f64,
    spacing: f64,
    resolution: f64,
) -> Vec<ExtrusionPath> {
    let mut out = Vec::new();
    if material.is_empty() {
        return out;
    }
    let s = nudl_geom::scaled(spacing) as f64;
    // A strip worth a line: at least a line wide and 2 lines long.
    let min_area = 2.0 * s * s;
    let mut cur: ExPolygons = material.clone();
    let mut strips: Paths = Vec::new();
    let mut guard = 0;
    while !cur.is_empty() && guard < 1000 {
        guard += 1;
        // Centrelines of the next loop where a loop fits without its sides
        // overlapping (the material is at least 2 lines wide there).
        let centres = nudl_geom::offset2_ex(&cur, -s, 0.5 * s, Join::Miter);
        let covered = nudl_geom::offset(
            &nudl_geom::to_paths(&centres),
            0.5 * s + SAFETY,
            Join::Miter,
        );
        let thin = nudl_geom::difference_ex(&nudl_geom::to_paths(&cur), &covered);
        // Corner slivers left between a loop and the outline carry no line.
        strips.extend(
            thin.into_iter()
                .filter(|p| p.area() > min_area)
                .flat_map(|p| p.to_paths()),
        );
        if centres.is_empty() {
            break;
        }
        for poly in &centres {
            for ring in std::iter::once(&poly.contour).chain(poly.holes.iter()) {
                if ring.len() >= 3 {
                    out.push(ExtrusionPath {
                        role,
                        points: ring.clone(),
                        closed: true,
                        width,
                        height,
                        speed_cap: 0.0,
                    });
                }
            }
        }
        // What is left inside the loops.
        cur = nudl_geom::offset_ex(&centres, -0.5 * s, Join::Miter);
    }
    if !strips.is_empty() {
        let gaps = nudl_geom::union_ex(&strips);
        let params = GapParams {
            perimeter_width: width,
            perimeter_spacing: spacing,
            height,
            resolution,
            filter_length: 0.0,
        };
        let (gap, _covered): (Vec<ExtrusionPath>, Paths) = make_gap_fill(&gaps, &params);
        out.extend(gap.into_iter().map(|mut p| {
            p.role = role;
            p
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn rect(w: f64, h: f64) -> ExPolygons {
        nudl_geom::union_ex(&vec![vec![
            point_mm(0.0, 0.0),
            point_mm(w, 0.0),
            point_mm(w, h),
            point_mm(0.0, h),
        ]])
    }

    #[test]
    fn a_strip_gets_loops_and_a_centre_line() {
        // 2 mm wide: loops while they fit, the middle as one line.
        let paths = concentric(&rect(20.0, 2.0), Role::SolidInfill, 0.42, 0.2, 0.377, 0.012);
        let loops = paths.iter().filter(|p| p.closed).count();
        assert!(loops >= 2, "{loops} loops");
        assert!(paths.iter().all(|p| p.role == Role::SolidInfill));
        let len: f64 = paths.iter().map(ExtrusionPath::length_mm).sum();
        // About 2 / 0.377 lines of 20 mm.
        assert!(len > 90.0 && len < 130.0, "{len} mm");
    }

    #[test]
    fn a_strip_narrower_than_two_lines_is_one_line() {
        // 0.6 mm: one line along the middle, not a loop going both ways.
        let paths = concentric(
            &rect(20.0, 0.6),
            Role::FloatingVerticalShell,
            0.42,
            0.2,
            0.377,
            0.012,
        );
        assert!(paths.iter().all(|p| !p.closed));
        let len: f64 = paths.iter().map(ExtrusionPath::length_mm).sum();
        assert!(len > 18.0 && len < 21.0, "{len} mm");
        let w = paths.iter().map(|p| p.width).fold(0.0, f64::max);
        assert!(w > 0.5 && w < 0.7, "width {w}");
    }
}
