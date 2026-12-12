//! libslic3r's `MutablePolygon` (MutablePolygon.hpp/.cpp): a polygon as a
//! circular doubly linked list with a free list, and `smooth_outward`
//! (adapted by Bambu from Cura's `ConstPolygonRef::smooth_outward`), which
//! fills concave corners outward by up to a given distance. A line-by-line
//! port: indices, removal and insertion order are Bambu's.

use nudl_geom::{ExPolygons, Path, Paths, Point};

/// libslic3r's `SCALED_EPSILON`, units.
const SCALED_EPSILON: i64 = 100;

#[derive(Clone, Copy)]
struct LinkedPoint {
    point: Point,
    prev: i32,
    next: i32,
}

/// `MutablePolygon`.
pub(crate) struct MutablePolygon {
    data: Vec<LinkedPoint>,
    size: i32,
    head: i32,
    head_free: i32,
}

impl MutablePolygon {
    fn new(points: &[Point]) -> Self {
        let n = points.len() as i32;
        let mut data = Vec::with_capacity(points.len() * 2);
        for (i, &p) in points.iter().enumerate() {
            let i = i as i32;
            data.push(LinkedPoint { point: p, prev: i - 1, next: i + 1 });
        }
        if n > 0 {
            data[0].prev = n - 1;
            data[n as usize - 1].next = 0;
        }
        Self { data, size: n, head: if n > 0 { 0 } else { -1 }, head_free: -1 }
    }

    fn polygon(&self) -> Path {
        let mut out = Vec::with_capacity(self.size as usize);
        if self.size >= 3 {
            let mut i = self.head;
            loop {
                out.push(self.data[i as usize].point);
                i = self.data[i as usize].next;
                if i == self.head {
                    break;
                }
            }
        }
        out
    }

    fn clear(&mut self) {
        self.data.clear();
        self.size = 0;
        self.head = -1;
        self.head_free = -1;
    }

    fn pt(&self, i: i32) -> Point {
        self.data[i as usize].point
    }

    fn prev(&self, i: i32) -> i32 {
        self.data[i as usize].prev
    }

    fn next(&self, i: i32) -> i32 {
        self.data[i as usize].next
    }

    /// `remove(IndexType)`: unlinks `i`, returns the next index (-1 when
    /// emptied).
    fn remove(&mut self, i: i32) -> i32 {
        let LinkedPoint { prev, next, .. } = self.data[i as usize];
        self.data[i as usize].next = self.head_free;
        self.head_free = i;
        self.size -= 1;
        if self.size == 0 {
            self.head = -1;
        } else if self.head == i {
            self.head = next;
        }
        if self.size == 0 {
            return -1;
        }
        self.data[prev as usize].next = next;
        self.data[next as usize].prev = prev;
        next
    }

    /// `insert(IndexType, pt)`: a new point before `i`, returns its index.
    fn insert(&mut self, i: i32, pt: Point) -> i32 {
        let j = self.data[i as usize].prev;
        let n = if self.head_free == -1 {
            self.data.push(LinkedPoint { point: pt, prev: j, next: i });
            self.data.len() as i32 - 1
        } else {
            let n = self.head_free;
            self.head_free = self.data[n as usize].next;
            self.data[n as usize] = LinkedPoint { point: pt, prev: j, next: i };
            n
        };
        self.data[j as usize].next = n;
        self.data[i as usize].prev = n;
        self.size += 1;
        n
    }
}

/// `MutablePolygon::range`: the points not processed yet, from `begin` to
/// `end` inclusive (both -1 when empty).
struct Range {
    begin: i32,
    end: i32,
}

impl Range {
    fn new(p: &MutablePolygon) -> Self {
        Self { begin: p.head, end: if p.size == 0 { -1 } else { p.prev(p.head) } }
    }

    fn empty(&self) -> bool {
        self.begin < 0
    }

    fn make_empty(&mut self) {
        self.begin = -1;
        self.end = -1;
    }

    fn advance_front(&mut self, p: &MutablePolygon) {
        if self.begin == self.end {
            self.make_empty();
        } else {
            self.begin = p.next(self.begin);
        }
    }

    fn retract_back(&mut self, p: &MutablePolygon) {
        if self.begin == self.end {
            self.make_empty();
        } else {
            self.end = p.prev(self.end);
        }
    }

    fn process_next(&mut self, p: &MutablePolygon) -> i32 {
        let out = self.begin;
        self.advance_front(p);
        out
    }

    fn remove_front(&mut self, p: &mut MutablePolygon, it: i32) -> i32 {
        if !self.empty() && self.begin == it {
            self.advance_front(p);
        }
        p.remove(it)
    }

    fn remove_back(&mut self, p: &mut MutablePolygon, it: i32) -> i32 {
        if !self.empty() && self.end == it {
            self.retract_back(p);
        }
        p.remove(it)
    }
}

