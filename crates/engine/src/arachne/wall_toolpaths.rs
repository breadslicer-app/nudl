//! Bambu's `WallToolPaths`: prepares an island's outline for the Voronoi
//! diagram (no self- or near-self-intersections), runs the skeletal
//! trapezoidation, and cleans its lines up into walls (stitched, small odd
//! lines dropped, simplified), separating out the inner contour that bounds
//! the infill.

use std::collections::HashMap;

use clipper2_rust::FillRule;
use nudl_geom::{Join, Path, Paths};

use super::beading::BeadingStrategy;
use super::geom::{P, dist_infinite_sq, dist_segment_sq, intersection_infinite, ring_area, ring_contains};
use super::lines::{ExtrusionLine, stitch};
use super::skeletal::Skeletal;

const MESHFIX_MAXIMUM_RESOLUTION: i64 = 500_000;
const MESHFIX_MAXIMUM_DEVIATION: i64 = 25_000;
const MESHFIX_MAXIMUM_EXTRUSION_AREA_DEVIATION: i64 = 2_000_000;

/// `WallToolPathsParams`, in nm and degrees.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WallParams {
    pub(crate) min_bead_width: i64,
    pub(crate) min_feature_size: i64,
    pub(crate) wall_transition_length: i64,
    pub(crate) wall_transition_angle: f64,
    pub(crate) wall_transition_filter_deviation: i64,
    pub(crate) wall_distribution_count: i32,
}

/// The result of one `WallToolPaths::generate`.
#[derive(Debug, Default)]
pub(crate) struct WallToolPaths {
    /// Lines per inset, outer first.
    pub(crate) toolpaths: Vec<Vec<ExtrusionLine>>,
    /// Where the walls end inside: the region left for infill.
    pub(crate) inner_contour: Paths,
}

