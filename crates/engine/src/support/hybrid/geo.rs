//! Geometry helpers of `TreeSupport.cpp` and the libslic3r functions it
//! calls (`ExPolygon.cpp`, `Point.cpp`, `Polygon.cpp`, `Brim.cpp`'s second
//! moments, `SupportCommon.cpp`'s `safe_offset_inc`, libnest2d's
//! `EdgeCache`), in nanometres like libslic3r's scaled coordinates.

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, Paths, Point};

/// libslic3r's `EPSILON`.
pub(super) const EPSILON: f64 = 1e-4;
/// libslic3r's `SCALED_EPSILON`, units.
pub(super) const SCALED_EPSILON: f64 = 100.0;

/// `scale_(mm)`.
pub(super) fn scale(mm: f64) -> f64 {
    mm * nudl_geom::SCALE
}

/// `unscale_(v)`.
pub(super) fn unscale(v: f64) -> f64 {
    v / nudl_geom::SCALE
}

pub(super) fn add(a: Point, b: Point) -> Point {
    Point::new(a.x + b.x, a.y + b.y)
}

pub(super) fn sub(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}

/// `Point * double` (libslic3r's member operator: `lrint`).
pub(super) fn mul(a: Point, k: f64) -> Point {
    Point::new(lrint(a.x as f64 * k), lrint(a.y as f64 * k))
}

/// C's `lrint` (round half to even).
pub(super) fn lrint(v: f64) -> i64 {
    if !v.is_finite() {
        return 0;
    }
    v.round_ties_even() as i64
}

/// `dot_with_unscale`.
pub(super) fn dot_u(a: Point, b: Point) -> f64 {
    unscale(a.x as f64) * unscale(b.x as f64) + unscale(a.y as f64) * unscale(b.y as f64)
}

/// `vsize2_with_unscale`: squared length, mm².
pub(super) fn vsize2_u(p: Point) -> f64 {
    dot_u(p, p)
}

/// `normal(pt, scale)`: `pt` resized to `scale` units. A zero vector stays
/// zero (Bambu divides by zero there).
pub(super) fn normal(p: Point, s: f64) -> Point {
    let length = scale(vsize2_u(p).sqrt());
    if length == 0.0 {
        return Point::new(0, 0);
    }
    mul(p, s / length)
}

pub(super) fn norm(p: Point) -> f64 {
    (p.x as f64).hypot(p.y as f64)
}

/// Bounding box `(min, max)` of every ring of the polygons.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct BBox {
    pub(super) min: Point,
    pub(super) max: Point,
    pub(super) defined: bool,
}

impl BBox {
    pub(super) fn empty() -> Self {
        Self { min: Point::new(0, 0), max: Point::new(0, 0), defined: false }
    }
    pub(super) fn of_points<'a>(pts: impl IntoIterator<Item = &'a Point>) -> Self {
        let mut b = Self::empty();
        for p in pts {
            b.merge_point(*p);
        }
        b
    }
    pub(super) fn of_ex(p: &ExPolygon) -> Self {
        Self::of_points(p.contour.iter())
    }
    pub(super) fn of_exs(ps: &[ExPolygon]) -> Self {
        let mut b = Self::empty();
        for p in ps {
            b.merge(&Self::of_ex(p));
        }
        b
    }
    pub(super) fn of_paths(ps: &[Path]) -> Self {
        Self::of_points(ps.iter().flatten())
    }
    pub(super) fn merge_point(&mut self, p: Point) {
        if self.defined {
            self.min = Point::new(self.min.x.min(p.x), self.min.y.min(p.y));
            self.max = Point::new(self.max.x.max(p.x), self.max.y.max(p.y));
        } else {
            self.min = p;
            self.max = p;
            self.defined = true;
        }
    }
    pub(super) fn merge(&mut self, o: &BBox) {
        if o.defined {
            self.merge_point(o.min);
            self.merge_point(o.max);
        }
    }
    pub(super) fn size(&self) -> Point {
        sub(self.max, self.min)
    }
    /// `BoundingBox::radius`.
    pub(super) fn radius(&self) -> f64 {
        let s = self.size();
        0.5 * (s.x as f64).hypot(s.y as f64)
    }
    /// `BoundingBox::center` (integer division).
    pub(super) fn center(&self) -> Point {
        Point::new((self.min.x + self.max.x) / 2, (self.min.y + self.max.y) / 2)
    }
    pub(super) fn contains(&self, p: Point) -> bool {
        p.x >= self.min.x && p.x <= self.max.x && p.y >= self.min.y && p.y <= self.max.y
    }
    pub(super) fn overlap(&self, o: &BBox) -> bool {
        self.defined && o.defined && self.max.x >= o.min.x && o.max.x >= self.min.x && self.max.y >= o.min.y && o.max.y >= self.min.y
    }
    /// `inflated(delta)` / `offset(delta)`.
    pub(super) fn inflated(&self, d: i64) -> Self {
        Self { min: Point::new(self.min.x - d, self.min.y - d), max: Point::new(self.max.x + d, self.max.y + d), defined: self.defined }
    }
    pub(super) fn polygon(&self) -> Path {
        vec![self.min, Point::new(self.max.x, self.min.y), self.max, Point::new(self.min.x, self.max.y)]
    }
}

