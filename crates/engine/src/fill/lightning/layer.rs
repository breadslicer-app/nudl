//! `FillLightning::Layer` (Layer.cpp): growing a layer's trees towards its
//! unsupported overhang, and reconnecting the trees that came down from the
//! layer above to this layer's walls or trees.

use std::collections::HashMap;

use nudl_geom::{Paths, Point};

use super::distance_field::DistanceField;
use super::edge_grid::Grid;
use super::tree_node::{Layer, line_segment_polygons_intersection};
use super::{BBox, LOCATOR_CELL_SIZE, MsvcRand, dist2_to_segment, norm};

/// `SparseNodeGrid`: the nodes per locator cell, in insertion order (as
/// MSVC's `unordered_multimap` keeps equal keys).
type NodeGrid = HashMap<(i64, i64), Vec<usize>>;

fn to_grid_point(p: Point, bbox: &BBox) -> (i64, i64) {
    ((p.x - bbox.min.x) / LOCATOR_CELL_SIZE, (p.y - bbox.min.y) / LOCATOR_CELL_SIZE)
}

fn insert(grid: &mut NodeGrid, layer: &Layer, n: usize, bbox: &BBox) {
    grid.entry(to_grid_point(layer.location(n), bbox)).or_default().push(n);
}

/// `GroundingLocation`: a tree node, or a point on the outlines.
#[derive(Clone, Copy, Debug)]
enum Grounding {
    Tree(usize),
    Boundary(Point),
}

/// `polygonCollidesWithLineSegment`.
fn collides(from: Point, to: Point, locator: &Grid) -> bool {
    let mut hit = false;
    locator.visit_cells_intersecting_line(from, to, |iy, ix| {
        for &s in locator.cell_data(iy, ix) {
            let (a, b) = locator.segment(s);
            if segments_intersect(a, b, from, to) {
                hit = true;
                return false;
            }
        }
        true
    });
    hit
}

/// Geometry's `segments_intersect` (touching counts, collinear overlap
/// counts).
fn segments_intersect(ip1: Point, ip2: Point, jp1: Point, jp2: Point) -> bool {
    let signs = |a: Point, b: Point, c: Point, d: Point| {
        let (ivx, ivy) = ((b.x - a.x) as i128, (b.y - a.y) as i128);
        let t1 = ivx * (c.y - a.y) as i128 - ivy * (c.x - a.x) as i128;
        let t2 = ivx * (d.y - a.y) as i128 - ivy * (d.x - a.x) as i128;
        (t1.signum() as i32, t2.signum() as i32)
    };
    let s1 = signs(ip1, ip2, jp1, jp2);
    let s2 = signs(jp1, jp2, ip1, ip2);
    let (test1, test2) = (s1.0 * s1.1, s2.0 * s2.1);
    if test1 <= 0 && test2 <= 0 {
        if test1 != 0 || test2 != 0 {
            return true;
        }
        if s1.0 == 0 && s1.1 == 0 {
            let (vx, vy) = (ip2.x - ip1.x, ip2.y - ip1.y);
            let pick = |p: Point| if vx.abs() > vy.abs() { p.x } else { p.y };
            let (mut i, mut j, mut k, mut l) = (pick(ip1), pick(ip2), pick(jp1), pick(jp2));
            if i > j {
                std::mem::swap(&mut i, &mut j);
            }
            if k > l {
                std::mem::swap(&mut k, &mut l);
            }
            return (k >= i && k <= j) || (i >= k && i <= l);
        }
    }
    false
}

impl Layer {
    /// `fillLocator`.
    fn fill_locator(&self, grid: &mut NodeGrid, bbox: &BBox) {
        for &r in &self.roots {
            self.visit_nodes(r, &mut |n| insert(grid, self, n, bbox));
        }
    }

