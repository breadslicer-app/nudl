//! "zonal" sparse infill: nudl's own pattern, not Bambu's (there is no
//! oracle for it). Design: `.local/research/infill-perfecto/REPORT.md` §4.
//!
//! - **Core**: a prismatic kagome, the same trace on every layer: 3 line
//!   families at 0°, 60° and 120° to the infill direction, the third shifted
//!   half a spacing (Bambu's `tri-hexagon` geometry, `3·spacing/density`
//!   apart), chained along the boundary like grid: Bambu's `connect_infill`
//!   with a longer line end clip, then the pieces it leaves joined along
//!   free stretches of wall and ordered so travels stay off the wall (about
//!   as few infill retractions as grid; tri-hexagon makes many more).
//! - **Pre-roof T-1** (solid right above): only lines along the direction
//!   the layer's internal solid would take, every [`T1_SPACING`] mm at
//!   [`T1_SPEED`]: the internal bridge above picks the direction
//!   perpendicular to them, so the roof's first layer crosses gaps of
//!   under 2 mm.
//! - **Pre-roof T-2** (solid 2 layers above): the core plus lines along the
//!   same direction every [`T2_SPACING`] mm at [`T2_SPEED`], parallel to
//!   that bridge and across the T-1 lines.
//!
//! The internal solid alternates 90° per layer, so "the direction the solid
//! would take on this layer" is the bridge direction 2 layers up and
//! perpendicular to the one a layer up: both pre-roof layers use it
//! ([`preroof_direction_deg`]).

use nudl_geom::{ExPolygon, Path, Paths, Point, scaled};

use super::rectilinear::{self, Sweep};
use super::{FillCtx, Spec};

/// `sparse_infill_pattern` value.
pub(crate) const PATTERN: &str = "zonal";
/// The internal patterns of its pre-roof layers.
pub(crate) const T1_PATTERN: &str = "zonal-t1";
pub(crate) const T2_PATTERN: &str = "zonal-t2";
/// Pre-roof line spacing, mm.
pub(crate) const T1_SPACING: f64 = 2.0;
pub(crate) const T2_SPACING: f64 = 4.0;
/// Pre-roof speeds, mm/s.
pub(crate) const T1_SPEED: f64 = 150.0;
pub(crate) const T2_SPEED: f64 = 100.0;
/// A pre-roof zone narrower than this gets the core instead, mm.
const MIN_ZONE_WIDTH: f64 = T1_SPACING;

/// The direction (degrees) the internal solid infill's lines run on
/// `layer`: `solid_infill_direction`, turned 90° on odd layers. Pre-roof
/// lines on `layer` run this way.
#[must_use]
pub(crate) fn preroof_direction_deg(solid_infill_direction_deg: f64, layer: usize) -> f64 {
    solid_infill_direction_deg + if layer % 2 == 1 { 90.0 } else { 0.0 }
}

/// The pre-roof zones of a layer's sparse region: `(t1, t2)`, where the
/// layer above (`above1`) or the one above that (`above2`) is solid (top,
/// bridge or internal solid). Zones narrower than [`MIN_ZONE_WIDTH`] are
/// dropped.
#[must_use]
pub(crate) fn zones(sparse: &Paths, above1: &Paths, above2: &Paths) -> (Paths, Paths) {
    if sparse.is_empty() {
        return (Paths::new(), Paths::new());
    }
    let open = |mut p: Paths| -> Paths {
        // Clipper2's offset takes its orientation from the lowest ring: a
        // zero-area sliver there turns the whole opening inside out.
        let tiny = scaled(0.05) as f64 * scaled(0.05) as f64;
        p.retain(|r| r.len() >= 3 && nudl_geom::area(r).abs() > tiny);
        if p.is_empty() {
            return p;
        }
        crate::surfaces::opening(&p, scaled(0.5 * MIN_ZONE_WIDTH) as f64)
    };
    let (lo, hi) = nudl_geom::bounds_of(sparse);
    let apart = |p: &Paths| {
        let (a, b) = nudl_geom::bounds_of(p);
        p.is_empty() || a.x > hi.x || b.x < lo.x || a.y > hi.y || b.y < lo.y
    };
    let t1 = if apart(above1) { Paths::new() } else { open(nudl_geom::intersection(sparse, above1)) };
    let t2 = if apart(above2) {
        Paths::new()
    } else {
        let t2 = nudl_geom::intersection(sparse, above2);
        open(if t1.is_empty() { t2 } else { nudl_geom::difference(&t2, &t1) })
    };
    (t1, t2)
}

