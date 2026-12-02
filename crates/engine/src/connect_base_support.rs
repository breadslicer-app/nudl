//! `Fill::connect_base_support` (Bambu Studio 02.07, Fill/FillBase.cpp:2150-2603)
//! and the helpers only it uses: the sparse support base's vertical lines are
//! joined along the boundary by the arches that support them best (vertical
//! arches first, then arches by their "support cost", a zig-zag, end caps,
//! T-joints and long arches).
//!
//! A child of `infill_connect`, whose graph (`create_boundary_infill_graph`)
//! and `take_*` helpers it shares. Joint indices stand for Bambu's
//! `ContourIntersectionPoint*`; the algorithms are kept line by line,
//! including their quirks (each is named where it is kept).
//!
//! All lengths are in integer units (see [`nudl_geom::SCALE`]).

use nudl_geom::{Path, Paths, Point};

use super::{Graph, NONE, SCALED_EPSILON, build_graph, ccw_distance, cw_distance, lerp, root, take, take_ccw_full, take_ccw_limited, take_cw_full, take_cw_limited, take_limited, thick_collision};

/// libslic3r's `SCALING_FACTOR`; `scale_(v)` is `v / SCALING_FACTOR`.
const SCALING_FACTOR: f64 = 0.000_001;

/// libslic3r's `scale_` macro.
fn scale_(v: f64) -> f64 {
    v / SCALING_FACTOR
}

/// `next_idx_modulo` (Utils.hpp:536-541).
fn next_idx_modulo(idx: usize, count: usize) -> usize {
    if idx + 1 == count { 0 } else { idx + 1 }
}

/// `prev_idx_modulo` (Utils.hpp:528-533).
fn prev_idx_modulo(idx: usize, count: usize) -> usize {
    if idx == 0 { count - 1 } else { idx - 1 }
}

/// `line_alg::distance_to_squared(Linef, Vec2d)` (Line.hpp:41-77): squared
/// distance of `p` from the segment `a`-`b`.
fn line_distance_to_squared(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> f64 {
    let v = [b[0] - a[0], b[1] - a[1]];
    let va = [p[0] - a[0], p[1] - a[1]];
    let l2 = v[0] * v[0] + v[1] * v[1];
    if l2 == 0.0 {
        return va[0] * va[0] + va[1] * va[1];
    }
    let t = (va[0] * v[0] + va[1] * v[1]) / l2;
    if t <= 0.0 {
        va[0] * va[0] + va[1] * va[1]
    } else if t >= 1.0 {
        let d = [p[0] - b[0], p[1] - b[1]];
        d[0] * d[0] + d[1] * d[1]
    } else {
        let d = [t * v[0] - va[0], t * v[1] - va[1]];
        d[0] * d[0] + d[1] * d[1]
    }
}

fn to_f(p: Point) -> [f64; 2] {
    [p.x as f64, p.y as f64]
}

/// `Polyline::length` (MultiPoint length of the open polyline).
fn polyline_length(pl: &[Point]) -> f64 {
    pl.windows(2).map(|w| nudl_geom::dist(w[0], w[1])).sum()
}

/// `Polyline::clip_end` (Polyline.cpp:52-92, the part without arc fitting):
/// removes `distance` from the end; the polyline ends up empty when it is not
/// longer than `distance`.
fn clip_end(pl: &mut Path, mut distance: f64) {
    while distance > 0.0 {
        let Some(last_point) = pl.pop() else {
            return;
        };
        let Some(&new_last) = pl.last() else {
            return;
        };
        let v = [(new_last.x - last_point.x) as f64, (new_last.y - last_point.y) as f64];
        let lsqr = v[0] * v[0] + v[1] * v[1];
        if lsqr > distance * distance {
            let k = distance / lsqr.sqrt();
            // `(last_point + v * k).cast<coord_t>()`: truncated.
            pl.push(Point::new((last_point.x as f64 + v[0] * k) as i64, (last_point.y as f64 + v[1] * k) as i64));
            break;
        }
        distance -= lsqr.sqrt();
    }
}

/// `Polyline::clip_start` (Polyline.cpp:95-101).
fn clip_start(pl: &mut Path, distance: f64) {
    pl.reverse();
    clip_end(pl, distance);
    if pl.len() >= 2 {
        pl.reverse();
    }
}

/// `BoundaryInfillGraph::Direction` (FillBase.cpp:1219-1225).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Left,
    Right,
    Up,
    Down,
    Taken,
}

/// `BoundaryInfillGraph::dir` (FillBase.cpp:1227-1231).
fn dir(p1: Point, p2: Point) -> Direction {
    if p1.x == p2.x {
        if p1.y < p2.y { Direction::Up } else { Direction::Down }
    } else if p1.x < p2.x {
        Direction::Right
    } else {
        Direction::Left
    }
}

/// The `BoundaryInfillGraph` helpers `connect_base_support` uses
/// (FillBase.cpp:1187-1265; `infill_end_point` and
/// `interpolate_contour_point` are not used by it and are left out).
impl Graph {
    /// `BoundaryInfillGraph::point` (FillBase.cpp:1192-1196).
    fn point(&self, j: usize) -> Point {
        let cp = &self.joints[j];
        self.boundary[cp.contour][cp.point]
    }

    /// `BoundaryInfillGraph::dir_prev` (FillBase.cpp:1233-1238).
    fn dir_prev(&self, j: usize) -> Direction {
        let cp = &self.joints[j];
        if cp.could_take_prev() { dir(self.point(j), self.point(cp.prev)) } else { Direction::Taken }
    }

    /// `BoundaryInfillGraph::dir_next` (FillBase.cpp:1240-1245).
    fn dir_next(&self, j: usize) -> Direction {
        let cp = &self.joints[j];
        if cp.could_take_next() { dir(self.point(j), self.point(cp.next)) } else { Direction::Taken }
    }

    /// `BoundaryInfillGraph::prev_vertical` (FillBase.cpp:1258-1260).
    fn prev_vertical(&self, j: usize) -> bool {
        self.point(j).x == self.point(self.joints[j].prev).x
    }

    /// `BoundaryInfillGraph::next_vertical` (FillBase.cpp:1262-1264).
    fn next_vertical(&self, j: usize) -> bool {
        self.point(j).x == self.point(self.joints[j].next).x
    }
}

