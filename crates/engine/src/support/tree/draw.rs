//! The branch drawing of Bambu's `organic_draw_branches` (Bambu Studio 02.07,
//! Support/TreeSupport3D.cpp:4276-4720): every tree is split into branches
//! between bifurcations (`TreeVisitor`), each branch becomes a closed tube
//! mesh with half-sphere caps (`extrude_branch`), the mesh is sliced at the
//! middle of each layer (`slice_mesh`, Positive mode), the slices are cut by
//! the part's collision and the bed, a root resting on the part is carried
//! down (`bottom_extra_slices`), and the slices are gathered per tree and
//! then per layer.
//!
//! The per-layer finish (union, `smooth_outward`, simplify, the contact cuts,
//! :4686-4715) stays with the caller in `tree.rs`.
//!
//! Mesh coordinates are floats in mm (Bambu's `Vec3f`); slices come back in
//! integer units.

use nudl_geom::{Path, Paths, Point};
use rayon::prelude::*;

use super::{Element, Layer, Settings, Volumes};

/// libslic3r's `SCALING_FACTOR`.
const SCALING_FACTOR: f64 = 0.000_001;
/// libslic3r's `SCALED_EPSILON`.
const SCALED_EPSILON: i64 = 100;

// ---------------------------------------------------------------------------
// Small vector helpers: Eigen's `Vec3d` / `Vec3f` operations in their types.

type V3d = [f64; 3];
type V3f = [f32; 3];

