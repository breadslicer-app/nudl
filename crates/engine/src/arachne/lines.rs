//! Variable-width lines (`ExtrusionLine`), and the clean-ups
//! `WallToolPaths` runs on them: stitching the per-quad pieces into long
//! lines and closed loops (`PolylineStitcher`), dropping tiny odd lines and
//! simplifying (`ExtrusionLine::simplify`).

use std::collections::HashMap;

use super::geom::{P, dist_infinite_sq, intersection_infinite};

/// One point of a line, with the line's width there (a spacing, nm).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Junction {
    pub(crate) p: P,
    pub(crate) w: i64,
    pub(crate) perimeter_index: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExtrusionLine {
    /// 0 is the outer wall.
    pub(crate) inset_idx: usize,
    /// A single line down the middle of a region (not one side of a pair).
    pub(crate) is_odd: bool,
    pub(crate) is_closed: bool,
    pub(crate) junctions: Vec<Junction>,
}

impl ExtrusionLine {
    pub(crate) fn polyline_length(&self) -> i64 {
        self.junctions.windows(2).map(|w| (w[1].p - w[0].p).norm()).sum()
    }

    /// `ExtrusionLine::simplify`.
    pub(crate) fn simplify(&mut self, smallest_sq: i64, allowed_error_sq: i64, max_area_deviation: i64) {
        let min_size = if self.is_closed { 3 } else { 2 };
        if self.junctions.len() <= min_size {
            return;
        }
        let js = &self.junctions;
        let mut out: Vec<Junction> = vec![js[0]];
        let mut prev_prev = js[0];
        let mut prev = js[0];
        let initial = js[1];
        let mut acc = prev.p.x * initial.p.y - prev.p.y * initial.p.x;
        for i in 1..js.len() - 1 {
            let current = js[i];
            let next = js[i + 1];
            let removed_next = current.p.x * next.p.y - current.p.y * next.p.x;
            let negative_closing = next.p.x * prev.p.y - next.p.y * prev.p.x;
            acc += removed_next;
            let length2 = (current.p - prev.p).sq();
            if length2 < 25_000 {
                continue;
            }
            let area_so_far = acc + negative_closing;
            let base2 = (next.p - prev.p).sq();
            if base2 == 0 {
                continue;
            }
            let height2 = (area_so_far as f64 * area_so_far as f64 / base2 as f64) as i64;
            let area_error = extrusion_area_deviation(prev, current, next);
            if height2 <= 1000
                && dist_infinite_sq(prev.p, next.p, current.p).0.sqrt() <= 1000.0
                && area_error <= max_area_deviation
            {
                continue;
            }
            if length2 < smallest_sq && height2 <= allowed_error_sq {
                let next_len2 = (current.p - next.p).sq();
                if next_len2 > 4 * smallest_sq {
                    let ip = intersection_infinite(prev_prev.p, prev.p, current.p, next.p);
                    let good = ip.filter(|ip| {
                        dist_infinite_sq(prev.p, current.p, *ip).0 <= allowed_error_sq as f64
                            && (*ip - prev.p).sq() <= smallest_sq
                            && (*ip - next.p).sq() <= smallest_sq
                    });
                    if let Some(ip) = good {
                        let added = Junction {
                            p: ip,
                            w: current.w,
                            perimeter_index: current.perimeter_index,
                        };
                        if !out.is_empty() {
                            out.pop();
                            prev = prev_prev;
                        }
                        acc = removed_next;
                        prev_prev = prev;
                        prev = added;
                        out.push(added);
                        continue;
                    }
                } else {
                    continue;
                }
            }
            acc = removed_next;
            prev_prev = prev;
            prev = current;
            out.push(current);
        }
        let mut last = js[js.len() - 1];
        if (js[0].p - last.p).sq() == 0 {
            last.p = js[0].p;
        }
        out.push(last);
        self.junctions = out;
    }
}

/// `ExtrusionLine::calculateExtrusionAreaDeviationError`.
fn extrusion_area_deviation(a: Junction, b: Junction, c: Junction) -> i64 {
    let ab = (b.p - a.p).norm();
    let bc = (c.p - b.p).norm();
    let width_diff = (b.w - a.w).abs().max((c.w - b.w).abs());
    if width_diff > 1 {
        let ab_w = (a.w + b.w) / 2;
        let bc_w = (b.w + c.w) / 2;
        let ac = (c.p - a.p).norm().max(1);
        let avg = (ab * ab_w + bc * bc_w) / ac;
        (ab_w - avg).abs() * ab + (bc_w - avg).abs() * bc
    } else if ab > bc {
        width_diff * bc
    } else {
        width_diff * ab
    }
}

