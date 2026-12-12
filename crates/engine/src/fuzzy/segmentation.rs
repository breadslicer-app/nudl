//! Bambu's `Algorithm/LineSegmentation` (`LineSegmentation.cpp`): a wall
//! cut where it enters and leaves other regions' areas, each piece with the
//! region it lies in.
//!
//! Bambu finds the pieces with ClipperLib_Z (an open-path intersection
//! whose Z tags each output point with the subject line it lies on);
//! nudl's Clipper2 is built without Z, so the same `LineRegionRange`s are
//! found directly: each subject line is cut where it crosses a clip ring
//! and each part is in or out by its midpoint (non-zero winding, as
//! Bambu's `pftNonZero`). From the ranges on, the code is Bambu's.

use nudl_geom::{ExPolygon, Path, Point};

/// `LineRegionRange`: a stretch of the subject from line `begin_idx` at
/// `begin_t` to line `end_idx` at `end_t`, in clip `clip_idx` (0 = none).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LineRegionRange {
    pub(super) begin_idx: usize,
    pub(super) begin_t: f64,
    pub(super) end_idx: usize,
    pub(super) end_t: f64,
    pub(super) clip_idx: usize,
}

impl LineRegionRange {
    fn is_overlap(&self, other: &Self) -> bool {
        let apart = self.end_idx < other.begin_idx || self.begin_idx > other.end_idx;
        let touch_after = self.end_idx == other.begin_idx && self.end_t <= other.begin_t;
        let touch_before = self.begin_idx == other.end_idx && self.begin_t >= other.end_t;
        !(apart || touch_after || touch_before)
    }

    fn is_inside(&self, inner: &Self) -> bool {
        if !self.is_overlap(inner) {
            return false;
        }
        let starts_after =
            (self.begin_idx < inner.begin_idx) || (self.begin_idx == inner.begin_idx && self.begin_t <= inner.begin_t);
        let ends_before =
            (self.end_idx > inner.end_idx) || (self.end_idx == inner.end_idx && self.end_t >= inner.end_t);
        starts_after && ends_before
    }

    fn is_zero_length(&self) -> bool {
        self.begin_idx == self.end_idx && self.begin_t == self.end_t
    }

    fn less(&self, rhs: &Self) -> bool {
        self.begin_idx < rhs.begin_idx || (self.begin_idx == rhs.begin_idx && self.begin_t < rhs.begin_t)
    }
}

/// Twice the signed area of (o, a, b), exact.
fn cross(o: Point, a: Point, b: Point) -> i128 {
    i128::from(a.x - o.x) * i128::from(b.y - o.y) - i128::from(a.y - o.y) * i128::from(b.x - o.x)
}

