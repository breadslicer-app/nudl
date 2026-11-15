//! Travel decisions, as Bambu Studio makes them (`GCode::needs_retraction`,
//! `RetractWhenCrossingPerimeters`, `GCodeWriter` lifts):
//!
//! 1. A travel shorter than `retraction_minimum_travel` never retracts.
//! 2. Leaving an outer wall always retracts (Bambu: last extrusion role is a
//!    perimeter other than the inner wall).
//! 3. With `reduce_infill_retraction_mode` (Enabled, or Auto with a filament
//!    of low or unknown metal stickiness) and sparse infill on, a travel to
//!    something that is not a wall skips the retraction when it stays inside
//!    the layer's internal regions, crosses no wall and no region border,
//!    and does not run within `inner_wall_line_width` of a wall for
//!    `retraction_minimum_travel` or more in one go.
//! 4. Everything else retracts.
//!
//! A retraction lifts by `z_hop`. With "Auto Lift" the lift is a spiral when
//! the first part of the travel passes over an overhang of the last 0.4 mm
//! of layers, and a slope otherwise; the layer change lifts in a spiral
//! right away.

use nudl_engine::Role;
use nudl_geom::{Path, Paths, Point, SCALE};

/// Bambu's slope of a lift: 3°.
pub(crate) const SLOPE_DEG: f64 = 3.0;

/// How a retraction lifts the nozzle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lift {
    Normal,
    Slope,
    Spiral,
}

/// The `z_hop_types` option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZHopType {
    Auto,
    Normal,
    Slope,
    Spiral,
}

impl ZHopType {
    pub(crate) fn parse(s: Option<&str>) -> Self {
        match s {
            Some("Normal Lift") => ZHopType::Normal,
            Some("Slope Lift") => ZHopType::Slope,
            Some("Spiral Lift") => ZHopType::Spiral,
            _ => ZHopType::Auto,
        }
    }

    /// The lift of a travel retraction; `over_overhang` is only asked for Auto.
    pub(crate) fn travel_lift(self, over_overhang: impl FnOnce() -> bool) -> Lift {
        match self {
            ZHopType::Auto => {
                if over_overhang() {
                    Lift::Spiral
                } else {
                    Lift::Slope
                }
            }
            ZHopType::Normal => Lift::Normal,
            ZHopType::Slope => Lift::Slope,
            ZHopType::Spiral => Lift::Spiral,
        }
    }

    /// The lift at a layer change (Bambu's `auto_lift_type`).
    pub(crate) fn layer_change_lift(self) -> Lift {
        match self {
            ZHopType::Normal => Lift::Normal,
            _ => Lift::Spiral,
        }
    }
}

/// The retraction options, resolved once.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rules {
    pub(crate) min_travel: f64,
    /// Rule 3 applies.
    pub(crate) reduce_infill: bool,
    /// How close to a wall counts as along it, mm.
    pub(crate) wall_proximity: f64,
}

impl Rules {
    /// Whether a travel `from` → `to` (mm) needs a retraction.
    pub(crate) fn needs_retraction(
        &self,
        index: &LayerIndex,
        from: (f64, f64),
        to: (f64, f64),
        last_role: Option<Role>,
        next_role: Role,
    ) -> bool {
        let len = (to.0 - from.0).hypot(to.1 - from.1);
        if len < self.min_travel {
            return false;
        }
        if matches!(last_role, Some(Role::OuterWall | Role::OverhangWall)) {
            return true;
        }
        if self.reduce_infill
            && !is_wall(next_role)
            && index.inside(from)
            && index.inside(to)
            && !index.crosses(from, to)
            && !index.near_walls_too_long(from, to, self.wall_proximity, self.min_travel)
        {
            return false;
        }
        true
    }
}

