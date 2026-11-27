//! `FillLightning::Node` (TreeNode.cpp): the vertices of the lightning
//! trees and what is done to them from one layer to the next (prune,
//! straighten, realign to the layer below, re-root, turn into polylines).
//!
//! Bambu's nodes are `shared_ptr`s with `weak_ptr` parents; here they live
//! in their layer's arena ([`Layer::nodes`]) and point at each other by
//! index. A node dropped from its tree stays in the arena, unreachable.

use nudl_geom::{Path, Paths, Point};

use super::edge_grid::Grid;
use super::{BBox, MsvcRand, dist2_to_segment, norm, normalized};

/// One vertex of a lightning tree.
#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub(super) p: Point,
    pub(super) parent: Option<usize>,
    pub(super) children: Vec<usize>,
    pub(super) is_root: bool,
    /// `m_last_grounding_location`: where the tree last touched a wall.
    pub(super) last_grounding: Option<Point>,
}

/// The lightning trees of one layer.
#[derive(Clone, Debug, Default)]
pub(crate) struct Layer {
    pub(super) nodes: Vec<Node>,
    pub(crate) roots: Vec<usize>,
}

impl Layer {
    /// `Node::create`.
    pub(super) fn create(&mut self, p: Point, last_grounding: Option<Point>) -> usize {
        self.nodes.push(Node {
            p,
            parent: None,
            children: Vec::new(),
            is_root: true,
            last_grounding,
        });
        self.nodes.len() - 1
    }

    /// `addChild(const Point&)`.
    pub(super) fn add_child_at(&mut self, parent: usize, p: Point) -> usize {
        let c = self.create(p, None);
        self.add_child(parent, c);
        c
    }

    /// `addChild(NodeSPtr&)`.
    pub(super) fn add_child(&mut self, parent: usize, child: usize) {
        self.nodes[parent].children.push(child);
        let c = &mut self.nodes[child];
        c.parent = Some(parent);
        c.is_root = false;
    }

    pub(super) fn location(&self, n: usize) -> Point {
        self.nodes[n].p
    }

    /// `getWeightedDistance`: the distance, less a boost for nodes with one
    /// to three branches.
    pub(super) fn weighted_distance(&self, n: usize, loc: Point, radius: i64) -> i64 {
        let node = &self.nodes[n];
        let valence = usize::from(!node.is_root) + node.children.len();
        let boost = if 0 < valence && valence < 4 { 4 * radius } else { 0 };
        norm(node.p, loc) as i64 - boost
    }

    /// Marks `n` and every node below it (`hasOffspring` for all of them).
    pub(super) fn mark_offspring(&self, n: usize, marks: &mut Vec<bool>) {
        marks.clear();
        marks.resize(self.nodes.len(), false);
        let mut stack = vec![n];
        while let Some(k) = stack.pop() {
            marks[k] = true;
            stack.extend(self.nodes[k].children.iter().copied());
        }
    }

    /// `visitNodes`: depth first, pre-order.
    pub(super) fn visit_nodes(&self, n: usize, f: &mut impl FnMut(usize)) {
        f(n);
        for i in 0..self.nodes[n].children.len() {
            self.visit_nodes(self.nodes[n].children[i], f);
        }
    }

    /// `deepCopy` of `src`'s tree at `n` into this layer.
    fn deep_copy(&mut self, src: &Layer, n: usize) -> usize {
        let s = &src.nodes[n];
        let local = self.create(s.p, None);
        self.nodes[local].is_root = s.is_root;
        if s.is_root {
            self.nodes[local].last_grounding = Some(s.last_grounding.unwrap_or(s.p));
        }
        self.nodes[local].children.reserve(s.children.len());
        for &c in &s.children {
            let cc = self.deep_copy(src, c);
            self.nodes[cc].parent = Some(local);
            self.nodes[local].children.push(cc);
        }
        local
    }

