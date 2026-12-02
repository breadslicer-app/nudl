//! A port of Bambu Studio's `Fill/FillRectilinear.cpp` (02.07.01.62): the
//! region is rotated so the lines are vertical, cut by equally spaced
//! vertical lines, and the cuts are joined along an inner offset of the
//! region into long zig-zags.
//!
//! - [`fill_by_lines`] is `fill_surface_by_lines`: zig-zag (`rectilinear`,
//!   by `traverse_graph_generate_polylines`) or monotonic (the region split
//!   into monotonic blocks, chained by Bambu's "ant colony" search, then
//!   printed left to right).
//! - [`multilines`] is `fill_surface_by_multilines` without the connection
//!   step: the plain line sets of grid, triangles, tri-hexagon, cubic and 2D
//!   lattice (connected by the caller with `connect_infill`).
//!
//! Indices into the intersection lists stand for Bambu's pointers; the
//! algorithms are kept line by line, including their quirks.

use std::collections::HashMap;

use nudl_geom::{ExPolygon, Join, Path, Paths, Point};

/// libslic3r's `SCALED_EPSILON` (1e-4 mm) in nanometres.
const SCALED_EPSILON: i64 = 100;
/// libslic3r's `EPSILON`.
const EPSILON: f64 = 1e-4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Ty {
    Unknown,
    OuterLow,
    OuterHigh,
    InnerLow,
    InnerHigh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
    Horizontal,
    Up,
    Down,
    Phony,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Quality {
    Invalid,
    Valid,
    TooLong,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

/// `SegmentIntersection`.
#[derive(Clone, Copy, Debug)]
struct Isect {
    contour: usize,
    segment: usize,
    pos_p: i64,
    pos_q: i64,
    prev: i32,
    next: i32,
    ty: Ty,
    prev_type: Link,
    next_type: Link,
    prev_q: Quality,
    next_q: Quality,
    consumed_up: bool,
    consumed_right: bool,
}

impl Default for Isect {
    fn default() -> Self {
        Self {
            contour: 0,
            segment: 0,
            pos_p: 0,
            pos_q: 1,
            prev: 0,
            next: 0,
            ty: Ty::Unknown,
            prev_type: Link::Horizontal,
            next_type: Link::Horizontal,
            prev_q: Quality::Valid,
            next_q: Quality::Valid,
            consumed_up: false,
            consumed_right: false,
        }
    }
}

impl Isect {
    fn pos(&self) -> i64 {
        let mut p = self.pos_p;
        if p < 0 {
            p -= self.pos_q >> 1;
        } else {
            p += self.pos_q >> 1;
        }
        p / self.pos_q
    }
    fn is_inner(&self) -> bool {
        matches!(self.ty, Ty::InnerLow | Ty::InnerHigh)
    }
    fn is_outer(&self) -> bool {
        matches!(self.ty, Ty::OuterLow | Ty::OuterHigh)
    }
    fn is_low(&self) -> bool {
        matches!(self.ty, Ty::InnerLow | Ty::OuterLow)
    }
    fn has_left_horizontal(&self) -> bool {
        self.prev_type == Link::Horizontal
    }
    fn has_right_horizontal(&self) -> bool {
        self.next_type == Link::Horizontal
    }
    fn has_left_vertical_up(&self) -> bool {
        self.prev_type == Link::Up
    }
    fn has_left_vertical_down(&self) -> bool {
        self.prev_type == Link::Down
    }
    fn has_left_vertical(&self) -> bool {
        self.has_left_vertical_up() || self.has_left_vertical_down()
    }
    fn has_right_vertical_up(&self) -> bool {
        self.next_type == Link::Up
    }
    fn has_right_vertical_down(&self) -> bool {
        self.next_type == Link::Down
    }
    fn has_right_vertical(&self) -> bool {
        self.has_right_vertical_up() || self.has_right_vertical_down()
    }
    fn has_vertical(&self, side: Side) -> bool {
        if side == Side::Left { self.has_left_vertical() } else { self.has_right_vertical() }
    }
    fn left_horizontal(&self) -> i32 {
        if self.has_left_horizontal() { self.prev } else { -1 }
    }
    fn right_horizontal(&self) -> i32 {
        if self.has_right_horizontal() { self.next } else { -1 }
    }
    fn horizontal(&self, side: Side) -> i32 {
        if side == Side::Left { self.left_horizontal() } else { self.right_horizontal() }
    }
    fn horizontal_quality(&self, side: Side) -> Quality {
        if side == Side::Left { self.prev_q } else { self.next_q }
    }
    fn left_vertical_up(&self) -> i32 {
        if self.has_left_vertical_up() { self.prev } else { -1 }
    }
    fn left_vertical_down(&self) -> i32 {
        if self.has_left_vertical_down() { self.prev } else { -1 }
    }
    fn left_vertical(&self) -> i32 {
        if self.has_left_vertical() { self.prev } else { -1 }
    }
    fn right_vertical_up(&self) -> i32 {
        if self.has_right_vertical_up() { self.next } else { -1 }
    }
    fn right_vertical_down(&self) -> i32 {
        if self.has_right_vertical_down() { self.next } else { -1 }
    }
    fn right_vertical(&self) -> i32 {
        if self.has_right_vertical() { self.next } else { -1 }
    }
    fn vertical_up(&self) -> i32 {
        if self.has_left_vertical_up() { self.left_vertical_up() } else { self.right_vertical_up() }
    }
    fn vertical_up_quality(&self) -> Quality {
        if self.has_left_vertical_up() { self.prev_q } else { self.next_q }
    }
    fn vertical_down(&self) -> i32 {
        if self.has_left_vertical_down() { self.left_vertical_down() } else { self.right_vertical_down() }
    }
    fn vertical_down_quality(&self) -> Quality {
        if self.has_left_vertical_down() { self.prev_q } else { self.next_q }
    }
    fn vertical_outside(&self) -> i32 {
        if self.is_low() { self.vertical_down() } else { self.vertical_up() }
    }
    fn vertical_outside_quality(&self) -> Quality {
        if self.is_low() { self.vertical_down_quality() } else { self.vertical_up_quality() }
    }
}

/// `SegmentedIntersectionLine`.
#[derive(Clone, Debug, Default)]
struct VLine {
    pos: i64,
    its: Vec<Isect>,
}

fn rotate_point(p: Point, cos: f64, sin: f64) -> Point {
    let (x, y) = (p.x as f64, p.y as f64);
    Point::new((x * cos - y * sin).round() as i64, (x * sin + y * cos).round() as i64)
}

fn rotate_path(path: &mut Path, angle: f64) {
    if angle == 0.0 {
        return;
    }
    let (sin, cos) = angle.sin_cos();
    for p in path.iter_mut() {
        *p = rotate_point(*p, cos, sin);
    }
}

fn is_stick(p1: Point, p2: Point, p3: Point) -> bool {
    let (v1x, v1y) = (p2.x - p1.x, p2.y - p1.y);
    let (v2x, v2y) = (p3.x - p2.x, p3.y - p2.y);
    let dir = v1x as i128 * v2x as i128 + v1y as i128 * v2y as i128;
    if dir > 0 {
        return false;
    }
    let l1 = v1x as f64 * v1x as f64 + v1y as f64 * v1y as f64;
    let l2 = v2x as f64 * v2x as f64 + v2y as f64 * v2y as f64;
    if dir == 0 {
        return l1 == 0.0 || l2 == 0.0;
    }
    let cross = v1x as f64 * v2y as f64 - v2x as f64 * v1y as f64;
    let dist2 = cross * cross / l1.max(l2);
    dist2 < EPSILON * EPSILON
}

/// libslic3r's `remove_sticks(Polygon&)`.
fn remove_sticks_one(poly: &mut Path) {
    if poly.len() >= 3 {
        let mut j = 1usize;
        for i in 1..poly.len() - 1 {
            if !is_stick(poly[j - 1], poly[i], poly[i + 1]) {
                if j < i {
                    poly[j] = poly[i];
                }
                j += 1;
            }
        }
        j += 1;
        if j < poly.len() {
            let last = poly[poly.len() - 1];
            poly[j - 1] = last;
            poly.truncate(j);
        }
    }
    while poly.len() >= 3 && is_stick(poly[poly.len() - 2], poly[poly.len() - 1], poly[0]) {
        poly.pop();
    }
    while poly.len() >= 3 && is_stick(poly[poly.len() - 1], poly[0], poly[1]) {
        poly.remove(0);
    }
}

fn remove_sticks(polys: &mut Paths) {
    for p in polys.iter_mut() {
        remove_sticks_one(p);
    }
    polys.retain(|p| p.len() >= 3);
}

fn remove_duplicate_points(path: &mut Path) {
    path.dedup();
    while path.len() > 1 && path[0] == path[path.len() - 1] {
        path.pop();
    }
}

/// `ExPolygonWithOffset`: the rotated region, its outer offset (where the
/// lines end) and inner offset (along which they are connected).
#[derive(Clone, Debug)]
pub(crate) struct WithOffset {
    src: Paths,
    outer: Paths,
    inner: Paths,
    n_outer: usize,
}

impl WithOffset {
    fn new(expolygon: &ExPolygon, angle: f64, offset1: f64, offset2: f64) -> Self {
        let mut src: Paths = std::iter::once(expolygon.contour.clone()).chain(expolygon.holes.iter().cloned()).collect();
        for p in &mut src {
            rotate_path(p, angle);
        }
        remove_sticks(&mut src);
        let mut outer = if offset1 == 0.0 { src.clone() } else { nudl_geom::offset(&src, offset1, Join::Miter) };
        let mut inner = if offset2 < 0.0 {
            nudl_geom::offset(&outer, -(offset1 - offset2), Join::Miter)
        } else {
            Paths::new()
        };
        let min_area = 0.01 * offset2 * offset2;
        outer.retain(|p| nudl_geom::area(p).abs() >= min_area);
        inner.retain(|p| nudl_geom::area(p).abs() >= min_area);
        remove_sticks(&mut outer);
        remove_sticks(&mut inner);
        for p in outer.iter_mut().chain(inner.iter_mut()) {
            remove_duplicate_points(p);
        }
        outer.retain(|p| p.len() >= 2);
        inner.retain(|p| p.len() >= 2);
        let n_outer = outer.len();
        Self { src, outer, inner, n_outer }
    }

    /// The same region turned by a further `angle`.
    fn rotated(&self, angle: f64) -> Self {
        let mut out = self.clone();
        for p in out.src.iter_mut().chain(out.outer.iter_mut()).chain(out.inner.iter_mut()) {
            rotate_path(p, angle);
        }
        out
    }

    fn n_contours(&self) -> usize {
        self.outer.len() + self.inner.len()
    }
    fn is_outer(&self, idx: usize) -> bool {
        idx < self.n_outer
    }
    fn contour(&self, idx: usize) -> &Path {
        if idx < self.n_outer { &self.outer[idx] } else { &self.inner[idx - self.n_outer] }
    }
    fn bbox_src(&self) -> (Point, Point) {
        nudl_geom::bounds_of(&self.src)
    }
}

fn segment_length(poly: &Path, seg1: usize, p1: Point, seg2: usize, p2: Point) -> f64 {
    let mut prev = p1;
    let mut len = 0.0;
    let mut step = |q: Point, prev: &mut Point| {
        len += nudl_geom::dist(*prev, q);
        *prev = q;
    };
    if seg1 <= seg2 {
        for &q in &poly[seg1..seg2] {
            step(q, &mut prev);
        }
    } else {
        for &q in &poly[seg1..] {
            step(q, &mut prev);
        }
        for &q in &poly[..seg2] {
            step(q, &mut prev);
        }
    }
    len + nudl_geom::dist(prev, p2)
}

fn polygon_segment_append(out: &mut Path, poly: &Path, seg1: usize, seg2: usize) {
    if seg1 == seg2 {
    } else if seg1 < seg2 {
        out.extend_from_slice(&poly[seg1..seg2]);
    } else {
        out.extend_from_slice(&poly[seg1..]);
        out.extend_from_slice(&poly[..seg2]);
    }
}

fn polygon_segment_append_reversed(out: &mut Path, poly: &Path, seg1: usize, seg2: usize) {
    if seg1 >= seg2 {
        for i in (seg2 + 1..=seg1).rev() {
            out.push(poly[i - 1]);
        }
    } else {
        for i in (1..=seg1).rev() {
            out.push(poly[i - 1]);
        }
        for i in (seg2 + 1..=poly.len()).rev() {
            out.push(poly[i - 1]);
        }
    }
}

fn distance_of_segments(poly: &Path, seg1: usize, seg2: usize, forward: bool) -> i64 {
    let mut d = seg2 as i64 - seg1 as i64;
    if !forward {
        d = -d;
    }
    if d < 0 {
        d += poly.len() as i64;
    }
    d
}

fn intersection_on_prev_next_valid(segs: &[VLine], iv: usize, ii: usize, side: Side) -> bool {
    let it = segs[iv].its[ii];
    if it.has_vertical(side) {
        return false;
    }
    let io = it.horizontal(side);
    if io == -1 {
        return false;
    }
    let other = &segs[if side == Side::Right { iv + 1 } else { iv - 1 }];
    let io = io as usize;
    let it_other = other.its[io];
    let it_other2 = other.its[if it_other.is_low() { io - 1 } else { io + 1 }];
    if it_other2.is_inner() {
        return false;
    }
    if it.horizontal_quality(side) != Quality::Valid {
        return false;
    }
    if if side == Side::Right { it.consumed_right } else { it_other.consumed_right } {
        return false;
    }
    if if it_other.is_low() { it_other.consumed_up } else { other.its[io - 1].consumed_up } {
        return false;
    }
    if it_other.vertical_outside() != -1 && it_other.vertical_outside_quality() == Quality::Valid {
        return false;
    }
    true
}

fn measure_horizontal(pwo: &WithOffset, segs: &[VLine], iv: usize, ii: usize, ii2: usize) -> f64 {
    let vl = &segs[iv];
    let it = vl.its[ii];
    let vl2 = &segs[iv + 1];
    let it2 = vl2.its[ii2];
    let poly = pwo.contour(it.contour);
    let p1 = Point::new(vl.pos, it.pos());
    let p2 = Point::new(vl2.pos, it2.pos());
    if it.is_low() {
        segment_length(poly, it.segment, p1, it2.segment, p2)
    } else {
        segment_length(poly, it2.segment, p2, it.segment, p1)
    }
}

/// `emit_perimeter_prev_next_segment`.
#[allow(clippy::too_many_arguments)]
fn emit_prev_next(pwo: &WithOffset, segs: &[VLine], iv: usize, contour: usize, ii: usize, ii2: usize, out: &mut Path, dir_is_next: bool) {
    let iv2 = if dir_is_next { iv + 1 } else { iv - 1 };
    let it = segs[iv].its[ii];
    let il2 = &segs[iv2];
    let it2 = il2.its[ii2];
    let poly = pwo.contour(contour);
    let forward = it.is_low() == dir_is_next;
    if forward {
        polygon_segment_append(out, poly, it.segment, it2.segment);
    } else {
        polygon_segment_append_reversed(out, poly, it.segment, it2.segment);
    }
    out.push(Point::new(il2.pos, it2.pos()));
}

fn measure_vertical(pwo: &WithOffset, segs: &[VLine], iv: usize, ii: usize, ii2: usize, forward: bool) -> f64 {
    let il = &segs[iv];
    let it = il.its[ii];
    let it2 = il.its[ii2];
    let poly = pwo.contour(it.contour);
    let p1 = Point::new(il.pos, it.pos());
    let p2 = Point::new(il.pos, it2.pos());
    if forward {
        segment_length(poly, it.segment, p1, it2.segment, p2)
    } else {
        segment_length(poly, it2.segment, p2, it.segment, p1)
    }
}

/// `emit_perimeter_segment_on_vertical_line`.
#[allow(clippy::too_many_arguments)]
fn emit_vertical(pwo: &WithOffset, segs: &[VLine], iv: usize, contour: usize, ii: usize, ii2: usize, out: &mut Path, forward: bool) {
    let il = &segs[iv];
    let it = il.its[ii];
    let it2 = il.its[ii2];
    let poly = pwo.contour(contour);
    if forward {
        polygon_segment_append(out, poly, it.segment, it2.segment);
    } else {
        polygon_segment_append_reversed(out, poly, it.segment, it2.segment);
    }
    out.push(Point::new(il.pos, it2.pos()));
}

/// `adjust_sort_for_segment_intersections`.
fn adjust_sort(its: &mut [Isect]) {
    let mut stack: Vec<Ty> = Vec::new();
    let is_valid = |stack: &Vec<Ty>, ty: Ty| match stack.last() {
        None => ty == Ty::OuterLow,
        Some(&top) => match ty {
            Ty::OuterLow => false,
            Ty::OuterHigh => top == Ty::OuterLow,
            Ty::InnerLow => top == Ty::OuterLow || top == Ty::InnerHigh,
            Ty::InnerHigh => top == Ty::InnerLow,
            Ty::Unknown => true,
        },
    };
    let mut visited = vec![false; its.len()];
    let mut i = 0usize;
    while i < its.len() {
        if is_valid(&stack, its[i].ty) {
            match its[i].ty {
                Ty::OuterLow | Ty::InnerLow => stack.push(its[i].ty),
                Ty::OuterHigh | Ty::InnerHigh => {
                    stack.pop();
                }
                Ty::Unknown => {}
            }
            i += 1;
        } else {
            visited[i] = true;
            let group: Vec<usize> = (i + 1..its.len())
                .filter(|&j| !visited[j] && (its[j].pos() - its[i].pos()).abs() < SCALED_EPSILON)
                .collect();
            if let Some(&j) = group.iter().find(|&&j| !visited[j]) {
                visited[j] = true;
                its.swap(i, j);
                continue;
            }
            i += 1;
        }
    }
}

/// `slice_region_by_vertical_lines`. `None` when the intersections do not
/// pair up (Bambu throws `InfillFailedException`).
fn slice_region(pwo: &WithOffset, n_vlines: usize, x0: i64, line_spacing: i64) -> Option<Vec<VLine>> {
    let mut segs: Vec<VLine> = (0..n_vlines)
        .map(|i| VLine {
            pos: x0 + i as i64 * line_spacing,
            its: Vec::new(),
        })
        .collect();
    for ic in 0..pwo.n_contours() {
        let contour = pwo.contour(ic);
        let n = contour.len();
        if n < 2 {
            continue;
        }
        for iseg in 0..n {
            let iprev = if iseg == 0 { n } else { iseg } - 1;
            let p1 = contour[iprev];
            let p2 = contour[iseg];
            let (mut l, mut r) = (p1.x, p2.x);
            if l > r {
                std::mem::swap(&mut l, &mut r);
            }
            let mut il = (l - x0) / line_spacing;
            while il * line_spacing + x0 < l {
                il += 1;
            }
            il = il.max(0);
            let mut ir = (r - x0 + line_spacing) / line_spacing;
            while ir * line_spacing + x0 > r {
                ir -= 1;
            }
            ir = ir.min(segs.len() as i64 - 1);
            if il > ir {
                continue;
            }
            for i in il..=ir {
                let this_x = segs[i as usize].pos;
                let mut is = Isect {
                    contour: ic,
                    segment: iseg,
                    ..Isect::default()
                };
                if p1.x == this_x {
                    if p2.x == this_x {
                        continue;
                    }
                    let p0 = contour[if iprev == 0 { n } else { iprev } - 1];
                    if (p0.x - p1.x) as i128 * (p2.x - p1.x) as i128 > 0 {
                        continue;
                    }
                    is.pos_p = p1.y;
                    is.pos_q = 1;
                } else if p2.x == this_x {
                    let p3 = contour[(iseg + 1) % n];
                    if (p3.x - p2.x) as i128 * (p1.x - p2.x) as i128 > 0 {
                        continue;
                    }
                    is.pos_p = p2.y;
                    is.pos_q = 1;
                } else {
                    if p2.x > p1.x {
                        is.pos_p = this_x - p1.x;
                        is.pos_q = p2.x - p1.x;
                    } else {
                        is.pos_p = p1.x - this_x;
                        is.pos_q = p1.x - p2.x;
                    }
                    is.pos_p *= p2.y - p1.y;
                    is.pos_p += p1.y * is.pos_q;
                }
                let low = p2.x - p1.x > 0;
                is.ty = match (pwo.is_outer(ic), low) {
                    (true, true) => Ty::OuterLow,
                    (true, false) => Ty::OuterHigh,
                    (false, true) => Ty::InnerLow,
                    (false, false) => Ty::InnerHigh,
                };
                segs[i as usize].its.push(is);
            }
        }
    }
    for sil in &mut segs {
        sil.its.sort_by(|l, r| {
            if l.pos() == r.pos() && l.contour == r.contour {
                l.ty.cmp(&r.ty)
            } else {
                l.pos().cmp(&r.pos())
            }
        });
        adjust_sort(&mut sil.its);
        let mut j = 0usize;
        for i in 0..sil.its.len() {
            let is = sil.its[i];
            let low = is.is_low();
            let mut take_next = true;
            if j > 0 {
                let is2 = sil.its[j - 1];
                if is.contour == is2.contour && is.pos_q == 1 && is2.pos_q == 1 {
                    if is.pos_p == is2.pos_p {
                        take_next = false;
                    } else if is.ty == is2.ty {
                        if !low {
                            sil.its[j - 1] = sil.its[i];
                        }
                        take_next = false;
                    }
                }
            }
            if take_next {
                if j < i {
                    sil.its[j] = sil.its[i];
                }
                j += 1;
            }
        }
        sil.its.truncate(j);
    }
    // Verify the segments.
    for sil in &segs {
        let its = &sil.its;
        if its.len() & 1 != 0 {
            return None;
        }
        let mut i = 0usize;
        while i < its.len() {
            if its[i].ty != Ty::OuterLow {
                return None;
            }
            let mut j = i + 1;
            if j >= its.len() || !(its[j].ty == Ty::InnerLow || its[j].ty == Ty::OuterHigh) {
                return None;
            }
            while j < its.len() && its[j].is_inner() {
                j += 1;
            }
            if j >= its.len() || j & 1 != 1 || its[j].ty != Ty::OuterHigh {
                return None;
            }
            if !(i + 1 == j || its[j - 1].ty == Ty::InnerHigh) {
                return None;
            }
            i = j + 1;
        }
    }
    Some(segs)
}

/// `connect_segment_intersections_by_contours`.
fn connect_by_contours(pwo: &WithOffset, segs: &mut [VLine], dont_connect: bool, link_max_length: f64) {
    for iv in 0..segs.len() {
        for ii in 0..segs[iv].its.len() {
            let it = segs[iv].its[ii];
            let poly = pwo.contour(it.contour);
            let forward = it.is_low();
            let mut iprev: i32 = -1;
            let mut d_prev = i64::MAX;
            if iv > 0 {
                for (i, it2) in segs[iv - 1].its.iter().enumerate() {
                    if it.contour == it2.contour && it.ty == it2.ty {
                        let d = distance_of_segments(poly, it2.segment, it.segment, forward);
                        if d < d_prev {
                            iprev = i as i32;
                            d_prev = d;
                        }
                    }
                }
            }
            let mut inext: i32 = -1;
            let mut d_next = i64::MAX;
            if iv + 1 < segs.len() {
                for (i, it2) in segs[iv + 1].its.iter().enumerate() {
                    if it.contour == it2.contour && it.ty == it2.ty {
                        let d = distance_of_segments(poly, it.segment, it2.segment, forward);
                        if d < d_next {
                            inext = i as i32;
                            d_next = d;
                        }
                    }
                }
            }
            let mut same_prev = false;
            let mut same_next = false;
            for (i, it2) in segs[iv].its.iter().enumerate() {
                if i != ii && it2.contour == it.contour && it2.ty != it.ty {
                    let d = distance_of_segments(poly, it2.segment, it.segment, forward);
                    if d < d_prev {
                        iprev = i as i32;
                        d_prev = d;
                        same_prev = true;
                    }
                    let d = distance_of_segments(poly, it.segment, it2.segment, forward);
                    if d < d_next {
                        inext = i as i32;
                        d_next = d;
                        same_next = true;
                    }
                }
            }
            let mut cur = segs[iv].its[ii];
            cur.prev = iprev;
            cur.prev_type = if same_prev {
                if iprev < ii as i32 { Link::Down } else { Link::Up }
            } else {
                Link::Horizontal
            };
            cur.next = inext;
            cur.next_type = if same_next {
                if inext < ii as i32 { Link::Down } else { Link::Up }
            } else {
                Link::Horizontal
            };
            let crosses_inner = |a: usize, b: usize| -> bool {
                let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                segs[iv].its[lo + 1..hi].iter().any(Isect::is_inner)
            };
            if same_prev && crosses_inner(ii, iprev as usize) {
                cur.prev_q = Quality::Invalid;
            }
            if same_next && crosses_inner(ii, inext as usize) {
                cur.next_q = Quality::Invalid;
            }
            if same_prev && same_next && ((iprev > ii as i32) == (inext > ii as i32)) {
                cur.prev_q = Quality::Invalid;
                cur.next_q = Quality::Invalid;
            }
            segs[iv].its[ii] = cur;
            if dont_connect {
                let c = &mut segs[iv].its[ii];
                if c.prev_q == Quality::Valid {
                    c.prev_q = Quality::TooLong;
                }
                if c.next_q == Quality::Valid {
                    c.next_q = Quality::TooLong;
                }
            } else if link_max_length > 0.0 {
                if cur.prev_q == Quality::Valid {
                    let len = if same_prev {
                        measure_vertical(pwo, segs, iv, iprev as usize, ii, forward)
                    } else {
                        measure_horizontal(pwo, segs, iv - 1, iprev as usize, ii)
                    };
                    if len > link_max_length {
                        segs[iv].its[ii].prev_q = Quality::TooLong;
                    }
                }
                if cur.next_q == Quality::Valid {
                    let len = if same_next {
                        measure_vertical(pwo, segs, iv, ii, inext as usize, forward)
                    } else {
                        measure_horizontal(pwo, segs, iv, ii, inext as usize)
                    };
                    if len > link_max_length {
                        segs[iv].its[ii].next_q = Quality::TooLong;
                    }
                }
            }
        }
        // Make Invalid symmetric on vertical connections.
        for ii in 0..segs[iv].its.len() {
            let it = segs[iv].its[ii];
            if it.has_left_vertical() && it.prev_q == Quality::Invalid {
                let k = it.left_vertical() as usize;
                segs[iv].its[k].prev_q = Quality::Invalid;
            }
            if it.has_right_vertical() && it.next_q == Quality::Invalid {
                let k = it.right_vertical() as usize;
                segs[iv].its[k].next_q = Quality::Invalid;
            }
        }
    }
}

fn phony(ty: Ty, pos: i64) -> Isect {
    Isect {
        contour: usize::MAX,
        segment: usize::MAX,
        pos_p: pos,
        pos_q: 1,
        ty,
        prev: -1,
        next: -1,
        prev_type: Link::Phony,
        next_type: Link::Phony,
        prev_q: Quality::Invalid,
        next_q: Quality::Invalid,
        ..Isect::default()
    }
}

/// `pinch_contours_insert_phony_outer_intersections`.
fn pinch_contours(segs: &mut [VLine]) {
    for iv in 1..segs.len() {
        if segs[iv].its.is_empty() {
            continue;
        }
        let its = &segs[iv].its;
        let end = its.len() - 1;
        let mut insert_after: Vec<usize> = Vec::new();
        let mut it = 1usize;
        while it < end {
            if its[it].ty == Ty::OuterHigh {
                it += 2;
            } else {
                let hi = it + 1;
                let lo2 = it + 2;
                it += 2;
                if lo2 < its.len() && its[lo2].ty == Ty::InnerLow {
                    let up = its[hi].vertical_up();
                    let dn = its[lo2].vertical_down();
                    if dn + 1 != up {
                        insert_after.push(hi);
                    }
                }
            }
        }
        if insert_after.is_empty() {
            continue;
        }
        let mut map: Vec<i32> = Vec::with_capacity(its.len());
        let mut temp: Vec<Isect> = Vec::with_capacity(its.len() + 2 * insert_after.len());
        let mut i = 0usize;
        for &after in &insert_after {
            while i <= after {
                map.push(temp.len() as i32);
                temp.push(its[i]);
                i += 1;
            }
            let pos = (temp[temp.len() - 1].pos() + its[i].pos()) / 2;
            temp.push(phony(Ty::OuterHigh, pos));
            temp.push(phony(Ty::OuterLow, pos));
        }
        while i < its.len() {
            map.push(temp.len() as i32);
            temp.push(its[i]);
            i += 1;
        }
        segs[iv].its = temp;
        for ip in &mut segs[iv].its {
            if ip.has_left_vertical() {
                ip.prev = map[ip.prev as usize];
            }
            if ip.has_right_vertical() {
                ip.next = map[ip.next as usize];
            }
        }
        for ip in &mut segs[iv - 1].its {
            if ip.has_right_horizontal() && ip.next >= 0 {
                ip.next = map[ip.next as usize];
            }
        }
        if iv + 1 < segs.len() {
            for ip in &mut segs[iv + 1].its {
                if ip.has_left_horizontal() && ip.prev >= 0 {
                    ip.prev = map[ip.prev as usize];
                }
            }
        }
    }
}

/// `traverse_graph_generate_polylines`: the zig-zag.
fn traverse_graph(pwo: &WithOffset, segs: &mut [VLine], consistent: bool, out: &mut Vec<Path>) {
    for vl in segs.iter_mut() {
        for i in 0..vl.its.len().saturating_sub(1) {
            if vl.its[i].ty == Ty::OuterLow && vl.its[i + 1].ty == Ty::OuterHigh {
                vl.its[i].consumed_up = true;
            }
        }
    }
    let mut iv: usize = 0;
    let mut ii: i64 = -1;
    let mut current: Option<usize> = None;
    loop {
        if ii == -1 {
            let mut found = false;
            'search: for (iv2, vl) in segs.iter().enumerate() {
                if vl.its.is_empty() {
                    continue;
                }
                let forward_pass = !consistent || iv2 % 2 == 0;
                let n = vl.its.len();
                for i in 0..n {
                    let idx = if forward_pass { i } else { n - i - 1 };
                    let it = vl.its[idx];
                    if it.is_outer() {
                        let consumed = if it.is_low() { it.consumed_up } else { vl.its[idx - 1].consumed_up };
                        if !consumed {
                            iv = iv2;
                            ii = idx as i64;
                            found = true;
                            break 'search;
                        }
                    }
                }
            }
            if !found {
                break;
            }
            out.push(vec![Point::new(segs[iv].pos, segs[iv].its[ii as usize].pos())]);
            current = Some(out.len() - 1);
        }
        let cur = current.expect("a path is open");
        let mut it = ii as usize;
        let going_up = segs[iv].its[it].is_low();
        let mut try_connect = false;
        {
            let its = &mut segs[iv].its;
            if going_up {
                if its[it].is_inner() {
                    it -= 1;
                }
                loop {
                    its[it].consumed_up = true;
                    it += 1;
                    if its[it].ty == Ty::OuterHigh {
                        break;
                    }
                }
                if its[it - 1].is_inner() {
                    it -= 1;
                    try_connect = true;
                }
            } else {
                if its[it].is_inner() {
                    its[it].consumed_up = true;
                }
                loop {
                    it -= 1;
                    its[it].consumed_up = true;
                    if its[it].ty == Ty::OuterLow {
                        break;
                    }
                }
                if its[it + 1].is_inner() {
                    it += 1;
                    try_connect = true;
                }
            }
        }
        if try_connect {
            let itv = segs[iv].its[it];
            let i_prev = itv.left_horizontal();
            let i_next = itv.right_horizontal();
            let prev_valid = iv > 0 && intersection_on_prev_next_valid(segs, iv, it, Side::Left) && !consistent;
            let next_valid = iv + 1 < segs.len() && intersection_on_prev_next_valid(segs, iv, it, Side::Right);
            let horizontal_valid = prev_valid || next_valid;
            if i_prev != -1 && iv > 0 {
                segs[iv - 1].its[i_prev as usize].consumed_right = true;
            }
            if i_next != -1 {
                segs[iv].its[it].consumed_right = true;
            }
            if horizontal_valid {
                let mut take_next = next_valid;
                if prev_valid && next_valid {
                    let dist_prev = measure_horizontal(pwo, segs, iv - 1, i_prev as usize, it);
                    let dist_next = measure_horizontal(pwo, segs, iv, it, i_next as usize);
                    take_next = dist_next < dist_prev;
                }
                let pos = segs[iv].pos;
                let p = Point::new(pos, segs[iv].its[it].pos());
                let contour = segs[iv].its[it].contour;
                let mut path = std::mem::take(&mut out[cur]);
                path.push(p);
                emit_prev_next(pwo, segs, iv, contour, it, if take_next { i_next } else { i_prev } as usize, &mut path, take_next);
                out[cur] = path;
                if take_next {
                    iv += 1;
                    ii = i_next as i64;
                } else {
                    iv -= 1;
                    ii = i_prev as i64;
                }
                continue;
            }
            let i_vertical = segs[iv].its[it].vertical_outside();
            let quality = if i_vertical == -1
                || segs[iv].its[(i_vertical + if going_up { 0 } else { -1 }) as usize].consumed_up
            {
                Quality::Invalid
            } else {
                segs[iv].its[it].vertical_outside_quality()
            };
            if quality != Quality::Invalid {
                let pos = segs[iv].pos;
                let p = Point::new(pos, segs[iv].its[it].pos());
                let contour = segs[iv].its[it].contour;
                let iv_ = i_vertical as usize;
                let mut path = std::mem::take(&mut out[cur]);
                path.push(p);
                if quality == Quality::Valid {
                    let fwd = if going_up {
                        segs[iv].its[it].has_left_vertical_up()
                    } else {
                        segs[iv].its[it].has_right_vertical_down()
                    };
                    emit_vertical(pwo, segs, iv, contour, it, iv_, &mut path, fwd);
                    out[cur] = path;
                } else {
                    out[cur] = path;
                    out.push(vec![Point::new(pos, segs[iv].its[iv_].pos())]);
                    current = Some(out.len() - 1);
                }
                let its = &mut segs[iv].its;
                if going_up {
                    for x in &mut its[it..iv_] {
                        x.consumed_up = true;
                    }
                } else {
                    for x in &mut its[iv_..it] {
                        x.consumed_up = true;
                    }
                }
                its[it].consumed_right = true;
                let k = if going_up { it + 1 } else { it - 1 };
                its[k].consumed_right = true;
                ii = i_vertical as i64;
                continue;
            }
            it = if going_up { it + 1 } else { it - 1 };
        }
        let cur = current.expect("a path is open");
        let last = Point::new(segs[iv].pos, segs[iv].its[it].pos());
        out[cur].push(last);
        remove_duplicate_points_open(&mut out[cur]);
        let pl = &out[cur];
        if pl.len() <= 1
            || (pl.len() == 2
                && (pl[0].x - pl[1].x).abs() < SCALED_EPSILON
                && (pl[0].y - pl[1].y).abs() < SCALED_EPSILON)
        {
            out.pop();
        }
        ii = -1;
        current = None;
    }
}

fn remove_duplicate_points_open(path: &mut Path) {
    path.dedup();
}

// ---------------------------------------------------------------------------
// Monotonic infill.

#[derive(Clone, Copy, Debug, Default)]
struct Boundary {
    vline: usize,
    low: usize,
    high: usize,
}

#[derive(Clone, Debug, Default)]
struct Region {
    left: Boundary,
    right: Boundary,
    len1: f32,
    len2: f32,
    flips: bool,
    left_neighbors: Vec<usize>,
    right_neighbors: Vec<usize>,
}

impl Region {
    fn length(&self, flipped: bool) -> f32 {
        if flipped { self.len2 } else { self.len1 }
    }
    fn left_point(&self, flipped: bool) -> usize {
        if flipped { self.left.high } else { self.left.low }
    }
    fn right_point(&self, flipped: bool) -> usize {
        if flipped == self.flips { self.right.low } else { self.right.high }
    }
}

fn end_of_vertical_run_raw(its: &[Isect], start: usize) -> usize {
    let mut it = start;
    loop {
        it += 1;
        if its[it].ty == Ty::OuterHigh {
            break;
        }
    }
    if its[it - 1].is_inner() {
        it -= 1;
    }
    it
}

fn end_of_vertical_run(vl: &VLine, start: usize) -> usize {
    let mut end = end_of_vertical_run_raw(&vl.its, start);
    loop {
        let e = vl.its[end];
        let up = e.vertical_up();
        let q = if e.has_left_vertical_up() { e.prev_q } else { e.next_q };
        if up == -1 || q != Quality::Valid {
            break;
        }
        end = end_of_vertical_run_raw(&vl.its, up as usize);
    }
    end
}

fn vertical_run_bottom(vl: &VLine, start: usize) -> usize {
    let its = &vl.its;
    let mut it = start;
    loop {
        while its[it].ty != Ty::InnerLow {
            it -= 1;
        }
        if its[it - 1].ty == Ty::InnerHigh {
            it -= 1;
        } else {
            let down = its[it].vertical_down();
            if down == -1 || its[it].vertical_down_quality() != Quality::Valid {
                break;
            }
            it = down as usize;
        }
    }
    it
}

fn vertical_run_top(vl: &VLine, start: usize) -> usize {
    let its = &vl.its;
    let mut it = start;
    loop {
        while its[it].ty != Ty::InnerHigh {
            it += 1;
        }
        if its[it + 1].ty == Ty::InnerLow {
            it += 1;
        } else {
            let up = its[it].vertical_up();
            if up == -1 || its[it].vertical_up_quality() != Quality::Valid {
                break;
            }
            it = up as usize;
        }
    }
    it
}

fn overlap_bottom(start: usize, end: usize, this: &VLine, other: &VLine, side: Side) -> Option<usize> {
    let its = &this.its;
    let mut found: Option<usize> = None;
    let mut it = start;
    loop {
        if its[it].is_inner() {
            let i = its[it].horizontal(side);
            if i != -1 {
                found = Some(i as usize);
                break;
            }
            if it == end {
                break;
            }
        }
        if its[it].ty != Ty::InnerHigh || its[it + 1].ty == Ty::InnerLow {
            it += 1;
        } else {
            let up = its[it].vertical_up();
            if up == -1 || its[it].vertical_up_quality() != Quality::Valid {
                break;
            }
            it = up as usize;
        }
    }
    found.map(|o| vertical_run_bottom(other, o))
}

fn overlap_top(start: usize, end: usize, this: &VLine, other: &VLine, side: Side) -> Option<usize> {
    let its = &this.its;
    let mut found: Option<usize> = None;
    let mut it = end;
    loop {
        if its[it].is_inner() {
            let i = its[it].horizontal(side);
            if i != -1 {
                found = Some(i as usize);
                break;
            }
            if it == start {
                break;
            }
        }
        if its[it].ty != Ty::InnerLow || its[it - 1].ty == Ty::InnerHigh {
            it -= 1;
        } else {
            let down = its[it].vertical_down();
            if down == -1 || its[it].vertical_down_quality() != Quality::Valid {
                break;
            }
            it = down as usize;
        }
    }
    found.map(|o| vertical_run_top(other, o))
}

type Run = Option<(usize, usize)>;

fn side_overlap(start: usize, end: usize, this: &VLine, other: &VLine, side: Side) -> Run {
    let first = overlap_bottom(start, end, this, other, side)?;
    let second = overlap_top(start, end, this, other, side)?;
    Some((first, second))
}

fn generate_monotonic_regions(segs: &mut [VLine]) -> Vec<Region> {
    let mut regions = Vec::new();
    for iv_seed in 0..segs.len() {
        let mut is_ = 1usize;
        while is_ + 1 < segs[iv_seed].its.len() {
            while is_ < segs[iv_seed].its.len() && segs[iv_seed].its[is_].ty != Ty::InnerLow {
                is_ += 1;
            }
            if is_ == segs[iv_seed].its.len() {
                break;
            }
            let start = is_;
            let end = end_of_vertical_run(&segs[iv_seed], start);
            if !segs[iv_seed].its[start].consumed_up {
                let mut iv = iv_seed;
                let mut left = (start, end);
                let mut region = Region {
                    left: Boundary {
                        vline: iv,
                        low: start,
                        high: end,
                    },
                    ..Region::default()
                };
                region.right = region.left;
                segs[iv_seed].its[start].consumed_up = true;
                let mut num_lines = 1;
                loop {
                    iv += 1;
                    if iv >= segs.len() {
                        break;
                    }
                    let (vl_left, vl_right) = (&segs[iv - 1], &segs[iv]);
                    let Some(right) = side_overlap(left.0, left.1, vl_left, vl_right, Side::Right) else {
                        break;
                    };
                    let right_top_first = vertical_run_top(vl_right, right.0);
                    if right_top_first != right.1 {
                        break;
                    }
                    let right_left = side_overlap(right.0, right.1, vl_right, vl_left, Side::Left);
                    if right_left != Some(left) {
                        break;
                    }
                    region.right = Boundary {
                        vline: iv,
                        low: right.0,
                        high: right.1,
                    };
                    segs[iv].its[right.0].consumed_up = true;
                    num_lines += 1;
                    left = right;
                }
                region.flips = num_lines & 1 != 0;
                regions.push(region);
            }
            is_ = end + 1;
        }
    }
    regions
}

fn region_path_length(region: &Region, dir: bool, pwo: &WithOffset, segs: &[VLine]) -> f32 {
    let mut ii = region.left_point(dir);
    let mut iv = region.left.vline;
    let mut total = 0f32;
    let mut no_perimeter = false;
    let mut last = (0f32, 0f32);
    loop {
        let vl = &segs[iv];
        let its = &vl.its;
        let mut it = ii;
        let going_up = its[it].is_low();
        if no_perimeter {
            let k = if going_up { it - 1 } else { it + 1 };
            let (dx, dy) = (last.0 - vl.pos as f32, last.1 - its[k].pos() as f32);
            total += (dx * dx + dy * dy).sqrt();
        }
        let mut iright = its[it].right_horizontal();
        if going_up {
            loop {
                loop {
                    it += 1;
                    iright = iright.max(its[it].right_horizontal());
                    if its[it].ty == Ty::InnerHigh && its[it + 1].ty == Ty::OuterHigh {
                        break;
                    }
                }
                let inext = its[it].vertical_up();
                if inext == -1 || its[it].vertical_up_quality() != Quality::Valid {
                    break;
                }
                it = inext as usize;
            }
        } else {
            loop {
                loop {
                    it -= 1;
                    let r = its[it].right_horizontal();
                    if r != -1 {
                        iright = r;
                    }
                    if its[it].ty == Ty::InnerLow && its[it - 1].ty == Ty::OuterLow {
                        break;
                    }
                }
                let inext = its[it].vertical_down();
                if inext == -1 || its[it].vertical_down_quality() != Quality::Valid {
                    break;
                }
                it = inext as usize;
            }
        }
        if iv == region.right.vline {
            break;
        }
        let inext = its[it].right_horizontal();
        let vr = &segs[iv + 1];
        let right = if going_up {
            vertical_run_top(vr, iright as usize)
        } else {
            vertical_run_bottom(vr, iright as usize)
        };
        ii = right;
        if inext == right as i32 && its[it].next_q == Quality::Valid {
            total += 0.5 * measure_horizontal(pwo, segs, iv, it, inext as usize) as f32;
            no_perimeter = false;
        } else {
            let k = if going_up { it + 1 } else { it - 1 };
            last = (vl.pos as f32, its[k].pos() as f32);
            no_perimeter = true;
        }
        iv += 1;
    }
    total / nudl_geom::SCALE as f32
}

fn connect_monotonic_regions(regions: &mut [Region], pwo: &WithOffset, segs: &[VLine]) {
    let mut start_map: HashMap<(usize, usize), usize> = HashMap::with_capacity(regions.len());
    let mut end_map: HashMap<(usize, usize), usize> = HashMap::with_capacity(regions.len());
    for (k, r) in regions.iter().enumerate() {
        start_map.insert((r.left.vline, r.left.low), k);
        end_map.insert((r.right.vline, r.right.low), k);
    }
    for k in 0..regions.len() {
        let r = regions[k].clone();
        if r.left.vline > 0 {
            let vl = &segs[r.left.vline];
            let vll = &segs[r.left.vline - 1];
            if let Some((mut lbegin, lend)) = side_overlap(r.left.low, r.left.high, vl, vll, Side::Left) {
                loop {
                    if let Some(&o) = end_map.get(&(r.left.vline - 1, lbegin)) {
                        regions[o].right_neighbors.push(k);
                    }
                    let mut lnext = vertical_run_top(vll, lbegin);
                    if lnext == lend {
                        break;
                    }
                    while vll.its[lnext].ty != Ty::InnerLow {
                        lnext += 1;
                    }
                    lbegin = lnext;
                }
            }
        }
        if r.right.vline + 1 < segs.len() {
            let vl = &segs[r.right.vline];
            let vlr = &segs[r.right.vline + 1];
            if let Some((mut rbegin, rend)) = side_overlap(r.right.low, r.right.high, vl, vlr, Side::Right) {
                while let Some(&o) = start_map.get(&(r.right.vline + 1, rbegin)) {
                    regions[o].left_neighbors.push(k);
                    let mut rnext = vertical_run_top(vlr, rbegin);
                    if rnext == rend {
                        break;
                    }
                    while vlr.its[rnext].ty != Ty::InnerLow {
                        rnext += 1;
                    }
                    rbegin = rnext;
                }
            }
        }
    }
    for r in regions.iter_mut() {
        r.left_neighbors.sort_unstable();
        r.left_neighbors.dedup();
        r.right_neighbors.sort_unstable();
        r.right_neighbors.dedup();
    }
    for k in 0..regions.len() {
        for n in regions[k].left_neighbors.clone() {
            if let Err(pos) = regions[n].right_neighbors.binary_search(&k) {
                regions[n].right_neighbors.insert(pos, k);
            }
        }
        for n in regions[k].right_neighbors.clone() {
            if let Err(pos) = regions[n].left_neighbors.binary_search(&k) {
                regions[n].left_neighbors.insert(pos, k);
            }
        }
    }
    let lengths: Vec<(f32, f32)> = regions
        .iter()
        .map(|r| (region_path_length(r, false, pwo, segs), region_path_length(r, true, pwo, segs)))
        .collect();
    for (r, (l1, l2)) in regions.iter_mut().zip(lengths) {
        if l1 > l2 {
            r.len1 = l1 - l2;
            r.len2 = 0.0;
        } else {
            r.len2 = l2 - l1;
            r.len1 = 0.0;
        }
    }
}

/// `std::mt19937_64`, default seeded, as Bambu's ant colony uses it.
struct Mt64 {
    mt: [u64; 312],
    idx: usize,
}

impl Mt64 {
    fn new() -> Self {
        let mut mt = [0u64; 312];
        mt[0] = 5489;
        for i in 1..312 {
            mt[i] = 6_364_136_223_846_793_005u64
                .wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 62))
                .wrapping_add(i as u64);
        }
        Self { mt, idx: 312 }
    }
    fn next(&mut self) -> u64 {
        const UPPER: u64 = 0xFFFF_FFFF_8000_0000;
        const LOWER: u64 = 0x7FFF_FFFF;
        if self.idx >= 312 {
            for i in 0..312 {
                let x = (self.mt[i] & UPPER) | (self.mt[(i + 1) % 312] & LOWER);
                let mut xa = x >> 1;
                if x & 1 != 0 {
                    xa ^= 0xB502_6F5A_A966_19E9;
                }
                self.mt[i] = self.mt[(i + 156) % 312] ^ xa;
            }
            self.idx = 0;
        }
        let mut x = self.mt[self.idx];
        self.idx += 1;
        x ^= (x >> 29) & 0x5555_5555_5555_5555;
        x ^= (x << 17) & 0x71D6_7FFF_EDA6_0000;
        x ^= (x << 37) & 0xFFF7_EEE0_0000_0000;
        x ^= x >> 43;
        x
    }
    fn unit(&mut self) -> f32 {
        self.next() as f32 / u64::MAX as f32
    }
}

