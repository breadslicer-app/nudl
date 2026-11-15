//! The first layer's elephant foot compensation, ported from Bambu's
//! `ElephantFootCompensation.cpp` (`elephant_foot_compensation`,
//! `contour_distance2`, `resample_polygon`, `smooth_compensation_banded`) and
//! `ClipperUtils.cpp` (`variable_offset_inner_ex`,
//! `mittered_offset_path_scaled`, `fix_after_inner_offset`,
//! `fix_after_outer_offset`).
//!
//! Instead of shrinking the whole first layer by the compensation, each
//! point of the outline is pulled in by what the part's local width allows:
//! nothing where the part is narrower than an outer wall line plus its
//! spacing, the full compensation where it is wider than that plus twice the
//! compensation, and a share in between. So thin fins, ribs and sharp tips
//! keep their first layer. When the variable offset splits an island (or
//! makes it vanish), the island is left uncompensated, as Bambu does.
//!
//! Lengths are integer units (`nudl_geom::SCALE`); the per-point deltas are
//! `f32` like Bambu's.

use clipper2_rust::FillRule;
use nudl_geom::{ExPolygon, ExPolygons, Path, Paths, Point, scaled};

/// Bambu's `SCALED_EPSILON` (`scale_(1e-4)`), units.
const SCALED_EPSILON: f64 = 100.0;
/// Bambu's `ClipperOffsetShortestEdgeFactor`.
const SHORTEST_EDGE_FACTOR: f64 = 0.005;

/// Compensates `polys` (the first layer's islands) by `compensation` mm,
/// keeping parts narrower than `min_contour_width` mm (the outer wall's
/// width plus spacing) as they are.
pub(crate) fn compensate(polys: &[ExPolygon], min_contour_width: f64, compensation: f64) -> ExPolygons {
    let simplified = nudl_geom::simplify_ex(polys, SCALED_EPSILON);
    let out: Paths = simplified
        .iter()
        .flat_map(|p| compensate_one(p, min_contour_width, compensation).to_paths())
        .collect();
    nudl_geom::union_ex(&out)
}

/// Bambu's `elephant_foot_compensation(const ExPolygon&, double, double)`.
fn compensate_one(input: &ExPolygon, min_contour_width: f64, compensation: f64) -> ExPolygon {
    let comp = scaled(compensation) as f64;
    let min_w = scaled(min_contour_width) as f64;
    let min_wc = min_w + 2.0 * comp;
    // A bit larger, as Bambu has it.
    let search_radius = min_wc + min_w * 0.5;
    let (lo, hi) = nudl_geom::bounds_of(std::slice::from_ref(&input.contour));
    if ((hi.x - lo.x) as f64) < min_wc + SCALED_EPSILON
        || ((hi.y - lo.y) as f64) < min_wc + SCALED_EPSILON
        || input.area() < min_wc * min_wc * 5.0
    {
        // The contour is tiny: leave it.
        return input.clone();
    }
    let rings: Vec<&Path> = std::iter::once(&input.contour).chain(input.holes.iter()).collect();
    let grid = Segments::new(&rings);
    let resample_interval = scaled(0.5) as f64;
    let mut resampled_rings: Vec<Path> = Vec::with_capacity(rings.len());
    let mut deltas: Vec<Vec<f32>> = Vec::with_capacity(rings.len());
    for (idx, ring) in rings.iter().enumerate() {
        let (points, params) = resample_polygon(ring, resample_interval);
        let mut d = contour_distance2(&grid, idx, &points, &params, comp, search_radius);
        for v in &mut d {
            // The contour's width to the compensation it allows.
            *v = if *v < min_w as f32 {
                0.0
            } else if *v > min_wc as f32 {
                -(comp as f32)
            } else {
                -(*v - min_w as f32) / 2.0
            };
        }
        if points.len() > 2 {
            smooth_compensation_banded(&points, (0.8 * resample_interval) as f32, &mut d, 0.3, 3);
        }
        resampled_rings.push(points);
        deltas.push(d);
    }
    let out = variable_offset_inner_ex(&resampled_rings, &deltas, 2.0);
    if out.len() == 1 {
        out.into_iter().next().unwrap_or_else(|| input.clone())
    } else {
        // Something went wrong: don't compensate.
        input.clone()
    }
}