    /// `propagateToNextLayer`: a copy of `src`'s tree at `root`, pruned,
    /// straightened and realigned to this (lower) layer's outlines; the
    /// parts that come loose become trees of their own.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn propagate_from(
        &mut self,
        src: &Layer,
        root: usize,
        outlines: &Paths,
        locator: &Grid,
        prune_distance: i64,
        smooth_magnitude: i64,
        max_remove_colinear_dist: i64,
    ) {
        let below = self.deep_copy(src, root);
        self.prune(below, prune_distance);
        self.straighten(below, smooth_magnitude, max_remove_colinear_dist);
        let mut rerooted = Vec::new();
        let keep = self.realign(below, outlines, locator, &mut rerooted);
        self.roots.extend(rerooted);
        if keep {
            self.roots.push(below);
        }
    }

    /// `reroot`: `n` becomes the root of its tree (or a child of
    /// `new_parent`), every node on the way up turned around.
    pub(super) fn reroot(&mut self, n: usize, new_parent: Option<usize>) {
        if !self.nodes[n].is_root {
            let old = self.nodes[n].parent.expect("a non-root lightning node has a parent");
            self.reroot(old, Some(n));
            self.nodes[n].children.push(old);
        }
        let node = &mut self.nodes[n];
        match new_parent {
            Some(np) => {
                node.children.retain(|&c| c != np);
                node.is_root = false;
                node.parent = Some(np);
            }
            None => {
                node.is_root = true;
                node.parent = None;
            }
        }
    }

    /// `closestNode`.
    pub(super) fn closest_node(&self, n: usize, loc: Point) -> usize {
        let mut result = n;
        let mut closest = norm(self.nodes[n].p, loc) as i64;
        for &c in &self.nodes[n].children {
            let cand = self.closest_node(c, loc);
            let d = norm(self.nodes[cand].p, loc) as i64;
            if d < closest {
                closest = d;
                result = cand;
            }
        }
        result
    }

    /// `realign`: keeps what of the tree is inside `outlines`; branches
    /// that come loose go to `rerooted`. False when `n` itself is outside.
    fn realign(&mut self, n: usize, outlines: &Paths, locator: &Grid, rerooted: &mut Vec<usize>) -> bool {
        if outlines.is_empty() {
            return false;
        }
        let p = self.nodes[n].p;
        let children = std::mem::take(&mut self.nodes[n].children);
        if inside(outlines, p) {
            let mut kept = Vec::with_capacity(children.len());
            let mut reground_me = false;
            for c in children {
                let mut connect = self.realign(c, outlines, locator, rerooted);
                if connect && line_segment_polygons_intersection(self.nodes[c].p, p, locator, locator.resolution() * 2).is_some() {
                    let child = &mut self.nodes[c];
                    child.last_grounding = None;
                    child.parent = None;
                    child.is_root = true;
                    rerooted.push(c);
                    reground_me = true;
                    connect = false;
                }
                if connect {
                    kept.push(c);
                }
            }
            self.nodes[n].children = kept;
            if reground_me {
                self.nodes[n].last_grounding = None;
            }
            return true;
        }
        // Lift the descendants out of this tree.
        for c in children {
            if self.realign(c, outlines, locator, rerooted) {
                let child = &mut self.nodes[c];
                child.last_grounding = Some(p);
                child.parent = None;
                child.is_root = true;
                rerooted.push(c);
            }
        }
        false
    }

    /// `straighten(magnitude, max_remove_colinear_dist)`.
    fn straighten(&mut self, n: usize, magnitude: i64, max_remove_colinear_dist: i64) {
        let p = self.nodes[n].p;
        self.straighten_rec(n, magnitude, p, 0, max_remove_colinear_dist * max_remove_colinear_dist);
    }

    /// The recursive `straighten`: returns the distance along the tree to
    /// the next junction below and where that junction is.
    fn straighten_rec(&mut self, n: usize, magnitude: i64, junction_above: Point, accumulated_dist: i64, max2: i64) -> (i64, Point) {
        let junction_magnitude = magnitude * 3 / 4;
        if self.nodes[n].children.len() == 1 {
            let child = self.nodes[n].children[0];
            let child_dist = norm(self.nodes[n].p, self.nodes[child].p) as i64;
            let below = self.straighten_rec(child, magnitude, junction_above, accumulated_dist + child_dist, max2);
            let total = below.0;
            let (a, b) = (junction_above, below.1);
            if a != b {
                let (abx, aby) = (b.x - a.x, b.y - a.y);
                let t = total.max(1);
                let dest = Point::new(a.x + abx * accumulated_dist / t, a.y + aby * accumulated_dist / t);
                let p = self.nodes[n].p;
                let (dx, dy) = (dest.x - p.x, dest.y - p.y);
                self.nodes[n].p = if dx * dx + dy * dy <= magnitude * magnitude {
                    dest
                } else {
                    let (ux, uy) = normalized(dx as f64, dy as f64);
                    Point::new(p.x + (ux * magnitude as f64) as i64, p.y + (uy * magnitude as f64) as i64)
                };
            }
            // Remove nodes on straight runs (the child may have changed).
            let child = self.nodes[n].children[0];
            if let Some(parent) = self.nodes[n].parent {
                let (cp, pp, me) = (self.nodes[child].p, self.nodes[parent].p, self.nodes[n].p);
                let (dx, dy) = (cp.x - pp.x, cp.y - pp.y);
                const CLOSE_ENOUGH: f64 = 10.0;
                if dx * dx + dy * dy < max2 && dist2_to_segment(pp, cp, me).0 < CLOSE_ENOUGH * CLOSE_ENOUGH {
                    self.nodes[child].parent = Some(parent);
                    if let Some(s) = self.nodes[parent].children.iter_mut().find(|s| **s == n) {
                        *s = child;
                    }
                }
            }
            return below;
        }
        const WEIGHT: f64 = 1000.0;
        let p = self.nodes[n].p;
        let (ux, uy) = normalized((junction_above.x - p.x) as f64, (junction_above.y - p.y) as f64);
        let mut dir = Point::new((ux * WEIGHT) as i64, (uy * WEIGHT) as i64);
        let mut prevent_junction_moving = false;
        let count = self.nodes[n].children.len();
        for i in 0..count {
            let child = self.nodes[n].children[i];
            let child_dist = norm(p, self.nodes[child].p) as i64;
            let below = self.straighten_rec(child, magnitude, p, child_dist, max2);
            let (vx, vy) = normalized((below.1.x - p.x) as f64, (below.1.y - p.y) as f64);
            dir = Point::new(dir.x + (vx * WEIGHT) as i64, dir.y + (vy * WEIGHT) as i64);
            if below.0 < magnitude {
                // No flip-flopping between straightening and junction moves.
                prevent_junction_moving = true;
            }
        }
        if dir != Point::new(0, 0) && count > 0 && !self.nodes[n].is_root && !prevent_junction_moving {
            let len = ((dir.x as f64) * (dir.x as f64) + (dir.y as f64) * (dir.y as f64)).sqrt() as i64;
            if len > junction_magnitude {
                dir = Point::new(dir.x * junction_magnitude / len, dir.y * junction_magnitude / len);
            }
            let node = &mut self.nodes[n];
            node.p = Point::new(node.p.x + dir.x, node.p.y + dir.y);
        }
        (accumulated_dist, self.nodes[n].p)
    }

    /// `prune`: cuts `distance` off every leaf branch; returns how much was
    /// cut (less than `distance`: the whole tree went).
    fn prune(&mut self, n: usize, distance: i64) -> i64 {
        if distance <= 0 {
            return 0;
        }
        let mut max_pruned = 0;
        let mut i = 0;
        while i < self.nodes[n].children.len() {
            let c = self.nodes[n].children[i];
            let pruned = self.prune(c, distance);
            if pruned >= distance {
                max_pruned = max_pruned.max(pruned);
                i += 1;
                continue;
            }
            let (a, b) = (self.nodes[n].p, self.nodes[c].p);
            let ab_len = norm(a, b) as i64;
            if pruned + ab_len <= distance {
                max_pruned = max_pruned.max(pruned + ab_len);
                self.nodes[n].children.remove(i);
            } else {
                let (ux, uy) = normalized((a.x - b.x) as f64, (a.y - b.y) as f64);
                let rest = (distance - pruned) as f64;
                self.nodes[c].p = Point::new(b.x + (ux * rest) as i64, b.y + (uy * rest) as i64);
                max_pruned = max_pruned.max(distance);
                i += 1;
            }
        }
        max_pruned
    }

    /// `convertToPolylines`: lines from the leaves to the junctions, one
    /// branch (Bambu: `rand()`) continuing through each junction; each line
    /// shortened by `line_overlap` at its junction end.
    pub(super) fn convert_to_polylines(&self, n: usize, out: &mut Paths, line_overlap: i64, rng: &mut MsvcRand) {
        let mut result: Paths = vec![Path::new()];
        self.convert_rec(n, 0, &mut result, rng);
        remove_junction_overlap(&mut result, line_overlap);
        out.extend(result);
    }

    fn convert_rec(&self, n: usize, line: usize, out: &mut Paths, rng: &mut MsvcRand) {
        let node = &self.nodes[n];
        if node.children.is_empty() {
            out[line].push(node.p);
            return;
        }
        let k = node.children.len();
        let first = rng.next() as usize % k;
        self.convert_rec(node.children[first], line, out, rng);
        out[line].push(node.p);
        for off in 1..k {
            let c = node.children[(first + off) % k];
            out.push(Path::new());
            let cl = out.len() - 1;
            self.convert_rec(c, cl, out, rng);
            out[cl].push(node.p);
        }
    }

    /// `get_extents(const NodeSPtr&)`.
    pub(super) fn extents(&self, n: usize) -> BBox {
        let mut bb = BBox::UNDEFINED;
        for &c in &self.nodes[n].children {
            bb.merge(self.extents(c));
        }
        bb.merge_point(self.nodes[n].p);
        bb
    }

    /// `get_extents(const std::vector<NodeSPtr>&)` of the roots.
    pub(super) fn roots_extents(&self) -> BBox {
        let mut bb = BBox::UNDEFINED;
        for &r in &self.roots {
            bb.merge(self.extents(r));
        }
        bb
    }
}