#[derive(Clone, Copy, Debug)]
struct AntPath {
    length: f32,
    visibility: f32,
    pheromone: f32,
}

struct AntMatrix<'a> {
    regions: &'a [Region],
    segs: &'a [VLine],
    paths: HashMap<(usize, bool, usize, bool), AntPath>,
    initial: f32,
}

type AntKey = (usize, bool, usize, bool);

impl AntMatrix<'_> {
    fn get(&mut self, from: usize, ff: bool, to: usize, tf: bool) -> AntKey {
        let key = (from, ff, to, tf);
        if !self.paths.contains_key(&key) {
            let rf = &self.regions[from];
            let rt = &self.regions[to];
            let i_from = rf.right_point(ff);
            let i_to = rt.left_point(tf);
            let vf = &self.segs[rf.right.vline];
            let vt = &self.segs[rt.left.vline];
            // Bambu compares the region's own left and right lines here, so
            // the contour length is never used: always the straight distance.
            let dx = (vt.pos - vf.pos) as f32;
            let dy = (vt.its[i_to].pos() - vf.its[i_from].pos()) as f32;
            let length = (dx * dx + dy * dy).sqrt() / nudl_geom::SCALE as f32;
            self.paths.insert(
                key,
                AntPath {
                    length,
                    visibility: 1.0 / (length + EPSILON as f32),
                    pheromone: self.initial,
                },
            );
        }
        key
    }
    fn at(&mut self, k: AntKey) -> &mut AntPath {
        self.paths.get_mut(&k).expect("ant path")
    }
    fn update_initial(&mut self, v: f32) {
        self.initial = v;
        for p in self.paths.values_mut() {
            p.pheromone = v;
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PathLink {
    region: usize,
    flipped: bool,
    next: Option<AntKey>,
}

/// `chain_monotonic_regions`: Bambu's ant colony search for a short run
/// through the monotonic blocks that keeps every block right of its left
/// neighbours.
fn chain_monotonic_regions(regions: &[Region], segs: &[VLine]) -> Vec<PathLink> {
    let n = regions.len();
    let mut unprocessed_init = vec![1i32; n];
    let mut queue_init: Vec<usize> = Vec::with_capacity(n);
    for (k, r) in regions.iter().enumerate() {
        if r.left_neighbors.is_empty() {
            queue_init.push(k);
        } else {
            unprocessed_init[k] += r.left_neighbors.len() as i32;
        }
    }
    if queue_init.is_empty() {
        // A cycle of dependencies (should not happen): print in order.
        return (0..n).map(|k| PathLink { region: k, flipped: false, next: None }).collect();
    }
    let mut m = AntMatrix {
        regions,
        segs,
        paths: HashMap::new(),
        initial: 0.5,
    };
    let mut rng = Mt64::new();

    // Greedy path for the initial pheromone.
    {
        let mut queue = queue_init.clone();
        let mut unprocessed = unprocessed_init.clone();
        let mut end = (queue.pop().expect("queue"), false);
        unprocessed[end.0] -= 1;
        let mut total = regions[end.0].length(false);
        while !queue.is_empty() || !regions[end.0].right_neighbors.is_empty() {
            let (region, dir) = end;
            let mut best: Option<(usize, bool, f32)> = None;
            for &next in &regions[region].right_neighbors {
                if unprocessed[next] == 2 {
                    for tf in [false, true] {
                        let k = m.get(region, dir, next, tf);
                        let v = m.at(k).visibility;
                        if v > best.map_or(0.0, |b| b.2) {
                            best = Some((next, tf, v));
                        }
                    }
                }
            }
            let from_queue = best.is_none();
            if from_queue {
                for &next in &queue {
                    for tf in [false, true] {
                        let k = m.get(region, dir, next, tf);
                        let v = m.at(k).visibility;
                        if v > best.map_or(0.0, |b| b.2) {
                            best = Some((next, tf, v));
                        }
                    }
                }
            }
            let Some((next_region, next_dir, _)) = best else {
                break;
            };
            for &next in &regions[region].right_neighbors {
                unprocessed[next] -= 1;
                if unprocessed[next] == 1 && next != next_region {
                    queue.push(next);
                }
            }
            if from_queue && let Some(p) = queue.iter().position(|&q| q == next_region) {
                queue.swap_remove(p);
            }
            let k = m.get(end.0, end.1, next_region, next_dir);
            total += regions[next_region].length(next_dir) + m.at(k).length;
            end = (next_region, next_dir);
            unprocessed[next_region] = 0;
        }
        m.update_initial(0.1 / total);
    }

    let num_rounds = 25;
    let num_rounds_no_change_exit = 8;
    let num_ants = n.min(10);
    let evaporation = 0.1f32;
    let diversification = 0.1f32;
    let take_best = 0.9f32;

    let mut best_path: Vec<PathLink> = Vec::new();
    let mut best_len = f32::MAX;
    let mut path: Vec<PathLink> = Vec::with_capacity(n);
    let mut no_change = 0;
    'rounds: for _round in 0..num_rounds {
        if no_change >= num_rounds_no_change_exit {
            break;
        }
        let mut improved = false;
        for _ant in 0..num_ants {
            path.clear();
            let mut queue = queue_init.clone();
            let mut unprocessed = unprocessed_init.clone();
            let first = (rng.next() % queue.len() as u64) as usize;
            let flipped = rng.next() > u64::MAX / 2;
            path.push(PathLink {
                region: queue[first],
                flipped,
                next: None,
            });
            let last = queue.len() - 1;
            queue.swap(first, last);
            queue.pop();
            unprocessed[path[path.len() - 1].region] -= 1;
            loop {
                let back = path[path.len() - 1];
                if queue.is_empty() && regions[back.region].right_neighbors.is_empty() {
                    break;
                }
                let (region, dir) = (back.region, back.flipped);
                let mut cands: Vec<(usize, AntKey, f32, bool)> = Vec::new();
                for &next in &regions[region].right_neighbors {
                    unprocessed[next] -= 1;
                    if unprocessed[next] == 1 {
                        for tf in [false, true] {
                            let k = m.get(region, dir, next, tf);
                            let p = *m.at(k);
                            cands.push((next, k, p.pheromone * p.visibility * p.visibility, tf));
                        }
                    }
                }
                let num_direct = cands.len();
                if num_direct == 0 {
                    for &next in &queue {
                        for tf in [false, true] {
                            let k = m.get(region, dir, next, tf);
                            let p = *m.at(k);
                            cands.push((next, k, p.pheromone * p.visibility * p.visibility, tf));
                        }
                    }
                }
                if cands.is_empty() {
                    break;
                }
                let dice = rng.unit();
                let take = if dice < take_best {
                    let mut b = 0usize;
                    for (i, c) in cands.iter().enumerate() {
                        if c.2 > cands[b].2 {
                            b = i;
                        }
                    }
                    b
                } else {
                    let total: f32 = cands.iter().map(|c| c.2).sum();
                    let mut threshold = rng.next() as f32 * total / u64::MAX as f32;
                    let mut t = cands.len() - 1;
                    for (i, c) in cands.iter().enumerate() {
                        threshold -= c.2;
                        if threshold <= 0.0 {
                            t = i;
                            break;
                        }
                    }
                    t
                };
                let (next_region, key, _, next_dir) = cands[take];
                for c in &cands[..num_direct] {
                    if (queue.is_empty() || c.0 != queue[queue.len() - 1]) && c.0 != next_region {
                        queue.push(c.0);
                    }
                }
                if take >= num_direct && let Some(p) = queue.iter().position(|&q| q == next_region) {
                    queue.swap_remove(p);
                }
                let li = path.len() - 1;
                path[li].next = Some(key);
                path.push(PathLink {
                    region: next_region,
                    flipped: next_dir,
                    next: None,
                });
                unprocessed[next_region] = 0;
                let initial = m.initial;
                let ap = m.at(key);
                ap.pheromone = (1.0 - diversification) * ap.pheromone + diversification * initial;
            }
            let mut len = regions[path[path.len() - 1].region].length(path[path.len() - 1].flipped);
            for w in path.windows(2) {
                let k = m.get(w[0].region, w[0].flipped, w[1].region, w[1].flipped);
                len += regions[w[0].region].length(w[0].flipped) + m.at(k).length;
            }
            if len < best_len {
                best_len = len;
                std::mem::swap(&mut best_path, &mut path);
                if len == 0.0 {
                    break 'rounds;
                }
                improved = true;
            }
        }
        let total_cost = best_len + EPSILON as f32;
        for link in &path {
            if let Some(k) = link.next {
                let ap = m.at(k);
                ap.pheromone = (1.0 - evaporation) * ap.pheromone + evaporation / total_cost;
            }
        }
        if improved {
            no_change = 0;
        } else {
            no_change += 1;
        }
    }
    best_path
}

/// `polylines_from_paths`.
fn polylines_from_paths(path: &[PathLink], regions: &[Region], pwo: &WithOffset, segs: &[VLine], out: &mut Vec<Path>) {
    let mut open: Option<usize> = None;
    let finish = |out: &mut Vec<Path>, open: &mut Option<usize>| {
        let Some(k) = open.take() else { return };
        let pl = &mut out[k];
        pl.dedup();
        let tiny = pl.len() <= 1
            || (pl.len() == 2
                && (pl[0].x - pl[1].x).abs() < SCALED_EPSILON
                && (pl[0].y - pl[1].y).abs() < SCALED_EPSILON);
        if tiny {
            out.pop();
        } else if out.len() >= 2 {
            let n = out.len();
            let first = out[n - 1][0];
            let prev_last = out[n - 2][out[n - 2].len() - 1];
            if (first.x - prev_last.x).abs() < SCALED_EPSILON && (first.y - prev_last.y).abs() < SCALED_EPSILON {
                let pl = out.pop().expect("polyline");
                let prev = out.last_mut().expect("polyline");
                let lp = prev.len() - 1;
                prev[lp] = Point::new((prev[lp].x + pl[0].x) / 2, (prev[lp].y + pl[0].y) / 2);
                prev.extend_from_slice(&pl[1..]);
            }
        }
    };
    for (pi, link) in path.iter().enumerate() {
        let region = &regions[link.region];
        let dir = link.flipped;
        let mut ii = region.left_point(dir);
        let mut iv = region.left.vline;
        if open.is_some() && pi > 0 {
            let prev = path[pi - 1];
            let rp = &regions[prev.region];
            let iv_prev = rp.right.vline;
            let vl_prev = &segs[iv_prev];
            let ii_prev = rp.right_point(prev.flipped);
            let ip = vl_prev.its[ii_prev];
            let mut extended = false;
            if iv_prev + 1 == iv && ip.right_horizontal() == ii as i32 && ip.next_q == Quality::Valid {
                let k = open.expect("open");
                let mut pl = std::mem::take(&mut out[k]);
                emit_prev_next(pwo, segs, iv_prev, ip.contour, ii_prev, ii, &mut pl, true);
                out[k] = pl;
                extended = true;
            }
            if !extended {
                let k2 = if ip.is_low() { ii_prev - 1 } else { ii_prev + 1 };
                let k = open.expect("open");
                let l = out[k].len() - 1;
                out[k][l] = Point::new(vl_prev.pos, vl_prev.its[k2].pos());
                finish(out, &mut open);
            }
        }
        loop {
            let vl = &segs[iv];
            let its = &vl.its;
            let mut it = ii;
            let going_up = its[it].is_low();
            match open {
                None => {
                    let k = if going_up { it - 1 } else { it + 1 };
                    out.push(vec![Point::new(vl.pos, its[k].pos())]);
                    open = Some(out.len() - 1);
                }
                Some(k) => out[k].push(Point::new(vl.pos, its[it].pos())),
            }
            let cur = open.expect("open");
            let mut iright = its[it].right_horizontal();
            if going_up {
                loop {
                    loop {
                        it += 1;
                        iright = iright.max(its[it].right_horizontal());
                        if its[it].ty == Ty::InnerHigh && its[it + 1].ty == Ty::OuterHigh {
                            break;
                        }
                    }
                    out[cur].push(Point::new(vl.pos, its[it].pos()));
                    let inext = its[it].vertical_up();
                    if inext == -1 || its[it].vertical_up_quality() != Quality::Valid {
                        break;
                    }
                    let mut pl = std::mem::take(&mut out[cur]);
                    emit_vertical(pwo, segs, iv, its[it].contour, it, inext as usize, &mut pl, its[it].has_left_vertical_up());
                    out[cur] = pl;
                    it = inext as usize;
                }
            } else {
                loop {
                    loop {
                        it -= 1;
                        let r = its[it].right_horizontal();
                        if r != -1 {
                            iright = r;
                        }
                        if its[it].ty == Ty::InnerLow && its[it - 1].ty == Ty::OuterLow {
                            break;
                        }
                    }
                    out[cur].push(Point::new(vl.pos, its[it].pos()));
                    let inext = its[it].vertical_down();
                    if inext == -1 || its[it].vertical_down_quality() != Quality::Valid {
                        break;
                    }
                    let mut pl = std::mem::take(&mut out[cur]);
                    emit_vertical(pwo, segs, iv, its[it].contour, it, inext as usize, &mut pl, its[it].has_right_vertical_down());
                    out[cur] = pl;
                    it = inext as usize;
                }
            }
            if iv == region.right.vline {
                break;
            }
            let inext = its[it].right_horizontal();
            let vr = &segs[iv + 1];
            let right = if going_up {
                vertical_run_top(vr, iright as usize)
            } else {
                vertical_run_bottom(vr, iright as usize)
            };
            ii = right;
            if inext == right as i32 && its[it].next_q == Quality::Valid {
                let mut pl = std::mem::take(&mut out[cur]);
                emit_prev_next(pwo, segs, iv, its[it].contour, it, inext as usize, &mut pl, true);
                out[cur] = pl;
            } else {
                let k = if going_up { it + 1 } else { it - 1 };
                let l = out[cur].len() - 1;
                out[cur][l] = Point::new(vl.pos, its[k].pos());
                finish(out, &mut open);
            }
            iv += 1;
        }
    }
    if let Some(k) = open {
        let last = path[path.len() - 1];
        let region = &regions[last.region];
        let vl = &segs[region.right.vline];
        let ip_i = region.right_point(last.flipped);
        let k2 = if vl.its[ip_i].is_low() { ip_i - 1 } else { ip_i + 1 };
        let l = out[k].len() - 1;
        out[k][l] = Point::new(vl.pos, vl.its[k2].pos());
        finish(out, &mut open);
    }
}

// ---------------------------------------------------------------------------
// Entry points.

/// What `fill_surface_by_lines` needs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LinesParams {
    /// Bambu's `rotate_vector.first`: the infill angle + 90°, radians.
    pub(crate) angle: f64,
    /// The pattern's reference point (the object's centre), bed units.
    pub(crate) refpt: Point,
    /// Flow spacing, mm (Bambu's `this->spacing`).
    pub(crate) spacing: f64,
    /// `this->overlap`, mm.
    pub(crate) overlap: f64,
    pub(crate) density: f64,
    pub(crate) dont_adjust: bool,
    pub(crate) monotonic: bool,
    pub(crate) dont_connect: bool,
    /// Longest link along the boundary, units (0 = no limit).
    pub(crate) link_max_length: f64,
    /// Zig-zag lines kept in step between layers (Bambu's
    /// `has_consistent_pattern`): the half side of the object's extended
    /// bounding box around `refpt`, units.
    pub(crate) consistent: Option<i64>,
}

