//! Auto-orientation, ported from Bambu Studio's `libslic3r/Orient.cpp`
//! (`AutoOrienter`, v02.07.01.62) with the parameters its Orient button uses
//! (`OrientParamsArea`, `min_volume = false`, "minimise support area").
//!
//! Candidate "down" directions: the 10 normals with the most face area, the
//! 14 of the convex hull, and 18 fixed ones (the axes and the 45° between
//! them). Each is scored by Bambu's `target_function`: overhang area (faces
//! pointing down past the support threshold angle) over a stability term
//! (bottom area in the first layer, its contour, the hull's bottom).

use std::collections::HashMap;

use rayon::prelude::*;

use crate::hull::convex_hull;
use crate::vec3::{V3, cross, dot, norm, sub};

/// Bambu's `OrientParamsArea`.
mod p {
    pub(super) const RELATIVE_F: f64 = 20.0;
    pub(super) const CONTOUR_F: f64 = 0.5;
    pub(super) const BOTTOM_F: f64 = 2.5;
    pub(super) const BOTTOM_HULL_F: f64 = 0.1;
    pub(super) const TAR_C: f64 = 0.1;
    pub(super) const TAR_D: f64 = 1.0;
    pub(super) const FIRST_LAY_H: f64 = 0.2;
    pub(super) const LAF_MAX: f64 = 0.999;
    pub(super) const LAF_MIN: f64 = 0.97;
    pub(super) const TAR_LAF: f64 = 0.001;
    pub(super) const BOTTOM_MIN: f64 = 0.1;
    /// libslic3r's `EPSILON`.
    pub(super) const EPSILON: f64 = 1e-4;
}

/// Bambu's `add_supplements`: the fixed candidates.
const SUPPLEMENTS: [V3; 18] = {
    const H: f64 = std::f64::consts::FRAC_1_SQRT_2;
    [
        [0.0, 0.0, -1.0],
        [H, 0.0, -H],
        [0.0, H, -H],
        [-H, 0.0, -H],
        [0.0, -H, -H],
        [1.0, 0.0, 0.0],
        [H, H, 0.0],
        [0.0, 1.0, 0.0],
        [-H, H, 0.0],
        [-1.0, 0.0, 0.0],
        [-H, -H, 0.0],
        [0.0, -1.0, 0.0],
        [H, -H, 0.0],
        [H, 0.0, H],
        [0.0, H, H],
        [-H, 0.0, H],
        [0.0, -H, H],
        [0.0, 0.0, 1.0],
    ]
};

struct Face {
    corners: [V3; 3],
    normal: V3,
    area: f64,
}

fn faces_of(points: &[V3], tris: &[[u32; 3]]) -> Vec<Face> {
    tris.par_iter()
        .map(|t| {
            let c = t.map(|i| points.get(i as usize).copied().unwrap_or([0.0; 3]));
            let n = cross(sub(c[1], c[0]), sub(c[2], c[0]));
            let len = norm(n);
            let normal = if len > 0.0 { n.map(|x| x / len) } else { [0.0; 3] };
            Face {
                corners: c,
                normal,
                area: len / 2.0,
            }
        })
        .collect()
}

fn quantize(n: V3) -> [i64; 3] {
    n.map(|x| (x * 1000.0).floor() as i64)
}

/// Bambu's `area_cumulation_accurate`: the `count` normals (quantized to
/// 1/1000) with the most area, each as the largest face's exact normal.
fn top_normals(faces: &[Face], count: usize) -> Vec<V3> {
    // total area, largest face area, its normal
    let mut acc: HashMap<[i64; 3], (f64, f64, V3)> = HashMap::new();
    for f in faces {
        let e = acc.entry(quantize(f.normal)).or_insert((0.0, 0.0, [0.0; 3]));
        e.0 += f.area;
        if f.area > e.1 {
            e.1 = f.area;
            e.2 = f.normal;
        }
    }
    let mut v: Vec<(f64, V3)> = acc.into_values().map(|(total, _, n)| (total, n)).collect();
    v.sort_by(|a, b| b.0.total_cmp(&a.0));
    v.into_iter().take(count).map(|(_, n)| n).collect()
}

