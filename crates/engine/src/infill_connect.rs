//! Connects sparse infill lines along the infill boundary, the way
//! libslic3r's `Fill::connect_infill` does (Bambu Studio's `FillBase.cpp`).
//!
//! Every infill line ends on the boundary of the region it fills (the inner
//! wall's inner side, pulled in by half a line). The boundary is walked
//! counter-clockwise; between 2 consecutive line ends on the same contour
//! lies an "arc" of boundary. Arcs are taken shortest first: an arc shorter
//! than `anchor_max` joins its 2 lines into one extrusion that runs along the
//! wall; otherwise each line gets an anchor of up to `anchor` along the wall.
//! Pieces of boundary that run next to another infill line are trimmed first
//! so a connection never doubles an existing line.
//!
//! All lengths are in integer units (see [`nudl_geom::SCALE`]).

use nudl_geom::{Path, Paths, Point};

#[path = "connect_base_support.rs"]
mod base_support;
pub(crate) use base_support::connect_base_support;

/// libslic3r's `SCALED_EPSILON` at nanometre scale.
const SCALED_EPSILON: f64 = 100.0;
/// How far a line end may be from the boundary and still count as on it.
const SNAP: f64 = 1_000.0;
const NONE: usize = usize::MAX;

/// A line end where an infill line meets the boundary (a T-joint).
#[derive(Clone, Copy, Debug)]
struct Joint {
    contour: usize,
    /// Index of the T-joint point in the contour (with joints inserted).
    point: usize,
    /// Distance along the contour from its first point.
    param: f64,
    prev: usize,
    next: usize,
    not_taken_prev: f64,
    not_taken_next: f64,
    consumed: bool,
    prev_trimmed: bool,
    next_trimmed: bool,
}

impl Joint {
    fn unconnected() -> Self {
        Self {
            contour: NONE,
            point: NONE,
            param: 0.0,
            prev: NONE,
            next: NONE,
            not_taken_prev: f64::MAX,
            not_taken_next: f64::MAX,
            consumed: false,
            prev_trimmed: false,
            next_trimmed: false,
        }
    }

    fn consume_prev(&mut self) {
        self.not_taken_prev = 0.0;
        self.prev_trimmed = true;
        self.consumed = true;
    }

    fn consume_next(&mut self) {
        self.not_taken_next = 0.0;
        self.next_trimmed = true;
        self.consumed = true;
    }

    fn trim_prev(&mut self, len: f64) {
        if len < self.not_taken_prev {
            self.not_taken_prev = len;
            self.prev_trimmed = true;
        }
    }

    fn trim_next(&mut self, len: f64) {
        if len < self.not_taken_next {
            self.not_taken_next = len;
            self.next_trimmed = true;
        }
    }

    fn could_take_prev(&self) -> bool {
        !self.consumed && self.not_taken_prev > SCALED_EPSILON
    }

    fn could_take_next(&self) -> bool {
        !self.consumed && self.not_taken_next > SCALED_EPSILON
    }
}

/// The boundary contours with the T-joints inserted, their arc-length
/// parametrisation, and the joints (2 per line: front, back).
struct Graph {
    boundary: Vec<Path>,
    /// `params[c][i]` = length from point 0 to point `i`; one extra entry at
    /// the end is the contour's full length.
    params: Vec<Vec<f64>>,
    joints: Vec<Joint>,
    /// Joint indices of each contour, in order along it.
    per_contour: Vec<Vec<usize>>,
}

impl Graph {
    fn could_connect_prev(&self, j: usize) -> bool {
        let cp = &self.joints[j];
        cp.prev != NONE
            && !cp.consumed
            && cp.prev != j
            && !self.joints[cp.prev].consumed
            && !cp.prev_trimmed
            && !self.joints[cp.prev].next_trimmed
    }

    fn could_connect_next(&self, j: usize) -> bool {
        let cp = &self.joints[j];
        cp.next != NONE
            && !cp.consumed
            && cp.next != j
            && !self.joints[cp.next].consumed
            && !cp.next_trimmed
            && !self.joints[cp.next].prev_trimmed
    }

    fn length(&self, contour: usize) -> f64 {
        self.params[contour].last().copied().unwrap_or(0.0)
    }
}

fn ccw_distance(p1: f64, p2: f64, len: f64) -> f64 {
    let d = p2 - p1;
    if d < 0.0 { d + len } else { d }
}

fn cw_distance(p1: f64, p2: f64, len: f64) -> f64 {
    ccw_distance(p2, p1, len)
}

/// libslic3r's `lerp(const Point&, const Point&, double)` (Point.hpp:298-302):
/// `(1 - t) a + t b` in doubles, truncated to `coord_t`.
fn lerp(a: Point, b: Point, t: f64) -> Point {
    Point::new(
        ((1.0 - t) * a.x as f64 + t * b.x as f64) as i64,
        ((1.0 - t) * a.y as f64 + t * b.y as f64) as i64,
    )
}

