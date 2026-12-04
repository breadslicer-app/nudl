/*
 * SPDX-FileCopyrightText: 2026 SynrgStudio
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

//! Lay on face: Bambu's flatten gizmo (`GLGizmoFlatten`, its default
//! "Convex hull" mode). The faces an object can lie on are the flat faces
//! of its convex hull ([`FlattenHull::planes`], `update_planes`); the view
//! fills them in Bambu's colour and the one under the mouse ([`pick_plane`],
//! what Bambu's picking pass finds) in the selection's orange, and a click
//! lays that one on the bed ([`FlattenPlane::lay_normal`],
//! `Selection::flattening_rotate`).

use sc_mesh_core::IndexedMesh;

use crate::hull::{Hull, convex_hull};
use crate::object::Placement;
use crate::vec3::{V3, cross, dot, mul, norm, rotation_between, scale, sub};

/// Bambu's `GLGizmoBase::FLATTEN_COLOR`: every face.
pub const FLATTEN_COLOR: [f32; 4] = [0.96, 0.93, 0.93, 0.5];
/// The face under the mouse. Bambu's `FLATTEN_HOVER_COLOR` is white at 0.75,
/// which on nudl's light grey model could not be told from the other faces;
/// this is the selection outline's orange (Breadslicer's) at Bambu's alpha.
pub const FLATTEN_HOVER_COLOR: [f32; 4] = [1.0, 0.68, 0.28, 0.75];

/// The convex hull of an object's mesh, in the mesh's own frame (Bambu's
/// `ModelVolume::get_convex_hull`): what [`FlattenHull::planes`] reads.
/// Made once per mesh; the planes follow the placement.
#[derive(Debug, Clone, Default)]
pub struct FlattenHull {
    hull: Hull,
}

/// A face the object can lie on (Bambu's `PlaneData`).
#[derive(Debug, Clone, PartialEq)]
pub struct FlattenPlane {
    /// The face's outward normal, in the mesh's frame.
    pub normal: [f64; 3],
    /// What the view fills: the face shrunk a little and its corners
    /// rounded, 0.1 mm off the hull, in the mesh's frame, counter-clockwise
    /// seen from outside (a triangle fan).
    pub outline: Vec<[f64; 3]>,
    /// The face's area on the bed, mm².
    pub area: f64,
}

impl FlattenPlane {
    /// The face's normal in bed space: what `Object::lay_on_face` turns
    /// down, so the face lies flat on the bed.
    #[must_use]
    pub fn lay_normal(&self, placement: &Placement) -> [f64; 3] {
        // Deviates from Bambu on purpose: its `flattening_rotate` turns the normal with the instance's matrix (rotation
        // x scale), which tilts the face under a non-uniform scale; normals take the inverse transpose (PrusaSlicer's fix).
        mul(&normal_matrix(placement), self.normal)
    }
}

/// From a normal in the mesh's frame to bed space: the placement's rotation
/// with the scale inverted (the inverse transpose of rotation x scale;
/// mirroring is in the mesh).
fn normal_matrix(placement: &Placement) -> [[f64; 3]; 3] {
    let inverse_scale = placement.scale.map(|s| if s == 0.0 { 0.0 } else { 1.0 / s });
    crate::vec3::mat_mul(
        &placement.rotation,
        &[[inverse_scale[0], 0.0, 0.0], [0.0, inverse_scale[1], 0.0], [0.0, 0.0, inverse_scale[2]]],
    )
}

impl FlattenHull {
    /// The hull of `mesh`'s vertices.
    #[must_use]
    pub fn new(mesh: &IndexedMesh) -> Self {
        let points: Vec<V3> = mesh
            .vertices()
            .iter()
            .map(|v| [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])])
            .collect();
        Self { hull: convex_hull(&points) }
    }

    /// The faces an object with `placement` can lie on, largest first
    /// (Bambu's `GLGizmoFlatten::update_planes`, line for line).
    #[must_use]
    pub fn planes(&self, placement: &Placement) -> Vec<FlattenPlane> {
        // Following constants are used for discarding too small polygons.
        const EXPECTED_MINIMAL_AREA: f64 = 5.0;
        const MINIMAL_AREA: f64 = 1.0; // in square mm (world coordinates)
        const MINIMAL_SIDE: f64 = 1.0; // mm
        const MINIMAL_ANGLE: f64 = 1.0; // degree
        let faces = &self.hull.faces;
        let inst = placement.linear();
        let neighbors = face_neighbors(&self.hull);

        // Go through all the facets and gather the corners of facets sharing
        // the same normal (in the mesh's frame), flooding from each unvisited
        // facet over its neighbours.
        let mut planes: Vec<(V3, Vec<V3>)> = Vec::new();
        let mut visited = vec![false; faces.len()];
        let mut queue: Vec<usize> = Vec::new();
        let mut facet_idx = 0;
        loop {
            while facet_idx < faces.len() && visited[facet_idx] {
                facet_idx += 1;
            }
            if facet_idx == faces.len() {
                break;
            }
            queue.push(facet_idx);
            visited[facet_idx] = true;
            let seed = faces[facet_idx].normal;
            let mut vertices: Vec<V3> = Vec::new();
            while let Some(f) = queue.pop() {
                let n = faces[f].normal;
                if (0..3).all(|k| (n[k] - seed[k]).abs() < 0.001) {
                    vertices.extend_from_slice(&faces[f].corners);
                    visited[f] = true;
                    for &nb in &neighbors[f] {
                        if nb != usize::MAX && !visited[nb] {
                            queue.push(nb);
                        }
                    }
                }
            }
            // Into world coordinates, so that the areas, angles and
            // distances make real sense.
            let verts: Vec<V3> = vertices.iter().map(|&v| mul(&inst, v)).collect();
            // A very small triangle alone is dropped now (it would be later).
            let short = |a: V3, b: V3| norm(sub(a, b)) < MINIMAL_SIDE;
            if verts.len() == 3 && (short(verts[0], verts[1]) || short(verts[0], verts[2]) || short(verts[1], verts[2])) {
                continue;
            }
            planes.push((seed, verts));
        }

        // The normal from the mesh's frame to the instance's.
        let normal_matrix = normal_matrix(placement);
        let Some(inst_inverse) = invert(&inst) else {
            return Vec::new();
        };

        let mut out: Vec<FlattenPlane> = Vec::new();
        for (normal, polygon) in planes {
            // Rotate the plane flat onto XY.
            let normal_transformed = mul(&normal_matrix, normal);
            let m = rotation_between(normal_transformed, [0.0, 0.0, 1.0]);
            let polygon: Vec<V3> = polygon.iter().map(|&v| mul(&m, v)).collect();
            let Some(mut polygon) = hull_xy(polygon) else { continue };

            // The area, and polygons too small or too sharp dropped.
            let n = polygon.len();
            // Bambu keeps the area in a float.
            let mut area = 0.0f32;
            for i in 0..n {
                let j = if i + 1 < n { i + 1 } else { 0 };
                area = (f64::from(area) + polygon[i][0] * polygon[j][1] - polygon[j][0] * polygon[i][1]) as f32;
            }
            let area = f64::from(0.5 * area.abs());
            if area < MINIMAL_AREA {
                continue;
            }
            let angle_threshold = (MINIMAL_ANGLE * std::f64::consts::PI / 180.0).cos();
            let sharp = (0..n).any(|i| {
                let prec = polygon[if i == 0 { n - 1 } else { i - 1 }];
                let curr = polygon[i];
                let next = polygon[if i == n - 1 { 0 } else { i + 1 }];
                match (normalized(sub(prec, curr)), normalized(sub(next, curr))) {
                    (Some(a), Some(b)) => dot(a, b) > angle_threshold,
                    _ => false,
                }
            });
            if sharp {
                continue;
            }

            // Shrunk a little so it does not touch the object's edges.
            let centroid = scale(polygon.iter().fold([0.0; 3], |a, &p| add(a, p)), 1.0 / n as f64);
            for v in &mut polygon {
                *v = add(scale(*v, 0.9), scale(centroid, 0.1));
            }
            let mut polygon = round_corners(&polygon);
            // Raised a bit above the object's surface against flickering.
            for b in &mut polygon {
                b[2] += 0.1;
            }
            // Back to 3D, and back to the mesh's frame.
            let m_inverse = transpose(&m);
            let outline: Vec<V3> = polygon.iter().map(|&v| mul(&inst_inverse, mul(&m_inverse, v))).collect();
            out.push(FlattenPlane { normal, outline, area });
        }

        // Sorted by area; only the 254 largest kept, and at most 30 once
        // there are faces under 5 mm² (Bambu's loop, which comes to that).
        out.sort_by(|a, b| b.area.total_cmp(&a.area));
        const PLANE_COUNT: usize = 30;
        if out.len() >= PLANE_COUNT && out.iter().any(|p| p.area < EXPECTED_MINIMAL_AREA) {
            out.truncate(PLANE_COUNT);
        }
        out.truncate(254);
        out
    }
}

/// The plane of `planes` (an object's, placed by `affine`, mesh to bed
/// space, row-major 3 x 4) under the ray from `origin` along `dir`, and how
/// far along the ray: the nearest face turned towards the ray that it
/// crosses (Bambu picks the faces drawn with back faces culled; a convex
/// hull's front faces never overlap).
#[must_use]
pub fn pick_plane(planes: &[FlattenPlane], affine: &[[f64; 4]; 3], origin: [f64; 3], dir: [f64; 3]) -> Option<(usize, f64)> {
    let place = |v: V3| -> V3 { [0, 1, 2].map(|r| affine[r][0] * v[0] + affine[r][1] * v[1] + affine[r][2] * v[2] + affine[r][3]) };
    let mut best: Option<(f64, usize)> = None;
    for (i, p) in planes.iter().enumerate() {
        let pts: Vec<V3> = p.outline.iter().map(|&v| place(v)).collect();
        let Some(n) = newell(&pts) else { continue };
        let facing = dot(n, dir);
        if facing >= 0.0 {
            continue;
        }
        let t = dot(sub(pts[0], origin), n) / facing;
        if t <= 0.0 || best.is_some_and(|(bt, _)| bt <= t) {
            continue;
        }
        let at = add(origin, scale(dir, t));
        let inside = (0..pts.len()).all(|k| {
            let a = pts[k];
            let b = pts[(k + 1) % pts.len()];
            dot(cross(sub(b, a), sub(at, a)), n) >= 0.0
        });
        if inside {
            best = Some((t, i));
        }
    }
    best.map(|(t, i)| (i, t))
}

/// Per hull face, the face across each of its edges (`usize::MAX`: none),
/// Bambu's `its_face_neighbors` on the hull. Shared corners are the same
/// points, so edges match by their bits.
fn face_neighbors(hull: &Hull) -> Vec<[usize; 3]> {
    use std::collections::HashMap;
    let key = |v: V3| v.map(f64::to_bits);
    let mut edges: HashMap<([u64; 3], [u64; 3]), usize> = HashMap::with_capacity(hull.faces.len() * 3);
    for (i, f) in hull.faces.iter().enumerate() {
        for k in 0..3 {
            edges.insert((key(f.corners[k]), key(f.corners[(k + 1) % 3])), i);
        }
    }
    hull.faces
        .iter()
        .map(|f| {
            [0, 1, 2].map(|k| {
                edges
                    .get(&(key(f.corners[(k + 1) % 3]), key(f.corners[k])))
                    .copied()
                    .unwrap_or(usize::MAX)
            })
        })
        .collect()
}

/// Bambu's `Geometry::convex_hull(Pointf3s)` on a plane already flat on XY:
/// the monotone chain on the points scaled to a unit box and then to
/// libslic3r's integer coordinates (`Point::new_scale`), counter-clockwise
/// from the leftmost point; the points keep their own coordinates. `None`
/// for fewer than 3 points or no extent.
fn hull_xy(points: Vec<V3>) -> Option<Vec<V3>> {
    if points.len() < 3 {
        return None;
    }
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in &points {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let sf = (1.0 / (hi[0] - lo[0])).min(1.0 / (hi[1] - lo[1]));
    if !sf.is_finite() || sf <= 0.0 {
        return None;
    }
    let mut points = points;
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    // `scale_()`: millimetres to nanometres, truncated to integers.
    let int = |p: V3| -> (i64, i64) { ((p[0] * sf / 1e-6) as i64, (p[1] * sf / 1e-6) as i64) };
    let ccw = |p: V3, a: V3, b: V3| {
        // Geometry::orient(p, a, b) == ORIENTATION_CCW.
        let (p, a, b) = (int(p), int(a), int(b));
        i128::from(a.0 - p.0) * i128::from(b.1 - p.1) - i128::from(a.1 - p.1) * i128::from(b.0 - p.0) > 0
    };
    let n = points.len();
    let mut hull: Vec<V3> = Vec::with_capacity(2 * n);
    for &p in &points {
        while hull.len() >= 2 && !ccw(p, hull[hull.len() - 2], hull[hull.len() - 1]) {
            hull.pop();
        }
        hull.push(p);
    }
    let t = hull.len() + 1;
    for &p in points.iter().rev().skip(1) {
        while hull.len() >= t && !ccw(p, hull[hull.len() - 2], hull[hull.len() - 1]) {
            hull.pop();
        }
        hull.push(p);
    }
    hull.pop();
    (hull.len() >= 3).then_some(hull)
}

/// Bambu's corner rounding: each corner moves towards points on its two
/// sides, ten times, taken nearer it each time; the polygon comes back with
/// 20 points per corner.
fn round_corners(polygon: &[V3]) -> Vec<V3> {
    const K: usize = 10; // number of iterations
    const AGGRESSIVITY: f64 = 0.2;
    let n = polygon.len();
    let mut points_out = vec![[0.0; 3]; 2 * K * n];
    let mut neighbours: Vec<(usize, usize)> = Vec::with_capacity(n);
    for j in 0..n {
        points_out[j * 2 * K] = polygon[j];
        let first = if j * 2 * K < K { (n - 1) * 2 * K + K } else { j * 2 * K - K };
        neighbours.push((first, j * 2 * K + K));
    }
    for i in 0..K {
        // The middle of each side, so that the neighbours point at
        // something useful; later not always in the middle.
        for j in 0..n {
            if i == 0 {
                let next = if j == n - 1 { 0 } else { (j + 1) * 2 * K };
                points_out[j * 2 * K + K] = scale(add(points_out[j * 2 * K], points_out[next]), 0.5);
            } else {
                let r = 0.2 + 0.3 / (K - 1) as f64 * i as f64;
                let (a, b) = neighbours[j];
                points_out[a] = add(scale(points_out[j * 2 * K], r), scale(points_out[a - 1], 1.0 - r));
                points_out[b] = add(scale(points_out[j * 2 * K], r), scale(points_out[b + 1], 1.0 - r));
            }
        }
        for j in 0..n {
            let (a, b) = neighbours[j];
            points_out[2 * K * j] = add(
                scale(points_out[2 * K * j], 1.0 - AGGRESSIVITY),
                scale(add(points_out[a], points_out[b]), AGGRESSIVITY * 0.5),
            );
        }
        for nb in &mut neighbours {
            nb.0 += 1;
            nb.1 -= 1;
        }
    }
    points_out
}

/// The polygon's normal (Newell's method), unit; `None` when it has no area.
fn newell(pts: &[V3]) -> Option<V3> {
    let mut n = [0.0; 3];
    for (k, a) in pts.iter().enumerate() {
        let b = pts[(k + 1) % pts.len()];
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    normalized(n)
}

fn normalized(a: V3) -> Option<V3> {
    let l = norm(a);
    (l > 1e-12).then(|| scale(a, 1.0 / l))
}

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn transpose(m: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    [0, 1, 2].map(|r| [0, 1, 2].map(|c| m[c][r]))
}

fn invert(m: &[[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let det = dot(m[0], cross(m[1], m[2]));
    if det.abs() < 1e-300 {
        return None;
    }
    // The inverse's columns are the cross products of the rows.
    let c = [cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1])];
    Some([0, 1, 2].map(|r| [0, 1, 2].map(|k| c[k][r] / det)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A closed box `size`, centred on the origin.
    fn cuboid(size: [f32; 3]) -> IndexedMesh {
        let o = crate::Object::new("box".into(), crate::tests::cuboid(size), [0.0, 0.0]);
        o.mesh.as_ref().clone()
    }

    /// A box has six faces to lie on; each one's normal, laid down, puts
    /// that face on the bed.
    #[test]
    fn a_box_has_its_six_faces() {
        let hull = FlattenHull::new(&cuboid([10.0, 20.0, 30.0]));
        let planes = hull.planes(&Placement::default());
        assert_eq!(planes.len(), 6, "{planes:?}");
        let mut normals: Vec<[i64; 3]> = planes.iter().map(|p| p.normal.map(|c| c.round() as i64)).collect();
        normals.sort_unstable();
        assert_eq!(normals, vec![[-1, 0, 0], [0, -1, 0], [0, 0, -1], [0, 0, 1], [0, 1, 0], [1, 0, 0]]);
        // Largest first: the 20 x 30 faces (X normals).
        assert!((planes[0].area - 600.0).abs() < 1e-3 && planes[0].normal[0].abs() > 0.99, "{:?}", planes[0]);
        // The outline lies 0.1 mm off its face, inside it.
        let top = planes.iter().find(|p| p.normal[2] > 0.99).expect("top");
        assert!(top.outline.iter().all(|v| (v[2] - 15.1).abs() < 1e-9 && v[0].abs() < 5.0 && v[1].abs() < 10.0));
        assert_eq!(top.outline.len(), 4 * 20);
    }

    /// Faces under 1 mm² or with a corner sharper than 1° are dropped.
    #[test]
    fn small_faces_are_dropped() {
        let hull = FlattenHull::new(&cuboid([0.5, 20.0, 30.0]));
        let planes = hull.planes(&Placement::default());
        // The 0.5 x 20 and 0.5 x 30 sides stay (10 and 15 mm²), as the big
        // ones; a 0.5 x 0.5 x 30 rod would keep only its long sides.
        assert_eq!(planes.len(), 6);
        let rod = FlattenHull::new(&cuboid([0.5, 0.5, 30.0])).planes(&Placement::default());
        assert_eq!(rod.len(), 4, "{rod:?}");
    }

    /// The scale is the object's: a face too small at 100% shows when the
    /// object is scaled up.
    #[test]
    fn planes_follow_the_scale() {
        let hull = FlattenHull::new(&cuboid([0.5, 0.5, 30.0]));
        let big = Placement { scale: [4.0, 4.0, 1.0], ..Placement::default() };
        assert_eq!(hull.planes(&big).len(), 6);
    }

    /// A wedge, its slanted face's normal (1, 0, 1)/√2.
    fn wedge() -> IndexedMesh {
        use sc_mesh_core::{IndexedTriangle, Vertex};
        let v: [[f32; 3]; 6] = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [0.0, 0.0, 10.0],
            [0.0, 10.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 10.0],
        ];
        let f: [[u32; 3]; 8] = [
            [0, 2, 1],
            [3, 4, 5],
            [0, 1, 4],
            [0, 4, 3],
            [0, 3, 5],
            [0, 5, 2],
            [1, 2, 5],
            [1, 5, 4],
        ];
        let mesh = IndexedMesh::new(
            None,
            v.iter().map(|p| Vertex::new(*p)).collect(),
            f.iter().map(|t| IndexedTriangle::from_raw_indices(*t)).collect(),
        );
        crate::Object::new("wedge".into(), mesh, [0.0, 0.0]).mesh.as_ref().clone()
    }

    /// Under a non-uniform scale (200% X) a slanted face laid down lies
    /// flat: every point of its outline at one height. Bambu's normal (the
    /// instance's matrix times it) left it 36.9° off the bed.
    #[test]
    fn a_face_lies_flat_under_a_non_uniform_scale() {
        let mut o = crate::Object::new("wedge".into(), wedge(), [100.0, 100.0]);
        o.placement.scale = [2.0, 1.0, 1.0];
        let planes = FlattenHull::new(&o.mesh).planes(&o.placement);
        let r = std::f64::consts::FRAC_1_SQRT_2;
        let slanted = planes
            .iter()
            .find(|p| (p.normal[0] - r).abs() < 1e-6 && (p.normal[2] - r).abs() < 1e-6)
            .expect("the slanted face")
            .clone();
        o.lay_on_face(slanted.lay_normal(&o.placement));
        let a = o.world_affine();
        let z: Vec<f64> = slanted
            .outline
            .iter()
            .map(|v| a[2][0] * v[0] + a[2][1] * v[1] + a[2][2] * v[2] + a[2][3])
            .collect();
        let (lo, hi) = z.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &z| (lo.min(z), hi.max(z)));
        assert!(hi - lo < 1e-6, "the laid face spans {:.4} mm of height", hi - lo);
        // And it is the bottom (the outline lies 0.1 mm off its face).
        assert!(lo.abs() < 0.2, "at {lo}");
    }

    /// The ray picks the face it meets first, never one turned away, and
    /// the face laid down is that one.
    #[test]
    fn the_ray_picks_the_face_it_meets() {
        let hull = FlattenHull::new(&cuboid([10.0, 20.0, 30.0]));
        let placement = Placement::default();
        let planes = hull.planes(&placement);
        let affine = [[1.0, 0.0, 0.0, 100.0], [0.0, 1.0, 0.0, 100.0], [0.0, 0.0, 1.0, 15.0]];
        // From above: the top.
        let (top, t) = pick_plane(&planes, &affine, [100.0, 100.0, 200.0], [0.0, 0.0, -1.0]).expect("top");
        assert!((t - (200.0 - 30.1)).abs() < 1e-9, "{t}");
        assert!(planes[top].normal[2] > 0.99);
        // From +X, slanted down: the +X side.
        let d = [-1.0, 0.0, -0.1];
        let l = norm(d);
        let (side, _) = pick_plane(&planes, &affine, [200.0, 100.0, 25.0], d.map(|c| c / l)).expect("side");
        assert!(planes[side].normal[0] > 0.99);
        // Near the edge, outside the shrunk face: nothing.
        assert_eq!(pick_plane(&planes, &affine, [104.9, 100.0, 200.0], [0.0, 0.0, -1.0]), None);
        // Laying the picked side down: its normal in bed space, as is.
        let n = planes[side].lay_normal(&placement);
        assert!((n[0] - 1.0).abs() < 1e-9);
    }
}
