//! Infill: parallel lines clipped to a region, chained into serpentines.
//!
//! Solid surfaces (top, bottom, internal solid) are monotonic rectilinear:
//! lines at the solid direction, turned 90° every layer, swept from one side
//! to the other. Bridges run in the direction the surface stage picked for
//! each one; narrow internal solid and the floating vertical shell are
//! concentric ([`crate::concentric`]). Sparse "grid" is 2 sets of lines (the infill
//! direction and 90° from it) on every layer, anchored to the bed origin so
//! they stack from layer to layer.
//!
//! Each line set is chained: from the end of a line the sweep continues on
//! the next line over when the short link between them stays inside the
//! region, which turns most of a region into a few long extrusions instead of
//! many short ones (fewer travels and retractions).
//
// TODO: Bambu's even spacing of solid lines (adjust_solid_spacing), other
// sparse patterns (gyroid, cubic, lightning), ironing.

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, Paths, Point, scaled};
use nudl_profile::PrintConfig;

use crate::perimeters::{IslandWalls, LayerWidths, spacing};

// Kept next to its only caller rather than in lib.rs.
#[path = "infill_connect.rs"]
mod infill_connect;
use crate::surfaces::LayerSurfaces;
use crate::toolpath::{ExtrusionPath, Role};

/// Gap between bridge threads, mm (libslic3r's BRIDGE_EXTRA_SPACING).
const BRIDGE_EXTRA_SPACING: f64 = 0.05;

/// One clipped line of a line set.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Segment {
    /// Start (low `t`) and end (high `t`).
    a: Point,
    b: Point,
    /// Index of the line in the set.
    k: i64,
    t0: f64,
    t1: f64,
}

/// Lines at `angle_deg`, `step` units apart (anchored at the origin), clipped
/// to `region`. Pieces shorter than `min_len` units are dropped.
fn hatch(region: &Paths, angle_deg: f64, step: f64, min_len: f64) -> Vec<Segment> {
    let (sin, cos) = angle_deg.to_radians().sin_cos();
    let (dx, dy) = (cos, sin);
    let (nx, ny) = (-sin, cos);
    let mut smin = f64::MAX;
    let mut smax = f64::MIN;
    let mut tmin = f64::MAX;
    let mut tmax = f64::MIN;
    for p in region.iter().flatten() {
        let (x, y) = (p.x as f64, p.y as f64);
        let s = x * nx + y * ny;
        let t = x * dx + y * dy;
        smin = smin.min(s);
        smax = smax.max(s);
        tmin = tmin.min(t);
        tmax = tmax.max(t);
    }
    if smin > smax {
        return Vec::new();
    }
    let k0 = (smin / step).ceil() as i64;
    let k1 = (smax / step).floor() as i64;
    if k1 < k0 {
        return Vec::new();
    }
    let (t_lo, t_hi) = (tmin - 1000.0, tmax + 1000.0);
    let mut lines = Paths::with_capacity((k1 - k0 + 1) as usize);
    for k in k0..=k1 {
        let s = k as f64 * step;
        let p = |t: f64| Point::new((s * nx + t * dx).round() as i64, (s * ny + t * dy).round() as i64);
        lines.push(vec![p(t_lo), p(t_hi)]);
    }
    let clipped = nudl_geom::clip_polylines(&lines, region);
    let mut out = Vec::with_capacity(clipped.len());
    for piece in clipped {
        if piece.len() < 2 {
            continue;
        }
        let (p, q) = (piece[0], piece[piece.len() - 1]);
        let tp = p.x as f64 * dx + p.y as f64 * dy;
        let tq = q.x as f64 * dx + q.y as f64 * dy;
        if (tq - tp).abs() < min_len {
            continue;
        }
        let mid_s = ((p.x + q.x) as f64 * nx + (p.y + q.y) as f64 * ny) / 2.0;
        let k = (mid_s / step).round() as i64;
        let (a, b, t0, t1) = if tp <= tq { (p, q, tp, tq) } else { (q, p, tq, tp) };
        out.push(Segment { a, b, k, t0, t1 });
    }
    out
}

fn inside(region: &[ExPolygon], p: Point) -> bool {
    region.iter().any(|poly| nudl_geom::contains(poly, p))
}

fn link_ok(region: &[ExPolygon], from: Point, to: Point, max_link: f64) -> bool {
    if nudl_geom::dist(from, to) > max_link {
        return false;
    }
    [0.25, 0.5, 0.75].iter().all(|&f| {
        let p = Point::new(
            from.x + ((to.x - from.x) as f64 * f).round() as i64,
            from.y + ((to.y - from.y) as f64 * f).round() as i64,
        );
        inside(region, p)
    })
}