/// `removeJunctionOverlap`.
fn remove_junction_overlap(lines: &mut Paths, line_overlap: i64) {
    let mut i = 0;
    while i < lines.len() {
        if lines[i].len() <= 1 {
            lines.swap_remove(i);
            continue;
        }
        let pl = &mut lines[i];
        let mut to_reduce = line_overlap;
        let mut a = pl[pl.len() - 1];
        let mut idx = pl.len() as isize - 2;
        while idx >= 0 {
            let b = pl[idx as usize];
            let (abx, aby) = (b.x - a.x, b.y - a.y);
            let ab_len = norm(a, b) as i64;
            if ab_len >= to_reduce {
                let f = to_reduce as f64 / ab_len as f64;
                let last = pl.len() - 1;
                pl[last] = Point::new(a.x + (abx as f64 * f) as i64, a.y + (aby as f64 * f) as i64);
                break;
            }
            to_reduce -= ab_len;
            pl.pop();
            a = b;
            idx -= 1;
        }
        if lines[i].len() <= 1 {
            lines.swap_remove(i);
        } else {
            i += 1;
        }
    }
}

/// `inside(const Polygons&, const Point&)`: on an edge, or inside an odd
/// number of the polygons.
pub(super) fn inside(polygons: &Paths, p: Point) -> bool {
    use clipper2_rust::PointInPolygonResult as R;
    let mut count = 0;
    for poly in polygons {
        if poly.len() < 3 {
            continue;
        }
        match clipper2_rust::point_in_polygon(p, poly) {
            R::IsOn => return true,
            R::IsInside => count += 1,
            R::IsOutside => {}
        }
    }
    count % 2 == 1
}