    /// `generateNewTrees`: until every sample of the overhang is within the
    /// supporting radius of a branch, the next one gets a branch to the
    /// best grounding (a tree or the outlines).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn generate_new_trees(
        &mut self,
        overhang: &Paths,
        outlines: &Paths,
        bbox: &BBox,
        locator: &Grid,
        supporting_radius: i64,
        wall_supporting_radius: i64,
    ) {
        let mut field = DistanceField::new(supporting_radius, *bbox, overhang);
        let mut nodes = NodeGrid::new();
        self.fill_locator(&mut nodes, bbox);
        let mut idx = 0;
        while let Some((loc, i)) = field.next_point(idx) {
            idx = i;
            let ground = self.best_grounding(loc, outlines, bbox, locator, supporting_radius, wall_supporting_radius, &nodes, None);
            let (child, root) = self.attach(loc, ground);
            insert(&mut nodes, self, child, bbox);
            if let Some(r) = root {
                insert(&mut nodes, self, r, bbox);
            }
            let from = match ground {
                Grounding::Tree(t) => self.location(t),
                Grounding::Boundary(b) => b,
            };
            field.update(from, loc);
            // The sample under the new leaf always goes (Bambu would loop).
            field.erase(i);
        }
    }

    /// `getBestGroundingLocation`: the closest point of the outlines, or a
    /// tree node nearer by weighted distance that a straight branch reaches
    /// without crossing the outlines (only for points farther than
    /// `wall_supporting_radius` from them).
    #[allow(clippy::too_many_arguments)]
    fn best_grounding(
        &self,
        unsupported: Point,
        outlines: &Paths,
        bbox: &BBox,
        locator: &Grid,
        supporting_radius: i64,
        wall_supporting_radius: i64,
        nodes: &NodeGrid,
        exclude: Option<usize>,
    ) -> Grounding {
        let mut node_location = Point::new(0, 0);
        let mut d2 = f64::MAX;
        for c in outlines {
            if c.len() > 2 {
                let mut prev = c[c.len() - 1];
                for &p2 in c {
                    let (d, closest) = dist2_to_segment(prev, p2, unsupported);
                    if d < d2 {
                        d2 = d;
                        node_location = closest;
                    }
                    prev = p2;
                }
            }
        }
        let within = norm(node_location, unsupported) as i64;
        let mut current = within;
        let mut sub_tree = None;
        if current >= wall_supporting_radius {
            let r = current.min(within);
            let lo = to_grid_point(Point::new(unsupported.x - r, unsupported.y - r), bbox);
            let hi = to_grid_point(Point::new(unsupported.x + r + LOCATOR_CELL_SIZE, unsupported.y + r + LOCATOR_CELL_SIZE), bbox);
            let mut excluded = Vec::new();
            if let Some(e) = exclude {
                self.mark_offspring(e, &mut excluded);
            }
            // Row by row (Bambu's parallel search picks the same: the first
            // cell, then the first node, of the smallest distance).
            for gy in lo.1..hi.1 {
                for gx in lo.0..hi.0 {
                    let Some(cell) = nodes.get(&(gx, gy)) else { continue };
                    for &cand in cell {
                        if excluded.get(cand).copied().unwrap_or(false) {
                            continue;
                        }
                        let d = self.weighted_distance(cand, unsupported, supporting_radius);
                        if d < current && !collides(unsupported, self.location(cand), locator) {
                            current = d;
                            sub_tree = Some(cand);
                        }
                    }
                }
            }
        }
        match sub_tree {
            Some(t) => Grounding::Tree(t),
            None => Grounding::Boundary(node_location),
        }
    }

    /// `attach`: the new leaf and, when it starts on the outlines, its new
    /// root.
    fn attach(&mut self, unsupported: Point, ground: Grounding) -> (usize, Option<usize>) {
        match ground {
            Grounding::Boundary(b) => {
                let root = self.create(b, Some(b));
                let child = self.add_child_at(root, unsupported);
                self.roots.push(root);
                (child, Some(root))
            }
            Grounding::Tree(t) => (self.add_child_at(t, unsupported), None),
        }
    }

    /// `reconnectRoots`: the trees that came down from the layer above
    /// either keep their foot on the outlines or are re-rooted to the
    /// nearest wall or tree.
    pub(super) fn reconnect_roots(
        &mut self,
        to_reconnect: &[usize],
        outlines: &Paths,
        bbox: &BBox,
        locator: &Grid,
        supporting_radius: i64,
        wall_supporting_radius: i64,
    ) {
        const TREE_CONNECTING_IGNORE_OFFSET: i64 = 100;
        let mut nodes = NodeGrid::new();
        self.fill_locator(&mut nodes, bbox);
        let within_max_dist = locator.resolution() * 2;
        for &root in to_reconnect {
            let Some(it) = self.roots.iter().position(|&r| r == root) else { continue };
            let p = self.location(root);
            if let Some(g) = self.nodes[root].last_grounding
                && g != p
                && let Some(np) = line_segment_polygons_intersection(p, g, locator, within_max_dist)
            {
                let new_root = self.create(np, Some(np));
                self.add_child(root, new_root);
                self.reroot(new_root, None);
                insert(&mut nodes, self, new_root, bbox);
                self.roots[it] = new_root;
                continue;
            }
            let ignore_width = wall_supporting_radius - TREE_CONNECTING_IGNORE_OFFSET;
            match self.best_grounding(p, outlines, bbox, locator, supporting_radius, ignore_width, &nodes, Some(root)) {
                Grounding::Boundary(b) => {
                    if b == p {
                        continue;
                    }
                    let new_root = self.create(b, Some(b));
                    let attach = self.closest_node(root, b);
                    self.reroot(attach, None);
                    self.add_child(new_root, attach);
                    insert(&mut nodes, self, new_root, bbox);
                    self.roots[it] = new_root;
                }
                Grounding::Tree(t) => {
                    let attach = self.closest_node(root, self.location(t));
                    self.reroot(attach, None);
                    self.add_child(t, attach);
                    self.roots.swap_remove(it);
                }
            }
        }
    }

    /// `convertToLines`: every tree as polylines, clipped to
    /// `limit_to_outline`.
    pub(crate) fn convert_to_lines(&self, limit_to_outline: &Paths, line_overlap: i64, rng: &mut MsvcRand) -> Paths {
        if self.roots.is_empty() {
            return Paths::new();
        }
        let mut lines = Paths::new();
        for &r in &self.roots {
            self.convert_to_polylines(r, &mut lines, line_overlap, rng);
        }
        nudl_geom::clip_polylines(&lines, limit_to_outline)
    }
}
