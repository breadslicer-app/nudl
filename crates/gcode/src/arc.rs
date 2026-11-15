//! Arc fitting: turns runs of points that lie on a circle into `G2`/`G3`
//! arcs, and simplifies the straight parts, like Bambu Studio's `ArcFitter`
//! (`do_arc_fitting_and_simplify`, with `Circle`/`ArcSegment` from
//! ArcWelder). Coordinates are integer units (see [`nudl_geom::SCALE`]).

use nudl_geom::Point;

/// libslic3r's `SCALED_EPSILON` at nanometre scale.
const SCALED_EPSILON: f64 = 100.0;
const ZERO_TOLERANCE: f64 = 0.000_005;
/// libslic3r `EPSILON` (radians here, as Bambu uses it).
const EPSILON: f64 = 1e-4;
/// 2000 mm.
const MAX_RADIUS: f64 = 2_000.0 * nudl_geom::SCALE;
/// The arc's length may differ from the polyline's by less than 5%.
const LENGTH_TOLERANCE: f64 = 0.05;
/// `scale_(scale_(0.0001))`: below this the 3 points are collinear.
const PARALLEL_AREA: f64 = 0.0001 * nudl_geom::SCALE * nudl_geom::SCALE;
const TAU: f64 = std::f64::consts::TAU;

/// What a run of points becomes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum FitKind {
    /// Straight moves through every point of the run.
    Line,
    /// One arc from the run's first to its last point.
    Arc {
        center: Point,
        ccw: bool,
        /// Arc length, units.
        length: f64,
    },
}

/// A run `start..=end` of the (simplified) points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fit {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) kind: FitKind,
}

#[derive(Clone, Copy, Debug, Default)]
struct Circle {
    center: (f64, f64),
    radius: f64,
}

fn round_point(x: f64, y: f64) -> (f64, f64) {
    (x.round(), y.round())
}

fn pf(p: Point) -> (f64, f64) {
    (p.x as f64, p.y as f64)
}

fn is_equal(x: f64, y: f64) -> bool {
    (x - y).abs() < ZERO_TOLERANCE
}

fn circle_from_3(p1: Point, p2: (f64, f64), p3: Point, max_radius: f64) -> Option<Circle> {
    let (x1, y1) = pf(p1);
    let (x2, y2) = p2;
    let (x3, y3) = pf(p3);
    if ((y1 - y2) * (x1 - x3) - (y1 - y3) * (x1 - x2)).abs() <= PARALLEL_AREA {
        return None;
    }
    let a = x1 * (y2 - y3) - y1 * (x2 - x3) + x2 * y3 - x3 * y2;
    if a.abs() < SCALED_EPSILON {
        return None;
    }
    let b = (x1 * x1 + y1 * y1) * (y3 - y2) + (x2 * x2 + y2 * y2) * (y1 - y3) + (x3 * x3 + y3 * y3) * (y2 - y1);
    let c = (x1 * x1 + y1 * y1) * (x2 - x3) + (x2 * x2 + y2 * y2) * (x3 - x1) + (x3 * x3 + y3 * y3) * (x1 - x2);
    let cx = -b / (2.0 * a);
    let cy = -c / (2.0 * a);
    let radius = (cx - x1).hypot(cy - y1);
    if radius > max_radius {
        return None;
    }
    Some(Circle {
        center: round_point(cx, cy),
        radius,
    })
}

fn closest_perpendicular(p1: Point, p2: Point, c: (f64, f64)) -> Option<(f64, f64)> {
    let (x1, y1) = pf(p1);
    let (x2, y2) = pf(p2);
    let (dx, dy) = (x2 - x1, y2 - y1);
    let t = ((c.0 - x1) * dx + (c.1 - y1) * dy) / (dx * dx + dy * dy);
    if t < 0.0 || is_equal(t, 0.0) || t > 1.0 || is_equal(t, 1.0) {
        return None;
    }
    // libslic3r stores it in an integer Point.
    Some(((x1 + t * dx).trunc(), (y1 + t * dy).trunc()))
}

impl Circle {
    /// Bambu's `sqrt(dx² + dy²)` (not `hypot`, which is several times
    /// slower and may differ in the last bit).
    fn dist(&self, p: (f64, f64)) -> f64 {
        let (dx, dy) = (p.0 - self.center.0, p.1 - self.center.1);
        (dx * dx + dy * dy).sqrt()
    }

