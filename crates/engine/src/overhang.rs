//! Overhanging walls: Bambu Studio's overhang degrees for classic walls
//! (`PerimeterGenerator` with `detect_overhang_wall`, `OverhangDetector`).
//!
//! Each wall is compared with the layer below:
//! - the part inside the lower outline shrunk to the wall's inner edge
//!   (`front`) is fully supported (degree 0, normal speed);
//! - the part between that and the lower outline grown by half the nozzle
//!   (`back`) is partly over air: its degree (0..5, from how far it sits
//!   past `front`, on Bambu's non-uniform 0/10/25/50/75/100% scale) picks a
//!   speed between the wall's and `overhang_1_4_speed`..`overhang_4_4_speed`;
//! - the part outside `back` is an "Overhang wall", printed at the bridge
//!   speed, or at `overhang_totally_speed` when it curves.
//!
//! Walls are split where their degree changes, in print order from the seam.
//! The speed limits go to [`crate::LayerToolpaths::speed_caps`].

use nudl_geom::{Join, Paths, Point, scaled};
use nudl_profile::PrintConfig;

use crate::toolpath::{ExtrusionPath, Role};

/// Bambu's `overhang_sampling_number`.
const SAMPLING: f64 = 6.0;
/// Bambu's non-uniform degree map: overhang percent at degree 0..5.
const DEGREE_MAP: [f64; 6] = [0.0, 10.0, 25.0, 50.0, 75.0, 100.0];
/// Bambu merges pieces whose degree differs by less than this.
const DEGREE_STEP: f64 = 0.1;
/// Longest piece a wall is cut into for classification, mm.
const PIECE_MM: f64 = 0.3;

/// Edges of polygons bucketed on a square grid, for point-in-polygon and
/// distance queries near the edges.
struct EdgeGrid {
    edges: Vec<(Point, Point)>,
    cell: f64,
    x0: i64,
    y0: i64,
    nx: usize,
    ny: usize,
    cells: Vec<Vec<u32>>,
}

impl EdgeGrid {
    fn new(polys: &Paths, cell_mm: f64) -> Option<Self> {
        let (lo, hi) = nudl_geom::bounds_of(polys);
        if lo.x > hi.x {
            return None;
        }
        let cell = scaled(cell_mm) as f64;
        let nx = (((hi.x - lo.x) as f64 / cell).floor() as usize) + 1;
        let ny = (((hi.y - lo.y) as f64 / cell).floor() as usize) + 1;
        let mut g = Self {
            edges: Vec::new(),
            cell,
            x0: lo.x,
            y0: lo.y,
            nx,
            ny,
            cells: vec![Vec::new(); nx * ny],
        };
        for ring in polys {
            let n = ring.len();
            for k in 0..n {
                let (a, b) = (ring[k], ring[(k + 1) % n]);
                let id = g.edges.len() as u32;
                g.edges.push((a, b));
                let (cx0, cy0) = g.cell_of(Point::new(a.x.min(b.x), a.y.min(b.y)));
                let (cx1, cy1) = g.cell_of(Point::new(a.x.max(b.x), a.y.max(b.y)));
                for cy in cy0..=cy1 {
                    for cx in cx0..=cx1 {
                        g.cells[cy * nx + cx].push(id);
                    }
                }
            }
        }
        Some(g)
    }

    fn cell_of(&self, p: Point) -> (usize, usize) {
        let cx = (((p.x - self.x0) as f64 / self.cell).floor() as i64).clamp(0, self.nx as i64 - 1);
        let cy = (((p.y - self.y0) as f64 / self.cell).floor() as i64).clamp(0, self.ny as i64 - 1);
        (cx as usize, cy as usize)
    }

    /// Even-odd point in polygon, by a ray towards +x; each crossing is
    /// counted in the cell its x falls in, so edges in several cells count
    /// once.
    fn inside(&self, p: Point) -> bool {
        let (px, py) = (p.x as f64, p.y as f64);
        if p.y < self.y0 || p.y > self.y0 + (self.ny as f64 * self.cell) as i64 {
            return false;
        }
        let (cx0, cy) = self.cell_of(p);
        let mut crossings = 0u32;
        for cx in cx0..self.nx {
            let lo = self.x0 as f64 + cx as f64 * self.cell;
            let hi = lo + self.cell;
            let lo = if cx == 0 { f64::MIN } else { lo };
            let hi = if cx + 1 == self.nx { f64::MAX } else { hi };
            for &id in &self.cells[cy * self.nx + cx] {
                let (a, b) = self.edges[id as usize];
                let (ay, by) = (a.y as f64, b.y as f64);
                if (ay > py) == (by > py) {
                    continue;
                }
                let x = a.x as f64 + (py - ay) / (by - ay) * (b.x - a.x) as f64;
                if x > px && x >= lo && x < hi {
                    crossings += 1;
                }
            }
        }
        crossings % 2 == 1
    }

