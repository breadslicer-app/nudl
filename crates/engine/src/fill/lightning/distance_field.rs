//! `FillLightning::DistanceField`: the overhang of a layer sampled on a
//! grid; each sample still to be supported, sorted by its distance to the
//! overhang's edge (outside in, within one radius in a hash order).

use nudl_geom::{Paths, Point};

use super::{BBox, dist2_to_segment, extents, msvc_stable_sort, point_hash};

/// `radius_per_cell_size`.
const RADIUS_PER_CELL_SIZE: i64 = 6;

#[derive(Clone, Copy, Debug)]
struct Cell {
    loc: Point,
    dist_to_boundary: i64,
}

/// `UnsupportedPointsGrid`: the sample of each grid cell.
#[derive(Debug, Default)]
struct PointsGrid {
    min: Point,
    max: Point,
    size_x: i64,
    data: Vec<usize>,
    erased: Vec<bool>,
}

impl PointsGrid {
    fn new(points: &[Cell], to_grid: impl Fn(Point) -> Point) -> Self {
        if points.is_empty() {
            return Self::default();
        }
        let mut bb = BBox::UNDEFINED;
        for c in points {
            bb.merge_point(c.loc);
        }
        let (min, max) = (to_grid(bb.min), to_grid(bb.max));
        let size_x = max.x - min.x + 1;
        let size_y = max.y - min.y + 1;
        let n = (size_x * size_y) as usize;
        let mut g = Self {
            min,
            max,
            size_x,
            data: vec![usize::MAX; n],
            erased: vec![true; n],
        };
        for (i, c) in points.iter().enumerate() {
            let k = g.flat(to_grid(c.loc));
            g.data[k] = i;
            g.erased[k] = false;
        }
        g
    }

    fn contains(&self, p: Point) -> bool {
        !self.data.is_empty() && p.x >= self.min.x && p.x <= self.max.x && p.y >= self.min.y && p.y <= self.max.y
    }

    fn flat(&self, p: Point) -> usize {
        ((p.y - self.min.y) * self.size_x + (p.x - self.min.x)) as usize
    }

    fn find(&self, p: Point) -> Option<usize> {
        if !self.contains(p) {
            return None;
        }
        let k = self.flat(p);
        (!self.erased[k]).then_some(self.data[k])
    }

    fn mark_erased(&mut self, p: Point) {
        if self.contains(p) {
            let k = self.flat(p);
            self.erased[k] = true;
        }
    }
}

/// The samples of a layer's overhang still to be supported.
pub(crate) struct DistanceField {
    cell_size: i64,
    radius: i64,
    radius2: i64,
    points: Vec<Cell>,
    erased: Vec<bool>,
    /// `m_unsupported_points_bbox`: the layer's infill outline box.
    bbox: BBox,
    grid: PointsGrid,
}

impl DistanceField {
    pub(crate) fn new(radius: i64, outlines_bbox: BBox, overhang: &Paths) -> Self {
        let cell_size = radius / RADIUS_PER_CELL_SIZE;
        let overhang_bbox = extents(overhang);
        let mut points: Vec<Cell> = Vec::new();
        if !overhang.is_empty() && cell_size > 0 {
            // `offset2_ex_2(union_ex_2(overhang), -cell / 2, cell / 2)`
            // (Clipper2, round joins, simplified in between): drops the
            // dangling lines `sample_grid_pattern` cannot slice.
            let half = (cell_size / 2) as f64;
            let first = nudl_geom::offset_round(&nudl_geom::union(overhang), -half, 0.0);
            let first = nudl_geom::simplify(&first, super::SCALED_EPSILON as f64, true);
            let expolys = nudl_geom::union_ex(&nudl_geom::offset_round(&first, half, 0.0));
            for ex in &expolys {
                for sp in crate::fill::rectilinear::sample_grid_pattern(ex, cell_size, overhang_bbox.min.x, overhang_bbox.max.x) {
                    let mut d2 = f64::MAX;
                    for c in std::iter::once(&ex.contour).chain(ex.holes.iter()) {
                        if c.len() > 2 {
                            let mut prev = c[c.len() - 1];
                            for &p2 in c {
                                d2 = d2.min(dist2_to_segment(prev, p2, sp).0);
                                prev = p2;
                            }
                        }
                    }
                    points.push(Cell {
                        loc: sp,
                        dist_to_boundary: d2.sqrt() as i64,
                    });
                }
            }
        }
        // Not a strict weak order (its two keys mix): Bambu's MSVC
        // `std::stable_sort`, reproduced as it merges.
        msvc_stable_sort(&mut points, |a, b| {
            const PRIME_FOR_HASH: u64 = 191;
            if (b.dist_to_boundary - a.dist_to_boundary).abs() > radius {
                a.dist_to_boundary < b.dist_to_boundary
            } else {
                point_hash(a.loc) % PRIME_FOR_HASH < point_hash(b.loc) % PRIME_FOR_HASH
            }
        });
        let bbox_min = outlines_bbox.min;
        let to_grid = |p: Point| Point::new((p.x - bbox_min.x) / cell_size.max(1), (p.y - bbox_min.y) / cell_size.max(1));
        let grid = PointsGrid::new(&points, to_grid);
        let erased = vec![false; points.len()];
        Self {
            cell_size: cell_size.max(1),
            radius,
            radius2: radius * radius,
            points,
            erased,
            bbox: outlines_bbox,
            grid,
        }
    }