/// `BoundaryInfillGraph::first` (FillBase.cpp:1247-1249): the joint at the
/// front of its infill line.
fn first(j: usize) -> bool {
    j & 1 == 0
}

/// `BoundaryInfillGraph::other` (FillBase.cpp:1251-1257): the joint at the
/// other end of the same infill line.
fn other(j: usize) -> usize {
    j ^ 1
}

/// `mark_boundary_segments_overlapping_infill` (FillBase.cpp:1267-1351):
/// after `mark_boundary_segments_touching_infill`, short boundary pieces
/// still unmarked but fully covered by the untrimmed infill line (within
/// `radius` of it) are trimmed. `spacing` is scaled.
fn mark_boundary_segments_overlapping_infill(g: &mut Graph, infill: &[Path], spacing: f64) {
    for j in 0..g.joints.len() {
        let cp = g.joints[j];
        // Bambu reaches every end point through its contour; an end that did
        // not project on the boundary would be undefined behaviour there.
        if cp.contour == NONE {
            continue;
        }
        let contour = &g.boundary[cp.contour];
        let contour_params = &g.params[cp.contour];
        let n = contour.len();
        let clen = contour_params[n];
        let infill_polyline = &infill[j / 2];
        let radius = 0.5 * (spacing + SCALED_EPSILON);
        let la = to_f(infill_polyline[0]);
        let lb = to_f(infill_polyline[infill_polyline.len() - 1]);
        if g.joints[j].could_take_next() {
            let mut inside = true;
            let end = g.joints[cp.next].point;
            let mut i = cp.point;
            while i != end {
                let jn = next_idx_modulo(i, n);
                let seg_pt2 = to_f(contour[jn]);
                if line_distance_to_squared(la, lb, seg_pt2) < radius * radius {
                    // The segment is completely inside.
                } else {
                    // Bambu ignores the result: a miss leaves the interval
                    // value-initialised to (0, 0).
                    let interval = thick_collision(to_f(contour[i]), seg_pt2, la, lb, radius).unwrap_or((0.0, 0.0));
                    let len_out = ccw_distance(contour_params[cp.point], contour_params[i], clen) + interval.1;
                    if len_out < g.joints[j].not_taken_next {
                        inside = false;
                        break;
                    }
                }
                if ccw_distance(contour_params[cp.point], contour_params[jn], clen) >= g.joints[j].not_taken_next {
                    break;
                }
                i = jn;
            }
            if inside {
                if !g.joints[j].next_trimmed {
                    g.joints[cp.next].trim_prev(0.0);
                }
                g.joints[j].trim_next(0.0);
            }
        } else {
            g.joints[j].trim_next(0.0);
        }
        if g.joints[j].could_take_prev() {
            let mut inside = true;
            let end = g.joints[cp.prev].point;
            let mut i = cp.point;
            while i != end {
                let jp = prev_idx_modulo(i, n);
                let seg_pt2 = to_f(contour[jp]);
                if line_distance_to_squared(la, lb, seg_pt2) < radius * radius {
                    // The segment is completely inside.
                } else {
                    let interval = thick_collision(to_f(contour[i]), seg_pt2, la, lb, radius).unwrap_or((0.0, 0.0));
                    let len_out = cw_distance(contour_params[cp.point], contour_params[i], clen) + interval.1;
                    if len_out < g.joints[j].not_taken_prev {
                        inside = false;
                        break;
                    }
                }
                if cw_distance(contour_params[cp.point], contour_params[jp], clen) >= g.joints[j].not_taken_prev {
                    break;
                }
                i = jp;
            }
            if inside {
                if !g.joints[j].prev_trimmed {
                    g.joints[cp.prev].trim_next(0.0);
                }
                g.joints[j].trim_prev(0.0);
            }
        } else {
            g.joints[j].trim_prev(0.0);
        }
    }
}