fn cross2(a: (i64, i64), b: (i64, i64)) -> i64 {
    a.0 * b.1 - a.1 * b.0
}

fn sub(a: Point, b: Point) -> (i64, i64) {
    (a.x - b.x, a.y - b.y)
}

fn n2(v: (i64, i64)) -> i64 {
    v.0 * v.0 + v.1 * v.1
}

/// `remove_duplicates(MutablePolygon&, coord_t scaled_eps, double
/// max_angle)`: drops a point closer than `scaled_eps` to the previous one
/// when it lies within `max_angle` of the line from the previous to the
/// next point. Fewer than three points left empties the polygon.
fn remove_duplicates_angle(p: &mut MutablePolygon, scaled_eps: i64, max_angle: f64) {
    if p.size >= 3 {
        let cos_max_angle_2 = max_angle.cos() * max_angle.cos();
        let scaled_eps_sqr = scaled_eps * scaled_eps;
        let begin = p.head;
        let mut it = p.next(begin);
        while it != begin {
            let (prev, next) = (p.prev(it), p.next(it));
            let v1 = sub(p.pt(it), p.pt(prev));
            let v1_sqr_norm = n2(v1);
            if v1_sqr_norm < scaled_eps_sqr {
                let v2 = sub(p.pt(next), p.pt(prev));
                let dot = (v1.0 * v2.0 + v1.1 * v2.1) as f64;
                if dot * dot > cos_max_angle_2 * v1_sqr_norm as f64 * n2(v2) as f64 {
                    it = p.remove(it);
                    continue;
                }
            }
            it = next;
        }
    }
    if p.size < 3 {
        p.clear();
    }
}

/// `remove_duplicates(ExPolygons, coord_t scaled_eps, double max_angle)`.
pub(crate) fn remove_duplicates_ex(mut expolygons: ExPolygons, scaled_eps: i64, max_angle: f64) -> ExPolygons {
    for e in &mut expolygons {
        let mut mp = MutablePolygon::new(&e.contour);
        remove_duplicates_angle(&mut mp, scaled_eps, max_angle);
        e.contour = mp.polygon();
        for h in &mut e.holes {
            let mut mp = MutablePolygon::new(h);
            remove_duplicates_angle(&mut mp, scaled_eps, max_angle);
            *h = mp.polygon();
        }
        e.holes.retain(|h| !h.is_empty());
    }
    expolygons.retain(|e| !e.contour.is_empty());
    expolygons
}

/// `remove_duplicates(MutablePolygon&, double eps)`.
fn remove_duplicates(p: &mut MutablePolygon, eps: f64) {
    if p.size == 0 {
        return;
    }
    let eps2 = eps * eps;
    let begin = p.head;
    let mut it = p.next(begin);
    while it != begin && it >= 0 {
        let prev = p.prev(it);
        let d = sub(p.pt(it), p.pt(prev));
        if (d.0 as f64) * (d.0 as f64) + (d.1 as f64) * (d.1 as f64) < eps2 {
            it = p.remove(it);
        } else {
            it = p.next(it);
        }
    }
}