    fn is_over_deviation(&self, pts: &[Point], tol: f64) -> bool {
        for i in 0..pts.len() - 1 {
            if i != 0 && (self.dist(pf(pts[i])) - self.radius).abs() > tol {
                return true;
            }
            if let Some(q) = closest_perpendicular(pts[i], pts[i + 1], self.center)
                && (self.dist(q) - self.radius).abs() > tol
            {
                return true;
            }
        }
        false
    }

    fn deviation_sum_squared(&self, pts: &[Point], tol: f64) -> Option<f64> {
        let mut total = 0.0;
        for p in &pts[1..pts.len() - 1] {
            let d = (self.dist(pf(*p)) - self.radius).abs();
            total += d * d;
            if d > tol {
                return None;
            }
        }
        for w in pts.windows(2) {
            if let Some(q) = closest_perpendicular(w[0], w[1], self.center) {
                let d = (self.dist(q) - self.radius).abs();
                total += d * d;
                if d > tol {
                    return None;
                }
            }
        }
        Some(total)
    }

    fn polar(&self, p: Point) -> f64 {
        let a = (p.y as f64 - self.center.1).atan2(p.x as f64 - self.center.0);
        if a < 0.0 { TAU + a } else { a }
    }
}

fn circle_from_points(pts: &[Point], max_radius: f64, tol: f64) -> Option<Circle> {
    let n = pts.len();
    let mid = n / 2;
    if n == 3 {
        return circle_from_3(pts[0], pf(pts[mid]), pts[n - 1], max_radius).filter(|c| !c.is_over_deviation(pts, tol));
    }
    let m = if n.is_multiple_of(2) {
        // Integer average, as libslic3r's Point arithmetic does.
        ((pts[mid].x + pts[mid - 1].x) / 2, (pts[mid].y + pts[mid - 1].y) / 2)
    } else {
        ((pts[mid - 1].x + pts[mid + 1].x) / 2, (pts[mid - 1].y + pts[mid + 1].y) / 2)
    };
    if let Some(c) = circle_from_3(pts[0], (m.0 as f64, m.1 as f64), pts[n - 1], max_radius)
        && !c.is_over_deviation(pts, tol)
    {
        return Some(c);
    }
    let mut best: Option<(f64, Circle)> = None;
    for (i, p) in pts.iter().enumerate().take(n - 1).skip(1) {
        if i == mid {
            continue;
        }
        if let Some(c) = circle_from_3(pts[0], pf(*p), pts[n - 1], max_radius)
            && let Some(dev) = c.deviation_sum_squared(pts, tol)
            && best.is_none_or(|(b, _)| dev < b)
        {
            best = Some((dev, c));
        }
    }
    best.map(|(_, c)| c)
}

#[derive(Clone, Copy, Debug)]
struct ArcSeg {
    center: (f64, f64),
    radius: f64,
    start: Point,
    end: Point,
    ccw: bool,
    length: f64,
    polar_start: f64,
    polar_end: f64,
}

fn arc_from_circle(c: &Circle, start: Point, mid: Point, end: Point, approx_len: f64) -> Option<ArcSeg> {
    let ps = c.polar(start);
    let pm = c.polar(mid);
    let pe = c.polar(end);
    let mut dir: Option<bool> = None; // Some(true) = ccw
    let mut angle = 0.0;
    if pe > ps {
        if ps < pm && pm < pe {
            dir = Some(true);
            angle = pe - ps;
        } else if (0.0..ps).contains(&pm) || (pe < pm && pm < TAU) {
            dir = Some(false);
            angle = ps + (TAU - pe);
        }
    } else if ps > pe {
        if (ps < pm && pm < TAU) || (0.0 < pm && pm < pe) {
            dir = Some(true);
            angle = pe + (TAU - ps);
        } else if pe < pm && pm < ps {
            dir = Some(false);
            angle = ps - pe;
        }
    }
    let mut ccw = dir?;
    if angle.abs() < EPSILON {
        return None;
    }
    let mut length = c.radius * angle;
    if ((length - approx_len) / approx_len).abs() >= LENGTH_TOLERANCE {
        let test_len = c.radius * (angle - TAU).abs();
        if ((test_len - approx_len) / approx_len).abs() >= LENGTH_TOLERANCE {
            return None;
        }
        length = test_len;
        ccw = !ccw;
    }
    Some(ArcSeg {
        center: c.center,
        radius: c.radius,
        start,
        end,
        ccw,
        length,
        polar_start: ps,
        polar_end: pe,
    })
}

