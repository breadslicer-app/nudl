//! Painted regions of the layers: a port of Bambu Studio's
//! `MultiMaterialSegmentation.cpp` (02.07.01.62), the part that fuzzy skin
//! painting runs (`fuzzy_skin_segmentation_by_painting`). Colour painting
//! (#011) runs the same machinery with more colours.
//!
//! Each painted triangle is cut at every layer's height; the cut lines that
//! lie along a layer's outline (`PaintedLineVisitor`, through an
//! `EdgeGrid`) colour those stretches of the outline. The coloured outline
//! is split into areas through its Voronoi diagram (`MMU_Graph`), and the
//! painted areas are cut down to a band one outer wall wide
//! (`cut_segmented_layers`).
//!
//! Bambu sorts with `std::sort`; equal keys keep their input order here.

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, Paths, Point};
use nudl_paint::Vec3;
use rayon::prelude::*;

use crate::fill::lightning::BBox;
use crate::fill::lightning::edge_grid::Grid;
use crate::perimeters::arachne::geom::P;
use crate::perimeters::arachne::voronoi::{self, Category, Diagram, NONE};

/// libslic3r's `EPSILON` (mm) and `SCALED_EPSILON` (units).
const EPSILON: f64 = 1e-4;
const SCALED_EPSILON: i64 = 100;

/// `scale_(mm)`.
fn scale(mm: f64) -> f64 {
    mm * nudl_geom::SCALE
}

/// libslic3r's `Point(double, double)` (`lrint`).
fn lrint_point(x: f64, y: f64) -> Point {
    Point::new(x.round_ties_even() as i64, y.round_ties_even() as i64)
}

/// `mk_point(const Vec2d&)`: rounded.
fn round_point(v: V2) -> Point {
    Point::new(v.x.round() as i64, v.y.round() as i64)
}

/// `Vec2d`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct V2 {
    x: f64,
    y: f64,
}

impl V2 {
    fn of(p: Point) -> Self {
        Self { x: p.x as f64, y: p.y as f64 }
    }
    fn sub(self, o: Self) -> Self {
        Self { x: self.x - o.x, y: self.y - o.y }
    }
    fn dot(self, o: Self) -> f64 {
        self.x * o.x + self.y * o.y
    }
    fn cross(self, o: Self) -> f64 {
        self.x * o.y - self.y * o.x
    }
    fn sq(self) -> f64 {
        self.dot(self)
    }
    fn norm(self) -> f64 {
        self.sq().sqrt()
    }
    fn normalized(self) -> Self {
        let n = self.norm();
        if n > 0.0 { Self { x: self.x / n, y: self.y / n } } else { self }
    }
}

fn sub(a: Point, b: Point) -> V2 {
    V2 { x: (a.x - b.x) as f64, y: (a.y - b.y) as f64 }
}

/// libslic3r's `Line` (integer end points).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Line {
    a: Point,
    b: Point,
}

impl Line {
    fn new(a: Point, b: Point) -> Self {
        Self { a, b }
    }
    fn vector(&self) -> V2 {
        sub(self.b, self.a)
    }
    fn length(&self) -> f64 {
        self.vector().norm()
    }
    fn reverse(&mut self) {
        std::mem::swap(&mut self.a, &mut self.b);
    }
    /// `line_alg::distance_to_squared`.
    fn distance_to_squared(&self, p: Point) -> f64 {
        let v = self.vector();
        let va = sub(p, self.a);
        let l2 = v.sq();
        if l2 == 0.0 {
            return va.sq();
        }
        let t = va.dot(v) / l2;
        if t <= 0.0 {
            va.sq()
        } else if t >= 1.0 {
            sub(p, self.b).sq()
        } else {
            V2 { x: t * v.x - va.x, y: t * v.y - va.y }.sq()
        }
    }
    /// `line_alg::intersection` (the point truncated).
    fn intersection(&self, other: &Line) -> Option<Point> {
        let v1 = self.vector();
        let v2 = other.vector();
        let denom = v1.cross(v2);
        if denom.abs() < EPSILON {
            return None;
        }
        let v12 = sub(self.a, other.a);
        let t1 = v2.cross(v12) / denom;
        let t2 = v1.cross(v12) / denom;
        if (0.0..=1.0).contains(&t1) && (0.0..=1.0).contains(&t2) {
            Some(Point::new((self.a.x as f64 + t1 * v1.x) as i64, (self.a.y as f64 + t1 * v1.y) as i64))
        } else {
            None
        }
    }
    /// `Line::extend`.
    fn extend(&mut self, offset: f64) {
        let n = self.vector().normalized();
        let (dx, dy) = ((offset * n.x) as i64, (offset * n.y) as i64);
        self.a = Point::new(self.a.x - dx, self.a.y - dy);
        self.b = Point::new(self.b.x + dx, self.b.y + dy);
    }
}

/// `is_equal` / `is_less` on floats (`eps` 1e-3).
fn is_equal(l: f32, r: f32) -> bool {
    (l - r).abs() <= 1e-3
}
fn is_less(l: f32, r: f32) -> bool {
    l + 1e-3 < r
}

/// `ColoredLine`.
#[derive(Clone, Copy, Debug)]
struct ColoredLine {
    line: Line,
    color: i32,
    poly_idx: i32,
    local_line_idx: i32,
}

impl ColoredLine {
    fn new(line: Line, color: i32) -> Self {
        Self { line, color, poly_idx: -1, local_line_idx: -1 }
    }
}

type ColoredLines = Vec<ColoredLine>;

/// `PaintedLine`.
#[derive(Clone, Copy, Debug)]
struct PaintedLine {
    contour_idx: usize,
    line_idx: usize,
    projected_line: Line,
    color: i32,
}

/// The painted fuzzy skin of each layer (Bambu's
/// `fuzzy_skin_segmentation_by_painting`, colour 1): `slices` are the
/// layers' outlines, `slice_z` their slicing heights (mm), `facets` the
/// painted triangles in the same frame (mm), `max_width` the widest outer
/// wall line (mm). Empty layers where nothing is painted.
pub(crate) fn fuzzy_skin_segmentation(
    slices: &[ExPolygons],
    slice_z: &[f64],
    facets: &[[Vec3; 3]],
    max_width: f64,
) -> Vec<ExPolygons> {
    segmentation_with(slices, slice_z, facets, max_width, voronoi::construct)
}

/// Builds a Voronoi diagram of segments (`voronoi::construct`; tests pass
/// one that fails).
type Construct = fn(&[(P, P)]) -> Option<Diagram>;

fn segmentation_with(
    slices: &[ExPolygons],
    slice_z: &[f64],
    facets: &[[Vec3; 3]],
    max_width: f64,
    construct: Construct,
) -> Vec<ExPolygons> {
    let n = slices.len();
    if n == 0 || facets.is_empty() {
        return vec![ExPolygons::new(); n];
    }
    let input: Vec<ExPolygons> = slices.par_iter().map(prepare_input).collect();
    let layer_bboxes: Vec<BBox> = (0..n)
        .map(|i| {
            let mut b = bbox_of(&slices[i]);
            b.merge(bbox_of(&input[i]));
            b
        })
        .collect();
    let grids: Vec<Grid> = (0..n)
        .into_par_iter()
        .map(|i| {
            let mut bbox = layer_bboxes[i];
            // Bambu's: the layer below only from the third layer on.
            if i > 1 {
                bbox.merge(layer_bboxes[i - 1]);
            }
            if i + 1 < n {
                bbox.merge(layer_bboxes[i + 1]);
            }
            // `BoundingBox::offset`: whether defined or not.
            let d = 30 * SCALED_EPSILON;
            bbox.min = Point::new(bbox.min.x - d, bbox.min.y - d);
            bbox.max = Point::new(bbox.max.x + d, bbox.max.y + d);
            let mut grid = Grid::new(bbox);
            grid.create(&input[i].iter().flat_map(ExPolygon::to_paths).collect(), scale(10.0) as i64);
            grid
        })
        .collect();

    // Projection of the painted triangles, in triangle order.
    let projected: Vec<Vec<(usize, PaintedLine)>> =
        facets.par_iter().map(|f| project_facet(f, slice_z, &input, &grids)).collect();
    let mut painted_lines: Vec<Vec<PaintedLine>> = vec![Vec::new(); n];
    for lines in projected {
        for (i, l) in lines {
            painted_lines[i].push(l);
        }
    }

    let cut_width = f64::from(scale(f64::from(max_width as f32)) as f32);
    painted_lines
        .into_par_iter()
        .enumerate()
        .map(|(i, lines)| {
            if lines.is_empty() {
                return ExPolygons::new();
            }
            let contours = grids[i].contours();
            let post = post_process_painted_lines(contours, lines);
            let color_poly = colorize_contours(contours, &post);
            let painted = if has_layer_only_one_color(&color_poly) {
                if color_poly[0][0].color == 1 { input[i].clone() } else { ExPolygons::new() }
            } else {
                // Boost's diagram never fails in Bambu; nudl's can: the layer
                // is left unpainted (a deviation, #58).
                let Some(mut graph) = build_graph(&color_poly, construct) else {
                    eprintln!("[nudl] fuzzy skin painting: no Voronoi diagram on layer {i}, left unpainted");
                    return ExPolygons::new();
                };
                remove_multiple_edges_in_vertices(&mut graph, &color_poly);
                graph.remove_nodes_with_one_arc();
                extract_colored_segments(&graph, 1).swap_remove(1)
            };
            // `cut_segmented_layers` (no interlocking depth).
            if painted.is_empty() || cut_width <= 0.0 {
                return painted;
            }
            let inner = nudl_geom::offset_ex(&input[i], -cut_width, Join::Miter);
            nudl_geom::difference_ex(&nudl_geom::to_paths(&painted), &nudl_geom::to_paths(&inner))
        })
        .collect()
}