/// A uniform grid of boundary segments for nearby-segment queries.
struct SegGrid {
    x0: f64,
    y0: f64,
    cell: f64,
    nx: usize,
    ny: usize,
    /// (contour, segment start index) per cell.
    cells: Vec<Vec<(u32, u32)>>,
}

impl SegGrid {
    fn new(contours: &[Path], margin: f64) -> Self {
        let (mut lx, mut ly, mut hx, mut hy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for p in contours.iter().flatten() {
            lx = lx.min(p.x as f64);
            ly = ly.min(p.y as f64);
            hx = hx.max(p.x as f64);
            hy = hy.max(p.y as f64);
        }
        if lx > hx {
            return Self { x0: 0.0, y0: 0.0, cell: 1.0, nx: 0, ny: 0, cells: Vec::new() };
        }
        lx -= margin;
        ly -= margin;
        hx += margin;
        hy += margin;
        // 2 mm cells, but never more than ~64 per side.
        let cell = (2_000_000.0_f64).max((hx - lx).max(hy - ly) / 64.0);
        let nx = ((hx - lx) / cell).floor() as usize + 1;
        let ny = ((hy - ly) / cell).floor() as usize + 1;
        let mut g = Self { x0: lx, y0: ly, cell, nx, ny, cells: vec![Vec::new(); nx * ny] };
        for (ci, c) in contours.iter().enumerate() {
            let n = c.len();
            for i in 0..n {
                let (a, b) = (c[i], c[(i + 1) % n]);
                let (cx0, cy0) = g.cell_of(a.x.min(b.x) as f64, a.y.min(b.y) as f64);
                let (cx1, cy1) = g.cell_of(a.x.max(b.x) as f64, a.y.max(b.y) as f64);
                for cy in cy0..=cy1 {
                    for cx in cx0..=cx1 {
                        g.cells[cy * nx + cx].push((ci as u32, i as u32));
                    }
                }
            }
        }
        g
    }

    fn cell_of(&self, x: f64, y: f64) -> (usize, usize) {
        let cx = ((x - self.x0) / self.cell).floor().clamp(0.0, (self.nx - 1) as f64) as usize;
        let cy = ((y - self.y0) / self.cell).floor().clamp(0.0, (self.ny - 1) as f64) as usize;
        (cx, cy)
    }

    /// Calls `f` for every segment in the cells overlapping the box.
    fn visit_box(&self, x0: f64, y0: f64, x1: f64, y1: f64, mut f: impl FnMut(usize, usize)) {
        if self.nx == 0 {
            return;
        }
        let (cx0, cy0) = self.cell_of(x0, y0);
        let (cx1, cy1) = self.cell_of(x1, y1);
        for cy in cy0..=cy1 {
            for cx in cx0..=cx1 {
                for &(c, s) in &self.cells[cy * self.nx + cx] {
                    f(c as usize, s as usize);
                }
            }
        }
    }
}

/// Closest point of segment `a`-`b` to `p`: (squared distance, parameter).
fn closest_on_segment(p: Point, a: Point, b: Point) -> (f64, f64) {
    let (vx, vy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let (wx, wy) = ((p.x - a.x) as f64, (p.y - a.y) as f64);
    let l2 = vx * vx + vy * vy;
    let t = if l2 > 0.0 { ((wx * vx + wy * vy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let (dx, dy) = (wx - t * vx, wy - t * vy);
    (dx * dx + dy * dy, t)
}

/// libslic3r's `line_rounded_thick_segment_collision`: the part of the line
/// `la`-`lb` within `r` of the segment `sa`-`sb`, as Euclidean distances from
/// `la`.
fn thick_collision(la: [f64; 2], lb: [f64; 2], sa: [f64; 2], sb: [f64; 2], r: f64) -> Option<(f64, f64)> {
    let v = [lb[0] - la[0], lb[1] - la[1]];
    let lv = v[0] * v[0] + v[1] * v[1];
    let sv = [sb[0] - sa[0], sb[1] - sa[1]];
    let sl = sv[0].hypot(sv[1]);
    let r2 = r * r;
    if lv < SCALED_EPSILON * SCALED_EPSILON {
        let lp = [(la[0] + lb[0]) / 2.0, (la[1] + lb[1]) / 2.0];
        let hit = if sl > SCALED_EPSILON {
            seg_dist2(lp, sa, sb) < r2
        } else {
            let m = [(sa[0] + sb[0]) / 2.0, (sa[1] + sb[1]) / 2.0];
            (m[0] - lp[0]).powi(2) + (m[1] - lp[1]).powi(2) < r2
        };
        return hit.then_some((0.0, lv.sqrt()));
    }
    let mut tmin = f64::MAX;
    let mut tmax = f64::MIN;
    let mut circle = |c: [f64; 2]| {
        // |la + t v - c|² = r²
        let p0 = [la[0] - c[0], la[1] - c[1]];
        let b = 2.0 * (p0[0] * v[0] + p0[1] * v[1]);
        let cc = p0[0] * p0[0] + p0[1] * p0[1] - r2;
        let disc = b * b - 4.0 * lv * cc;
        if disc >= 0.0 {
            let s = disc.sqrt();
            let t0 = ((-b - s) / (2.0 * lv)).max(0.0);
            let t1 = ((-b + s) / (2.0 * lv)).min(1.0);
            if t0 <= t1 {
                tmin = tmin.min(t0);
                tmax = tmax.max(t1);
            }
        }
    };
    if sl > SCALED_EPSILON {
        circle(sa);
        circle(sb);
        let dx = [sv[0] / sl, sv[1] / sl];
        let dy = [-dx[1], dx[0]];
        let p0 = [la[0] - sa[0], la[1] - sa[1]];
        let p = [p0[0] * dx[0] + p0[1] * dx[1], p0[0] * dy[0] + p0[1] * dy[1]];
        let d = [v[0] * dx[0] + v[1] * dx[1], v[0] * dy[0] + v[1] * dy[1]];
        if let Some((t0, t1)) = liang_barsky(p, d, [0.0, -r], [sl, r]) {
            tmin = tmin.min(t0);
            tmax = tmax.max(t1);
        }
    } else {
        circle([(sa[0] + sb[0]) / 2.0, (sa[1] + sb[1]) / 2.0]);
    }
    if tmin <= tmax {
        let l = lv.sqrt();
        Some((tmin * l, tmax * l))
    } else {
        None
    }
}

fn seg_dist2(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let v = [b[0] - a[0], b[1] - a[1]];
    let w = [p[0] - a[0], p[1] - a[1]];
    let l2 = v[0] * v[0] + v[1] * v[1];
    let t = if l2 > 0.0 { ((w[0] * v[0] + w[1] * v[1]) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let d = [w[0] - t * v[0], w[1] - t * v[1]];
    d[0] * d[0] + d[1] * d[1]
}

/// The part `t ∈ [0, 1]` of `p + t d` inside the box `lo`-`hi`.
fn liang_barsky(p: [f64; 2], d: [f64; 2], lo: [f64; 2], hi: [f64; 2]) -> Option<(f64, f64)> {
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    for k in 0..2 {
        for (pk, qk) in [(-d[k], p[k] - lo[k]), (d[k], hi[k] - p[k])] {
            if pk == 0.0 {
                if qk < 0.0 {
                    return None;
                }
            } else {
                let r = qk / pk;
                if pk < 0.0 {
                    t0 = t0.max(r);
                } else {
                    t1 = t1.min(r);
                }
            }
        }
    }
    (t0 <= t1).then_some((t0, t1))
}

/// Projects the line ends on the boundary, inserts them as T-joints and
/// links the joints along each contour (`create_boundary_infill_graph`,
/// FillBase.cpp:1353-1486). `snap` is how far a line end may lie from the
/// boundary: Bambu's `SCALED_EPSILON` (`connect_base_support` passes it);
/// `connect_infill` keeps nudl's wider [`SNAP`].
fn build_graph(lines: &[Path], boundary: &[Path], spacing: f64, clip: f64, snap: f64) -> Graph {
    let src_grid = SegGrid::new(boundary, snap);
    // (contour, segment, t, joint index)
    let mut hits: Vec<(usize, usize, f64, usize)> = Vec::with_capacity(lines.len() * 2);
    for (li, line) in lines.iter().enumerate() {
        for (end, pt) in [line[0], line[line.len() - 1]].into_iter().enumerate() {
            let mut best: Option<(f64, usize, usize, f64)> = None;
            let (x, y) = (pt.x as f64, pt.y as f64);
            src_grid.visit_box(x - snap, y - snap, x + snap, y + snap, |c, s| {
                let poly = &boundary[c];
                let (d2, t) = closest_on_segment(pt, poly[s], poly[(s + 1) % poly.len()]);
                if d2 <= snap * snap
                    && best.is_none_or(|(bd, bc, bs, _)| d2 < bd || (d2 == bd && (c, s) < (bc, bs)))
                {
                    best = Some((d2, c, s, t));
                }
            });
            if let Some((_, c, s, t)) = best {
                hits.push((c, s, t, li * 2 + end));
            }
        }
    }
    hits.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.total_cmp(&b.2)));

    let mut g = Graph {
        boundary: vec![Path::new(); boundary.len()],
        params: vec![Vec::new(); boundary.len()],
        joints: vec![Joint::unconnected(); lines.len() * 2],
        per_contour: vec![Vec::new(); boundary.len()],
    };
    let mut it = 0;
    for (ci, src) in boundary.iter().enumerate() {
        let dst = &mut g.boundary[ci];
        dst.reserve(src.len() + 8);
        let list = &mut g.per_contour[ci];
        for (pi, &ipt) in src.iter().enumerate() {
            if dst.last() != Some(&ipt) {
                dst.push(ipt);
            }
            while it < hits.len() && hits[it].0 == ci && hits[it].1 == pi {
                let ji = hits[it].3;
                let l = &lines[ji / 2];
                let pt = if ji.is_multiple_of(2) { l[0] } else { l[l.len() - 1] };
                let idx = if pi + 1 < src.len() || Some(&pt) != dst.first() {
                    if dst.last() != Some(&pt) {
                        dst.push(pt);
                    }
                    dst.len() - 1
                } else {
                    0
                };
                g.joints[ji].contour = ci;
                g.joints[ji].point = idx;
                list.push(ji);
                it += 1;
            }
        }
        // Link the joints of this contour in a ring.
        let n = list.len();
        for k in 0..n {
            let j = list[k];
            g.joints[j].prev = list[(k + n - 1) % n];
            g.joints[j].next = list[(k + 1) % n];
        }
        // Parametrise.
        let m = dst.len();
        let params = &mut g.params[ci];
        params.resize(m + 1, 0.0);
        for i in 1..m {
            params[i] = params[i - 1] + nudl_geom::dist(dst[i], dst[i - 1]);
        }
        if m > 0 {
            params[m] = params[m - 1] + nudl_geom::dist(dst[m - 1], dst[0]);
        }
        let len = params[m];
        for &j in list.iter() {
            let p = params[g.joints[j].point];
            g.joints[j].param = p;
        }
        for &j in list.iter() {
            let jp = g.joints[j];
            if jp.next == j {
                g.joints[j].not_taken_prev = len;
                g.joints[j].not_taken_next = len;
            } else {
                g.joints[j].not_taken_prev = ccw_distance(g.joints[jp.prev].param, jp.param, len);
                g.joints[j].not_taken_next = ccw_distance(jp.param, g.joints[jp.next].param, len);
            }
        }
    }
    mark_touching(&mut g, lines, clip * spacing, 0.8 * spacing);
    g
}

/// `mark_boundary_segments_touching_infill`: trims the boundary where it runs
/// within `colliding` of an infill line (ignoring `clip` at each line end).
fn mark_touching(g: &mut Graph, lines: &[Path], clip: f64, colliding: f64) {
    let grid = SegGrid::new(&g.boundary, colliding * 1.43);
    let seg_base: Vec<usize> = g
        .boundary
        .iter()
        .scan(0, |acc, c| {
            let b = *acc;
            *acc += c.len();
            Some(b)
        })
        .collect();
    let total: usize = g.boundary.iter().map(Vec::len).sum();
    let mut stamp = vec![u32::MAX; total];
    // Each line is clipped by `clip` at both ends, measured along it; a
    // polyline (gyroid) is walked piece by piece.
    let mut piece_id: u32 = 0;
    for line in lines {
        let total: f64 = line.windows(2).map(|w| nudl_geom::dist(w[0], w[1])).sum();
        if total <= 2.0 * clip {
            continue;
        }
        let mut t_acc = 0.0;
        for w in line.windows(2) {
        let (a, b) = ([w[0].x as f64, w[0].y as f64], [w[1].x as f64, w[1].y as f64]);
        let seg_len = (b[0] - a[0]).hypot(b[1] - a[1]);
        let (ta, tb) = (t_acc, t_acc + seg_len);
        t_acc = tb;
        let (lo, hi) = (ta.max(clip), tb.min(total - clip));
        if seg_len <= 0.0 || hi <= lo {
            continue;
        }
        let li = piece_id;
        piece_id += 1;
        let u = [(b[0] - a[0]) / seg_len, (b[1] - a[1]) / seg_len];
        let p1 = [a[0] + u[0] * (lo - ta), a[1] + u[1] * (lo - ta)];
        let p2 = [a[0] + u[0] * (hi - ta), a[1] + u[1] * (hi - ta)];
        let (bx0, by0) = (p1[0].min(p2[0]) - colliding, p1[1].min(p2[1]) - colliding);
        let (bx1, by1) = (p1[0].max(p2[0]) + colliding, p1[1].max(p2[1]) + colliding);
        // Walk the line in half-cell steps, visiting the cells around it.
        let step = grid.cell * 0.5;
        let inner = hi - lo;
        let n = (inner / step).ceil().max(1.0) as usize;
        let reach = colliding + step * 0.5;
        let mut cand: Vec<(usize, usize)> = Vec::new();
        for k in 0..=n {
            let t = (k as f64 / n as f64) * inner;
            let (x, y) = (p1[0] + u[0] * t, p1[1] + u[1] * t);
            grid.visit_box(x - reach, y - reach, x + reach, y + reach, |c, s| {
                let id = seg_base[c] + s;
                if stamp[id] != li {
                    stamp[id] = li;
                    cand.push((c, s));
                }
            });
        }
        for (c, s) in cand {
            if g.per_contour[c].is_empty() {
                continue;
            }
            let poly = &g.boundary[c];
            let (sa, sb) = (poly[s], poly[(s + 1) % poly.len()]);
            let (fa, fb) = ([sa.x as f64, sa.y as f64], [sb.x as f64, sb.y as f64]);
            if fa[0].max(fb[0]) < bx0 || fa[0].min(fb[0]) > bx1 || fa[1].max(fb[1]) < by0 || fa[1].min(fb[1]) > by1 {
                continue;
            }
            let Some((i0, i1)) = thick_collision(fa, fb, p1, p2, colliding) else {
                continue;
            };
            let params = &g.params[c];
            let clen = params[params.len() - 1];
            let (ps1, ps2) = (params[s], params[s + 1]);
            let o1 = ps2.min(ps1 + i0);
            let o2 = ps2.min(ps1 + i1);
            let list = &g.per_contour[c];
            let (low, high) = if list.len() == 1 {
                (list[0], list[0])
            } else {
                let lb = |p: f64| list.partition_point(|&j| g.joints[j].param < p);
                let il = lb(o1);
                let ih = lb(o2);
                let mut low = if il == list.len() { list[0] } else { list[il] };
                let high = if ih == list.len() { list[0] } else { list[ih] };
                if g.joints[low].param != o1 {
                    low = g.joints[low].prev;
                }
                if low == high {
                    // Zero-length overlap exactly on a joint.
                    continue;
                }
                (low, high)
            };
            if g.joints[low].next != high {
                let mut j = g.joints[low].next;
                while j != high {
                    g.joints[j].consume_prev();
                    g.joints[j].consume_next();
                    j = g.joints[j].next;
                }
            }
            let tl = ccw_distance(g.joints[low].param, o1, clen);
            g.joints[low].trim_next(tl);
            let th = ccw_distance(o2, g.joints[high].param, clen);
            g.joints[high].trim_prev(th);
        }
        }
    }
}

/// Appends contour points `(start, end]` going clockwise (against point order).
fn take_cw_full(pl: &mut Path, contour: &[Point], start: usize, end: usize) {
    let n = contour.len();
    let mut i = if start == 0 { n - 1 } else { start - 1 };
    while i != end {
        pl.push(contour[i]);
        i = if i == 0 { n - 1 } else { i - 1 };
    }
    pl.push(contour[i]);
}

/// Appends contour points `(start, end]` going counter-clockwise (point order).
fn take_ccw_full(pl: &mut Path, contour: &[Point], start: usize, end: usize) {
    let n = contour.len();
    let mut i = (start + 1) % n;
    while i != end {
        pl.push(contour[i]);
        i = (i + 1) % n;
    }
    pl.push(contour[i]);
}

fn take_cw_limited(pl: &mut Path, contour: &[Point], params: &[f64], start: usize, end: usize, want: f64) -> f64 {
    let n = contour.len();
    let length = params[n];
    let p0 = params[start];
    let mut i = if start == 0 { n - 1 } else { start - 1 };
    let mut iprev = start;
    let mut lprev = 0.0;
    loop {
        let l = cw_distance(p0, params[i], length);
        if l >= want {
            let t = (want - lprev) / (l - lprev);
            pl.push(lerp(contour[iprev], contour[i], t));
            return want;
        }
        pl.push(contour[i]);
        if i == end {
            return l;
        }
        iprev = i;
        lprev = l;
        i = if i == 0 { n - 1 } else { i - 1 };
    }
}

fn take_ccw_limited(pl: &mut Path, contour: &[Point], params: &[f64], start: usize, end: usize, want: f64) -> f64 {
    let n = contour.len();
    let length = params[n];
    let p0 = params[start];
    let mut i = (start + 1) % n;
    let mut iprev = start;
    let mut lprev = 0.0;
    loop {
        let l = ccw_distance(p0, params[i], length);
        if l >= want {
            let t = (want - lprev) / (l - lprev);
            pl.push(lerp(contour[iprev], contour[i], t));
            return want;
        }
        pl.push(contour[i]);
        if i == end {
            return l;
        }
        iprev = i;
        lprev = l;
        i = (i + 1) % n;
    }
}

/// Joins `pl2` to the end of `pl1` through the contour from joint `a` to
/// joint `b`, and marks that arc as used.
fn take(g: &mut Graph, pl1: &mut Path, pl2: &[Point], a: usize, b: usize, clockwise: bool) {
    let c = g.joints[a].contour;
    let (pa, pb) = (g.joints[a].point, g.joints[b].point);
    if clockwise {
        take_cw_full(pl1, &g.boundary[c], pa, pb);
    } else {
        take_ccw_full(pl1, &g.boundary[c], pa, pb);
    }
    pl1.extend_from_slice(&pl2[1..]);
    let (start, end) = if clockwise { (b, a) } else { (a, b) };
    if g.joints[start].next != end {
        let mut j = g.joints[start].next;
        while g.joints[j].next != end {
            g.joints[j].consume_prev();
            g.joints[j].consume_next();
            j = g.joints[j].next;
        }
    }
    g.joints[start].consume_next();
    g.joints[end].consume_prev();
}

/// Extends `pl` from joint `start` along the contour towards `end`, at most
/// `max_len` (an anchor), never onto the next line's half width.
#[allow(clippy::too_many_arguments)]
fn take_limited(g: &mut Graph, pl: &mut Path, start: usize, end: usize, clockwise: bool, max_len: f64, half_width: f64) {
    let ok = if clockwise { g.joints[start].could_take_prev() } else { g.joints[start].could_take_next() };
    if !ok {
        return;
    }
    let c = g.joints[start].contour;
    let contour = &g.boundary[c];
    let params = &g.params[c];
    let anchor_pt = contour[g.joints[start].point];
    let add_at_start = pl.first() == Some(&anchor_pt);
    let mut tmp = Path::new();
    if add_at_start {
        tmp = std::mem::take(pl);
        // Build the anchor from the joint, then put the line after it.
        pl.push(anchor_pt);
    }
    let length = params[contour.len()];
    let mut to_go = max_len;
    g.joints[start].consumed = true;
    if start == end {
        to_go = to_go.min(length - half_width).max(0.0);
        to_go = to_go.min(if clockwise { g.joints[start].not_taken_prev } else { g.joints[start].not_taken_next });
        g.joints[start].consume_prev();
        g.joints[start].consume_next();
        if to_go > SCALED_EPSILON {
            let p = g.joints[start].point;
            if clockwise {
                take_cw_limited(pl, contour, params, p, p, to_go);
            } else {
                take_ccw_limited(pl, contour, params, p, p, to_go);
            }
        }
    } else if clockwise {
        let mut j = start;
        while j != end {
            let prev = g.joints[j].prev;
            let l = cw_distance(g.joints[j].param, g.joints[prev].param, length);
            to_go = to_go.min(g.joints[j].not_taken_prev);
            to_go = to_go.min(l - half_width).max(0.0);
            g.joints[j].consume_prev();
            if l >= to_go {
                if to_go > SCALED_EPSILON {
                    g.joints[prev].trim_next(l - to_go);
                    take_cw_limited(pl, contour, params, g.joints[j].point, g.joints[prev].point, to_go);
                }
                break;
            }
            g.joints[prev].trim_next(0.0);
            take_cw_full(pl, contour, g.joints[j].point, g.joints[prev].point);
            to_go -= l;
            j = prev;
        }
    } else {
        let mut j = start;
        while j != end {
            let next = g.joints[j].next;
            let l = ccw_distance(g.joints[j].param, g.joints[next].param, length);
            to_go = to_go.min(g.joints[j].not_taken_next);
            to_go = to_go.min(l - half_width).max(0.0);
            g.joints[j].consume_next();
            if l >= to_go {
                if to_go > SCALED_EPSILON {
                    g.joints[next].trim_prev(l - to_go);
                    take_ccw_limited(pl, contour, params, g.joints[j].point, g.joints[next].point, to_go);
                }
                break;
            }
            g.joints[next].trim_prev(0.0);
            take_ccw_full(pl, contour, g.joints[j].point, g.joints[next].point);
            to_go -= l;
            j = next;
        }
    }
    if add_at_start {
        pl.reverse();
        // `pl` now ends at the joint, which is also `tmp`'s first point.
        pl.pop();
        pl.extend_from_slice(&tmp);
    }
}

/// Union-find root with path compression; roots are always the lowest index.
fn root(merged: &mut [usize], i: usize) -> usize {
    let mut last = i;
    loop {
        let lower = merged[last];
        if lower == last {
            merged[i] = last;
            return last;
        }
        last = lower;
    }
}

/// Connects infill `lines` (2-point segments whose ends lie on `boundary`)
/// along the boundary. `spacing` is the infill line spacing (flow spacing),
/// `anchor` and `anchor_max` libslic3r's anchor lengths; all in units.
pub(crate) fn connect_infill(lines: &[Path], boundary: &Paths, spacing: f64, anchor: f64, anchor_max: f64) -> Vec<Path> {
    connect_infill_clipped(lines, boundary, spacing, anchor, anchor_max, LINE_END_CLIP)
}

/// libslic3r's clip at each line end, in spacings, before a line counts as
/// running along the boundary (a line meeting the boundary at under ~28°
/// then blocks the arcs next to it).
pub(crate) const LINE_END_CLIP: f64 = 1.7;

/// [`connect_infill`] with its own line end clip (in spacings).
pub(crate) fn connect_infill_clipped(lines: &[Path], boundary: &Paths, spacing: f64, anchor: f64, anchor_max: f64, clip: f64) -> Vec<Path> {
    if lines.is_empty() {
        return Vec::new();
    }
    if lines.len() == 1 || anchor_max < 0.05 * nudl_geom::SCALE {
        return lines.to_vec();
    }
    let mut g = build_graph(lines, boundary, spacing, clip, SNAP);
    let mut infill: Vec<Path> = lines.to_vec();
    let mut merged: Vec<usize> = (0..infill.len()).collect();
    let half_width = 0.5 * spacing;

    // Arcs between consecutive joints, shortest first.
    let mut arcs: Vec<(usize, f64)> = (0..g.joints.len())
        .filter(|&j| g.joints[j].contour != NONE && g.joints[j].next != j && g.could_connect_next(j))
        .map(|j| {
            let jp = g.joints[j];
            (j, ccw_distance(jp.param, g.joints[jp.next].param, g.length(jp.contour)))
        })
        .collect();
    arcs.sort_by(|a, b| a.1.total_cmp(&b.1));

    for (cp1, arc_len) in arcs {
        let cp2 = g.joints[cp1].next;
        if g.joints[cp1].consumed || g.joints[cp2].consumed {
            continue;
        }
        let i1 = root(&mut merged, cp1 / 2);
        let i2 = root(&mut merged, cp2 / 2);
        if i1 == i2 {
            continue;
        }
        if arc_len < anchor_max {
            let c = g.joints[cp1].contour;
            let p1 = g.boundary[c][g.joints[cp1].point];
            let p2 = g.boundary[c][g.joints[cp2].point];
            let mut pl1 = std::mem::take(&mut infill[i1]);
            let mut pl2 = std::mem::take(&mut infill[i2]);
            if pl1.first() == Some(&p1) {
                pl1.reverse();
            }
            if pl2.last() == Some(&p2) {
                pl2.reverse();
            }
            take(&mut g, &mut pl1, &pl2, cp1, cp2, false);
            if i2 < i1 {
                infill[i2] = pl1;
                merged[i1] = merged[i2];
            } else {
                infill[i1] = pl1;
                merged[i2] = merged[i1];
            }
        } else if anchor > SCALED_EPSILON {
            let mut pl1 = std::mem::take(&mut infill[i1]);
            take_limited(&mut g, &mut pl1, cp1, cp2, false, anchor, half_width);
            infill[i1] = pl1;
            let mut pl2 = std::mem::take(&mut infill[i2]);
            take_limited(&mut g, &mut pl2, cp2, cp1, true, anchor, half_width);
            infill[i2] = pl2;
        }
    }

    // Connect what is still open to a neighbour, or give it an anchor.
    for j in 0..g.joints.len() {
        let jp = g.joints[j];
        if jp.consumed || jp.contour == NONE {
            continue;
        }
        let len = g.length(jp.contour);
        let lprev = if g.could_connect_prev(j) { ccw_distance(g.joints[jp.prev].param, jp.param, len) } else { f64::MAX };
        let lnext = if g.could_connect_next(j) { ccw_distance(jp.param, g.joints[jp.next].param, len) } else { f64::MAX };
        let idx = root(&mut merged, j / 2);
        let pt = g.boundary[jp.contour][jp.point];
        let mut connected = false;
        for l in [lprev.min(lnext), lprev.max(lnext)] {
            if l == f64::MAX || l > anchor_max {
                break;
            }
            let reversed = l == lprev;
            let cp2 = if reversed { jp.prev } else { jp.next };
            let idx2 = root(&mut merged, cp2 / 2);
            if idx == idx2 {
                continue;
            }
            let p2 = g.boundary[jp.contour][g.joints[cp2].point];
            let mut pl = std::mem::take(&mut infill[idx]);
            let mut pl2 = std::mem::take(&mut infill[idx2]);
            if pl.first() == Some(&pt) {
                pl.reverse();
            }
            if pl2.last() == Some(&p2) {
                pl2.reverse();
            }
            take(&mut g, &mut pl, &pl2, j, cp2, reversed);
            if idx < idx2 {
                merged[idx2] = idx;
                infill[idx] = pl;
            } else {
                merged[idx] = idx2;
                infill[idx2] = pl;
            }
            connected = true;
            break;
        }
        if !connected && anchor > SCALED_EPSILON {
            let jp = g.joints[j];
            let l = jp.not_taken_prev.max(jp.not_taken_next);
            if l > SCALED_EPSILON {
                let idx = root(&mut merged, j / 2);
                let mut pl = std::mem::take(&mut infill[idx]);
                if jp.not_taken_prev > jp.not_taken_next {
                    take_limited(&mut g, &mut pl, j, jp.prev, true, anchor, half_width);
                } else {
                    take_limited(&mut g, &mut pl, j, jp.next, false, anchor, half_width);
                }
                infill[idx] = pl;
            }
        }
    }
    infill.into_iter().filter(|p| p.len() >= 2).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::{point_mm, scaled};

    fn square(s: f64) -> Path {
        vec![point_mm(0.0, 0.0), point_mm(s, 0.0), point_mm(s, s), point_mm(0.0, s)]
    }

    fn vertical_lines(s: f64, step: f64) -> Vec<Path> {
        let mut out = Vec::new();
        let mut x = step;
        while x < s - 1e-9 {
            out.push(vec![point_mm(x, 0.0), point_mm(x, s)]);
            x += step;
        }
        out
    }

    fn total_len(paths: &[Path]) -> f64 {
        paths.iter().map(|p| nudl_geom::length(p, false)).sum::<f64>() / nudl_geom::SCALE
    }

    #[test]
    fn lines_in_a_square_join_along_the_boundary() {
        let lines = vertical_lines(10.0, 2.0);
        let out = connect_infill(&lines, &vec![square(10.0)], scaled(0.4) as f64, scaled(1.6) as f64, scaled(20.0) as f64);
        // 4 lines of 10 mm joined by 3 links of 2 mm into one zig-zag, plus a
        // 1.6 mm anchor at each free end.
        assert_eq!(out.len(), 1, "{out:?}");
        let len = total_len(&out);
        assert!((len - (40.0 + 6.0 + 3.2)).abs() < 0.05, "length {len}");
    }

    #[test]
    fn links_stay_on_the_boundary() {
        let lines = vertical_lines(10.0, 2.0);
        let region = nudl_geom::union_ex(&vec![square(10.0)]);
        let out = connect_infill(&lines, &vec![square(10.0)], scaled(0.4) as f64, scaled(1.6) as f64, scaled(20.0) as f64);
        for p in out.iter().flatten() {
            assert!(nudl_geom::contains(&region[0], *p), "{p:?} left the region");
        }
    }

    #[test]
    fn long_arcs_only_get_anchors() {
        // Links of 2 mm are longer than anchor_max: no joining, only anchors.
        let lines = vertical_lines(10.0, 2.0);
        let out = connect_infill(&lines, &vec![square(10.0)], scaled(0.4) as f64, scaled(0.5) as f64, scaled(1.0) as f64);
        assert_eq!(out.len(), 4);
        for p in &out {
            let l = nudl_geom::length(p, false) / nudl_geom::SCALE;
            assert!(l > 10.0 && l <= 11.0 + 1e-6, "anchored length {l}");
        }
    }

    #[test]
    fn a_hole_is_not_crossed() {
        // A 10 mm square with a 4 mm hole in the middle; lines are split by it.
        let mut hole = vec![point_mm(3.0, 3.0), point_mm(7.0, 3.0), point_mm(7.0, 7.0), point_mm(3.0, 7.0)];
        hole.reverse();
        let boundary = vec![square(10.0), hole];
        let region = nudl_geom::union_ex(&boundary);
        let mut lines = Vec::new();
        for x in [1.0, 2.0, 8.0, 9.0] {
            lines.push(vec![point_mm(x, 0.0), point_mm(x, 10.0)]);
        }
        for x in [4.0, 5.0, 6.0] {
            lines.push(vec![point_mm(x, 0.0), point_mm(x, 3.0)]);
            lines.push(vec![point_mm(x, 7.0), point_mm(x, 10.0)]);
        }
        let out = connect_infill(&lines, &boundary, scaled(0.4) as f64, scaled(1.6) as f64, scaled(20.0) as f64);
        for path in &out {
            for w in path.windows(2) {
                let mid = Point::new((w[0].x + w[1].x) / 2, (w[0].y + w[1].y) / 2);
                assert!(nudl_geom::contains(&region[0], mid), "segment {w:?} crosses the hole");
            }
        }
        assert!(out.len() < lines.len());
    }
}