fn ray_hits_segment(origin: (f64, f64), dir: (f64, f64), a: Point, b: Point) -> bool {
    let v1 = (origin.0 - a.x as f64, origin.1 - a.y as f64);
    let v2 = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let v3 = (-dir.1, dir.0);
    let dot = v2.0 * v3.0 + v2.1 * v3.1;
    if dot.abs() < SCALED_EPSILON {
        return false;
    }
    let t1 = (v2.0 * v1.1 - v2.1 * v1.0) / dot;
    let t2 = (v1.0 * v3.0 + v1.1 * v3.1) / dot;
    t1 >= 0.0 && (0.0..=1.0).contains(&t2)
}

fn points_within_slice(arc: &ArcSeg, pts: &[Point]) -> bool {
    let c = Circle {
        center: arc.center,
        radius: arc.radius,
    };
    let n = pts.len();
    let mut previous = arc.polar_start;
    let will_cross_zero = if arc.ccw { arc.polar_start > arc.polar_end } else { arc.polar_start < arc.polar_end };
    let mut crossed_zero = false;
    let start_norm = (
        (arc.start.x as f64 - arc.center.0) / arc.radius,
        (arc.start.y as f64 - arc.center.1) / arc.radius,
    );
    let end_norm = (
        (arc.end.x as f64 - arc.center.0) / arc.radius,
        (arc.end.y as f64 - arc.center.1) / arc.radius,
    );
    for index in n - 2..n {
        let polar = if index < n - 1 { c.polar(pts[index]) } else { arc.polar_end };
        if arc.ccw {
            if index < n - 1 {
                let inside = if will_cross_zero {
                    polar > arc.polar_start || polar < arc.polar_end
                } else {
                    arc.polar_start < polar && polar < arc.polar_end
                };
                if !inside {
                    return false;
                }
            }
            if previous > polar {
                if !will_cross_zero || crossed_zero {
                    return false;
                }
                crossed_zero = true;
            }
        } else {
            if index < n - 1 {
                let inside = if will_cross_zero {
                    polar < arc.polar_start || polar > arc.polar_end
                } else {
                    arc.polar_start > polar && polar > arc.polar_end
                };
                if !inside {
                    return false;
                }
            }
            if previous < polar {
                if !will_cross_zero || crossed_zero {
                    return false;
                }
                crossed_zero = true;
            }
        }
        let (a, b) = (pts[index - 1], pts[index]);
        if (index != 1 && ray_hits_segment(arc.center, start_norm, a, b))
            || (index != n - 1 && ray_hits_segment(arc.center, end_norm, a, b))
        {
            return false;
        }
        previous = polar;
    }
    will_cross_zero == crossed_zero
}

/// `pts`' arc, if one fits; `length` is `pts`' polyline length.
fn try_create_arc(pts: &[Point], length: f64, tol: f64) -> Option<ArcSeg> {
    let c = circle_from_points(pts, MAX_RADIUS, tol)?;
    let mid = (pts.len() - 2) / 2 + 1;
    let arc = arc_from_circle(&c, pts[0], pts[mid], pts[pts.len() - 1], length)?;
    points_within_slice(&arc, pts).then_some(arc)
}

fn to_kind(a: &ArcSeg) -> FitKind {
    FitKind::Arc {
        center: Point::new(a.center.0 as i64, a.center.1 as i64),
        ccw: a.ccw,
        length: a.length,
    }
}