/// Whether the segment `from` → `to` lies inside one of `islands` (Bambu's
/// `support_island.contains(travel)`): both ends inside it and no crossing
/// of its rings.
pub(crate) fn inside_one_island(islands: &[nudl_geom::ExPolygon], from: Point, to: Point) -> bool {
    let cross = |a: Point, b: Point, c: Point, d: Point| -> bool {
        let o = |p: Point, q: Point, r: Point| -> i128 {
            let v = i128::from(q.x - p.x) * i128::from(r.y - p.y) - i128::from(q.y - p.y) * i128::from(r.x - p.x);
            v.signum()
        };
        let (d1, d2, d3, d4) = (o(a, b, c), o(a, b, d), o(c, d, a), o(c, d, b));
        d1 * d2 < 0 && d3 * d4 < 0
    };
    islands.iter().any(|isl| {
        if !nudl_geom::contains(isl, from) || !nudl_geom::contains(isl, to) {
            return false;
        }
        std::iter::once(&isl.contour).chain(isl.holes.iter()).all(|ring| {
            let n = ring.len();
            (0..n).all(|i| !cross(from, to, ring[i], ring[(i + 1) % n]))
        })
    })
}

/// Bambu's `is_perimeter`.
pub(crate) fn is_wall(r: Role) -> bool {
    matches!(r, Role::OuterWall | Role::InnerWall | Role::OverhangWall)
}

/// Walls and internal-region borders of one layer, in a uniform grid, plus
/// the internal rings for point-in-region tests. Millimetres.
#[derive(Debug, Default)]
pub(crate) struct LayerIndex {
    segs: Vec<[f64; 4]>,
    cell: f64,
    ox: f64,
    oy: f64,
    cols: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
    /// Internal rings with their bounds `(min x, min y, max x, max y)`.
    rings: Vec<Ring>,
}

/// A closed ring (mm) and its bounds `[min x, min y, max x, max y]`.
type Ring = ([f64; 4], Vec<(f64, f64)>);

const CELL_MM: f64 = 1.0;

fn mm(p: Point) -> (f64, f64) {
    (p.x as f64 / SCALE, p.y as f64 / SCALE)
}