/// `Polygon::centroid`.
pub(super) fn centroid(ring: &Path) -> Point {
    let mut area_sum = 0.0;
    let (mut cx, mut cy) = (0.0, 0.0);
    if ring.len() >= 3 {
        let mut p1 = ring[ring.len() - 1];
        for &p2 in ring {
            let a = p1.x as f64 * p2.y as f64 - p1.y as f64 * p2.x as f64;
            area_sum += a;
            cx += (p1.x + p2.x) as f64 * a;
            cy += (p1.y + p2.y) as f64 * a;
            p1 = p2;
        }
    }
    Point::new(lrint(cx / (3.0 * area_sum)), lrint(cy / (3.0 * area_sum)))
}

/// Even-odd point in ring (libslic3r's `Polygon::contains`).
pub(super) fn ring_contains(ring: &Path, p: Point) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut c = false;
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (ring[i], ring[j]);
        if (a.y > p.y) != (b.y > p.y) {
            let x = a.x as f64 + (p.y - a.y) as f64 * (b.x - a.x) as f64 / (b.y - a.y) as f64;
            if (p.x as f64) < x {
                c = !c;
            }
        }
        j = i;
    }
    c
}

/// `ExPolygon::contains(Point)`.
pub(super) fn ex_contains(p: &ExPolygon, pt: Point) -> bool {
    ring_contains(&p.contour, pt) && !p.holes.iter().any(|h| ring_contains(h, pt))
}

/// `is_inside_ex(ExPolygon, Point)`: bounding box first.
pub(super) fn is_inside(p: &ExPolygon, pt: Point) -> bool {
    BBox::of_ex(p).contains(pt) && ex_contains(p, pt)
}

/// `is_inside_ex(ExPolygons, Point)`.
pub(super) fn is_inside_ex(ps: &[ExPolygon], pt: Point) -> bool {
    ps.iter().any(|p| is_inside(p, pt))
}

/// `Point::projection_onto(Line)`.
fn project_on_line(p: Point, a: Point, b: Point) -> Point {
    if a == b {
        return a;
    }
    let lx = (b.x - a.x) as f64;
    let ly = (b.y - a.y) as f64;
    let theta = ((b.x - p.x) as f64 * lx + (b.y - p.y) as f64 * ly) / (lx * lx + ly * ly);
    if (0.0..=1.0).contains(&theta) {
        return Point::new(
            (theta * a.x as f64 + (1.0 - theta) * b.x as f64) as i64,
            (theta * a.y as f64 + (1.0 - theta) * b.y as f64) as i64,
        );
    }
    let da = sq(sub(a, p));
    let db = sq(sub(b, p));
    if da < db { a } else { b }
}

fn sq(p: Point) -> f64 {
    let (x, y) = (p.x as f64, p.y as f64);
    x * x + y * y
}

/// `Point::projection_onto(Polygon)`: the nearest point of the ring's
/// segments (closing one included).
fn project_on_ring(p: Point, ring: &Path) -> Point {
    let mut best = ring[0];
    let mut best_d = norm(sub(best, p));
    let n = ring.len();
    for i in 0..n {
        let q = project_on_line(p, ring[i], ring[(i + 1) % n]);
        let d = norm(sub(q, p));
        if d < best_d {
            best = q;
            best_d = d;
        }
    }
    best
}