/// `base_support_extend_infill_lines` (FillBase.cpp:1735-1853): an infill
/// line end whose boundary runs on nearly in the line's direction (within
/// `0.33 line_spacing` sideways, for over `0.5 line_spacing`) is extended
/// along it. `spacing` is in mm, as Bambu's.
fn base_support_extend_infill_lines(infill: &mut [Path], g: &mut Graph, spacing: f64, density: f64) {
    let line_spacing = scale_(spacing) / density;
    // Maximum deviation perpendicular to the infill line to allow merging as a continuation of the same infill line.
    let dist_max_x = (line_spacing * 0.33) as i64;
    // Minimum length of the arc away from the infill end point to allow merging as a continuation of the same infill line.
    let dist_min_y = (line_spacing * 0.5) as i64;

    for j in 0..g.joints.len() {
        let cp = g.joints[j];
        if cp.contour == NONE {
            continue;
        }
        let contour = &g.boundary[cp.contour];
        let contour_param = &g.params[cp.contour];
        let n = contour.len();
        let clen = contour_param[n];
        let pt = contour[cp.point];
        let first = first(j);
        let mut extend_next_idx: Option<usize> = None;
        let mut extend_prev_idx: Option<usize> = None;
        // Uninitialised in Bambu; only read when the matching index is set.
        let mut dist_y_prev: i64 = 0;
        let mut dist_y_next: i64 = 0;
        let mut arc_len_prev = 0.0;
        let mut arc_len_next = 0.0;

        if !g.next_vertical(j) {
            let mut i = cp.point;
            let mut jj = next_idx_modulo(i, n);
            let stop = g.joints[cp.next].point;
            while jj != stop {
                let p2 = contour[jj];
                if (p2.x - pt.x).abs() > dist_max_x {
                    break;
                }
                i = jj;
                jj = next_idx_modulo(jj, n);
            }
            if i != cp.point {
                let p2 = contour[i];
                let mut dist_y = p2.y - pt.y;
                if first {
                    dist_y = -dist_y;
                }
                if dist_y > dist_min_y {
                    arc_len_next = ccw_distance(contour_param[cp.point], contour_param[i], clen);
                    if arc_len_next < cp.not_taken_next {
                        extend_next_idx = Some(i);
                        dist_y_next = dist_y;
                    }
                }
            }
        }

        if !g.prev_vertical(j) {
            let mut i = cp.point;
            let mut jj = prev_idx_modulo(i, n);
            let stop = g.joints[cp.prev].point;
            while jj != stop {
                let p2 = contour[jj];
                if (p2.x - pt.x).abs() > dist_max_x {
                    break;
                }
                i = jj;
                jj = prev_idx_modulo(jj, n);
            }
            if i != cp.point {
                let p2 = contour[i];
                let mut dist_y = p2.y - pt.y;
                if first {
                    dist_y = -dist_y;
                }
                if dist_y > dist_min_y {
                    arc_len_prev = ccw_distance(contour_param[i], contour_param[cp.point], clen);
                    if arc_len_prev < cp.not_taken_prev {
                        extend_prev_idx = Some(i);
                        dist_y_prev = dist_y;
                    }
                }
            }
        }

        if extend_prev_idx.is_some() && extend_next_idx.is_some() {
            // Bambu: `dist_y_prev < dist_y_next ? extend_prev_idx : extend_next_idx = -1;`
            // parses as `cond ? extend_prev_idx : (extend_next_idx = -1)`, so
            // the next side is dropped only when the condition is false; the
            // prev side is taken first below either way.
            if dist_y_prev >= dist_y_next {
                extend_next_idx = None;
            }
        }

        let infill_line = &mut infill[j / 2];
        if let Some(ep) = extend_prev_idx {
            if first {
                infill_line.reverse();
            }
            take_cw_full(infill_line, contour, cp.point, ep);
            if first {
                infill_line.reverse();
            }
            g.joints[j].point = ep;
            if cp.prev_trimmed {
                g.joints[j].not_taken_prev -= arc_len_prev;
            } else {
                let v = ccw_distance(contour_param[g.joints[cp.prev].point], contour_param[ep], clen);
                g.joints[j].not_taken_prev = v;
                g.joints[cp.prev].not_taken_next = v;
            }
            g.joints[j].trim_next(0.0);
            let nx = g.joints[j].next;
            g.joints[nx].prev_trimmed = true;
        } else if let Some(en) = extend_next_idx {
            if first {
                infill_line.reverse();
            }
            take_ccw_full(infill_line, contour, cp.point, en);
            if first {
                infill_line.reverse();
            }
            g.joints[j].point = en;
            g.joints[j].trim_prev(0.0);
            let pv = g.joints[j].prev;
            g.joints[pv].next_trimmed = true;
            if cp.next_trimmed {
                g.joints[j].not_taken_next -= arc_len_next;
            } else {
                let v = ccw_distance(contour_param[en], contour_param[g.joints[cp.next].point], clen);
                g.joints[j].not_taken_next = v;
                g.joints[cp.next].not_taken_prev = v;
            }
        }
    }
}

/// `emit_loops_in_band`'s `Side` (FillBase.cpp:1922-1927).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
    Mid,
    Unknown,
}

/// `emit_loops_in_band`'s `InOutBand` (FillBase.cpp:1929-1932).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InOutBand {
    Entering,
    Leaving,
}

/// `emit_loops_in_band`'s `State` (FillBase.cpp:1934-2006).
struct BandState<'a> {
    left: i64,
    right: i64,
    min_length: f64,
    polylines_out: &'a mut Vec<Path>,
    polyline: Path,
    polyline_end: usize,
    side1: Side,
    side2: Side,
}

impl BandState<'_> {
    fn add_inner_point(&mut self, p: Point) {
        self.polyline.push(p);
    }

    fn add_outer_point(&mut self, p: Point) {
        if self.polyline_end > 0 {
            self.polyline.push(p);
        }
    }

    fn add_interpolated_point(&mut self, p1: Point, p2: Point, side: Side, inout: InOutBand) {
        debug_assert!(side == Side::Left || side == Side::Right);
        let x = if side == Side::Left { self.left } else { self.right };
        let y = p1.y + ((x - p1.x) as f64 * (p2.y - p1.y) as f64 / (p2.x - p1.x) as f64) as i64;
        if inout == InOutBand::Leaving {
            debug_assert!(self.polyline_end == 0);
            self.polyline_end = self.polyline.len();
            self.polyline.push(Point::new(x, y));
        } else if self.polyline_end > 0 {
            if (self.side1 == Side::Left) == (y - self.polyline[self.polyline_end].y < 0) {
                // Emit the vertical segment. Remove the point, where the source contour was split the last time at m_left / m_right.
                self.polyline.remove(self.polyline_end);
            } else {
                // Don't emit the vertical segment, split the contour.
                self.finalize();
                self.polyline.push(Point::new(x, y));
            }
            self.polyline_end = 0;
        } else {
            self.polyline.push(Point::new(x, y));
        }
    }

    fn finalize(&mut self) {
        self.polyline.truncate(self.polyline_end);
        if !self.polyline.is_empty() {
            let joins = self.polylines_out.last().is_some_and(|back| {
                let (b, f) = (back[back.len() - 1], self.polyline[0]);
                let (dx, dy) = (b.x - f.x, b.y - f.y);
                // `squaredNorm() < SCALED_EPSILON`: a squared length against
                // the (unsquared) epsilon, as Bambu compares.
                ((dx * dx + dy * dy) as f64) < SCALED_EPSILON
            });
            if joins {
                let back = self.polylines_out.last_mut().expect("checked above");
                back.extend_from_slice(&self.polyline[1..]);
            } else if polyline_length(&self.polyline) > self.min_length {
                self.polylines_out.push(std::mem::take(&mut self.polyline));
            }
            self.polyline.clear();
        }
    }
}

