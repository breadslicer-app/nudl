//! Medial axis of narrow regions, for gap fill.
//!
//! libslic3r computes it from the Voronoi diagram of the boundary segments
//! (`Geometry::MedialAxis`). The Rust port of Boost's Voronoi builder
//! (`boostvoronoi`) turned out to cost about 25 µs per segment (a Benchy has
//! ~13k gap segments, over 300 ms of CPU), so nudl uses the chordal axis of
//! the region's constrained Delaunay triangulation (`spade`, exact
//! predicates) instead, which is a few µs per region:
//!
//! - every triangle inside the region with 2 inner edges (a "sleeve") links
//!   the midpoints of those edges; one with 3 (a junction) links them through
//!   its centroid; one with a single inner edge ends the axis there;
//! - the width at an axis point is twice its distance to the nearest boundary
//!   segment touching the triangle (the medial axis' definition);
//! - axis segments are kept, as in libslic3r, when one end is at least
//!   `min_width` and one end at most `max_width`, and chained into polylines
//!   that break at junctions.
//!
//! The post-processing is libslic3r's `ExPolygon::medial_axis`: free ends are
//! extended to the boundary, free-ended pieces shorter than twice the largest
//! width are dropped, and what that disconnects is rejoined.
//!
//! Units are integer units (nanometres), as `f64`.

use std::collections::HashMap;

use nudl_geom::ExPolygon;
use spade::handles::FixedVertexHandle;
use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation};

/// Below this many units two points are the same (libslic3r's SCALED_EPSILON).
const SCALED_EPSILON: f64 = 100.0;

/// A polyline with a width at both ends of every segment: `widths` holds 2
/// values per segment (`2 * (points.len() - 1)`). Widths are full widths
/// (twice the distance to the boundary), units.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ThickPolyline {
    pub(crate) points: Vec<(f64, f64)>,
    pub(crate) widths: Vec<f64>,
    /// Whether each end is a free end (not a junction or a loop).
    pub(crate) endpoints: (bool, bool),
}

impl ThickPolyline {
    pub(crate) fn length(&self) -> f64 {
        self.points
            .windows(2)
            .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
            .sum()
    }

    fn reverse(&mut self) {
        self.points.reverse();
        self.widths.reverse();
        self.endpoints = (self.endpoints.1, self.endpoints.0);
    }
}

/// A boundary segment of the region.
#[derive(Clone, Copy, Debug)]
struct Seg {
    a: (f64, f64),
    b: (f64, f64),
}

impl Seg {
    fn distance_to(&self, p: (f64, f64)) -> f64 {
        let (dx, dy) = (self.b.0 - self.a.0, self.b.1 - self.a.1);
        let l2 = dx * dx + dy * dy;
        if l2 == 0.0 {
            return (p.0 - self.a.0).hypot(p.1 - self.a.1);
        }
        let t = (((p.0 - self.a.0) * dx + (p.1 - self.a.1) * dy) / l2).clamp(0.0, 1.0);
        (p.0 - (self.a.0 + t * dx)).hypot(p.1 - (self.a.1 + t * dy))
    }
}

/// The medial axis of `ex` restricted to thicknesses in `[min_width,
/// max_width]` (units), post-processed like `ExPolygon::medial_axis`.
pub(crate) fn medial_axis(ex: &ExPolygon, min_width: f64, max_width: f64) -> Vec<ThickPolyline> {
    let Some(mut pp) = chordal_axis(ex, min_width, max_width) else {
        return Vec::new();
    };
    post_process(&mut pp, ex, max_width);
    pp
}

/// The region's boundary as unique vertices (relative to `origin`), the
/// boundary segments between them, and the segments touching each vertex.
struct Boundary {
    origin: (f64, f64),
    points: Vec<Point2<f64>>,
    edges: Vec<[usize; 2]>,
    segs: Vec<Seg>,
    incident: Vec<Vec<usize>>,
}