    fn to_grid(&self, p: Point) -> Point {
        Point::new((p.x - self.bbox.min.x) / self.cell_size, (p.y - self.bbox.min.y) / self.cell_size)
    }

    fn grid_to_point(&self, p: Point) -> Point {
        Point::new(p.x * self.cell_size + self.bbox.min.x, p.y * self.cell_size + self.bbox.min.y)
    }

    /// `tryGetNextPoint`: the first sample from `start` still unsupported.
    pub(crate) fn next_point(&self, start: usize) -> Option<(Point, usize)> {
        (start..self.points.len()).find(|&i| !self.erased[i]).map(|i| (self.points[i].loc, i))
    }

    /// Marks sample `i` supported.
    pub(crate) fn erase(&mut self, i: usize) {
        if !self.erased[i] {
            self.erased[i] = true;
            let addr = self.to_grid(self.points[i].loc);
            self.grid.mark_erased(addr);
        }
    }

    /// `update`: the samples within the radius of the new leaf are
    /// supported now.
    pub(crate) fn update(&mut self, to_node: Point, added_leaf: Point) {
        let (vx, vy) = ((added_leaf.x - to_node.x) as f64, (added_leaf.y - to_node.y) as f64);
        let l2 = vx * vx + vy * vy;
        let r = self.radius as f64;
        let (ex, ey) = (-vy * r / l2.sqrt(), vx * r / l2.sqrt());
        let mut grid = {
            let d = self.radius;
            let ie = Point::new(ex as i64, ey as i64);
            let mut g = BBox::from_corners(Point::new(added_leaf.x - d, added_leaf.y - d), Point::new(added_leaf.x + d, added_leaf.y + d));
            g.merge_point(Point::new(to_node.x - ie.x, to_node.y - ie.y));
            g.merge_point(Point::new(to_node.x + ie.x, to_node.y + ie.y));
            g.merge_point(Point::new(added_leaf.x - ie.x, added_leaf.y - ie.y));
            g.merge_point(Point::new(added_leaf.x + ie.x, added_leaf.y + ie.y));
            g.min = Point::new(g.min.x.max(self.bbox.min.x), g.min.y.max(self.bbox.min.y));
            g.max = Point::new(g.max.x.min(self.bbox.max.x), g.max.y.min(self.bbox.max.y));
            g
        };
        grid.min = self.to_grid(grid.min);
        grid.max = self.to_grid(grid.max);
        for gy in grid.min.y..=grid.max.y {
            for gx in grid.min.x..=grid.max.x {
                let addr = Point::new(gx, gy);
                let loc = self.grid_to_point(addr);
                let (lx, ly) = ((loc.x - added_leaf.x) as i128, (loc.y - added_leaf.y) as i128);
                if lx * lx + ly * ly > self.radius2 as i128 {
                    // Outside the circle at the new leaf: inside the turned
                    // rectangle (which Bambu tests against ±1 unit)?
                    let (wx, wy) = ((loc.x - to_node.x) as f64, (loc.y - to_node.y) as f64);
                    let d = vx * wx + vy * wy;
                    if d >= 0.0 && d <= l2 {
                        let d = ex * wx + ey * wy;
                        if !(-1.0..=1.0).contains(&d) {
                            continue;
                        }
                    }
                }
                if let Some(i) = self.grid.find(addr) {
                    let c = self.points[i].loc;
                    let (cx, cy) = ((c.x - added_leaf.x) as i128, (c.y - added_leaf.y) as i128);
                    if cx * cx + cy * cy <= self.radius2 as i128 {
                        self.erased[i] = true;
                        self.grid.mark_erased(addr);
                    }
                }
            }
        }
    }
}