/// `FillRectilinear::fill_surface_by_lines` for one region. Returns the
/// line spacing actually used, mm (solid fills even it out over the
/// region), or `None` when the region could not be filled.
pub(crate) fn fill_by_lines(expolygon: &ExPolygon, p: &LinesParams, out: &mut Vec<Path>) -> Option<f64> {
    const INFILL_OVERLAP_OVER_SPACING: f64 = 0.45;
    let first_new = out.len();
    let mut spacing = p.spacing;
    let mut line_spacing = (spacing * nudl_geom::SCALE / p.density) as i64;
    if line_spacing <= 0 {
        return None;
    }
    let pwo = WithOffset::new(
        expolygon,
        -p.angle,
        (p.overlap - (0.5 - INFILL_OVERLAP_OVER_SPACING) * spacing) * nudl_geom::SCALE,
        (p.overlap - 0.5 * spacing) * nudl_geom::SCALE,
    );
    if pwo.inner.is_empty() {
        return Some(spacing);
    }
    let full = p.density > 0.9999;
    let (src_lo, src_hi) = pwo.bbox_src();
    let (mut lo, mut hi) = match p.consistent {
        Some(half) => {
            let (sin, cos) = (-p.angle).sin_cos();
            let c = rotate_point(p.refpt, cos, sin);
            (Point::new(c.x - half, c.y - half), Point::new(c.x + half, c.y + half))
        }
        None => (src_lo, src_hi),
    };
    if full && !p.dont_adjust {
        line_spacing = adjust_solid_spacing(src_hi.x - src_lo.x, line_spacing);
        spacing = line_spacing as f64 / nudl_geom::SCALE;
    } else {
        let (sin, cos) = (-p.angle).sin_cos();
        let refpt = rotate_point(p.refpt, cos, sin);
        let a = align_to_grid(lo, line_spacing, refpt);
        lo = Point::new(lo.x.min(a.x), lo.y.min(a.y));
        hi = Point::new(hi.x.max(a.x), hi.y.max(a.y));
    }
    let n_vlines = ((hi.x - lo.x + line_spacing - 1) / line_spacing).max(0) as usize;
    let mut x0 = lo.x;
    if full {
        x0 += (line_spacing + SCALED_EPSILON) / 2;
    }
    let mut segs = slice_region(&pwo, n_vlines, x0, line_spacing)?;
    connect_by_contours(&pwo, &mut segs, p.dont_connect, p.link_max_length);
    if p.monotonic {
        pinch_contours(&mut segs);
        let mut regions = generate_monotonic_regions(&mut segs);
        connect_monotonic_regions(&mut regions, &pwo, &segs);
        if !regions.is_empty() {
            let path = chain_monotonic_regions(&regions, &segs);
            if !path.is_empty() {
                polylines_from_paths(&path, &regions, &pwo, &segs, out);
            }
        }
    } else {
        traverse_graph(&pwo, &mut segs, p.consistent.is_some(), out);
    }
    for pl in &mut out[first_new..] {
        rotate_path(pl, p.angle);
        pl.dedup();
    }
    out.retain(|pl| pl.len() >= 2);
    Some(spacing)
}