/// Runs Arachne on `outline` (rings of one island, any orientation).
/// `None` when the Voronoi diagram cannot be built (the caller falls back to
/// classic walls).
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate(
    outline: &Paths,
    bead_width_0: i64,
    bead_width_x: i64,
    inset_count: usize,
    wall_0_inset: i64,
    layer_height: f64,
    params: &WallParams,
) -> Option<WallToolPaths> {
    if inset_count < 1 {
        return Some(WallToolPaths {
            toolpaths: Vec::new(),
            inner_contour: outline.clone(),
        });
    }
    let smallest_segment = MESHFIX_MAXIMUM_RESOLUTION;
    let allowed_distance = MESHFIX_MAXIMUM_DEVIATION;
    let epsilon_offset = allowed_distance / 2 - 1;
    let transitioning_angle = params.wall_transition_angle.to_radians();
    let discretization_step_size = 800_000;

    let e = epsilon_offset as f64;
    let prepared = nudl_geom::offset(
        &nudl_geom::offset(&nudl_geom::offset(outline, -e, Join::Miter), 2.0 * e, Join::Miter),
        -e,
        Join::Miter,
    );
    let mut polys: Vec<Vec<P>> = prepared.iter().map(|r| r.iter().map(|p| P::from_clipper(*p)).collect()).collect();
    simplify_polygons(&mut polys, smallest_segment, allowed_distance);
    fix_self_intersections(epsilon_offset, &mut polys);
    remove_degenerate_verts(&mut polys);
    remove_colinear_edges(&mut polys, 0.005);
    fix_self_intersections(epsilon_offset, &mut polys);
    remove_degenerate_verts(&mut polys);
    let small_area_length = bead_width_0 as f64 / 2.0;
    remove_small_areas(&mut polys, small_area_length * small_area_length);
    // Clipper union: no intersecting polygons for Boost.
    let rings: Paths = polys.iter().map(|r| to_path(r)).collect();
    let unioned = nudl_geom::union_ex(&rings);
    let mut polys: Vec<Vec<P>> = Vec::new();
    for ex in &unioned {
        let mut c: Vec<P> = ex.contour.iter().map(|p| P::from_clipper(*p)).collect();
        if ring_area(&c) < 0.0 {
            c.reverse();
        }
        polys.push(c);
        for h in &ex.holes {
            let mut hr: Vec<P> = h.iter().map(|p| P::from_clipper(*p)).collect();
            if ring_area(&hr) > 0.0 {
                hr.reverse();
            }
            polys.push(hr);
        }
    }
    polys.retain(|r| r.len() >= 3);
    let total: f64 = polys.iter().map(|r| ring_area(r)).sum();
    if total <= 0.0 {
        return Some(WallToolPaths::default());
    }

    let fudge = layer_height * (1.0 - std::f64::consts::FRAC_PI_4);
    let ext_width = (bead_width_0 as f64 / 1e6 + fudge) as f32;
    let width = (bead_width_x as f64 / 1e6 + fudge) as f32;
    let min_bead = params.min_bead_width as f64 / 1e6;
    let split = (2.0 * min_bead / f64::from(ext_width) - 1.0).clamp(0.01, 0.99);
    let add = (min_bead / f64::from(width)).clamp(0.01, 0.99);
    let strat = BeadingStrategy::new(
        bead_width_0,
        bead_width_x,
        params.wall_transition_length,
        transitioning_angle,
        true,
        params.min_bead_width,
        params.min_feature_size,
        split,
        add,
        2 * inset_count as i64,
        wall_0_inset,
        params.wall_distribution_count,
    );
    let skeletal = Skeletal::new(
        &polys,
        &strat,
        discretization_step_size,
        100_000_000,
        params.wall_transition_filter_deviation,
        params.wall_transition_length,
    )?;
    let mut toolpaths = skeletal.generate_toolpaths();

    stitch_toolpaths(&mut toolpaths, bead_width_x);
    remove_small_lines(&mut toolpaths);
    let inner_contour = separate_out_inner_contour(&mut toolpaths);
    for inset in &mut toolpaths {
        for line in inset.iter_mut() {
            line.simplify(
                MESHFIX_MAXIMUM_RESOLUTION * MESHFIX_MAXIMUM_RESOLUTION,
                MESHFIX_MAXIMUM_DEVIATION * MESHFIX_MAXIMUM_DEVIATION,
                MESHFIX_MAXIMUM_EXTRUSION_AREA_DEVIATION,
            );
        }
    }
    toolpaths.retain(|t| !t.is_empty());
    Some(WallToolPaths {
        toolpaths,
        inner_contour,
    })
}

fn to_path(r: &[P]) -> Path {
    r.iter().map(|p| p.to_clipper()).collect()
}

fn stitch_toolpaths(toolpaths: &mut [Vec<ExtrusionLine>], bead_width_x: i64) {
    let stitch_distance = bead_width_x - 1;
    for wall in toolpaths.iter_mut() {
        let (lines, closed) = stitch(wall, stitch_distance, 10_000);
        *wall = lines;
        for mut poly in closed {
            if poly.junctions.is_empty() {
                continue;
            }
            let (f, b) = (poly.junctions[0], poly.junctions[poly.junctions.len() - 1]);
            if f.p != b.p && ((b.p - f.p).sq() as f64).sqrt() < stitch_distance as f64 {
                poly.junctions.push(f);
            }
            poly.is_closed = true;
            wall.push(poly);
        }
    }
}

fn remove_small_lines(toolpaths: &mut [Vec<ExtrusionLine>]) {
    for inset in toolpaths.iter_mut() {
        let mut i = 0;
        while i < inset.len() {
            let line = &inset[i];
            let min_width = line.junctions.iter().map(|j| j.w).min().unwrap_or(i64::MAX);
            if line.is_odd && !line.is_closed && shorter_than(line, min_width / 2) {
                inset.swap_remove(i);
                continue;
            }
            i += 1;
        }
    }
}

