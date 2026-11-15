//! 2D integer geometry for nudl: points, polygons with holes, offsets and
//! booleans.
//!
//! Coordinates are integers in nanometres ([`SCALE`] units per millimetre), the
//! same convention libslic3r uses, so that booleans and offsets are exact and
//! robust. Convert at the edges with [`scaled`] and [`unscaled`].
//!
//! The heavy lifting is Clipper2 (`clipper2-rust`, a pure Rust port). This
//! crate only wraps it in the shapes a slicer thinks in: [`ExPolygon`] (one
//! outer contour plus its holes), offsets that return those, and clipping of
//! open polylines (infill lines) by a region.

use clipper2_rust::{
    ClipType, Clipper64, EndType, FillRule, JoinType, PolyTree64, inflate_paths_64,
};

pub use clipper2_rust::{Path64 as Path, Paths64 as Paths, Point64 as Point};

/// Integer units per millimetre (1 unit = 1 nm).
pub const SCALE: f64 = 1_000_000.0;

/// Millimetres to integer units, rounded.
#[inline]
#[must_use]
pub fn scaled(mm: f64) -> i64 {
    (mm * SCALE).round() as i64
}

/// Integer units to millimetres.
#[inline]
#[must_use]
pub fn unscaled(v: i64) -> f64 {
    v as f64 / SCALE
}

/// A point from millimetres.
#[inline]
#[must_use]
pub fn point_mm(x: f64, y: f64) -> Point {
    Point::new(scaled(x), scaled(y))
}

/// Signed area of a closed path in square units: positive when counter-clockwise.
#[must_use]
pub fn area(path: &Path) -> f64 {
    clipper2_rust::area(path)
}

/// Length of a polyline in units; `closed` adds the closing segment.
#[must_use]
pub fn length(path: &Path, closed: bool) -> f64 {
    let mut len = 0.0;
    for w in path.windows(2) {
        len += dist(w[0], w[1]);
    }
    if closed && path.len() > 1 {
        len += dist(path[path.len() - 1], path[0]);
    }
    len
}

/// Euclidean distance between 2 points, in units.
#[inline]
#[must_use]
pub fn dist(a: Point, b: Point) -> f64 {
    let dx = (a.x - b.x) as f64;
    let dy = (a.y - b.y) as f64;
    dx.hypot(dy)
}

/// One outer contour (counter-clockwise) and its holes (clockwise).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExPolygon {
    pub contour: Path,
    pub holes: Paths,
}

impl ExPolygon {
    /// Area of the contour minus the holes, in square units.
    #[must_use]
    pub fn area(&self) -> f64 {
        area(&self.contour) + self.holes.iter().map(area).sum::<f64>()
    }

    /// All rings (contour first, then holes) as closed paths.
    #[must_use]
    pub fn to_paths(&self) -> Paths {
        let mut out = Vec::with_capacity(1 + self.holes.len());
        out.push(self.contour.clone());
        out.extend(self.holes.iter().cloned());
        out
    }

    /// Axis-aligned bounds as `(min, max)`.
    #[must_use]
    pub fn bounds(&self) -> (Point, Point) {
        bounds_of(std::slice::from_ref(&self.contour))
    }
}

/// A set of disjoint [`ExPolygon`]s.
pub type ExPolygons = Vec<ExPolygon>;

/// All rings of every polygon, flattened into closed paths.
#[must_use]
pub fn to_paths(polys: &[ExPolygon]) -> Paths {
    let n = polys.iter().map(|p| 1 + p.holes.len()).sum();
    let mut out = Vec::with_capacity(n);
    for p in polys {
        out.push(p.contour.clone());
        out.extend(p.holes.iter().cloned());
    }
    out
}

/// Total area of a set of polygons, in square units.
#[must_use]
pub fn total_area(polys: &[ExPolygon]) -> f64 {
    polys.iter().map(ExPolygon::area).sum()
}

/// Axis-aligned bounds of a set of paths as `(min, max)`. Empty input gives
/// an inverted box.
#[must_use]
pub fn bounds_of(paths: &[Path]) -> (Point, Point) {
    let mut lo = Point::new(i64::MAX, i64::MAX);
    let mut hi = Point::new(i64::MIN, i64::MIN);
    for p in paths.iter().flatten() {
        lo.x = lo.x.min(p.x);
        lo.y = lo.y.min(p.y);
        hi.x = hi.x.max(p.x);
        hi.y = hi.y.max(p.y);
    }
    (lo, hi)
}