/// Chains a line set into serpentine polylines, sweeping monotonically from
/// the lowest line index up.
fn chain(mut segs: Vec<Segment>, region: &[ExPolygon], max_link: f64) -> Vec<Path> {
    segs.sort_by(|x, y| x.k.cmp(&y.k).then(x.t0.total_cmp(&y.t0)));
    let n = segs.len();
    // Start index of each line `k` in the sorted list.
    let mut starts: Vec<(i64, usize)> = Vec::new();
    for (i, s) in segs.iter().enumerate() {
        if starts.last().is_none_or(|&(k, _)| k != s.k) {
            starts.push((s.k, i));
        }
    }
    let line_range = |k: i64| -> std::ops::Range<usize> {
        match starts.binary_search_by(|&(kk, _)| kk.cmp(&k)) {
            Ok(pos) => {
                let lo = starts[pos].1;
                let hi = starts.get(pos + 1).map_or(n, |&(_, i)| i);
                lo..hi
            }
            Err(_) => 0..0,
        }
    };
    let mut used = vec![false; n];
    let mut out = Vec::new();
    for first in 0..n {
        if used[first] {
            continue;
        }
        used[first] = true;
        let mut cur = first;
        let mut path: Path = vec![segs[cur].a, segs[cur].b];
        loop {
            let end = path[path.len() - 1];
            let c = segs[cur];
            let mut best: Option<(usize, bool, f64)> = None;
            for j in line_range(c.k + 1) {
                if used[j] {
                    continue;
                }
                let s = segs[j];
                if s.t1 < c.t0 || s.t0 > c.t1 {
                    continue;
                }
                let da = nudl_geom::dist(end, s.a);
                let db = nudl_geom::dist(end, s.b);
                let (from_a, d) = if da <= db { (true, da) } else { (false, db) };
                if best.is_none_or(|(_, _, bd)| d < bd) {
                    best = Some((j, from_a, d));
                }
            }
            let Some((j, from_a, _)) = best else {
                break;
            };
            used[j] = true;
            let s = segs[j];
            let (p, q) = if from_a { (s.a, s.b) } else { (s.b, s.a) };
            if link_ok(region, end, p, max_link) {
                path.push(p);
                path.push(q);
            } else {
                out.push(std::mem::replace(&mut path, vec![p, q]));
            }
            cur = j;
        }
        out.push(path);
    }
    out
}

/// Rectilinear lines over `region` at `angle_deg`, `step` units apart,
/// chained into zig-zags where the link between 2 lines stays inside the
/// region and is shorter than `max_link` units (the support's fills).
pub(crate) fn rectilinear(region: &[ExPolygon], angle_deg: f64, step: f64, max_link: f64) -> Vec<Path> {
    if region.is_empty() || step <= 0.0 {
        return Vec::new();
    }
    let paths = nudl_geom::to_paths(region);
    let segs = hatch(&paths, angle_deg, step, 0.0);
    chain(segs, region, max_link)
}

/// What a region is filled with.
#[derive(Clone, Copy, Debug)]
struct FillKind {
    role: Role,
    width: f64,
    /// Distance between lines, mm.
    step: f64,
    angles: [Option<f64>; 2],
    /// Overlap with the inner wall, mm.
    overlap: f64,
    /// Flow height, mm (the layer height; a thick bridge's diameter).
    height: f64,
    /// Concentric loops instead of lines.
    concentric: bool,
}

