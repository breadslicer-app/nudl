//! Seam placement: where each wall loop starts. A port of Bambu Studio's
//! `GCode/SeamPlacer.cpp` (02.07.01.62, itself PrusaSlicer's 2.6 placer):
//!
//! 1. Visibility: the mesh is sampled (30 000 points, area-uniform) and each
//!    sample shoots 25 rays over its hemisphere; the share that escapes is
//!    how visible the surface is there (`compute_global_occlusion`).
//! 2. Candidates: every vertex of every outer wall loop (all loops for
//!    "random"), oversampled on long edges, with its turning angle over arms
//!    of a nozzle diameter, its visibility, and how far it hangs past the
//!    layer below (`gather_seam_candidates`, `calculate_overhangs_...`).
//! 3. Each loop picks its best candidate (`SeamComparator`), then
//!    "aligned"/"back" chain them across layers into strings and smooth each
//!    string with a weighted cubic B-spline (`align_seam_points`).
//! 4. Every loop of a layer (inner walls too) starts at the seam of the
//!    nearest outer loop's candidate (`place_seam`).
//!
//! Not ported: painted seam enforcers/blockers (only painted supports are read
//! from a 3MF; `nudl-paint` holds the same structure for seams), the
//! multi-region "embedded" distance (one region per object), scarf seams,
//! and the mesh decimation before ray casting (the BVH is fast enough on the
//! full mesh; visibility is a statistic either way).

use std::collections::HashMap;

use nudl_geom::{Path, Point};
use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;

/// Bambu's `seam_position`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeamPosition {
    Nearest,
    Aligned,
    Rear,
    Random,
}

impl SeamPosition {
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "nearest" => Self::Nearest,
            "back" | "rear" => Self::Rear,
            "random" => Self::Random,
            _ => Self::Aligned,
        }
    }
}

const RAYCASTING_SAMPLES: usize = 30_000;
const FAST_DECIMATION_TARGET: usize = 16_000;
const SQR_RAYS_PER_SAMPLE: usize = 5;
const SHARP_ANGLE_SNAPPING: f32 = 55.0 * std::f32::consts::PI / 180.0;
const OVERHANG_ANGLE_THRESHOLD: f32 = 45.0 * std::f32::consts::PI / 180.0;
const ANGLE_IMPORTANCE_ALIGNED: f32 = 0.6;
const ANGLE_IMPORTANCE_NEAREST: f32 = 1.0;
const SEAM_ALIGN_SCORE_TOLERANCE: f32 = 0.3;
const SEAM_ALIGN_TOLERABLE_DIST_FACTOR: f32 = 4.0;
const SEAM_ALIGN_MINIMUM_STRING_SEAMS: usize = 6;
const SEAM_ALIGN_MM_PER_SEGMENT: f32 = 4.0;
const OVERHANG_FILTER: f32 = 0.0;
const LENS_LIMIT: f32 = 1.0;

type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> f32 {
    dot(a, a).sqrt()
}
fn normalized(a: V3) -> V3 {
    let n = norm(a);
    if n > 0.0 { mul(a, 1.0 / n) } else { a }
}

/// `((e^(1/(f*(x-m)^2+1)) - 1) / (e - 1)) * v`.
fn gauss(value: f32, mean_x: f32, mean_value: f32, falloff: f32) -> f32 {
    let shifted = value - mean_x;
    let exponent = 1.0 / (falloff * shifted * shifted + 1.0);
    mean_value * (exponent.exp() - 1.0) / (1.0f32.exp() - 1.0)
}

/// Concave corners cost much less than convex ones.
fn angle_penalty(ccw_angle: f32) -> f32 {
    gauss(ccw_angle, 0.0, 1.0, 3.0) + 1.0 / (2.0 + (-ccw_angle).exp())
}

// --- Visibility ----------------------------------------------------------

/// A bounding volume hierarchy over the mesh's triangles, for first hits.
struct Bvh {
    tris: Vec<[V3; 3]>,
    nodes: Vec<Node>,
    order: Vec<u32>,
}

#[derive(Clone, Copy)]
struct Node {
    lo: V3,
    hi: V3,
    /// Leaf: first index into `order`; inner: the right child (left is +1).
    start: u32,
    count: u32,
}

impl Bvh {
    fn build(tris: Vec<[V3; 3]>) -> Self {
        let n = tris.len();
        let centroids: Vec<V3> = tris
            .iter()
            .map(|t| mul(add(add(t[0], t[1]), t[2]), 1.0 / 3.0))
            .collect();
        let mut order: Vec<u32> = (0..n as u32).collect();
        let mut nodes = Vec::with_capacity(2 * n / 3 + 1);
        Self::split(&tris, &centroids, &mut order, 0, n, &mut nodes);
        Self { tris, nodes, order }
    }

    fn split(tris: &[[V3; 3]], cen: &[V3], order: &mut [u32], start: usize, end: usize, nodes: &mut Vec<Node>) -> usize {
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        let mut clo = [f32::MAX; 3];
        let mut chi = [f32::MIN; 3];
        for &i in &order[start..end] {
            for v in tris[i as usize] {
                for k in 0..3 {
                    lo[k] = lo[k].min(v[k]);
                    hi[k] = hi[k].max(v[k]);
                }
            }
            let c = cen[i as usize];
            for k in 0..3 {
                clo[k] = clo[k].min(c[k]);
                chi[k] = chi[k].max(c[k]);
            }
        }
        let me = nodes.len();
        nodes.push(Node { lo, hi, start: start as u32, count: (end - start) as u32 });
        if end - start <= 4 {
            return me;
        }
        // Binned surface area heuristic.
        const BINS: usize = 12;
        let area = |lo: V3, hi: V3| {
            let d = sub(hi, lo);
            if d[0] < 0.0 { 0.0 } else { d[0] * d[1] + d[1] * d[2] + d[2] * d[0] }
        };
        let mut best = (f32::MAX, 0usize, 0.0f32);
        for axis in 0..3 {
            let ext = chi[axis] - clo[axis];
            if ext <= 1e-9 {
                continue;
            }
            let mut bins = [([f32::MAX; 3], [f32::MIN; 3], 0usize); BINS];
            for &i in &order[start..end] {
                let b = (((cen[i as usize][axis] - clo[axis]) / ext * BINS as f32) as usize).min(BINS - 1);
                for v in tris[i as usize] {
                    for (k, &x) in v.iter().enumerate() {
                        bins[b].0[k] = bins[b].0[k].min(x);
                        bins[b].1[k] = bins[b].1[k].max(x);
                    }
                }
                bins[b].2 += 1;
            }
            let mut right_cost = [0.0f32; BINS];
            let (mut rlo, mut rhi, mut rn) = ([f32::MAX; 3], [f32::MIN; 3], 0usize);
            for b in (1..BINS).rev() {
                for k in 0..3 {
                    rlo[k] = rlo[k].min(bins[b].0[k]);
                    rhi[k] = rhi[k].max(bins[b].1[k]);
                }
                rn += bins[b].2;
                right_cost[b] = area(rlo, rhi) * rn as f32;
            }
            let (mut llo, mut lhi, mut ln) = ([f32::MAX; 3], [f32::MIN; 3], 0usize);
            for b in 0..BINS - 1 {
                for k in 0..3 {
                    llo[k] = llo[k].min(bins[b].0[k]);
                    lhi[k] = lhi[k].max(bins[b].1[k]);
                }
                ln += bins[b].2;
                if ln == 0 || ln == end - start {
                    continue;
                }
                let cost = area(llo, lhi) * ln as f32 + right_cost[b + 1];
                if cost < best.0 {
                    best = (cost, axis, clo[axis] + ext * (b + 1) as f32 / BINS as f32);
                }
            }
        }
        let mid = if best.0 < f32::MAX {
            let (axis, at) = (best.1, best.2);
            let slice = &mut order[start..end];
            let mut l = 0usize;
            for k in 0..slice.len() {
                if cen[slice[k] as usize][axis] < at {
                    slice.swap(l, k);
                    l += 1;
                }
            }
            start + l
        } else {
            (start + end) / 2
        };
        let mid = if mid == start || mid == end { (start + end) / 2 } else { mid };
        Self::split(tris, cen, order, start, mid, nodes);
        let right = Self::split(tris, cen, order, mid, end, nodes);
        nodes[me].start = right as u32;
        nodes[me].count = 0;
        me
    }