/// `clip_narrow_corner` (MutablePolygon.cpp). Returns true when the polygon
/// was trimmed down to nothing or to a single triangle.
fn clip_narrow_corner(p1: Point, p: &mut MutablePolygon, it0: &mut i32, it2: &mut i32, range: &mut Range, mut dist2_current: i64, shortcut_length: i64) -> bool {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Status {
        Free,
        Blocked,
        Far,
    }
    let shortcut_length2 = shortcut_length * shortcut_length;
    let (mut forward, mut backward) = (Status::Free, Status::Free);
    let mut p0 = p.pt(*it0);
    let mut p2 = p.pt(*it2);
    let mut p02 = Point::new(0, 0);
    let mut p22 = Point::new(0, 0);
    let mut dist2_next: i64 = 0;
    while p.size >= 3 {
        if forward == Status::Far && backward == Status::Far {
            p02 = p.pt(p.prev(*it0));
            p22 = p.pt(p.next(*it2));
            let d2 = n2(sub(p22, p02));
            if d2 <= shortcut_length2 {
                let r = range.remove_back(p, *it0);
                *it0 = p.prev(r);
                *it2 = range.remove_front(p, *it2);
                if p.size <= 2 {
                    return true;
                }
                forward = Status::Free;
                backward = Status::Free;
                dist2_current = d2;
                p0 = p02;
                p2 = p22;
            } else {
                dist2_next = d2;
                break;
            }
        } else if forward != Status::Free && backward != Status::Free {
            break;
        }
        if forward == Status::Free && (backward != Status::Free || n2(sub(p2, p1)) < n2(sub(p0, p1))) {
            p22 = p.pt(p.next(*it2));
            if cross2(sub(p2, p0), sub(p22, p0)) > 0 {
                forward = Status::Blocked;
            } else {
                let d2 = n2(sub(p22, p0));
                if d2 > shortcut_length2 {
                    forward = Status::Far;
                    dist2_next = d2;
                } else {
                    forward = Status::Free;
                    *it2 = range.remove_front(p, *it2);
                    p2 = p22;
                    dist2_current = d2;
                }
            }
        } else {
            p02 = p.pt(p.prev(*it0));
            if cross2(sub(p02, p2), sub(p0, p2)) > 0 {
                backward = Status::Blocked;
            } else {
                let d2 = n2(sub(p2, p02));
                if d2 > shortcut_length2 {
                    backward = Status::Far;
                    dist2_next = d2;
                } else {
                    backward = Status::Free;
                    let r = range.remove_back(p, *it0);
                    *it0 = p.prev(r);
                    p0 = p02;
                    dist2_current = d2;
                }
            }
        }
    }
    if p.size <= 3 {
        if p.size < 3 || (forward == Status::Far && backward == Status::Far) {
            p.clear();
        }
        return true;
    }
    let lim = shortcut_length - SCALED_EPSILON;
    if (forward == Status::Blocked && backward == Status::Blocked) || dist2_current > lim * lim {
        // Nothing to do.
    } else if dist2_next < lim * lim {
        if forward == Status::Far {
            let r = range.remove_back(p, *it0);
            *it0 = p.prev(r);
        }
        if backward == Status::Far {
            *it2 = range.remove_front(p, *it2);
        }
        if p.size <= 2 {
            return true;
        }
    } else if forward == Status::Blocked || backward == Status::Blocked {
        if forward == Status::Far {
            std::mem::swap(&mut p0, &mut p2);
            std::mem::swap(&mut p02, &mut p22);
        }
        let v = ((p02.x - p0.x) as f64, (p02.y - p0.y) as f64);
        let d = ((p0.x - p2.x) as f64, (p0.y - p2.y) as f64);
        let a = v.0 * v.0 + v.1 * v.1;
        let b = 2.0 * (d.0 * v.0 + d.1 * v.1);
        let u = (b * b - 4.0 * a * (d.0 * d.0 + d.1 * d.1 - shortcut_length2 as f64)).sqrt();
        let t = (-b + u) / (2.0 * a);
        let target = if backward == Status::Far { *it2 } else { *it0 };
        let q = &mut p.data[target as usize].point;
        q.x += (v.0 * t) as i64;
        q.y += (v.1 * t) as i64;
    } else {
        let dcurrent = (dist2_current as f64).sqrt();
        let t = (shortcut_length as f64 - dcurrent) / ((dist2_next as f64).sqrt() - dcurrent);
        let (a0, a2) = (*it0, *it2);
        let q0 = &mut p.data[a0 as usize].point;
        q0.x += ((p02.x - p0.x) as f64 * t) as i64;
        q0.y += ((p02.y - p0.y) as f64 * t) as i64;
        let q2 = &mut p.data[a2 as usize].point;
        q2.x += ((p22.x - p2.x) as f64 * t) as i64;
        q2.y += ((p22.y - p2.y) as f64 * t) as i64;
    }
    false
}

