//! Speed transitions along a wall loop split by overhang degree: Bambu
//! Studio's `smooth_speed_discontinuity_area` (`GCode.cpp`:
//! `merge_same_speed_paths`, `set_speed_transition`,
//! `split_and_mapping_speed`), on by default.
//!
//! Where a loop goes from a slow piece (an overhang) to a faster one, the
//! start of the faster piece is cut into 0.4 mm steps whose speed climbs
//! along `v = k·x²` (`k = smooth_coefficient · filament_velocity_adaptation_factor`)
//! from the slow speed; where it goes from fast to slow, the end of the fast
//! piece ramps down the same way. Overhang walls themselves keep their speed.
//!
//! Before that, a short piece is never left faster than both neighbours
//! ([`settle_short_pieces`], nudl's own: it stops the speed flipping
//! between two overhang steps).
//!
//! The writer prints a changed path as its pieces, each at its own speed.

use nudl_engine::{ExtrusionPath, LayerToolpaths, Role};
use nudl_geom::Point;

/// Bambu's `smooth_speed_step`: speeds closer than this are not smoothed.
const SPEED_STEP: f64 = 10.0;
/// Bambu's `min_step_length` (0.4 mm), in units.
const MIN_STEP: f64 = 0.4 * nudl_geom::SCALE;

/// One piece of a loop with the speed it prints at.
#[derive(Clone, Debug)]
struct Piece {
    /// Index of the layer path it comes from.
    src: usize,
    role: Role,
    points: Vec<Point>,
    width: f64,
    height: f64,
    speed: f64,
}

impl Piece {
    fn length(&self) -> f64 {
        nudl_geom::length(&self.points, false)
    }

    /// Bambu's `ExtrusionPath::can_merge` for what nudl carries.
    fn can_merge(&self, other: &Piece) -> bool {
        self.role == other.role
            && self.width == other.width
            && self.height == other.height
            && self.speed == other.speed
    }

    fn with_points(&self, points: Vec<Point>, speed: f64) -> Piece {
        Piece {
            points,
            speed,
            ..self.clone()
        }
    }
}

fn is_wall(role: Role) -> bool {
    matches!(role, Role::OuterWall | Role::InnerWall | Role::OverhangWall)
}

/// What replaces a path of the layer: its pieces with their speeds, mm/s.
pub(crate) type Replacement = (usize, Vec<(ExtrusionPath, f64)>);

/// Smooths the speed changes of `layer`'s wall loops split by overhang.
/// `speed_of` gives a path's printing speed (mm/s) from its speed cap, as
/// the writer computes it. Returns, by path index in order, the paths that
/// change: each becomes its pieces, printed at the given speeds. Path
/// indices stay those of the layer (multi-filament runs refer to them).
pub(crate) fn smooth_layer(
    layer: &LayerToolpaths,
    k: f64,
    speed_of: &dyn Fn(&ExtrusionPath, f64) -> f64,
) -> Vec<Replacement> {
    let mut out = Vec::new();
    if k <= 0.0 || layer.speed_caps.is_empty() {
        return out;
    }
    let paths = &layer.paths;
    let cap = |i: usize| layer.speed_caps.get(i).copied().unwrap_or(0.0);
    let mut i = 0;
    while i < paths.len() {
        // A loop split by overhang: consecutive open wall pieces, each
        // starting where the last ended.
        let mut j = i + 1;
        if is_wall(paths[i].role) && !paths[i].closed {
            while j < paths.len()
                && is_wall(paths[j].role)
                && !paths[j].closed
                && paths[j].points.first() == paths[j - 1].points.last()
            {
                j += 1;
            }
        }
        if j - i < 2 {
            i += 1;
            continue;
        }
        let pieces: Vec<Piece> = (i..j)
            .map(|n| Piece {
                src: n,
                role: paths[n].role,
                points: paths[n].points.clone(),
                width: paths[n].width,
                height: paths[n].height,
                speed: speed_of(&paths[n], cap(n)),
            })
            .collect();
        let original: Vec<f64> = pieces.iter().map(|p| p.speed).collect();
        let mut pieces = pieces;
        settle_short_pieces(&mut pieces);
        let smoothed = smooth_loop(pieces, k);
        let mut at = 0;
        for n in i..j {
            let mut mine: Vec<(ExtrusionPath, f64)> = Vec::new();
            while at < smoothed.len() && smoothed[at].src == n {
                let p = &smoothed[at];
                mine.push((
                    ExtrusionPath {
                        role: p.role,
                        points: p.points.clone(),
                        closed: false,
                        width: p.width,
                        height: p.height,
                        speed_cap: 0.0,
                    },
                    p.speed,
                ));
                at += 1;
            }
            let same = mine.len() == 1 && mine[0].1 == original[n - i] && mine[0].0.points == paths[n].points;
            if !same && !mine.is_empty() {
                out.push((n, mine));
            }
        }
        i = j;
    }
    out
}