fn tree_to_expolygons(tree: &PolyTree64) -> ExPolygons {
    let mut out = ExPolygons::new();
    // Outer contours are at even depth (1, 3, ...) below the root; their
    // direct children are holes, and the children of holes are islands, which
    // are outers again.
    let mut stack: Vec<usize> = tree.root().children().to_vec();
    while let Some(idx) = stack.pop() {
        let node = &tree.nodes[idx];
        let mut ex = ExPolygon {
            contour: node.polygon().clone(),
            holes: Vec::with_capacity(node.children().len()),
        };
        for &h in node.children() {
            let hole = &tree.nodes[h];
            ex.holes.push(hole.polygon().clone());
            stack.extend_from_slice(hole.children());
        }
        out.push(ex);
    }
    out
}

fn run_tree(ct: ClipType, fill: FillRule, subjects: &Paths, clips: &Paths) -> ExPolygons {
    let mut c = Clipper64::new();
    c.add_subject(subjects);
    if !clips.is_empty() {
        c.add_clip(clips);
    }
    let mut tree = PolyTree64::new();
    let mut open = Paths::new();
    c.execute_tree(ct, fill, &mut tree, &mut open);
    tree_to_expolygons(&tree)
}

/// Union of closed paths (non-zero fill), as polygons with holes.
#[must_use]
pub fn union_ex(paths: &Paths) -> ExPolygons {
    run_tree(ClipType::Union, FillRule::NonZero, paths, &Paths::new())
}

/// Union of closed paths (non-zero fill), as flat paths.
#[must_use]
pub fn union(paths: &Paths) -> Paths {
    clipper2_rust::union_64(paths, &Paths::new(), FillRule::NonZero)
}

/// `a - b` as polygons with holes.
#[must_use]
pub fn difference_ex(a: &Paths, b: &Paths) -> ExPolygons {
    if b.is_empty() {
        return union_ex(a);
    }
    run_tree(ClipType::Difference, FillRule::NonZero, a, b)
}

/// `a ∩ b` as polygons with holes.
#[must_use]
pub fn intersection_ex(a: &Paths, b: &Paths) -> ExPolygons {
    if a.is_empty() || b.is_empty() {
        return ExPolygons::new();
    }
    run_tree(ClipType::Intersection, FillRule::NonZero, a, b)
}

/// `a - b` as flat paths.
#[must_use]
pub fn difference(a: &Paths, b: &Paths) -> Paths {
    if b.is_empty() {
        return union(a);
    }
    clipper2_rust::difference_64(a, b, FillRule::NonZero)
}

/// `a ∩ b` as flat paths.
#[must_use]
pub fn intersection(a: &Paths, b: &Paths) -> Paths {
    if a.is_empty() || b.is_empty() {
        return Paths::new();
    }
    clipper2_rust::intersect_64(a, b, FillRule::NonZero)
}

/// How corners are joined by an offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    /// Sharp corners, cut at 3x the offset (libslic3r's default for walls).
    Miter,
    /// Rounded corners.
    Round,
    /// Corners cut flat.
    Square,
}

impl Join {
    fn to_clipper(self) -> JoinType {
        match self {
            Join::Miter => JoinType::Miter,
            Join::Round => JoinType::Round,
            Join::Square => JoinType::Square,
        }
    }
}

/// Miter limit used for [`Join::Miter`]: corners sharper than this are cut.
pub const MITER_LIMIT: f64 = 3.0;
/// Max deviation of round joins from the true arc: 5 µm.
pub const ARC_TOLERANCE: f64 = 5_000.0;

/// Offsets closed paths by `delta` units (positive grows, negative shrinks).
#[must_use]
pub fn offset(paths: &Paths, delta: f64, join: Join) -> Paths {
    if paths.is_empty() {
        return Paths::new();
    }
    inflate_paths_64(
        paths,
        delta,
        join.to_clipper(),
        EndType::Polygon,
        MITER_LIMIT,
        ARC_TOLERANCE,
    )
}

/// Grows open polylines by `delta` units on each side, with flat (butt)
/// ends: the area a line of width `2 * delta` covers.
#[must_use]
pub fn offset_polylines(paths: &Paths, delta: f64, join: Join) -> Paths {
    if paths.is_empty() {
        return Paths::new();
    }
    inflate_paths_64(
        paths,
        delta,
        join.to_clipper(),
        EndType::Butt,
        MITER_LIMIT,
        ARC_TOLERANCE,
    )
}