/// The core's line families (Bambu's `tri-hexagon` sweeps).
fn core_sweeps(spec: &Spec<'_>) -> [Sweep; 3] {
    let pi = std::f64::consts::PI;
    [
        Sweep { angle: 0.0, shift: 0.0 },
        Sweep { angle: pi / 3.0, shift: 0.0 },
        Sweep {
            angle: 2.0 * pi / 3.0,
            shift: 1.5 * spec.spacing * spec.multiline.max(1) as f64 / spec.density,
        },
    ]
}

/// The line end clip [`crate::infill::connect_clipped`] uses for zonal,
/// in spacings (libslic3r: 1.7): a line meeting the wall at 15° or more
/// does not block the arcs next to it. With 3 families 60° apart one always
/// meets each wall under 30°, and Bambu's clip then splits the core into
/// pieces, each a travel and often a retraction.
const LINE_END_CLIP: f64 = 3.0;

/// The straight lines of one zone of `region` (not chained) and the
/// boundary they end on.
pub(crate) fn lines(region: &ExPolygon, spec: &Spec<'_>, ctx: &FillCtx<'_>) -> (Vec<Path>, Paths) {
    let base = (spec.angle_deg + 90.0).to_radians();
    match spec.pattern {
        T1_PATTERN | T2_PATTERN => {
            rectilinear::multilines(region, base, ctx.refpt, spec.spacing, 0.0, spec.density, 1, &[Sweep { angle: 0.0, shift: 0.0 }])
        }
        _ => rectilinear::multilines(region, base, ctx.refpt, spec.spacing, 0.0, spec.density, spec.multiline, &core_sweeps(spec)),
    }
}

/// The lines of one zone of `region`, chained along its boundary.
pub(crate) fn fill_region(region: &ExPolygon, spec: &Spec<'_>, ctx: &FillCtx<'_>) -> Vec<Path> {
    let (lines, boundary) = lines(region, spec, ctx);
    if lines.is_empty() {
        return Vec::new();
    }
    let pieces = if spec.anchor_max < 0.05 || lines.len() <= 1 {
        lines
    } else {
        crate::infill::connect_clipped(&lines, &boundary, spec.spacing, spec.anchor, spec.anchor_max, LINE_END_CLIP)
    };
    let pieces = join_along_boundary(pieces, &boundary, scaled(spec.spacing) as f64, scaled(spec.anchor_max) as f64);
    order(pieces, &boundary, region, scaled(spec.width) as f64)
}

/// Orders a zone's pieces so the travels between them stay off the wall
/// (a travel along the wall, or out of the region, retracts): from each
/// piece end the next piece is the nearest one reached by a travel that
/// leaves the boundary (else the nearest), starting from whichever piece
/// end gives the fewest bad travels. The group keeps this order.
fn order(mut pieces: Vec<Path>, boundary: &Paths, region: &ExPolygon, clearance: f64) -> Vec<Path> {
    pieces.retain(|p| p.len() >= 2);
    let k = pieces.len();
    if k <= 1 {
        return pieces;
    }
    // End 2i is piece i's start, 2i + 1 its end.
    let ends: Vec<Point> = pieces.iter().flat_map(|p| [p[0], p[p.len() - 1]]).collect();
    let mut memo: Vec<Option<bool>> = vec![None; 4 * k * k];
    let mut bad = |from: usize, to: usize| -> bool {
        let slot = &mut memo[from * 2 * k + to];
        *slot.get_or_insert_with(|| bad_travel(ends[from], ends[to], boundary, region, clearance))
    };
    let mut best: Option<(usize, Vec<usize>)> = None;
    for start in (0..2 * k).take(16) {
        let mut seq = vec![start];
        let mut done = vec![false; k];
        done[start / 2] = true;
        let mut at = start ^ 1;
        let mut cost = 0;
        while seq.len() < k {
            let mut cands: Vec<(f64, usize)> = (0..2 * k)
                .filter(|&e| !done[e / 2])
                .map(|e| (nudl_geom::dist(ends[at], ends[e]), e))
                .collect();
            cands.sort_by(|x, y| x.0.total_cmp(&y.0));
            let next = match cands.iter().take(8).find(|&&(_, e)| !bad(at, e)) {
                Some(&(_, e)) => e,
                None => {
                    cost += 1;
                    cands[0].1
                }
            };
            done[next / 2] = true;
            seq.push(next);
            at = next ^ 1;
        }
        if best.as_ref().is_none_or(|(c, _)| cost < *c) {
            best = Some((cost, seq));
        }
        if cost == 0 {
            break;
        }
    }
    let Some((_, seq)) = best else { return pieces };
    let mut slots: Vec<Option<Path>> = pieces.into_iter().map(Some).collect();
    seq.into_iter()
        .filter_map(|e| {
            let mut p = slots[e / 2].take()?;
            if e % 2 == 1 {
                p.reverse();
            }
            Some(p)
        })
        .collect()
}