impl LayerIndex {
    /// Indexes the walls among `paths` and the borders of `internal`.
    pub(crate) fn build<'p>(walls: impl Iterator<Item = (&'p Path, bool)>, internal: &Paths) -> Self {
        let mut segs: Vec<[f64; 4]> = Vec::new();
        let mut push_ring = |pts: &Path, closed: bool| {
            if pts.len() < 2 {
                return;
            }
            for w in pts.windows(2) {
                let (a, b) = (mm(w[0]), mm(w[1]));
                segs.push([a.0, a.1, b.0, b.1]);
            }
            if closed {
                let (a, b) = (mm(pts[pts.len() - 1]), mm(pts[0]));
                segs.push([a.0, a.1, b.0, b.1]);
            }
        };
        for (p, closed) in walls {
            push_ring(p, closed);
        }
        for r in internal {
            push_ring(r, true);
        }
        let rings = internal
            .iter()
            .filter(|r| r.len() >= 3)
            .map(|r| {
                let pts: Vec<(f64, f64)> = r.iter().map(|&p| mm(p)).collect();
                let mut bb = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
                for &(x, y) in &pts {
                    bb = [bb[0].min(x), bb[1].min(y), bb[2].max(x), bb[3].max(y)];
                }
                (bb, pts)
            })
            .collect();
        let mut idx = LayerIndex {
            segs,
            cell: CELL_MM,
            rings,
            ..LayerIndex::default()
        };
        idx.build_grid();
        idx
    }

    fn build_grid(&mut self) {
        if self.segs.is_empty() {
            return;
        }
        let mut bb = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for s in &self.segs {
            bb = [
                bb[0].min(s[0]).min(s[2]),
                bb[1].min(s[1]).min(s[3]),
                bb[2].max(s[0]).max(s[2]),
                bb[3].max(s[1]).max(s[3]),
            ];
        }
        self.ox = bb[0] - self.cell;
        self.oy = bb[1] - self.cell;
        self.cols = (((bb[2] - self.ox) / self.cell) as usize + 2).max(1);
        self.rows = (((bb[3] - self.oy) / self.cell) as usize + 2).max(1);
        self.cells = vec![Vec::new(); self.cols * self.rows];
        for (i, s) in self.segs.iter().enumerate() {
            let (c0, r0) = self.cell_of(s[0].min(s[2]), s[1].min(s[3]));
            let (c1, r1) = self.cell_of(s[0].max(s[2]), s[1].max(s[3]));
            for r in r0..=r1 {
                for c in c0..=c1 {
                    self.cells[r * self.cols + c].push(i as u32);
                }
            }
        }
    }

    fn cell_of(&self, x: f64, y: f64) -> (usize, usize) {
        let c = ((x - self.ox) / self.cell).floor().max(0.0) as usize;
        let r = ((y - self.oy) / self.cell).floor().max(0.0) as usize;
        (c.min(self.cols.saturating_sub(1)), r.min(self.rows.saturating_sub(1)))
    }

    /// Calls `f` with every segment in the cells overlapping the box; stops
    /// when `f` returns true. Segments may repeat.
    fn any_in_box(&self, x0: f64, y0: f64, x1: f64, y1: f64, mut f: impl FnMut(&[f64; 4]) -> bool) -> bool {
        if self.cells.is_empty() {
            return false;
        }
        let (c0, r0) = self.cell_of(x0, y0);
        let (c1, r1) = self.cell_of(x1, y1);
        for r in r0..=r1 {
            for c in c0..=c1 {
                for &i in &self.cells[r * self.cols + c] {
                    if f(&self.segs[i as usize]) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// True when the travel crosses a wall or region border (touching one at
    /// the travel's own ends does not count).
    pub(crate) fn crosses(&self, a: (f64, f64), b: (f64, f64)) -> bool {
        self.any_in_box(a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1), |s| {
            segments_cross(a, b, (s[0], s[1]), (s[2], s[3]))
        })
    }

    /// Distance from `p` to the nearest indexed segment, capped at `cap`.
    pub(crate) fn distance(&self, p: (f64, f64), cap: f64) -> f64 {
        let mut best = cap;
        self.any_in_box(p.0 - cap, p.1 - cap, p.0 + cap, p.1 + cap, |s| {
            best = best.min(point_segment_distance(p, (s[0], s[1]), (s[2], s[3])));
            false
        });
        best
    }

    /// Inside the internal regions (even-odd over all rings).
    pub(crate) fn inside(&self, p: (f64, f64)) -> bool {
        let mut inside = false;
        for (bb, pts) in &self.rings {
            if p.0 < bb[0] || p.0 > bb[2] || p.1 < bb[1] || p.1 > bb[3] {
                continue;
            }
            let mut j = pts.len() - 1;
            for i in 0..pts.len() {
                let (xi, yi) = pts[i];
                let (xj, yj) = pts[j];
                if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
                    inside = !inside;
                }
                j = i;
            }
        }
        inside
    }

    /// Bambu's `travel_near_perimeters_too_long`: walks the travel and says
    /// whether it stays within `proximity` of a wall for `max_near` or more
    /// in one stretch.
    pub(crate) fn near_walls_too_long(&self, a: (f64, f64), b: (f64, f64), proximity: f64, max_near: f64) -> bool {
        let len = (b.0 - a.0).hypot(b.1 - a.1);
        if proximity <= 0.0 || max_near <= 0.0 || len <= max_near {
            return false;
        }
        let near_step = 0.5 * max_near;
        let cap = proximity + 2.0 * self.cell;
        let (dx, dy) = ((b.0 - a.0) / len, (b.1 - a.1) / len);
        let mut t = 0.0;
        let mut prev_near = false;
        let mut prev_step = 0.0;
        let mut run = 0.0;
        loop {
            let p = (a.0 + dx * t, a.1 + dy * t);
            let d = self.distance(p, cap);
            let near = d <= proximity;
            if near {
                run = if prev_near { run + prev_step } else { 0.0 };
                if run >= max_near {
                    return true;
                }
            } else {
                run = 0.0;
            }
            let step = if near { near_step } else { near_step.max(d - proximity) };
            prev_near = near;
            prev_step = step;
            if t + step > len {
                break;
            }
            t += step;
        }
        false
    }
}

fn cross(o: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

/// Whether segment `a-b` (the travel) crosses segment `c-d` at a point
/// strictly inside `a-b`.
fn segments_cross(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> bool {
    let d1 = cross(c, d, a);
    let d2 = cross(c, d, b);
    let d3 = cross(a, b, c);
    let d4 = cross(a, b, d);
    let eps = 1e-12;
    if ((d1 > eps && d2 < -eps) || (d1 < -eps && d2 > eps)) && ((d3 > eps && d4 < -eps) || (d3 < -eps && d4 > eps)) {
        return true;
    }
    // c or d touching the open travel segment counts as crossing it.
    let on_open = |p: (f64, f64), dp: f64| {
        if dp.abs() > 1e-9 {
            return false;
        }
        let (tx, ty) = (b.0 - a.0, b.1 - a.1);
        let l2 = tx * tx + ty * ty;
        if l2 < 1e-18 {
            return false;
        }
        let t = ((p.0 - a.0) * tx + (p.1 - a.1) * ty) / l2;
        t > 1e-6 && t < 1.0 - 1e-6
    };
    on_open(c, d3) || on_open(d, d4)
}

fn point_segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let l2 = vx * vx + vy * vy;
    let t = if l2 < 1e-18 { 0.0 } else { (((p.0 - a.0) * vx + (p.1 - a.1) * vy) / l2).clamp(0.0, 1.0) };
    let (qx, qy) = (a.0 + vx * t, a.1 + vy * t);
    (p.0 - qx).hypot(p.1 - qy)
}

/// Whether the first `reach` mm of the travel `from` → `to` passes over any
/// of `overhangs` (Bambu's `is_through_overhang`).
pub(crate) fn over_overhang(from: Point, to: Point, reach: f64, overhangs: &[&Paths]) -> bool {
    let len = nudl_geom::dist(from, to) / SCALE;
    let end = if len > reach && len > 0.0 {
        let t = reach / len;
        Point::new(
            from.x + ((to.x - from.x) as f64 * t) as i64,
            from.y + ((to.y - from.y) as f64 * t) as i64,
        )
    } else {
        to
    };
    let pad = SCALE as i64;
    let (lx, ly) = (from.x.min(end.x) - pad, from.y.min(end.y) - pad);
    let (hx, hy) = (from.x.max(end.x) + pad, from.y.max(end.y) + pad);
    let travel: Paths = vec![vec![from, end]];
    overhangs.iter().any(|o| {
        if o.is_empty() {
            return false;
        }
        let (lo, hi) = nudl_geom::bounds_of(o);
        if hi.x < lx || lo.x > hx || hi.y < ly || lo.y > hy {
            return false;
        }
        !nudl_geom::clip_polylines(&travel, o).is_empty()
    })
}

/// Centre offset `(I, J)` for a spiral lift of `dz` at `pos`, trying the
/// given directions in order; `None` when no full circle fits the bed.
pub(crate) fn spiral_offset(pos: (f64, f64), dz: f64, dirs: &[(f64, f64)], bed: [f64; 4]) -> Option<(f64, f64)> {
    let radius = spiral_radius(dz);
    dirs.iter().find_map(|&(dx, dy)| {
        let n = dx.hypot(dy);
        if n < 1e-12 {
            return None;
        }
        let (ox, oy) = (radius * dx / n, radius * dy / n);
        let (cx, cy) = (pos.0 + ox, pos.1 + oy);
        (cx - radius >= bed[0] && cx + radius <= bed[2] && cy - radius >= bed[1] && cy + radius <= bed[3])
            .then_some((ox, oy))
    })
}

/// Bambu's spiral radius: one turn climbing at 3°.
pub(crate) fn spiral_radius(dz: f64) -> f64 {
    dz / (2.0 * std::f64::consts::PI * SLOPE_DEG.to_radians().atan())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn square(x0: f64, y0: f64, s: f64) -> Path {
        vec![
            point_mm(x0, y0),
            point_mm(x0 + s, y0),
            point_mm(x0 + s, y0 + s),
            point_mm(x0, y0 + s),
        ]
    }

    /// A 20 mm square island: outer wall at the edge, inner wall 0.45 in,
    /// internal region = the whole outline.
    fn island() -> LayerIndex {
        let outer = square(0.0, 0.0, 20.0);
        let inner = square(0.45, 0.45, 19.1);
        let walls = [(&outer, true), (&inner, true)];
        LayerIndex::build(walls.into_iter(), &vec![square(0.0, 0.0, 20.0)])
    }

    fn rules() -> Rules {
        Rules {
            min_travel: 1.0,
            reduce_infill: true,
            wall_proximity: 0.45,
        }
    }

    #[test]
    fn short_travel_never_retracts() {
        let idx = island();
        assert!(!rules().needs_retraction(&idx, (5.0, 5.0), (5.5, 5.0), Some(Role::OuterWall), Role::InnerWall));
    }

    #[test]
    fn travel_inside_infill_skips_the_retraction() {
        let idx = island();
        assert!(!rules().needs_retraction(
            &idx,
            (5.0, 5.0),
            (15.0, 12.0),
            Some(Role::SparseInfill),
            Role::SparseInfill
        ));
    }

    #[test]
    fn travel_to_a_wall_or_without_reduce_retracts() {
        let idx = island();
        assert!(rules().needs_retraction(&idx, (5.0, 5.0), (15.0, 12.0), Some(Role::SparseInfill), Role::InnerWall));
        let mut r = rules();
        r.reduce_infill = false;
        assert!(r.needs_retraction(&idx, (5.0, 5.0), (15.0, 12.0), Some(Role::SparseInfill), Role::SparseInfill));
    }

    #[test]
    fn crossing_a_wall_retracts() {
        // Two islands side by side; travel from one to the other.
        let a_out = square(0.0, 0.0, 10.0);
        let b_out = square(15.0, 0.0, 10.0);
        let walls = [(&a_out, true), (&b_out, true)];
        let internal = vec![square(0.0, 0.0, 10.0), square(15.0, 0.0, 10.0)];
        let idx = LayerIndex::build(walls.into_iter(), &internal);
        assert!(idx.crosses((5.0, 5.0), (20.0, 5.0)));
        assert!(rules().needs_retraction(&idx, (5.0, 5.0), (20.0, 5.0), Some(Role::SparseInfill), Role::SparseInfill));
    }

    #[test]
    fn leaving_the_outer_wall_retracts() {
        let idx = island();
        assert!(rules().needs_retraction(&idx, (5.0, 5.0), (15.0, 12.0), Some(Role::OuterWall), Role::SparseInfill));
    }

    #[test]
    fn running_along_a_wall_retracts() {
        let idx = island();
        // 0.2 mm inside the inner wall, 10 mm along it.
        assert!(idx.near_walls_too_long((3.0, 0.65), (13.0, 0.65), 0.45, 1.0));
        assert!(rules().needs_retraction(&idx, (3.0, 0.65), (13.0, 0.65), Some(Role::SparseInfill), Role::SparseInfill));
        // Straight across the middle is not along a wall.
        assert!(!idx.near_walls_too_long((3.0, 10.0), (17.0, 10.0), 0.45, 1.0));
    }

    #[test]
    fn spiral_fits_the_bed_or_falls_back() {
        let bed = [0.0, 0.0, 256.0, 256.0];
        let r = spiral_radius(0.4);
        assert!((r - 1.2163).abs() < 1e-3, "{r}");
        let dirs = [(1.0, 0.0), (-1.0, 0.0)];
        assert_eq!(spiral_offset((0.5, 128.0), 0.4, &dirs, bed).map(|o| o.0 > 0.0), Some(true));
        assert!(spiral_offset((0.5, 0.5), 0.4, &[(-1.0, 0.0)], bed).is_none());
    }
}