/// Offsets polygons by `delta` units and returns polygons with holes.
#[must_use]
pub fn offset_ex(polys: &[ExPolygon], delta: f64, join: Join) -> ExPolygons {
    let grown = offset(&to_paths(polys), delta, join);
    union_ex(&grown)
}

/// Offset by `d1` then by `d2` (for example shrink then grow back, which
/// removes parts thinner than `2 * |d1|`).
#[must_use]
pub fn offset2_ex(polys: &[ExPolygon], d1: f64, d2: f64, join: Join) -> ExPolygons {
    let first = offset(&to_paths(polys), d1, join);
    union_ex(&offset(&first, d2, join))
}

/// Clips open polylines (for example infill lines) by the closed region
/// `clip`, keeping the parts inside it.
#[must_use]
pub fn clip_polylines(lines: &Paths, clip: &Paths) -> Paths {
    if lines.is_empty() || clip.is_empty() {
        return Paths::new();
    }
    let mut c = Clipper64::new();
    c.add_open_subject(lines);
    c.add_clip(clip);
    let mut closed = Paths::new();
    let mut open = Paths::new();
    c.execute(
        ClipType::Intersection,
        FillRule::NonZero,
        &mut closed,
        Some(&mut open),
    );
    open
}

/// Removes vertices closer than `epsilon` units to the line through their
/// neighbours.
#[must_use]
pub fn simplify(paths: &Paths, epsilon: f64, closed: bool) -> Paths {
    clipper2_rust::simplify_paths(paths, epsilon, closed)
}

/// Simplifies every ring of every polygon, dropping rings that collapse.
#[must_use]
pub fn simplify_ex(polys: &[ExPolygon], epsilon: f64) -> ExPolygons {
    polys
        .iter()
        .filter_map(|p| {
            let contour = clipper2_rust::simplify_path(&p.contour, epsilon, true);
            if contour.len() < 3 {
                return None;
            }
            let holes = p
                .holes
                .iter()
                .map(|h| clipper2_rust::simplify_path(h, epsilon, true))
                .filter(|h| h.len() >= 3)
                .collect();
            Some(ExPolygon { contour, holes })
        })
        .collect()
}

/// True when `pt` is inside or on the boundary of the polygon (holes excluded).
#[must_use]
pub fn contains(poly: &ExPolygon, pt: Point) -> bool {
    use clipper2_rust::PointInPolygonResult as R;
    if matches!(
        clipper2_rust::point_in_polygon(pt, &poly.contour),
        R::IsOutside
    ) {
        return false;
    }
    !poly
        .holes
        .iter()
        .any(|h| matches!(clipper2_rust::point_in_polygon(pt, h), R::IsInside))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: f64, y0: f64, s: f64) -> Path {
        vec![
            point_mm(x0, y0),
            point_mm(x0 + s, y0),
            point_mm(x0 + s, y0 + s),
            point_mm(x0, y0 + s),
        ]
    }

    #[test]
    fn square_with_hole_round_trips_through_union() {
        let mut hole = square(4.0, 4.0, 2.0);
        hole.reverse();
        let polys = union_ex(&vec![square(0.0, 0.0, 10.0), hole]);
        assert_eq!(polys.len(), 1);
        assert_eq!(polys[0].holes.len(), 1);
        let a = polys[0].area() / (SCALE * SCALE);
        assert!((a - 96.0).abs() < 1e-6, "area {a}");
    }

    #[test]
    fn inward_offset_shrinks_area() {
        let polys = union_ex(&vec![square(0.0, 0.0, 10.0)]);
        let inner = offset_ex(&polys, -scaled(1.0) as f64, Join::Miter);
        let a = total_area(&inner) / (SCALE * SCALE);
        assert!((a - 64.0).abs() < 1e-3, "area {a}");
    }

    #[test]
    fn open_lines_are_clipped_to_the_region() {
        let region = vec![square(0.0, 0.0, 10.0)];
        let lines = vec![vec![point_mm(-5.0, 5.0), point_mm(15.0, 5.0)]];
        let clipped = clip_polylines(&lines, &region);
        assert_eq!(clipped.len(), 1);
        let len = length(&clipped[0], false) / SCALE;
        assert!((len - 10.0).abs() < 1e-6, "len {len}");
    }

    #[test]
    fn island_inside_a_hole_is_its_own_polygon() {
        let mut hole = square(2.0, 2.0, 6.0);
        hole.reverse();
        let polys = union_ex(&vec![square(0.0, 0.0, 10.0), hole, square(4.0, 4.0, 2.0)]);
        assert_eq!(polys.len(), 2);
    }
}