/// The segments of an island's rings (contour first, then holes), with
/// their ring and index: Bambu's `EdgeGrid::Grid`, searched by box.
struct Segments<'a> {
    rings: Vec<&'a Path>,
    /// (ring, segment index, bounding box).
    segs: Vec<(usize, usize, Point, Point)>,
}

impl<'a> Segments<'a> {
    fn new(rings: &[&'a Path]) -> Self {
        let mut segs = Vec::new();
        for (r, ring) in rings.iter().enumerate() {
            let n = ring.len();
            for i in 0..n {
                let (a, b) = (ring[i], ring[(i + 1) % n]);
                segs.push((
                    r,
                    i,
                    Point::new(a.x.min(b.x), a.y.min(b.y)),
                    Point::new(a.x.max(b.x), a.y.max(b.y)),
                ));
            }
        }
        Self {
            rings: rings.to_vec(),
            segs,
        }
    }
}

/// Where a resampled point came from: Bambu's `ResampledPoint`.
#[derive(Clone, Copy, Debug)]
struct Resampled {
    idx_src: usize,
    interpolated: bool,
    /// Length along the ring from its last point, units.
    curve_parameter: f64,
}

/// Bambu's `resample_polygon`: points at most `dist` apart, each with where
/// it came from and its length along the ring.
fn resample_polygon(contour: &Path, dist: f64) -> (Path, Vec<Resampled>) {
    let mut out = Path::with_capacity(contour.len());
    let mut params: Vec<Resampled> = Vec::with_capacity(contour.len());
    if contour.len() > 2 {
        let last = contour[contour.len() - 1];
        let mut prev = (last.x as f64, last.y as f64);
        for (idx, pt) in contour.iter().enumerate() {
            let this = (pt.x as f64, pt.y as f64);
            let v = (this.0 - prev.0, this.1 - prev.1);
            let l = v.0.hypot(v.1);
            let n = ((l / dist).ceil() as usize).max(1);
            let step = l / n as f64;
            for i in 1..n {
                let t = i as f64 / n as f64;
                // Eigen's cast truncates toward zero.
                out.push(Point::new((prev.0 + v.0 * t) as i64, (prev.1 + v.1 * t) as i64));
                params.push(Resampled {
                    idx_src: idx,
                    interpolated: true,
                    curve_parameter: step,
                });
            }
            out.push(*pt);
            params.push(Resampled {
                idx_src: idx,
                interpolated: false,
                curve_parameter: step,
            });
            prev = this;
        }
        for i in 1..params.len() {
            params[i].curve_parameter += params[i - 1].curve_parameter;
        }
    }
    (out, params)
}

fn cross2(a: (f64, f64), b: (f64, f64)) -> f64 {
    a.0 * b.1 - a.1 * b.0
}

fn sub(a: Point, b: Point) -> (f64, f64) {
    ((a.x - b.x) as f64, (a.y - b.y) as f64)
}

/// Bambu's `contour_distance2`: for each point of the resampled ring
/// `idx_contour`, the distance to the closest segment across the part (on
/// the inner side), capped at `search_radius`. A segment of the same ring
/// close along the ring does not count.
fn contour_distance2(
    grid: &Segments<'_>,
    idx_contour: usize,
    contour: &Path,
    params: &[Resampled],
    compensation: f64,
    search_radius: f64,
) -> Vec<f32> {
    let mut out = Vec::with_capacity(contour.len());
    if contour.len() <= 2 {
        return out;
    }
    let accept_same = 0.5 * compensation * std::f64::consts::PI;
    let reject_same = search_radius;
    let param_end = params.last().map_or(0.0, |p| p.curve_parameter);
    let n = contour.len();
    let r = search_radius as i64;
    for (idx_point, &pt) in contour.iter().enumerate() {
        let prev = contour[if idx_point == 0 { n - 1 } else { idx_point - 1 }];
        let next = contour[(idx_point + 1) % n];
        let v1 = sub(pt, prev);
        let v2 = sub(next, pt);
        let dir_inside = (-v1.1 - v2.1, v1.0 + v2.0);
        let (qlo, qhi) = (Point::new(pt.x - r, pt.y - r), Point::new(pt.x + r, pt.y + r));
        let mut found = false;
        let mut distance = f64::MAX;
        for &(ring, ipt, slo, shi) in &grid.segs {
            if shi.x < qlo.x || slo.x > qhi.x || shi.y < qlo.y || slo.y > qhi.y {
                continue;
            }
            let poly = grid.rings[ring];
            let m = poly.len();
            let (a, b) = (poly[ipt], poly[(ipt + 1) % m]);
            let v = sub(b, a);
            let va = sub(pt, a);
            let l2 = v.0 * v.0 + v.1 * v.1;
            let t = if l2 == 0.0 {
                0.0
            } else {
                ((va.0 * v.0 + va.1 * v.1) / l2).clamp(0.0, 1.0)
            };
            let foot = (a.x as f64 + t * v.0, a.y as f64 + t * v.1);
            let bisector = (foot.0 - pt.x as f64, foot.1 - pt.y as f64);
            let dist = bisector.0.hypot(bisector.1);
            if !((!found || dist < distance) && dir_inside.0 * bisector.0 + dir_inside.1 * bisector.1 > 0.0) {
                continue;
            }
            let mut accept = true;
            if ring == idx_contour {
                let mut lo = params[idx_point].curve_parameter;
                // The resampled entry of the source point `ipt`.
                let key = params
                    .partition_point(|p| p.idx_src < ipt || (p.idx_src == ipt && p.interpolated));
                let mut hi = t * l2.sqrt();
                if ipt + 1 < m
                    && let Some(p) = params.get(key)
                {
                    hi += p.curve_parameter;
                }
                if lo > hi {
                    std::mem::swap(&mut lo, &mut hi);
                }
                let along = (hi - lo).min(lo + param_end - hi);
                if along < accept_same {
                    accept = false;
                } else if dist < reject_same + SCALED_EPSILON {
                    // Accepted only if the way along the ring is much longer
                    // than the bisector (the ring does not bulge away).
                    let inside = if t == 0.0 {
                        inside_corner(poly, ipt, pt)
                    } else if t == 1.0 {
                        inside_corner(poly, (ipt + 1) % m, pt)
                    } else {
                        cross2(v, sub(pt, a)) > 0.0
                    };
                    accept = inside && along > 0.6 * std::f64::consts::PI * dist;
                }
            }
            if accept && (!found || dist < distance) {
                distance = dist;
                found = true;
            }
        }
        out.push(if found { distance.min(search_radius) as f32 } else { search_radius as f32 });
    }
    out
}

/// Bambu's `inside_corner`: whether `p` is on the inner side of the corner
/// at point `i` of `ring`.
fn inside_corner(ring: &Path, i: usize, p: Point) -> bool {
    let m = ring.len();
    let prev = ring[if i == 0 { m - 1 } else { i - 1 }];
    let this = ring[i];
    let next = ring[(i + 1) % m];
    let v1 = sub(this, prev);
    let v2 = sub(next, this);
    let left1 = cross2(v1, sub(p, prev)) > 0.0;
    let left2 = cross2(v2, sub(p, this)) > 0.0;
    if cross2(v1, v2) > 0.0 { left1 && left2 } else { left1 || left2 }
}

/// Bambu's `smooth_compensation_banded`: a few Laplacian passes over the
/// deltas, each neighbour taken `band` along the ring. A pass only relaxes
/// a delta towards 0, never deepens it.
fn smooth_compensation_banded(contour: &Path, band: f32, comp: &mut Vec<f32>, strength: f32, iterations: usize) {
    let n = contour.len();
    let prev_idx = |i: usize| if i == 0 { n - 1 } else { i - 1 };
    let next_idx = |i: usize| if i + 1 == n { 0 } else { i + 1 };
    let pf = |i: usize| (contour[i].x as f32, contour[i].y as f32);
    let norm = |a: (f32, f32), b: (f32, f32)| ((a.0 - b.0) * (a.0 - b.0) + (a.1 - b.1) * (a.1 - b.1)).sqrt();
    let lerp = |a: f32, b: f32, t: f32| (1.0 - t) * a + t * b;
    let dist_min2 = band * band;
    let mut out = comp.clone();
    for _ in 0..iterations {
        for i in 0..n {
            let pthis = pf(i);
            // Towards the previous points.
            let mut j = prev_idx(i);
            let mut pprev = pf(j);
            let mut prev = comp[j];
            let d = norm(pthis, pprev);
            if d * d < dist_min2 {
                let mut l = d;
                let mut jprev = j;
                j = prev_idx(j);
                while j != i {
                    let pp = pf(j);
                    let lthis = norm(pp, pprev);
                    let lnext = l + lthis;
                    if lnext > band {
                        prev = lerp(comp[jprev], comp[j], (band - l) / lthis);
                        break;
                    }
                    prev = comp[j];
                    pprev = pp;
                    l = lnext;
                    jprev = j;
                    j = prev_idx(j);
                }
            }
            // Towards the next points.
            let mut j = next_idx(i);
            let mut pnext = pf(j);
            let mut next = comp[j];
            let d = norm(pnext, pthis);
            if d * d < dist_min2 {
                let mut l = d;
                let mut jprev = j;
                j = next_idx(j);
                while j != i {
                    let pp = pf(j);
                    let lthis = norm(pp, pnext);
                    let lnext = l + lthis;
                    if lnext > band {
                        next = lerp(comp[jprev], comp[j], (band - l) / lthis);
                        break;
                    }
                    next = comp[j];
                    pnext = pp;
                    l = lnext;
                    jprev = j;
                    j = next_idx(j);
                }
            }
            let laplacian = comp[i] * (1.0 - strength) + 0.5 * strength * (prev + next);
            // Deltas are negative: only relax them.
            out[i] = laplacian.max(comp[i]);
        }
        std::mem::swap(&mut out, comp);
    }
}

/// Bambu's `mittered_offset_path_scaled`: `contour` offset by a delta per
/// point (all of one sign), with mitered corners. The result may cross
/// itself; the fill rule of the following union sorts that out.
fn mittered_offset_path(contour: &Path, deltas: &[f32], miter_limit: f64) -> Path {
    let mut out = Path::new();
    if deltas.len() <= 2 {
        return out;
    }
    out.reserve(contour.len() * 2);
    let miter_limit = if miter_limit > 2.0 {
        2.0 / (miter_limit * miter_limit)
    } else {
        0.5
    };
    let perp = |v: (f64, f64)| (v.1, -v.0);
    let normalized = |v: (f64, f64)| {
        let l = v.0.hypot(v.1);
        if l == 0.0 { (0.0, 0.0) } else { (v.0 / l, v.1 / l) }
    };
    let mut add = |p: (f64, f64)| {
        let x = p.0 + 0.5 - f64::from(u8::from(p.0 < 0.0));
        let y = p.1 + 0.5 - f64::from(u8::from(p.1 < 0.0));
        out.push(Point::new(x as i64, y as i64));
    };
    let lmin = f64::from(deltas.iter().copied().fold(f32::MIN, f32::max)) * SHORTEST_EDGE_FACTOR;
    let l2min = lmin * lmin;
    let sin_min_parallel = 1.0;
    let at = |i: usize| (contour[i].x as f64, contour[i].y as f64);
    let d2 = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0) * (a.0 - b.0) + (a.1 - b.1) * (a.1 - b.1);

