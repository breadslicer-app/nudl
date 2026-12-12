//! libslic3r's `EdgeGrid::Grid`, the parts the lightning infill uses: the
//! polygons' segments rasterised into square cells, and the walk along a
//! line through those cells. Its bounding box grows by 16 units on every
//! `create` (as Bambu's does: the generator re-creates one grid per layer).

use nudl_geom::{Path, Paths, Point};

use super::BBox;

/// Cells of `resolution` units holding the segments that cross them.
#[derive(Clone, Debug)]
pub(crate) struct Grid {
    bbox: BBox,
    resolution: i64,
    rows: i64,
    cols: i64,
    contours: Vec<Path>,
    /// `(begin, end)` into `data`, per cell (row major).
    cells: Vec<(u32, u32)>,
    /// `(contour, segment)` of each segment in a cell.
    data: Vec<(u32, u32)>,
}

impl Grid {
    pub(crate) fn new(bbox: BBox) -> Self {
        Self {
            bbox,
            resolution: 1,
            rows: 0,
            cols: 0,
            contours: Vec::new(),
            cells: Vec::new(),
            data: Vec::new(),
        }
    }

    pub(crate) fn bbox(&self) -> BBox {
        self.bbox
    }

    pub(crate) fn set_bbox(&mut self, bbox: BBox) {
        self.bbox = bbox;
    }

    /// The closed contours the grid was made from.
    pub(crate) fn contours(&self) -> &[Path] {
        &self.contours
    }

    pub(crate) fn resolution(&self) -> i64 {
        self.resolution
    }

    /// `Grid::create(const Polygons&, coord_t)`: closed contours.
    pub(crate) fn create(&mut self, polygons: &Paths, resolution: i64) {
        self.contours = polygons.iter().filter(|p| !p.is_empty()).cloned().collect();
        // `create_from_m_contours`.
        for c in &self.contours {
            for &p in c {
                self.bbox.merge_point(p);
            }
        }
        let eps = 16;
        self.bbox.min = Point::new(self.bbox.min.x - eps, self.bbox.min.y - eps);
        self.bbox.max = Point::new(self.bbox.max.x + eps, self.bbox.max.y + eps);
        self.resolution = resolution;
        self.cols = (self.bbox.max.x - self.bbox.min.x + resolution - 1) / resolution;
        self.rows = (self.bbox.max.y - self.bbox.min.y + resolution - 1) / resolution;
        let n = (self.rows.max(0) * self.cols.max(0)) as usize;
        self.cells = vec![(0, 0); n];
        // Count the segments per cell.
        let mut counts = vec![0u32; n];
        for c in &self.contours {
            for j in 0..c.len() {
                let (a, b) = (c[j], c[(j + 1) % c.len()]);
                self.visit_cells_intersecting_line(a, b, |iy, ix| {
                    if let Some(k) = self.cell_index(iy, ix) {
                        counts[k] += 1;
                    }
                    true
                });
            }
        }
        let mut cnt = 0u32;
        for (cell, &k) in self.cells.iter_mut().zip(&counts) {
            *cell = (cnt, cnt);
            cnt += k;
        }
        let mut data = vec![(u32::MAX, u32::MAX); cnt as usize];
        let mut ends: Vec<u32> = self.cells.iter().map(|c| c.0).collect();
        for (i, c) in self.contours.iter().enumerate() {
            for j in 0..c.len() {
                let (a, b) = (c[j], c[(j + 1) % c.len()]);
                self.visit_cells_intersecting_line(a, b, |iy, ix| {
                    if let Some(k) = self.cell_index(iy, ix) {
                        data[ends[k] as usize] = (i as u32, j as u32);
                        ends[k] += 1;
                    }
                    true
                });
            }
        }
        for (cell, e) in self.cells.iter_mut().zip(ends) {
            cell.1 = e;
        }
        self.data = data;
    }