/// Where segment `a`-`b` crosses `c`-`d`, as a parameter along `a`-`b`
/// strictly inside (0, 1).
fn crossing(a: Point, b: Point, c: Point, d: Point) -> Option<f64> {
    let d1 = cross(c, d, a);
    let d2 = cross(c, d, b);
    let d3 = cross(a, b, c);
    let d4 = cross(a, b, d);
    let opposite = |p: i128, q: i128| (p > 0 && q < 0) || (p < 0 && q > 0);
    if !(opposite(d1, d2) || d1 == 0 || d2 == 0) || !(opposite(d3, d4) || d3 == 0 || d4 == 0) {
        return None;
    }
    if d1 == d2 {
        // Parallel (collinear lines touch along the boundary: no crossing).
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let t = d1 as f64 / (d1 - d2) as f64;
    (t > 0.0 && t < 1.0).then_some(t)
}

/// Non-zero winding of `p` over the rings of `clip`.
fn inside(clip: &[ExPolygon], p: (f64, f64)) -> bool {
    let mut winding = 0i32;
    for ex in clip {
        for ring in std::iter::once(&ex.contour).chain(ex.holes.iter()) {
            let n = ring.len();
            for k in 0..n {
                #[allow(clippy::cast_precision_loss)]
                let (a, b) =
                    ((ring[k].x as f64, ring[k].y as f64), (ring[(k + 1) % n].x as f64, ring[(k + 1) % n].y as f64));
                let side = (b.0 - a.0) * (p.1 - a.1) - (p.0 - a.0) * (b.1 - a.1);
                if a.1 <= p.1 {
                    if b.1 > p.1 && side > 0.0 {
                        winding += 1;
                    }
                } else if b.1 <= p.1 && side < 0.0 {
                    winding -= 1;
                }
            }
        }
    }
    winding != 0
}

/// `intersection_with_region` + `create_line_region_range`: the stretches
/// of `subject` (an open path) inside `clip`.
fn intersection_with_region(subject: &[Point], clip: &[ExPolygon], clip_idx: usize) -> Vec<LineRegionRange> {
    let mut out = Vec::new();
    if clip.is_empty() || subject.len() < 2 {
        return out;
    }
    let (lo, hi) = nudl_geom::bounds_of(&clip.iter().map(|e| e.contour.clone()).collect::<Vec<_>>());
    // The open range: (begin_idx, begin_t).
    let mut open: Option<(usize, f64)> = None;
    let close = |open: &mut Option<(usize, f64)>, out: &mut Vec<LineRegionRange>, idx: usize, t: f64| {
        if let Some((bi, bt)) = open.take() {
            out.push(LineRegionRange { begin_idx: bi, begin_t: bt, end_idx: idx, end_t: t, clip_idx });
        }
    };
    let mut ts: Vec<f64> = Vec::new();
    for i in 0..subject.len() - 1 {
        let (a, b) = (subject[i], subject[i + 1]);
        if a == b {
            continue;
        }
        ts.clear();
        ts.push(0.0);
        let far = (a.x.max(b.x) < lo.x) || (a.x.min(b.x) > hi.x) || (a.y.max(b.y) < lo.y) || (a.y.min(b.y) > hi.y);
        if !far {
            for ex in clip {
                for ring in std::iter::once(&ex.contour).chain(ex.holes.iter()) {
                    let n = ring.len();
                    for k in 0..n {
                        if let Some(t) = crossing(a, b, ring[k], ring[(k + 1) % n]) {
                            ts.push(t);
                        }
                    }
                }
            }
        }
        ts.push(1.0);
        ts.sort_by(f64::total_cmp);
        ts.dedup();
        for w in ts.windows(2) {
            let (t0, t1) = (w[0], w[1]);
            #[allow(clippy::cast_precision_loss)]
            let mid_t = f64::midpoint(t0, t1);
            #[allow(clippy::cast_precision_loss)]
            let mid = (a.x as f64 + (b.x - a.x) as f64 * mid_t, a.y as f64 + (b.y - a.y) as f64 * mid_t);
            let is_in = !far && inside(clip, mid);
            if is_in && open.is_none() {
                // A stretch starting at a vertex is that vertex (t = 0).
                open = Some((i, t0));
            } else if !is_in && open.is_some() {
                // Ending at a vertex: Bambu's subject point, (i, 0).
                if t0 == 0.0 {
                    close(&mut open, &mut out, i, 0.0)
                } else {
                    close(&mut open, &mut out, i, t0)
                }
            }
        }
    }
    // Still inside at the end: the last point.
    close(&mut open, &mut out, subject.len() - 1, 0.0);
    out
}

/// `create_continues_line_region_ranges`.
fn create_continues_line_region_ranges(
    mut ranges: Vec<LineRegionRange>,
    default_clip_idx: usize,
    total_lines_cnt: usize,
) -> Vec<LineRegionRange> {
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_by(|l, r| {
        if l.less(r) {
            std::cmp::Ordering::Less
        } else if r.less(l) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    for k in 1..ranges.len() {
        let (prev, curr) = (ranges[k - 1], ranges[k]);
        if prev.is_inside(&curr) {
            ranges[k] = prev;
            let p = &mut ranges[k - 1];
            p.begin_idx = prev.begin_idx;
            p.begin_t = prev.begin_t;
            p.end_idx = prev.begin_idx;
            p.end_t = prev.begin_t;
        } else if prev.is_overlap(&curr) {
            ranges[k].begin_idx = prev.end_idx;
            ranges[k].begin_t = prev.end_t;
        }
    }
    let mut out = Vec::new();
    let (mut prev_line_idx, mut prev_t) = (0usize, 0.0f64);
    for curr in &ranges {
        if curr.is_zero_length() {
            continue;
        }
        if prev_line_idx != curr.begin_idx || prev_t != curr.begin_t {
            out.push(LineRegionRange {
                begin_idx: prev_line_idx,
                begin_t: prev_t,
                end_idx: curr.begin_idx,
                end_t: curr.begin_t,
                clip_idx: default_clip_idx,
            });
        }
        out.push(*curr);
        prev_line_idx = curr.end_idx;
        prev_t = curr.end_t;
    }
    let last_line_idx = total_lines_cnt - 1;
    if (prev_line_idx == last_line_idx && prev_t == 1.0) || (prev_line_idx == total_lines_cnt && prev_t == 0.0) {
        return out;
    }
    out.push(LineRegionRange {
        begin_idx: prev_line_idx,
        begin_t: prev_t,
        end_idx: last_line_idx,
        end_t: 1.0,
        clip_idx: default_clip_idx,
    });
    out
}

/// `subject_segmentation`: the stretches of `subject` (an open path; a
/// closed one repeats its first point at the end) by clip, gaps filled
/// with clip 0.
pub(super) fn subject_segmentation(subject: &[Point], clips: &[&[ExPolygon]]) -> Vec<LineRegionRange> {
    if subject.len() < 2 {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    for (k, clip) in clips.iter().enumerate() {
        ranges.extend(intersection_with_region(subject, clip, k + 1));
    }
    create_continues_line_region_ranges(ranges, 0, subject.len() - 1)
}

/// libslic3r's `lerp` of two points: truncated.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub(super) fn lerp_point(a: Point, b: Point, t: f64) -> Point {
    Point::new(((1.0 - t) * a.x as f64 + t * b.x as f64) as i64, ((1.0 - t) * a.y as f64 + t * b.y as f64) as i64)
}

/// libslic3r's `lerp` of two widths: truncated.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub(super) fn lerp_width(a: i64, b: i64, t: f64) -> i64 {
    ((1.0 - t) * a as f64 + t * b as f64) as i64
}

/// `create_polyline_segment`.
pub(super) fn polyline_segment(r: &LineRegionRange, subject: &[Point]) -> Path {
    let mut out = Vec::with_capacity(r.end_idx - r.begin_idx + 2);
    if r.begin_t == 0.0 {
        out.push(subject[r.begin_idx]);
    } else {
        out.push(lerp_point(subject[r.begin_idx], subject[r.begin_idx + 1], r.begin_t));
    }
    for p in &subject[r.begin_idx + 1..=r.end_idx] {
        out.push(*p);
    }
    if r.end_t == 0.0 {
        out.push(subject[r.end_idx]);
    } else if r.end_t == 1.0 {
        out.push(subject[r.end_idx + 1]);
    } else {
        out.push(lerp_point(subject[r.end_idx], subject[r.end_idx + 1], r.end_t));
    }
    out
}

/// `create_extrusion_segment`: points and widths.
pub(super) fn extrusion_segment(r: &LineRegionRange, pts: &[Point], ws: &[i64]) -> (Path, Vec<i64>) {
    let mut p = Vec::with_capacity(r.end_idx - r.begin_idx + 2);
    let mut w = Vec::with_capacity(r.end_idx - r.begin_idx + 2);
    if r.begin_t == 0.0 {
        p.push(pts[r.begin_idx]);
        w.push(ws[r.begin_idx]);
    } else {
        p.push(lerp_point(pts[r.begin_idx], pts[r.begin_idx + 1], r.begin_t));
        w.push(lerp_width(ws[r.begin_idx], ws[r.begin_idx + 1], r.begin_t));
    }
    for k in r.begin_idx + 1..=r.end_idx {
        p.push(pts[k]);
        w.push(ws[k]);
    }
    if r.end_t == 0.0 {
        p.push(pts[r.end_idx]);
        w.push(ws[r.end_idx]);
    } else if r.end_t == 1.0 {
        p.push(pts[r.end_idx + 1]);
        w.push(ws[r.end_idx + 1]);
    } else {
        p.push(lerp_point(pts[r.end_idx], pts[r.end_idx + 1], r.end_t));
        w.push(lerp_width(ws[r.end_idx], ws[r.end_idx + 1], r.end_t));
    }
    (p, w)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> ExPolygon {
        ExPolygon {
            contour: vec![point_mm(x0, y0), point_mm(x1, y0), point_mm(x1, y1), point_mm(x0, y1)],
            holes: Vec::new(),
        }
    }

    #[test]
    fn a_line_through_a_box_is_cut_in_three() {
        let subject = vec![point_mm(0.0, 5.0), point_mm(10.0, 5.0)];
        let clip = [square(3.0, 0.0, 6.0, 10.0)];
        let r = subject_segmentation(&subject, &[&clip]);
        assert_eq!(r.len(), 3, "{r:?}");
        assert_eq!((r[0].clip_idx, r[1].clip_idx, r[2].clip_idx), (0, 1, 0));
        assert!((r[1].begin_t - 0.3).abs() < 1e-9 && (r[1].end_t - 0.6).abs() < 1e-9);
        let mid = polyline_segment(&r[1], &subject);
        assert_eq!(mid, vec![point_mm(3.0, 5.0), point_mm(6.0, 5.0)]);
    }

    #[test]
    fn a_closed_loop_starting_inside() {
        // A square loop whose first corner is in the clip.
        let sq =
            [point_mm(0.0, 0.0), point_mm(10.0, 0.0), point_mm(10.0, 10.0), point_mm(0.0, 10.0), point_mm(0.0, 0.0)];
        let clip = [square(-1.0, -1.0, 2.0, 2.0)];
        let r = subject_segmentation(&sq, &[&clip]);
        let kinds: Vec<usize> = r.iter().map(|x| x.clip_idx).collect();
        assert_eq!(kinds, vec![1, 0, 1]);
        assert_eq!((r[2].end_idx, r[2].end_t), (4, 0.0));
    }

    #[test]
    fn nothing_inside_is_no_range() {
        let subject = vec![point_mm(0.0, 5.0), point_mm(10.0, 5.0)];
        let clip = [square(30.0, 0.0, 60.0, 10.0)];
        assert!(subject_segmentation(&subject, &[&clip]).is_empty());
        let all = [square(-1.0, 0.0, 11.0, 10.0)];
        let r = subject_segmentation(&subject, &[&all]);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].clip_idx, 1);
    }
}