/// Bambu's `CostItems` → `target_function` for the "up" direction `up`.
fn unprintability(faces: &[Face], hull: &[Face], up: V3, ascent: f64) -> f64 {
    let z = |p: V3| dot(p, up);
    let zmax = |f: &Face| z(f.corners[0]).max(z(f.corners[1])).max(z(f.corners[2]));
    let min_z = faces
        .iter()
        .flat_map(|f| f.corners.iter())
        .map(|&c| z(c))
        .fold(f64::INFINITY, f64::min);
    let first = min_z + p::FIRST_LAY_H - p::EPSILON;
    let half = min_z + p::FIRST_LAY_H / 2.0 - p::EPSILON;
    let mut bottom_a = 0.0;
    let mut bottom_b = 0.0;
    let mut overhang = 0.0;
    let mut laf = 0.0;
    for f in faces {
        let top = zmax(f);
        let below_half = top < half;
        if top < first {
            bottom_a += f.area;
        }
        if below_half {
            bottom_b += f.area;
        }
        let np = dot(f.normal, up);
        if np < ascent && !below_half {
            overhang += f.area;
        }
        let a = np.abs();
        if a < p::LAF_MAX && a > p::LAF_MIN && top > min_z + p::FIRST_LAY_H {
            laf += f.area;
        }
    }
    let bottom = bottom_a * 0.5 + bottom_b;
    let bottom_hull: f64 = hull.iter().filter(|f| zmax(f) < first).map(|f| f.area).sum();
    let contour = 4.0 * bottom.sqrt();
    let mut cost = p::RELATIVE_F * (overhang * p::TAR_C + p::TAR_D + p::TAR_LAF * laf)
        / (p::TAR_D + p::CONTOUR_F * contour + p::BOTTOM_F * bottom + p::BOTTOM_HULL_F * bottom_hull);
    if bottom < p::BOTTOM_MIN {
        cost += 100.0;
    }
    cost
}

/// The best "up" direction for the mesh `points` / `tris` (in its current
/// frame), with `overhang_deg` the support threshold angle (Bambu's
/// `support_threshold_angle`; 0 means its default, 30°). `[0, 0, 1]` keeps
/// the current pose.
#[must_use]
pub fn best_up(points: &[V3], tris: &[[u32; 3]], overhang_deg: f64) -> V3 {
    if tris.is_empty() {
        return [0.0, 0.0, 1.0];
    }
    let angle = if overhang_deg > 0.0 { overhang_deg } else { 30.0 };
    let ascent = (std::f64::consts::PI - angle.to_radians()).cos();
    let faces = faces_of(points, tris);
    let hull = convex_hull(points);
    let hull_faces: Vec<Face> = hull
        .faces
        .iter()
        .map(|f| Face {
            corners: f.corners,
            normal: f.normal,
            area: f.area,
        })
        .collect();

    // Candidates ("down" directions), the current pose first.
    let mut downs: Vec<V3> = vec![[0.0, 0.0, -1.0]];
    downs.extend(top_normals(&faces, 10));
    downs.extend(top_normals(&hull_faces, 14));
    downs.extend(SUPPLEMENTS);
    let mut unique: Vec<V3> = Vec::new();
    for d in downs {
        if norm(d) < 1e-9 {
            continue;
        }
        let dup = unique.iter().any(|u| norm(sub(*u, d)) <= 1e-7 * norm(*u).min(norm(d)));
        if !dup {
            unique.push(d);
        }
    }

    let scored: Vec<(V3, f64)> = unique
        .par_iter()
        .map(|d| {
            let up = d.map(|x| -x);
            (up, unprintability(&faces, &hull_faces, up, ascent))
        })
        .collect();
    let mut sorted = scored.clone();
    sorted.sort_by(|a, b| a.1.total_cmp(&b.1));
    let best = sorted[0];
    // Bambu: among equal scores, keep the current pose rather than flip.
    let keep = [0.0, 0.0, 1.0];
    if (dot(best.0, keep) - 1.0).abs() > p::EPSILON {
        for s in sorted.iter().skip(1) {
            if (s.1 - best.1).abs() >= p::EPSILON {
                break;
            }
            if (dot(s.0, keep) - 1.0).abs() < p::EPSILON * p::EPSILON {
                return keep;
            }
        }
    }
    best.0
}