/// `smooth_outward(MutablePolygon&, coord_t)` (MutablePolygon.cpp:257).
fn smooth_outward_one(p: &mut MutablePolygon, clip_dist_scaled: i64) {
    remove_duplicates(p, scaled(0.01));
    let clip2 = clip_dist_scaled * clip_dist_scaled;
    let clip2eps = (clip_dist_scaled + SCALED_EPSILON) * (clip_dist_scaled + SCALED_EPSILON);
    let foot_dist_min2 = (SCALED_EPSILON * SCALED_EPSILON) as f64;
    let mut range = Range::new(p);
    while !range.empty() && p.size > 2 {
        let it1 = range.process_next(p);
        let mut it0 = p.prev(it1);
        let mut it2 = p.next(it1);
        let (p0, p1, p2) = (p.pt(it0), p.pt(it1), p.pt(it2));
        let v1 = sub(p0, p1);
        let v2 = sub(p2, p1);
        if cross2(v1, v2) > 0 {
            // Concave corner.
            let dot = v1.0 * v2.0 + v1.1 * v2.1;
            let mut l2v1 = n2(v1) as f64;
            let mut l2v2 = n2(v2) as f64;
            if dot > 0 || (dot as f64) * (dot as f64) * 2.0 < l2v1 * l2v2 {
                // Angle between v1 and v2 bigger than 135 degrees: simplify.
                let v02 = sub(p2, p0);
                let l2v02 = n2(v02);
                p.remove(it1);
                if l2v02 < clip2 {
                    if clip_narrow_corner(p1, p, &mut it0, &mut it2, &mut range, l2v02, clip_dist_scaled) {
                        return;
                    }
                } else if l2v02 > clip2eps {
                    let mut v1d = (v1.0 as f64, v1.1 as f64);
                    let mut v2d = (v2.0 as f64, v2.1 as f64);
                    let swap = l2v1 > l2v2;
                    if swap {
                        std::mem::swap(&mut v1d, &mut v2d);
                        std::mem::swap(&mut l2v1, &mut l2v2);
                    }
                    let lv1 = l2v1.sqrt();
                    let lv2 = l2v2.sqrt();
                    let bis = (v1d.0 / lv1 + v2d.0 / lv2, v1d.1 / lv1 + v2d.1 / lv2);
                    let l2bis = bis.0 * bis.0 + bis.1 * bis.1;
                    let dotb = v1d.0 * bis.0 + v1d.1 * bis.1;
                    let d2 = l2v1 - dotb * dotb / l2bis;
                    if d2 < foot_dist_min2 {
                        // Tiny height: p1 just goes.
                    } else if d2 < 0.25 * clip2 as f64 + SCALED_EPSILON as f64 {
                        let b = -2.0 * (v1d.0 * v2d.0 + v1d.1 * v2d.1);
                        let u = b * b - 4.0 * l2v2 * (l2v1 - clip2 as f64);
                        let t = (-b + u.sqrt()) / (2.0 * l2v2);
                        let pt = Point::new(p1.x + (t * v2d.0) as i64, p1.y + (t * v2d.1) as i64);
                        p.insert(it2, pt);
                    } else {
                        let t = (0.25 * clip2 as f64 / d2).sqrt();
                        let t2 = t * lv1 / lv2;
                        let mut a = Point::new(p1.x + (v1d.0 * t) as i64, p1.y + (v1d.1 * t) as i64);
                        let mut b = Point::new(p1.x + (v2d.0 * t2) as i64, p1.y + (v2d.1 * t2) as i64);
                        if swap {
                            std::mem::swap(&mut a, &mut b);
                        }
                        let n = p.insert(it2, b);
                        p.insert(n, a);
                    }
                }
            }
        }
    }
    if p.size == 3 {
        let h = p.head;
        let (p0, p1, p2) = (p.pt(p.prev(h)), p.pt(h), p.pt(p.next(h)));
        let mut v1 = sub(p0, p1);
        let mut v2 = sub(p2, p1);
        if cross2(v1, v2) > 0 {
            let v3 = sub(p2, p0);
            let (mut l12, mut l22, l32) = (n2(v1), n2(v2), n2(v3));
            if l22 > l12 && l22 > l32 {
                std::mem::swap(&mut v1, &mut v2);
                std::mem::swap(&mut l12, &mut l22);
            } else if l32 > l12 && l32 > l22 {
                v1 = v3;
                l12 = l32;
            }
            let dot = (v1.0 * v2.0 + v1.1 * v2.1) as f64;
            let h2 = l22 as f64 - dot * dot / l12 as f64;
            if h2 < clip2 as f64 {
                p.clear();
            }
        }
    } else if p.size < 3 {
        p.clear();
    }
}

fn scaled(mm: f64) -> f64 {
    mm * nudl_geom::SCALE
}

/// `smooth_outward(Polygons, coord_t)` (MutablePolygon.hpp:340-350).
pub(crate) fn smooth_outward(polygons: &Paths, clip_dist_scaled: i64) -> Paths {
    polygons
        .iter()
        .map(|poly| {
            let mut mp = MutablePolygon::new(poly);
            smooth_outward_one(&mut mp, clip_dist_scaled);
            mp.polygon()
        })
        .filter(|p| !p.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64) -> Point {
        nudl_geom::point_mm(x, y)
    }

    /// A 90 degree concave corner is cut by a chord of the clip distance
    /// perpendicular to the bisector: legs of clip / sqrt 2, so the area grows
    /// by clip^2 / 4 (1 mm clip: 0.25 mm^2); convex corners stay.
    #[test]
    fn a_concave_corner_is_filled_by_the_clip_distance() {
        let l = vec![vec![p(0.0, 0.0), p(20.0, 0.0), p(20.0, 10.0), p(10.0, 10.0), p(10.0, 20.0), p(0.0, 20.0)]];
        let a0 = super::super::area(&l) / 1e12;
        let a = super::super::area(&smooth_outward(&l, 1_000_000)) / 1e12;
        assert!((a - a0 - 0.25).abs() < 0.01, "{a0} -> {a}");
        // A convex square is left as it is.
        let sq = vec![vec![p(0.0, 0.0), p(10.0, 0.0), p(10.0, 10.0), p(0.0, 10.0)]];
        assert_eq!(smooth_outward(&sq, 1_500_000), sq);
    }
}