/// nudl's own step before Bambu's (Bambu does not have it): a piece
/// shorter than [`SETTLE_MM`] never prints faster than the slower of its
/// neighbours. Overhang degrees are noisy along a wall, so the speed used
/// to flip back and forth between two steps (`8400 9300 8400 ...`), each
/// flip a pressure transient; this only ever slows a short piece down.
fn settle_short_pieces(pieces: &mut [Piece]) {
    let short = SETTLE_MM * nudl_geom::SCALE;
    for i in 1..pieces.len().saturating_sub(1) {
        if pieces[i].role == Role::OverhangWall || pieces[i].length() >= short {
            continue;
        }
        let around = pieces[i - 1].speed.min(pieces[i + 1].speed);
        if pieces[i].speed > around {
            pieces[i].speed = around;
        }
    }
}

/// Pieces shorter than this (mm) are settled by [`settle_short_pieces`].
const SETTLE_MM: f64 = 1.0;

/// Bambu's `smooth_speed_discontinuity_area` on one loop's pieces.
fn smooth_loop(pieces: Vec<Piece>, k: f64) -> Vec<Piece> {
    if pieces.len() <= 1 {
        return pieces;
    }
    let groups = merge_same_speed(pieces);
    set_speed_transition(groups, k)
}

/// `merge_same_speed_paths`: runs of mergeable pieces; every overhang wall
/// is a run of its own.
fn merge_same_speed(pieces: Vec<Piece>) -> Vec<Vec<Piece>> {
    let mut out: Vec<Vec<Piece>> = Vec::new();
    let mut run: Option<Vec<Piece>> = None;
    for p in pieces {
        if p.role == Role::OverhangWall {
            if let Some(r) = run.take() {
                out.push(r);
            }
            out.push(vec![p]);
            continue;
        }
        match &mut run {
            None => run = Some(vec![p]),
            Some(r) if r.last().is_some_and(|l| l.can_merge(&p)) => r.push(p),
            Some(_) => {
                out.extend(run.take());
                run = Some(vec![p]);
            }
        }
    }
    out.extend(run);
    out
}

fn need_smooth(other: &Piece, this: &Piece) -> bool {
    this.speed - other.speed > SPEED_STEP
}

fn run_length(run: &[Piece]) -> f64 {
    run.iter().map(Piece::length).sum()
}

/// `set_speed_transition`.
fn set_speed_transition(mut groups: Vec<Vec<Piece>>, k: f64) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    let n = groups.len();
    let mut idx = 0;
    while idx < n {
        if groups[idx].is_empty() {
            idx += 1;
            continue;
        }
        if groups[idx][0].role == Role::OverhangWall {
            out.append(&mut groups[idx]);
            idx += 1;
            continue;
        }
        let smooth_left = idx > 0 && out.last().is_some_and(|b| need_smooth(b, &groups[idx][0]));
        let smooth_right =
            idx + 1 < n && groups[idx + 1].first().is_some_and(|r| need_smooth(r, &groups[idx][0]));
        if !smooth_left && !smooth_right {
            out.append(&mut groups[idx]);
            idx += 1;
            continue;
        }
        let mut max_len = run_length(&groups[idx]);
        if smooth_left && smooth_right {
            max_len /= 2.0;
        }
        if smooth_left {
            let other = out.last().map_or(0.0, |b| b.speed);
            let target = groups[idx][0].speed;
            let mut run = std::mem::take(&mut groups[idx]);
            split_and_map(other, target, &mut run, max_len, &mut out, true, k);
            groups[idx] = run;
            if groups[idx].is_empty() {
                idx += 1;
                continue;
            }
        }
        if !smooth_right {
            out.append(&mut groups[idx]);
            idx += 1;
            continue;
        }
        // The window of runs, each faster than the next, smoothed from the
        // right.
        let mut window = vec![idx];
        let mut right = idx + 1;
        while right + 1 < n {
            if groups[right].first().is_none_or(|p| p.role == Role::OverhangWall) {
                break;
            }
            window.push(right);
            let next_needs = match (groups[right + 1].first(), groups[right].first()) {
                (Some(a), Some(b)) => need_smooth(a, b),
                _ => false,
            };
            if !next_needs {
                break;
            }
            right += 1;
        }
        idx += window.len() - 1;
        let mut prev_speed = groups[idx + 1].first().map_or(0.0, |p| p.speed);
        window.reverse();
        let mut transition: Vec<Piece> = Vec::new();
        for (w, &gi) in window.iter().enumerate() {
            if w != 0
                && let Some(b) = transition.last()
            {
                prev_speed = b.speed;
            }
            let mut run = std::mem::take(&mut groups[gi]);
            run.reverse();
            if run.is_empty() {
                continue;
            }
            let target = run[0].speed;
            let len = run_length(&run);
            split_and_map(prev_speed, target, &mut run, len, &mut transition, false, k);
            transition.append(&mut run);
        }
        transition.reverse();
        out.append(&mut transition);
        idx += 1;
    }
    out
}