/// Whether the writer would retract on a travel `a` → `b`: it leaves the
/// region, or runs along the wall for more than 1 mm.
fn bad_travel(a: Point, b: Point, boundary: &Paths, region: &ExPolygon, clearance: f64) -> bool {
    let len = nudl_geom::dist(a, b);
    let one = scaled(1.0) as f64;
    if len <= one {
        return false;
    }
    let n = (len / scaled(0.5) as f64).ceil() as usize;
    for k in 1..n {
        let t = k as f64 / n as f64;
        let p = Point::new(a.x + ((b.x - a.x) as f64 * t).round() as i64, a.y + ((b.y - a.y) as f64 * t).round() as i64);
        if !nudl_geom::contains(region, p) {
            return true;
        }
    }
    hugs_boundary(a, b, boundary, clearance)
}

/// Whether a travel `a` → `b` runs within `clearance` of `boundary` for
/// more than 1 mm in one stretch (the writer retracts such travels).
fn hugs_boundary(a: Point, b: Point, boundary: &Paths, clearance: f64) -> bool {
    let len = nudl_geom::dist(a, b);
    let one = scaled(1.0) as f64;
    if len <= one {
        return false;
    }
    let step = scaled(0.25) as f64;
    let n = (len / step).ceil() as usize;
    let mut run = 0.0;
    for k in 0..=n {
        let t = k as f64 / n as f64;
        let p = Point::new(a.x + ((b.x - a.x) as f64 * t).round() as i64, a.y + ((b.y - a.y) as f64 * t).round() as i64);
        if near(p, boundary, clearance) {
            run += len / n as f64;
            if run > one {
                return true;
            }
        } else {
            run = 0.0;
        }
    }
    false
}

fn near(p: Point, boundary: &Paths, d: f64) -> bool {
    let d2 = d * d;
    boundary.iter().any(|ring| {
        let n = ring.len();
        (0..n).any(|k| seg_dist2(p, ring[k], ring[(k + 1) % n]) <= d2)
    })
}

fn seg_dist2(p: Point, a: Point, b: Point) -> f64 {
    let (ax, ay, bx, by, px, py) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64, p.x as f64, p.y as f64);
    let (dx, dy) = (bx - ax, by - ay);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let (qx, qy) = (ax + t * dx - px, ay + t * dy - py);
    qx * qx + qy * qy
}

/// Where a point lies on `boundary`: contour, and distance along it from
/// its first point.
fn on_boundary(p: Point, boundary: &Paths, params: &[Vec<f64>]) -> Option<(usize, f64)> {
    let tol2 = (scaled(0.02) as f64).powi(2);
    let mut best: Option<(f64, usize, f64)> = None;
    for (c, ring) in boundary.iter().enumerate() {
        let n = ring.len();
        for k in 0..n {
            let (a, b) = (ring[k], ring[(k + 1) % n]);
            let d2 = seg_dist2(p, a, b);
            if d2 <= tol2 && best.is_none_or(|(bd, _, _)| d2 < bd) {
                let along = nudl_geom::dist(a, p).min(nudl_geom::dist(a, b));
                best = Some((d2, c, params[c][k] + along));
            }
        }
    }
    best.map(|(_, c, t)| (c, t))
}