/// `projection_onto(ExPolygons, Point)`; `(0, 0)` when there is nothing
/// (Bambu returns an unset point).
pub(super) fn projection_onto(ps: &[ExPolygon], from: Point) -> Point {
    let mut out = Point::new(0, 0);
    let mut min = f64::MAX;
    for p in ps {
        for ring in std::iter::once(&p.contour).chain(p.holes.iter()) {
            if ring.is_empty() {
                continue;
            }
            let q = project_on_ring(from, ring);
            let d = sq(sub(from, q));
            if d < min {
                out = q;
                min = d;
            }
        }
    }
    out
}

/// `Polygon::closest_point`: the nearest vertex.
pub(super) fn closest_vertex(ring: &Path, p: Point) -> Point {
    let mut best = ring[0];
    let mut bd = f64::MAX;
    for &q in ring {
        let d = sq(sub(q, p));
        if d < bd {
            bd = d;
            best = q;
        }
    }
    best
}

/// `move_out_expolys`: moves `from` out of `polys` grown by `distance` mm,
/// at most `max_move` mm. False when it cannot get out.
pub(super) fn move_out_expolys(polys: &[ExPolygon], from: &mut Point, distance: f64, max_move: f64) -> bool {
    let dilated = offset_ex(polys, scale(distance));
    let mut pt = projection_onto(&dilated, *from);
    let outward = sub(pt, *from);
    let pt_max = add(*from, normal(outward, scale(max_move)));
    let dist2 = vsize2_u(outward);
    if dist2 > max_move * max_move {
        pt = pt_max;
    }
    if !is_inside_ex(&dilated, *from) {
        true
    } else if !is_inside_ex(polys, *from) {
        *from = pt;
        true
    } else if !is_inside_ex(polys, pt_max) {
        *from = pt_max;
        true
    } else {
        false
    }
}

/// libslic3r's `overlaps(ExPolygons, ExPolygons)`: the areas meet.
pub(super) fn overlaps(a: &[ExPolygon], b: &[ExPolygon]) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let (ba, bb) = (BBox::of_exs(a), BBox::of_exs(b));
    if !ba.overlap(&bb) {
        return false;
    }
    for x in a {
        let bx = BBox::of_ex(x);
        for y in b {
            if bx.overlap(&BBox::of_ex(y)) && ex_overlaps(x, y) {
                return true;
            }
        }
    }
    false
}

/// `ExPolygon::overlaps`.
pub(super) fn ex_overlaps(a: &ExPolygon, b: &ExPolygon) -> bool {
    if a.contour.is_empty() || b.contour.is_empty() {
        return false;
    }
    !nudl_geom::intersection(&a.to_paths(), &b.to_paths()).is_empty() || ex_contains(b, a.contour[0])
}

/// `diff_ex(a, b)` of polygons with holes.
pub(super) fn diff_ex(a: &[ExPolygon], b: &[ExPolygon]) -> ExPolygons {
    if a.is_empty() {
        return ExPolygons::new();
    }
    nudl_geom::difference_ex(&nudl_geom::to_paths(a), &nudl_geom::to_paths(b))
}

/// `diff_clipped(a, b)`: `b` clipped to `a`'s box first (same result).
pub(super) fn diff_clipped(a: &[ExPolygon], b: &[ExPolygon]) -> ExPolygons {
    if a.is_empty() {
        return ExPolygons::new();
    }
    let bb = BBox::of_exs(a).inflated(SCALED_EPSILON as i64);
    let near: ExPolygons = b.iter().filter(|p| BBox::of_ex(p).overlap(&bb)).cloned().collect();
    diff_ex(a, &near)
}

pub(super) fn intersection_ex(a: &[ExPolygon], b: &[ExPolygon]) -> ExPolygons {
    if a.is_empty() || b.is_empty() {
        return ExPolygons::new();
    }
    nudl_geom::intersection_ex(&nudl_geom::to_paths(a), &nudl_geom::to_paths(b))
}

pub(super) fn union_ex(a: &[ExPolygon]) -> ExPolygons {
    if a.is_empty() {
        return ExPolygons::new();
    }
    nudl_geom::union_ex(&nudl_geom::to_paths(a))
}

pub(super) fn union2_ex(a: &[ExPolygon], b: &[ExPolygon]) -> ExPolygons {
    let mut p = nudl_geom::to_paths(a);
    p.extend(nudl_geom::to_paths(b));
    if p.is_empty() {
        return ExPolygons::new();
    }
    nudl_geom::union_ex(&p)
}