fn sub_d(a: V3d, b: V3d) -> V3d {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add_d(a: V3d, b: V3d) -> V3d {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// `Vec3d::normalized()`.
fn normalized_d(a: V3d) -> V3d {
    let n = a[0] * a[0] + a[1] * a[1] + a[2] * a[2];
    if n > 0.0 {
        let l = n.sqrt();
        [a[0] / l, a[1] / l, a[2] / l]
    } else {
        a
    }
}

/// `(a * s1 * s2)` evaluated left to right, as Eigen does for
/// `vec * radius * cos(angle)`.
fn scale2_d(a: V3d, s1: f64, s2: f64) -> V3d {
    [a[0] * s1 * s2, a[1] * s1 * s2, a[2] * s1 * s2]
}

fn cast_f(a: V3d) -> V3f {
    [a[0] as f32, a[1] as f32, a[2] as f32]
}

fn cross_f(a: V3f, b: V3f) -> V3f {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// `Vec3f::normalized()`.
fn normalized_f(a: V3f) -> V3f {
    let n = a[0] * a[0] + a[1] * a[1] + a[2] * a[2];
    if n > 0.0 {
        let l = n.sqrt();
        [a[0] / l, a[1] / l, a[2] / l]
    } else {
        a
    }
}

fn sq_dist_f(a: V3f, b: V3f) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
}

// ---------------------------------------------------------------------------
// The tube mesh.

/// `indexed_triangle_set`.
#[derive(Clone, Debug, Default)]
pub(super) struct Its {
    pub(super) vertices: Vec<V3f>,
    pub(super) indices: Vec<[usize; 3]>,
}

/// `triangulate_fan<flip_normals>` (TreeSupport3D.cpp:3297-3311).
fn triangulate_fan<const FLIP_NORMALS: bool>(its: &mut Its, ifan: usize, ibegin: usize, iend: usize) {
    debug_assert!(ibegin + 3 <= iend);
    let mut u = iend - 1;
    for v in ibegin..iend {
        if FLIP_NORMALS {
            its.indices.push([ifan, u, v]);
        } else {
            its.indices.push([ifan, v, u]);
        }
        u = v;
    }
}

/// `triangulate_strip` (TreeSupport3D.cpp:3313-3377): two rings joined
/// zig-zag, always by the shorter diagonal, starting from the vertex of the
/// second ring closest to the first vertex of the first.
fn triangulate_strip(its: &mut Its, ibegin1: usize, iend1: usize, ibegin2: usize, iend2: usize) {
    debug_assert!(ibegin1 + 3 <= iend1 && ibegin2 + 3 <= iend2);
    let mut n1 = iend1 - ibegin1;
    let mut n2 = iend2 - ibegin2;

    // For the first vertex of 1st strip, find the closest vertex on the 2nd strip.
    let mut istart2 = ibegin2;
    {
        let p1 = its.vertices[ibegin1];
        let mut d2min = f32::MAX;
        for i in ibegin2..iend2 {
            let d2 = sq_dist_f(its.vertices[i], p1);
            if d2 < d2min {
                d2min = d2;
                istart2 = i;
            }
        }
    }

    // Now triangulate the strip zig-zag fashion taking always the shortest connection if possible.
    let (mut u, mut v) = (ibegin1, istart2);
    while n1 > 0 || n2 > 0 {
        let next = |x: usize, b: usize, e: usize| if x + 1 == e { b } else { x + 1 };
        let take_first;
        let (mut u2, mut v2) = (u, v);
        if n1 == 0 {
            take_first = false;
            v2 = next(v, ibegin2, iend2);
        } else if n2 == 0 {
            take_first = true;
            u2 = next(u, ibegin1, iend1);
        } else {
            u2 = next(u, ibegin1, iend1);
            v2 = next(v, ibegin2, iend2);
            let l1 = sq_dist_f(its.vertices[u2], its.vertices[v]);
            let l2 = sq_dist_f(its.vertices[v2], its.vertices[u]);
            take_first = l1 < l2;
        }
        if take_first {
            its.indices.push([u, u2, v]);
            n1 -= 1;
            u = u2;
        } else {
            its.indices.push([u, v2, v]);
            n2 -= 1;
            v = v2;
        }
    }
}

/// `discretize_circle` (TreeSupport3D.cpp:3379-3403): a ring of `radius`
/// around `center` in the plane normal to `normal`, its vertex count from
/// the chord deviation `eps`.
fn discretize_circle(center: V3f, normal: V3f, radius: f32, eps: f32, pts: &mut Vec<V3f>) -> (usize, usize) {
    // Calculate discretization step and number of steps.
    // `float angle_step = 2. * acos(1. - eps / radius);`
    let mut angle_step = (2.0 * (1.0 - f64::from(eps / radius)).acos()) as f32;
    let nsteps = (2.0 * std::f64::consts::PI / f64::from(angle_step)).ceil() as i32;
    angle_step = (2.0 * std::f64::consts::PI / f64::from(nsteps)) as f32;

    // Prepare coordinate system for the circle plane.
    let mut x = normalized_f(cross_f(normal, [0.0, -1.0, 0.0]));
    let mut y = normalized_f(cross_f(normal, x));

    // Discretize the circle.
    let begin = pts.len();
    pts.reserve(nsteps.max(0) as usize);
    let mut angle = 0.0f32;
    for k in 0..3 {
        x[k] *= radius;
        y[k] *= radius;
    }
    for _ in 0..nsteps {
        let (c, s) = (angle.cos(), angle.sin());
        pts.push([center[0] + x[0] * c + y[0] * s, center[1] + x[1] * c + y[1] * s, center[2] + x[2] * c + y[2] * s]);
        angle += angle_step;
    }
    (begin, pts.len())
}

/// A node of a branch: its place, layer and `support_element_radius`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Node {
    pub(super) p: Point,
    pub(super) layer: usize,
    /// `support_element_radius`, units (a `coord_t`).
    pub(super) radius: f64,
}

/// `unscaled<float>(coord_t)`.
fn unscaled_f(v: f64) -> f32 {
    (v * SCALING_FACTOR) as f32
}

/// `to_3d(unscaled<double>(p), z)`.
fn to_3d(p: Point, z: f64) -> V3d {
    [p.x as f64 * SCALING_FACTOR, p.y as f64 * SCALING_FACTOR, z]
}

/// `angle_step` / `nsteps` of a half sphere (TreeSupport3D.cpp:3449-3451,
/// :3471-3473).
fn half_sphere_steps(radius: f32, eps: f32) -> (f32, i32) {
    let angle_step = (2.0 * (1.0 - f64::from(eps / radius)).acos()) as f32;
    let nsteps = (std::f64::consts::PI / (2.0 * f64::from(angle_step))).ceil() as i32;
    ((std::f64::consts::PI / (2.0 * f64::from(nsteps))) as f32, nsteps)
}

/// `extrude_branch` (TreeSupport3D.cpp:3420-3515): the tube through the
/// nodes of `path` (bottom to top), a ring at each inner node normal to the
/// mean of its two segment directions, half-sphere caps at both ends.
/// Returns the mesh's z span. Kept from Bambu: the bottom cap stops one step
/// short of its equator, so the tube runs from there straight to the second
/// node's ring.
pub(super) fn extrude_branch(path: &[Node], layer_z: &dyn Fn(usize) -> f64, result: &mut Its) -> (f32, f32) {
    const EPS: f32 = 0.015;
    debug_assert!(path.len() >= 2);
    let mut prev_strip = (0usize, 0usize);
    let mut zmin = 0.0f32;
    let mut zmax = 0.0f32;

    for ipath in 1..path.len() {
        let prev = &path[ipath - 1];
        let current = &path[ipath];
        debug_assert!(prev.layer + 1 == current.layer);
        let p1 = to_3d(prev.p, layer_z(prev.layer));
        let p2 = to_3d(current.p, layer_z(current.layer));
        let v1 = normalized_d(sub_d(p2, p1));
        if ipath == 1 {
            let nprev = v1;
            // Extrude the bottom half sphere.
            let radius = unscaled_f(prev.radius);
            let (angle_step, nsteps) = half_sphere_steps(radius, EPS);
            let ifan = result.vertices.len();
            result.vertices.push(cast_f(sub_d(p1, scale2_d(nprev, f64::from(radius), 1.0))));
            zmin = result.vertices[ifan][2];
            let mut angle = angle_step;
            for i in 1..nsteps {
                let center = cast_f(sub_d(p1, scale2_d(nprev, f64::from(radius), f64::from(angle.cos()))));
                let strip = discretize_circle(center, cast_f(nprev), radius * angle.sin(), EPS, &mut result.vertices);
                if i == 1 {
                    triangulate_fan::<false>(result, ifan, strip.0, strip.1);
                } else {
                    triangulate_strip(result, prev_strip.0, prev_strip.1, strip.0, strip.1);
                }
                prev_strip = strip;
                angle += angle_step;
            }
        }
        if ipath + 1 == path.len() {
            // End of the tube.
            let ncurrent = v1;
            // Extrude the top half sphere.
            let radius = unscaled_f(current.radius);
            let (angle_step, nsteps) = half_sphere_steps(radius, EPS);
            let mut angle = std::f32::consts::FRAC_PI_2;
            for _ in 0..nsteps {
                let center = cast_f(add_d(p2, scale2_d(ncurrent, f64::from(radius), f64::from(angle.cos()))));
                let strip = discretize_circle(center, cast_f(ncurrent), radius * angle.sin(), EPS, &mut result.vertices);
                triangulate_strip(result, prev_strip.0, prev_strip.1, strip.0, strip.1);
                prev_strip = strip;
                angle -= angle_step;
            }
            let ifan = result.vertices.len();
            result.vertices.push(cast_f(add_d(p2, scale2_d(ncurrent, f64::from(radius), 1.0))));
            zmax = result.vertices[ifan][2];
            triangulate_fan::<true>(result, ifan, prev_strip.0, prev_strip.1);
        } else {
            let next = &path[ipath + 1];
            debug_assert!(current.layer + 1 == next.layer);
            let p3 = to_3d(next.p, layer_z(next.layer));
            let v2 = normalized_d(sub_d(p3, p2));
            let ncurrent = normalized_d(add_d(v1, v2));
            let radius = unscaled_f(current.radius);
            let strip = discretize_circle(cast_f(p2), cast_f(ncurrent), radius, EPS, &mut result.vertices);
            triangulate_strip(result, prev_strip.0, prev_strip.1, strip.0, strip.1);
            prev_strip = strip;
        }
    }
    (zmin, zmax)
}

// ---------------------------------------------------------------------------
// Slicing (TriangleMeshSlicer.cpp, the parts `slice_mesh` uses on a closed
// mesh in Positive mode).

/// `IntersectionLine`: a slice segment with what it was cut from: the mesh
/// vertex it passes through (`a_id` / `b_id`) or the mesh edge it crosses
/// (`edge_a_id` / `edge_b_id`), -1 if none.
#[derive(Clone, Copy, Debug)]
struct ILine {
    a: Point,
    b: Point,
    a_id: i64,
    b_id: i64,
    edge_a_id: i64,
    edge_b_id: i64,
    skip: bool,
}

/// `IntersectionPoint`.
#[derive(Clone, Copy, Debug)]
struct IPoint {
    p: Point,
    point_id: i64,
    edge_id: i64,
}

impl Default for IPoint {
    fn default() -> Self {
        Self { p: Point::new(0, 0), point_id: -1, edge_id: -1 }
    }
}

/// `slice_facet` (TriangleMeshSlicer.cpp:156-321) for a non-horizontal
/// facet, returning the segment when the facet is `Slicing` (a general cut,
/// or its upper edge lying on the plane).
fn slice_facet(slice_z: f32, vertices: &[V3f; 3], indices: [usize; 3], edge_ids: [i64; 3], idx_vertex_lowest: usize) -> Option<ILine> {
    let mut points = [IPoint::default(); 3];
    let mut num_points = 0usize;
    let mut point_on_layer = usize::MAX;

    // Reorder vertices so that the first one is the one with lowest Z.
    for j in 0..3 {
        let k = (idx_vertex_lowest + j) % 3;
        let l = (k + 1) % 3;
        let edge_id = edge_ids[k];
        let (mut a_id, mut b_id) = (indices[k] as i64, indices[l] as i64);
        let (mut a, mut b) = (vertices[k], vertices[l]);

        // Is edge or face aligned with the cutting plane?
        if a[2] == slice_z && b[2] == slice_z {
            // Two vertices are aligned with the cutting plane, the third vertex is below or above the cutting plane.
            let third_below = vertices[0][2] < slice_z || vertices[1][2] < slice_z || vertices[2][2] < slice_z;
            // Only the upper edge belongs to the slice (FacetEdgeType::Top).
            if !third_below {
                return None;
            }
            std::mem::swap(&mut a, &mut b);
            std::mem::swap(&mut a_id, &mut b_id);
            return Some(ILine {
                a: Point::new(a[0] as i64, a[1] as i64),
                b: Point::new(b[0] as i64, b[1] as i64),
                a_id,
                b_id,
                edge_a_id: -1,
                edge_b_id: -1,
                skip: false,
            });
        }

        if a[2] == slice_z {
            // Only point a alings with the cutting plane.
            if point_on_layer == usize::MAX || points[point_on_layer].point_id != a_id {
                point_on_layer = num_points;
                points[num_points] = IPoint { p: Point::new(a[0] as i64, a[1] as i64), point_id: a_id, edge_id: -1 };
                num_points += 1;
            }
        } else if b[2] == slice_z {
            // Only point b alings with the cutting plane.
            if point_on_layer == usize::MAX || points[point_on_layer].point_id != b_id {
                point_on_layer = num_points;
                points[num_points] = IPoint { p: Point::new(b[0] as i64, b[1] as i64), point_id: b_id, edge_id: -1 };
                num_points += 1;
            }
        } else if (a[2] < slice_z && b[2] > slice_z) || (b[2] < slice_z && a[2] > slice_z) {
            // A general case. The face edge intersects the cutting plane. Calculate the intersection point.
            // Sort the edge to give a consistent answer.
            if a_id > b_id {
                std::mem::swap(&mut a_id, &mut b_id);
                std::mem::swap(&mut a, &mut b);
            }
            let t = (f64::from(slice_z) - f64::from(b[2])) / (f64::from(a[2]) - f64::from(b[2]));
            if t <= 0.0 {
                if point_on_layer == usize::MAX || points[point_on_layer].point_id != a_id {
                    points[num_points] = IPoint { p: Point::new(a[0] as i64, a[1] as i64), point_id: a_id, edge_id: -1 };
                    point_on_layer = num_points;
                    num_points += 1;
                }
            } else if t >= 1.0 {
                if point_on_layer == usize::MAX || points[point_on_layer].point_id != b_id {
                    points[num_points] = IPoint { p: Point::new(b[0] as i64, b[1] as i64), point_id: b_id, edge_id: -1 };
                    point_on_layer = num_points;
                    num_points += 1;
                }
            } else {
                let x = (f64::from(b[0]) + (f64::from(a[0]) - f64::from(b[0])) * t + 0.5).floor() as i64;
                let y = (f64::from(b[1]) + (f64::from(a[1]) - f64::from(b[1])) * t + 0.5).floor() as i64;
                points[num_points] = IPoint { p: Point::new(x, y), point_id: -1, edge_id };
                num_points += 1;
            }
        }
    }

    // Facets must intersect each plane 0 or 2 times, or it may touch the plane at a single vertex only.
    (num_points == 2).then(|| ILine {
        a: points[1].p,
        b: points[0].p,
        a_id: points[1].point_id,
        b_id: points[0].point_id,
        edge_a_id: points[1].edge_id,
        edge_b_id: points[0].edge_id,
        skip: false,
    })
}

/// `OpenPolyline` with its `IntersectionReference`s (point id, edge id).
struct OpenPolyline {
    start: (i64, i64),
    end: (i64, i64),
    points: Path,
    consumed: bool,
}

/// `chain_lines_by_triangle_connectivity` (TriangleMeshSlicer.cpp:1058-1162).
fn chain_lines_by_triangle_connectivity(lines: &mut [ILine], loops: &mut Paths, open_polylines: &mut Vec<OpenPolyline>) {
    // Build a map of lines by edge_a_id and a_id: sorted (id, line) pairs.
    let mut by_edge_a_id: Vec<(i64, usize)> = Vec::with_capacity(lines.len());
    let mut by_a_id: Vec<(i64, usize)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if !line.skip {
            if line.edge_a_id != -1 {
                by_edge_a_id.push((line.edge_a_id, i));
            }
            if line.a_id != -1 {
                by_a_id.push((line.a_id, i));
            }
        }
    }
    by_edge_a_id.sort_unstable();
    by_a_id.sort_unstable();
    let first_free = |map: &[(i64, usize)], key: i64, lines: &[ILine]| {
        let from = map.partition_point(|&(k, _)| k < key);
        map[from..].iter().take_while(|&&(k, _)| k == key).map(|&(_, i)| i).find(|&i| !lines[i].skip)
    };
    // Chain the segments with a greedy algorithm, collect the loops and unclosed polylines.
    let mut seed = 0usize;
    loop {
        // take first spare line and start a new loop
        while seed < lines.len() && lines[seed].skip {
            seed += 1;
        }
        if seed == lines.len() {
            break;
        }
        let first = seed;
        seed += 1;
        lines[first].skip = true;
        let mut loop_pts: Path = vec![lines[first].a];
        let mut last = first;
        loop {
            // find a line starting where last one finishes
            let mut next = None;
            if lines[last].edge_b_id != -1 {
                next = first_free(&by_edge_a_id, lines[last].edge_b_id, lines);
            }
            if next.is_none() && lines[last].b_id != -1 {
                next = first_free(&by_a_id, lines[last].b_id, lines);
            }
            let Some(next) = next else {
                // Check whether we closed this loop.
                let (f, l) = (lines[first], lines[last]);
                if (f.edge_a_id != -1 && f.edge_a_id == l.edge_b_id) || (f.a_id != -1 && f.a_id == l.b_id) {
                    loops.push(loop_pts);
                } else {
                    loop_pts.push(l.b);
                    open_polylines.push(OpenPolyline { start: (f.a_id, f.edge_a_id), end: (l.b_id, l.edge_b_id), points: loop_pts, consumed: false });
                }
                break;
            };
            loop_pts.push(lines[next].a);
            last = next;
            lines[next].skip = true;
        }
    }
}