/// The layer's outlines merged, small parts and holes gone, simplified (the
/// slices preparation of `fuzzy_skin_segmentation_by_painting`).
fn prepare_input(slices: &ExPolygons) -> ExPolygons {
    let d = 10.0 * SCALED_EPSILON as f64;
    let mut ex = nudl_geom::offset_ex(slices, d, Join::Miter);
    remove_small_and_small_holes(&mut ex, scale(0.1) * scale(0.1));
    let shrunk = nudl_geom::offset_ex(&ex, -d, Join::Miter);
    let simplified = crate::support::expolygons_simplify(&shrunk, 5.0 * SCALED_EPSILON as f64);
    crate::support::remove_duplicates_ex(simplified, scale(0.01) as i64, std::f64::consts::PI / 6.0)
}

/// `remove_small_and_small_holes`.
fn remove_small_and_small_holes(ex: &mut ExPolygons, min_area: f64) {
    ex.retain(|e| e.area().abs() >= min_area);
    for e in ex.iter_mut() {
        e.holes.retain(|h| nudl_geom::area(h).abs() >= min_area);
    }
}

fn bbox_of(ex: &ExPolygons) -> BBox {
    let mut b = BBox::UNDEFINED;
    for e in ex {
        for &p in &e.contour {
            b.merge_point(p);
        }
    }
    b
}

/// `BoundingBox::contains` (inclusive).
fn bbox_contains(b: &BBox, p: Point) -> bool {
    p.x >= b.min.x && p.x <= b.max.x && p.y >= b.min.y && p.y <= b.max.y
}

/// `Line::clip_with_bbox` (`liang_barsky_line_clipping`, truncated).
fn clip_with_bbox(line: &mut Line, b: &BBox) -> bool {
    let x0 = V2::of(line.a);
    let v = line.vector();
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    let mut clip_side = |p: f64, q: f64| -> bool {
        if p == 0.0 {
            return q >= 0.0;
        }
        let r = q / p;
        if p < 0.0 {
            if r > t1 {
                return false;
            }
            if r > t0 {
                t0 = r;
            }
        } else {
            if r < t0 {
                return false;
            }
            if r < t1 {
                t1 = r;
            }
        }
        true
    };
    let ok = clip_side(-v.x, -(b.min.x as f64) + x0.x)
        && clip_side(v.x, b.max.x as f64 - x0.x)
        && clip_side(-v.y, -(b.min.y as f64) + x0.y)
        && clip_side(v.y, b.max.y as f64 - x0.y);
    if ok {
        line.b = Point::new((x0.x + t1 * v.x) as i64, (x0.y + t1 * v.y) as i64);
        line.a = Point::new((x0.x + t0 * v.x) as i64, (x0.y + t0 * v.y) as i64);
    }
    ok
}

/// The lines along the layers' outlines that one painted triangle colours:
/// its cut at each layer it crosses, seen by `PaintedLineVisitor`.
fn project_facet(f: &[Vec3; 3], slice_z: &[f64], input: &[ExPolygons], grids: &[Grid]) -> Vec<(usize, PaintedLine)> {
    let mut out = Vec::new();
    let mut facet = *f;
    let min_z = facet.iter().map(|p| p[2]).fold(f32::MAX, f32::min);
    let max_z = facet.iter().map(|p| p[2]).fold(f32::MIN, f32::max);
    if is_equal(min_z, max_z) {
        return out;
    }
    facet.sort_by(|a, b| a[2].total_cmp(&b[2]));
    // The lowest slice not below the triangle, the highest not above it.
    let lo = f64::from((f64::from(min_z) - EPSILON) as f32);
    let hi = f64::from((f64::from(max_z) + EPSILON) as f32);
    let first = slice_z.partition_point(|&z| z <= lo);
    let last = slice_z.partition_point(|&z| z <= hi);
    let [f0, f1, f2] = facet;
    let lerp = |a: Vec3, b: Vec3, t: f32| -> Vec3 {
        [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]), a[2] + t * (b[2] - a[2])]
    };
    for (i, &z) in slice_z.iter().enumerate().take(last).skip(first) {
        let zf = z as f32;
        if input[i].is_empty() || is_less(zf, f0[2]) || is_less(f2[2], zf) {
            continue;
        }
        let t = (zf - f0[2]) / (f2[2] - f0[2]);
        let start = lerp(f0, f2, t);
        let end = if (is_equal(f0[2], f1[2]) && is_equal(f1[2], zf)) || (is_equal(f1[2], f2[2]) && is_equal(f1[2], zf))
        {
            f1
        } else if f64::from(f1[2]) > z {
            lerp(f0, f1, (zf - f0[2]) / (f1[2] - f0[2]))
        } else {
            lerp(f1, f2, (zf - f1[2]) / (f2[2] - f1[2]))
        };
        let mut line = Line::new(
            lrint_point(scale(f64::from(start[0])), scale(f64::from(start[1]))),
            lrint_point(scale(f64::from(end[0])), scale(f64::from(end[1]))),
        );
        let grid = &grids[i];
        let bbox = grid.bbox();
        if !bbox_contains(&bbox, line.a) || !bbox_contains(&bbox, line.b) {
            let (lmin, lmax) = (
                Point::new(line.a.x.min(line.b.x), line.a.y.min(line.b.y)),
                Point::new(line.a.x.max(line.b.x), line.a.y.max(line.b.y)),
            );
            let overlap = bbox.max.x >= lmin.x && bbox.min.x <= lmax.x && bbox.max.y >= lmin.y && bbox.min.y <= lmax.y;
            if !overlap || !clip_with_bbox(&mut line, &bbox) {
                continue;
            }
        }
        visit_painted_line(grid, line, 1, |l| out.push((i, l)));
    }
    out
}

