//! Integer point arithmetic with libslic3r's rounding conventions (Eigen's
//! integer `norm()` truncates, `cast<coord_t>()` truncates, `Point::rotate`
//! rounds), so the port computes what Bambu computes.

use std::ops::{Add, Div, Mul, Neg, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct P {
    pub(crate) x: i64,
    pub(crate) y: i64,
}

impl P {
    pub(crate) const fn new(x: i64, y: i64) -> Self {
        Self { x, y }
    }
    /// Squared length (i64).
    pub(crate) fn sq(self) -> i64 {
        self.x * self.x + self.y * self.y
    }
    /// Length, truncated (Eigen's integer `norm()`).
    pub(crate) fn norm(self) -> i64 {
        (self.sq() as f64).sqrt() as i64
    }
    pub(crate) fn dot(self, o: P) -> i64 {
        self.x * o.x + self.y * o.y
    }
    pub(crate) fn cross(self, o: P) -> i64 {
        self.x * o.y - self.y * o.x
    }
    /// `perp()`: rotated 90° counter-clockwise.
    pub(crate) fn perp(self) -> P {
        P::new(-self.y, self.x)
    }
    /// Rotated by (cos, sin), rounded (`Point::rotated(cos, sin)`).
    pub(crate) fn rotated(self, c: f64, s: f64) -> P {
        let (x, y) = (self.x as f64, self.y as f64);
        P::new((c * x - s * y).round() as i64, (c * y + s * x).round() as i64)
    }
    pub(crate) fn from_clipper(p: nudl_geom::Point) -> P {
        P::new(p.x, p.y)
    }
    pub(crate) fn to_clipper(self) -> nudl_geom::Point {
        nudl_geom::Point::new(self.x, self.y)
    }
}

impl Add for P {
    type Output = P;
    fn add(self, o: P) -> P {
        P::new(self.x + o.x, self.y + o.y)
    }
}
impl Sub for P {
    type Output = P;
    fn sub(self, o: P) -> P {
        P::new(self.x - o.x, self.y - o.y)
    }
}
impl Neg for P {
    type Output = P;
    fn neg(self) -> P {
        P::new(-self.x, -self.y)
    }
}
impl Mul<i64> for P {
    type Output = P;
    fn mul(self, k: i64) -> P {
        P::new(self.x * k, self.y * k)
    }
}
impl Div<i64> for P {
    type Output = P;
    fn div(self, k: i64) -> P {
        P::new(self.x / k, self.y / k)
    }
}

/// libslic3r's `shorter_then`.
pub(crate) fn shorter_then(p: P, len: i64) -> bool {
    if p.x > len || p.x < -len || p.y > len || p.y < -len {
        return false;
    }
    p.sq() <= len * len
}

/// `p0` scaled to length `len` (`normal()` in SkeletalTrapezoidation).
pub(crate) fn normal(p0: P, len: i64) -> P {
    let l = p0.norm();
    if l < 1 {
        return P::new(len, 0);
    }
    P::new(p0.x * len / l, p0.y * len / l)
}

/// Squared distance from `p` to the infinite line `ab`, and the projection
/// (truncated), as `line_alg::distance_to_infinite_squared`.
pub(crate) fn dist_infinite_sq(a: P, b: P, p: P) -> (f64, P) {
    let v = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let va = ((p.x - a.x) as f64, (p.y - a.y) as f64);
    let l2 = v.0 * v.0 + v.1 * v.1;
    if l2 == 0.0 {
        return (va.0 * va.0 + va.1 * va.1, a);
    }
    let t = (va.0 * v.0 + va.1 * v.1) / l2;
    let c = P::new((a.x as f64 + t * v.0) as i64, (a.y as f64 + t * v.1) as i64);
    let d = (t * v.0 - va.0, t * v.1 - va.1);
    (d.0 * d.0 + d.1 * d.1, c)
}

/// Squared distance from `p` to the segment `ab`, and the nearest point.
pub(crate) fn dist_segment_sq(a: P, b: P, p: P) -> (f64, P) {
    let v = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let va = ((p.x - a.x) as f64, (p.y - a.y) as f64);
    let l2 = v.0 * v.0 + v.1 * v.1;
    if l2 == 0.0 {
        return (va.0 * va.0 + va.1 * va.1, a);
    }
    let t = (va.0 * v.0 + va.1 * v.1) / l2;
    if t <= 0.0 {
        return (va.0 * va.0 + va.1 * va.1, a);
    }
    if t >= 1.0 {
        let d = ((p.x - b.x) as f64, (p.y - b.y) as f64);
        return (d.0 * d.0 + d.1 * d.1, b);
    }
    let c = P::new((a.x as f64 + t * v.0) as i64, (a.y as f64 + t * v.1) as i64);
    let d = (t * v.0 - va.0, t * v.1 - va.1);
    (d.0 * d.0 + d.1 * d.1, c)
}

/// `Line::intersection_infinite`.
pub(crate) fn intersection_infinite(a1: P, b1: P, a2: P, b2: P) -> Option<P> {
    let v12 = ((a2.x - a1.x) as f64, (a2.y - a1.y) as f64);
    let v1 = ((b1.x - a1.x) as f64, (b1.y - a1.y) as f64);
    let v2 = ((b2.x - a2.x) as f64, (b2.y - a2.y) as f64);
    let denom = v1.0 * v2.1 - v1.1 * v2.0;
    if denom.abs() < 1e-4 {
        return None;
    }
    let t1 = (v12.0 * v2.1 - v12.1 * v2.0) / denom;
    let r = (a1.x as f64 + t1 * v1.0, a1.y as f64 + t1 * v1.1);
    let lim = i64::MAX as f64;
    if r.0 > lim || r.0 < -lim || r.1 > lim || r.1 < -lim {
        return None;
    }
    Some(P::new(r.0 as i64, r.1 as i64))
}

/// Signed area of a ring (positive counter-clockwise).
pub(crate) fn ring_area(r: &[P]) -> f64 {
    if r.len() < 3 {
        return 0.0;
    }
    let mut a = 0.0;
    let mut prev = r[r.len() - 1];
    for &p in r {
        a += prev.x as f64 * p.y as f64 - p.x as f64 * prev.y as f64;
        prev = p;
    }
    0.5 * a
}

/// Point in polygon (even-odd, boundary counts as inside).
pub(crate) fn ring_contains(r: &[P], p: P) -> bool {
    let n = r.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (r[i], r[j]);
        if (a.y > p.y) != (b.y > p.y) {
            let x = a.x as f64 + (p.y - a.y) as f64 * (b.x - a.x) as f64 / (b.y - a.y) as f64;
            if (p.x as f64) < x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}
