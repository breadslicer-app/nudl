//! Bambu's `ConflictChecker` (`GCode/ConflictChecker.cpp`): the paths of
//! different objects must not cross. Bambu takes each object's walls, fills
//! and support (an object's own support is that object's), groups them by
//! the bottom Z of the layer they print on, puts each group's lines on a
//! 1 mm grid (`line_rasterization`) and reports the first two lines of
//! different objects that overlap by more than 0.01 mm or cross more than
//! 0.01 mm from their ends (1 mm when both are support: this all but
//! leaves support out). Bambu refuses to send such a plate ("G-code
//! conflicts detected after slicing").
//!
//! In the G-code the objects are told apart by nudl's `; nudl group: <n>`
//! comments, which a plate whose objects slice with their own settings
//! carries (objects sliced as one never cross: they are one mesh). A file
//! without them has nothing to check.

use std::collections::HashMap;

/// Grid cell, mm (`RasteXDistance`).
const CELL: f64 = 1.0;
/// How far two lines may overlap or cross past their ends, mm.
const OTHER_THRESHOLD: f64 = 0.01;
const SUPPORT_THRESHOLD: f64 = 100.0;

#[derive(Clone, Copy, Debug)]
struct Seg {
    a: (f64, f64),
    b: (f64, f64),
    owner: usize,
    support: bool,
}

/// Two objects' paths crossing: where, and the two groups.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Conflict {
    /// The bottom Z of the layer they share, mm.
    pub(crate) bottom_z: f64,
    pub(crate) at: (f64, f64),
    pub(crate) owners: (usize, usize),
}

/// Lines by the bottom Z (µm) of the layer they print on.
#[derive(Default)]
pub(crate) struct Conflicts {
    by_bottom: HashMap<i64, Vec<Seg>>,
}

impl Conflicts {
    /// An extrusion from `a` to `b` of group `owner`, on a layer whose bottom
    /// is `bottom_z` mm.
    pub(crate) fn add(&mut self, bottom_z: f64, owner: usize, support: bool, a: (f64, f64), b: (f64, f64)) {
        let key = (bottom_z * 1000.0).round() as i64;
        self.by_bottom.entry(key).or_default().push(Seg { a, b, owner, support });
    }

    /// The lowest crossing, if any.
    pub(crate) fn find(&self) -> Option<Conflict> {
        let mut keys: Vec<i64> = self.by_bottom.keys().copied().collect();
        keys.sort_unstable();
        for k in keys {
            let segs = &self.by_bottom[&k];
            if segs.iter().all(|s| s.owner == segs[0].owner) {
                continue;
            }
            if let Some((at, owners)) = find_in(segs) {
                return Some(Conflict { bottom_z: k as f64 / 1000.0, at, owners });
            }
        }
        None
    }
}

/// Bambu's `find_inter_of_lines`: each line against the lines before it in
/// the cells it passes.
fn find_in(segs: &[Seg]) -> Option<((f64, f64), (usize, usize))> {
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, s) in segs.iter().enumerate() {
        for cell in rasterize(s.a, s.b) {
            let list = grid.entry(cell).or_default();
            for &j in list.iter() {
                if let Some(at) = intersect(s, &segs[j]) {
                    return Some((at, (s.owner.min(segs[j].owner), s.owner.max(segs[j].owner))));
                }
            }
            list.push(i);
        }
    }
    None
}

fn cell_of(p: (f64, f64)) -> (i64, i64) {
    ((p.0 / CELL).floor() as i64, (p.1 / CELL).floor() as i64)
}

/// Bambu's `line_rasterization`: the cells a line passes, walked as a ray
/// through a voxel grid.
fn rasterize(a: (f64, f64), b: (f64, f64)) -> Vec<(i64, i64)> {
    let mut cur = cell_of(a);
    let last = cell_of(b);
    let mut out = vec![cur];
    let (rx, ry) = (b.0 - a.0, b.1 - a.1);
    let (sx, sy) = (if rx >= 0.0 { 1 } else { -1 }, if ry >= 0.0 { 1 } else { -1 });
    let next = |c: i64, s: i64| (c + i64::from(s > 0)) as f64 * CELL;
    let mut tx = if rx == 0.0 { f64::MAX } else { (next(cur.0, sx) - a.0) / rx };
    let mut ty = if ry == 0.0 { f64::MAX } else { (next(cur.1, sy) - a.1) / ry };
    let dx = if rx == 0.0 { f64::MAX } else { CELL / rx.abs() };
    let dy = if ry == 0.0 { f64::MAX } else { CELL / ry.abs() };
    while cur != last && out.len() < 100_000 {
        if cur.0 == last.0 {
            cur.1 += sy;
        } else if cur.1 == last.1 {
            cur.0 += sx;
        } else if tx < ty {
            cur.0 += sx;
            tx += dx;
        } else {
            cur.1 += sy;
            ty += dy;
        }
        out.push(cur);
    }
    out
}