/// `chain_open_polylines_exact` (TriangleMeshSlicer.cpp:1176-1276): open
/// polylines joined where one ends on the mesh vertex or edge another
/// starts (or, with `try_connect_reversed`, ends) on. The end lookup is a
/// linear search here (Bambu sorts the ends by id).
fn chain_open_polylines_exact(open_polylines: &mut [OpenPolyline], loops: &mut Paths, try_connect_reversed: bool) {
    let id = |r: (i64, i64)| if r.0 >= 0 { r.0 } else { -r.1 };
    let has = |r: (i64, i64)| r.0 != -1 || r.1 != -1;
    // Longest first (`open_polylines_sorted`).
    let mut order: Vec<usize> = (0..open_polylines.len()).filter(|&i| !open_polylines[i].consumed).collect();
    order.sort_by(|&a, &b| nudl_geom::length(&open_polylines[b].points, false).total_cmp(&nudl_geom::length(&open_polylines[a].points, false)));
    for &i in &order {
        if open_polylines[i].consumed {
            continue;
        }
        open_polylines[i].consumed = true;
        loop {
            let end_id = id(open_polylines[i].end);
            let found = (0..open_polylines.len()).find_map(|k| {
                let o = &open_polylines[k];
                if o.consumed {
                    return None;
                }
                if has(o.start) && id(o.start) == end_id {
                    Some((k, true))
                } else if try_connect_reversed && has(o.end) && id(o.end) == end_id {
                    Some((k, false))
                } else {
                    None
                }
            });
            let Some((k, start)) = found else {
                // The current loop could not be closed. Unmark the segment.
                open_polylines[i].consumed = false;
                break;
            };
            let mut pts = std::mem::take(&mut open_polylines[k].points);
            let new_end = if start { open_polylines[k].end } else { open_polylines[k].start };
            if !start {
                pts.reverse();
            }
            open_polylines[i].points.extend_from_slice(&pts[1.min(pts.len())..]);
            open_polylines[k].consumed = true;
            open_polylines[i].end = new_end;
            // Check whether we closed this loop.
            let (s, e) = (open_polylines[i].start, open_polylines[i].end);
            if (s.1 != -1 && s.1 == e.1) || (s.0 != -1 && s.0 == e.0) {
                let mut pts = std::mem::take(&mut open_polylines[i].points);
                pts.pop();
                if pts.len() >= 3 {
                    loops.push(pts);
                }
                break;
            }
        }
    }
}