    /// Distance to the nearest edge, units; `f64::MAX` past `max`.
    fn distance(&self, p: Point, max: f64) -> f64 {
        let r = (max / self.cell).ceil() as i64 + 1;
        let (cx, cy) = self.cell_of(p);
        let mut best = f64::MAX;
        for y in (cy as i64 - r).max(0)..=(cy as i64 + r).min(self.ny as i64 - 1) {
            for x in (cx as i64 - r).max(0)..=(cx as i64 + r).min(self.nx as i64 - 1) {
                for &id in &self.cells[y as usize * self.nx + x as usize] {
                    let (a, b) = self.edges[id as usize];
                    best = best.min(seg_dist(p, a, b));
                }
            }
        }
        best
    }
}

fn seg_dist(p: Point, a: Point, b: Point) -> f64 {
    let (ax, ay, bx, by) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64);
    let (px, py) = (p.x as f64, p.y as f64);
    let (dx, dy) = (bx - ax, by - ay);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (px - ax - t * dx).hypot(py - ay - t * dy)
}

/// Bambu's `get_mapped_degree`: overhang percent to the terraced degree.
fn mapped_degree(percent: f64) -> f64 {
    if percent >= 100.0 {
        return 5.0;
    }
    if percent <= 1e-2 {
        return 0.0;
    }
    let up = DEGREE_MAP.iter().position(|&v| v > percent).unwrap_or(5);
    let lo = up - 1;
    let t = (percent - DEGREE_MAP[lo]) / (DEGREE_MAP[up] - DEGREE_MAP[lo]);
    (1.0 - t) * lo as f64 + t * up as f64
}

/// Bambu's `get_overhang_degree_corr_speed`, mm/s.
fn degree_speed(normal: f64, degree: f64, speeds: &[f64; 5]) -> f64 {
    if degree <= 0.0 {
        return normal;
    }
    let at = |k: usize| -> f64 {
        if k == 0 {
            return normal;
        }
        let s = speeds[(k - 1).min(4)];
        if s > 0.0 { s } else { normal }
    };
    let lower = degree.floor() as usize;
    if degree >= 4.0 || (degree - lower as f64).abs() < 1e-12 {
        return at(lower.min(5));
    }
    let (a, b) = (at(lower), at(lower + 1));
    a + (b - a) * (degree - lower as f64)
}

/// The lower layer's outline prepared for one wall width.
struct Series {
    front: EdgeGrid,
    back: EdgeGrid,
    /// Distance from `front` that counts as 100%, units.
    upper: f64,
}