/// Boundary segments longer than `step` are split so the triangulation spans
/// a strip with sleeve triangles instead of 2 long slivers.
fn boundary(ex: &ExPolygon, step: f64) -> Option<Boundary> {
    let first = ex.contour.first()?;
    let origin = (first.x as f64, first.y as f64);
    let mut index: HashMap<(i64, i64), usize> = HashMap::new();
    let mut b = Boundary {
        origin,
        points: Vec::new(),
        edges: Vec::new(),
        segs: Vec::new(),
        incident: Vec::new(),
    };
    for ring in std::iter::once(&ex.contour).chain(ex.holes.iter()) {
        if ring.len() < 3 {
            continue;
        }
        let mut ids: Vec<usize> = Vec::with_capacity(ring.len());
        let n = ring.len();
        for i in 0..n {
            let (p, q) = (ring[i], ring[(i + 1) % n]);
            ids.push(*index.entry((p.x, p.y)).or_insert_with(|| {
                b.points
                    .push(Point2::new(p.x as f64 - origin.0, p.y as f64 - origin.1));
                b.incident.push(Vec::new());
                b.points.len() - 1
            }));
            let len = ((q.x - p.x) as f64).hypot((q.y - p.y) as f64);
            let pieces = (len / step).ceil() as usize;
            for k in 1..pieces {
                let t = k as f64 / pieces as f64;
                let (x, y) = (
                    (p.x as f64 + t * (q.x - p.x) as f64).round(),
                    (p.y as f64 + t * (q.y - p.y) as f64).round(),
                );
                if index.contains_key(&(x as i64, y as i64)) {
                    continue;
                }
                index.insert((x as i64, y as i64), b.points.len());
                ids.push(b.points.len());
                b.points.push(Point2::new(x - origin.0, y - origin.1));
                b.incident.push(Vec::new());
            }
        }
        for i in 0..ids.len() {
            let (u, v) = (ids[i], ids[(i + 1) % ids.len()]);
            if u == v {
                continue;
            }
            let s = b.segs.len();
            b.edges.push([u, v]);
            b.segs.push(Seg {
                a: (b.points[u].x, b.points[u].y),
                b: (b.points[v].x, b.points[v].y),
            });
            b.incident[u].push(s);
            b.incident[v].push(s);
        }
    }
    (b.segs.len() >= 3).then_some(b)
}

/// Graph of axis points: position (region-relative), width, neighbours.
#[derive(Default)]
struct AxisGraph {
    pos: Vec<(f64, f64)>,
    width: Vec<f64>,
    adj: Vec<Vec<usize>>,
}

impl AxisGraph {
    fn add(&mut self, p: (f64, f64), w: f64) -> usize {
        self.pos.push(p);
        self.width.push(w);
        self.adj.push(Vec::new());
        self.pos.len() - 1
    }

    fn link(&mut self, a: usize, b: usize) {
        self.adj[a].push(b);
        self.adj[b].push(a);
    }
}