/// `chain_open_polylines_close_gaps` (TriangleMeshSlicer.cpp:1278-1381)
/// with Bambu's `max_gap` of 2 mm: what is still open is joined to the
/// nearest open end within the gap, or closed on itself. The nearest-end
/// lookup is a linear search (Bambu's `ClosestPointInRadiusLookup`).
fn chain_open_polylines_close_gaps(open_polylines: &mut [OpenPolyline], loops: &mut Paths, max_gap: f64, try_connect_reversed: bool) {
    let max_gap_scaled = (max_gap / SCALING_FACTOR) as i64 as f64;
    let mut order: Vec<usize> = (0..open_polylines.len()).filter(|&i| !open_polylines[i].consumed).collect();
    order.sort_by(|&a, &b| nudl_geom::length(&open_polylines[b].points, false).total_cmp(&nudl_geom::length(&open_polylines[a].points, false)));
    let d2 = |a: Point, b: Point| ((a.x - b.x) as f64).powi(2) + ((a.y - b.y) as f64).powi(2);
    for &i in &order {
        if open_polylines[i].consumed || open_polylines[i].points.is_empty() {
            continue;
        }
        open_polylines[i].consumed = true;
        let mut n_segments_joined = 1;
        loop {
            let end_pt = open_polylines[i].points[open_polylines[i].points.len() - 1];
            let mut best: Option<(usize, bool, f64)> = None;
            for (k, o) in open_polylines.iter().enumerate() {
                if o.consumed || o.points.is_empty() {
                    continue;
                }
                let mut cands = vec![(o.points[0], true)];
                if try_connect_reversed {
                    cands.push((o.points[o.points.len() - 1], false));
                }
                for (p, start) in cands {
                    let d = d2(p, end_pt);
                    if d < max_gap_scaled * max_gap_scaled && best.is_none_or(|b| d < b.2) {
                        best = Some((k, start, d));
                    }
                }
            }
            let pts = &open_polylines[i].points;
            let closing2 = d2(pts[pts.len() - 1], pts[0]);
            let mut loop_closed = closing2 < max_gap_scaled * max_gap_scaled;
            if let Some(b) = best
                && loop_closed
                && closing2 < b.2
            {
                loop_closed = closing2.sqrt() < 0.3 * nudl_geom::length(pts, false);
            }
            if loop_closed {
                let mut pts = std::mem::take(&mut open_polylines[i].points);
                if closing2 == 0.0 {
                    pts.pop();
                }
                if pts.len() >= 3 {
                    if try_connect_reversed && n_segments_joined > 1 && nudl_geom::area(&pts) < 0.0 {
                        pts.reverse();
                    }
                    loops.push(pts);
                }
                break;
            }
            let Some((k, start, _)) = best else {
                // The current loop could not be closed. Unmark the segment.
                open_polylines[i].consumed = false;
                break;
            };
            let mut pts = std::mem::take(&mut open_polylines[k].points);
            if !start {
                pts.reverse();
            }
            let skip = usize::from(pts.first() == open_polylines[i].points.last());
            open_polylines[i].points.extend_from_slice(&pts[skip..]);
            open_polylines[k].consumed = true;
            n_segments_joined += 1;
        }
    }
}

/// `make_loops` for one layer (TriangleMeshSlicer.cpp:1383-1468), then the
/// Positive mode's orientation (:1503-1508): every loop counter-clockwise.
fn make_loops(lines: &mut [ILine]) -> Paths {
    let mut loops = Paths::new();
    let mut open_polylines = Vec::new();
    chain_lines_by_triangle_connectivity(lines, &mut loops, &mut open_polylines);
    if !open_polylines.is_empty() {
        chain_open_polylines_exact(&mut open_polylines, &mut loops, false);
        chain_open_polylines_exact(&mut open_polylines, &mut loops, true);
        let max_gap = 2.0; // mm
        chain_open_polylines_close_gaps(&mut open_polylines, &mut loops, max_gap, false);
        chain_open_polylines_close_gaps(&mut open_polylines, &mut loops, max_gap, true);
    }
    for p in &mut loops {
        if nudl_geom::area(p) < 0.0 {
            p.reverse();
        }
    }
    loops
}