    fn cell_index(&self, iy: i64, ix: i64) -> Option<usize> {
        (iy >= 0 && ix >= 0 && iy < self.rows && ix < self.cols).then(|| (iy * self.cols + ix) as usize)
    }

    /// The segments in cell `(row, col)` (none outside the grid).
    pub(crate) fn cell_data(&self, row: i64, col: i64) -> &[(u32, u32)] {
        match self.cell_index(row, col) {
            Some(k) => {
                let (b, e) = self.cells[k];
                &self.data[b as usize..e as usize]
            }
            None => &[],
        }
    }

    /// The end points of a segment.
    pub(crate) fn segment(&self, (c, s): (u32, u32)) -> (Point, Point) {
        let c = &self.contours[c as usize];
        let s = s as usize;
        (c[s], c[(s + 1) % c.len()])
    }

    /// `visit_cells_intersecting_line`: calls `visitor(row, col)` for each
    /// cell the segment `p1`-`p2` crosses, from `p1`; stops when it returns
    /// false.
    pub(crate) fn visit_cells_intersecting_line(&self, p1: Point, p2: Point, mut visitor: impl FnMut(i64, i64) -> bool) {
        let r = self.resolution;
        let p1 = Point::new(p1.x - self.bbox.min.x, p1.y - self.bbox.min.y);
        let p2 = Point::new(p2.x - self.bbox.min.x, p2.y - self.bbox.min.y);
        self.visit_impl((p1.x / r, p1.y / r, p1), (p2.x / r, p2.y / r, p2), &mut visitor);
    }

    /// [`Self::visit_cells_intersecting_line`] with `need_consider_eps`: an
    /// end within `10 * EPSILON` of a cell border also starts (or ends) a
    /// walk from the cell on the other side, so a line along a border sees
    /// both rows. Cells can be visited more than once.
    pub(crate) fn visit_cells_intersecting_line_eps(
        &self,
        p1: Point,
        p2: Point,
        mut visitor: impl FnMut(i64, i64) -> bool,
    ) {
        let r = self.resolution;
        let p1 = Point::new(p1.x - self.bbox.min.x, p1.y - self.bbox.min.y);
        let p2 = Point::new(p2.x - self.bbox.min.x, p2.y - self.bbox.min.y);
        // `scale_(10 * EPSILON)`; `coord_t((value + eps) / m_resolution)`.
        let eps = 1000.0;
        let upper = |v: i64| ((v as f64 + eps) / r as f64) as i64;
        let lower = |v: i64| ((v as f64 - eps) / r as f64) as i64;
        let ends = |p: Point| {
            let (ix, iy) = (p.x / r, p.y / r);
            let mut out = vec![(ix, iy, p)];
            if upper(p.x) != ix {
                out.push((upper(p.x), iy, Point::new((p.x as f64 + eps) as i64, p.y)));
            }
            if lower(p.x) != ix {
                out.push((lower(p.x), iy, Point::new((p.x as f64 - eps) as i64, p.y)));
            }
            if upper(p.y) != iy {
                out.push((ix, upper(p.y), Point::new(p.x, (p.y as f64 + eps) as i64)));
            }
            if lower(p.y) != iy {
                out.push((ix, lower(p.y), Point::new(p.x, (p.y as f64 - eps) as i64)));
            }
            out
        };
        let (starts, finishes) = (ends(p1), ends(p2));
        for &start in &starts {
            for &end in &finishes {
                self.visit_impl(start, end, &mut visitor);
            }
        }
    }