/// `Fill::_adjust_solid_spacing`: spreads solid lines evenly over `width`,
/// widening them by at most 20 %.
fn adjust_solid_spacing(width: i64, distance: i64) -> i64 {
    let n = ((width as f64 - EPSILON) / distance as f64) as i64;
    let mut new = if n == 0 { distance } else { ((width as f64 - EPSILON) / n as f64) as i64 };
    let factor = new as f64 / distance as f64;
    if factor > 1.2 {
        new = (distance as f64 * 1.2 + 0.5).floor() as i64;
    }
    new
}

fn align_coord(c: i64, spacing: i64, base: i64) -> i64 {
    let c = c - base;
    let a = if c < 0 { ((c - spacing + 1) / spacing) * spacing } else { (c / spacing) * spacing };
    base + a
}

fn align_to_grid(p: Point, spacing: i64, base: Point) -> Point {
    Point::new(align_coord(p.x, spacing, base.x), align_coord(p.y, spacing, base.y))
}

/// `sample_grid_pattern(const ExPolygon&, ...)`: the points of a grid of
/// `spacing` inside `expolygon`, on vertical lines from `x_min` (the
/// lightning infill's overhang box) and rows on multiples of `spacing`.
pub(crate) fn sample_grid_pattern(expolygon: &ExPolygon, spacing: i64, x_min: i64, x_max: i64) -> Vec<Point> {
    let pwo = WithOffset::new(expolygon, 0.0, 0.0, 0.0);
    let n = ((x_max - x_min + spacing - 1) / spacing).max(0) as usize;
    // Bambu throws when the intersections do not pair up.
    let Some(segs) = slice_region(&pwo, n, x_min, spacing) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for sil in &segs {
        for [lo, hi] in sil.its.as_chunks::<2>().0 {
            let (a, b) = (lo.pos(), hi.pos());
            let mut y = a - (a % spacing) - spacing;
            while y < b {
                if y > a {
                    out.push(Point::new(sil.pos, y));
                }
                y += spacing;
            }
        }
    }
    out
}