/// `PolylineStitcher<VariableWidthLines>::stitch`: joins line ends closer
/// than `max_stitch_distance` (preferring exact matches under
/// `snap_distance`), returning (open lines, closed loops).
pub(crate) fn stitch(
    lines: &[ExtrusionLine],
    max_stitch_distance: i64,
    snap_distance: i64,
) -> (Vec<ExtrusionLine>, Vec<ExtrusionLine>) {
    let mut result_lines = Vec::new();
    let mut result_polygons = Vec::new();
    if lines.is_empty() {
        return (result_lines, result_polygons);
    }
    // Grid of line ends: (line, is_start).
    let cell = max_stitch_distance.max(1);
    let key = |p: P| (p.x.div_euclid(cell), p.y.div_euclid(cell));
    let mut grid: HashMap<(i64, i64), Vec<(usize, bool)>> = HashMap::new();
    for (i, l) in lines.iter().enumerate() {
        if l.junctions.is_empty() {
            continue;
        }
        grid.entry(key(l.junctions[0].p)).or_default().push((i, true));
        grid.entry(key(l.junctions[l.junctions.len() - 1].p)).or_default().push((i, false));
    }
    let end_point = |i: usize, start: bool| -> P {
        let j = &lines[i].junctions;
        if start { j[0].p } else { j[j.len() - 1].p }
    };
    let mut processed = vec![false; lines.len()];
    for line_idx in 0..lines.len() {
        if processed[line_idx] || lines[line_idx].junctions.is_empty() {
            continue;
        }
        processed[line_idx] = true;
        let line = &lines[line_idx];
        let mut should_close = line.is_odd;
        let mut chain = line.clone();
        let mut closing = false;
        for reverse in [false, true] {
            if reverse {
                chain.junctions.reverse();
            }
            let mut chain_length = chain.polyline_length();
            loop {
                let from = chain.junctions[chain.junctions.len() - 1].p;
                let front = chain.junctions[0].p;
                let mut closest: Option<(usize, bool)> = None;
                let mut closest_d = i64::MAX;
                closing = false;
                let (cx, cy) = key(from);
                'cells: for gx in cx - 1..=cx + 1 {
                    for gy in cy - 1..=cy + 1 {
                        let Some(items) = grid.get(&(gx, gy)) else { continue };
                        for &(ni, nstart) in items {
                            let np = end_point(ni, nstart);
                            let mut d = (np - from).norm();
                            if d > max_stitch_distance {
                                continue;
                            }
                            let mut is_closing = false;
                            if (np - front).sq() < snap_distance * snap_distance {
                                if chain_length + d < 3 * max_stitch_distance || chain.junctions.len() <= 2 {
                                    continue;
                                }
                                is_closing = true;
                                if should_close {
                                    d -= 10_000;
                                } else {
                                    d += 10_000;
                                }
                            } else if processed[ni] {
                                continue;
                            }
                            let would_reverse = !nstart != reverse;
                            if !lines[ni].is_odd && would_reverse {
                                continue;
                            }
                            if lines[ni].is_odd != chain.is_odd {
                                continue;
                            }
                            if d < closest_d {
                                closest_d = d;
                                closest = Some((ni, nstart));
                                closing = is_closing;
                            }
                            if d < snap_distance {
                                break 'cells;
                            }
                        }
                    }
                }
                let Some((ci, cstart)) = closest else {
                    closing = false;
                    break;
                };
                if closing {
                    break;
                }
                let seg = (chain.junctions[chain.junctions.len() - 1].p - end_point(ci, cstart)).norm();
                let old = chain.junctions.len();
                let other = &lines[ci].junctions;
                let skip = usize::from(seg < snap_distance);
                if cstart {
                    chain.junctions.extend(other.iter().skip(skip).copied());
                } else {
                    chain.junctions.extend(other.iter().rev().skip(skip).copied());
                }
                for i in old.max(1)..chain.junctions.len() {
                    chain_length += (chain.junctions[i].p - chain.junctions[i - 1].p).norm();
                }
                should_close &= !lines[ci].is_odd;
                processed[ci] = true;
            }
            if closing {
                if reverse {
                    chain.junctions.reverse();
                }
                break;
            }
        }
        if closing {
            result_polygons.push(chain);
        } else {
            if !line.is_odd {
                chain.junctions.reverse();
            }
            result_lines.push(chain);
        }
    }
    (result_lines, result_polygons)
}