/// The point at distance `t` along a contour, and the index of the
/// contour point that starts its segment.
fn at_param(ring: &Path, params: &[f64], t: f64) -> (usize, Point) {
    let n = ring.len();
    let k = params.partition_point(|&p| p <= t).saturating_sub(1).min(n - 1);
    let (a, b) = (ring[k], ring[(k + 1) % n]);
    let seg = params[k + 1] - params[k];
    let f = if seg > 0.0 { ((t - params[k]) / seg).clamp(0.0, 1.0) } else { 0.0 };
    (k, Point::new(a.x + ((b.x - a.x) as f64 * f).round() as i64, a.y + ((b.y - a.y) as f64 * f).round() as i64))
}

/// The walk along a contour from distance `ta` to `tb` (forward: in point
/// order), both ends included.
fn walk(ring: &Path, params: &[f64], ta: f64, tb: f64, forward: bool) -> Path {
    let n = ring.len();
    let len = params[n];
    let (ta, tb) = (ta.rem_euclid(len), tb.rem_euclid(len));
    let (ka, pa) = at_param(ring, params, ta);
    let (_, pb) = at_param(ring, params, tb);
    let mut out = vec![pa];
    if forward {
        let span = (tb - ta).rem_euclid(len);
        let mut walked = params[ka + 1] - ta;
        let mut k = (ka + 1) % n;
        while walked < span && out.len() <= n {
            out.push(ring[k]);
            walked += params[k + 1] - params[k];
            k = (k + 1) % n;
        }
    } else {
        let span = (ta - tb).rem_euclid(len);
        let mut walked = ta - params[ka];
        let mut k = ka;
        while walked < span && out.len() <= n {
            out.push(ring[k]);
            k = (k + n - 1) % n;
            walked += params[k + 1] - params[k];
        }
    }
    out.push(pb);
    out.dedup();
    out
}