/// Bambu's Clipper drops, before every offset, the vertices closer than
/// `0.005 * |delta|` to the previous one kept (`ShortestEdgeLength`); it
/// keeps repeated round offsets from multiplying their vertices.
pub(super) fn strip_short(paths: &Paths, delta: f64) -> Paths {
    let min = delta.abs() * 0.005;
    let min2 = min * min;
    let d2 = |a: Point, b: Point| {
        let (x, y) = ((a.x - b.x) as f64, (a.y - b.y) as f64);
        x * x + y * y
    };
    paths
        .iter()
        .filter_map(|p| {
            if p.is_empty() {
                return None;
            }
            let mut high = p.len() - 1;
            while high > 0 && d2(p[high], p[0]) < min2 {
                high -= 1;
            }
            let mut out: Path = Vec::with_capacity(high + 1);
            out.push(p[0]);
            for &q in &p[1..=high] {
                if d2(q, out[out.len() - 1]) >= min2 {
                    out.push(q);
                }
            }
            (out.len() >= 3).then_some(out)
        })
        .collect()
}

/// libslic3r's `offset` of closed paths (Clipper's short edges stripped).
pub(super) fn offset_paths(p: &Paths, delta: f64, join: Join) -> Paths {
    nudl_geom::offset(&strip_short(p, delta), delta, join)
}

/// `offset(.., jtRound, arc_tolerance)`.
pub(super) fn offset_round_paths(p: &Paths, delta: f64, arc: f64) -> Paths {
    nudl_geom::offset_round(&strip_short(p, delta), delta, arc)
}

/// `offset_ex(.., delta)` (miter 3).
pub(super) fn offset_ex(a: &[ExPolygon], delta: f64) -> ExPolygons {
    if a.is_empty() {
        return ExPolygons::new();
    }
    nudl_geom::union_ex(&offset_paths(&nudl_geom::to_paths(a), delta, Join::Miter))
}

pub(super) fn offset_ex_sq(a: &[ExPolygon], delta: f64) -> ExPolygons {
    if a.is_empty() {
        return ExPolygons::new();
    }
    nudl_geom::union_ex(&offset_paths(&nudl_geom::to_paths(a), delta, Join::Square))
}

pub(super) fn offset2_ex(a: &[ExPolygon], d1: f64, d2: f64) -> ExPolygons {
    if a.is_empty() {
        return ExPolygons::new();
    }
    let first = offset_paths(&nudl_geom::to_paths(a), d1, Join::Miter);
    nudl_geom::union_ex(&offset_paths(&first, d2, Join::Miter))
}

pub(super) fn total_area(a: &[ExPolygon]) -> f64 {
    a.iter().map(ExPolygon::area).sum()
}

pub(super) fn ex(ring: Path) -> ExPolygon {
    ExPolygon { contour: ring, holes: Vec::new() }
}

/// `make_circle(radius, error)` (truncated vertices).
pub(super) fn make_circle(radius: f64, error: f64) -> Path {
    let angle = 2.0 * (1.0 - error / radius).acos();
    let n = (2.0 * std::f64::consts::PI / angle).ceil() as usize;
    let inc = 2.0 * std::f64::consts::PI / n as f64;
    (0..n)
        .map(|i| {
            let a = inc * i as f64;
            Point::new((a.cos() * radius) as i64, (a.sin() * radius) as i64)
        })
        .collect()
}

/// `avoid_object_remove_extra_small_parts`: the largest piece of `expoly`
/// outside `avoid`.
pub(super) fn avoid_object_remove_extra_small_parts(expoly: &ExPolygon, avoid: &[ExPolygon]) -> ExPolygons {
    if expoly.contour.is_empty() {
        return ExPolygons::new();
    }
    let pieces = diff_clipped(std::slice::from_ref(expoly), avoid);
    let mut best: Option<usize> = None;
    let mut max_area = 0.0f32;
    for (i, p) in pieces.iter().enumerate() {
        let a = p.area() as f32;
        if a > max_area {
            max_area = a;
            best = Some(i);
        }
    }
    best.map(|i| vec![pieces[i].clone()]).unwrap_or_default()
}

/// libslic3r's `polygons_simplify`: Douglas-Peucker per ring, then a union.
pub(super) fn polygons_simplify(p: &Paths, tol: f64) -> Paths {
    let rings: Paths = p
        .iter()
        .map(|r| nudl_geom::douglas_peucker_closed(r, tol))
        .filter(|r| r.len() >= 3)
        .collect();
    nudl_geom::union(&rings)
}