fn chordal_axis(ex: &ExPolygon, min_w: f64, max_w: f64) -> Option<Vec<ThickPolyline>> {
    let b = boundary(ex, max_w.max(SCALED_EPSILON * 10.0))?;
    let mut conflicts = 0usize;
    let cdt: ConstrainedDelaunayTriangulation<Point2<f64>> =
        ConstrainedDelaunayTriangulation::try_bulk_load_cdt(
            b.points.clone(),
            b.edges.clone(),
            |_| {
                conflicts += 1;
            },
        )
        .ok()?;
    if cdt.num_vertices() != b.points.len() {
        // Vertices merged: the indices no longer line up with ours.
        return None;
    }

    // Inside or outside, by parity of constraint crossings from the outer face.
    let nfaces = cdt.num_all_faces();
    let mut inside = vec![None::<bool>; nfaces];
    let outer = cdt.outer_face();
    inside[outer.fix().index()] = Some(false);
    let mut stack: Vec<(usize, bool)> = Vec::new();
    for face in cdt.inner_faces() {
        for e in face.adjacent_edges() {
            if e.rev().face().is_outer() {
                let parity = e.as_undirected().data().is_constraint_edge();
                let fi = face.fix().index();
                if inside[fi].is_none() {
                    inside[fi] = Some(parity);
                    stack.push((fi, parity));
                }
            }
        }
    }
    let faces: Vec<_> = cdt.inner_faces().collect();
    let mut by_index: Vec<Option<usize>> = vec![None; nfaces];
    for (k, f) in faces.iter().enumerate() {
        by_index[f.fix().index()] = Some(k);
    }
    while let Some((fi, parity)) = stack.pop() {
        let Some(k) = by_index[fi] else { continue };
        for e in faces[k].adjacent_edges() {
            let other = e.rev().face();
            if other.is_outer() {
                continue;
            }
            let oi = other.fix().index();
            if inside[oi].is_some() {
                continue;
            }
            let p = parity ^ e.as_undirected().data().is_constraint_edge();
            inside[oi] = Some(p);
            stack.push((oi, p));
        }
    }

    let vid = |v: FixedVertexHandle| v.index();
    let nearest = |p: (f64, f64), verts: &[usize]| -> f64 {
        let mut d = f64::MAX;
        for &v in verts {
            for &s in &b.incident[v] {
                d = d.min(b.segs[s].distance_to(p));
            }
        }
        d
    };

    let mut g = AxisGraph::default();
    let mut node_of_edge: HashMap<usize, usize> = HashMap::new();
    for f in &faces {
        if inside[f.fix().index()] != Some(true) {
            continue;
        }
        let mut inner_nodes: Vec<usize> = Vec::with_capacity(3);
        let tri: Vec<usize> = f.vertices().iter().map(|v| vid(v.fix())).collect();
        for e in f.adjacent_edges() {
            let u = e.as_undirected();
            if u.data().is_constraint_edge() || e.rev().face().is_outer() {
                continue;
            }
            let key = u.fix().index();
            let node = *node_of_edge.entry(key).or_insert_with(|| {
                let [p, q] = e.positions();
                let m = ((p.x + q.x) * 0.5, (p.y + q.y) * 0.5);
                let ends = [vid(e.from().fix()), vid(e.to().fix())];
                g.add(m, 2.0 * nearest(m, &ends))
            });
            inner_nodes.push(node);
        }
        match inner_nodes.len() {
            2 => g.link(inner_nodes[0], inner_nodes[1]),
            3 => {
                let ps = f.positions();
                let c = (
                    (ps[0].x + ps[1].x + ps[2].x) / 3.0,
                    (ps[0].y + ps[1].y + ps[2].y) / 3.0,
                );
                let w = 2.0 * nearest(c, &tri);
                let cn = g.add(c, w);
                for n in inner_nodes {
                    g.link(cn, n);
                }
            }
            _ => {}
        }
    }

    // Keep the axis segments libslic3r would (one end wide enough, one end
    // narrow enough), then chain.
    let n = g.pos.len();
    let keep = |a: usize, c: usize| {
        let (w0, w1) = (g.width[a], g.width[c]);
        w0 > SCALED_EPSILON
            && w1 > SCALED_EPSILON
            && (w0 >= min_w || w1 >= min_w)
            && (w0 <= max_w || w1 <= max_w)
    };
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for a in 0..n {
        for &c in &g.adj[a] {
            if a < c && keep(a, c) {
                adj[a].push(c);
                adj[c].push(a);
            }
        }
    }
    let origin = b.origin;
    let to_global = |p: (f64, f64)| (p.0 + origin.0, p.1 + origin.1);
    let mut used: HashMap<(usize, usize), ()> = HashMap::new();
    let key = |a: usize, c: usize| if a < c { (a, c) } else { (c, a) };
    let mut out = Vec::new();
    let walk =
        |start: usize, next: usize, used: &mut HashMap<(usize, usize), ()>| -> ThickPolyline {
            let mut pts = vec![to_global(g.pos[start])];
            let mut widths = Vec::new();
            let (mut prev, mut cur) = (start, next);
            used.insert(key(prev, cur), ());
            loop {
                pts.push(to_global(g.pos[cur]));
                widths.push(g.width[prev]);
                widths.push(g.width[cur]);
                if adj[cur].len() != 2 || cur == start {
                    break;
                }
                let nxt = if adj[cur][0] == prev {
                    adj[cur][1]
                } else {
                    adj[cur][0]
                };
                if used.contains_key(&key(cur, nxt)) {
                    break;
                }
                used.insert(key(cur, nxt), ());
                prev = cur;
                cur = nxt;
            }
            let closed = cur == start;
            ThickPolyline {
                endpoints: if closed {
                    (false, false)
                } else {
                    (adj[start].len() == 1, adj[cur].len() == 1)
                },
                points: pts,
                widths,
            }
        };
    for (s, nbs) in adj.iter().enumerate() {
        if nbs.len() == 2 || nbs.is_empty() {
            continue;
        }
        for &nb in nbs {
            if !used.contains_key(&key(s, nb)) {
                out.push(walk(s, nb, &mut used));
            }
        }
    }
    // What is left are loops.
    for (s, nbs) in adj.iter().enumerate() {
        if nbs.len() == 2 && !used.contains_key(&key(s, nbs[0])) {
            out.push(walk(s, nbs[0], &mut used));
        }
    }
    Some(out)
}