/// `PaintedLineVisitor` over the cells `line_to_test` crosses: each outline
/// segment nearly parallel to it (under 30°) and within `50 *
/// SCALED_EPSILON` gets the line projected onto it.
fn visit_painted_line(grid: &Grid, line_to_test: Line, color: i32, mut push: impl FnMut(PaintedLine)) {
    let cos_threshold2 = (std::f64::consts::PI * 30.0 / 180.0).cos().powi(2);
    let append_threshold = 50.0 * SCALED_EPSILON as f64;
    let append_threshold2 = append_threshold * append_threshold;
    let v1 = line_to_test.vector();
    let v1_sqr_norm = v1.sq();
    let heuristic_thr_part = line_to_test.length() + append_threshold;
    let mut seen: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
    grid.visit_cells_intersecting_line_eps(line_to_test.a, line_to_test.b, |iy, ix| {
        for &cs in grid.cell_data(iy, ix) {
            let (a, b) = grid.segment(cs);
            let grid_line = Line::new(a, b);
            let v2 = grid_line.vector();
            let heuristic_thr_sqr = (heuristic_thr_part + grid_line.length()).powi(2);
            if sub(grid_line.a, line_to_test.a).sq() > heuristic_thr_sqr
                || sub(grid_line.b, line_to_test.a).sq() > heuristic_thr_sqr
                || sub(grid_line.a, line_to_test.b).sq() > heuristic_thr_sqr
                || sub(grid_line.b, line_to_test.b).sq() > heuristic_thr_sqr
            {
                continue;
            }
            if v1.dot(v2).powi(2) > cos_threshold2 * v1_sqr_norm * v2.sq()
                && !seen.contains(&cs)
                && (grid_line.distance_to_squared(line_to_test.a) < append_threshold2
                    || grid_line.distance_to_squared(line_to_test.b) < append_threshold2
                    || line_to_test.distance_to_squared(grid_line.a) < append_threshold2
                    || line_to_test.distance_to_squared(grid_line.b) < append_threshold2)
            {
                // Bambu ignores a failed projection and keeps a default line.
                let mut projected = project_line_on_line(&grid_line, &line_to_test)
                    .unwrap_or(Line::new(Point::new(0, 0), Point::new(0, 0)));
                if sub(projected.a, grid_line.a).sq() > sub(projected.b, grid_line.a).sq() {
                    projected.reverse();
                }
                seen.insert(cs);
                push(PaintedLine {
                    contour_idx: cs.0 as usize,
                    line_idx: cs.1 as usize,
                    projected_line: projected,
                    color,
                });
            }
        }
        true
    });
}

/// `project_line_on_line` (truncated).
fn project_line_on_line(projection_l: &Line, projected_l: &Line) -> Option<Line> {
    let v1 = projection_l.vector();
    let va = sub(projected_l.a, projection_l.a);
    let vb = sub(projected_l.b, projection_l.a);
    let l2 = v1.sq();
    if l2 == 0.0 {
        return None;
    }
    let t1 = (va.dot(v1) / l2).clamp(0.0, 1.0);
    let t2 = (vb.dot(v1) / l2).clamp(0.0, 1.0);
    let at = |t: f64| Point::new(projection_l.a.x + (t * v1.x) as i64, projection_l.a.y + (t * v1.y) as i64);
    Some(Line::new(at(t1), at(t2)))
}

fn contour_segment(contours: &[Path], c: usize, i: usize) -> Line {
    let poly = &contours[c];
    Line::new(poly[i], poly[(i + 1) % poly.len()])
}

/// `filter_painted_lines`: the painted lines of one outline segment, merged
/// where they touch.
fn filter_painted_lines(line_to_process: &Line, painted: &[PaintedLine]) -> Vec<PaintedLine> {
    let filter_eps_value = scale(f64::from(0.1f32)) as i32 as f64;
    let mut filtered = vec![painted[0]];
    for curr in &painted[1..] {
        if filtered.last().is_some_and(|p| p.projected_line.b == line_to_process.b) {
            break;
        }
        let prev = filtered.last_mut().expect("not empty");
        let prev_length = prev.projected_line.length();
        let curr_dist_start = sub(curr.projected_line.a, prev.projected_line.a).norm();
        let dist_between_lines = curr_dist_start - prev_length;
        if dist_between_lines >= 0.0 {
            if prev.color == curr.color && dist_between_lines <= filter_eps_value {
                prev.projected_line.b = curr.projected_line.b;
            } else {
                filtered.push(*curr);
            }
        } else {
            let curr_dist_end = sub(curr.projected_line.b, prev.projected_line.a).norm();
            if curr_dist_end > prev_length {
                if prev.color == curr.color {
                    prev.projected_line.b = curr.projected_line.b;
                } else {
                    let a = prev.projected_line.b;
                    filtered.push(PaintedLine { projected_line: Line::new(a, curr.projected_line.b), ..*curr });
                }
            }
        }
    }
    if let Some(front) = filtered.first_mut()
        && sub(front.projected_line.a, line_to_process.a).norm() <= filter_eps_value
    {
        front.projected_line.a = line_to_process.a;
    }
    if let Some(back) = filtered.last_mut()
        && sub(back.projected_line.b, line_to_process.b).norm() <= filter_eps_value
    {
        back.projected_line.b = line_to_process.b;
    }
    filtered
}

/// `post_process_painted_lines`: sorted along the outlines, merged per
/// segment, per contour.
fn post_process_painted_lines(contours: &[Path], mut painted: Vec<PaintedLine>) -> Vec<Vec<PaintedLine>> {
    painted.sort_by(|f, s| {
        let start = contours[f.contour_idx][f.line_idx];
        let df = sub(f.projected_line.a, start).sq();
        let ds = sub(s.projected_line.a, start).sq();
        f.contour_idx.cmp(&s.contour_idx).then(f.line_idx.cmp(&s.line_idx)).then_with(|| {
            df.total_cmp(&ds).then_with(|| f.projected_line.vector().sq().total_cmp(&s.projected_line.vector().sq()))
        })
    });
    let mut out: Vec<Vec<PaintedLine>> = vec![Vec::new(); contours.len()];
    let mut prev = 0;
    for curr in 0..painted.len() {
        let next = curr + 1;
        if next >= painted.len()
            || painted[curr].contour_idx != painted[next].contour_idx
            || painted[curr].line_idx != painted[next].line_idx
        {
            let start = painted[prev];
            let line = contour_segment(contours, start.contour_idx, start.line_idx);
            out[painted[curr].contour_idx].extend(filter_painted_lines(&line, &painted[prev..=curr]));
            prev = next;
        }
    }
    out
}

/// `colorize_line`: one outline segment split into coloured pieces.
fn colorize_line(line_to_process: &Line, painted: &[PaintedLine]) -> ColoredLines {
    let filter_eps_value = scale(f64::from(0.1f32)) as i32 as f64;
    let mut final_lines: ColoredLines = Vec::new();
    let first = painted[0];
    if sub(first.projected_line.a, line_to_process.a).norm() > filter_eps_value {
        final_lines.push(ColoredLine::new(Line::new(line_to_process.a, first.projected_line.a), 0));
    }
    final_lines.push(ColoredLine::new(first.projected_line, first.color));
    for curr in &painted[1..] {
        let prev = final_lines.last_mut().expect("not empty");
        let line_dist = sub(curr.projected_line.a, prev.line.b).norm();
        if line_dist <= filter_eps_value {
            if prev.color == curr.color {
                prev.line.b = curr.projected_line.b;
            } else {
                prev.line.b = curr.projected_line.a;
                final_lines.push(ColoredLine::new(curr.projected_line, curr.color));
            }
        } else {
            let from = prev.line.b;
            final_lines.push(ColoredLine::new(Line::new(from, curr.projected_line.a), 0));
            final_lines.push(ColoredLine::new(curr.projected_line, curr.color));
        }
    }
    let back_b = final_lines.last().expect("not empty").line.b;
    if sub(back_b, line_to_process.b).norm() > filter_eps_value {
        final_lines.push(ColoredLine::new(Line::new(back_b, line_to_process.b), 0));
    }
    for i in 2..final_lines.len() {
        let (c0, c2) = (final_lines[i - 2].color, final_lines[i].color);
        let l1 = &mut final_lines[i - 1];
        if c0 == c2 && c0 != l1.color && l1.line.length() <= scale(0.2) {
            l1.color = c0;
        }
    }
    let mut simple: ColoredLines = vec![final_lines[0]];
    for l in &final_lines[1..] {
        let back = simple.last_mut().expect("not empty");
        if back.color == l.color {
            back.line.b = l.line.b;
        } else {
            simple.push(*l);
        }
    }
    let mut final_lines = simple;
    if final_lines.len() > 1
        && final_lines[0].color != final_lines[1].color
        && final_lines[0].line.length() <= scale(0.2)
    {
        final_lines[1].line.a = final_lines[0].line.a;
        final_lines.remove(0);
    }
    let n = final_lines.len();
    if n > 1 && final_lines[n - 1].color != final_lines[n - 2].color && final_lines[n - 1].line.length() <= scale(0.2) {
        final_lines[n - 2].line.b = final_lines[n - 1].line.b;
        final_lines.pop();
    }
    final_lines
}

