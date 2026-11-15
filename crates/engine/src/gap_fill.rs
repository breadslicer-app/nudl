//! Gap fill: thick lines along the medial axis of the strips the walls leave
//! unfilled and that are too narrow for infill.
//!
//! libslic3r's classic `PerimeterGenerator` collects these gaps while it
//! offsets the walls (see `perimeters`); here they are collapsed to the widths
//! a line can fill (between `0.2 * width * (1 - 0.4)` and twice the wall
//! spacing), turned into medial-axis polylines, and split into constant-width
//! extrusions like libslic3r's `variable_width` (Bambu's
//! `thick_polyline_to_extrusion_paths_2`): consecutive segments whose widths
//! stay within 0.05 mm of each other share one extrusion at their
//! length-weighted mean width.

use nudl_geom::{ExPolygons, Join, Paths, Point, SCALE, scaled};

use crate::medial_axis::{ThickPolyline, medial_axis};
use crate::perimeters::INSET_OVERLAP_TOLERANCE;
use crate::toolpath::{ExtrusionPath, Role};

/// Width granularity of the split, mm.
const WIDTH_TOLERANCE_MM: f64 = 0.05;
/// libslic3r's `ClipperSafetyOffset` (10 units).
const SAFETY: f64 = 10.0;

/// What a layer's gap fill needs to know, mm.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GapParams {
    /// Inner wall line width and spacing.
    pub(crate) perimeter_width: f64,
    pub(crate) perimeter_spacing: f64,
    /// Layer height (the solid infill flow's height).
    pub(crate) height: f64,
    /// Contour simplification before the medial axis.
    pub(crate) resolution: f64,
    /// Drop pieces shorter than this (0 keeps all).
    pub(crate) filter_length: f64,
}

/// Gap fill extrusions for `gaps`, and the area they cover (to keep infill
/// out of it).
pub(crate) fn make_gap_fill(gaps: &ExPolygons, p: &GapParams) -> (Vec<ExtrusionPath>, Paths) {
    if gaps.is_empty() {
        return (Vec::new(), Paths::new());
    }
    let min = scaled(0.2 * p.perimeter_width * (1.0 - INSET_OVERLAP_TOLERANCE)) as f64;
    let max = scaled(2.0 * p.perimeter_spacing) as f64;
    let opened = nudl_geom::offset2_ex(gaps, -min / 2.0, min / 2.0, Join::Miter);
    let wide = nudl_geom::offset2_ex(gaps, -max / 2.0, max / 2.0 + SAFETY, Join::Miter);
    let gaps_ex =
        nudl_geom::difference_ex(&nudl_geom::to_paths(&opened), &nudl_geom::to_paths(&wide));

    let eps = scaled(p.resolution) as f64;
    let mut polylines: Vec<ThickPolyline> = Vec::new();
    for ex in nudl_geom::simplify_ex(&gaps_ex, eps) {
        polylines.extend(medial_axis(&ex, min, max));
    }
    let filter = p.filter_length * SCALE;
    if filter > 0.0 {
        polylines.retain(|pl| pl.length() >= filter);
    }
    for pl in &mut polylines {
        simplify_thick(pl, eps);
    }

    let mut paths = Vec::new();
    for pl in &polylines {
        variable_width(pl, p.height, &mut paths);
    }
    // The area each extrusion covers, one offset per 10 µm width bucket.
    let mut buckets: std::collections::BTreeMap<i64, Paths> = std::collections::BTreeMap::new();
    for path in &paths {
        let mut line = path.points.clone();
        if path.closed {
            line.push(path.points[0]);
        }
        buckets
            .entry((path.width * 100.0).round() as i64)
            .or_default()
            .push(line);
    }
    let mut covered = Paths::new();
    for (w, lines) in buckets {
        let half = scaled(w as f64 / 200.0) as f64 + SAFETY;
        covered.extend(nudl_geom::offset_polylines(&lines, half, Join::Square));
    }
    (paths, covered)
}