/// `split_and_mapping_speed`: cuts the start of `run` (its end when not
/// `from_left`; `run` is then in reverse order, its pieces forward) into
/// steps climbing from `other_v` to `final_v`, appended to `out`; `run`
/// keeps the rest.
fn split_and_map(
    other_v: f64,
    mut final_v: f64,
    run: &mut Vec<Piece>,
    max_len: f64,
    out: &mut Vec<Piece>,
    from_left: bool,
    k: f64,
) {
    if run.is_empty() || max_len == 0.0 {
        return;
    }
    let coor_x = |v: f64| (v / k).sqrt() * nudl_geom::SCALE;
    let mapping = |x: f64| {
        let d = x / nudl_geom::SCALE;
        if d <= 0.0 { 0.0 } else { k * d * d }
    };
    let this_x = coor_x(final_v);
    let mut x_base = coor_x(other_v);
    let mut smooth_len = this_x - x_base;
    if smooth_len > max_len {
        smooth_len = max_len;
        final_v = mapping(x_base + max_len);
    }
    let mut count = 0.0;
    let mut split_v = 0.0;
    let insert = |len: f64, pos_x: &mut f64, count: &mut f64, target: f64| {
        *pos_x += len;
        *count += len;
        mapping(*pos_x).min(target)
    };
    let enough = |len: f64| !(len < MIN_STEP || len - MIN_STEP < MIN_STEP / 2.0);

    let mut split: Vec<Piece> = Vec::new();
    let mut rest: Option<Vec<Piece>> = None;
    let len_run = run.len();
    for idx in 0..len_run {
        let ext = run[idx].clone();
        if ext.points.len() < 2 {
            continue;
        }
        if count >= smooth_len {
            rest = Some(run[idx..].to_vec());
            break;
        }
        let ext_len = ext.length();
        if !enough(ext_len) {
            split_v = insert(ext_len, &mut x_base, &mut count, final_v);
            split.push(ext.with_points(ext.points.clone(), split_v));
            if idx + 1 < len_run {
                continue;
            }
            rest = Some(Vec::new());
            break;
        }
        let mut input = ext.points.clone();
        if !from_left {
            input.reverse();
        }
        let mut a = input[0];
        let mut b = input[1];
        let mut next_line = false;
        let mut end_idx = 1;
        let mut last = a;
        while split_v < final_v && end_idx < input.len() {
            if next_line {
                a = input[end_idx - 1];
                b = input[end_idx];
            }
            let line_len = nudl_geom::dist(a, b);
            let mut cut = vec![a];
            if !enough(line_len) {
                split_v = insert(line_len, &mut x_base, &mut count, final_v);
                end_idx += 1;
                next_line = true;
                cut.push(b);
            } else {
                let rate = MIN_STEP / line_len;
                let p = Point::new(
                    a.x + ((b.x - a.x) as f64 * rate) as i64,
                    a.y + ((b.y - a.y) as f64 * rate) as i64,
                );
                split_v = insert(MIN_STEP, &mut x_base, &mut count, final_v);
                a = p;
                next_line = false;
                cut.push(p);
            }
            last = *cut.last().unwrap_or(&a);
            if !from_left {
                cut.reverse();
            }
            split.push(ext.with_points(cut, split_v));
        }
        if Some(&last) == input.last() {
            if idx + 1 == len_run {
                rest = Some(Vec::new());
            }
            continue;
        }
        // Split the piece where the steps stopped; keep the far part.
        let (p1, p2) = split_at(&ext.points, last);
        let mut left = Vec::with_capacity(len_run - idx);
        if from_left {
            if let Some(s) = split.last_mut()
                && let Some(e) = s.points.last_mut()
            {
                *e = last;
            }
            left.push(ext.with_points(p2, ext.speed));
        } else {
            if let Some(s) = split.last_mut()
                && let Some(e) = s.points.first_mut()
            {
                *e = last;
            }
            left.push(ext.with_points(p1, ext.speed));
        }
        left.extend(run[idx + 1..].iter().cloned());
        rest = Some(left);
        break;
    }
    if let Some(r) = rest {
        *run = r;
    }
    if let Some(front) = run.first()
        && final_v != front.speed
    {
        for p in run.iter_mut() {
            p.speed = final_v;
        }
    }
    out.append(&mut split);
}