/// Geometry's `segment_segment_intersection(p1, v1, p2, v2)`: segments
/// given as a start and a direction.
fn segment_segment_intersection(p1: (f64, f64), v1: (f64, f64), p2: (f64, f64), v2: (f64, f64)) -> Option<(f64, f64)> {
    const EPSILON: f64 = 1e-4;
    let mut denom = v1.0 * v2.1 - v2.0 * v1.1;
    if denom.abs() < EPSILON {
        return None;
    }
    let s12x = p1.0 - p2.0;
    let s12y = p1.1 - p2.1;
    let mut s_numer = v1.0 * s12y - v1.1 * s12x;
    let mut denom_is_positive = false;
    if denom < 0.0 {
        denom_is_positive = true;
        denom = -denom;
        s_numer = -s_numer;
    }
    if s_numer < 0.0 {
        return None;
    }
    let mut t_numer = v2.0 * s12y - v2.1 * s12x;
    if !denom_is_positive {
        t_numer = -t_numer;
    }
    if t_numer < 0.0 || s_numer > denom || t_numer > denom {
        return None;
    }
    let t = t_numer / denom;
    Some((p1.0 + t * v1.0, p1.1 + t * v1.1))
}

/// `lineSegmentPolygonsIntersection`, as Bambu has it: it hands the
/// segments' end points to `segment_segment_intersection` as directions,
/// and keeps the intersection by the distance of the one found before (from
/// the origin for the first one). So it seldom answers, and then not with a
/// point on the line; kept so the trees grow as Bambu's do.
pub(super) fn line_segment_polygons_intersection(a: Point, b: Point, locator: &Grid, within_max_dist: i64) -> Option<Point> {
    let la = (a.x as f64, a.y as f64);
    let lb = (b.x as f64, b.y as f64);
    // The visitor's `intersection_pt` starts uninitialised in Bambu.
    let mut ip_last = super::INTERSECTION_START;
    let mut d2min = f64::MAX;
    locator.visit_cells_intersecting_line(a, b, |iy, ix| {
        for &s in locator.cell_data(iy, ix) {
            let (s1, s2) = locator.segment(s);
            if let Some(ip) = segment_segment_intersection((s1.x as f64, s1.y as f64), (s2.x as f64, s2.y as f64), la, lb) {
                let d = (ip_last.0 - lb.0) * (ip_last.0 - lb.0) + (ip_last.1 - lb.1) * (ip_last.1 - lb.1);
                if d < d2min {
                    d2min = d;
                    ip_last = ip;
                }
            }
        }
        true
    });
    let w = within_max_dist as f64;
    (d2min < w * w).then(|| Point::new(super::lrint(ip_last.0), super::lrint(ip_last.1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    #[test]
    fn straightening_pulls_a_zigzag_towards_its_ends() {
        let mut l = Layer::default();
        let root = l.create(point_mm(0.0, 0.0), Some(point_mm(0.0, 0.0)));
        let mut at = root;
        for (k, y) in [1.0, -1.0, 1.0, -1.0].into_iter().enumerate() {
            at = l.add_child_at(at, point_mm(2.0 * (k + 1) as f64, y));
        }
        l.add_child_at(at, point_mm(10.0, 0.0));
        for _ in 0..3 {
            l.straighten(root, 200_000, 2_000_000);
        }
        // Every inner node moved 0.6 mm towards y = 0 (none removed yet).
        let mut n = root;
        let mut ys = Vec::new();
        while let Some(&c) = l.nodes[n].children.first() {
            ys.push(l.nodes[c].p.y);
            n = c;
        }
        assert_eq!(ys.len(), 5);
        for y in &ys[..4] {
            assert!((y.abs() - 400_000).abs() < 20_000, "{ys:?}");
        }
    }
}