/// `safe_union`.
pub(super) fn safe_union(p: &Paths) -> Paths {
    if p.is_empty() {
        return Paths::new();
    }
    let r = nudl_geom::union(p);
    if r.is_empty() {
        let lines: Paths = p.iter().map(|r| {
            let mut l = r.clone();
            if let Some(&f) = r.first() {
                l.push(f);
            }
            l
        }).collect();
        return nudl_geom::union(&nudl_geom::offset_polylines(&lines, scale(0.002), Join::Miter));
    }
    r
}

/// `safe_offset_inc`: grows `me` by `distance` in steps of at most
/// `safe_step`, keeping out of `collision` after each step.
pub(super) fn safe_offset_inc(me: &Paths, distance: i64, collision: &Paths, safe_step: i64, last_step_without_check: i64, min_amount_offset: usize) -> Paths {
    let mut do_final_difference = last_step_without_check == 0;
    let mut ret = safe_union(me);
    let trimmed = || -> Paths {
        if collision.is_empty() {
            return Paths::new();
        }
        let bb = BBox::of_paths(&ret).inflated(distance.max(0) + SCALED_EPSILON as i64);
        collision.iter().filter(|r| BBox::of_paths(std::slice::from_ref(*r)).overlap(&bb)).cloned().collect()
    };
    let collision = trimmed();
    if distance == 0 {
        return if do_final_difference { nudl_geom::difference(&ret, &collision) } else { nudl_geom::union(&ret) };
    }
    if safe_step < 0 || last_step_without_check < 0 {
        return if do_final_difference { nudl_geom::difference(&ret, &collision) } else { nudl_geom::union(&ret) };
    }
    let mut step_size = safe_step;
    let mut steps: i64 = if distance > last_step_without_check { (distance - last_step_without_check) / step_size } else { 0 };
    if distance - steps * step_size > last_step_without_check {
        if (steps + 1) * step_size <= distance {
            steps += 1;
        } else {
            do_final_difference = true;
        }
    }
    let extra = i64::from(distance < last_step_without_check || distance % step_size != 0);
    if steps + extra < min_amount_offset as i64 && min_amount_offset > 1 {
        step_size = distance / min_amount_offset as i64;
        if step_size >= safe_step {
            step_size = safe_step;
            steps = min_amount_offset as i64;
        } else {
            steps = distance / step_size;
        }
    }
    let arc = scale(0.01);
    for i in 0..steps {
        ret = nudl_geom::difference(&offset_round_paths(&ret, step_size as f64, arc), &collision);
        if i % 10 == 7 {
            ret = polygons_simplify(&ret, scale(0.015));
        }
    }
    let last = (distance - steps * step_size) as f64;
    if last > SCALED_EPSILON {
        ret = offset_round_paths(&ret, last, arc);
    }
    ret = polygons_simplify(&ret, scale(0.015));
    if do_final_difference {
        ret = nudl_geom::difference(&ret, &collision);
    }
    nudl_geom::union(&ret)
}

/// [`safe_offset_inc`] on polygons with holes.
pub(super) fn safe_offset_inc_ex(me: &[ExPolygon], distance: f64, collision: &[ExPolygon], safe_step: f64, last: i64, min_amount: usize) -> ExPolygons {
    let r = safe_offset_inc(&nudl_geom::to_paths(me), distance as i64, &nudl_geom::to_paths(collision), safe_step as i64, last, min_amount);
    nudl_geom::union_ex(&r)
}

/// `ExPolygon::split_expoly_with_holes`: four pieces around the largest
/// (colliding first) hole's centroid, `gap` apart.
pub(super) fn split_expoly_with_holes(e: &ExPolygon, gap: i64, collision: &[ExPolygon]) -> ExPolygons {
    let mut out = ExPolygons::new();
    let mut max_hole: Option<&Path> = None;
    let mut max_area = 0.0;
    let mut collided = false;
    for hole in &e.holes {
        let hole_ex = [ex(hole.clone())];
        let hits = overlaps(&hole_ex, collision);
        let a = nudl_geom::area(hole).abs();
        if !collided && hits {
            max_area = a;
            max_hole = Some(hole);
            collided = true;
        } else if (collided && hits && a > max_area) || (!collided && !hits && a > max_area) {
            max_area = a;
            max_hole = Some(hole);
        }
    }
    if let Some(h) = max_hole
        && !h.is_empty()
    {
        let bb = BBox::of_ex(e);
        let c = centroid(h);
        let boxes = [
            (bb.min, Point::new(c.x - gap, c.y - gap)),
            (Point::new(c.x + gap, c.y + gap), bb.max),
            (Point::new(bb.min.x, c.y + gap), Point::new(c.x - gap, bb.max.y)),
            (Point::new(c.x + gap, bb.min.y), Point::new(bb.max.x, c.y - gap)),
        ];
        for (lo, hi) in boxes {
            let b = BBox { min: lo, max: hi, defined: true };
            out.extend(nudl_geom::intersection_ex(&vec![b.polygon()], &e.to_paths()));
        }
    }
    out
}