/// One line set of `fill_surface_by_multilines`: an angle (radians, added
/// to the infill direction) and a shift across the lines, mm.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sweep {
    pub(crate) angle: f64,
    pub(crate) shift: f64,
}

/// `fill_surface_by_multilines` up to (not including) the connection: the
/// straight lines of every sweep, clipped to the region pulled in by half a
/// line. Returns the lines and the boundary they end on (bed units).
#[allow(clippy::too_many_arguments)]
pub(crate) fn multilines(
    expolygon: &ExPolygon,
    base_angle: f64,
    refpt: Point,
    spacing: f64,
    overlap: f64,
    density: f64,
    multiline: usize,
    sweeps: &[Sweep],
) -> (Vec<Path>, Paths) {
    let density = density / sweeps.len() as f64;
    let base = WithOffset::new(expolygon, 0.0, (overlap - 0.5 * spacing) * nudl_geom::SCALE, 0.0);
    if base.outer.is_empty() {
        return (Vec::new(), Paths::new());
    }
    let multiline = multiline.max(1);
    let line_width = (spacing * nudl_geom::SCALE) as i64;
    let line_spacing = (spacing * nudl_geom::SCALE * multiline as f64 / density) as i64;
    if line_spacing <= 0 {
        return (Vec::new(), Paths::new());
    }
    let mut lines: Vec<Path> = Vec::new();
    for sweep in sweeps {
        let angle = base_angle + sweep.angle;
        for i in 0..multiline {
            let group_offset = i as f64 * line_spacing as f64;
            let internal_offset = (i as f64 - (multiline as f64 - 1.0) / 2.0) * line_width as f64;
            let total = group_offset + internal_offset;
            let shift = ((sweep.shift + total / nudl_geom::SCALE) * nudl_geom::SCALE) as i64;
            let pwo = base.rotated(-angle);
            let (sin, cos) = (-angle).sin_cos();
            let r = rotate_point(refpt, cos, sin);
            make_fill_lines(&pwo, r, angle, line_width + SCALED_EPSILON, line_spacing, shift, &mut lines);
        }
    }
    (lines, base.outer)
}