/// `shorterThan(shape, length)`: the closed length (back to front included).
fn shorter_than(line: &ExtrusionLine, check_length: i64) -> bool {
    let Some(last) = line.junctions.last() else { return true };
    let mut p0 = last.p;
    let mut length = 0i64;
    for j in &line.junctions {
        length += (p0 - j.p).norm();
        if length >= check_length {
            return false;
        }
        p0 = j.p;
    }
    true
}

/// Moves the 0-width marker lines out of `toolpaths` and returns the region
/// they bound (`separateOutInnerContour`).
fn separate_out_inner_contour(toolpaths: &mut Vec<Vec<ExtrusionLine>>) -> Paths {
    let mut actual = Vec::new();
    let mut inner: Paths = Vec::new();
    for inset in toolpaths.drain(..) {
        if inset.is_empty() {
            continue;
        }
        // The type of the inset is the one of its last line's first junction.
        let mut is_contour = false;
        for line in &inset {
            if let Some(j) = line.junctions.first() {
                is_contour = j.w == super::beading::WALL_CONTOUR_MARKED_WIDTH;
            }
        }
        if is_contour {
            for line in &inset {
                if !line.is_odd && line.is_closed {
                    inner.push(line.junctions.iter().map(|j| j.p.to_clipper()).collect());
                }
            }
        } else {
            actual.push(inset);
        }
    }
    *toolpaths = actual;
    clipper2_rust::union_64(&inner, &Paths::new(), FillRule::EvenOdd)
}

// ---------------------------------------------------------- outline fixes

/// `simplify(Polygons&, smallest_line_segment, allowed_error_distance)`.
fn simplify_polygons(polys: &mut Vec<Vec<P>>, smallest: i64, allowed: i64) {
    let allowed_sq = allowed * allowed;
    let smallest_sq = smallest * smallest;
    for p in polys.iter_mut() {
        simplify_polygon(p, smallest_sq, allowed_sq);
    }
    polys.retain(|p| p.len() >= 3);
}

fn simplify_polygon(poly: &mut Vec<P>, smallest_sq: i64, allowed_sq: i64) {
    let n = poly.len();
    if n < 3 {
        poly.clear();
        return;
    }
    if n == 3 {
        return;
    }
    let mut out: Vec<P> = Vec::with_capacity(n);
    let mut previous = poly[n - 1];
    let mut previous_previous = poly[n - 2];
    let mut current = poly[0];
    let mut acc = previous.x * current.y - previous.y * current.x;
    for i in 0..n {
        current = poly[i % n];
        let next = if i + 1 < n {
            poly[i + 1]
        } else if i + 1 == n && out.len() > 1 {
            out[0]
        } else {
            poly[(i + 1) % n]
        };
        let removed_next = current.x * next.y - current.y * next.x;
        let negative_closing = next.x * previous.y - next.y * previous.x;
        acc += removed_next;
        let length2 = (current - previous).sq();
        if length2 < 25_000_000 {
            continue;
        }
        let area_so_far = acc + negative_closing;
        let base2 = (next - previous).sq();
        if base2 == 0 {
            continue;
        }
        let height2 = (area_so_far as f64 * area_so_far as f64 / base2 as f64) as i64;
        if height2 <= 5000 * 5000 && dist_infinite_sq(previous, next, current).0.sqrt() <= 5000.0 {
            continue;
        }
        if length2 < smallest_sq && height2 <= allowed_sq {
            let next_len2 = (current - next).sq();
            if next_len2 > 4 * smallest_sq {
                let ip = intersection_infinite(previous_previous, previous, current, next);
                let good = ip.filter(|ip| {
                    dist_infinite_sq(previous, current, *ip).0 <= allowed_sq as f64
                        && (*ip - previous).sq() <= smallest_sq
                        && (*ip - next).sq() <= smallest_sq
                });
                if let Some(ip) = good {
                    current = ip;
                    if !out.is_empty() {
                        out.pop();
                        previous = previous_previous;
                    }
                }
            } else {
                continue;
            }
        }
        acc = removed_next;
        previous_previous = previous;
        previous = current;
        out.push(current);
    }
    *poly = out;
}