/// `compSecondMoment(Polygon)`.
fn ring_second_moment(ring: &Path) -> Option<(f64, f64)> {
    if ring.len() < 3 {
        return None;
    }
    let mut r = ring.clone();
    if nudl_geom::area(&r) < 0.0 {
        r.reverse();
    }
    let (mut sx, mut sy) = (0.0, 0.0);
    let mut p1 = r[r.len() - 1];
    for &p2 in &r {
        let (x1, y1, x2, y2) = (p1.x as f64, p1.y as f64, p2.x as f64, p2.y as f64);
        let a = x1 * y2 - y1 * x2;
        sx += (y1 * y1 + y1 * y2 + y2 * y2) * a / 12.0;
        sy += (x1 * x1 + x1 * x2 + x2 * x2) * a / 12.0;
        p1 = p2;
    }
    Some((sx, sy))
}

/// Unrounded centroid of a ring, as `Polygon::centroid().cast<double>()`
/// (which rounds).
fn centroid_f(ring: &Path) -> (f64, f64) {
    let c = centroid(ring);
    (c.x as f64, c.y as f64)
}

/// `compSecondMoment(ExPolygons, Ixx, Iyy)`: second moments about the
/// common centroid, units⁴.
pub(super) fn second_moment(ps: &[ExPolygon]) -> Option<(f64, f64)> {
    struct Prop {
        area: f64,
        c: (f64, f64),
        sm: (f64, f64),
    }
    let mut props = Vec::new();
    for e in ps {
        let mut area = nudl_geom::area(&e.contour);
        let c0 = centroid_f(&e.contour);
        let mut cent = (c0.0 * area, c0.1 * area);
        let Some(mut sm) = ring_second_moment(&e.contour) else { continue };
        for h in &e.holes {
            let a = nudl_geom::area(h);
            area += a;
            let ch = centroid_f(h);
            cent = (cent.0 + ch.0 * a, cent.1 + ch.1 * a);
            if let Some(s) = ring_second_moment(h) {
                sm = (sm.0 - s.0, sm.1 - s.1);
            }
        }
        let c = (cent.0 / area, cent.1 / area);
        sm = (sm.0 - c.1 * c.1 * area, sm.1 - c.0 * c.0 * area);
        props.push(Prop { area, c, sm });
    }
    if props.is_empty() {
        return None;
    }
    let total: f64 = props.iter().map(|p| p.area).sum();
    let cx = props.iter().map(|p| p.c.0 * p.area).sum::<f64>() / total;
    let cy = props.iter().map(|p| p.c.1 * p.area).sum::<f64>() / total;
    let (mut ix, mut iy) = (0.0, 0.0);
    for p in &props {
        let (dx, dy) = (p.c.0 - cx, p.c.1 - cy);
        ix += p.sm.0 + p.area * dy * dy;
        iy += p.sm.1 + p.area * dx * dx;
    }
    Some((ix, iy))
}

/// `is_stable`: the overhang's smaller second moment (mm⁴) over its
/// height is above 3.
pub(super) fn is_stable(height: f32, overhang: &ExPolygon) -> bool {
    let stability = f64::from(height);
    let (ixx, iyy) = second_moment(std::slice::from_ref(overhang)).unwrap_or((0.0, 0.0));
    let s4 = 1e-24;
    let moment = (ixx * s4).min(iyy * s4);
    moment / stability > 3.0
}