/// `make_fill_lines`.
fn make_fill_lines(pwo: &WithOffset, mut refpt: Point, angle: f64, x_margin: i64, line_spacing: i64, shift: i64, out: &mut Vec<Path>) {
    let (mut lo, mut hi) = pwo.bbox_src();
    let x_min = lo.x + x_margin;
    let x_max = hi.x - x_margin;
    let s = shift % line_spacing;
    refpt.x -= if s >= 0 { s } else { line_spacing + s };
    let a = align_to_grid(lo, line_spacing, refpt);
    lo = Point::new(lo.x.min(a.x), lo.y.min(a.y));
    hi = Point::new(hi.x.max(a.x), hi.y.max(a.y));
    let n = ((hi.x - lo.x + line_spacing - 1) / line_spacing).max(0) as usize;
    let Some(segs) = slice_region(pwo, n, lo.x, line_spacing) else {
        return;
    };
    let (sin, cos) = angle.sin_cos();
    for vl in &segs {
        if vl.pos < x_min {
            continue;
        }
        if vl.pos > x_max {
            break;
        }
        let mut i = 0usize;
        while i < vl.its.len() {
            let low = vl.its[i];
            i += 1;
            if low.ty != Ty::OuterLow {
                continue;
            }
            if i < vl.its.len() && vl.its[i].ty == Ty::OuterHigh {
                let a = Point::new(vl.pos, low.pos());
                let b = Point::new(vl.pos, vl.its[i].pos());
                out.push(vec![rotate_point(a, cos, sin), rotate_point(b, cos, sin)]);
                i += 1;
            }
        }
    }
}