fn on_boundary(ex: &ExPolygon, p: (f64, f64), eps: f64) -> bool {
    std::iter::once(&ex.contour)
        .chain(ex.holes.iter())
        .any(|ring| {
            let n = ring.len();
            (0..n).any(|i| {
                let (a, b) = (ring[i], ring[(i + 1) % n]);
                Seg {
                    a: (a.x as f64, a.y as f64),
                    b: (b.x as f64, b.y as f64),
                }
                .distance_to(p)
                    <= eps
            })
        })
}

/// Where the segment `p1 -> p2` first crosses the region's boundary, nearest
/// to `near`.
fn boundary_hit(
    ex: &ExPolygon,
    p1: (f64, f64),
    p2: (f64, f64),
    near: (f64, f64),
) -> Option<(f64, f64)> {
    let mut best: Option<((f64, f64), f64)> = None;
    for ring in std::iter::once(&ex.contour).chain(ex.holes.iter()) {
        let n = ring.len();
        for i in 0..n {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            let (q1, q2) = ((a.x as f64, a.y as f64), (b.x as f64, b.y as f64));
            if let Some(x) = segment_intersection(p1, p2, q1, q2) {
                let d = (x.0 - near.0).hypot(x.1 - near.1);
                if best.is_none_or(|(_, bd)| d < bd) {
                    best = Some((x, d));
                }
            }
        }
    }
    best.map(|(x, _)| x)
}

fn segment_intersection(
    p1: (f64, f64),
    p2: (f64, f64),
    q1: (f64, f64),
    q2: (f64, f64),
) -> Option<(f64, f64)> {
    let r = (p2.0 - p1.0, p2.1 - p1.1);
    let s = (q2.0 - q1.0, q2.1 - q1.1);
    let denom = r.0 * s.1 - r.1 * s.0;
    if denom.abs() < 1e-12 {
        return None;
    }
    let qp = (q1.0 - p1.0, q1.1 - p1.1);
    let t = (qp.0 * s.1 - qp.1 * s.0) / denom;
    let u = (qp.0 * r.1 - qp.1 * r.0) / denom;
    if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
        Some((p1.0 + t * r.0, p1.1 + t * r.1))
    } else {
        None
    }
}