/// `emit_loops_in_band` (FillBase.cpp:1855-2042): emits the parts of the
/// contour from `tbegin` to `tend` inside the vertical band `(left, right)`.
#[allow(clippy::too_many_arguments)]
fn emit_loops_in_band(left: i64, right: i64, contour: &[Point], contour_params: &[f64], tbegin: f64, tend: f64, min_length: f64, polylines_out: &mut Vec<Path>) {
    let n = contour.len();
    debug_assert!(left < right);
    debug_assert!(n + 1 == contour_params.len());
    // Bambu asserts these (and `ibegin != iend` below); returning keeps a
    // degenerate input from indexing out of range.
    if n < 3 {
        return;
    }

    // Find iterators of the range of segments, where the first and last segment contains tbegin and tend.
    let mut ibegin = contour_params.partition_point(|&p| p < tbegin);
    let mut iend = contour_params.partition_point(|&p| p < tend);
    if ibegin == contour_params.len() || iend == contour_params.len() {
        return;
    }
    if contour_params[ibegin] != tbegin {
        if ibegin == 0 {
            return;
        }
        ibegin -= 1;
    }
    if ibegin == n {
        ibegin = 0;
    }
    if iend == n {
        iend = 0;
    }

    // Trim the start and end segment to calculate start and end points.
    // `next_value_modulo` / `prev_value_modulo` take the modulo of each
    // container's own size: `contour_params` has n + 1 entries, so for
    // `iend == 0` (after wrapping from n) the end point is interpolated with
    // `params[n]`, as Bambu does.
    let pbegin = {
        let t1 = contour_params[ibegin];
        let t2 = contour_params[next_idx_modulo(ibegin, n + 1)];
        lerp(contour[ibegin], contour[next_idx_modulo(ibegin, n)], (tbegin - t1) / (t2 - t1))
    };
    let pend = {
        let t1 = contour_params[iend];
        let t2 = contour_params[prev_idx_modulo(iend, n + 1)];
        lerp(contour[iend], contour[prev_idx_modulo(iend, n)], (tend - t1) / (t2 - t1))
    };

    let mut state = BandState { left, right, min_length, polylines_out, polyline: Path::new(), polyline_end: 0, side1: Side::Unknown, side2: Side::Unknown };

    let side = |p: Point| {
        if p.x < left {
            Side::Left
        } else if p.x > right {
            Side::Right
        } else {
            Side::Mid
        }
    };
    let mut p1 = pbegin;
    state.side1 = side(p1);
    if state.side1 == Side::Mid {
        state.add_inner_point(p1);
    }

    let mut i = ibegin;
    while i != iend {
        let mut inext = i + 1;
        if inext == n {
            inext = 0;
        }
        let p2 = if inext == iend { pend } else { contour[inext] };
        state.side2 = side(p2);
        if state.side1 == Side::Mid {
            if state.side2 == Side::Mid {
                // Inside the band.
                state.add_inner_point(p2);
            } else {
                // From intisde the band to the outside of the band.
                state.add_interpolated_point(p1, p2, state.side2, InOutBand::Leaving);
                state.add_outer_point(p2);
            }
        } else if state.side2 == Side::Mid {
            // From outside the band into the band.
            state.add_interpolated_point(p1, p2, state.side1, InOutBand::Entering);
            state.add_inner_point(p2);
        } else if state.side1 != state.side2 {
            // Both points outside the band.
            state.add_interpolated_point(p1, p2, state.side1, InOutBand::Entering);
            state.add_interpolated_point(p1, p2, state.side2, InOutBand::Leaving);
        } else {
            // Complete segment is outside.
            state.add_outer_point(p2);
        }
        state.side1 = state.side2;
        p1 = p2;
        i = inext;
    }
    state.finalize();
}

/// `SupportArcCost` (FillBase.cpp:2062-2073).
#[derive(Clone, Copy, Debug, Default)]
struct SupportArcCost {
    /// Connecting one end of an infill line to the other end of the same infill line.
    self_loop: bool,
    /// Some of the arc touches some infill line (never read by Bambu either).
    #[allow(dead_code)]
    open: bool,
    /// How needed is this arch for support structural stability.
    cost: f64,
}

/// `evaluate_support_arch_cost` (FillBase.cpp:2075-2093): the farthest any
/// point of the arch lies from its chord or outside its y range.
fn evaluate_support_arch_cost(pl: &[Point]) -> f64 {
    let front = pl[0];
    let back = pl[pl.len() - 1];
    let mut ymin = front.y;
    let mut ymax = back.y;
    if ymin > ymax {
        std::mem::swap(&mut ymin, &mut ymax);
    }
    let mut dmax = 0.0_f64;
    let (a, b) = (to_f(front), to_f(back));
    for pt in pl {
        let d_line = line_distance_to_squared(a, b, to_f(*pt)).sqrt();
        let d_y = (pt.y - ymax).max(ymin - pt.y) as f64;
        dmax = dmax.max(d_line).max(d_y);
    }
    dmax
}

/// `evaluate_support_arches` (FillBase.cpp:2095-2147): the costs of the prev
/// (`[2 j]`) and next (`[2 j + 1]`) arch of every joint `j`.
fn evaluate_support_arches(g: &Graph) -> Vec<SupportArcCost> {
    let mut arches = vec![SupportArcCost::default(); g.joints.len() * 2];
    let mut pl = Path::new();
    for j in 0..g.joints.len() {
        let cp = g.joints[j];
        if cp.contour == NONE {
            continue;
        }
        let other_end = other(j);
        let (contour, params) = (&g.boundary[cp.contour], &g.params[cp.contour]);
        arches[j * 2].self_loop = cp.prev == other_end;
        arches[j * 2].open = cp.prev_trimmed;
        arches[j * 2 + 1].self_loop = cp.next == other_end;
        arches[j * 2 + 1].open = cp.next_trimmed;

        if cp.not_taken_next > SCALED_EPSILON {
            pl.clear();
            pl.push(g.point(j));
            if cp.next_trimmed {
                take_ccw_limited(&mut pl, contour, params, cp.point, g.joints[cp.next].point, cp.not_taken_next);
            } else {
                take_ccw_full(&mut pl, contour, cp.point, g.joints[cp.next].point);
            }
            arches[j * 2 + 1].cost = evaluate_support_arch_cost(&pl);
        }

        if cp.not_taken_prev > SCALED_EPSILON {
            pl.clear();
            pl.push(g.point(j));
            if cp.prev_trimmed {
                take_cw_limited(&mut pl, contour, params, cp.point, g.joints[cp.prev].point, cp.not_taken_prev);
            } else {
                take_cw_full(&mut pl, contour, cp.point, g.joints[cp.prev].point);
            }
            arches[j * 2].cost = evaluate_support_arch_cost(&pl);
        }
    }
    arches
}