/// Joins pieces whose free ends lie on the same boundary contour along
/// it, shortest first, when the walk is under `max_len` and does not run
/// along another extrusion (an anchor or a link already there) for more
/// than a little. [`crate::infill::connect`] takes arcs greedily and leaves
/// kagome pieces whose ends are a free stretch of wall apart; each piece
/// left is a travel, often along the wall, so a retraction.
fn join_along_boundary(mut pieces: Vec<Path>, boundary: &Paths, spacing: f64, max_len: f64) -> Vec<Path> {
    pieces.retain(|p| p.len() >= 2);
    if pieces.len() <= 1 || pieces.len() > 64 || max_len <= 0.0 {
        return pieces;
    }
    let params: Vec<Vec<f64>> = boundary
        .iter()
        .map(|r| {
            let mut v = Vec::with_capacity(r.len() + 1);
            let mut acc = 0.0;
            v.push(0.0);
            for k in 0..r.len() {
                acc += nudl_geom::dist(r[k], r[(k + 1) % r.len()]);
                v.push(acc);
            }
            v
        })
        .collect();
    // A free end's anchor (its last stretch along the boundary) goes when
    // the end is joined: split each piece into front anchor, core, back
    // anchor.
    let along = |a: Point, b: Point| {
        let m = Point::new((a.x + b.x) / 2, (a.y + b.y) / 2);
        [a, m, b].iter().all(|&q| on_boundary(q, boundary, &params).is_some())
    };
    let mut anchors: Vec<(Path, Path)> = Vec::with_capacity(pieces.len());
    for p in &mut pieces {
        let mut k = 0;
        while k + 2 < p.len() && along(p[k], p[k + 1]) {
            k += 1;
        }
        let mut m = p.len() - 1;
        while m > k + 1 && along(p[m - 1], p[m]) {
            m -= 1;
        }
        let back: Path = p[m + 1..].to_vec();
        let front: Path = p[..k].to_vec();
        *p = p[k..=m].to_vec();
        anchors.push((front, back));
    }
    // Free ends: (piece, front?, contour, distance along it).
    let mut ends: Vec<(usize, bool, usize, f64)> = Vec::new();
    for (i, p) in pieces.iter().enumerate() {
        for (front, q) in [(true, p[0]), (false, p[p.len() - 1])] {
            if let Some((c, t)) = on_boundary(q, boundary, &params) {
                ends.push((i, front, c, t));
            }
        }
    }
    let mut cands: Vec<(f64, usize, usize, bool)> = Vec::new();
    for a in 0..ends.len() {
        for b in a + 1..ends.len() {
            let (ea, eb) = (ends[a], ends[b]);
            if ea.0 == eb.0 || ea.2 != eb.2 {
                continue;
            }
            let len = params[ea.2][boundary[ea.2].len()];
            let fwd = (eb.3 - ea.3).rem_euclid(len);
            for (d, forward) in [(fwd, true), (len - fwd, false)] {
                if d <= max_len {
                    cands.push((d, a, b, forward));
                }
            }
        }
    }
    let restore = |pieces: Vec<Path>, anchors: Vec<(Path, Path)>| -> Vec<Path> {
        pieces
            .into_iter()
            .zip(anchors)
            .map(|(p, (front, back))| front.into_iter().chain(p).chain(back).collect())
            .collect()
    };
    if cands.is_empty() {
        return restore(pieces, anchors);
    }
    cands.sort_by(|x, y| x.0.total_cmp(&y.0));
    let end_of = |piece: usize, front: bool| ends.iter().position(|e| e.0 == piece && e.1 == front);
    // Every extruded segment so far, to keep the joins off them; an
    // anchor's segments carry the end they belong to.
    let mut segs: Vec<(Point, Point, usize)> = Vec::new();
    for (i, p) in pieces.iter().enumerate() {
        segs.extend(p.windows(2).map(|w| (w[0], w[1], usize::MAX)));
        let (front, back) = &anchors[i];
        if !front.is_empty() {
            let tag = end_of(i, true).unwrap_or(usize::MAX);
            let pts: Path = front.iter().copied().chain(std::iter::once(p[0])).collect();
            segs.extend(pts.windows(2).map(|w| (w[0], w[1], tag)));
        }
        if !back.is_empty() {
            let tag = end_of(i, false).unwrap_or(usize::MAX);
            let pts: Path = std::iter::once(p[p.len() - 1]).chain(back.iter().copied()).collect();
            segs.extend(pts.windows(2).map(|w| (w[0], w[1], tag)));
        }
    }
    let mut owner: Vec<usize> = (0..pieces.len()).collect();
    fn root(owner: &mut [usize], mut i: usize) -> usize {
        while owner[i] != i {
            owner[i] = owner[owner[i]];
            i = owner[i];
        }
        i
    }
    // For each end: the end it is joined to and the walk there.
    let mut link: Vec<Option<(usize, Path)>> = vec![None; ends.len()];
    let mut joined = false;
    for (_, a, b, forward) in cands {
        if link[a].is_some() || link[b].is_some() {
            continue;
        }
        let (ra, rb) = (root(&mut owner, ends[a].0), root(&mut owner, ends[b].0));
        if ra == rb {
            continue;
        }
        let c = ends[a].2;
        let w = walk(&boundary[c], &params[c], ends[a].3, ends[b].3, forward);
        if w.len() < 2 || runs_along(&w, &segs, (a, b), 0.5 * spacing, scaled(1.5) as f64, scaled(0.3) as f64) {
            continue;
        }
        owner[ra] = rb;
        // The 2 ends' anchors go.
        segs.retain(|s| s.2 != a && s.2 != b);
        segs.extend(w.windows(2).map(|s| (s[0], s[1], usize::MAX)));
        let mut back = w.clone();
        back.reverse();
        link[a] = Some((b, w));
        link[b] = Some((a, back));
        joined = true;
    }
    if !joined {
        return restore(pieces, anchors);
    }
    // Unjoined ends keep their anchors.
    for (i, p) in pieces.iter_mut().enumerate() {
        let (front, back) = std::mem::take(&mut anchors[i]);
        let free = |e: Option<usize>| e.is_none_or(|e| link[e].is_none());
        let mut full: Path = if free(end_of(i, true)) { front } else { Path::new() };
        full.extend_from_slice(p);
        if free(end_of(i, false)) {
            full.extend(back);
        }
        *p = full;
    }
    // Follow each chain from a piece end that is not joined (the
    // union-find keeps chains open).
    let mut done = vec![false; pieces.len()];
    let mut out = Vec::new();
    for start in 0..pieces.len() {
        if done[start] {
            continue;
        }
        let free_front = end_of(start, true).is_none_or(|e| link[e].is_none());
        let free_back = end_of(start, false).is_none_or(|e| link[e].is_none());
        if !free_front && !free_back {
            continue;
        }
        let mut path: Path = Vec::new();
        let mut piece = start;
        // Entering by the front end means printing the piece as it is.
        let mut forward = free_front;
        loop {
            done[piece] = true;
            let mut pts = pieces[piece].clone();
            if !forward {
                pts.reverse();
            }
            let skip = usize::from(path.last() == pts.first());
            path.extend_from_slice(&pts[skip..]);
            let Some(e) = end_of(piece, !forward) else { break };
            let Some((to, w)) = link[e].clone() else { break };
            path.extend_from_slice(&w[1..w.len() - 1]);
            piece = ends[to].0;
            forward = ends[to].1;
            if done[piece] {
                break;
            }
        }
        out.push(path);
    }
    for (i, p) in pieces.into_iter().enumerate() {
        if !done[i] {
            out.push(p);
        }
    }
    out
}