/// Douglas-Peucker on a thick polyline's points (`eps` units), keeping the
/// width of every kept vertex. The chordal axis puts a vertex at every chord
/// midpoint; most of them are collinear.
fn simplify_thick(pl: &mut ThickPolyline, eps: f64) {
    let n = pl.points.len();
    if n < 3 {
        return;
    }
    // Width at each vertex: the segment widths meet there.
    let mut w = Vec::with_capacity(n);
    w.push(pl.widths[0]);
    for i in 1..n {
        w.push(pl.widths[2 * i - 1]);
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut stack = vec![(0usize, n - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let (pa, pb) = (pl.points[a], pl.points[b]);
        let (dx, dy) = (pb.0 - pa.0, pb.1 - pa.1);
        let len = dx.hypot(dy);
        let mut best = (0.0_f64, a);
        for i in a + 1..b {
            let p = pl.points[i];
            let d = if len == 0.0 {
                (p.0 - pa.0).hypot(p.1 - pa.1)
            } else {
                (dx * (p.1 - pa.1) - dy * (p.0 - pa.0)).abs() / len
            };
            if d > best.0 {
                best = (d, i);
            }
        }
        if best.0 > eps {
            keep[best.1] = true;
            stack.push((a, best.1));
            stack.push((best.1, b));
        }
    }
    let idx: Vec<usize> = (0..n).filter(|&i| keep[i]).collect();
    if idx.len() == n {
        return;
    }
    let points: Vec<(f64, f64)> = idx.iter().map(|&i| pl.points[i]).collect();
    let mut widths = Vec::with_capacity(2 * (idx.len() - 1));
    for k in idx.windows(2) {
        // Mean width over the dropped vertices, so a long run keeps its
        // average rather than its 2 end samples.
        let (i, j) = (k[0], k[1]);
        let mean = w[i..=j].iter().sum::<f64>() / (j - i + 1) as f64;
        widths.push(if j == i + 1 {
            w[i]
        } else {
            (w[i] + mean) / 2.0
        });
        widths.push(if j == i + 1 {
            w[j]
        } else {
            (w[j] + mean) / 2.0
        });
    }
    pl.points = points;
    pl.widths = widths;
}

#[derive(Clone, Copy, Debug)]
struct ThickLine {
    a: (f64, f64),
    b: (f64, f64),
    aw: f64,
    bw: f64,
}

impl ThickLine {
    fn len(&self) -> f64 {
        (self.b.0 - self.a.0).hypot(self.b.1 - self.a.1)
    }
}

fn pt(p: (f64, f64)) -> Point {
    Point::new(p.0.round() as i64, p.1.round() as i64)
}

/// Splits one thick polyline into constant-width extrusions (appended to
/// `out`). A polyline that closes on itself becomes one closed path when it
/// keeps a single width.
fn variable_width(pl: &ThickPolyline, height: f64, out: &mut Vec<ExtrusionPath>) {
    let tol = scaled(WIDTH_TOLERANCE_MM) as f64;
    let mut lines: Vec<ThickLine> = pl
        .points
        .windows(2)
        .enumerate()
        .map(|(i, w)| ThickLine {
            a: w[0],
            b: w[1],
            aw: pl.widths.get(2 * i).copied().unwrap_or(0.0),
            bw: pl.widths.get(2 * i + 1).copied().unwrap_or(0.0),
        })
        .collect();
    if lines.is_empty() {
        return;
    }
    let first_out = out.len();
    let emit = |lines: &[ThickLine], end: (f64, f64), out: &mut Vec<ExtrusionPath>| {
        let mut length = 0.0;
        let mut sum = 0.0;
        let mut points = Vec::with_capacity(lines.len() + 1);
        for l in lines {
            let len = l.len();
            length += len;
            sum += len * 0.5 * (l.aw + l.bw);
            points.push(pt(l.a));
        }
        points.push(pt(end));
        points.dedup();
        if length > 100.0 && points.len() >= 2 {
            let w = sum / length / SCALE;
            out.push(ExtrusionPath {
                role: Role::GapFill,
                points,
                closed: false,
                width: w + height * (1.0 - std::f64::consts::FRAC_PI_4),
                height,
                speed_cap: 0.0,
            });
        }
    };

    let mut start = 0usize;
    let mut max_w = lines[0].aw;
    let mut min_w = lines[0].aw;
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        let len = line.len();
        if len < 100.0 {
            i += 1;
            continue;
        }
        let delta = (max_w - line.bw).abs().max((min_w - line.bw).abs());
        if delta > tol {
            if start != i {
                emit(&lines[start..i], lines[i].a, out);
            }
            start = i;
            max_w = line.aw;
            min_w = line.aw;
            let d = (line.aw - line.bw).abs();
            if d > tol {
                let segments = (d / tol).ceil() as usize;
                let seg_len = len / segments as f64;
                let (ux, uy) = ((line.b.0 - line.a.0) / len, (line.b.1 - line.a.1) / len);
                let mut pieces = Vec::with_capacity(segments);
                for j in 0..segments {
                    let t0 = j as f64 * seg_len;
                    let t1 = if j + 1 == segments {
                        len
                    } else {
                        (j + 1) as f64 * seg_len
                    };
                    let a = (line.a.0 + ux * t0, line.a.1 + uy * t0);
                    let b = if j + 1 == segments {
                        line.b
                    } else {
                        (line.a.0 + ux * t1, line.a.1 + uy * t1)
                    };
                    let w_at = |t: f64| line.aw + t * (line.bw - line.aw) / len;
                    pieces.push(ThickLine {
                        a,
                        b,
                        aw: w_at(t0),
                        bw: if j + 1 == segments { line.bw } else { w_at(t1) },
                    });
                }
                lines.splice(i..=i, pieces);
                continue;
            }
        } else {
            max_w = max_w.max(line.aw.max(line.bw));
            min_w = min_w.min(line.aw.min(line.bw));
        }
        i += 1;
    }
    if start < lines.len() {
        let end = lines[lines.len() - 1].b;
        emit(&lines[start..], end, out);
    }

    // A closed polyline kept as one extrusion is a loop.
    if out.len() == first_out + 1 {
        let p = &mut out[first_out];
        if p.points.len() > 3 && p.points.first() == p.points.last() {
            p.points.pop();
            p.closed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_within_tolerance_share_one_extrusion() {
        let pl = ThickPolyline {
            points: vec![(0.0, 0.0), (5.0 * SCALE, 0.0), (10.0 * SCALE, 0.0)],
            widths: vec![0.30 * SCALE, 0.32 * SCALE, 0.32 * SCALE, 0.33 * SCALE],
            endpoints: (true, true),
        };
        let mut out = Vec::new();
        variable_width(&pl, 0.2, &mut out);
        assert_eq!(out.len(), 1);
        let expect = 0.3175 + 0.2 * (1.0 - std::f64::consts::FRAC_PI_4);
        assert!((out[0].width - expect).abs() < 0.01, "{}", out[0].width);
    }

    #[test]
    fn a_widening_line_is_split() {
        let pl = ThickPolyline {
            points: vec![(0.0, 0.0), (10.0 * SCALE, 0.0)],
            widths: vec![0.1 * SCALE, 0.6 * SCALE],
            endpoints: (true, true),
        };
        let mut out = Vec::new();
        variable_width(&pl, 0.2, &mut out);
        assert!(out.len() >= 5, "{}", out.len());
        assert!(out.windows(2).all(|w| w[1].width > w[0].width));
    }
}