/// `connect_base_support`'s `take_next` lambda (FillBase.cpp:2273-2334):
/// connects the infill lines at `cp` and `cp.next_on_contour` along the arch
/// between them; when the whole arch cannot be taken, takes the line at `cp`
/// (`take_first`) or at `cp.next_on_contour` with the part of the arch it may
/// take. A single joint on a contour extrudes the full loop.
#[allow(clippy::too_many_arguments)]
fn take_next(g: &mut Graph, infill: &mut [Path], merged_with: &mut [usize], cp: usize, take_first: bool, line_half_width: f64, trim_length: f64) {
    let cp1 = cp;
    let cp2 = g.joints[cp].next;
    if if take_first { g.joints[cp1].consumed } else { g.joints[cp2].consumed } {
        return;
    }
    let polyline_idx1 = root(merged_with, cp1 / 2);
    let polyline_idx2 = root(merged_with, cp2 / 2);
    let c = g.joints[cp1].contour;
    let mut trimmed = if take_first { g.joints[cp1].next_trimmed } else { g.joints[cp2].prev_trimmed };
    if !trimmed {
        // Trim the end if closing a loop or making a T-joint.
        trimmed = cp1 == cp2 || polyline_idx1 == polyline_idx2 || if take_first { g.joints[cp2].consumed } else { g.joints[cp1].consumed };
        if !trimmed {
            // Self loop, connecting the end points of the same infill line.
            trimmed = cp2 == other(cp1);
        }
        if trimmed {
            // Single end point on a contour, a self loop, or closing a chain of infill lines.
            let clen = g.length(c);
            // `path_length_along_contour_ccw` (FillBase.cpp:312-320).
            let len = if cp1 == cp2 { clen } else { ccw_distance(g.joints[cp1].param, g.joints[cp2].param, clen) };
            if take_first {
                g.joints[cp1].trim_next((len - trim_length - SCALED_EPSILON).max(0.0));
                g.joints[cp2].trim_prev(0.0);
            } else {
                g.joints[cp1].trim_next(0.0);
                g.joints[cp2].trim_prev((len - trim_length - SCALED_EPSILON).max(0.0));
            }
        }
    }
    if trimmed {
        if take_first {
            let mut pl = std::mem::take(&mut infill[polyline_idx1]);
            take_limited(g, &mut pl, cp1, cp2, false, 1e10, line_half_width);
            infill[polyline_idx1] = pl;
        } else {
            let mut pl = std::mem::take(&mut infill[polyline_idx2]);
            take_limited(g, &mut pl, cp2, cp1, true, 1e10, line_half_width);
            infill[polyline_idx2] = pl;
        }
    } else if !g.joints[cp1].consumed && !g.joints[cp2].consumed {
        let p1 = g.point(cp1);
        let p2 = g.point(cp2);
        let mut polyline1 = std::mem::take(&mut infill[polyline_idx1]);
        let mut polyline2 = std::mem::take(&mut infill[polyline_idx2]);
        if polyline1.first() == Some(&p1) {
            polyline1.reverse();
        }
        if polyline2.last() == Some(&p2) {
            polyline2.reverse();
        }
        take(g, &mut polyline1, &polyline2, cp1, cp2, false);
        // Mark the second polygon as merged with the first one.
        if polyline_idx2 < polyline_idx1 {
            infill[polyline_idx2] = polyline1;
            merged_with[polyline_idx1] = merged_with[polyline_idx2];
        } else {
            infill[polyline_idx1] = polyline1;
            merged_with[polyline_idx2] = merged_with[polyline_idx1];
        }
    }
}