    /// `visit_intersect_line_impl`: the walk from cell `(ix, iy)` holding
    /// `p1` to cell `(ixb, iyb)` holding `p2` (grid coordinates).
    fn visit_impl(
        &self,
        (mut ix, mut iy, p1): (i64, i64, Point),
        (ixb, iyb, p2): (i64, i64, Point),
        visitor: &mut impl FnMut(i64, i64) -> bool,
    ) {
        let r = self.resolution;
        // Bambu asserts that both ends are in
        // the grid; a walk that would miss its end cell stops after as many
        // steps as cells lie between them.
        if !visitor(iy, ix) || (ix == ixb && iy == iyb) {
            return;
        }
        let mut steps = (ixb - ix).abs() + (iyb - iy).abs() + 1;
        let dx = (p2.x - p1.x).abs();
        let dy = (p2.y - p1.y).abs();
        if p1.x < p2.x {
            let mut ex = ((ix + 1) * r - p1.x) * dy;
            if p1.y < p2.y {
                let mut ey = ((iy + 1) * r - p1.y) * dx;
                loop {
                    if ex < ey {
                        ey -= ex;
                        ex = dy * r;
                        ix += 1;
                    } else if ex == ey {
                        ex = dy * r;
                        ey = dx * r;
                        ix += 1;
                        iy += 1;
                    } else {
                        ex -= ey;
                        ey = dx * r;
                        iy += 1;
                    }
                    steps -= 1;
                    if !visitor(iy, ix) || (ix == ixb && iy == iyb) || steps <= 0 {
                        return;
                    }
                }
            } else {
                let mut ey = (p1.y - iy * r) * dx;
                loop {
                    if ex <= ey {
                        ey -= ex;
                        ex = dy * r;
                        ix += 1;
                    } else {
                        ex -= ey;
                        ey = dx * r;
                        iy -= 1;
                    }
                    steps -= 1;
                    if !visitor(iy, ix) || (ix == ixb && iy == iyb) || steps <= 0 {
                        return;
                    }
                }
            }
        } else {
            let mut ex = (p1.x - ix * r) * dy;
            if p1.y < p2.y {
                let mut ey = ((iy + 1) * r - p1.y) * dx;
                loop {
                    if ex < ey {
                        ey -= ex;
                        ex = dy * r;
                        ix -= 1;
                    } else {
                        ex -= ey;
                        ey = dx * r;
                        iy += 1;
                    }
                    steps -= 1;
                    if !visitor(iy, ix) || (ix == ixb && iy == iyb) || steps <= 0 {
                        return;
                    }
                }
            } else {
                let mut ey = (p1.y - iy * r) * dx;
                loop {
                    if ex < ey {
                        ey -= ex;
                        ex = dy * r;
                        ix -= 1;
                    } else if ex == ey {
                        // The lower edge of a cell belongs to the cell.
                        if dx > 0 {
                            ex = dy * r;
                            ix -= 1;
                        }
                        if dy > 0 {
                            ey = dx * r;
                            iy -= 1;
                        }
                    } else {
                        ex -= ey;
                        ey = dx * r;
                        iy -= 1;
                    }
                    steps -= 1;
                    if !visitor(iy, ix) || (ix == ixb && iy == iyb) || steps <= 0 {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: i64, y0: i64, s: i64) -> Path {
        vec![Point::new(x0, y0), Point::new(x0 + s, y0), Point::new(x0 + s, y0 + s), Point::new(x0, y0 + s)]
    }

    #[test]
    fn segments_land_in_the_cells_they_cross() {
        let mut g = Grid::new(BBox::UNDEFINED);
        g.create(&vec![square(0, 0, 10_000)], 1000);
        // The bottom edge runs through the first row.
        let mut seen = Vec::new();
        for ix in 0..g.cols {
            for &s in g.cell_data(0, ix) {
                seen.push(s);
            }
        }
        assert!(seen.contains(&(0, 0)));
        // A line across the square meets both vertical edges.
        let mut hit = std::collections::BTreeSet::new();
        g.visit_cells_intersecting_line(Point::new(-5, 5000), Point::new(10_005, 5000), |iy, ix| {
            for &s in g.cell_data(iy, ix) {
                hit.insert(s.1);
            }
            true
        });
        assert!(hit.contains(&1) && hit.contains(&3), "{hit:?}");
    }
}