    /// The nearest triangle hit by the ray, if any: children visited near
    /// first, subtrees beyond the best hit skipped.
    fn first_hit(&self, o: V3, d: V3) -> Option<usize> {
        let inv = [1.0 / d[0], 1.0 / d[1], 1.0 / d[2]];
        let mut best_t = f32::MAX;
        let mut best = None;
        let mut stack = [(0u32, 0.0f32); 64];
        let mut sp = 0usize;
        let root = self.nodes[0];
        let t_root = slab(root.lo, root.hi, o, inv, best_t)?;
        stack[0] = (0, t_root);
        sp += 1;
        while sp > 0 {
            sp -= 1;
            let (ni, t_in) = stack[sp];
            if t_in > best_t {
                continue;
            }
            let node = self.nodes[ni as usize];
            if node.count > 0 {
                for &ti in &self.order[node.start as usize..(node.start + node.count) as usize] {
                    if let Some(t) = ray_triangle(o, d, &self.tris[ti as usize])
                        && t < best_t
                    {
                        best_t = t;
                        best = Some(ti as usize);
                    }
                }
                continue;
            }
            let (l, r) = (ni + 1, node.start);
            let (nl, nr) = (self.nodes[l as usize], self.nodes[r as usize]);
            let tl = slab(nl.lo, nl.hi, o, inv, best_t);
            let tr = slab(nr.lo, nr.hi, o, inv, best_t);
            match (tl, tr) {
                (Some(a), Some(b)) if sp + 2 <= stack.len() => {
                    // Far first, so the near child pops next.
                    if a <= b {
                        stack[sp] = (r, b);
                        stack[sp + 1] = (l, a);
                    } else {
                        stack[sp] = (l, a);
                        stack[sp + 1] = (r, b);
                    }
                    sp += 2;
                }
                (Some(a), _) => {
                    stack[sp] = (l, a);
                    sp += 1;
                }
                (_, Some(b)) => {
                    stack[sp] = (r, b);
                    sp += 1;
                }
                _ => {}
            }
        }
        best
    }
}

/// Where the ray enters the box, if before `t_max`.
fn slab(lo: V3, hi: V3, o: V3, inv: V3, t_max: f32) -> Option<f32> {
    let mut t0 = 0.0f32;
    let mut t1 = t_max;
    for k in 0..3 {
        let a = (lo[k] - o[k]) * inv[k];
        let b = (hi[k] - o[k]) * inv[k];
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        t0 = t0.max(a);
        t1 = t1.min(b);
        if t0 > t1 {
            return None;
        }
    }
    Some(t0)
}