fn sub(p: (f64, f64), q: (f64, f64)) -> (f64, f64) {
    (p.0 - q.0, p.1 - q.1)
}

fn cross(p: (f64, f64), q: (f64, f64)) -> f64 {
    p.0 * q.1 - p.1 * q.0
}

fn len(p: (f64, f64)) -> f64 {
    p.0.hypot(p.1)
}

/// Bambu's `line_intersect`: lines of two groups that overlap or cross.
fn intersect(l1: &Seg, l2: &Seg) -> Option<(f64, f64)> {
    if l1.owner == l2.owner {
        return None;
    }
    let (v1, v2) = (sub(l1.b, l1.a), sub(l2.b, l2.a));
    let (n1, n2) = (len(v1), len(v2));
    if n1 < 1e-9 || n2 < 1e-9 {
        return None;
    }
    // Parallel (`Line::parallel_to`) and on one line: overlapping length,
    // measured along the longer axis.
    if cross(v1, v2).powi(2) < 1e-8 * n1 * n1 * n2 * n2 {
        let w = sub(l2.a, l1.a);
        if len(w) > 1e-4 && cross(v1, w).powi(2) >= 1e-8 * n1 * n1 * len(w).powi(2) {
            return None;
        }
        let along = |p: (f64, f64)| ((p.0 - l1.a.0) * v1.0 + (p.1 - l1.a.1) * v1.1) / n1;
        let (lo, hi) = (along(l2.a).min(along(l2.b)), along(l2.a).max(along(l2.b)));
        let overlap = hi.min(n1) - lo.max(0.0);
        return (overlap > OTHER_THRESHOLD).then(|| {
            let t = (lo.max(0.0) / n1).clamp(0.0, 1.0);
            (l1.a.0 + v1.0 * t, l1.a.1 + v1.1 * t)
        });
    }
    // Crossing: the point inside both lines, far enough from their ends.
    let d = cross(v1, v2);
    let w = sub(l2.a, l1.a);
    let t = cross(w, v2) / d;
    let u = cross(w, v1) / d;
    if !(0.0..=1.0).contains(&t) || !(0.0..=1.0).contains(&u) {
        return None;
    }
    let p = (l1.a.0 + v1.0 * t, l1.a.1 + v1.1 * t);
    let near = |s: &Seg| len(sub(s.a, p)).min(len(sub(s.b, p)));
    let dist = near(l1).min(near(l2));
    let threshold = if l1.support && l2.support { SUPPORT_THRESHOLD } else { OTHER_THRESHOLD };
    (dist > threshold).then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossing_lines_of_two_objects_conflict() {
        let mut c = Conflicts::default();
        // A wall of group 0 and support of group 1 through it, same layer.
        c.add(0.4, 0, false, (10.0, 10.0), (30.0, 10.0));
        c.add(0.4, 1, true, (20.0, 0.0), (20.0, 20.0));
        let found = c.find().unwrap();
        assert_eq!(found.owners, (0, 1));
        assert!((found.at.0 - 20.0).abs() < 1e-9 && (found.at.1 - 10.0).abs() < 1e-9);
        assert!((found.bottom_z - 0.4).abs() < 1e-9);
    }

    #[test]
    fn what_bambu_lets_pass() {
        let mut c = Conflicts::default();
        // One group's own lines; another layer's; lines that only touch at
        // an end; two supports crossing; side by side.
        c.add(0.4, 0, false, (10.0, 10.0), (30.0, 10.0));
        c.add(0.4, 0, true, (20.0, 0.0), (20.0, 11.0));
        c.add(0.6, 1, false, (20.0, 0.0), (20.0, 20.0));
        c.add(0.4, 2, false, (30.0, 10.0), (30.0, 25.0));
        c.add(0.2, 3, true, (0.0, 0.0), (10.0, 10.0));
        c.add(0.2, 4, true, (0.0, 10.0), (10.0, 0.0));
        c.add(0.4, 5, false, (10.0, 12.0), (30.0, 12.0));
        assert_eq!(c.find(), None);
        // Overlapping along one line: caught.
        c.add(0.4, 6, false, (25.0, 10.0), (40.0, 10.0));
        assert_eq!(c.find().map(|f| f.owners), Some((0, 6)));
    }

    #[test]
    fn rasterizing_walks_every_cell() {
        assert_eq!(rasterize((0.5, 0.5), (2.5, 0.5)), vec![(0, 0), (1, 0), (2, 0)]);
        let cells = rasterize((0.5, 0.5), (2.5, 2.4));
        assert_eq!(cells.first(), Some(&(0, 0)));
        assert_eq!(cells.last(), Some(&(2, 2)));
        assert!(cells.windows(2).all(|w| (w[0].0 - w[1].0).abs() + (w[0].1 - w[1].1).abs() == 1));
    }
}