/// `ExPolygon::map_moment_to_expansion`: the brim width (1 to 10 mm) a
/// branch of this foot and height needs.
pub(super) fn map_moment_to_expansion(e: &ExPolygon, speed: f64, height: f64) -> f64 {
    if height <= 0.0 || speed <= 0.0 {
        return 0.0;
    }
    let (ixx, iyy) = second_moment(std::slice::from_ref(e)).unwrap_or((0.0, 0.0));
    let s4 = 1e-24;
    let (ixx, iyy) = (ixx * s4, iyy * s4);
    let bb = BBox::of_ex(e);
    let (bx, by) = (bb.size().x as f64, bb.size().y as f64);
    let h2a = (height / ixx * (by * 1e-6)).max(height / iyy * (bx * 1e-6)) * height / 1920.0;
    (h2a * speed).clamp(1.0, 10.0)
}

/// libnest2d's `EdgeCache` on one ring: points at a relative distance
/// along it.
pub(super) struct EdgeCache {
    edges: Vec<(Point, Point)>,
    distances: Vec<f64>,
    full: f64,
}

impl EdgeCache {
    pub(super) fn new(ring: &Path) -> Self {
        let mut edges = Vec::with_capacity(ring.len());
        let mut distances = Vec::with_capacity(ring.len());
        let mut full = 0.0;
        for w in ring.windows(2) {
            full += norm(sub(w[1], w[0]));
            edges.push((w[0], w[1]));
            distances.push(full);
        }
        if let (Some(&f), Some(&l)) = (ring.first(), ring.last())
            && f != l
        {
            full += norm(sub(f, l));
            edges.push((l, f));
            distances.push(full);
        }
        Self { edges, distances, full }
    }

    pub(super) fn circumference(&self) -> f64 {
        self.full
    }

    pub(super) fn coords(&self, mut distance: f64) -> Point {
        if self.distances.is_empty() {
            return Point::new(0, 0);
        }
        if self.full <= 0.0 {
            return self.edges[0].0;
        }
        if distance > 1.0 {
            distance %= 1.0;
        }
        let d = distance * self.full;
        let idx = self.distances.partition_point(|&x| x < d).min(self.edges.len() - 1);
        let (a, b) = self.edges[idx];
        let ed = d - if idx > 0 { self.distances[idx - 1] } else { 0.0 };
        let angle = ((b.y - a.y) as f64).atan2((b.x - a.x) as f64);
        Point::new(a.x + (ed * angle.cos()).round() as i64, a.y + (ed * angle.sin()).round() as i64)
    }
}

/// `densify_polygon`: no edge longer than `max_edge` mm.
pub(super) fn densify(ring: &Path, max_edge: f64) -> Path {
    let n = ring.len();
    let mut out = Vec::with_capacity(n * 2);
    for i in 0..n {
        let i2 = (i + 1) % n;
        out.push(ring[i]);
        let mut prev = ring[i];
        let edge = sub(ring[i2], ring[i]);
        let frags = (vsize2_u(edge).sqrt() / max_edge).ceil() as i64;
        for j in 1..frags {
            let cur = add(ring[i], mul(edge, j as f64 / frags as f64));
            if cur != prev {
                prev = cur;
                out.push(cur);
            }
        }
    }
    out
}

/// `smooth_filter`: per vertex, the move towards the moving average of
/// `filter` neighbours each side (the average ring scaled up to 100 mm² if
/// smaller), capped at `max_move` mm.
pub(super) fn smooth_filter(ring: &Path, filter: usize, max_move: f64) -> Vec<Point> {
    let n = ring.len();
    let center = centroid(ring);
    let mut avg: Path = Vec::with_capacity(n);
    for i in 0..n {
        let mut s = Point::new(0, 0);
        let mut j = (i + n - filter % n) % n;
        let end = (i + filter + 1) % n;
        while j != end {
            s = add(s, ring[j]);
            j = (j + 1) % n;
        }
        let k = (2 * filter + 1) as i64;
        avg.push(sub(Point::new(s.x / k, s.y / k), center));
    }
    let a = nudl_geom::area(&avg);
    let target = scale(10.0) * scale(10.0);
    if a < target && a != 0.0 {
        let f = target / a;
        for p in &mut avg {
            *p = Point::new((p.x as f64 * f) as i64, (p.y as f64 * f) as i64);
        }
    }
    (0..n)
        .map(|i| {
            let mut m = sub(avg[i], sub(ring[i], center));
            if vsize2_u(m) > max_move * max_move {
                m = normal(m, scale(max_move));
            }
            m
        })
        .collect()
}

/// A layer's contours (holes too) as edges with a box, for "is this
/// segment cut by the part" tests (`intersection_ln(line, contours)` not
/// empty).
pub(super) struct Contours {
    rings: Paths,
    boxes: Vec<BBox>,
}