fn series(lower: &Paths, width: f64, nozzle: f64, back: &Paths) -> Option<Series> {
    let start = -0.5 * width;
    let end = 0.5 * nozzle;
    let degree0 = start + 0.5 * (end - start) / (SAMPLING - 1.0);
    let front = nudl_geom::offset(lower, scaled(degree0) as f64, Join::Miter);
    Some(Series {
        front: EdgeGrid::new(&front, 1.0)?,
        back: EdgeGrid::new(back, 1.0)?,
        upper: scaled(end - degree0) as f64,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Class {
    /// Over the lower layer, or partly over air with this degree.
    Wall(f64),
    /// Past the lower layer: an overhang wall.
    Over,
}

/// Splits the walls of one layer by overhang degree. `lower` is the layer
/// below's outline; `with_degrees[k]` is Bambu's
/// `fuzzy_skin_allows_overhang_slowdown` for path `k` (off: the wall is on
/// the layer below or a full overhang; missing: on). Returns the paths and their speed limits (empty
/// when nothing is limited).
pub(crate) fn split_walls(
    paths: Vec<ExtrusionPath>,
    outline: &Paths,
    lower: &Paths,
    cfg: &PrintConfig,
    with_degrees: &[bool],
) -> (Vec<ExtrusionPath>, Vec<f64>, Vec<f64>) {
    let walls = |r: Role| matches!(r, Role::OuterWall | Role::InnerWall);
    if !cfg.detect_overhang_wall || lower.is_empty() || !paths.iter().any(|p| walls(p.role)) {
        return (paths, Vec::new(), Vec::new());
    }
    // Walls sit at least half a line inside the outline and `front` is the
    // lower outline shrunk by less than that, so when this layer does not
    // stick out past the layer below every wall is fully supported.
    let margin = 0.5 * cfg.outer_wall_line_width.min(cfg.inner_wall_line_width)
        - (0.5 * cfg.outer_wall_line_width.max(cfg.inner_wall_line_width)
            - 0.5
                * (0.5 * cfg.nozzle_diameter
                    + 0.5 * cfg.outer_wall_line_width.max(cfg.inner_wall_line_width))
                / (SAMPLING - 1.0));
    if margin > 0.0
        && nudl_geom::difference(
            outline,
            &nudl_geom::offset(lower, scaled(margin) as f64, Join::Miter),
        )
        .is_empty()
    {
        return (paths, Vec::new(), Vec::new());
    }
    let back_paths =
        nudl_geom::offset(lower, scaled(0.5 * cfg.nozzle_diameter) as f64, Join::Miter);
    let (Some(outer), Some(inner)) = (
        series(
            lower,
            cfg.outer_wall_line_width,
            cfg.nozzle_diameter,
            &back_paths,
        ),
        series(
            lower,
            cfg.inner_wall_line_width,
            cfg.nozzle_diameter,
            &back_paths,
        ),
    ) else {
        return (paths, Vec::new(), Vec::new());
    };
    // Bambu's thinner outer line of narrow islands has a series of its own
    // (`m_smaller_external_lower_polygons_series`).
    let smaller = paths
        .iter()
        .find(|p| p.role == Role::OuterWall && p.width < cfg.outer_wall_line_width - 1e-6)
        .and_then(|p| series(lower, p.width, cfg.nozzle_diameter, &back_paths));
    let piece = scaled(PIECE_MM) as f64;
    let mut out = Vec::with_capacity(paths.len());
    let mut caps = Vec::with_capacity(paths.len());
    let mut degrees: Vec<f64> = Vec::with_capacity(paths.len());
    let mut any_cap = false;
    let mut any_degree = false;
    for (pi, p) in paths.into_iter().enumerate() {
        let with_degrees = with_degrees.get(pi).copied().unwrap_or(true);
        if !walls(p.role) || p.points.len() < 2 {
            out.push(p);
            caps.push(0.0);
            degrees.push(0.0);
            continue;
        }
        let s = if p.role == Role::OuterWall {
            match &smaller {
                Some(sm) if p.width < cfg.outer_wall_line_width - 1e-6 => sm,
                _ => &outer,
            }
        } else {
            &inner
        };
        // Cut into pieces and classify each by its midpoint.
        let n = p.points.len();
        let seg_count = if p.closed { n } else { n - 1 };
        // (start, end, class, whether the end is a vertex of the wall).
        let mut pieces: Vec<(Point, Point, Class, bool)> = Vec::new();
        let mut all_zero = true;
        for k in 0..seg_count {
            let (a, b) = (p.points[k], p.points[(k + 1) % n]);
            let len = nudl_geom::dist(a, b);
            let parts = ((len / piece).ceil() as usize).max(1);
            for t in 0..parts {
                let lerp = |f: f64| {
                    Point::new(
                        a.x + ((b.x - a.x) as f64 * f).round() as i64,
                        a.y + ((b.y - a.y) as f64 * f).round() as i64,
                    )
                };
                let (f0, f1) = (t as f64 / parts as f64, (t + 1) as f64 / parts as f64);
                let mid = lerp((f0 + f1) / 2.0);
                let class = if s.front.inside(mid) {
                    Class::Wall(0.0)
                } else if s.back.inside(mid) && !with_degrees {
                    // Bambu skips overhang degrees on fuzzy walls
                    // (`fuzzy_skin_allows_overhang_slowdown`): the wall
                    // is either on the layer below or a full overhang.
                    Class::Wall(0.0)
                } else if s.back.inside(mid) {
                    let d = s.front.distance(mid, s.upper * 1.5).min(s.upper);
                    let degree = mapped_degree(d / s.upper * 100.0);
                    Class::Wall((degree / DEGREE_STEP).floor() * DEGREE_STEP)
                } else {
                    Class::Over
                };
                if class != Class::Wall(0.0) {
                    all_zero = false;
                }
                pieces.push((lerp(f0), lerp(f1), class, t + 1 == parts));
            }
        }
        if all_zero {
            out.push(p);
            caps.push(0.0);
            degrees.push(0.0);
            continue;
        }
        // A loop stops `seam_gap` short of its start (Bambu clips the
        // loop before extruding its pieces); the writer only clips whole
        // loops.
        if p.closed {
            let mut left = scaled(cfg.seam_gap) as f64;
            while left > 0.0 && !pieces.is_empty() {
                let last = pieces.len() - 1;
                let (a, b, _, _) = pieces[last];
                let seg = nudl_geom::dist(a, b);
                if seg > left {
                    let t = (seg - left) / seg;
                    pieces[last].3 = true;
                    pieces[last].1 = Point::new(
                        a.x + ((b.x - a.x) as f64 * t).round() as i64,
                        a.y + ((b.y - a.y) as f64 * t).round() as i64,
                    );
                    break;
                }
                left -= seg;
                pieces.pop();
            }
        }
        // Merge runs of the same class into paths.
        let normal = if p.role == Role::OuterWall {
            cfg.outer_wall.speed
        } else {
            cfg.inner_wall.speed
        };
        let mut k = 0;
        while k < pieces.len() {
            let class = pieces[k].2;
            // Only the wall's own vertices and the run's ends: the cuts
            // between pieces of one segment are on a straight line.
            let mut pts = vec![pieces[k].0];
            let mut m = k;
            while m < pieces.len() && pieces[m].2 == class {
                if pieces[m].3 || m + 1 == pieces.len() || pieces[m + 1].2 != class {
                    pts.push(pieces[m].1);
                }
                m += 1;
            }
            k = m;
            let degree = match class {
                Class::Wall(d) => d,
                Class::Over => 5.0,
            };
            if degree > 0.0 {
                any_degree = true;
            }
            let (role, width, cap) = match class {
                Class::Wall(d) => {
                    let cap = if cfg.enable_overhang_speed && d > 0.0 {
                        degree_speed(normal, d, &cfg.overhang_speeds)
                    } else {
                        0.0
                    };
                    (p.role, p.width, cap)
                }
                Class::Over => {
                    // Bambu: a curved overhang wall is degree 5 (fully over
                    // air); a straight one is a bridge.
                    let chord = nudl_geom::dist(pts[0], pts[pts.len() - 1]);
                    let length = nudl_geom::length(&pts, false);
                    let curved = chord + 1.0 < length;
                    let totally = cfg.overhang_speeds[4];
                    let cap = if curved && cfg.enable_overhang_speed && totally > 0.0 {
                        totally
                    } else {
                        0.0
                    };
                    (Role::OverhangWall, cfg.inner_wall_line_width, cap)
                }
            };
            if cap > 0.0 {
                any_cap = true;
            }
            out.push(ExtrusionPath {
                role,
                points: pts,
                closed: false,
                width,
                height: p.height,
                speed_cap: p.speed_cap,
            });
            caps.push(cap);
            degrees.push(degree);
        }
    }
    if !any_cap {
        caps.clear();
    }
    if !any_degree {
        degrees.clear();
    }
    (out, caps, degrees)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;
    use nudl_profile::{BedType, bundled};

    fn cfg() -> PrintConfig {
        let set = bundled::a1_standard_pla().unwrap();
        PrintConfig::from_raw(&set.merged(), BedType::TexturedPei).unwrap()
    }

    fn square(s: f64) -> Paths {
        vec![vec![
            point_mm(0.0, 0.0),
            point_mm(s, 0.0),
            point_mm(s, s),
            point_mm(0.0, s),
        ]]
    }

    #[test]
    fn degrees_follow_bambus_scale() {
        assert_eq!(mapped_degree(0.0), 0.0);
        assert!((mapped_degree(25.0) - 2.0).abs() < 1e-9);
        assert!((mapped_degree(62.5) - 3.5).abs() < 1e-9);
        assert_eq!(mapped_degree(120.0), 5.0);
        let speeds = [0.0, 50.0, 30.0, 10.0, 10.0];
        assert_eq!(degree_speed(200.0, 1.0, &speeds), 200.0);
        assert!((degree_speed(200.0, 1.5, &speeds) - 125.0).abs() < 1e-9);
        assert_eq!(degree_speed(200.0, 4.6, &speeds), 10.0);
    }

    #[test]
    fn a_wall_hanging_past_the_layer_below_is_split() {
        let c = cfg();
        // The wall is a 10 mm square loop; the layer below is 8 mm wide in
        // x: the right side hangs 2 mm out.
        let lower = vec![vec![
            point_mm(0.0, -1.0),
            point_mm(8.0, -1.0),
            point_mm(8.0, 11.0),
            point_mm(0.0, 11.0),
        ]];
        let wall = ExtrusionPath {
            role: Role::OuterWall,
            points: square(10.0)[0].clone(),
            closed: true,
            width: 0.42,
            height: 0.2,
            speed_cap: 0.0,
        };
        let (paths, caps, _) = split_walls(vec![wall], &square(10.0), &lower, &c, &[true]);
        assert!(paths.len() >= 2);
        let over: f64 = paths
            .iter()
            .filter(|p| p.role == Role::OverhangWall)
            .map(ExtrusionPath::length_mm)
            .sum();
        assert!(over > 9.0, "{over} mm of overhang wall");
        assert!(caps.is_empty() || caps.len() == paths.len());
    }
}