/// `slice_mesh(mesh, zs, Positive)` (TriangleMeshSlicer.cpp:1864-1910 with
/// `slice_make_lines` / `slice_facet_at_zs`, :476-532): the loops of each
/// plane `zs` (mm, increasing), counter-clockwise, not unioned. XY are
/// scaled as floats (`v.x() *= float(1. / SCALING_FACTOR)`), Z stays in mm.
pub(super) fn slice_mesh(mesh: &Its, zs: &[f32]) -> Vec<Paths> {
    let s = (1.0 / SCALING_FACTOR) as f32;
    let vertices: Vec<V3f> = mesh.vertices.iter().map(|v| [v[0] * s, v[1] * s, v[2]]).collect();
    // `its_face_edge_ids`: one id per undirected edge, shared by its 2 faces;
    // here the edge's 2 vertex ids packed (Bambu numbers the edges, only
    // their identity matters).
    let face_edge_ids: Vec<[i64; 3]> = mesh
        .indices
        .iter()
        .map(|f| {
            let mut ids = [0i64; 3];
            for k in 0..3 {
                let (a, b) = (f[k] as i64, f[(k + 1) % 3] as i64);
                ids[k] = (a.min(b) << 31) | a.max(b);
            }
            ids
        })
        .collect();
    let mut lines: Vec<Vec<ILine>> = vec![Vec::new(); zs.len()];
    for (f, edge_ids) in mesh.indices.iter().zip(&face_edge_ids) {
        let v = [vertices[f[0]], vertices[f[1]], vertices[f[2]]];
        // find facet extents
        let min_z = v[0][2].min(v[1][2].min(v[2][2]));
        let max_z = v[0][2].max(v[1][2].max(v[2][2]));
        // Ignore horizontal triangles.
        if min_z == max_z {
            continue;
        }
        // find layer extents
        let lo = zs.partition_point(|&z| z < min_z);
        let hi = lo + zs[lo..].partition_point(|&z| z <= max_z);
        let idx_vertex_lowest = if v[1][2] == min_z {
            1
        } else if v[2][2] == min_z {
            2
        } else {
            0
        };
        for (slice_id, &z) in zs.iter().enumerate().take(hi).skip(lo) {
            if let Some(il) = slice_facet(z, &v, *f, *edge_ids, idx_vertex_lowest) {
                lines[slice_id].push(il);
            }
        }
    }
    lines.iter_mut().map(|l| make_loops(l)).collect()
}

// ---------------------------------------------------------------------------
// Clipping helpers.

fn bbox_inflated(paths: &Paths, by: i64) -> clipper2_rust::Rect64 {
    let (lo, hi) = nudl_geom::bounds_of(paths);
    clipper2_rust::Rect64::new(lo.x - by, lo.y - by, hi.x + by, hi.y + by)
}

/// `diff_clipped(subject, clip)`: `clip` cut to `subject`'s bounding box
/// grown by `SCALED_EPSILON` first (same result, less work). `clip_boxes`
/// are the boxes of `clip`'s paths: those far from the subject are left out
/// before the cut, and with none near the result is the subject's union, as
/// Bambu's `diff` with an empty clip gives.
fn diff_clipped(subject: &Paths, clip: &Paths, clip_boxes: &[(Point, Point)]) -> Paths {
    if subject.is_empty() {
        return Paths::new();
    }
    let rect = bbox_inflated(subject, SCALED_EPSILON);
    let near: Paths = clip
        .iter()
        .zip(clip_boxes)
        .filter(|(_, (lo, hi))| lo.x <= rect.right && hi.x >= rect.left && lo.y <= rect.bottom && hi.y >= rect.top)
        .map(|(p, _)| p.clone())
        .collect();
    let clip = if near.is_empty() { Paths::new() } else { clipper2_rust::rect_clip_64(&rect, &near) };
    if clip.is_empty() {
        // `diff(subject, {})` is the subject's union: a single simple
        // counter-clockwise loop is that already (the same polygon; the
        // layer's finish unions it again), so the boolean is skipped.
        if let [ring] = subject.as_slice()
            && nudl_geom::area(ring) > 0.0
            && is_simple(ring)
        {
            return subject.clone();
        }
        return nudl_geom::union(subject);
    }
    nudl_geom::difference(subject, &clip)
}

/// Whether a closed ring has no 2 edges that meet other than adjacent ones
/// at their shared vertex.
fn is_simple(ring: &Path) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let cross = |o: Point, a: Point, b: Point| i128::from(a.x - o.x) * i128::from(b.y - o.y) - i128::from(a.y - o.y) * i128::from(b.x - o.x);
    let on_segment = |p: Point, a: Point, b: Point| p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x) && p.y >= a.y.min(b.y) && p.y <= a.y.max(b.y);
    let meet = |a: Point, b: Point, c: Point, d: Point| {
        let (d1, d2, d3, d4) = (cross(c, d, a), cross(c, d, b), cross(a, b, c), cross(a, b, d));
        if ((d1 > 0 && d2 < 0) || (d1 < 0 && d2 > 0)) && ((d3 > 0 && d4 < 0) || (d3 < 0 && d4 > 0)) {
            return true;
        }
        (d1 == 0 && on_segment(a, c, d)) || (d2 == 0 && on_segment(b, c, d)) || (d3 == 0 && on_segment(c, a, b)) || (d4 == 0 && on_segment(d, a, b))
    };
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        if a == b {
            return false;
        }
        // Not against itself nor its 2 neighbours (they share a vertex).
        for j in i + 2..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            if meet(a, b, ring[j], ring[(j + 1) % n]) {
                return false;
            }
        }
    }
    true
}

/// A layer's collision path boxes, made when first needed.
type LazyBoxes = std::sync::OnceLock<Vec<(Point, Point)>>;

/// A sliced branch before it joins its tree: `layer_begin`, `layer_end`,
/// `num_empty`, the slices and their bottom contacts.
type BranchSlices = (i64, i64, usize, Vec<Paths>, Vec<Paths>);

/// The boxes of a layer's paths, for [`diff_clipped`].
fn path_boxes(paths: &Paths) -> Vec<(Point, Point)> {
    paths.iter().map(|p| nudl_geom::bounds_of(std::slice::from_ref(p))).collect()
}

/// `intersection(subject, bed)`. A subject inside an axis-aligned
/// rectangular bed is already its own (normalised) intersection.
fn intersection_bed(subject: &Paths, bed: &Paths, bed_rect: Option<(Point, Point)>) -> Paths {
    if subject.is_empty() {
        return Paths::new();
    }
    if let Some((lo, hi)) = bed_rect {
        let (slo, shi) = nudl_geom::bounds_of(subject);
        if slo.x >= lo.x && slo.y >= lo.y && shi.x <= hi.x && shi.y <= hi.y {
            return subject.clone();
        }
    }
    nudl_geom::intersection(subject, bed)
}

/// The bed's box when the bed is that box (a single axis-aligned rectangle).
fn bed_rectangle(bed: &Paths) -> Option<(Point, Point)> {
    let [ring] = bed.as_slice() else { return None };
    let (lo, hi) = nudl_geom::bounds_of(bed);
    (ring.len() == 4 && ring.iter().all(|p| (p.x == lo.x || p.x == hi.x) && (p.y == lo.y || p.y == hi.y))).then_some((lo, hi))
}

/// `intersection_clipped(subject, clip)`.
fn intersection_clipped(subject: &Paths, clip: &Paths) -> Paths {
    if subject.is_empty() || clip.is_empty() {
        return Paths::new();
    }
    let clip = clipper2_rust::rect_clip_64(&bbox_inflated(subject, SCALED_EPSILON), clip);
    nudl_geom::intersection(subject, &clip)
}

fn area(paths: &Paths) -> f64 {
    paths.iter().map(nudl_geom::area).sum()
}

// ---------------------------------------------------------------------------
// Trees and branches.