/// Möller–Trumbore, both faces.
fn ray_triangle(o: V3, d: V3, t: &[V3; 3]) -> Option<f32> {
    let e1 = sub(t[1], t[0]);
    let e2 = sub(t[2], t[0]);
    let p = cross(d, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = sub(o, t[0]);
    let u = dot(s, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = dot(d, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let tt = dot(e2, q) * inv;
    (tt > 1e-6).then_some(tt)
}

fn face_normal(t: &[V3; 3]) -> V3 {
    normalized(cross(sub(t[1], t[0]), sub(t[2], t[0])))
}

/// A grid over 3D points for radius queries.
#[derive(Debug)]
struct Grid3 {
    cell: f32,
    cells: HashMap<[i32; 3], Vec<u32>>,
}

impl Grid3 {
    fn new(points: &[V3], cell: f32) -> Self {
        let mut cells: HashMap<[i32; 3], Vec<u32>> = HashMap::new();
        for (i, p) in points.iter().enumerate() {
            cells.entry(Self::key(*p, cell)).or_default().push(i as u32);
        }
        Self { cell, cells }
    }
    fn key(p: V3, cell: f32) -> [i32; 3] {
        [(p[0] / cell).floor() as i32, (p[1] / cell).floor() as i32, (p[2] / cell).floor() as i32]
    }
    fn within(&self, points: &[V3], c: V3, r: f32, out: &mut Vec<u32>) {
        out.clear();
        let lo = Self::key(sub(c, [r; 3]), self.cell);
        let hi = Self::key(add(c, [r; 3]), self.cell);
        let r2 = r * r;
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    if let Some(v) = self.cells.get(&[x, y, z]) {
                        for &i in v {
                            let d = sub(points[i as usize], c);
                            if dot(d, d) < r2 {
                                out.push(i);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Bambu's `its_short_edge_collpase`: collapses short edges, in random
/// order and with a growing length limit, until `target` triangles are
/// left. Keeps the vertex whose normal disagrees most with its faces (the
/// one that defines the shape).
#[allow(clippy::too_many_lines)]
fn short_edge_collapse(verts: Vec<V3>, faces: Vec<[u32; 3]>, target: usize) -> (Vec<V3>, Vec<[u32; 3]>) {
    fn final_index(mapping: &mut [u32], i: u32) -> u32 {
        let mut idx = i;
        while mapping[idx as usize] != idx {
            idx = mapping[idx as usize];
        }
        let mut j = i;
        while mapping[j as usize] != j {
            let next = mapping[j as usize];
            mapping[j as usize] = idx;
            j = next;
        }
        idx
    }
    fn remove_face(removed: &mut [bool], neighbors: &mut [[i32; 3]], face: i32, other: i32) {
        if face < 0 {
            return;
        }
        let fi = face as usize;
        removed[fi] = true;
        let nb = neighbors[fi];
        let n_a = if nb[0] != other { nb[0] } else { nb[1] };
        let n_b = if nb[2] != other { nb[2] } else { nb[1] };
        // (Bambu tests "> 0", which skips face 0.)
        if n_a > 0 {
            for n in &mut neighbors[n_a as usize] {
                if *n == face {
                    *n = n_b;
                    break;
                }
            }
        }
        if n_b > 0 {
            for n in &mut neighbors[n_b as usize] {
                if *n == face {
                    *n = n_a;
                    break;
                }
            }
        }
    }
    if faces.len() <= target {
        return (verts, faces);
    }
    let nf = faces.len();
    let mut mapping: Vec<u32> = (0..verts.len() as u32).collect();
    // Neighbour across edge (i, i+1) of each face, -1 for none.
    let mut neighbors = vec![[-1i32; 3]; nf];
    {
        let mut edges: Vec<(u64, u32)> = Vec::with_capacity(nf * 3);
        for (fi, f) in faces.iter().enumerate() {
            for e in 0..3 {
                let (a, b) = (f[e], f[(e + 1) % 3]);
                let key = (u64::from(a.min(b)) << 32) | u64::from(a.max(b));
                edges.push((key, (fi * 3 + e) as u32));
            }
        }
        edges.par_sort_unstable();
        let mut k = 0;
        while k < edges.len() {
            let mut m = k + 1;
            while m < edges.len() && edges[m].0 == edges[k].0 {
                m += 1;
            }
            if m - k == 2 {
                let (a, b) = (edges[k].1 as usize, edges[k + 1].1 as usize);
                neighbors[a / 3][a % 3] = (b / 3) as i32;
                neighbors[b / 3][b % 3] = (a / 3) as i32;
            }
            k = m;
        }
    }
    // Lowest dot product of each vertex's (Nelson Max weighted, not
    // renormalised) normal with its faces' normals.
    let mut min_dot = vec![1.0f32; verts.len()];
    {
        let mut normals = vec![[0.0f32; 3]; verts.len()];
        let mut count = vec![0.0f32; verts.len()];
        let mut fnormals = Vec::with_capacity(nf);
        for f in &faces {
            let (v0, v1, v2) = (verts[f[0] as usize], verts[f[1] as usize], verts[f[2] as usize]);
            let n = normalized(cross(sub(v1, v0), sub(v2, v0)));
            fnormals.push(n);
            let (e0, e1, e2) = (norm(sub(v0, v1)), norm(sub(v1, v2)), norm(sub(v2, v0)));
            let coefs = [e0 * e2, e0 * e1, e1 * e2];
            for i in 0..3 {
                let vi = f[i] as usize;
                normals[vi] = add(normals[vi], mul(n, coefs[i]));
                count[vi] += coefs[i];
            }
        }
        for (n, c) in normals.iter_mut().zip(&count) {
            if *c > 0.0 {
                *n = mul(*n, 1.0 / *c);
            }
        }
        for (f, n) in faces.iter().zip(&fnormals) {
            for &vi in f {
                let vi = vi as usize;
                min_dot[vi] = min_dot[vi].min(dot(*n, normals[vi]));
            }
        }
    }
    let mut removed = vec![false; nf];
    let mut rng = Rng(27_644_437);
    let mut order: Vec<u32> = (0..nf as u32).collect();
    let mut ratio = 1.0f32;
    let mut edge_len = 0.2f32;
    let mut rounds = 0;
    while order.len() > target && rounds < 200 {
        rounds += 1;
        edge_len *= 1.0 + 1.0 - ratio;
        let max2 = edge_len * edge_len;
        for i in (1..order.len()).rev() {
            let j = (rng.next_f64() * (i + 1) as f64) as usize;
            order.swap(i, j.min(i));
        }
        let mut allowed = order.len() as i64 - target as i64;
        for &fi in &order {
            let fi = fi as usize;
            if removed[fi] {
                continue;
            }
            for e in 0..3 {
                let mut keep = final_index(&mut mapping, faces[fi][e]);
                let mut gone = final_index(&mut mapping, faces[fi][(e + 1) % 3]);
                let d = sub(verts[keep as usize], verts[gone as usize]);
                if dot(d, d) > max2 {
                    continue;
                }
                if min_dot[gone as usize] < min_dot[keep as usize] {
                    std::mem::swap(&mut keep, &mut gone);
                }
                mapping[gone as usize] = mapping[keep as usize];
                let other = neighbors[fi][e];
                remove_face(&mut removed, &mut neighbors, fi as i32, other);
                remove_face(&mut removed, &mut neighbors, other, fi as i32);
                allowed -= 2;
                break;
            }
            if allowed <= 0 {
                break;
            }
        }
        let prev = order.len();
        order.retain(|&f| !removed[f as usize]);
        ratio = (prev - order.len()) as f32 / prev as f32;
    }
    let mut remap: HashMap<u32, u32> = HashMap::new();
    let mut out_v = Vec::new();
    let mut out_f = Vec::with_capacity(order.len());
    for &fi in &order {
        let mut f = [0u32; 3];
        for i in 0..3 {
            f[i] = final_index(&mut mapping, faces[fi as usize][i]);
        }
        if f[0] == f[1] || f[1] == f[2] || f[2] == f[0] {
            continue;
        }
        for v in &mut f {
            let next = out_v.len() as u32;
            let id = *remap.entry(*v).or_insert_with(|| {
                out_v.push(verts[*v as usize]);
                next
            });
            *v = id;
        }
        out_f.push(f);
    }
    (out_v, out_f)
}

/// Mesh samples and how visible each is (`GlobalModelInfo`).
#[derive(Debug)]
pub(crate) struct Visibility {
    positions: Vec<V3>,
    normals: Vec<V3>,
    visibility: Vec<f32>,
    radius: f32,
    grid: Grid3,
}

/// A small deterministic generator (splitmix64), so seams are reproducible.
struct Rng(u64);
impl Rng {
    fn next_f64(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 11) as f64 / (1u64 << 53) as f64
    }
}

impl Visibility {
    /// The visibility "aligned" and "nearest" need; nothing for the others.
    pub(crate) fn for_setup(mesh: &IndexedMesh, setup: SeamPosition) -> Option<Self> {
        if matches!(setup, SeamPosition::Aligned | SeamPosition::Nearest) {
            Self::compute(mesh)
        } else {
            None
        }
    }

    fn compute(mesh: &IndexedMesh) -> Option<Self> {
        let v = mesh.vertices();
        let verts: Vec<V3> = v.iter().map(|p| [p[0], p[1], p[2]]).collect();
        let faces: Vec<[u32; 3]> = mesh
            .faces()
            .iter()
            .map(|f| f.vertices.map(|i| usize::from(i) as u32))
            .collect();
        let (verts, faces) = short_edge_collapse(verts, faces, FAST_DECIMATION_TARGET);
        let tris: Vec<[V3; 3]> = faces.iter().map(|f| f.map(|i| verts[i as usize])).collect();
        if tris.is_empty() {
            return None;
        }
        // Area-uniform samples (`sample_its_uniform_parallel`).
        let mut cum = Vec::with_capacity(tris.len());
        let mut total = 0.0f64;
        for t in &tris {
            total += 0.5 * f64::from(norm(cross(sub(t[1], t[0]), sub(t[2], t[0]))));
            cum.push(total);
        }
        if total <= 0.0 {
            return None;
        }
        let mut rng = Rng(27_644_437);
        let mut positions = Vec::with_capacity(RAYCASTING_SAMPLES);
        let mut normals = Vec::with_capacity(RAYCASTING_SAMPLES);
        for _ in 0..RAYCASTING_SAMPLES {
            let (r0, r1, r2) = (rng.next_f64(), rng.next_f64(), rng.next_f64());
            let target = r0 * total;
            let ti = cum.partition_point(|&a| a <= target).min(tris.len() - 1);
            let [a, b, c] = tris[ti];
            let sq_u = r1.sqrt() as f32;
            let w = r2 as f32;
            positions.push(add(add(mul(a, 1.0 - sq_u), mul(b, sq_u * (1.0 - w))), mul(c, w * sq_u)));
            normals.push(normalized(cross(sub(b, a), sub(c, b))));
        }
        // Search radius: with probability 0.9 more than 4 samples around.
        let density = RAYCASTING_SAMPLES as f32 / total as f32;
        let search_area = 4.0 / (-(0.9f32.ln()) * density);
        let radius = (search_area / std::f32::consts::PI).sqrt();

        // Hemisphere directions (`sample_hemisphere_uniform`).
        let step = 1.0 / SQR_RAYS_PER_SAMPLE as f32;
        let mut dirs = Vec::with_capacity(SQR_RAYS_PER_SAMPLE * SQR_RAYS_PER_SAMPLE);
        for xi in 0..SQR_RAYS_PER_SAMPLE {
            let sx = xi as f32 * step + step / 2.0;
            for yi in 0..SQR_RAYS_PER_SAMPLE {
                let sy = yi as f32 * step + step / 2.0;
                let t1 = 2.0 * std::f32::consts::PI * sx;
                let t2 = 2.0 * (sy - sy * sy).sqrt();
                dirs.push([t1.cos() * t2, t1.sin() * t2, (1.0 - 2.0 * sy).abs()]);
            }
        }
        let bvh = Bvh::build(tris);
        let decrease = 1.0 / dirs.len() as f32;
        let visibility: Vec<f32> = positions
            .par_iter()
            .zip(normals.par_iter())
            .map(|(&c, &n)| {
                // Frame with +Z along the normal.
                let z = n;
                let tx = if z[0].abs() > 0.99 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
                let y = normalized(cross(z, tx));
                let x = cross(y, z);
                let o = add(c, mul(n, 0.01));
                let mut vis = 1.0f32;
                for d in &dirs {
                    let dir = add(add(mul(x, d[0]), mul(y, d[1])), mul(z, d[2]));
                    if let Some(hit) = bvh.first_hit(o, dir)
                        && dot(face_normal(&bvh.tris[hit]), dir) <= 0.0
                    {
                        vis -= decrease;
                    }
                }
                vis
            })
            .collect();
        let grid = Grid3::new(&positions, radius.max(1e-3));
        Some(Self { positions, normals, visibility, radius, grid })
    }

    /// `calculate_point_visibility`.
    fn at(&self, p: V3, scratch: &mut Vec<u32>) -> f32 {
        self.grid.within(&self.positions, p, self.radius, scratch);
        if scratch.is_empty() {
            return 1.0;
        }
        let r = self.radius;
        let mut tw = 0.0f32;
        let mut tv = 0.0f32;
        for &i in scratch.iter() {
            let sp = self.positions[i as usize];
            let sn = self.normals[i as usize];
            let mut w = r - dot(sub(p, sp), sn).abs();
            w += r - norm(sub(p, sp));
            tv += w * self.visibility[i as usize];
            tw += w;
        }
        if tw.abs() < 1e-12 { 1.0 } else { tv / tw }
    }
}

// --- Candidates ----------------------------------------------------------

#[derive(Clone, Debug)]
struct Perimeter {
    start: usize,
    /// Exclusive.
    end: usize,
    seam_index: usize,
    flow_width: f32,
    finalized: bool,
    final_pos: V3,
}

#[derive(Clone, Debug)]
struct Candidate {
    pos: V3,
    perimeter: usize,
    visibility: f32,
    overhang: f32,
    local_ccw_angle: f32,
    extra_overhang: f32,
    overhang_degree: f32,
}

/// One layer's seam candidates, grouped by loop.
#[derive(Debug, Default)]
pub(crate) struct LayerSeams {
    perimeters: Vec<Perimeter>,
    points: Vec<Candidate>,
    grid: Grid2,
}

/// A 2D grid over a layer's candidates.
#[derive(Debug, Default)]
struct Grid2 {
    cell: f32,
    cells: HashMap<(i32, i32), Vec<u32>>,
}

impl Grid2 {
    fn build(points: &[Candidate], cell: f32) -> Self {
        let mut cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, c) in points.iter().enumerate() {
            cells.entry(Self::key(c.pos[0], c.pos[1], cell)).or_default().push(i as u32);
        }
        Self { cell, cells }
    }
    fn key(x: f32, y: f32, cell: f32) -> (i32, i32) {
        ((x / cell).floor() as i32, (y / cell).floor() as i32)
    }
    fn within(&self, points: &[Candidate], x: f32, y: f32, r: f32) -> Vec<usize> {
        let mut out = Vec::new();
        if self.cells.is_empty() {
            return out;
        }
        let (x0, y0) = Self::key(x - r, y - r, self.cell);
        let (x1, y1) = Self::key(x + r, y + r, self.cell);
        let r2 = r * r;
        for gx in x0..=x1 {
            for gy in y0..=y1 {
                if let Some(v) = self.cells.get(&(gx, gy)) {
                    for &i in v {
                        let p = points[i as usize].pos;
                        let (dx, dy) = (p[0] - x, p[1] - y);
                        if dx * dx + dy * dy < r2 {
                            out.push(i as usize);
                        }
                    }
                }
            }
        }
        out.sort_unstable();
        out
    }
    fn closest(&self, points: &[Candidate], x: f32, y: f32) -> Option<usize> {
        if points.is_empty() {
            return None;
        }
        let (cx, cy) = Self::key(x, y, self.cell);
        let mut best: Option<(f32, usize)> = None;
        let mut ring = 0i32;
        loop {
            for gx in cx - ring..=cx + ring {
                for gy in cy - ring..=cy + ring {
                    if (gx - cx).abs() != ring && (gy - cy).abs() != ring {
                        continue;
                    }
                    if let Some(v) = self.cells.get(&(gx, gy)) {
                        for &i in v {
                            let p = points[i as usize].pos;
                            let d = (p[0] - x).powi(2) + (p[1] - y).powi(2);
                            if best.is_none_or(|(bd, bi)| d < bd || (d == bd && (i as usize) < bi)) {
                                best = Some((d, i as usize));
                            }
                        }
                    }
                }
            }
            // Everything nearer than the next ring has been seen.
            if let Some((d, i)) = best
                && d.sqrt() <= ring as f32 * self.cell
            {
                return Some(i);
            }
            ring += 1;
            if ring > 100_000 {
                return best.map(|b| b.1);
            }
        }
    }
}

/// Turning angle at each vertex over arms of at least `min_arm` mm
/// (`calculate_polygon_angles_at_vertices`).
fn polygon_angles(poly: &[(f32, f32)], lengths: &[f32], min_arm: f32) -> Vec<f32> {
    let n = poly.len();
    let mut out = vec![0.0f32; n];
    if n == 1 {
        return out;
    }
    let mut idx_prev = 0usize;
    let mut idx_curr = 0usize;
    let mut idx_next = 0usize;
    let mut d_prev = 0.0f32;
    let mut d_next = 0.0f32;
    let mut guard = 0;
    while d_prev < min_arm && guard < 4 * n {
        idx_prev = (idx_prev + n - 1) % n;
        d_prev += lengths[idx_prev];
        guard += 1;
    }
    for _ in 0..n {
        let mut g = 0;
        while d_prev - lengths[idx_prev] > min_arm && g < 4 * n {
            d_prev -= lengths[idx_prev];
            idx_prev = (idx_prev + 1) % n;
            g += 1;
        }
        let mut g = 0;
        while d_next < min_arm && g < 4 * n {
            d_next += lengths[idx_next];
            idx_next = (idx_next + 1) % n;
            g += 1;
        }
        let (p0, p1, p2) = (poly[idx_prev], poly[idx_curr], poly[idx_next]);
        let v1 = (p1.0 - p0.0, p1.1 - p0.1);
        let v2 = (p2.0 - p1.0, p2.1 - p1.1);
        out[idx_curr] = (v1.0 * v2.1 - v1.1 * v2.0).atan2(v1.0 * v2.0 + v1.1 * v2.1);
        let cur = lengths[idx_curr];
        idx_curr += 1;
        d_prev += cur;
        d_next -= cur;
    }
    out
}

fn unscaled_f(p: Point) -> (f32, f32) {
    (nudl_geom::unscaled(p.x) as f32, nudl_geom::unscaled(p.y) as f32)
}

/// `process_perimeter_polygon` (no enforcers/blockers).
fn add_perimeter(path: &Path, z: f32, flow_width: f32, nozzle: f32, out: &mut LayerSeams) {
    if path.is_empty() {
        return;
    }
    let mut poly: Vec<(f32, f32)> = path.iter().map(|&p| unscaled_f(p)).collect();
    // Made counter-clockwise. (Bambu then reads `is_clockwise()` of the
    // turned polygon, which is always false: angles are those of the CCW
    // polygon, holes included.)
    if nudl_geom::area(path) < 0.0 {
        poly.reverse();
    }
    let n = poly.len();
    let mut lengths = Vec::with_capacity(n);
    for i in 0..n - 1 {
        lengths.push(((poly[i].0 - poly[i + 1].0).powi(2) + (poly[i].1 - poly[i + 1].1).powi(2)).sqrt());
    }
    lengths.push(((poly[0].0 - poly[n - 1].0).powi(2) + (poly[0].1 - poly[n - 1].1).powi(2)).sqrt().max(0.1));
    let angles = polygon_angles(&poly, &lengths, nozzle);
    let pi = out.perimeters.len();
    let start = out.points.len();
    let limit = flow_width * flow_width * 4.0;
    for i in 0..n {
        let pos = [poly[i].0, poly[i].1, z];
        out.points.push(Candidate {
            pos,
            perimeter: pi,
            visibility: 0.0,
            overhang: 0.0,
            local_ccw_angle: angles[i],
            extra_overhang: 0.0,
            overhang_degree: 0.0,
        });
        let next = poly[(i + 1) % n];
        let d = ((next.0 - poly[i].0).powi(2) + (next.1 - poly[i].1).powi(2)).sqrt();
        if d > limit {
            out.points.push(Candidate {
                pos: [(poly[i].0 + next.0) / 2.0, (poly[i].1 + next.1) / 2.0, z],
                perimeter: pi,
                visibility: 0.0,
                overhang: 0.0,
                local_ccw_angle: 0.0,
                extra_overhang: 0.0,
                overhang_degree: 0.0,
            });
        }
    }
    out.perimeters.push(Perimeter {
        start,
        end: out.points.len(),
        seam_index: start,
        flow_width,
        finalized: false,
        final_pos: [0.0; 3],
    });
}

/// Signed distance to a layer's outline: negative inside
/// (`PerimeterDistancer`).
struct Distancer {
    lines: Vec<((f64, f64), (f64, f64))>,
    cell: f64,
    cells: HashMap<(i32, i32), Vec<u32>>,
}

impl Distancer {
    fn new(outline: &[Path]) -> Self {
        let mut lines = Vec::new();
        for ring in outline {
            let n = ring.len();
            for i in 0..n {
                let a = ring[i];
                let b = ring[(i + 1) % n];
                lines.push((
                    (nudl_geom::unscaled(a.x), nudl_geom::unscaled(a.y)),
                    (nudl_geom::unscaled(b.x), nudl_geom::unscaled(b.y)),
                ));
            }
        }
        let cell = 2.0;
        let mut cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, (a, b)) in lines.iter().enumerate() {
            let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
            let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
            for gx in (x0 / cell).floor() as i32..=(x1 / cell).floor() as i32 {
                for gy in (y0 / cell).floor() as i32..=(y1 / cell).floor() as i32 {
                    cells.entry((gx, gy)).or_default().push(i as u32);
                }
            }
        }
        Self { lines, cell, cells }
    }

    fn distance(&self, x: f64, y: f64) -> f32 {
        if self.lines.is_empty() {
            return f32::MAX;
        }
        let (cx, cy) = ((x / self.cell).floor() as i32, (y / self.cell).floor() as i32);
        let mut best = (f64::MAX, 0usize);
        let mut ring = 0i32;
        loop {
            for gx in cx - ring..=cx + ring {
                for gy in cy - ring..=cy + ring {
                    if (gx - cx).abs() != ring && (gy - cy).abs() != ring {
                        continue;
                    }
                    if let Some(v) = self.cells.get(&(gx, gy)) {
                        for &i in v {
                            let d = seg_dist2((x, y), self.lines[i as usize]);
                            if d < best.0 || (d == best.0 && (i as usize) < best.1) {
                                best = (d, i as usize);
                            }
                        }
                    }
                }
            }
            if best.0 < f64::MAX && best.0.sqrt() <= f64::from(ring) * self.cell {
                break;
            }
            ring += 1;
            if ring > 4096 {
                break;
            }
        }
        if best.0 == f64::MAX {
            return f32::MAX;
        }
        let mut d = best.0.sqrt();
        let (a, b) = self.lines[best.1];
        let v1 = (b.0 - a.0, b.1 - a.1);
        let v2 = (x - a.0, y - a.1);
        if v1.0 * v2.1 - v1.1 * v2.0 > 0.0 {
            d = -d;
        }
        d as f32
    }
}

fn seg_dist2(p: (f64, f64), (a, b): ((f64, f64), (f64, f64))) -> f64 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let l2 = vx * vx + vy * vy;
    let t = if l2 > 0.0 { (((p.0 - a.0) * vx + (p.1 - a.1) * vy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let (qx, qy) = (a.0 + vx * t, a.1 + vy * t);
    (p.0 - qx).powi(2) + (p.1 - qy).powi(2)
}

// --- Comparator ----------------------------------------------------------

#[derive(Clone, Copy)]
struct Comparator {
    setup: SeamPosition,
    angle_importance: f32,
}

impl Comparator {
    fn new(setup: SeamPosition) -> Self {
        Self {
            setup,
            angle_importance: if setup == SeamPosition::Nearest {
                ANGLE_IMPORTANCE_NEAREST
            } else {
                ANGLE_IMPORTANCE_ALIGNED
            },
        }
    }

    fn penalty(&self, a: &Candidate) -> f32 {
        let around = if a.extra_overhang < OVERHANG_FILTER { 0.0 } else { a.extra_overhang };
        a.overhang + a.visibility + self.angle_importance * angle_penalty(a.local_ccw_angle) + around
    }

    /// `is_first_better`.
    fn first_better(&self, a: &Candidate, b: &Candidate, preferred: (f32, f32)) -> bool {
        if a.overhang > 0.0 || b.overhang > 0.0 {
            return a.overhang < b.overhang;
        }
        if self.setup == SeamPosition::Rear && a.pos[1] != b.pos[1] {
            return a.pos[1] > b.pos[1];
        }
        let (mut da, mut db) = (0.0, 0.0);
        if self.setup == SeamPosition::Nearest {
            da = 1.0 - gauss(((a.pos[0] - preferred.0).powi(2) + (a.pos[1] - preferred.1).powi(2)).sqrt(), 0.0, 1.0, 0.005);
            db = 1.0 - gauss(((b.pos[0] - preferred.0).powi(2) + (b.pos[1] - preferred.1).powi(2)).sqrt(), 0.0, 1.0, 0.005);
        }
        self.penalty(a) + da < self.penalty(b) + db
    }

    /// A total-order key with the same ranking as `first_better` without a
    /// preferred location (for the stable sort before alignment).
    fn key(&self, a: &Candidate) -> (f32, f32) {
        if self.setup == SeamPosition::Rear {
            (a.overhang, -a.pos[1] + self.penalty(a) * 1e-6)
        } else {
            (a.overhang, self.penalty(a))
        }
    }

    /// `is_first_not_much_worse`.
    fn not_much_worse(&self, a: &Candidate, b: &Candidate, a_flow: f32) -> bool {
        if (a.overhang > 0.0 || b.overhang > 0.0) && (a.overhang - b.overhang).abs() > 0.1 * a_flow {
            return a.overhang < b.overhang;
        }
        if self.setup == SeamPosition::Random {
            return true;
        }
        if self.setup == SeamPosition::Rear {
            return a.pos[1] + SEAM_ALIGN_SCORE_TOLERANCE * 5.0 > b.pos[1];
        }
        let (pa, pb) = (self.penalty(a), self.penalty(b));
        pa <= pb || pa - pb < SEAM_ALIGN_SCORE_TOLERANCE
    }
}

// --- Placement -----------------------------------------------------------

/// What the seam placer needs about one layer.
pub(crate) struct LayerInput<'a> {
    /// The loops that carry seam candidates: outer walls (all walls for
    /// "random").
    pub(crate) loops: Vec<&'a Path>,
    /// Where the mesh was cut, mm.
    pub(crate) slice_z: f64,
    pub(crate) height: f64,
    /// The outer wall's line width on this layer, mm.
    pub(crate) flow_width: f64,
}

/// The seams of a whole object.
#[derive(Debug)]
pub(crate) struct Seams {
    setup: SeamPosition,
    layers: Vec<LayerSeams>,
}

/// Places the seams of every layer (`SeamPlacer::init`). `outlines[i]` is
/// layer i's outline (contours counter-clockwise, holes clockwise).
pub(crate) fn place(
    visibility: Option<&Visibility>,
    inputs: &[LayerInput<'_>],
    outlines: &[Vec<Path>],
    setup: SeamPosition,
    nozzle: f64,
    away_from_overhangs: bool,
) -> Seams {
    let comparator = Comparator::new(setup);
    let mut layers: Vec<LayerSeams> = inputs
        .par_iter()
        .enumerate()
        .map(|(li, input)| {
            let fw = input.flow_width as f32;
            let mut ls = LayerSeams::default();
            for lp in &input.loops {
                add_perimeter(lp, input.slice_z as f32, fw, nozzle as f32, &mut ls);
            }
            // Visibility.
            if let Some(vis) = visibility {
                let mut scratch = Vec::new();
                for c in &mut ls.points {
                    c.visibility = vis.at(c.pos, &mut scratch);
                }
            }
            // Overhangs over the layer below.
            if li > 0 && li - 1 < outlines.len() {
                let below = Distancer::new(&outlines[li - 1]);
                let tan = OVERHANG_ANGLE_THRESHOLD.tan();
                for i in 0..ls.points.len() {
                    let (x, y) = (ls.points[i].pos[0], ls.points[i].pos[1]);
                    let pw = ls.perimeters[ls.points[i].perimeter].flow_width;
                    let d = below.distance(f64::from(x), f64::from(y));
                    let c = &mut ls.points[i];
                    c.overhang = (d + 0.6 * pw - tan * input.height as f32).max(0.0);
                    c.overhang_degree = ((d + 0.6 * pw) / pw).max(0.0);
                    if away_from_overhangs && c.overhang_degree > 0.0 {
                        spread_overhang(&mut ls, i);
                    }
                }
            }
            // Each loop's best candidate.
            if setup != SeamPosition::Nearest {
                for pi in 0..ls.perimeters.len() {
                    if setup == SeamPosition::Random {
                        pick_random(&mut ls, pi, &comparator);
                    } else {
                        let p = &ls.perimeters[pi];
                        let mut best = p.start;
                        for i in p.start..p.end {
                            if comparator.first_better(&ls.points[i], &ls.points[best], (0.0, 0.0)) {
                                best = i;
                            }
                        }
                        ls.perimeters[pi].seam_index = best;
                    }
                }
            }
            ls.grid = Grid2::build(&ls.points, (4.0 * fw).max(0.5));
            ls
        })
        .collect();
    if matches!(setup, SeamPosition::Aligned | SeamPosition::Rear) {
        align(&mut layers, inputs, &comparator);
    }
    Seams { setup, layers }
}

/// `seam_placement_away_from_overhangs`: an overhanging point also weighs
/// on the points up to 1 mm around it, fading.
fn spread_overhang(ls: &mut LayerSeams, i: usize) {
    let p = &ls.perimeters[ls.points[i].perimeter];
    let (start, end) = (p.start, p.end);
    if end - start <= 1 {
        return;
    }
    let degree = ls.points[i].overhang_degree;
    ls.points[i].extra_overhang = degree * gauss(0.0, 0.0, 1.0, 10.0);
    for dir in [false, true] {
        let mut dist = 0.0f32;
        let mut idx = i;
        loop {
            let prev = idx;
            idx = if dir {
                if idx == end - 1 { start } else { idx + 1 }
            } else if idx == start {
                end - 1
            } else {
                idx - 1
            };
            if idx == i {
                break;
            }
            let (a, b) = (ls.points[idx].pos, ls.points[prev].pos);
            dist += ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
            if dist > LENS_LIMIT {
                break;
            }
            let v = degree * gauss(dist, 0.0, 1.0, 10.0);
            if ls.points[idx].extra_overhang > v {
                continue;
            }
            ls.points[idx].extra_overhang = v;
        }
    }
}

/// `pick_random_seam_point`: uniform along the loop's length among the
/// points as good as the best.
fn pick_random(ls: &mut LayerSeams, pi: usize, comparator: &Comparator) {
    let (start, end, fw) = {
        let p = &ls.perimeters[pi];
        (p.start, p.end, p.flow_width)
    };
    let mut example = start;
    let seed = ls.points[example].pos;
    let mut rand = ((seed[0] * 12.9898 + seed[1] * 78.233 + seed[2] * 133.3333).sin() * 43_758.547).abs();
    rand -= rand.trunc();
    let mut viables: Vec<(usize, f32, V3)> = Vec::new();
    let edge = |ls: &LayerSeams, i: usize| {
        let next = if i == end - 1 { start } else { i + 1 };
        sub(ls.points[next].pos, ls.points[i].pos)
    };
    for i in start..end {
        let (a, b) = (&ls.points[i], &ls.points[example]);
        let similar = comparator.not_much_worse(a, b, fw) && comparator.not_much_worse(b, a, fw);
        if similar {
            let e = edge(ls, i);
            viables.push((i, norm(e), e));
        } else if comparator.not_much_worse(b, a, fw) {
            // Worse than the example.
        } else {
            example = i;
            viables.clear();
            let e = edge(ls, i);
            viables.push((i, norm(e), e));
        }
    }
    let sum: f32 = viables.iter().map(|v| v.1).sum();
    let mut picked = sum * rand;
    let mut k = 0;
    while k + 1 < viables.len() && picked - viables[k].1 > 0.0 {
        picked -= viables[k].1;
        k += 1;
    }
    let (idx, _, e) = viables[k];
    let p = &mut ls.perimeters[pi];
    p.seam_index = idx;
    p.final_pos = add(ls.points[idx].pos, mul(normalized(e), picked));
    p.finalized = true;
}

/// `find_next_seam_in_layer`.
fn next_in_layer(
    layers: &[LayerSeams],
    pos: V3,
    li: usize,
    max_distance: f32,
    comparator: &Comparator,
) -> Option<(usize, usize)> {
    let layer = &layers[li];
    let near = layer.grid.within(&layer.points, pos[0], pos[1], max_distance);
    if near.is_empty() {
        return None;
    }
    let pts = &layer.points;
    let fin = |i: usize| layer.perimeters[pts[i].perimeter].finalized;
    let mut best = near[0];
    let mut nearest = near[0];
    let d2 = |i: usize| {
        let p = pts[i].pos;
        (p[0] - pos[0]).powi(2) + (p[1] - pos[1]).powi(2)
    };
    for &i in &near {
        if fin(i) {
            continue;
        }
        if comparator.first_better(&pts[i], &pts[best], (pos[0], pos[1])) || fin(best) {
            best = i;
        }
        if d2(i) < d2(nearest) || fin(nearest) {
            nearest = i;
        }
    }
    if fin(nearest) {
        return None;
    }
    let per = &layer.perimeters[pts[nearest].perimeter];
    let seam = &pts[per.seam_index];
    if comparator.not_much_worse(&pts[nearest], seam, per.flow_width) {
        return Some((li, nearest));
    }
    if comparator.not_much_worse(&pts[best], seam, layer.perimeters[pts[best].perimeter].flow_width) {
        return Some((li, best));
    }
    None
}

/// `find_seam_string`.
fn seam_string(layers: &[LayerSeams], inputs: &[LayerInput<'_>], start: (usize, usize), comparator: &Comparator) -> Vec<(usize, usize)> {
    let li = start.0 as i64;
    let mut next = li + 1;
    let mut step = 1i64;
    let mut prev = start;
    let mut out = vec![start];
    let max_distance = {
        let c = &layers[start.0].points[start.1];
        SEAM_ALIGN_TOLERABLE_DIST_FACTOR * layers[start.0].perimeters[c.perimeter].flow_width
    };
    while next >= 0 {
        if next >= layers.len() as i64 {
            step = -1;
            prev = start;
            next = li - 1;
            if next < 0 {
                break;
            }
        }
        let mut pos = layers[prev.0].points[prev.1].pos;
        pos[2] = inputs[next as usize].slice_z as f32;
        if let Some(found) = next_in_layer(layers, pos, next as usize, max_distance, comparator) {
            out.push(found);
            prev = found;
        } else if step == 1 {
            step = -1;
            prev = start;
            next = li - 1;
            if next < 0 {
                break;
            }
            continue;
        } else {
            break;
        }
        next += step;
    }
    out
}

/// `align_seam_points`.
fn align(layers: &mut [LayerSeams], inputs: &[LayerInput<'_>], comparator: &Comparator) {
    let mut seams: Vec<(usize, usize)> = Vec::new();
    for (li, l) in layers.iter().enumerate() {
        for p in &l.perimeters {
            seams.push((li, p.seam_index));
        }
    }
    seams.sort_by(|a, b| {
        let ka = comparator.key(&layers[a.0].points[a.1]);
        let kb = comparator.key(&layers[b.0].points[b.1]);
        ka.0.total_cmp(&kb.0).then(ka.1.total_cmp(&kb.1))
    });
    let mut gi = 0usize;
    while gi < seams.len() {
        let (li, si) = seams[gi];
        gi += 1;
        let per = layers[li].points[si].perimeter;
        if layers[li].perimeters[per].finalized {
            continue;
        }
        let mut string = seam_string(layers, inputs, (li, si), comparator);
        let step = 1 + string.len() / 20;
        let mut alt = 0;
        while alt < string.len() {
            let (sl, sp) = string[alt];
            let seam_idx = layers[sl].perimeters[layers[sl].points[sp].perimeter].seam_index;
            let other = seam_string(layers, inputs, (sl, seam_idx), comparator);
            if other.len() > string.len() {
                string = other;
            }
            alt += step;
        }
        if string.len() < SEAM_ALIGN_MINIMUM_STRING_SEAMS {
            continue;
        }
        string.sort_by_key(|s| s.0);
        // Repeat for the current seam: an alternative string may have
        // skipped it.
        gi -= 1;

        let angle_3d = |a: V3, b: V3| {
            let c = dot(normalized(a), normalized(b)).clamp(-1.0, 1.0);
            c.acos().abs()
        };
        let mut obs: Vec<(f32, f32)> = Vec::with_capacity(string.len());
        let mut at: Vec<f32> = Vec::with_capacity(string.len());
        let mut weights: Vec<f32> = Vec::with_capacity(string.len());
        let mut total = 0.0f32;
        let mut last = layers[string[0].0].points[string[0].1].pos;
        for k in 0..string.len() {
            let cur = &layers[string[k].0].points[string[k].1];
            let mut layer_angle = 0.0;
            if k > 0 && k + 1 < string.len() {
                let pp = layers[string[k - 1].0].points[string[k - 1].1].pos;
                let np = layers[string[k + 1].0].points[string[k + 1].1].pos;
                layer_angle = angle_3d(sub(cur.pos, pp), sub(np, cur.pos));
            }
            obs.push((cur.pos[0], cur.pos[1]));
            at.push(cur.pos[2]);
            weights.push(1.0 / (0.1 + angle_penalty(cur.local_ccw_angle)));
            let sign = if layer_angle > 2.0 * cur.local_ccw_angle.abs() { -0.8 } else { 1.0 };
            total += sign * norm(sub(last, cur.pos));
            last = cur.pos;
        }
        let segments = ((total.max(0.0) / SEAM_ALIGN_MM_PER_SEGMENT) as usize).max(1);
        let curve = fit_cubic_bspline(&obs, &at, &weights, segments);
        for &(sl, sp) in &string {
            let c = &layers[sl].points[sp];
            let t = (c.local_ccw_angle.abs() / SHARP_ANGLE_SNAPPING).powi(3).min(1.0);
            let fitted = curve.value(c.pos[2]);
            let fin = [
                t * c.pos[0] + (1.0 - t) * fitted.0,
                t * c.pos[1] + (1.0 - t) * fitted.1,
                c.pos[2],
            ];
            let per = c.perimeter;
            let p = &mut layers[sl].perimeters[per];
            p.seam_index = sp;
            p.final_pos = fin;
            p.finalized = true;
        }
    }
}

/// A cubic B-spline fitted by weighted least squares (`fit_cubic_bspline`
/// of Geometry/Curves.hpp, no extra end freedom).
struct Curve {
    coeffs: Vec<(f64, f64)>,
    start: f64,
    segment: f64,
}

fn bspline_kernel(x: f64) -> f64 {
    let x = x.abs();
    if x >= 2.0 {
        return 0.0;
    }
    if x <= 1.0 {
        let x2 = x * x;
        return 4.0 / 6.0 - x2 + 0.5 * x2 * x;
    }
    let y = x - 1.0;
    let y2 = y * y;
    1.0 / 6.0 - 0.5 * y + 0.5 * y2 - y2 * y / 6.0
}

impl Curve {
    fn affected(&self, x: f64, params: usize) -> impl Iterator<Item = (usize, f64)> + '_ {
        let middle = ((x - self.start) / self.segment).floor() as i64;
        let first = middle - 1;
        (first..first + 4).map(move |si| {
            let seg_start = self.start + si as f64 * self.segment;
            let w = bspline_kernel((seg_start - x) / self.segment);
            (si.clamp(0, params as i64 - 1) as usize, w)
        })
    }

    fn value(&self, x: f32) -> (f32, f32) {
        let mut r = (0.0, 0.0);
        for (pi, w) in self.affected(f64::from(x), self.coeffs.len()) {
            r.0 += w * self.coeffs[pi].0;
            r.1 += w * self.coeffs[pi].1;
        }
        (r.0 as f32, r.1 as f32)
    }
}

fn fit_cubic_bspline(obs: &[(f32, f32)], at: &[f32], weights: &[f32], segments: usize) -> Curve {
    let start = f64::from(at[0]);
    let valid = f64::from(at[at.len() - 1]) - start;
    let segment = if valid > 0.0 { valid / segments as f64 } else { 1.0 };
    let params = segments + 1;
    let mut curve = Curve { coeffs: vec![(0.0, 0.0); params], start, segment };
    // Normal equations of the weighted problem: (TᵀT) c = Tᵀ y.
    let mut ata = vec![0.0f64; params * params];
    let mut aty = vec![(0.0f64, 0.0f64); params];
    for i in 0..obs.len() {
        let sw = f64::from(weights[i]).sqrt();
        let mut row = vec![0.0f64; params];
        for (pi, w) in curve.affected(f64::from(at[i]), params) {
            row[pi] += w * sw;
        }
        let y = (f64::from(obs[i].0) * sw, f64::from(obs[i].1) * sw);
        for a in 0..params {
            if row[a] == 0.0 {
                continue;
            }
            aty[a].0 += row[a] * y.0;
            aty[a].1 += row[a] * y.1;
            for b in 0..params {
                ata[a * params + b] += row[a] * row[b];
            }
        }
    }
    // A tiny ridge keeps parameters without observations at bay (QR's
    // least-squares solution leaves them free; they never matter).
    for a in 0..params {
        ata[a * params + a] += 1e-9;
    }
    if let Some(sol) = solve(&mut ata, &mut aty, params) {
        curve.coeffs = sol;
    }
    curve
}

/// Gaussian elimination with partial pivoting.
fn solve(a: &mut [f64], b: &mut [(f64, f64)], n: usize) -> Option<Vec<(f64, f64)>> {
    for col in 0..n {
        let piv = (col..n).max_by(|&i, &j| a[i * n + col].abs().total_cmp(&a[j * n + col].abs()))?;
        if a[piv * n + col].abs() < 1e-15 {
            return None;
        }
        if piv != col {
            for k in 0..n {
                a.swap(piv * n + k, col * n + k);
            }
            b.swap(piv, col);
        }
        let d = a[col * n + col];
        for r in col + 1..n {
            let f = a[r * n + col] / d;
            if f == 0.0 {
                continue;
            }
            for k in col..n {
                a[r * n + k] -= f * a[col * n + k];
            }
            b[r].0 -= f * b[col].0;
            b[r].1 -= f * b[col].1;
        }
    }
    let mut x = vec![(0.0, 0.0); n];
    for r in (0..n).rev() {
        let mut s = b[r];
        for k in r + 1..n {
            s.0 -= a[r * n + k] * x[k].0;
            s.1 -= a[r * n + k] * x[k].1;
        }
        x[r] = (s.0 / a[r * n + r], s.1 / a[r * n + r]);
    }
    Some(x)
}

impl Seams {
    /// Whether loops pick their seam from the nozzle's position.
    pub(crate) fn nearest(&self) -> bool {
        self.setup == SeamPosition::Nearest
    }

    /// `loop_` rotated to start at its seam (`place_seam`), inserting the
    /// seam point when it is not a vertex. `inner` is an inner wall;
    /// `last_pos` matters for "nearest" only.
    pub(crate) fn place_loop(&self, li: usize, loop_: &Path, inner: bool, last_pos: Point) -> Path {
        let Some(layer) = self.layers.get(li) else {
            return loop_.clone();
        };
        if loop_.len() < 3 || layer.points.is_empty() {
            return loop_.clone();
        }
        let (fx, fy) = unscaled_f(loop_[0]);
        let Some(closest) = layer.grid.closest(&layer.points, fx, fy) else {
            return loop_.clone();
        };
        let per = &layer.perimeters[layer.points[closest].perimeter];
        let (seam_pos, seam_index) = if per.finalized {
            (per.final_pos, per.seam_index)
        } else if self.setup == SeamPosition::Nearest {
            let comparator = Comparator::new(SeamPosition::Nearest);
            let lp = unscaled_f(last_pos);
            let mut best = per.start;
            for i in per.start..per.end {
                if comparator.first_better(&layer.points[i], &layer.points[best], lp) {
                    best = i;
                }
            }
            (layer.points[best].pos, best)
        } else {
            (layer.points[per.seam_index].pos, per.seam_index)
        };
        let mut seam = (seam_pos[0], seam_pos[1]);
        let cand = &layer.points[seam_index];
        let d2 = (seam_pos[0] - cand.pos[0]).powi(2) + (seam_pos[1] - cand.pos[1]).powi(2);
        if matches!(self.setup, SeamPosition::Nearest | SeamPosition::Aligned)
            && inner
            && d2 < 4.0
            && cand.local_ccw_angle < -1e-6
        {
            // An inner wall under a seam in a concave corner: into the
            // corner, not onto the nearest edge.
            let cp = &layer.perimeters[cand.perimeter];
            let prev = if seam_index == cp.start { cp.end - 1 } else { seam_index - 1 };
            let next = if seam_index == cp.end - 1 { cp.start } else { seam_index + 1 };
            let to2 = |a: V3, b: V3| {
                let v = (a[0] - b[0], a[1] - b[1]);
                let n = (v.0 * v.0 + v.1 * v.1).sqrt();
                if n > 0.0 { (v.0 / n, v.1 / n) } else { (0.0, 0.0) }
            };
            let a = to2(cand.pos, layer.points[prev].pos);
            let b = to2(cand.pos, layer.points[next].pos);
            let mid = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
            let sp = Point::new(nudl_geom::scaled(f64::from(seam.0)), nudl_geom::scaled(f64::from(seam.1)));
            let (foot, _) = closest_on_loop(loop_, sp);
            let depth = (nudl_geom::dist(sp, foot) / nudl_geom::SCALE) as f32;
            let angle_factor = (-cand.local_ccw_angle / 2.0).cos();
            let k = std::f32::consts::SQRT_2 * depth / angle_factor;
            seam = (cand.pos[0] + k * mid.0, cand.pos[1] + k * mid.1);
        }
        let sp = Point::new(nudl_geom::scaled(f64::from(seam.0)), nudl_geom::scaled(f64::from(seam.1)));
        split_loop_at(loop_, sp)
    }
}

/// The point of `loop_` nearest to `p`, and the index of the segment it
/// lies on (from vertex i to i+1).
fn closest_on_loop(loop_: &Path, p: Point) -> (Point, usize) {
    let n = loop_.len();
    let mut best = (f64::MAX, loop_[0], 0usize);
    for i in 0..n {
        let a = loop_[i];
        let b = loop_[(i + 1) % n];
        let (vx, vy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
        let l2 = vx * vx + vy * vy;
        let t = if l2 > 0.0 {
            ((((p.x - a.x) as f64) * vx + ((p.y - a.y) as f64) * vy) / l2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let q = Point::new(a.x + (vx * t).round() as i64, a.y + (vy * t).round() as i64);
        let d = nudl_geom::dist(p, q);
        if d < best.0 {
            best = (d, q, i);
        }
    }
    (best.1, best.2)
}

/// `split_at_vertex` within 1.5 µm, else `split_at` the nearest point.
fn split_loop_at(loop_: &Path, p: Point) -> Path {
    let tol = nudl_geom::scaled(0.0015) as f64;
    if let Some(i) = loop_.iter().position(|&v| nudl_geom::dist(v, p) <= tol) {
        let mut out = loop_.clone();
        out.rotate_left(i);
        return out;
    }
    let (q, seg) = closest_on_loop(loop_, p);
    let n = loop_.len();
    let mut out = Vec::with_capacity(n + 1);
    out.push(q);
    for k in 1..=n {
        let v = loop_[(seg + k) % n];
        if v != q {
            out.push(v);
        }
    }
    // The foot may coincide with the segment's start: drop the duplicate.
    if out.len() > 1 && out[out.len() - 1] == q {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    #[test]
    fn bspline_fit_follows_a_line() {
        let at: Vec<f32> = (0..20).map(|i| i as f32 * 0.2).collect();
        let obs: Vec<(f32, f32)> = at.iter().map(|&z| (1.0 + z, 2.0 - 0.5 * z)).collect();
        let w = vec![1.0; 20];
        let c = fit_cubic_bspline(&obs, &at, &w, 2);
        // Without extra freedom at the ends (as Bambu fits it), the ends
        // bend a little; the middle follows the line.
        for (&z, &(x, y)) in at.iter().zip(&obs).skip(8).take(4) {
            let (fx, fy) = c.value(z);
            assert!((fx - x).abs() < 0.05 && (fy - y).abs() < 0.05, "{z}: {fx},{fy} vs {x},{y}");
        }
    }

    #[test]
    fn concave_corners_cost_less() {
        assert!(angle_penalty(-1.0) < angle_penalty(1.0));
        assert!(angle_penalty(0.0) > angle_penalty(-1.5));
    }

    #[test]
    fn split_inserts_the_foot() {
        let sq = vec![point_mm(0.0, 0.0), point_mm(10.0, 0.0), point_mm(10.0, 10.0), point_mm(0.0, 10.0)];
        let p = split_loop_at(&sq, point_mm(5.0, 10.2));
        assert_eq!(p[0], point_mm(5.0, 10.0));
        assert_eq!(p.len(), 5);
        assert_eq!(p[1], point_mm(0.0, 10.0));
        let q = split_loop_at(&sq, point_mm(10.0, 10.0));
        assert_eq!(q[0], point_mm(10.0, 10.0));
        assert_eq!(q.len(), 4);
    }

    #[test]
    fn rear_seams_of_a_box_line_up_at_the_back() {
        let sq: Path = vec![point_mm(0.0, 0.0), point_mm(10.0, 0.0), point_mm(10.0, 10.0), point_mm(0.0, 10.0)];
        let loops: Vec<Path> = (0..10).map(|_| sq.clone()).collect();
        let inputs: Vec<LayerInput<'_>> = loops
            .iter()
            .enumerate()
            .map(|(i, l)| LayerInput { loops: vec![l], slice_z: 0.1 + 0.2 * i as f64, height: 0.2, flow_width: 0.42 })
            .collect();
        let outlines: Vec<Vec<Path>> = (0..10).map(|_| vec![sq.clone()]).collect();
        let s = place(None, &inputs, &outlines, SeamPosition::Rear, 0.4, false);
        for li in 0..10 {
            let p = s.place_loop(li, &sq, false, Point::new(0, 0));
            assert!(nudl_geom::unscaled(p[0].y) > 9.99, "layer {li}: {:?}", p[0]);
        }
    }
}