/// Bambu's `Polyline::split_at`: the part before `point` and the part from
/// it, `point` ending the first and starting the second.
fn split_at(points: &[Point], point: Point) -> (Vec<Point>, Vec<Point>) {
    if let Some(i) = points.iter().position(|&p| p == point) {
        return (points[..=i].to_vec(), points[i..].to_vec());
    }
    // The segment closest to `point`.
    let mut best = (f64::INFINITY, 0usize);
    for (i, w) in points.windows(2).enumerate() {
        let d = seg_dist(point, w[0], w[1]);
        if d < best.0 {
            best = (d, i);
        }
    }
    let i = best.1;
    let mut p1 = points[..=i].to_vec();
    p1.push(point);
    let mut p2 = vec![point];
    p2.extend_from_slice(&points[i + 1..]);
    (p1, p2)
}

fn seg_dist(p: Point, a: Point, b: Point) -> f64 {
    let (ax, ay) = (a.x as f64, a.y as f64);
    let (dx, dy) = (b.x as f64 - ax, b.y as f64 - ay);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((p.x as f64 - ax) * dx + (p.y as f64 - ay) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let (qx, qy) = (ax + t * dx, ay + t * dy);
    ((p.x as f64 - qx).powi(2) + (p.y as f64 - qy).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn piece(role: Role, from: f64, to: f64, speed: f64) -> Piece {
        Piece {
            src: 0,
            role,
            points: vec![point_mm(from, 0.0), point_mm(to, 0.0)],
            width: 0.42,
            height: 0.2,
            speed,
        }
    }

    #[test]
    fn ramps_up_after_a_slow_overhang() {
        // 10 mm of overhang at 30 mm/s, then 20 mm of wall at 200 mm/s.
        let out = smooth_loop(
            vec![piece(Role::OverhangWall, 0.0, 10.0, 30.0), piece(Role::OuterWall, 10.0, 30.0, 200.0)],
            80.0,
        );
        // The wall starts with steps rising monotonically from above 30 to
        // 200, then the rest at 200.
        assert!(out.len() > 3, "{}", out.len());
        assert_eq!(out[0].speed, 30.0);
        let speeds: Vec<f64> = out[1..].iter().map(|p| p.speed).collect();
        assert!(speeds.windows(2).all(|w| w[1] >= w[0]), "{speeds:?}");
        assert!(speeds[0] > 30.0 && speeds[0] < 200.0, "{speeds:?}");
        assert_eq!(*speeds.last().unwrap(), 200.0);
        // Same total length, pieces continuous.
        let len: f64 = out.iter().map(Piece::length).sum();
        assert!((len / nudl_geom::SCALE - 30.0).abs() < 1e-3);
        for w in out.windows(2) {
            assert_eq!(w[0].points.last(), w[1].points.first());
        }
    }

    #[test]
    fn ramps_down_before_a_slow_piece() {
        let out = smooth_loop(
            vec![piece(Role::OuterWall, 0.0, 20.0, 200.0), piece(Role::OuterWall, 20.0, 30.0, 50.0)],
            80.0,
        );
        let speeds: Vec<f64> = out.iter().map(|p| p.speed).collect();
        assert_eq!(speeds[0], 200.0);
        assert_eq!(*speeds.last().unwrap(), 50.0);
        // Falls towards the slow piece.
        let n = speeds.len();
        assert!(speeds[n - 2] < 200.0 && speeds[n - 2] > 50.0, "{speeds:?}");
        assert!(speeds[..n - 1].windows(2).all(|w| w[1] <= w[0]), "{speeds:?}");
    }

    #[test]
    fn close_speeds_are_left_alone() {
        let out = smooth_loop(
            vec![piece(Role::OuterWall, 0.0, 10.0, 200.0), piece(Role::OuterWall, 10.0, 20.0, 195.0)],
            80.0,
        );
        assert_eq!(out.len(), 2);
    }
}