/// Infill of every island of one layer, in island order.
pub(crate) fn make_fills(
    layer_index: usize,
    height: f64,
    islands: &[IslandWalls],
    surfaces: &LayerSurfaces,
    widths: &LayerWidths,
    cfg: &PrintConfig,
) -> Vec<Vec<ExtrusionPath>> {
    let solid_angle = cfg.solid_infill_direction_deg + if layer_index % 2 == 1 { 90.0 } else { 0.0 };
    let tb_overlap = cfg.top_bottom_infill_wall_overlap * widths.inner;
    let in_overlap = cfg.infill_wall_overlap * widths.inner;
    let solid_kind = |role: Role, width: f64, overlap: f64| FillKind {
        role,
        width,
        step: spacing(width, height),
        angles: [Some(solid_angle), None],
        overlap,
        height,
        concentric: false,
    };
    let concentric_kind = |role: Role| FillKind {
        concentric: true,
        ..solid_kind(role, widths.solid, in_overlap)
    };
    let mut kinds: Vec<(&Paths, FillKind)> = vec![(&surfaces.bottom, solid_kind(Role::BottomSurface, widths.bottom, tb_overlap))];
    for b in &surfaces.bridges {
        // Bambu: internal bridges are always thick, round threads of the
        // nozzle's diameter laid a little apart (width = height = diameter,
        // which the flow formula turns into the thread's circle); external
        // ones are normal solid lines with the bridge flow unless
        // `thick_bridges` is on.
        let kind = if b.internal || cfg.thick_bridges {
            let d = cfg.nozzle_diameter * cfg.bridge_flow.max(0.0).sqrt();
            FillKind {
                role: Role::Bridge,
                width: d,
                step: d + BRIDGE_EXTRA_SPACING,
                angles: [Some(b.angle_deg), None],
                overlap: if b.internal { in_overlap } else { tb_overlap },
                height: d,
                concentric: false,
            }
        } else {
            FillKind {
                angles: [Some(b.angle_deg), None],
                ..solid_kind(Role::Bridge, widths.solid, tb_overlap)
            }
        };
        kinds.push((&b.area, kind));
    }
    kinds.push((&surfaces.solid, solid_kind(Role::SolidInfill, widths.solid, in_overlap)));
    kinds.push((&surfaces.narrow_solid, concentric_kind(Role::SolidInfill)));
    kinds.push((&surfaces.floating, concentric_kind(Role::FloatingVerticalShell)));
    kinds.push((&surfaces.top, solid_kind(Role::TopSurface, widths.top, tb_overlap)));
    if cfg.sparse_infill_density > 0.0 && !surfaces.sparse.is_empty() {
        let sp = spacing(widths.sparse, height);
        let grid = cfg.sparse_infill_pattern != "rectilinear" && cfg.sparse_infill_pattern != "line";
        let (step, angles) = if grid {
            (
                2.0 * sp / cfg.sparse_infill_density,
                [Some(cfg.infill_direction_deg), Some(cfg.infill_direction_deg + 90.0)],
            )
        } else {
            let a = cfg.infill_direction_deg + if layer_index % 2 == 1 { 90.0 } else { 0.0 };
            (sp / cfg.sparse_infill_density, [Some(a), None])
        };
        kinds.push((
            &surfaces.sparse,
            FillKind {
                role: Role::SparseInfill,
                width: widths.sparse,
                step,
                angles,
                overlap: in_overlap,
                height,
                concentric: false,
            },
        ));
    }

    islands
        .iter()
        .map(|island| {
            let mut out = Vec::new();
            if island.fill_base.is_empty() {
                return out;
            }
            let base = nudl_geom::to_paths(&island.fill_base);
            for (region, kind) in &kinds {
                if region.is_empty() {
                    continue;
                }
                let path_height = kind.height;
                let line_spacing = if kind.role == Role::SparseInfill { spacing(kind.width, height) } else { kind.step };
                let inset = scaled(line_spacing / 2.0 - kind.overlap) as f64;
                let clip_base = nudl_geom::offset(&base, -inset, Join::Miter);
                let clip: ExPolygons = nudl_geom::intersection_ex(region, &clip_base);
                if clip.is_empty() {
                    continue;
                }
                if kind.concentric {
                    // The concentric generator works on the material region
                    // (to the walls plus the overlap), not the line centres.
                    let material = nudl_geom::intersection_ex(
                        region,
                        &nudl_geom::offset(&base, scaled(kind.overlap) as f64, Join::Miter),
                    );
                    out.extend(crate::concentric::concentric(
                        &material,
                        kind.role,
                        kind.width,
                        path_height,
                        line_spacing,
                        cfg.resolution,
                    ));
                    continue;
                }
                let clip_paths = nudl_geom::to_paths(&clip);
                let step = scaled(kind.step) as f64;
                let min_len = scaled(kind.width * 0.5) as f64;
                let max_link = step * 3.0;
                if kind.role == Role::SparseInfill {
                    // Both directions together, joined along the walls like
                    // libslic3r's connect_infill.
                    let lines: Vec<[Point; 2]> = kind
                        .angles
                        .iter()
                        .flatten()
                        .flat_map(|a| hatch(&clip_paths, *a, step, min_len))
                        .map(|seg| [seg.a, seg.b])
                        .collect();
                    let flow_spacing = spacing(kind.width, cfg.layer_height);
                    let anchor_max = cfg.sparse_infill_anchor_max.resolve(flow_spacing);
                    let anchor = cfg.sparse_infill_anchor.resolve(flow_spacing).min(anchor_max);
                    let connected = infill_connect::connect_infill(
                        &lines,
                        &clip_paths,
                        scaled(flow_spacing) as f64,
                        scaled(anchor) as f64,
                        scaled(anchor_max) as f64,
                    );
                    for points in connected {
                        out.push(ExtrusionPath {
                            role: kind.role,
                            points,
                            closed: false,
                            width: kind.width,
                            height: path_height,
                        });
                    }
                    continue;
                }
                for angle in kind.angles.iter().flatten() {
                    let segs = hatch(&clip_paths, *angle, step, min_len);
                    for points in chain(segs, &clip, max_link) {
                        out.push(ExtrusionPath {
                            role: kind.role,
                            points,
                            closed: false,
                            width: kind.width,
                            height: path_height,
                        });
                    }
                }
            }
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn square(s: f64) -> Paths {
        vec![vec![
            point_mm(0.0, 0.0),
            point_mm(s, 0.0),
            point_mm(s, s),
            point_mm(0.0, s),
        ]]
    }

    #[test]
    fn hatch_covers_a_square_with_the_expected_line_count() {
        let segs = hatch(&square(10.0), 0.0, scaled(1.0) as f64, 0.0);
        // Lines at y = 0, 1, ..., 10 (both edges touch the square).
        assert!((10..=11).contains(&segs.len()), "{}", segs.len());
    }

    #[test]
    fn chain_joins_a_convex_region_into_one_serpentine() {
        let region = nudl_geom::union_ex(&square(10.0));
        let segs = hatch(&square(10.0), 0.0, scaled(1.0) as f64, 0.0);
        let chains = chain(segs, &region, scaled(3.0) as f64);
        assert_eq!(chains.len(), 1);
    }
}