/// Whether `walk` runs within `near` of one of `segs` for more than
/// `max_run` in one stretch, ignoring `skip` at both ends.
fn runs_along(walk: &Path, segs: &[(Point, Point, usize)], ignore: (usize, usize), near: f64, max_run: f64, skip: f64) -> bool {
    let total: f64 = walk.windows(2).map(|w| nudl_geom::dist(w[0], w[1])).sum();
    if total <= 2.0 * skip {
        return false;
    }
    let (lo, hi) = nudl_geom::bounds_of(std::slice::from_ref(walk));
    let m = near as i64 + 1;
    let local: Vec<(Point, Point)> = segs
        .iter()
        .filter(|s| s.2 == usize::MAX || (s.2 != ignore.0 && s.2 != ignore.1))
        .map(|s| (s.0, s.1))
        .filter(|(a, b)| a.x.max(b.x) >= lo.x - m && a.x.min(b.x) <= hi.x + m && a.y.max(b.y) >= lo.y - m && a.y.min(b.y) <= hi.y + m)
        .collect();
    let step = scaled(0.1) as f64;
    let near2 = near * near;
    let mut run = 0.0;
    let mut t0 = 0.0;
    for w in walk.windows(2) {
        let d = nudl_geom::dist(w[0], w[1]);
        let n = (d / step).ceil().max(1.0) as usize;
        for k in 0..n {
            let t = t0 + d * k as f64 / n as f64;
            if t < skip || t > total - skip {
                run = 0.0;
                continue;
            }
            let f = k as f64 / n as f64;
            let p = Point::new(w[0].x + ((w[1].x - w[0].x) as f64 * f).round() as i64, w[0].y + ((w[1].y - w[0].y) as f64 * f).round() as i64);
            if local.iter().any(|&(a, b)| seg_dist2(p, a, b) <= near2) {
                run += d / n as f64;
                if run > max_run {
                    return true;
                }
            } else {
                run = 0.0;
            }
        }
        t0 += d;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Path {
        vec![point_mm(x0, y0), point_mm(x1, y0), point_mm(x1, y1), point_mm(x0, y1)]
    }

    #[test]
    fn zones_split_what_is_solid_one_and_two_layers_up() {
        let sparse = vec![rect(0.0, 0.0, 30.0, 30.0)];
        let (t1, t2) = zones(&sparse, &vec![rect(0.0, 0.0, 10.0, 30.0)], &vec![rect(0.0, 0.0, 20.0, 30.0)]);
        let a = |p: &Paths| p.iter().map(nudl_geom::area).sum::<f64>() / 1e12;
        assert!((a(&t1) - 300.0).abs() < 1.0, "{}", a(&t1));
        // T-2 leaves out what is already T-1.
        assert!((a(&t2) - 300.0).abs() < 1.0, "{}", a(&t2));
        // Narrower than 2 mm: no pre-roof.
        let (t1, _) = zones(&sparse, &vec![rect(0.0, 0.0, 1.5, 30.0)], &Paths::new());
        assert!(t1.is_empty());
    }

    #[test]
    fn a_zero_area_sliver_does_not_empty_a_zone() {
        // Clipper2's offset takes its orientation from the lowest ring: a
        // degenerate ring there used to turn the opening inside out.
        let sparse = vec![rect(0.0, 0.0, 30.0, 30.0)];
        let mut above = vec![rect(5.0, 5.0, 15.0, 25.0)];
        above.push(vec![point_mm(2.0, 29.0), point_mm(8.0, 29.0), point_mm(5.0, 29.0)]);
        let (t1, _) = zones(&sparse, &above, &Paths::new());
        let area: f64 = t1.iter().map(nudl_geom::area).sum::<f64>() / 1e12;
        assert!((area - 200.0).abs() < 1.0, "{area}");
    }

    fn spec(pattern: &'static str) -> Spec<'static> {
        Spec {
            pattern,
            role: crate::toolpath::Role::SparseInfill,
            width: 0.45,
            height: 0.2,
            spacing: 0.407,
            density: 0.15,
            angle_deg: 45.0,
            alternate: false,
            round: false,
            adjust_width: false,
            anchor: 1.6,
            anchor_max: 20.0,
            multiline: 1,
            lattice: (0.0, 0.0),
            speed_cap: 0.0,
        }
    }

    fn ctx() -> FillCtx<'static> {
        FillCtx {
            refpt: point_mm(15.0, 15.0),
            half_extent: scaled(25.0),
            z: 2.0,
            layer: 10,
            lightning: None,
        }
    }

    #[test]
    fn the_core_of_a_box_is_one_or_two_pieces() {
        // Bambu's own connection leaves the kagome of a box in 3 or more
        // pieces (one family always meets each wall at a shallow angle).
        for size in [20.0, 30.0, 45.0] {
            let region = ExPolygon {
                contour: rect(0.0, 0.0, size, size),
                holes: Vec::new(),
            };
            let pieces = fill_region(&region, &spec(PATTERN), &ctx());
            assert!(!pieces.is_empty() && pieces.len() <= 2, "{size} mm: {} pieces", pieces.len());
        }
    }

    #[test]
    fn joins_never_run_along_a_line_already_printed() {
        // An L-shaped region with a hole: every segment of the result that
        // runs along the boundary is printed once.
        let region = ExPolygon {
            contour: vec![point_mm(0.0, 0.0), point_mm(40.0, 0.0), point_mm(40.0, 15.0), point_mm(15.0, 15.0), point_mm(15.0, 40.0), point_mm(0.0, 40.0)],
            holes: vec![vec![point_mm(4.0, 4.0), point_mm(4.0, 9.0), point_mm(9.0, 9.0), point_mm(9.0, 4.0)]],
        };
        let pieces = fill_region(&region, &spec(PATTERN), &ctx());
        let mut segs: Vec<(Point, Point)> = Vec::new();
        for p in &pieces {
            for w in p.windows(2) {
                let l = nudl_geom::dist(w[0], w[1]);
                if l < scaled(1.0) as f64 {
                    continue;
                }
                let m = Point::new((w[0].x + w[1].x) / 2, (w[0].y + w[1].y) / 2);
                let twice = segs.iter().any(|&(a, b)| seg_dist2(m, a, b) < (scaled(0.1) as f64).powi(2) && {
                    let (ux, uy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
                    let (vx, vy) = ((w[1].x - w[0].x) as f64, (w[1].y - w[0].y) as f64);
                    (ux * vy - uy * vx).abs() / (ux.hypot(uy) * vx.hypot(vy)) < 0.05
                });
                assert!(!twice, "a stretch printed twice near {m:?}");
                segs.push((w[0], w[1]));
            }
        }
    }

    #[test]
    fn preroof_lines_run_one_way_two_mm_apart() {
        let region = ExPolygon {
            contour: rect(0.0, 0.0, 20.0, 20.0),
            holes: Vec::new(),
        };
        let s = Spec {
            density: 0.407 / T1_SPACING,
            angle_deg: preroof_direction_deg(45.0, 3),
            ..spec(T1_PATTERN)
        };
        let lines = fill_region(&region, &s, &ctx());
        let long: Vec<f64> = lines
            .iter()
            .flat_map(|p| p.windows(2))
            .filter(|w| nudl_geom::dist(w[0], w[1]) > scaled(5.0) as f64)
            .map(|w| ((w[1].y - w[0].y) as f64).atan2((w[1].x - w[0].x) as f64).to_degrees().rem_euclid(180.0))
            .collect();
        assert!(long.iter().all(|&d| (d - 135.0).abs() < 0.5), "{long:?}");
        // A 20 mm square across its diagonal: about 28 / 2 lines.
        assert!((11..=15).contains(&long.len()), "{}", long.len());
    }
}