/// `Fill::connect_base_support` (FillBase.cpp:2150-2603). `infill_ordered`
/// are vertical 2-point lines whose ends lie on `boundary` (both rotated so);
/// `spacing` is the flow spacing in mm and `density` `FillParams::density`,
/// as Bambu takes them. Returns `polylines_out`: perimeters, arches and caps
/// emitted on their own, then the connected infill lines.
///
/// Kept from Bambu: the order of every pass, its constants and its quirks.
/// One difference: `cost_low`, `cost_high` and `cost_veryhigh` are
/// `static const` locals in Bambu, so they keep the `line_spacing` of the
/// first call in the process (whichever thread gets there first); they are
/// computed for each call here.
pub(crate) fn connect_base_support(mut infill_ordered: Vec<Path>, boundary: &Paths, spacing: f64, density: f64) -> Vec<Path> {
    let mut polylines_out: Vec<Path> = Vec::new();
    // `create_boundary_infill_graph` with `clip_distance = 1.7 scale_(spacing)`
    // and `distance_colliding = 0.8 scale_(spacing)` (FillBase.cpp:1474-1482).
    let mut graph = build_graph(&infill_ordered, boundary, scale_(spacing), 1.7, SCALED_EPSILON);

    let line_half_width = 0.5 * scale_(spacing);
    let line_spacing = scale_(spacing) / density;
    let min_arch_length = 1.3 * line_spacing;
    let trim_length = line_half_width * 0.3;

    // After mark_boundary_segments_touching_infill() marks boundary segments overlapping trimmed infill lines,
    // there are possibly some very short boundary segments unmarked, but overlapping the untrimmed infill lines fully.
    // Mark those short boundary segments.
    mark_boundary_segments_overlapping_infill(&mut graph, &infill_ordered, scale_(spacing));

    // Detect loops with zero infill end points connected.
    // Extrude these loops as perimeters.
    {
        let mut num_boundary_contour_infill_points = vec![0usize; graph.boundary.len()];
        for cp in &graph.joints {
            if cp.contour != NONE {
                num_boundary_contour_infill_points[cp.contour] += 1;
            }
        }
        for (i, &num) in num_boundary_contour_infill_points.iter().enumerate() {
            if num == 0 && graph.length(i) > trim_length + 0.5 * line_spacing {
                // Emit a perimeter.
                let mut pl = graph.boundary[i].clone();
                pl.push(pl[0]);
                clip_end(&mut pl, trim_length);
                if pl.len() > 1 {
                    polylines_out.push(pl);
                }
            }
        }
    }

    // Before processing the boundary arches, emit those arches, which were trimmed by the infill lines at both sides, but which
    // depart from the infill line at least once after touching the infill line.
    for j in 0..graph.joints.len() {
        let cp = graph.joints[j];
        if cp.contour == NONE {
            continue;
        }
        let next = graph.joints[cp.next];
        if cp.next_trimmed && next.prev_trimmed {
            // The arch is leaving one infill line to end up at the same infill line or at the neighbouring one.
            let x = graph.point(j).x;
            let (left, right) = if first(j) {
                // `coord_t += double`: computed in double, truncated.
                ((x as f64 + line_half_width) as i64, (x as f64 + (line_spacing - line_half_width)) as i64)
            } else {
                ((x as f64 - (line_spacing - line_half_width)) as i64, (x as f64 - line_half_width) as i64)
            };
            let mut param_start = cp.param + cp.not_taken_next;
            let mut param_end = next.param - next.not_taken_prev;
            let contour_length = graph.length(cp.contour);
            if param_start >= contour_length {
                param_start -= contour_length;
            }
            if param_end < 0.0 {
                param_end += contour_length;
            }
            emit_loops_in_band(left, right, &graph.boundary[cp.contour], &graph.params[cp.contour], param_start, param_end, 0.5 * line_spacing, &mut polylines_out);
        }
    }

    base_support_extend_infill_lines(&mut infill_ordered, &mut graph, spacing, density);

    let mut merged_with: Vec<usize> = (0..infill_ordered.len()).collect();

    let vertical = |d: Direction| d == Direction::Up || d == Direction::Down;
    // When both left / right arch connected to cp is vertical (ends up at the same vertical infill line), which one to take?
    let take_vertical_prev = |g: &Graph, j: usize| {
        let cp = &g.joints[j];
        if cp.prev_trimmed == cp.next_trimmed {
            // Both are either trimmed or not trimmed. Take the longer contour.
            cp.not_taken_prev > cp.not_taken_next
        } else {
            // One is trimmed, the other is not trimmed. Take the not trimmed.
            !cp.prev_trimmed && cp.next_trimmed
        }
    };

    // Consume all vertical arches. If a vertical arch is touching a neighboring vertical infill line, thus the vertical arch is trimmed,
    // only consume the trimmed part if it is longer than min_arch_length.
    for j in 0..graph.joints.len() {
        let cp = graph.joints[j];
        if cp.contour == NONE || cp.consumed {
            continue;
        }
        let cp_other = other(j);
        let dir_prev = graph.dir_prev(j);
        let dir_next = graph.dir_next(j);
        let can_take_prev = vertical(dir_prev) && !graph.joints[cp.prev].consumed && cp.prev != cp_other;
        let can_take_next = vertical(dir_next) && !graph.joints[cp.next].consumed && cp.next != cp_other;
        if can_take_prev && (!can_take_next || take_vertical_prev(&graph, j)) {
            if !cp.prev_trimmed || cp.not_taken_prev > min_arch_length {
                // take previous
                take_next(&mut graph, &mut infill_ordered, &mut merged_with, cp.prev, false, line_half_width, trim_length);
            }
        } else if can_take_next && (!cp.next_trimmed || cp.not_taken_next > min_arch_length) {
            // take next
            take_next(&mut graph, &mut infill_ordered, &mut merged_with, j, true, line_half_width, trim_length);
        }
    }

    let arches = evaluate_support_arches(&graph);
    // `static const` in Bambu (see the function's comment).
    let cost_low = line_spacing * 1.3;
    let cost_high = line_spacing * 2.;
    let cost_veryhigh = line_spacing * 3.;

    {
        // Indices into `arches`.
        let mut selected: Vec<usize> = Vec::with_capacity(graph.joints.len());
        for j in 0..graph.joints.len() {
            let cp = graph.joints[j];
            if cp.contour == NONE || cp.consumed {
                continue;
            }
            let cost_prev = arches[j * 2];
            let cost_next = arches[j * 2 + 1];
            let mut cost_min = cost_prev.cost;
            let mut cost_max = cost_next.cost;
            if cost_min > cost_max {
                std::mem::swap(&mut cost_min, &mut cost_max);
            }
            if cost_max < cost_low || cost_min > cost_high {
                // Don't take any of the prev / next arches now, take zig-zag instead. It does not matter which one will be taken.
                continue;
            }
            let cost_diff_relative = (cost_max - cost_min) / cost_max;
            if cost_diff_relative < 0.25 {
                // Don't take any of the prev / next arches now, take zig-zag instead. It does not matter which one will be taken.
                continue;
            }
            if cost_prev.cost > cost_low {
                selected.push(j * 2);
            }
            if cost_next.cost > cost_low {
                selected.push(j * 2 + 1);
            }
        }
        // Take the longest arch first. Bambu's `std::sort` leaves ties in an
        // unspecified order; MSVC's sorts up to 32 elements by insertion,
        // which is stable, as this sort is.
        selected.sort_by(|&l, &r| arches[r].cost.total_cmp(&arches[l].cost));
        // And connect along the arches.
        for arc in selected {
            let j = arc / 2;
            if !graph.joints[j].consumed {
                let prev = arc & 1 == 0;
                if prev {
                    let pv = graph.joints[j].prev;
                    take_next(&mut graph, &mut infill_ordered, &mut merged_with, pv, false, line_half_width, trim_length);
                } else {
                    take_next(&mut graph, &mut infill_ordered, &mut merged_with, j, true, line_half_width, trim_length);
                }
            }
        }
    }

    // Traverse the unconnected lines in a zig-zag fashion, left to right only.
    for j in 0..graph.joints.len() {
        let cp = graph.joints[j];
        if cp.contour == NONE || cp.consumed {
            continue;
        }
        if first(j) {
            // Only connect if the two lines are not connected by the same line already.
            if root(&mut merged_with, j / 2) != root(&mut merged_with, cp.next / 2) {
                take_next(&mut graph, &mut infill_ordered, &mut merged_with, j, true, line_half_width, trim_length);
            }
        } else if root(&mut merged_with, j / 2) != root(&mut merged_with, cp.prev / 2) {
            take_next(&mut graph, &mut infill_ordered, &mut merged_with, cp.prev, false, line_half_width, trim_length);
        }
    }

    // Add the left caps.
    for j in 0..graph.joints.len() {
        if graph.joints[j].contour == NONE {
            continue;
        }
        let other_end = other(j);
        let loop_next = graph.joints[j].next == other_end;
        let loop_prev = graph.joints[other_end].next == j;
        if loop_prev && graph.joints[j].could_take_prev() {
            let pv = graph.joints[j].prev;
            take_next(&mut graph, &mut infill_ordered, &mut merged_with, pv, false, line_half_width, trim_length);
        }
        if loop_next && graph.joints[j].could_take_next() {
            take_next(&mut graph, &mut infill_ordered, &mut merged_with, j, true, line_half_width, trim_length);
        }
    }

    // Connect with T joints using long arches. Loops could be created only if a very long arc has to be added.
    {
        let mut candidates: Vec<usize> = Vec::new();
        for j in 0..graph.joints.len() {
            let cp = &graph.joints[j];
            if cp.contour == NONE {
                continue;
            }
            if cp.could_take_prev() {
                candidates.push(j * 2);
            }
            if cp.could_take_next() {
                candidates.push(j * 2 + 1);
            }
        }
        // Stable, as for `selected` above.
        candidates.sort_by(|&c1, &c2| arches[c2].cost.total_cmp(&arches[c1].cost));
        for candidate in candidates {
            let j = candidate / 2;
            let prev = candidate & 1 == 0;
            if prev {
                let pv = graph.joints[j].prev;
                if graph.joints[j].could_take_prev() && (root(&mut merged_with, j / 2) != root(&mut merged_with, pv / 2) || arches[candidate].cost > cost_high) {
                    take_next(&mut graph, &mut infill_ordered, &mut merged_with, pv, false, line_half_width, trim_length);
                }
            } else {
                let nx = graph.joints[j].next;
                if graph.joints[j].could_take_next() && (root(&mut merged_with, j / 2) != root(&mut merged_with, nx / 2) || arches[candidate].cost > cost_high) {
                    take_next(&mut graph, &mut infill_ordered, &mut merged_with, j, true, line_half_width, trim_length);
                }
            }
        }
    }

    // Add very long arches and reasonably long caps even if both of its end points were already consumed.
    let cap_cost = 0.5 * line_spacing;
    for j in 0..graph.joints.len() {
        if graph.joints[j].contour == NONE {
            continue;
        }
        let cost_prev = arches[j * 2];
        let cost_next = arches[j * 2 + 1];
        let c = graph.joints[j].contour;
        if graph.joints[j].not_taken_prev > SCALED_EPSILON && (if cost_prev.self_loop { cost_prev.cost > cap_cost } else { cost_prev.cost > cost_veryhigh }) {
            let mut pl: Path = vec![graph.point(j)];
            let pv = graph.joints[j].prev;
            if !graph.joints[j].prev_trimmed {
                let l = graph.joints[j].not_taken_prev - line_half_width;
                graph.joints[j].trim_prev(l);
                graph.joints[pv].trim_next(0.0);
            }
            if graph.joints[j].not_taken_prev > SCALED_EPSILON {
                let (pj, ppv, len) = (graph.joints[j].point, graph.joints[pv].point, graph.joints[j].not_taken_prev);
                take_cw_limited(&mut pl, &graph.boundary[c], &graph.params[c], pj, ppv, len);
                graph.joints[j].trim_prev(0.0);
                clip_start(&mut pl, line_half_width);
                polylines_out.push(pl);
            }
        }
        if graph.joints[j].not_taken_next > SCALED_EPSILON && (if cost_next.self_loop { cost_next.cost > cap_cost } else { cost_next.cost > cost_veryhigh }) {
            let mut pl: Path = vec![graph.point(j)];
            let nx = graph.joints[j].next;
            if !graph.joints[j].next_trimmed {
                let l = graph.joints[j].not_taken_next - line_half_width;
                graph.joints[j].trim_next(l);
                graph.joints[nx].trim_prev(0.0);
            }
            if graph.joints[j].not_taken_next > SCALED_EPSILON {
                let (pj, pnx, len) = (graph.joints[j].point, graph.joints[nx].point, graph.joints[j].not_taken_next);
                take_ccw_limited(&mut pl, &graph.boundary[c], &graph.params[c], pj, pnx, len);
                graph.joints[j].trim_next(0.0);
                clip_start(&mut pl, line_half_width);
                polylines_out.push(pl);
            }
        }
    }

    polylines_out.extend(infill_ordered.into_iter().filter(|pl| !pl.is_empty()));
    polylines_out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn mm(v: f64) -> f64 {
        v * nudl_geom::SCALE
    }

    fn square(s: f64) -> Path {
        vec![point_mm(0.0, 0.0), point_mm(s, 0.0), point_mm(s, s), point_mm(0.0, s)]
    }

    fn total_len(paths: &[Path]) -> f64 {
        paths.iter().map(|p| polyline_length(p)).sum::<f64>() / nudl_geom::SCALE
    }

    /// Vertical lines 1 mm apart in a 10 mm square (spacing 0.4 mm, density
    /// 0.4): no arch is long or vertical enough to be chosen, so the zig-zag
    /// joins all 9 lines into one polyline (bottom 1-2, top 2-3, ...), and
    /// both free ends get a cap along the side walls back towards their own
    /// line, stopping half a line width short of it.
    #[test]
    fn square_lines_join_into_one_zig_zag_with_caps() {
        let lines: Vec<Path> = (1..=9).map(|k| vec![point_mm(f64::from(k), 0.0), point_mm(f64::from(k), 10.0)]).collect();
        let out = connect_base_support(lines, &vec![square(10.0)], 0.4, 0.4);
        assert_eq!(out.len(), 1, "{out:?}");
        let pl = &out[0];
        // 9 lines of 10 mm, 8 links of 1 mm, 2 caps of 12 - 0.2 mm.
        let len = total_len(&out);
        assert!((len - (90.0 + 8.0 + 2.0 * 11.8)).abs() < 1e-3, "length {len}");
        // The caps: one starts on the bottom side 0.2 mm right of x = 0.8...
        let ends = [pl[0], pl[pl.len() - 1]];
        assert!(ends.contains(&point_mm(0.8, 0.0)), "{ends:?}");
        // ... the other on the top side at x = 9.2.
        assert!(ends.contains(&point_mm(9.2, 10.0)), "{ends:?}");
        // Every point on or inside the square.
        for p in pl {
            assert!((0..=mm(10.0) as i64).contains(&p.x) && (0..=mm(10.0) as i64).contains(&p.y), "{p:?}");
        }
    }

    /// A square with a hole: the lines cut by the hole are joined along the
    /// hole and the outer contour, and no connection crosses the hole.
    #[test]
    fn a_hole_is_followed_not_crossed() {
        let mut hole = vec![point_mm(2.5, 2.5), point_mm(7.5, 2.5), point_mm(7.5, 7.5), point_mm(2.5, 7.5)];
        hole.reverse();
        let boundary = vec![square(10.0), hole];
        let mut lines = Vec::new();
        for k in 1..=9 {
            let x = f64::from(k);
            if (3.0..=7.0).contains(&x) {
                lines.push(vec![point_mm(x, 0.0), point_mm(x, 2.5)]);
                lines.push(vec![point_mm(x, 7.5), point_mm(x, 10.0)]);
            } else {
                lines.push(vec![point_mm(x, 0.0), point_mm(x, 10.0)]);
            }
        }
        let n_lines = lines.len();
        let ends: Vec<Point> = lines.iter().flat_map(|l| [l[0], l[1]]).collect();
        let out = connect_base_support(lines, &boundary, 0.4, 0.4);
        assert!(!out.is_empty() && out.len() < n_lines, "{} polylines", out.len());
        let (lo, hi) = (mm(2.5) as i64, mm(7.5) as i64);
        for pl in &out {
            for w in pl.windows(2) {
                let mid = Point::new((w[0].x + w[1].x) / 2, (w[0].y + w[1].y) / 2);
                assert!(!(mid.x > lo && mid.x < hi && mid.y > lo && mid.y < hi), "segment {w:?} crosses the hole");
                assert!((0..=mm(10.0) as i64).contains(&mid.x) && (0..=mm(10.0) as i64).contains(&mid.y), "{w:?}");
            }
        }
        // Every line is still printed: each end point is in the output.
        let all: Vec<Point> = out.iter().flatten().copied().collect();
        for e in ends {
            assert!(all.contains(&e), "line end {e:?} lost");
        }
    }

    /// A contour no line touches is printed as a perimeter, its end clipped
    /// by `0.3` half widths.
    #[test]
    fn an_untouched_contour_becomes_a_perimeter() {
        let out = connect_base_support(Vec::new(), &vec![square(2.0)], 0.4, 0.4);
        assert_eq!(out.len(), 1);
        let len = total_len(&out);
        assert!((len - (8.0 - 0.3 * 0.2)).abs() < 1e-6, "length {len}");
        assert_eq!(out[0][0], point_mm(0.0, 0.0));
    }

    /// A T-shaped region through `FillSupportBase::fill_surface` (support
    /// angle 0: horizontal lines): every point lies inside the region, every
    /// piece that is not an infill line runs along the region's inner offset
    /// (half a line in), and the lines are joined into fewer polylines.
    #[test]
    fn t_shape_through_fill_support_base() {
        use crate::fill::rectilinear::{SupportBaseParams, fill_support_base};
        let t = vec![
            point_mm(0.0, 8.0),
            point_mm(4.0, 8.0),
            point_mm(4.0, 0.0),
            point_mm(8.0, 0.0),
            point_mm(8.0, 8.0),
            point_mm(12.0, 8.0),
            point_mm(12.0, 12.0),
            point_mm(0.0, 12.0),
        ];
        let ex = nudl_geom::union_ex(&vec![t.clone()]).remove(0);
        let spacing = 0.4;
        let params = SupportBaseParams {
            angle: std::f32::consts::FRAC_PI_2,
            refpt: point_mm(6.0, 6.0),
            spacing,
            overlap: 0.0,
            density: (0.4f32 / 1.4f32),
        };
        let out = fill_support_base(&ex, &params);
        assert!(!out.is_empty());
        let inner = nudl_geom::offset(&vec![t], -mm(0.5 * spacing), nudl_geom::Join::Miter);
        let n_horizontal = out.iter().flat_map(|l| l.windows(2)).filter(|w| (w[0].y - w[1].y).abs() <= 2 && (w[0].x - w[1].x).abs() > mm(0.5) as i64).count();
        assert!(out.len() < n_horizontal, "{} polylines for {n_horizontal} lines", out.len());
        for pl in &out {
            for p in pl {
                assert!(nudl_geom::contains(&ex, *p), "{p:?} outside");
            }
            for w in pl.windows(2) {
                if (w[0].y - w[1].y).abs() <= 2 {
                    continue;
                }
                // Not an infill line: on the inner offset.
                let mid = Point::new((w[0].x + w[1].x) / 2, (w[0].y + w[1].y) / 2);
                let d = inner
                    .iter()
                    .flat_map(|c| (0..c.len()).map(move |i| (c[i], c[(i + 1) % c.len()])))
                    .map(|(a, b)| line_distance_to_squared(to_f(a), to_f(b), to_f(mid)).sqrt())
                    .fold(f64::MAX, f64::min);
                assert!(d < 5.0, "{w:?} is {d} off the boundary");
            }
        }
    }

    #[test]
    fn clip_end_and_start_as_libslic3r() {
        let mut pl = vec![Point::new(0, 0), Point::new(10, 0), Point::new(10, 10)];
        clip_end(&mut pl, 4.0);
        assert_eq!(pl, vec![Point::new(0, 0), Point::new(10, 0), Point::new(10, 6)]);
        clip_start(&mut pl, 3.0);
        assert_eq!(pl, vec![Point::new(3, 0), Point::new(10, 0), Point::new(10, 6)]);
        clip_end(&mut pl, 100.0);
        assert!(pl.is_empty());
    }

    #[test]
    fn arch_cost_is_the_largest_excursion() {
        // A U-shaped arch between two points 1 mm apart, dipping 3 mm below them.
        let pl = vec![point_mm(0.0, 0.0), point_mm(0.0, -3.0), point_mm(1.0, -3.0), point_mm(1.0, 0.0)];
        let c = evaluate_support_arch_cost(&pl);
        assert!((c - mm(3.0)).abs() < 1.0, "{c}");
    }
}