/// `ArcFitter::do_arc_fitting`.
fn arc_fitting(pts: &[Point], tol: f64) -> Vec<Fit> {
    let mut out: Vec<Fit> = Vec::with_capacity(pts.len() / 2 + 1);
    if pts.len() < 3 {
        out.push(Fit {
            start: 0,
            end: pts.len().saturating_sub(1),
            kind: FitKind::Line,
        });
        return out;
    }
    let mut front = 0usize;
    let mut back = 0usize;
    let mut last_arc: Option<ArcSeg> = None;
    // The run being tried is `pts[front..=back]` (Bambu copies it into a
    // stack); its length is summed as it grows, in the same order as
    // `Polyline::length` from `front`.
    let mut run_len = 0.0;
    for i in 0..pts.len() {
        back = i;
        if back > front {
            run_len += nudl_geom::dist(pts[back - 1], pts[back]);
        }
        if back - front < 2 {
            continue;
        }
        if let Some(arc) = try_create_arc(&pts[front..=back], run_len, tol) {
            last_arc = Some(arc);
            if back == pts.len() - 1 {
                out.push(Fit {
                    start: front,
                    end: back,
                    kind: to_kind(&arc),
                });
                front = back;
            }
        } else {
            if back - front > 2 {
                if let Some(arc) = &last_arc {
                    out.push(Fit {
                        start: front,
                        end: back - 1,
                        kind: to_kind(arc),
                    });
                }
            } else if out.last().is_some_and(|f| f.kind == FitKind::Line) {
                if let Some(f) = out.last_mut() {
                    f.end = front + 1;
                }
            } else {
                out.push(Fit {
                    start: front,
                    end: front + 1,
                    kind: FitKind::Line,
                });
            }
            front = back - 1;
            run_len = nudl_geom::dist(pts[front], pts[front + 1]);
        }
    }
    if front != back {
        if out.last().is_some_and(|f| f.kind == FitKind::Line) {
            if let Some(f) = out.last_mut() {
                f.end = back;
            }
        } else {
            out.push(Fit {
                start: front,
                end: back,
                kind: FitKind::Line,
            });
        }
    }
    out
}