/// What `FillSupportBase::fill_surface` reads from its `Fill` and
/// `FillParams`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SupportBaseParams {
    /// Bambu's `rotate_vector.first` (`_infill_direction`, a float): the
    /// filler's angle + 90°; `FillSupportBase::_layer_angle` is 0, so the
    /// layer id never turns it.
    pub(crate) angle: f32,
    /// `rotate_vector.second`: the filler's bounding box centre, or the
    /// region contour's when the filler has none.
    pub(crate) refpt: Point,
    /// `this->spacing`, mm.
    pub(crate) spacing: f64,
    /// `this->overlap`, mm.
    pub(crate) overlap: f64,
    /// `FillParams::density` (a float).
    pub(crate) density: f32,
}

/// `FillSupportBase::fill_surface` (FillRectilinear.cpp:3175-3197): the
/// region offset by `overlap - spacing / 2`, cut by vertical lines
/// `spacing / density` apart (`make_fill_lines`) and the lines joined by
/// `Fill::connect_base_support`, all in the rotated frame, then turned back.
pub(crate) fn fill_support_base(expolygon: &ExPolygon, p: &SupportBaseParams) -> Vec<Path> {
    let mut polylines_out = Vec::new();
    // `ExPolygonWithOffset(surface->expolygon, - rotate_vector.first,
    // float(scale_(overlap - 0.5 * spacing)))`: the float offset becomes the
    // `coord_t aoffset1` argument, truncated.
    let offset1 = (((p.overlap - 0.5 * p.spacing) / 0.000_001) as f32) as i64;
    let pwo = WithOffset::new(expolygon, f64::from(-p.angle), offset1 as f64, 0.0);
    if pwo.n_contours() > 0 {
        let mut fill_lines = Vec::new();
        let line_spacing = ((p.spacing / 0.000_001) / f64::from(p.density)) as i64;
        if line_spacing <= 0 {
            return polylines_out;
        }
        // Create infill lines, keep them vertical.
        let (sin, cos) = f64::from(-p.angle).sin_cos();
        let refpt = rotate_point(p.refpt, cos, sin);
        make_fill_lines(&pwo, refpt, 0.0, 0, line_spacing, 0, &mut fill_lines);
        // Both the poly_with_offset and polylines_out are rotated, so the infill lines are strictly vertical.
        polylines_out = crate::infill::infill_connect::connect_base_support(fill_lines, &pwo.outer, p.spacing, f64::from(p.density));
        // Rotate back by rotate_vector.first. Bambu's unqualified
        // `cos(rotate_vector.first)` / `sin(...)` take the float overloads
        // (MSVC's math.h declares them globally): float precision, then
        // widened to double.
        let (sin_f, cos_f) = p.angle.sin_cos();
        let (sin_a, cos_a) = (f64::from(sin_f), f64::from(cos_f));
        for pl in &mut polylines_out {
            for pt in pl.iter_mut() {
                *pt = rotate_point(*pt, cos_a, sin_a);
            }
        }
    }
    polylines_out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn square(s: f64) -> ExPolygon {
        ExPolygon {
            contour: vec![point_mm(0.0, 0.0), point_mm(s, 0.0), point_mm(s, s), point_mm(0.0, s)],
            holes: Vec::new(),
        }
    }

    fn params(monotonic: bool) -> LinesParams {
        LinesParams {
            angle: std::f64::consts::FRAC_PI_2,
            refpt: Point::new(0, 0),
            spacing: 0.4,
            overlap: 0.0,
            density: 1.0,
            dont_adjust: false,
            monotonic,
            dont_connect: false,
            link_max_length: 0.0,
            consistent: None,
        }
    }

    #[test]
    fn zig_zag_fills_a_square_in_one_path() {
        let mut out = Vec::new();
        fill_by_lines(&square(10.0), &params(false), &mut out).expect("filled");
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].len() > 40);
    }

    #[test]
    fn monotonic_fills_a_square_with_a_hole_in_order() {
        let mut ex = square(20.0);
        ex.holes.push(vec![point_mm(8.0, 8.0), point_mm(8.0, 12.0), point_mm(12.0, 12.0), point_mm(12.0, 8.0)]);
        let mut out = Vec::new();
        fill_by_lines(&ex, &params(true), &mut out).expect("filled");
        assert!(!out.is_empty() && out.len() <= 4, "{}", out.len());
    }

    #[test]
    fn monotonic_without_links_gives_one_line_per_column() {
        let mut out = Vec::new();
        let mut p = params(true);
        p.dont_connect = true;
        p.dont_adjust = true;
        fill_by_lines(&square(4.0), &p, &mut out).expect("filled");
        assert!((9..=11).contains(&out.len()), "{}", out.len());
    }

    #[test]
    fn multilines_grid_gives_both_directions() {
        let sweeps = [Sweep { angle: 0.0, shift: 0.0 }, Sweep { angle: std::f64::consts::FRAC_PI_2, shift: 0.0 }];
        let (lines, boundary) = multilines(&square(20.0), 0.0, Point::new(0, 0), 0.45, 0.0, 0.2, 1, &sweeps);
        assert!(!boundary.is_empty());
        assert!(lines.len() >= 8, "{}", lines.len());
    }
}