/// `ExPolygon::medial_axis`'s post-processing: extend free ends to the
/// boundary, drop short free-ended pieces, rejoin what that disconnected.
fn post_process(pp: &mut Vec<ThickPolyline>, ex: &ExPolygon, max_width: f64) {
    let max_w = pp
        .iter()
        .flat_map(|p| p.widths.iter().copied())
        .fold(0.0_f64, f64::max);
    let mut removed = false;
    let mut i = 0;
    while i < pp.len() {
        let pl = &mut pp[i];
        let n = pl.points.len();
        if n < 2 {
            pp.remove(i);
            removed = true;
            continue;
        }
        let mut new_front = pl.points[0];
        let mut new_back = pl.points[n - 1];
        if pl.endpoints.0 && !on_boundary(ex, new_front, SCALED_EPSILON) {
            let p1 = pl.points[0];
            let mut p2 = pl.points[1];
            if n == 2 {
                p2 = ((p1.0 + p2.0) * 0.5, (p1.1 + p2.1) * 0.5);
            }
            let (dx, dy) = (p2.0 - p1.0, p2.1 - p1.1);
            let len = dx.hypot(dy);
            if len > 0.0 {
                let ext = (p1.0 - dx / len * max_width, p1.1 - dy / len * max_width);
                if let Some(x) = boundary_hit(ex, ext, p2, p1) {
                    new_front = x;
                }
            }
        }
        if pl.endpoints.1 && !on_boundary(ex, new_back, SCALED_EPSILON) {
            let mut p1 = pl.points[n - 2];
            let p2 = pl.points[n - 1];
            if n == 2 {
                p1 = ((p1.0 + p2.0) * 0.5, (p1.1 + p2.1) * 0.5);
            }
            let (dx, dy) = (p2.0 - p1.0, p2.1 - p1.1);
            let len = dx.hypot(dy);
            if len > 0.0 {
                let ext = (p2.0 + dx / len * max_width, p2.1 + dy / len * max_width);
                if let Some(x) = boundary_hit(ex, p1, ext, p2) {
                    new_back = x;
                }
            }
        }
        pl.points[0] = new_front;
        pl.points[n - 1] = new_back;
        if (pl.endpoints.0 || pl.endpoints.1) && pl.length() < max_w * 2.0 {
            pp.remove(i);
            removed = true;
            continue;
        }
        i += 1;
    }

    if removed {
        let mut i = 0;
        while i < pp.len() {
            if pp[i].endpoints.0 && pp[i].endpoints.1 {
                i += 1;
                continue;
            }
            let mut j = i + 1;
            while j < pp.len() {
                let (pf, pl) = (pp[i].points[0], pp[i].points[pp[i].points.len() - 1]);
                let (of, ol) = (pp[j].points[0], pp[j].points[pp[j].points.len() - 1]);
                if pl == ol {
                    pp[j].reverse();
                } else if pf == ol {
                    pp[i].reverse();
                    pp[j].reverse();
                } else if pf == of {
                    pp[i].reverse();
                } else if pl != of {
                    j += 1;
                    continue;
                }
                let other = pp.remove(j);
                let me = &mut pp[i];
                me.points.extend_from_slice(&other.points[1..]);
                me.widths.extend_from_slice(&other.widths);
                me.endpoints.1 = other.endpoints.1;
                j = i + 1;
            }
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::{SCALE, point_mm};

    fn rect(x0: f64, y0: f64, w: f64, h: f64) -> ExPolygon {
        ExPolygon {
            contour: vec![
                point_mm(x0, y0),
                point_mm(x0 + w, y0),
                point_mm(x0 + w, y0 + h),
                point_mm(x0, y0 + h),
            ],
            holes: Vec::new(),
        }
    }

    #[test]
    fn a_thin_strip_has_one_centreline_of_its_width() {
        let ex = rect(0.0, 0.0, 10.0, 0.4);
        let pp = medial_axis(&ex, 0.05 * SCALE, 0.8 * SCALE);
        assert_eq!(pp.len(), 1, "{pp:?}");
        let p = &pp[0];
        assert!(p.length() / SCALE > 9.0, "length {}", p.length() / SCALE);
        for &w in &p.widths {
            assert!((w / SCALE - 0.4).abs() < 0.02, "width {}", w / SCALE);
        }
        for &(_, y) in &p.points {
            assert!((y / SCALE - 0.2).abs() < 0.01);
        }
    }

    #[test]
    fn too_wide_regions_have_no_axis() {
        let ex = rect(0.0, 0.0, 10.0, 3.0);
        assert!(medial_axis(&ex, 0.05 * SCALE, 0.8 * SCALE).is_empty());
    }
}