fn seg_dist2(p: Point, a: Point, b: Point) -> f64 {
    let (vx, vy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let (wx, wy) = ((p.x - a.x) as f64, (p.y - a.y) as f64);
    let l2 = vx * vx + vy * vy;
    if l2 == 0.0 {
        return wx * wx + wy * wy;
    }
    let t = ((wx * vx + wy * vy) / l2).clamp(0.0, 1.0);
    let (dx, dy) = (wx - t * vx, wy - t * vy);
    dx * dx + dy * dy
}

/// libslic3r's `MultiPoint::_douglas_peucker`.
fn douglas_peucker(pts: &[Point], tol: f64) -> Vec<Point> {
    let mut out = Vec::with_capacity(pts.len());
    if pts.is_empty() {
        return out;
    }
    let tol2 = tol * tol;
    let mut anchor = 0usize;
    let mut floater = pts.len() - 1;
    out.push(pts[0]);
    if anchor == floater {
        return out;
    }
    let mut stack = vec![floater];
    loop {
        let mut max_d = 0.0;
        let mut far = anchor;
        for (i, p) in pts.iter().enumerate().take(floater).skip(anchor + 1) {
            let d = seg_dist2(*p, pts[anchor], pts[floater]);
            if d > max_d {
                max_d = d;
                far = i;
            }
        }
        if max_d <= tol2 {
            out.push(pts[floater]);
            anchor = floater;
            stack.pop();
            match stack.last() {
                Some(&f) => floater = f,
                None => break,
            }
        } else {
            floater = far;
            stack.push(floater);
        }
    }
    out
}

/// `ArcFitter::do_arc_fitting_and_simplify`: fits arcs, then simplifies the
/// straight runs (and thins the points under the arcs, which only matter for
/// a wipe). `points` is replaced by the simplified points; the runs index it.
pub(crate) fn fit_and_simplify(points: &mut Vec<Point>, tol: f64) -> Vec<Fit> {
    if points.len() < 2 {
        return vec![Fit {
            start: 0,
            end: points.len().saturating_sub(1),
            kind: FitKind::Line,
        }];
    }
    let mut fits = if tol.abs() > SCALED_EPSILON {
        arc_fitting(points, tol)
    } else {
        vec![Fit {
            start: 0,
            end: points.len() - 1,
            kind: FitKind::Line,
        }]
    };
    if fits.len() == 1 && fits[0].kind == FitKind::Line {
        *points = douglas_peucker(points, tol);
        fits[0].end = points.len() - 1;
        return fits;
    }
    let mut simplified = Vec::with_capacity(points.len());
    simplified.push(points[0]);
    let mut reduce = vec![0usize; fits.len()];
    for (k, f) in fits.iter().enumerate() {
        let part = douglas_peucker(&points[f.start..=f.end], tol);
        reduce[k] = f.end - f.start + 1 - part.len();
        simplified.extend_from_slice(&part[1..]);
    }
    *points = simplified;
    for k in 1..reduce.len() {
        reduce[k] += reduce[k - 1];
    }
    for k in 0..fits.len() {
        fits[k].end -= reduce[k];
        if k + 1 < fits.len() {
            fits[k + 1].start = fits[k].end;
        }
    }
    fits
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::{point_mm, scaled};

    fn circle_points(cx: f64, cy: f64, r: f64, from_deg: f64, to_deg: f64, n: usize) -> Vec<Point> {
        (0..=n)
            .map(|i| {
                let a = (from_deg + (to_deg - from_deg) * i as f64 / n as f64).to_radians();
                point_mm(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    }

    #[test]
    fn a_polygonal_arc_becomes_one_arc_within_tolerance() {
        let mut pts = circle_points(100.0, 100.0, 5.0, 0.0, 90.0, 24);
        let before = pts.clone();
        let tol = scaled(0.012) as f64;
        let fits = fit_and_simplify(&mut pts, tol);
        assert_eq!(fits.len(), 1, "{fits:?}");
        let FitKind::Arc { center, ccw, length } = fits[0].kind else {
            panic!("not an arc: {fits:?}");
        };
        assert!(ccw);
        // Every original point lies within the tolerance of the arc (Bambu
        // fits through a chord midpoint, so the centre itself may move a bit).
        let r = nudl_geom::dist(center, before[0]);
        for p in &before {
            let dev = (nudl_geom::dist(center, *p) - r).abs();
            assert!(dev <= tol + 2.0, "point {p:?} is {dev} off the arc");
        }
        // Same length as the chords to within 0.5% (Bambu accepts 5%), so
        // the extruded material barely changes.
        let chords: f64 = before.windows(2).map(|w| nudl_geom::dist(w[0], w[1])).sum();
        assert!((length / chords - 1.0).abs() < 0.005, "{length} vs {chords}");
        assert_eq!(pts[fits[0].start], before[0]);
        assert_eq!(pts[fits[0].end], *before.last().unwrap_or(&before[0]));
    }

    #[test]
    fn clockwise_arcs_are_detected() {
        let mut pts = circle_points(50.0, 50.0, 3.0, 90.0, 0.0, 16);
        let fits = fit_and_simplify(&mut pts, scaled(0.012) as f64);
        assert!(matches!(fits[0].kind, FitKind::Arc { ccw: false, .. }), "{fits:?}");
    }

    #[test]
    fn straight_lines_stay_lines_and_lose_collinear_points() {
        let mut pts: Vec<Point> = (0..=10).map(|i| point_mm(f64::from(i), 0.0)).collect();
        let fits = fit_and_simplify(&mut pts, scaled(0.012) as f64);
        assert_eq!(fits, vec![Fit { start: 0, end: 1, kind: FitKind::Line }]);
        assert_eq!(pts.len(), 2);
    }

    #[test]
    fn a_line_then_an_arc_splits_in_two_runs_sharing_a_point() {
        let mut pts: Vec<Point> = (0..5).map(|i| point_mm(95.0 + f64::from(i) * 0.0, 80.0 + f64::from(i) * 4.0)).collect();
        pts.extend(circle_points(100.0, 100.0, 5.0, 180.0, 90.0, 20).into_iter().skip(1));
        let fits = fit_and_simplify(&mut pts, scaled(0.012) as f64);
        assert!(fits.len() >= 2, "{fits:?}");
        for w in fits.windows(2) {
            assert_eq!(w[0].end, w[1].start);
        }
        assert_eq!(fits.last().map(|f| f.end), Some(pts.len() - 1));
        assert!(fits.iter().any(|f| matches!(f.kind, FitKind::Arc { .. })));
    }
}
