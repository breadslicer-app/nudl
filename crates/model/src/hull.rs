/*
 * SPDX-FileCopyrightText: 2026 SynrgStudio
 * SPDX-License-Identifier: Apache-2.0
 */

//! Convex hulls: the 3D hull of a model (Bambu's auto-orientation scores the
//! faces of its convex hull resting on the bed) and the 2D hull of a
//! footprint (what arrange packs).
//!
//! Quickhull and the monotone chain are Breadslicer's (`libs/orient/src/hull.rs`,
//! Apache-2.0), with the hull faces keeping their corners.

use crate::vec3::{V3, cross, dot, norm, scale, sub, unit};

/// The convex hull of a point set.
#[derive(Debug, Clone, Default)]
pub(crate) struct Hull {
    /// The hull's triangles.
    pub(crate) faces: Vec<HullFace>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct HullFace {
    pub(crate) corners: [V3; 3],
    /// Outward unit normal.
    pub(crate) normal: V3,
    pub(crate) area: f64,
}

/// The convex hull of `points`.
pub(crate) fn convex_hull(points: &[V3]) -> Hull {
    quickhull(points)
}

struct Face {
    v: [usize; 3],
    n: V3,
    d: f64,
    /// `adj[k]`: the face across the edge `v[k] → v[k + 1]`.
    adj: [usize; 3],
    outside: Vec<usize>,
    alive: bool,
}

fn make_face(p: &[V3], v: [usize; 3]) -> Face {
    let n = cross(sub(p[v[1]], p[v[0]]), sub(p[v[2]], p[v[0]]));
    let n = unit(n).unwrap_or([0.0, 0.0, 1.0]);
    Face {
        v,
        n,
        d: dot(n, p[v[0]]),
        adj: [usize::MAX; 3],
        outside: Vec::new(),
        alive: true,
    }
}

/// Quickhull. A point within `eps` of a face counts as on it; for a set with
/// no volume (flat or a line) the points themselves are returned, without
/// faces.
fn quickhull(p: &[V3]) -> Hull {
    let degenerate = || Hull { faces: Vec::new() };
    if p.len() < 4 {
        return degenerate();
    }
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    let (mut ilo, mut ihi) = ([0usize; 3], [0usize; 3]);
    for (i, q) in p.iter().enumerate() {
        for k in 0..3 {
            if q[k] < lo[k] {
                lo[k] = q[k];
                ilo[k] = i;
            }
            if q[k] > hi[k] {
                hi[k] = q[k];
                ihi[k] = i;
            }
        }
    }
    let span = sub(hi, lo);
    let size = span[0].max(span[1]).max(span[2]);
    if !size.is_finite() || size <= 0.0 {
        return degenerate();
    }
    let reach = lo
        .iter()
        .chain(&hi)
        .fold(0.0_f64, |m, x| m.max(x.abs()))
        .max(size);
    let eps = reach * 1e-11;
    // The initial tetrahedron: the widest axis pair, the farthest point from
    // their line, then the farthest from their plane.
    let axis = (0..3)
        .max_by(|&a, &b| span[a].total_cmp(&span[b]))
        .unwrap_or(0);
    let (i0, i1) = (ilo[axis], ihi[axis]);
    let dir = match unit(sub(p[i1], p[i0])) {
        Some(d) => d,
        None => return degenerate(),
    };
    let line_dist = |q: V3| {
        let w = sub(q, p[i0]);
        norm(sub(w, scale(dir, dot(w, dir))))
    };
    let i2 = (0..p.len())
        .max_by(|&a, &b| line_dist(p[a]).total_cmp(&line_dist(p[b])))
        .unwrap_or(0);
    if line_dist(p[i2]) <= eps {
        return degenerate();
    }
    let pn = match unit(cross(sub(p[i1], p[i0]), sub(p[i2], p[i0]))) {
        Some(n) => n,
        None => return degenerate(),
    };
    let plane = |q: V3| dot(pn, sub(q, p[i0]));
    let i3 = (0..p.len())
        .max_by(|&a, &b| plane(p[a]).abs().total_cmp(&plane(p[b]).abs()))
        .unwrap_or(0);
    if plane(p[i3]).abs() <= eps {
        return degenerate();
    }
    // Orient the base so the fourth point is behind it.
    let base = if plane(p[i3]) > 0.0 {
        [i0, i2, i1]
    } else {
        [i0, i1, i2]
    };
    let mut faces = vec![
        make_face(p, base),
        make_face(p, [base[1], base[0], i3]),
        make_face(p, [base[2], base[1], i3]),
        make_face(p, [base[0], base[2], i3]),
    ];
    for f in 0..4 {
        for k in 0..3 {
            let (a, b) = (faces[f].v[k], faces[f].v[(k + 1) % 3]);
            let g = (0..4)
                .find(|&g| {
                    g != f && (0..3).any(|j| faces[g].v[j] == b && faces[g].v[(j + 1) % 3] == a)
                })
                .unwrap_or(f);
            faces[f].adj[k] = g;
        }
    }
    let simplex = [i0, i1, i2, i3];
    for (i, &q) in p.iter().enumerate() {
        if simplex.contains(&i) {
            continue;
        }
        if let Some(f) = (0..4).find(|&f| dot(faces[f].n, q) - faces[f].d > eps) {
            faces[f].outside.push(i);
        }
    }

    let mut stack: Vec<usize> = (0..4).collect();
    let mut stamp: Vec<u32> = vec![0; 4];
    let mut tag = 0u32;
    let mut visible: Vec<usize> = Vec::new();
    let mut horizon: Vec<(usize, usize, usize)> = Vec::new();
    let mut bfs: Vec<usize> = Vec::new();
    while let Some(f) = stack.pop() {
        if !faces[f].alive || faces[f].outside.is_empty() {
            continue;
        }
        // The farthest outside point; the first one on ties.
        let (mut eye_at, mut eye_dist) = (0, f64::NEG_INFINITY);
        for (k, &i) in faces[f].outside.iter().enumerate() {
            let dist = dot(faces[f].n, p[i]) - faces[f].d;
            if dist > eye_dist {
                (eye_at, eye_dist) = (k, dist);
            }
        }
        let eye = faces[f].outside[eye_at];
        let e = p[eye];
        // The faces the eye sees, from `f` across neighbours, and the
        // horizon: the edges between a seen face and an unseen one.
        tag += 1;
        stamp.resize(faces.len(), 0);
        visible.clear();
        horizon.clear();
        bfs.clear();
        bfs.push(f);
        stamp[f] = tag;
        // Faces confirmed unseen this round carry `tag + 1` meaning "seen
        // and rejected"; a face is visited once.
        let rejected = tag.wrapping_add(1_000_000_000);
        while let Some(g) = bfs.pop() {
            visible.push(g);
            for k in 0..3 {
                let nb = faces[g].adj[k];
                if stamp[nb] == tag {
                    continue;
                }
                if stamp[nb] != rejected && dot(faces[nb].n, e) - faces[nb].d > eps {
                    stamp[nb] = tag;
                    bfs.push(nb);
                } else {
                    stamp[nb] = rejected;
                    horizon.push((faces[g].v[k], faces[g].v[(k + 1) % 3], nb));
                }
            }
        }
        // The horizon must be one simple loop; if rounding broke it, drop
        // this point (it lies within rounding of the hull) and go on.
        let simple = {
            let mut starts: Vec<usize> = horizon.iter().map(|h| h.0).collect();
            let mut ends: Vec<usize> = horizon.iter().map(|h| h.1).collect();
            starts.sort_unstable();
            ends.sort_unstable();
            let unique = starts.windows(2).all(|w| w[0] != w[1]);
            unique && starts == ends && horizon.len() >= 3
        };
        if !simple {
            faces[f].outside.swap_remove(eye_at);
            stack.push(f);
            continue;
        }
        let first_new = faces.len();
        for &(a, b, nb) in &horizon {
            let mut nf = make_face(p, [a, b, eye]);
            nf.adj[0] = nb;
            let id = faces.len();
            if let Some(k) = (0..3).find(|&k| faces[nb].v[k] == b && faces[nb].v[(k + 1) % 3] == a)
            {
                faces[nb].adj[k] = id;
            }
            faces.push(nf);
        }
        let new_count = horizon.len();
        for j in 0..new_count {
            let (a, b, _) = horizon[j];
            // Across `b → eye` lies the new face starting at `b`; across
            // `eye → a`, the new face ending at `a`.
            let after = (0..new_count).find(|&m| horizon[m].0 == b).unwrap_or(j);
            let before = (0..new_count).find(|&m| horizon[m].1 == a).unwrap_or(j);
            faces[first_new + j].adj[1] = first_new + after;
            faces[first_new + j].adj[2] = first_new + before;
        }
        let mut orphans: Vec<usize> = Vec::new();
        for &g in &visible {
            faces[g].alive = false;
            orphans.append(&mut faces[g].outside);
        }
        for i in orphans {
            if i == eye {
                continue;
            }
            if let Some(nf) =
                (first_new..faces.len()).find(|&nf| dot(faces[nf].n, p[i]) - faces[nf].d > eps)
            {
                faces[nf].outside.push(i);
            }
        }
        stack.extend(first_new..faces.len());
    }

    let mut out_faces = Vec::new();
    for f in faces.iter().filter(|f| f.alive) {
        let [a, b, c] = f.v;
        let area = norm(cross(sub(p[b], p[a]), sub(p[c], p[a]))) / 2.0;
        out_faces.push(HullFace {
            corners: [p[a], p[b], p[c]],
            normal: f.n,
            area,
        });
    }
    Hull { faces: out_faces }
}

/// The 2D convex hull of `pts`, counter-clockwise, without repeated points
/// (Andrew's monotone chain).
pub(crate) fn hull_2d(mut pts: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let turn = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    let mut h: Vec<[f64; 2]> = Vec::with_capacity(pts.len() + 1);
    for &q in &pts {
        while h.len() >= 2 && turn(h[h.len() - 2], h[h.len() - 1], q) <= 0.0 {
            h.pop();
        }
        h.push(q);
    }
    let lower = h.len() + 1;
    for &q in pts.iter().rev().skip(1) {
        while h.len() >= lower && turn(h[h.len() - 2], h[h.len() - 1], q) <= 0.0 {
            h.pop();
        }
        h.push(q);
    }
    h.pop();
    h
}