/// `fixSelfIntersections`: points within half `epsilon` of another segment
/// move away from it, then an even-odd union removes what still crosses.
fn fix_self_intersections(epsilon: i64, polys: &mut Vec<Vec<P>>) {
    if epsilon >= 1 {
        let half = (epsilon + 1) / 2;
        let grid_size = 2_000_000i64;
        let key = |x: i64, y: i64| (x.div_euclid(grid_size), y.div_euclid(grid_size));
        let mut grid: HashMap<(i64, i64), Vec<(usize, usize)>> = HashMap::new();
        for (pi, poly) in polys.iter().enumerate() {
            let n = poly.len();
            for i in 0..n {
                let (a, b) = (poly[i], poly[(i + 1) % n]);
                let (k0, k1) = (key(a.x.min(b.x), a.y.min(b.y)), key(a.x.max(b.x), a.y.max(b.y)));
                for gx in k0.0..=k1.0 {
                    for gy in k0.1..=k1.1 {
                        grid.entry((gx, gy)).or_default().push((pi, i));
                    }
                }
            }
        }
        let move_dist = 2i64.max(half - 2);
        let half_sq = half * half;
        for pi in 0..polys.len() {
            let len = polys[pi].len();
            for i in 0..len {
                let pt0 = polys[pi][i];
                let (k0, k1) = (key(pt0.x - epsilon, pt0.y - epsilon), key(pt0.x + epsilon, pt0.y + epsilon));
                let mut near: Vec<(usize, usize)> = Vec::new();
                for gx in k0.0..=k1.0 {
                    for gy in k0.1..=k1.1 {
                        if let Some(v) = grid.get(&(gx, gy)) {
                            near.extend_from_slice(v);
                        }
                    }
                }
                near.sort_unstable();
                near.dedup();
                for (lp, li) in near {
                    let ln = polys[lp].len();
                    let li_next = (li + 1) % ln;
                    if pi == lp && (i == li || i == li_next) {
                        continue;
                    }
                    let (a, b) = (polys[lp][li], polys[lp][li_next]);
                    let pt = polys[pi][i];
                    let (_, closest) = dist_segment_sq(a, b, pt);
                    if half_sq >= (pt - closest).sq() {
                        let other = polys[pi][(i + 1) % len];
                        let left = (b.x - a.x) * (other.y - a.y) - (b.y - a.y) * (other.x - a.x);
                        let vec = if left > 0 { b - a } else { a - b };
                        let l = vec.norm();
                        if l == 0 {
                            continue;
                        }
                        let p = &mut polys[pi][i];
                        p.x += (-vec.y * move_dist) / l;
                        p.y += (vec.x * move_dist) / l;
                    }
                }
            }
        }
    }
    let rings: Paths = polys.iter().map(|r| to_path(r)).collect();
    let out = clipper2_rust::union_64(&rings, &Paths::new(), FillRule::EvenOdd);
    *polys = out.iter().map(|r| r.iter().map(|p| P::from_clipper(*p)).collect()).collect();
}

/// `removeDegenerateVerts`: drops spikes (consecutive segments going back
/// on themselves).
fn remove_degenerate_verts(polys: &mut Vec<Vec<P>>) {
    let is_degenerate = |last: P, now: P, next: P| {
        let l = now - last;
        let n = next - now;
        l.dot(n) == -(l.norm() * n.norm())
    };
    let mut k = 0;
    while k < polys.len() {
        let poly = &polys[k];
        let mut result: Vec<P> = Vec::with_capacity(poly.len());
        let mut changed = false;
        for idx in 0..poly.len() {
            let last = if result.is_empty() { poly[poly.len() - 1] } else { result[result.len() - 1] };
            if idx + 1 == poly.len() && result.is_empty() {
                break;
            }
            let next = if idx + 1 == poly.len() { result[0] } else { poly[idx + 1] };
            if is_degenerate(last, poly[idx], next) {
                changed = true;
                while result.len() > 1 && is_degenerate(result[result.len() - 2], result[result.len() - 1], next) {
                    result.pop();
                }
            } else {
                result.push(poly[idx]);
            }
        }
        if changed {
            if result.len() > 2 {
                polys[k] = result;
            } else {
                polys.remove(k);
                continue;
            }
        }
        k += 1;
    }
}