    let mut pt = at(0);
    let mut iprev = contour.len() - 1;
    let mut ptprev = (0.0, 0.0);
    // The last point further from the first than the shortest edge.
    while iprev > 0 {
        ptprev = at(iprev);
        if d2(ptprev, pt) > l2min {
            break;
        }
        iprev -= 1;
    }
    if iprev == 0 {
        return out;
    }
    let ilast = iprev;
    let mut nprev = normalized(perp((pt.0 - ptprev.0, pt.1 - ptprev.1)));
    let mut i = 0usize;
    loop {
        let mut j = i + 1;
        let mut ptnext = (0.0, 0.0);
        while j <= ilast {
            ptnext = at(j);
            if d2(ptnext, pt) > l2min {
                break;
            }
            j += 1;
        }
        if j > ilast {
            // The last edge is too short: merge it with the previous one.
            i = ilast;
            ptnext = at(0);
        }
        let nnext = normalized(perp((ptnext.0 - pt.0, ptnext.1 - pt.1)));
        let delta = f64::from(deltas[i]);
        let sin_a = cross2(nprev, nnext).clamp(-1.0, 1.0);
        let convex = sin_a * delta;
        let off = |n: (f64, f64), k: f64| (pt.0 + n.0 * k, pt.1 + n.1 * k);
        if convex <= -sin_min_parallel {
            // Concave corner.
            add(off(nprev, delta));
            add(pt);
            add(off(nnext, delta));
        } else {
            let dot = nprev.0 * nnext.0 + nprev.1 * nnext.1;
            if convex < sin_min_parallel && dot > 0.0 {
                // Nearly parallel.
                add(off(nprev, delta));
            } else {
                // Convex corner, possibly very sharp.
                let r = 1.0 + dot;
                if r >= miter_limit {
                    add((pt.0 + (nprev.0 + nnext.0) * (delta / r), pt.1 + (nprev.1 + nnext.1) * (delta / r)));
                } else {
                    let dx = (sin_a.atan2(dot) / 4.0).tan();
                    let pp = perp(nprev);
                    let pn = perp(nnext);
                    add((pt.0 + (nprev.0 - pp.0 * dx) * delta, pt.1 + (nprev.1 - pp.1 * dx) * delta));
                    add((pt.0 + (nnext.0 + pn.0 * dx) * delta, pt.1 + (nnext.1 + pn.1 * dx) * delta));
                }
            }
        }
        if i == ilast {
            break;
        }
        nprev = nnext;
        pt = ptnext;
        i = j;
    }
    out
}