/// `organic_draw_branches`' `Branch`: element ids `(layer, index)` from
/// bottom to top.
#[derive(Clone, Debug, Default)]
pub(super) struct Branch {
    pub(super) path: Vec<(usize, usize)>,
    pub(super) has_root: bool,
    pub(super) has_tip: bool,
}

/// `Slice` (TreeSupport3D.cpp:4383-4387).
#[derive(Clone, Debug, Default)]
pub(super) struct Slice {
    pub(super) polygons: Paths,
    pub(super) bottom_contacts: Paths,
    pub(super) num_branches: usize,
}

/// `Tree` (TreeSupport3D.cpp:4389-4394).
#[derive(Clone, Debug, Default)]
pub(super) struct Tree {
    pub(super) branches: Vec<Branch>,
    slices: Vec<Slice>,
    /// `first_layer_id` (-1 = none yet).
    first_layer_id: i64,
}

/// The elements as Bambu's `move_bounds` holds them after
/// `create_nodes_from_area`: deleted or unplaced ones are gone, and so are
/// the links to them.
pub(super) struct Graph<'a> {
    elements: &'a [Vec<Element>],
    parents: Vec<Vec<Vec<usize>>>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(elements: &'a [Vec<Element>]) -> Self {
        let valid = |l: usize, i: usize| elements.get(l).and_then(|es| es.get(i)).is_some_and(|e| !e.st.deleted && e.st.result.is_some());
        let parents = elements
            .iter()
            .enumerate()
            .map(|(l, es)| {
                es.iter()
                    .enumerate()
                    .map(|(i, e)| if valid(l, i) { e.parents.iter().map(|&p| p as usize).filter(|&p| valid(l + 1, p)).collect() } else { Vec::new() })
                    .collect()
            })
            .collect();
        Self { elements, parents }
    }

    fn valid(&self, l: usize, i: usize) -> bool {
        let e = &self.elements[l][i];
        !e.st.deleted && e.st.result.is_some()
    }
}

/// `TreeVisitor::visit_recursive` (TreeSupport3D.cpp:4396-4447): the
/// branches from `start` up, each to the next bifurcation or tip.
pub(super) fn visit_recursive(g: &Graph<'_>, marked: &mut [Vec<bool>], start: (usize, usize), out: &mut Tree) {
    debug_assert!(!marked[start.0][start.1] && !g.parents[start.0][start.1].is_empty());
    // Collect elements up to a bifurcation above.
    marked[start.0][start.1] = true;
    let root = out.branches.is_empty();
    // For each branch bifurcating from this point:
    for &first_parent_idx in &g.parents[start.0][start.1] {
        let mut branch = Branch { path: vec![start], ..Branch::default() };
        // Traverse each branch until it branches again.
        let first_parent = (start.0 + 1, first_parent_idx);
        branch.path.push(first_parent);
        let fp_parents = &g.parents[first_parent.0][first_parent.1];
        if fp_parents.len() < 2 {
            marked[first_parent.0][first_parent.1] = true;
        }
        let mut next_branch = None;
        if fp_parents.len() == 1 {
            let mut parent = first_parent;
            loop {
                let next_parent = (parent.0 + 1, g.parents[parent.0][parent.1][0]);
                branch.path.push(next_parent);
                let np = &g.parents[next_parent.0][next_parent.1];
                if np.len() > 1 {
                    // Branching point was reached.
                    next_branch = Some(next_parent);
                    break;
                }
                marked[next_parent.0][next_parent.1] = true;
                if np.is_empty() {
                    // Tip is reached.
                    break;
                }
                parent = next_parent;
            }
        } else if fp_parents.len() > 1 {
            // Branching point was reached.
            next_branch = Some(first_parent);
        }
        branch.has_root = root;
        branch.has_tip = next_branch.is_none();
        out.branches.push(branch);
        if let Some(nb) = next_branch {
            visit_recursive(g, marked, nb, out);
        }
    }
}

/// The layers `[begin, end)` a branch is sliced on (TreeSupport3D.cpp:
/// 4497-4502): from its first to its last node, widened by the caps' z span
/// at an end that is not the tree's root or a tip (the cap there reaches into
/// the branch below or above).
fn layer_range(
    branch: &Branch,
    front_layer: usize,
    back_layer: usize,
    zspan: (f32, f32),
    layer_idx_ceil: &dyn Fn(f64) -> i64,
    layer_idx_floor: &dyn Fn(f64) -> i64,
) -> (i64, i64) {
    let layer_begin = if branch.has_root { front_layer as i64 } else { (front_layer as i64).min(layer_idx_ceil(f64::from(zspan.0))) };
    let layer_end = (if branch.has_tip { back_layer as i64 } else { (back_layer as i64).max(layer_idx_floor(f64::from(zspan.1))) }) + 1;
    (layer_begin, layer_end)
}