/// `removeSmallAreas(..., remove_holes = false)`: drops outlines smaller
/// than `min_area`, and the small holes inside them.
fn remove_small_areas(polys: &mut Vec<Vec<P>>, min_area: f64) {
    let mut keep: Vec<Vec<P>> = Vec::with_capacity(polys.len());
    let mut removed_outlines: Vec<Vec<P>> = Vec::new();
    let mut small_holes: Vec<usize> = Vec::new();
    for p in polys.drain(..) {
        let a = ring_area(&p);
        if a.abs() < min_area {
            if a >= 0.0 {
                removed_outlines.push(p);
                continue;
            }
            small_holes.push(keep.len());
        }
        keep.push(p);
    }
    let mut drop = vec![false; keep.len()];
    for &h in &small_holes {
        let first = keep[h][0];
        if removed_outlines.iter().any(|o| ring_contains(o, first)) {
            drop[h] = true;
        }
    }
    *polys = keep.into_iter().zip(drop).filter(|(_, d)| !d).map(|(p, _)| p).collect();
}

/// `removeColinearEdges`.
fn remove_colinear_edges(polys: &mut Vec<Vec<P>>, max_deviation_angle: f64) {
    for p in polys.iter_mut() {
        remove_colinear_edges_poly(p, max_deviation_angle);
    }
    polys.retain(|p| p.len() >= 3);
}

fn angle_left(a: P, b: P, c: P) -> f32 {
    let ba = a - b;
    let bc = c - b;
    let dott = ba.dot(bc);
    let det = ba.cross(bc);
    if det == 0 {
        if (ba.x != 0 && (ba.x > 0) == (bc.x > 0)) || (ba.x == 0 && (ba.y > 0) == (bc.y > 0)) {
            return 0.0;
        }
        return std::f32::consts::PI;
    }
    let angle = -(det as f64).atan2(dott as f64) as f32;
    if angle >= 0.0 {
        angle
    } else {
        std::f32::consts::PI * 2.0 + angle
    }
}

fn remove_colinear_edges_poly(poly: &mut Vec<P>, max_dev: f64) {
    loop {
        let mut removed_total = 0usize;
        let mut process = vec![true; poly.len()];
        let mut go = true;
        while go {
            go = false;
            let len = poly.len();
            if len <= 3 {
                return;
            }
            let mut skip = vec![false; len];
            let mut new_path: Vec<P> = Vec::with_capacity(len);
            let mut idx = 0;
            while idx < len {
                if !process[idx] {
                    new_path.push(poly[idx]);
                    idx += 1;
                    continue;
                }
                if idx == len - 1 && skip[0] {
                    let n = new_path.len();
                    if n < skip.len() {
                        skip[n] = true;
                    }
                    go = true;
                    new_path.push(poly[idx]);
                    break;
                }
                let prev = poly[(idx + len - 1) % len];
                let pt = poly[idx];
                let next = poly[(idx + 1) % len];
                let mut angle = angle_left(prev, pt, next);
                if angle >= std::f32::consts::PI {
                    angle -= std::f32::consts::PI;
                }
                let angle = f64::from(angle);
                if angle > max_dev && angle < std::f64::consts::PI - max_dev {
                    new_path.push(pt);
                } else if idx != len - 1 {
                    let n = new_path.len();
                    if n < skip.len() {
                        skip[n] = true;
                    }
                    go = true;
                    new_path.push(next);
                    idx += 1;
                }
                idx += 1;
            }
            removed_total += len - new_path.len();
            *poly = new_path;
            process = skip;
            process.resize(poly.len(), false);
        }
        if removed_total == 0 {
            break;
        }
    }
}