/// Bambu's `variable_offset_inner_ex`: the contour pulled in and the holes
/// pushed out by their per-point deltas, then the holes taken out.
fn variable_offset_inner_ex(rings: &[Path], deltas: &[Vec<f32>], miter_limit: f64) -> ExPolygons {
    let empty = Paths::new();
    // `fix_after_inner_offset` with a negative fill around a bounding box
    // keeps where the offset contour winds positively.
    let contour = mittered_offset_path(&rings[0], &deltas[0], miter_limit);
    let contours = if contour.is_empty() {
        Paths::new()
    } else {
        clipper2_rust::union_64(&vec![contour], &empty, FillRule::Positive)
    };
    // `fix_after_outer_offset` with a negative fill: the grown holes.
    let mut holes = Paths::new();
    for (ring, d) in rings[1..].iter().zip(&deltas[1..]) {
        let h = mittered_offset_path(ring, d, miter_limit);
        if !h.is_empty() {
            holes.extend(clipper2_rust::union_64(&vec![h], &empty, FillRule::Negative));
        }
    }
    if holes.is_empty() {
        contours
            .into_iter()
            .map(|c| ExPolygon {
                contour: c,
                holes: Vec::new(),
            })
            .collect()
    } else {
        nudl_geom::difference_ex(&contours, &holes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Path {
        vec![point_mm(x0, y0), point_mm(x1, y0), point_mm(x1, y1), point_mm(x0, y1)]
    }

    #[test]
    fn a_wide_square_shrinks_by_the_full_compensation() {
        let sq = ExPolygon {
            contour: rect(0.0, 0.0, 20.0, 20.0),
            holes: Vec::new(),
        };
        let out = compensate(&[sq], 0.957, 0.075);
        assert_eq!(out.len(), 1);
        let (lo, hi) = out[0].bounds();
        let w = nudl_geom::unscaled(hi.x - lo.x);
        assert!((w - 19.85).abs() < 0.01, "width {w}");
    }

    #[test]
    fn a_thin_fin_keeps_its_width() {
        // A 20 mm bar with a 0.6 mm fin: the fin is narrower than the outer
        // wall plus its spacing, so it is not pulled in.
        let mut contour = rect(0.0, 0.0, 20.0, 5.0);
        contour.splice(
            3..3,
            [point_mm(10.3, 5.0), point_mm(10.3, 12.0), point_mm(9.7, 12.0), point_mm(9.7, 5.0)],
        );
        // Points: (0,0) (20,0) (20,5) (10.3,5) (10.3,12) (9.7,12) (9.7,5) (0,5).
        let poly = ExPolygon {
            contour,
            holes: Vec::new(),
        };
        let out = compensate(&[poly], 0.957, 0.075);
        assert_eq!(out.len(), 1);
        let (_, hi) = out[0].bounds();
        // The fin's tip stays at (or within a hair of) 12 mm.
        assert!(nudl_geom::unscaled(hi.y) > 11.95, "top {}", nudl_geom::unscaled(hi.y));
    }

    #[test]
    fn a_tiny_island_is_left_as_is() {
        let sq = ExPolygon {
            contour: rect(0.0, 0.0, 1.0, 1.0),
            holes: Vec::new(),
        };
        let out = compensate(std::slice::from_ref(&sq), 0.957, 0.075);
        assert_eq!(out[0].bounds(), sq.bounds());
    }
}