/// The branch slices of `organic_draw_branches` (TreeSupport3D.cpp:
/// 4359-4683), per layer: the tree slices (not unioned across trees when
/// more than one tree reaches a layer, as Bambu's `Slice`) and their bottom
/// contacts. `layers` gives `layer_z` (first layer height + index x layer
/// height, as TreeSupportCommon.hpp:597-602 without a raft).
pub(super) fn draw_branches(s: &Settings, v: &Volumes, elements: &[Vec<Element>], layers: &[Layer]) -> Vec<Slice> {
    let g = Graph::new(elements);
    let first_h = layers.first().map_or(0.2, |l| l.height);
    let layer_h = layers.get(1).map_or(first_h, |l| l.height);
    let layer_z = |l: usize| first_h + l as f64 * layer_h;
    // `layer_idx_ceil` / `layer_idx_floor` (TreeSupportCommon.hpp:604-616).
    let layer_idx_ceil = |z: f64| (((z - first_h) / layer_h).ceil() as i64).max(0);
    let layer_idx_floor = |z: f64| (((z - first_h) / layer_h).floor() as i64).max(0);
    // `config.layer_height`, a coord_t.
    let layer_height_scaled = nudl_geom::scaled(layer_h);
    let last_volume = v.layer_count().saturating_sub(1);

    // Traverse all nodes, generate tubes (TreeSupport3D.cpp:4449-4475).
    let mut marked: Vec<Vec<bool>> = elements.iter().map(|l| vec![false; l.len()]).collect();
    let mut trees: Vec<Tree> = Vec::new();
    for layer_idx in 0..elements.len().saturating_sub(1) {
        for i in 0..elements[layer_idx].len() {
            if g.valid(layer_idx, i) && !marked[layer_idx][i] && !g.parents[layer_idx][i].is_empty() {
                let mut tree = Tree { first_layer_id: -1, ..Tree::default() };
                visit_recursive(&g, &mut marked, (layer_idx, i), &mut tree);
                trees.push(tree);
            }
        }
    }

    // Boxes of each layer's collision paths, made when first needed.
    let collision_boxes: Vec<[LazyBoxes; 2]> = (0..=last_volume).map(|_| [LazyBoxes::new(), LazyBoxes::new()]).collect();
    let boxes_min_xy = |l: usize| collision_boxes[l][1].get_or_init(|| path_boxes(v.collision(0.0, l, true))).as_slice();
    let boxes = |l: usize| collision_boxes[l][0].get_or_init(|| path_boxes(v.collision(0.0, l, false))).as_slice();
    let bed_rect = bed_rectangle(&v.bed);
    let node = |(l, i): (usize, usize)| {
        let e = &elements[l][i];
        Node { p: e.st.result.expect("valid element"), layer: l, radius: s.radius(&e.st) }
    };

    // TreeSupport3D.cpp:4481-4657, one tree per task. The branches of a tree
    // are meshed, sliced and clipped in parallel too (Bambu's `slice_mesh`
    // runs its own parallel loops), then gathered in Bambu's order.
    trees.par_iter_mut().for_each(|tree| {
        let sliced: Vec<BranchSlices> = tree.branches.par_iter().map(|branch| {
            // Triangulate the tube.
            let mut partial_mesh = Its::default();
            let mut slice_z: Vec<f32> = Vec::new();
            let path: Vec<Node> = branch.path.iter().map(|&id| node(id)).collect();
            let zspan = extrude_branch(&path, &layer_z, &mut partial_mesh);
            let front = path[0];
            let (mut layer_begin, mut layer_end) = layer_range(branch, front.layer, path[path.len() - 1].layer, zspan, &layer_idx_ceil, &layer_idx_floor);
            slice_z.clear();
            for layer_idx in layer_begin..layer_end {
                let print_z = layer_z(layer_idx as usize);
                let bottom_z = if layer_idx > 0 { layer_z(layer_idx as usize - 1) } else { 0.0 };
                slice_z.push((0.5 * (bottom_z + print_z)) as f32);
            }
            let mut slices = slice_mesh(&partial_mesh, &slice_z);
            let mut bottom_contacts: Vec<Paths> = Vec::new();
            for (i, sl) in slices.iter_mut().enumerate() {
                let l = (layer_begin as usize + i).min(last_volume);
                *sl = diff_clipped(sl, v.collision(0.0, l, true), boxes_min_xy(l));
                *sl = intersection_bed(sl, &v.bed, bed_rect);
            }
            let mut num_empty = 0usize;
            if slices[0].is_empty() {
                // Some of the initial layers are empty.
                num_empty = slices.iter().position(|s| !s.is_empty()).unwrap_or(slices.len());
            } else if branch.has_root {
                let root = &elements[front.layer][branch.path[0].1];
                if root.st.gracious {
                    if s.floor_layers > 0 {
                        bottom_contacts.push(intersection_clipped(&slices[0], v.placeable(0.0, (layer_begin as usize).min(last_volume))));
                    }
                } else if layer_begin > 0 {
                    // Drop down areas that do rest non - gracefully on the model to ensure the branch actually rests on something.
                    let mut bottom_extra_slices: Vec<(Paths, f64)> = Vec::new();
                    let mut rest_support = Paths::new();
                    let bottom_radius = front.radius as i64;
                    // Don't propagate further than 1.5 * bottom radius.
                    let layers_propagate_max = 5 * bottom_radius / layer_height_scaled;
                    // `verylost` is never set: always the bounded depth.
                    let layer_bottommost = (layer_begin - layers_propagate_max).max(0);
                    let support_area_min_radius = std::f64::consts::PI * s.branch_r * s.branch_r;
                    let support_area_stop = (0.2 * std::f64::consts::PI * (bottom_radius as f64).powi(2)).max(0.5 * support_area_min_radius);
                    // Only propagate until the rest area is smaller than this threshold.
                    let mut layer_idx = layer_begin - 1;
                    while layer_idx >= layer_bottommost {
                        let src = if rest_support.is_empty() { &slices[0] } else { &rest_support };
                        let l = (layer_idx as usize).min(last_volume);
                        rest_support = diff_clipped(src, v.collision(0.0, l, false), boxes(l));
                        let rest_support_area = area(&rest_support);
                        if rest_support_area < support_area_stop {
                            // Don't propagate a fraction of the tree contact surface.
                            break;
                        }
                        bottom_extra_slices.push((rest_support.clone(), rest_support_area));
                        layer_idx -= 1;
                    }
                    if s.floor_layers > 0 {
                        // `layer_begin - i - 1`: the placeable top one layer under the slice's own (Bambu's index).
                        for i in (0..bottom_extra_slices.len().saturating_sub(1)).rev() {
                            let l = ((layer_begin - i as i64 - 1) as usize).min(last_volume);
                            bottom_contacts.push(intersection_clipped(&bottom_extra_slices[i].0, v.placeable(0.0, l)));
                        }
                    }
                    let n = bottom_extra_slices.len();
                    layer_begin -= n as i64;
                    let mut new_slices: Vec<Paths> = bottom_extra_slices.into_iter().rev().map(|(p, _)| p).collect();
                    new_slices.append(&mut slices);
                    slices = new_slices;
                }
            }

            layer_begin += num_empty as i64;
            while slices.last().is_some_and(Paths::is_empty) {
                slices.pop();
                layer_end -= 1;
            }
            (layer_begin, layer_end, num_empty, slices, bottom_contacts)
        }).collect();
        for (mut layer_begin, layer_end, num_empty, mut slices, mut bottom_contacts) in sliced {
            if layer_begin < layer_end {
                let new_begin = if tree.first_layer_id == -1 { layer_begin } else { tree.first_layer_id.min(layer_begin) };
                let new_end = if tree.first_layer_id == -1 {
                    layer_end
                } else {
                    (tree.first_layer_id + tree.slices.len() as i64).max(layer_end)
                };
                let new_size = (new_end - new_begin) as usize;
                if tree.first_layer_id != -1 {
                    let dif = tree.first_layer_id - new_begin;
                    if dif > 0 {
                        tree.slices.splice(0..0, std::iter::repeat_n(Slice::default(), dif as usize));
                    }
                }
                tree.slices.resize(new_size.max(tree.slices.len()), Slice::default());
                layer_begin -= num_empty as i64;
                for i in layer_begin..layer_end {
                    let j = (i - layer_begin) as usize;
                    let Some(src) = slices.get_mut(j) else { continue };
                    if src.is_empty() {
                        continue;
                    }
                    let dst = &mut tree.slices[(i - new_begin) as usize];
                    dst.num_branches += 1;
                    if dst.num_branches > 1 {
                        dst.polygons.append(src);
                        if let Some(bc) = bottom_contacts.get_mut(j) {
                            dst.bottom_contacts.append(bc);
                        }
                    } else {
                        dst.polygons = std::mem::take(src);
                        if let Some(bc) = bottom_contacts.get_mut(j) {
                            dst.bottom_contacts = std::mem::take(bc);
                        }
                    }
                }
                tree.first_layer_id = new_begin;
            }
        }
        // TreeSupport3D.cpp:4645-4657.
        for slice in &mut tree.slices {
            if slice.num_branches > 1 {
                slice.polygons = nudl_geom::union(&slice.polygons);
                slice.bottom_contacts = nudl_geom::union(&slice.bottom_contacts);
                slice.num_branches = 1;
            }
        }
    });

    // TreeSupport3D.cpp:4659-4683.
    let mut num_layers = 0usize;
    for tree in &trees {
        if tree.first_layer_id >= 0 {
            num_layers = num_layers.max(tree.first_layer_id as usize + tree.slices.len());
        }
    }
    let mut slices: Vec<Slice> = vec![Slice::default(); num_layers];
    for tree in trees {
        if tree.first_layer_id >= 0 {
            for (k, src) in tree.slices.into_iter().enumerate() {
                if src.polygons.is_empty() {
                    continue;
                }
                let dst = &mut slices[tree.first_layer_id as usize + k];
                dst.num_branches += 1;
                if dst.num_branches > 1 {
                    dst.polygons.extend(src.polygons);
                    dst.bottom_contacts.extend(src.bottom_contacts);
                } else {
                    dst.polygons = src.polygons;
                    dst.bottom_contacts = src.bottom_contacts;
                }
            }
        }
    }
    slices
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::{point_mm, scaled};

    const FIRST_H: f64 = 0.2;
    const LAYER_H: f64 = 0.2;

    fn layer_z(l: usize) -> f64 {
        FIRST_H + l as f64 * LAYER_H
    }

    fn mid_z(l: usize) -> f32 {
        (0.5 * (if l > 0 { layer_z(l - 1) } else { 0.0 } + layer_z(l))) as f32
    }

    fn node(x: f64, y: f64, layer: usize, r: f64) -> Node {
        Node { p: point_mm(x, y), layer, radius: scaled(r) as f64 }
    }

    /// Mean distance of a loop's points from `c`, mm.
    fn mean_radius(loop_: &Path, c: Point) -> f64 {
        loop_.iter().map(|p| nudl_geom::dist(*p, c)).sum::<f64>() / loop_.len() as f64 / nudl_geom::SCALE
    }

    /// A straight vertical branch over 3 layers, radii 1, 1.5 and 2 mm: the
    /// mesh spans from 1 mm under the first node to 2 mm over the last (the
    /// caps), each mid-layer slice is one counter-clockwise loop around the
    /// axis, between the radii of the 2 nodes around it, and the cap under
    /// the first node is narrower than that node.
    #[test]
    fn a_vertical_branch_slices_into_circles_of_its_radii() {
        let path = [node(100.0, 100.0, 5, 1.0), node(100.0, 100.0, 6, 1.5), node(100.0, 100.0, 7, 2.0)];
        let mut its = Its::default();
        let zspan = extrude_branch(&path, &layer_z, &mut its);
        assert!((f64::from(zspan.0) - (layer_z(5) - 1.0)).abs() < 1e-5, "{zspan:?}");
        assert!((f64::from(zspan.1) - (layer_z(7) + 2.0)).abs() < 1e-5, "{zspan:?}");
        let zs: Vec<f32> = (5..=7).map(mid_z).collect();
        let slices = slice_mesh(&its, &zs);
        let c = point_mm(100.0, 100.0);
        for (k, sl) in slices.iter().enumerate() {
            assert_eq!(sl.len(), 1, "layer {}: {sl:?}", 5 + k);
            assert!(nudl_geom::area(&sl[0]) > 0.0, "counter-clockwise");
            let r = mean_radius(&sl[0], c);
            // Bambu's bottom cap stops one step short of its equator (its last
            // ring, r = 1 mm: 0.95 mm wide 0.31 mm under the node), and the
            // tube runs from there as a cone to the 1.5 mm ring of the second
            // node: 0.1 mm under the first node it is already ~1.18 mm wide,
            // ~1.39 mm 0.1 mm over it. Between the 2nd and 3rd nodes it is
            // the plain mean, 1.75 mm.
            match k {
                0 => assert!(r > 1.1 && r < 1.25, "layer 5: {r}"),
                1 => assert!(r > 1.3 && r < 1.45, "layer 6: {r}"),
                _ => assert!(r > 1.7 && r < 1.8, "layer 7: {r}"),
            }
        }
        // Above the last node the top cap goes on narrowing.
        let above = slice_mesh(&its, &[mid_z(8), mid_z(17), mid_z(18)]);
        assert!(mean_radius(&above[0][0], c) < 2.0);
        assert_eq!(above[1].len(), 1, "the cap reaches 2 mm up");
        assert!(above[2].is_empty(), "nothing over the cap");
    }

    /// A segment moving 1 mm sideways over one 0.2 mm layer: its ring is
    /// normal to the tube, so the mid-layer slice is stretched along the
    /// move.
    #[test]
    fn a_tilted_segment_slices_into_an_elongated_section() {
        let path = [node(100.0, 100.0, 5, 0.5), node(101.0, 100.0, 6, 0.5)];
        let mut its = Its::default();
        extrude_branch(&path, &layer_z, &mut its);
        let slices = slice_mesh(&its, &[mid_z(6)]);
        let (lo, hi) = nudl_geom::bounds_of(&slices[0]);
        let (w, h) = ((hi.x - lo.x) as f64 / nudl_geom::SCALE, (hi.y - lo.y) as f64 / nudl_geom::SCALE);
        assert!(w > 1.5 * h, "{w} x {h}");
        assert!((h - 1.0).abs() < 0.05, "across the move it keeps its diameter: {h}");
    }

    /// The caps widen the slicing range only at ends that are neither the
    /// tree's root nor a tip.
    #[test]
    fn caps_extend_the_layer_range_inside_a_tree() {
        let ceil = |z: f64| (((z - FIRST_H) / LAYER_H).ceil() as i64).max(0);
        let floor = |z: f64| (((z - FIRST_H) / LAYER_H).floor() as i64).max(0);
        let path = [node(100.0, 100.0, 10, 1.0), node(100.0, 100.0, 11, 1.0), node(100.0, 100.0, 12, 1.0)];
        let mut its = Its::default();
        let zspan = extrude_branch(&path, &layer_z, &mut its);
        let range = |has_root, has_tip| layer_range(&Branch { path: Vec::new(), has_root, has_tip }, 10, 12, zspan, &ceil, &floor);
        // Root and tip: just the nodes' layers.
        assert_eq!(range(true, true), (10, 13));
        // 1 mm caps reach 5 layers below the first node and above the last;
        // the z span is a float (1.2f32 is a hair over 1.2), so Bambu's
        // `ceil` starts the range on the 6th layer under, `floor` ends it on
        // the 5th over.
        assert_eq!(range(false, true), (ceil(f64::from(zspan.0)), 13));
        assert_eq!(ceil(f64::from(zspan.0)), 6);
        assert_eq!(range(true, false), (10, floor(f64::from(zspan.1)) + 1));
        assert!((16..=17).contains(&floor(f64::from(zspan.1))));
        assert_eq!(range(false, false), (6, floor(f64::from(zspan.1)) + 1));
    }
}