/// `get_segments`: runs of one colour along a closed coloured polygon, as
/// `(first, last)` line indices (wrapping).
fn get_segments(polygon: &ColoredLines) -> Vec<(usize, usize)> {
    let n = polygon.len();
    let mut segment_end = 0;
    while segment_end + 1 < n && polygon[segment_end].color == polygon[segment_end + 1].color {
        segment_end += 1;
    }
    if segment_end == n - 1 {
        return vec![(0, n - 1)];
    }
    let first_different_color = (segment_end + 1) % n;
    let mut segments = Vec::new();
    let mut offset = 0;
    while offset < n {
        let start_s = (first_different_color + offset) % n;
        let mut end_s = start_s;
        while offset + 1 < n && polygon[start_s].color == polygon[(first_different_color + offset + 1) % n].color {
            end_s = (first_different_color + offset + 1) % n;
            offset += 1;
        }
        segments.push((start_s, end_s));
        offset += 1;
    }
    segments
}

fn next_idx_modulo(i: usize, n: usize) -> usize {
    if i + 1 == n { 0 } else { i + 1 }
}

/// `filter_colorized_polygon`: short runs take their neighbours' colour.
fn filter_colorized_polygon(mut lines: ColoredLines) -> ColoredLines {
    for i in 2..lines.len() {
        let (c0, c2) = (lines[i - 2].color, lines[i].color);
        let l1 = &mut lines[i - 1];
        if c0 == c2 && c0 != l1.color && c0 >= 1 && l1.line.length() <= scale(0.5) {
            l1.color = c0;
        }
    }
    for i in 3..lines.len() {
        let (c0, c3) = (lines[i - 3].color, lines[i].color);
        let (c1, c2) = (lines[i - 2].color, lines[i - 1].color);
        if c0 == c3
            && (c0 != c1 || c0 != c2)
            && c0 >= 1
            && c3 >= 1
            && lines[i - 2].line.length() + lines[i - 1].line.length() <= scale(0.5)
        {
            lines[i - 2].color = c0;
            lines[i - 1].color = c0;
        }
    }
    let segment_length = |lines: &ColoredLines, (first, last): (usize, usize)| -> f64 {
        let mut total = 0.0;
        let mut i = first;
        while i != last {
            total += lines[i].line.length();
            i = if i + 1 < lines.len() { i + 1 } else { 0 };
        }
        total + lines[last].line.length()
    };
    let paint = |lines: &mut ColoredLines, (first, last): (usize, usize), color: i32| {
        let mut i = first;
        while i != last {
            lines[i].color = color;
            i = if i + 1 < lines.len() { i + 1 } else { 0 };
        }
        lines[last].color = color;
    };
    let segments = get_segments(&lines);
    if segments.len() >= 2 {
        for curr in 0..segments.len() {
            let next = next_idx_modulo(curr, segments.len());
            let color0 = lines[segments[curr].0].color;
            let color1 = lines[segments[next].0].color;
            let seg0l = segment_length(&lines, segments[curr]);
            let seg1l = segment_length(&lines, segments[next]);
            if color0 != color1 && seg0l >= scale(0.1) && seg1l <= scale(0.2) {
                paint(&mut lines, segments[next], color0);
            }
        }
    }
    let segments = get_segments(&lines);
    if segments.len() >= 2 {
        for curr in 0..segments.len() {
            let next = next_idx_modulo(curr, segments.len());
            let color0 = lines[segments[curr].0].color;
            let color1 = lines[segments[next].0].color;
            let seg1l = segment_length(&lines, segments[next]);
            if color0 >= 1 && color0 != color1 && seg1l <= scale(0.2) {
                paint(&mut lines, segments[next], color0);
            }
        }
    }
    let segments = get_segments(&lines);
    if segments.len() >= 3 {
        for curr in 0..segments.len() {
            let next = next_idx_modulo(curr, segments.len());
            let next_next = next_idx_modulo(next, segments.len());
            let color0 = lines[segments[curr].0].color;
            let color1 = lines[segments[next].0].color;
            let color2 = lines[segments[next_next].0].color;
            if color0 > 0
                && color0 == color2
                && color0 != color1
                && segment_length(&lines, segments[next]) <= scale(0.5)
            {
                paint(&mut lines, segments[next_next], color0);
            }
        }
    }
    lines
}

/// `colorize_contour`.
fn colorize_contour(contours: &[Path], c: usize, painted: &[PaintedLine]) -> ColoredLines {
    let num_segments = contours[c].len();
    if painted.is_empty() {
        return (0..num_segments).map(|i| ColoredLine::new(contour_segment(contours, c, i), 0)).collect();
    }
    let mut out: ColoredLines = Vec::with_capacity(num_segments + painted.len());
    for i in 0..painted[0].line_idx {
        out.push(ColoredLine::new(contour_segment(contours, c, i), 0));
    }
    let mut prev = 0;
    for curr in 0..painted.len() {
        let next = curr + 1;
        if next >= painted.len() || painted[curr].line_idx != painted[next].line_idx {
            let line = contour_segment(contours, c, painted[prev].line_idx);
            out.extend(colorize_line(&line, &painted[prev..=curr]));
            if next < painted.len() {
                for i in painted[curr].line_idx + 1..painted[next].line_idx {
                    out.push(ColoredLine::new(contour_segment(contours, c, i), 0));
                }
            }
            prev = next;
        }
    }
    for i in painted[painted.len() - 1].line_idx + 1..num_segments {
        out.push(ColoredLine::new(contour_segment(contours, c, i), 0));
    }
    filter_colorized_polygon(out)
}

/// `colorize_contours`.
fn colorize_contours(contours: &[Path], painted: &[Vec<PaintedLine>]) -> Vec<ColoredLines> {
    let mut out: Vec<ColoredLines> = (0..contours.len()).map(|c| colorize_contour(contours, c, &painted[c])).collect();
    for (pi, lines) in out.iter_mut().enumerate() {
        for (li, l) in lines.iter_mut().enumerate() {
            l.poly_idx = pi as i32;
            l.local_line_idx = li as i32;
        }
    }
    out
}