impl Contours {
    pub(super) fn new(rings: Paths) -> Self {
        let boxes = rings.iter().map(|r| BBox::of_paths(std::slice::from_ref(r))).collect();
        Self { rings, boxes }
    }

    /// Whether some part of segment `a`-`b` lies inside the rings (non-zero
    /// winding, as the clipper does).
    pub(super) fn cuts(&self, a: Point, b: Point) -> bool {
        let seg = BBox::of_points([a, b].iter());
        let mut winding_a = 0i32;
        for (ring, bb) in self.rings.iter().zip(&self.boxes) {
            if !bb.defined {
                continue;
            }
            if bb.contains(a) {
                winding_a += winding(ring, a);
            }
            if !bb.overlap(&seg) {
                continue;
            }
            let n = ring.len();
            for i in 0..n {
                let (p, q) = (ring[i], ring[(i + 1) % n]);
                if segments_cross(a, b, p, q) {
                    return true;
                }
            }
        }
        winding_a != 0
    }
}

/// Winding number of `ring` around `p`.
fn winding(ring: &Path, p: Point) -> i32 {
    let n = ring.len();
    let mut w = 0;
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        if a.y <= p.y {
            if b.y > p.y && cross(a, b, p) > 0 {
                w += 1;
            }
        } else if b.y <= p.y && cross(a, b, p) < 0 {
            w -= 1;
        }
    }
    w
}

fn cross(o: Point, a: Point, b: Point) -> i128 {
    i128::from(a.x - o.x) * i128::from(b.y - o.y) - i128::from(a.y - o.y) * i128::from(b.x - o.x)
}

/// Proper crossing of two segments (touching ends do not count).
fn segments_cross(a: Point, b: Point, p: Point, q: Point) -> bool {
    let d1 = cross(p, q, a).signum();
    let d2 = cross(p, q, b).signum();
    let d3 = cross(a, b, p).signum();
    let d4 = cross(a, b, q).signum();
    d1 * d2 < 0 && d3 * d4 < 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f64, y: f64, s: f64) -> Path {
        vec![nudl_geom::point_mm(x, y), nudl_geom::point_mm(x + s, y), nudl_geom::point_mm(x + s, y + s), nudl_geom::point_mm(x, y + s)]
    }

    #[test]
    fn edge_cache_walks_the_ring() {
        let e = EdgeCache::new(&square(0.0, 0.0, 10.0));
        assert!((e.circumference() - scale(40.0)).abs() < 1.0);
        assert_eq!(e.coords(0.0), nudl_geom::point_mm(0.0, 0.0));
        assert_eq!(e.coords(0.125), nudl_geom::point_mm(5.0, 0.0));
        assert_eq!(e.coords(0.5), nudl_geom::point_mm(10.0, 10.0));
    }

    #[test]
    fn second_moment_of_a_square() {
        // I = s^4 / 12 about the centroid.
        let (ix, iy) = second_moment(&[ex(square(3.0, 4.0, 2.0))]).unwrap();
        let expect = scale(2.0).powi(4) / 12.0;
        assert!((ix / expect - 1.0).abs() < 1e-9 && (iy / expect - 1.0).abs() < 1e-9);
    }

    #[test]
    fn contours_cut_only_inside() {
        let c = Contours::new(vec![square(0.0, 0.0, 10.0)]);
        assert!(c.cuts(nudl_geom::point_mm(-5.0, 5.0), nudl_geom::point_mm(5.0, 5.0)));
        assert!(c.cuts(nudl_geom::point_mm(2.0, 2.0), nudl_geom::point_mm(3.0, 3.0)));
        assert!(!c.cuts(nudl_geom::point_mm(-5.0, -5.0), nudl_geom::point_mm(-1.0, 20.0)));
    }

    #[test]
    fn safe_offset_grows_around_obstacles() {
        let me = vec![square(0.0, 0.0, 2.0)];
        let wall = vec![square(3.0, -5.0, 1.0)];
        let r = safe_offset_inc(&me, scale(2.0) as i64, &wall, scale(0.35) as i64, 0, 1);
        let a: f64 = r.iter().map(nudl_geom::area).sum();
        assert!(a > scale(2.0) * scale(2.0) * 3.0);
        assert!(nudl_geom::intersection(&r, &wall).is_empty());
    }
}