/// `has_layer_only_one_color`.
fn has_layer_only_one_color(polys: &[ColoredLines]) -> bool {
    let first = polys[0][0].color;
    polys.iter().all(|p| p.iter().all(|l| l.color == first))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArcType {
    Border,
    NonBorder,
}

/// `MMU_Graph::Arc`.
#[derive(Clone, Copy, Debug)]
struct Arc {
    from_idx: usize,
    to_idx: usize,
    color: i32,
    kind: ArcType,
}

/// `MMU_Graph::Node`.
#[derive(Clone, Debug)]
struct Node {
    point: V2,
    arc_idxs: Vec<usize>,
}

/// `MMU_Graph`: the outline points (first `all_border_points` nodes, with
/// one directed border arc each) and the Voronoi vertices between them.
#[derive(Default)]
struct Graph {
    nodes: Vec<Node>,
    arcs: Vec<Arc>,
    all_border_points: usize,
    polygon_idx_offset: Vec<usize>,
    polygon_sizes: Vec<usize>,
}

impl Graph {
    fn node_remove_edge(&mut self, node: usize, to_idx: usize) {
        if let Some(k) = self.nodes[node].arc_idxs.iter().position(|&a| self.arcs[a].to_idx == to_idx) {
            self.nodes[node].arc_idxs.remove(k);
        }
    }

    fn remove_edge(&mut self, from_idx: usize, to_idx: usize) {
        self.node_remove_edge(from_idx, to_idx);
        self.node_remove_edge(to_idx, from_idx);
    }

    fn get_global_index(&self, poly_idx: usize, point_idx: usize) -> usize {
        self.polygon_idx_offset[poly_idx] + point_idx
    }

    fn append_edge(&mut self, from_idx: usize, to_idx: usize, color: i32, kind: ArcType) {
        if self.nodes[from_idx].arc_idxs.iter().any(|&a| self.arcs[a].to_idx == to_idx)
            || self.nodes[to_idx].arc_idxs.iter().any(|&a| self.arcs[a].to_idx == from_idx)
        {
            return;
        }
        self.nodes[from_idx].arc_idxs.push(self.arcs.len());
        self.arcs.push(Arc { from_idx, to_idx, color, kind });
        if kind == ArcType::NonBorder {
            self.nodes[to_idx].arc_idxs.push(self.arcs.len());
            self.arcs.push(Arc { from_idx: to_idx, to_idx: from_idx, color, kind });
        }
    }

    fn append_inner_edge(&mut self, from_idx: usize, to_idx: usize) {
        self.append_edge(from_idx, to_idx, -1, ArcType::NonBorder);
    }

    fn get_border_arc(&self, idx: usize) -> Arc {
        self.arcs[idx]
    }

    fn nodes_count(&self) -> usize {
        self.nodes.len()
    }

    fn remove_nodes_with_one_arc(&mut self) {
        let mut queue: std::collections::VecDeque<usize> = (0..self.nodes.len())
            .filter(|&i| self.nodes[i].arc_idxs.len() == 1 && i >= self.all_border_points)
            .collect();
        while let Some(from) = queue.pop_front() {
            if self.nodes[from].arc_idxs.is_empty() {
                continue;
            }
            let to = self.arcs[self.nodes[from].arc_idxs[0]].to_idx;
            self.remove_edge(from, to);
            if self.nodes[to].arc_idxs.len() == 1 && to >= self.all_border_points {
                queue.push_back(to);
            }
        }
    }

    fn add_contours(&mut self, color_poly: &[ColoredLines]) {
        self.all_border_points = self.nodes.len();
        self.polygon_sizes = color_poly.iter().map(Vec::len).collect();
        self.polygon_idx_offset = vec![0; color_poly.len()];
        for pi in 1..color_poly.len() {
            self.polygon_idx_offset[pi] = self.polygon_idx_offset[pi - 1] + color_poly[pi - 1].len();
        }
        for (pi, lines) in color_poly.iter().enumerate() {
            for (li, l) in lines.iter().enumerate() {
                let from = self.get_global_index(pi, li);
                let to = self.get_global_index(pi, (li + 1) % lines.len());
                self.append_edge(from, to, l.color, ArcType::Border);
            }
        }
    }

    fn is_vertex_on_contour(&self, color: usize) -> bool {
        color < self.all_border_points
    }

    /// `append_voronoi_vertices`: each Voronoi vertex becomes an outline
    /// node (when it stands on one) or a new node, merged with another
    /// within `SCALED_EPSILON / 10`; vertices outside the outline's box keep
    /// no node. Returns each vertex's node (`usize::MAX`: none).
    fn append_voronoi_vertices(&mut self, vd: &Diagram, polys: &[Path], bbox: (Point, Point)) -> Vec<usize> {
        let (bmin, bmax) = (
            Point::new(bbox.0.x - SCALED_EPSILON, bbox.0.y - SCALED_EPSILON),
            Point::new(bbox.1.x + SCALED_EPSILON, bbox.1.y + SCALED_EPSILON),
        );
        let mut closest_voronoi_point: PointLookup<(V2, usize)> = PointLookup::new(SCALED_EPSILON);
        let mut closest_contour_point: PointLookup<(usize, usize)> = PointLookup::new(3 * SCALED_EPSILON);
        for (ci, poly) in polys.iter().enumerate() {
            for (pi, &pt) in poly.iter().enumerate() {
                closest_contour_point.insert(pt, (ci, pi));
            }
        }
        let mut colors = vec![usize::MAX; vd.vertices.len()];
        for (vi, vertex) in vd.vertices.iter().enumerate() {
            let vertex_point_double = V2 { x: vertex.x, y: vertex.y };
            // `mk_point(vertex)`: truncated.
            let vertex_point = Point::new(vertex.x as i64, vertex.y as i64);
            let e = vertex.incident;
            if e == NONE {
                continue;
            }
            let cell_source = |e: u32| vd.cells[vd.edges[e as usize].cell as usize].source;
            let first_arc = self.get_border_arc(cell_source(e));
            let second_arc = self.get_border_arc(cell_source(vd.edges[e as usize].twin));
            if vertex_equal_to_point(vertex_point_double, self.nodes[first_arc.from_idx].point) {
                colors[vi] = first_arc.from_idx;
            } else if vertex_equal_to_point(vertex_point_double, self.nodes[second_arc.from_idx].point) {
                colors[vi] = second_arc.from_idx;
            } else if vertex_point.x >= bmin.x
                && vertex_point.x <= bmax.x
                && vertex_point.y >= bmin.y
                && vertex_point.y <= bmax.y
            {
                let contour = closest_contour_point.find(vertex_point);
                if let Some(((ci, pi), d2)) = contour
                    && d2 < (3.0 * SCALED_EPSILON as f64).powi(2)
                {
                    colors[vi] = self.get_global_index(ci, pi);
                    continue;
                }
                let voronoi = closest_voronoi_point.find(vertex_point);
                if voronoi.is_none_or(|(_, d2)| d2 >= (SCALED_EPSILON as f64 / 10.0).powi(2)) {
                    let idx = self.nodes_count();
                    closest_voronoi_point.insert(round_point(vertex_point_double), (vertex_point_double, idx));
                    colors[vi] = idx;
                    self.nodes.push(Node { point: vertex_point_double, arc_idxs: Vec::new() });
                } else {
                    // Boost sometimes makes two very close vertices for one.
                    let merge = closest_voronoi_point
                        .find_all(vertex_point)
                        .into_iter()
                        .find(|((p, _), _)| vertex_point_double.sub(*p).sq() <= EPSILON * EPSILON)
                        .map(|((_, idx), _)| idx);
                    if let Some(idx) = merge {
                        colors[vi] = idx;
                    } else {
                        let idx = self.nodes_count();
                        closest_voronoi_point.insert(round_point(vertex_point_double), (vertex_point_double, idx));
                        colors[vi] = idx;
                        self.nodes.push(Node { point: vertex_point_double, arc_idxs: Vec::new() });
                    }
                }
            }
        }
        colors
    }
}

/// Boost's `ulp_comparison` with the Voronoi vertex equality predicate's
/// 128 ULPs (`vertex_equal_to_point`).
fn vertex_equal_to_point(v: V2, p: V2) -> bool {
    fn ulp_equal(a: f64, b: f64) -> bool {
        const ULPS: u64 = 128;
        const SIGN: u64 = 0x8000_0000_0000_0000;
        let (mut la, mut lb) = (a.to_bits(), b.to_bits());
        if la < SIGN {
            la = SIGN - la;
        }
        if lb < SIGN {
            lb = SIGN - lb;
        }
        la.abs_diff(lb) <= ULPS
    }
    ulp_equal(v.x, p.x) && ulp_equal(v.y, p.y)
}

/// libslic3r's `ClosestPointInRadiusLookup`: points hashed into cells of
/// twice the radius; a lookup scans the four cells around the point.
struct PointLookup<T> {
    radius: i64,
    grid_log2: u32,
    grid_resolution: i64,
    map: std::collections::HashMap<(i64, i64), Vec<(Point, T)>>,
}

impl<T: Copy> PointLookup<T> {
    fn new(radius: i64) -> Self {
        let mut res = 2 * radius + 4;
        let mut log2 = 0u32;
        if res > 32767 {
            res >>= 16;
            log2 += 16;
        }
        if res > 127 {
            res >>= 8;
            log2 += 8;
        }
        if res > 7 {
            res >>= 4;
            log2 += 4;
        }
        if res > 1 {
            res >>= 2;
            log2 += 2;
        }
        if res > 0 {
            log2 += 1;
        }
        Self { radius, grid_log2: log2, grid_resolution: 1 << log2, map: std::collections::HashMap::new() }
    }

    fn insert(&mut self, pt: Point, value: T) {
        self.map.entry((pt.x >> self.grid_log2, pt.y >> self.grid_log2)).or_default().push((pt, value));
    }

    fn around(&self, pt: Point) -> impl Iterator<Item = &(Point, T)> {
        let half = self.grid_resolution >> 1;
        let corner = ((pt.x + half) >> self.grid_log2, (pt.y + half) >> self.grid_log2);
        [(-1, -1), (0, -1), (-1, 0), (0, 0)]
            .into_iter()
            .filter_map(move |(dx, dy)| self.map.get(&(corner.0 + dx, corner.1 + dy)))
            .flatten()
    }

    fn find(&self, pt: Point) -> Option<(T, f64)> {
        let mut best: Option<(T, f64)> = None;
        for (p, v) in self.around(pt) {
            let d2 = sub(pt, *p).sq();
            if best.is_none_or(|(_, b)| d2 < b) {
                best = Some((*v, d2));
            }
        }
        best.filter(|&(_, d2)| d2 < (self.radius as f64).powi(2))
    }

    fn find_all(&self, pt: Point) -> Vec<(T, f64)> {
        let r2 = (self.radius as f64).powi(2);
        self.around(pt)
            .filter_map(|(p, v)| {
                let d2 = sub(pt, *p).sq();
                (d2 <= r2).then_some((*v, d2))
            })
            .collect()
    }
}

/// `points_inside`: whether `new_point` lies on the inner side of the corner
/// between two consecutive outline lines.
fn points_inside(contour_first: &Line, contour_second: &Line, new_point: Point) -> bool {
    let perp = |v: V2| V2 { x: -v.y, y: v.x };
    let n1 = perp(sub(contour_first.b, contour_first.a)).normalized();
    let n2 = perp(sub(contour_second.b, contour_first.b)).normalized();
    let inward = V2 { x: n1.x + n2.x, y: n1.y + n2.y }.normalized();
    let edge = sub(new_point, contour_first.b).normalized();
    inward.dot(edge) > 0.0
}

fn line_intersection_with_epsilon(line_to_extend: &Line, other: &Line) -> Option<Point> {
    let mut extended = *line_to_extend;
    extended.extend(15.0 * SCALED_EPSILON as f64);
    extended.intersection(other)
}

fn is_point_closer_to_beginning_of_line(line: &Line, p: Point) -> bool {
    sub(p, line.a).sq() < sub(p, line.b).sq()
}

/// `build_graph`; `None` when the Voronoi diagram fails.
fn build_graph(color_poly: &[ColoredLines], construct: Construct) -> Option<Graph> {
    let polys: Vec<Path> = color_poly.iter().map(|lines| lines.iter().map(|l| l.line.a).collect()).collect();
    let mut force_edge_adding: Vec<bool> = color_poly.iter().map(|p| p.iter().all(|l| l.color == p[0].color)).collect();
    let lines_colored: ColoredLines = color_poly.iter().flatten().copied().collect();
    let segs: Vec<(P, P)> =
        lines_colored.iter().map(|l| (P::new(l.line.a.x, l.line.a.y), P::new(l.line.b.x, l.line.b.y))).collect();
    let mut graph = Graph::default();
    let vd = construct(&segs)?;
    graph.nodes = polys.iter().flatten().map(|&p| Node { point: V2::of(p), arc_idxs: Vec::new() }).collect();
    graph.add_contours(color_poly);
    let (lo, hi) = nudl_geom::bounds_of(&polys);
    let vcolor = graph.append_voronoi_vertices(&vd, &polys, (lo, hi));

    let source = |e: u32| vd.cells[vd.edges[e as usize].cell as usize].source;
    let twin = |e: u32| vd.edges[e as usize].twin;
    let v0 = |e: u32| vd.edges[e as usize].v0;
    let v1 = |e: u32| vd.v1(e);
    let color_of = |v: u32| vcolor[v as usize];
    let get_prev_contour_line = |e: u32| -> ColoredLine {
        let l = lines_colored[source(e)];
        let size = color_poly[l.poly_idx as usize].len();
        let local = l.local_line_idx as usize;
        lines_colored[graph_index(color_poly, l.poly_idx as usize, if local > 0 { local - 1 } else { size - 1 })]
    };
    let get_next_contour_line = |e: u32| -> ColoredLine {
        let l = lines_colored[source(e)];
        let size = color_poly[l.poly_idx as usize].len();
        let local = l.local_line_idx as usize;
        lines_colored[graph_index(color_poly, l.poly_idx as usize, (local + 1) % size)]
    };

    let grow = scale(10.0) as i64;
    let (bmin, bmax) = (Point::new(lo.x - grow, lo.y - grow), Point::new(hi.x + grow, hi.y + grow));
    let bbox_dim_max = ((bmax.x - bmin.x).max(bmax.y - bmin.y)) as f64;
    let in_clip = |v: V2| v.x >= bmin.x as f64 && v.x <= bmax.x as f64 && v.y >= bmin.y as f64 && v.y <= bmax.y as f64;
    let clip_finite = |e: u32| -> Line {
        let a = &vd.vertices[v0(e) as usize];
        let b = &vd.vertices[v1(e) as usize];
        let (mut p0, mut p1) = (V2 { x: a.x, y: a.y }, V2 { x: b.x, y: b.y });
        let (c0, c1) = (in_clip(p0), in_clip(p1));
        if c0 == c1 {
            return Line::new(Point::new(a.x as i64, a.y as i64), Point::new(b.x as i64, b.y as i64));
        }
        let diag = V2 { x: (bmax.x - bmin.x) as f64, y: (bmax.y - bmin.y) as f64 }.norm();
        let dir = p1.sub(p0).normalized();
        let vector = V2 { x: dir.x * diag, y: dir.y * diag };
        if c0 {
            p1 = V2 { x: p0.x + vector.x, y: p0.y + vector.y };
        } else {
            p0 = p1.sub(vector);
        }
        Line::new(Point::new(p0.x as i64, p0.y as i64), Point::new(p1.x as i64, p1.y as i64))
    };

    let n_edges = vd.edges.len() as u32;
    let mut processed = vec![false; vd.edges.len()];
    let mark = |processed: &mut Vec<bool>, e: u32| {
        processed[e as usize] = true;
        processed[twin(e) as usize] = true;
    };
    for e in 0..n_edges {
        if source(e) > source(twin(e)) || processed[e as usize] {
            continue;
        }
        let finite = vd.is_finite(e);
        if !finite && (v0(e) != NONE || v1(e) != NONE) {
            // An infinite edge through an outline point with no Voronoi
            // vertex there: meet the outline line instead.
            let Some((s0, s1)) = clip_infinite_edge(&vd, &lines_colored, e, bbox_dim_max) else { continue };
            let edge_line = Line::new(Point::new(s0.x as i64, s0.y as i64), Point::new(s1.x as i64, s1.y as i64));
            let contour_line = lines_colored[source(e)];
            if let Some(hit) = line_intersection_with_epsilon(&contour_line.line, &edge_line) {
                let arc = graph.get_border_arc(source(e));
                let from_idx = if v1(e) != NONE { color_of(v1(e)) } else { color_of(v0(e)) };
                let to_idx = if sub(contour_line.line.a, hit).sq() < sub(contour_line.line.b, hit).sq() {
                    arc.from_idx
                } else {
                    arc.to_idx
                };
                if from_idx != to_idx && from_idx < graph.nodes_count() && to_idx < graph.nodes_count() {
                    graph.append_inner_edge(from_idx, to_idx);
                    mark(&mut processed, e);
                }
            }
        } else if finite {
            let (c0, c1) = (color_of(v0(e)), color_of(v1(e)));
            if (graph.is_vertex_on_contour(c0) && graph.is_vertex_on_contour(c1)) || c0 == c1 {
                continue;
            }
            let edge_line = clip_finite(e);
            let colored_line = lines_colored[source(e)];
            let contour_line = colored_line.line;
            let contour_line_prev = get_prev_contour_line(e);
            let contour_line_next = get_next_contour_line(e);
            let poly = colored_line.poly_idx as usize;
            if c0 >= graph.nodes_count() || c1 >= graph.nodes_count() {
                let append_if_intersects = |graph: &mut Graph, processed: &mut Vec<bool>, vertex_color: usize| {
                    let contour_line_twin = lines_colored[source(twin(e))].line;
                    if let Some(hit) = line_intersection_with_epsilon(&contour_line_twin, &edge_line) {
                        let arc = graph.get_border_arc(source(twin(e)));
                        let to = if is_point_closer_to_beginning_of_line(&contour_line_twin, hit) {
                            arc.from_idx
                        } else {
                            arc.to_idx
                        };
                        graph.append_inner_edge(vertex_color, to);
                    } else if let Some(hit) = line_intersection_with_epsilon(&contour_line, &edge_line) {
                        let arc = graph.get_border_arc(source(e));
                        let to = if is_point_closer_to_beginning_of_line(&contour_line, hit) {
                            arc.from_idx
                        } else {
                            arc.to_idx
                        };
                        graph.append_inner_edge(vertex_color, to);
                    }
                    mark(processed, e);
                };
                if c0 < graph.nodes_count() && !graph.is_vertex_on_contour(c0) {
                    append_if_intersects(&mut graph, &mut processed, c0);
                }
                if c1 < graph.nodes_count() && !graph.is_vertex_on_contour(c1) {
                    append_if_intersects(&mut graph, &mut processed, c1);
                }
            } else if graph.is_vertex_on_contour(c0) || graph.is_vertex_on_contour(c1) {
                mark(&mut processed, e);
                let differs_prev = contour_line_prev.color != colored_line.color || force_edge_adding[poly];
                let differs_next = contour_line_next.color != colored_line.color || force_edge_adding[poly];
                // The end on the outline, and the other end.
                let (on, off) = if graph.is_vertex_on_contour(c0) {
                    (edge_line.a, edge_line.b)
                } else {
                    (edge_line.b, edge_line.a)
                };
                let add = if is_point_closer_to_beginning_of_line(&contour_line, on) {
                    differs_prev && points_inside(&contour_line_prev.line, &contour_line, off)
                } else {
                    differs_next && points_inside(&contour_line, &contour_line_next.line, off)
                };
                if add {
                    graph.append_inner_edge(c0, c1);
                    force_edge_adding[poly] = false;
                }
            } else if let Some(hit) = line_intersection_with_epsilon(&contour_line, &edge_line) {
                mark(&mut processed, e);
                let real = |c: usize| {
                    let p = graph.nodes[c].point;
                    Point::new(p.x as i64, p.y as i64)
                };
                let (real_v0, real_v1) = (real(c0), real(c1));
                if is_point_closer_to_beginning_of_line(&contour_line, hit) {
                    if contour_line_prev.color != colored_line.color {
                        let from = graph.get_border_arc(source(e)).from_idx;
                        if points_inside(&contour_line_prev.line, &contour_line, real_v0) {
                            graph.append_inner_edge(c0, from);
                        }
                        if points_inside(&contour_line_prev.line, &contour_line, real_v1) {
                            graph.append_inner_edge(c1, from);
                        }
                    }
                } else {
                    let int_point_idx = graph.get_border_arc(source(e)).to_idx;
                    if contour_line_next.color != colored_line.color {
                        if points_inside(&contour_line, &contour_line_next.line, real_v0) {
                            graph.append_inner_edge(c0, int_point_idx);
                        }
                        if points_inside(&contour_line, &contour_line_next.line, real_v1) {
                            graph.append_inner_edge(c1, int_point_idx);
                        }
                    }
                }
            }
        }
    }
    for e in 0..n_edges {
        if source(e) > source(twin(e)) || processed[e as usize] {
            continue;
        }
        if vd.is_finite(e) {
            let (c0, c1) = (color_of(v0(e)), color_of(v1(e)));
            if c0 < graph.nodes_count() && c1 < graph.nodes_count() && c0 != c1 {
                graph.append_inner_edge(c0, c1);
            }
        }
        mark(&mut processed, e);
    }
    graph.remove_nodes_with_one_arc();
    Some(graph)
}

/// The global index of line `local` of coloured polygon `poly`.
fn graph_index(color_poly: &[ColoredLines], poly: usize, local: usize) -> usize {
    color_poly[..poly].iter().map(Vec::len).sum::<usize>() + local
}

/// `Voronoi::Internal::clip_infinite_edge`: the infinite edge `e` cut at
/// `bbox_max_size` from its finite end.
fn clip_infinite_edge(vd: &Diagram, lines: &ColoredLines, e: u32, bbox_max_size: f64) -> Option<(V2, V2)> {
    let edge = &vd.edges[e as usize];
    let cell1 = &vd.cells[edge.cell as usize];
    let cell2 = &vd.cells[vd.edges[edge.twin as usize].cell as usize];
    if !cell1.contains_point() && !cell2.contains_point() {
        return None;
    }
    let retrieve_point = |c: &voronoi::Cell| -> V2 {
        let l = lines[c.source].line;
        V2::of(if c.category == Category::SegmentStart { l.a } else { l.b })
    };
    let direction = if cell1.contains_point() && cell2.contains_point() {
        let (mut p1, mut p2) = (retrieve_point(cell1), retrieve_point(cell2));
        if edge.v0 == NONE {
            std::mem::swap(&mut p1, &mut p2);
        }
        V2 { x: p1.y - p2.y, y: p2.x - p1.x }
    } else {
        let l = if cell1.contains_segment() { lines[cell1.source].line } else { lines[cell2.source].line };
        V2 { x: (l.b.y - l.a.y) as f64, y: (l.a.x - l.b.x) as f64 }
    };
    let koef = bbox_max_size / direction.x.abs().max(direction.y.abs());
    let v1 = vd.v1(e);
    if edge.v0 == NONE {
        let v = &vd.vertices[v1 as usize];
        Some((V2 { x: v.x + direction.x * koef, y: v.y + direction.y * koef }, V2 { x: v.x, y: v.y }))
    } else {
        let v = &vd.vertices[edge.v0 as usize];
        Some((V2 { x: v.x, y: v.y }, V2 { x: v.x + direction.x * koef, y: v.y + direction.y * koef }))
    }
}

/// `compute_edge_length`: the length of the nearly straight chain of inner
/// arcs from `start_idx` along `start_arc_idx`.
fn compute_edge_length(graph: &Graph, start_idx: usize, start_arc_idx: usize) -> f64 {
    let mut used = vec![false; graph.arcs.len()];
    used[start_arc_idx] = true;
    let mut arc = graph.arcs[start_arc_idx];
    let mut idx = start_idx;
    let mut total = graph.nodes[arc.to_idx].point.sub(graph.nodes[idx].point).norm();
    while graph.nodes[arc.to_idx].arc_idxs.len() == 2 {
        let mut found = false;
        for &arc_idx in &graph.nodes[arc.to_idx].arc_idxs {
            let arc_n = graph.arcs[arc_idx];
            if arc_n.kind == ArcType::NonBorder && !used[arc_idx] && arc_n.to_idx != idx {
                let first = graph.nodes[idx].point.sub(graph.nodes[arc.to_idx].point).normalized();
                let second = graph.nodes[arc_n.to_idx].point.sub(graph.nodes[arc.to_idx].point).normalized();
                let mut angle = first.dot(second).clamp(-1.0, 1.0).acos();
                if first.cross(second) < 0.0 {
                    angle = 2.0 * std::f64::consts::PI - angle;
                }
                if (angle - std::f64::consts::PI).abs() >= std::f64::consts::PI / 12.0 {
                    continue;
                }
                idx = arc.to_idx;
                arc = arc_n;
                total += graph.nodes[arc.to_idx].point.sub(graph.nodes[idx].point).norm();
                used[arc_idx] = true;
                found = true;
                break;
            }
        }
        if !found {
            break;
        }
    }
    total
}

/// `remove_multiple_edges_in_vertices`: where a colour run starts at a node
/// with several inner arcs, keep the longest.
fn remove_multiple_edges_in_vertices(graph: &mut Graph, color_poly: &[ColoredLines]) {
    if graph.nodes.is_empty() {
        return;
    }
    for (poly_idx, poly) in color_poly.iter().enumerate() {
        for (first, last) in get_segments(poly) {
            let first_idx = graph.get_global_index(poly_idx, first);
            let _second_idx = graph.get_global_index(poly_idx, (last + 1) % graph.polygon_sizes[poly_idx]);
            if graph.nodes[first_idx].arc_idxs.len() >= 3 {
                let mut arc_to_check: Vec<(usize, f64)> = graph.nodes[first_idx]
                    .arc_idxs
                    .iter()
                    .filter(|&&a| graph.arcs[a].kind == ArcType::NonBorder)
                    .map(|&a| (graph.arcs[a].to_idx, compute_edge_length(graph, first_idx, a)))
                    .collect();
                arc_to_check.sort_by(|l, r| r.1.total_cmp(&l.1));
                while arc_to_check.len() > 1 {
                    let (to, _) = arc_to_check.pop().expect("len > 1");
                    graph.remove_edge(first_idx, to);
                }
            }
        }
    }
}

/// `get_next_arc`: the leftmost unused arc going on from `original_arc`.
fn get_next_arc(graph: &Graph, used: &[bool], process_line: (V2, V2), original: usize, color: i32) -> usize {
    let original_arc = graph.arcs[original];
    let mut sorted: Vec<(usize, f64)> = Vec::new();
    for &arc_idx in &graph.nodes[original_arc.to_idx].arc_idxs {
        let arc = graph.arcs[arc_idx];
        if graph.nodes[arc.to_idx].point == process_line.0 || used[arc_idx] {
            continue;
        }
        if original_arc.kind == ArcType::Border && original_arc.color != color {
            continue;
        }
        if arc.kind == ArcType::Border && arc.color != color {
            continue;
        }
        let process_n = process_line.0.sub(process_line.1).normalized();
        let neighbour_n = graph.nodes[arc.to_idx].point.sub(graph.nodes[arc.from_idx].point).normalized();
        let mut angle = neighbour_n.dot(process_n).clamp(-1.0, 1.0).acos();
        if neighbour_n.cross(process_n) < 0.0 {
            angle = 2.0 * std::f64::consts::PI - angle;
        }
        sorted.push((arc_idx, angle));
    }
    if sorted.is_empty() {
        return original;
    }
    sorted.sort_by(|l, r| l.1.total_cmp(&r.1));
    sorted.iter().find(|(a, _)| !used[*a]).map_or(sorted[0].0, |(a, _)| *a)
}

/// `is_profile_self_interaction`.
fn is_profile_self_interaction(poly: &Path) -> bool {
    let n = poly.len();
    let lines: Vec<Line> = (0..n).map(|i| Line::new(poly[i], poly[(i + 1) % n])).collect();
    for i in 0..n {
        let end = n.min(n + i - 1);
        for j in i + 2..end {
            if lines[i].intersection(&lines[j]).is_some() {
                return true;
            }
        }
    }
    false
}

/// `extract_colored_segments(const MMU_Graph&, …)`: the faces of the graph,
/// walked from each border arc, per colour.
fn extract_colored_segments(graph: &Graph, num_extruders: usize) -> Vec<ExPolygons> {
    let mut used = vec![false; graph.arcs.len()];
    let mut out: Vec<ExPolygons> = vec![ExPolygons::new(); num_extruders + 1];
    if graph.nodes.is_empty() {
        return out;
    }
    let to_polygon =
        |lines: &[(Option<usize>, (V2, V2))]| -> Path { lines.iter().map(|(_, l)| round_point(l.0)).collect() };
    let valid_ccw = |p: &Path| p.len() >= 3 && nudl_geom::area(p) >= 0.0;
    for node_idx in 0..graph.all_border_points {
        for &arc_idx in &graph.nodes[node_idx].arc_idxs.clone() {
            let arc = graph.arcs[arc_idx];
            if arc.kind == ArcType::NonBorder || used[arc_idx] {
                continue;
            }
            let process_line = (graph.nodes[arc.from_idx].point, graph.nodes[arc.to_idx].point);
            used[arc_idx] = true;
            let mut face: Vec<(Option<usize>, (V2, V2))> = vec![(Some(arc_idx), process_line)];
            let start_p = process_line.0;
            let mut p_vec = process_line;
            let mut p_arc = arc_idx;
            loop {
                let next = get_next_arc(graph, &used, p_vec, p_arc, arc.color);
                if used[next] {
                    break;
                }
                let n = graph.arcs[next];
                face.push((Some(next), (graph.nodes[n.from_idx].point, graph.nodes[n.to_idx].point)));
                used[next] = true;
                p_vec = (graph.nodes[n.from_idx].point, graph.nodes[n.to_idx].point);
                p_arc = next;
                let to = &graph.nodes[graph.arcs[p_arc].to_idx];
                if to.point == start_p && to.arc_idxs.iter().all(|&a| used[a]) {
                    break;
                }
            }
            let poly = to_polygon(&face);
            let color = arc.color.max(0) as usize;
            if valid_ccw(&poly) {
                out[color].push(ExPolygon { contour: poly, holes: Paths::new() });
            } else {
                while face.len() > 1 {
                    let (id, _) = face.pop().expect("len > 1");
                    if let Some(id) = id {
                        used[id] = false;
                    }
                    let add = (face[face.len() - 1].1.1, face[0].1.0);
                    face.push((None, add));
                    let poly = to_polygon(&face);
                    if !is_profile_self_interaction(&poly) && valid_ccw(&poly) {
                        out[color].push(ExPolygon { contour: poly, holes: Paths::new() });
                        break;
                    }
                    face.pop();
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> ExPolygon {
        ExPolygon {
            contour: vec![point_mm(x0, y0), point_mm(x1, y0), point_mm(x1, y1), point_mm(x0, y1)],
            holes: Vec::new(),
        }
    }

    /// The +x side of a 10 mm cube painted: two triangles of the face x = 10.
    fn right_face() -> Vec<[Vec3; 3]> {
        vec![
            [[10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [10.0, 10.0, 10.0]],
            [[10.0, 0.0, 0.0], [10.0, 10.0, 10.0], [10.0, 0.0, 10.0]],
        ]
    }

    #[test]
    fn a_painted_side_gives_a_band_along_that_side() {
        let slices = vec![vec![rect(0.0, 0.0, 10.0, 10.0)]; 5];
        let zs: Vec<f64> = (0..5).map(|i| 1.0 + 2.0 * f64::from(i)).collect();
        let painted = fuzzy_skin_segmentation(&slices, &zs, &right_face(), 0.42);
        for (i, layer) in painted.iter().enumerate() {
            assert!(!layer.is_empty(), "layer {i}");
            let (lo, hi) = nudl_geom::bounds_of(&nudl_geom::to_paths(layer));
            // A band as wide as the wall along x = 10 (it may reach a bit
            // round the corners).
            assert!(lo.x >= point_mm(9.0, 0.0).x && hi.x <= point_mm(10.01, 0.0).x, "layer {i}: {lo:?} {hi:?}");
            let area = nudl_geom::total_area(layer) / 1e12;
            assert!((area - 10.0 * 0.42).abs() < 1.0, "layer {i}: {area}");
        }
    }

    #[test]
    fn a_layer_whose_diagram_fails_is_left_unpainted() {
        let slices = vec![vec![rect(0.0, 0.0, 10.0, 10.0)]; 3];
        let painted = segmentation_with(&slices, &[1.0, 3.0, 5.0], &right_face(), 0.42, |_| None);
        assert!(painted.iter().all(Vec::is_empty));
        // An empty graph goes through the steps after it unharmed.
        let mut graph = Graph::default();
        let line = |a: Point, b: Point| ColoredLine { line: Line { a, b }, color: 1, poly_idx: 0, local_line_idx: 0 };
        let poly = vec![line(point_mm(0.0, 0.0), point_mm(1.0, 0.0)), line(point_mm(1.0, 0.0), point_mm(0.0, 0.0))];
        remove_multiple_edges_in_vertices(&mut graph, &[poly]);
        graph.remove_nodes_with_one_arc();
        assert!(extract_colored_segments(&graph, 1).iter().all(Vec::is_empty));
    }

    #[test]
    fn nothing_painted_nothing_returned() {
        let slices = vec![vec![rect(0.0, 0.0, 10.0, 10.0)]; 2];
        assert!(fuzzy_skin_segmentation(&slices, &[1.0, 3.0], &[], 0.42).iter().all(Vec::is_empty));
        // A painted face above the layers.
        let high = vec![[[10.0, 0.0, 20.0], [10.0, 10.0, 20.0], [10.0, 10.0, 30.0]]];
        assert!(fuzzy_skin_segmentation(&slices, &[1.0, 3.0], &high, 0.42).iter().all(Vec::is_empty));
    }

    #[test]
    fn an_all_painted_layer_is_one_colour() {
        let slices = vec![vec![rect(0.0, 0.0, 10.0, 10.0)]];
        let mut all = right_face();
        for (x0, y0, x1, y1) in [(0.0, 0.0, 10.0, 0.0), (10.0, 10.0, 0.0, 10.0), (0.0, 10.0, 0.0, 0.0)] {
            all.push([[x0, y0, 0.0], [x1, y1, 0.0], [x1, y1, 10.0]]);
            all.push([[x0, y0, 0.0], [x1, y1, 10.0], [x0, y0, 10.0]]);
        }
        let painted = fuzzy_skin_segmentation(&slices, &[1.0], &all, 0.42);
        let area = nudl_geom::total_area(&painted[0]) / 1e12;
        assert!((area - (100.0 - 9.16 * 9.16)).abs() < 0.5, "{area}");
    }
}
