//! Support toolpaths: Bambu Studio 02.07's `generate_support_toolpaths`
//! (Support/SupportCommon.cpp:1577-1960) for the organic tree and the normal
//! supports, with the helpers it calls: `fill_expolygons_generate_paths`
//! (:465-511), `draw_perimeters` (:513-532), `tree_supports_generate_paths`
//! (:534-761) and `fill_expolygons_with_sheath_generate_paths` (:763-810).
//!
//! Per layer, as Bambu builds a support layer's extrusions:
//! - the bottom contacts, top contacts and interface (`roof`, `floor`) with
//!   the interface filler (`FillRectilinear` by lines for the `auto`,
//!   `rectilinear` and `rectilinear_interlaced` patterns), at
//!   `interface_angles[support_layer_id % n]`;
//! - the first layer as a flange: a sheath around each island and lines at
//!   `support_angle + 90°`, `raft_first_layer_density`;
//! - the organic tree's base as branch walls with their anchors; the normal
//!   support's base with the base filler (`FillSupportBase`).
//!
//! The layer's extrusions are then chained as `GCode::extrude_support` does
//! (`chain_and_reorder_extrusion_entities`): collections stay together, the
//! branch walls are never reversed. `support_layer_id` counts the support
//! layers (layers with any support), not the object's.

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, Paths, Point};
use nudl_profile::PrintConfig;

use super::{Layer, SupportLayer};
use crate::fill::rectilinear::{LinesParams, SupportBaseParams, fill_by_lines, fill_support_base};
use crate::toolpath::{ExtrusionPath, Role};

/// libslic3r's `SCALED_EPSILON`.
const SCALED_EPSILON: f64 = 100.0;
/// libslic3r's `EPSILON`.
const EPSILON: f64 = 1e-4;
/// libslic3r's `SCALING_FACTOR`.
const SCALING_FACTOR: f64 = 0.000_001;
/// `ClipperSafetyOffset` (ClipperUtils.hpp:29).
const CLIPPER_SAFETY_OFFSET: f64 = 10.0;

/// libslic3r's `scale_`.
fn scale_(v: f64) -> f64 {
    v / SCALING_FACTOR
}

/// `Geometry::deg2rad<float>`.
fn deg2rad(deg: f32) -> f32 {
    std::f32::consts::PI * deg / 180.0
}

/// libslic3r's `Flow` (floats, as Bambu stores them): width and height, mm.
#[derive(Clone, Copy, Debug)]
struct Flow {
    width: f32,
    height: f32,
}

impl Flow {
    fn new(width: f64, height: f64) -> Self {
        Self { width: width as f32, height: height as f32 }
    }

    /// `rounded_rectangle_extrusion_spacing` (Flow.cpp:192-200), a float.
    fn spacing(&self) -> f64 {
        f64::from(self.width - self.height * (1.0 - 0.25 * std::f64::consts::PI) as f32)
    }

    /// `scaled_width()`: `coord_t(scale_(m_width))`.
    fn scaled_width(&self) -> f64 {
        scale_(f64::from(self.width)) as i64 as f64
    }

    /// `scaled_spacing()`: `coord_t(scale_(m_spacing))`.
    fn scaled_spacing(&self) -> f64 {
        scale_(self.spacing()) as i64 as f64
    }

    fn with_height(self, height: f64) -> Self {
        Self { width: self.width, height: height as f32 }
    }
}

/// The base filler (`SupportParameters::base_fill_pattern`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BaseFill {
    Rectilinear,
    SupportBase,
}

/// What `generate_support_toolpaths` reads from `SupportParameters` and the
/// object's config (SupportParameters.hpp:62-178, :215-239).
#[derive(Clone, Debug)]
struct Params {
    /// `angles` (:1582-1584): the base angle, and the interface angle too
    /// for `rectilinear_grid`.
    angles: Vec<f32>,
    /// `interface_angles` (:1586-1589).
    interface_angles: Vec<f32>,
    /// `deg2rad(float(support_angle + 90.))`, the first layer's angle.
    first_layer_angle: f32,
    support_flow: Flow,
    interface_flow: Flow,
    first_layer_flow: Flow,
    support_density: f64,
    interface_density: f64,
    raft_first_layer_density: f64,
    base_fill: BaseFill,
    with_sheath: bool,
    top_interfaces: bool,
    bottom_interfaces: bool,
    /// `tree_branch_diameter_double_wall_area_scaled`.
    double_wall_area: f64,
}

impl Params {
    fn new(cfg: &PrintConfig) -> Self {
        let s = &cfg.support;
        let base_angle = deg2rad(s.angle as f32);
        let interface_angle = deg2rad((s.angle + 90.0) as f32);
        let mut angles = vec![base_angle];
        if s.base_pattern == "rectilinear_grid" {
            angles.push(interface_angle);
        }
        let mut interface_angles = Vec::new();
        if matches!(s.interface_pattern.as_str(), "rectilinear_interlaced" | "auto") {
            interface_angles.push(base_angle);
        }
        interface_angles.push(interface_angle);
        // Flows at the object's layer height (`slicing_params.layer_height`).
        let support_flow = Flow::new(s.line_width, cfg.layer_height);
        let mut interface_flow = Flow::new(s.line_width, cfg.layer_height);
        let first_layer_flow = Flow::new(cfg.first_layer_line_width, cfg.first_layer_height);
        let support_spacing = s.base_pattern_spacing + support_flow.spacing();
        let support_density = (support_flow.spacing() / support_spacing).min(1.0);
        let mut interface_density = (interface_flow.spacing() / (s.interface_spacing + interface_flow.spacing())).min(1.0);
        if s.interface_top_layers == 0 {
            // No interface layers allowed, print everything with the base support pattern.
            interface_density = support_density;
            interface_flow = support_flow;
        }
        let with_sheath = s.tree_wall_count > 0;
        // `support_base_pattern`: `default` is rectilinear for normal
        // supports, lightning is not used by them; honeycomb is not ported
        // and takes the density rule (`fill::substitutions` reports it).
        let base_fill = if support_density > 0.95 || with_sheath { BaseFill::Rectilinear } else { BaseFill::SupportBase };
        let top_interfaces = s.interface_top_layers != 0;
        let bottom_interfaces = top_interfaces && s.interface_bottom_layers != 0;
        // SupportParameters.hpp:221-239: the support filament's (the only
        // filament's) `impact_strength_z`.
        let double_wall_area = if s.tree_wall_count == -1 {
            let d = s.impact_strength_z / SCALING_FACTOR;
            0.25 * d * d * std::f64::consts::PI
        } else if s.tree_wall_count > 1 {
            0.1
        } else {
            f64::MAX
        };
        Self {
            angles,
            interface_angles,
            first_layer_angle: interface_angle,
            support_flow,
            interface_flow,
            first_layer_flow,
            support_density,
            interface_density,
            raft_first_layer_density: s.raft_first_layer_density * 0.01,
            base_fill,
            with_sheath,
            top_interfaces,
            bottom_interfaces,
            double_wall_area,
        }
    }
}

// ---------------------------------------------------------------------------
// Extrusion entities.

/// An extrusion and whether the chaining may reverse it
/// (`ExtrusionPathOriented` may not).
type Oriented = (ExtrusionPath, bool);

/// A support extrusion entity: a path, or a `no_sort` collection printed as
/// one (its own paths chained again when printed).
#[derive(Clone, Debug)]
enum Entity {
    Path(Oriented),
    Collection(Vec<Oriented>),
}

fn path(role: Role, points: Path, flow: Flow) -> ExtrusionPath {
    ExtrusionPath { role, points, closed: false, width: f64::from(flow.width), height: f64::from(flow.height), speed_cap: 0.0 }
}

/// `extrusion_entities_append_paths`: polylines under 2 points are dropped.
fn append_paths(dst: &mut Vec<Oriented>, polylines: Vec<Path>, role: Role, flow: Flow, can_reverse: bool) {
    dst.extend(polylines.into_iter().filter(|pl| pl.len() >= 2).map(|pl| (path(role, pl, flow), can_reverse)));
}

// ---------------------------------------------------------------------------
// Geometry helpers.

/// `closing_ex(polygons, delta1, delta2)` (ClipperUtils.cpp:598-603):
/// grown by `delta1`, shrunk by `delta2`, miter joins.
fn closing_ex(polygons: &Paths, delta1: f64, delta2: f64) -> ExPolygons {
    let grown = nudl_geom::offset(polygons, f64::from(delta1 as f32), Join::Miter);
    nudl_geom::union_ex(&nudl_geom::offset(&grown, -f64::from(delta2 as f32), Join::Miter))
}

/// `Polyline::clip_end` (Polyline.cpp:52-92, without arc fitting).
fn clip_end(pl: &mut Path, mut distance: f64) {
    while distance > 0.0 {
        let Some(last_point) = pl.pop() else { return };
        let Some(&new_last) = pl.last() else { return };
        let v = [(new_last.x - last_point.x) as f64, (new_last.y - last_point.y) as f64];
        let lsqr = v[0] * v[0] + v[1] * v[1];
        if lsqr > distance * distance {
            let k = distance / lsqr.sqrt();
            pl.push(Point::new((last_point.x as f64 + v[0] * k) as i64, (last_point.y as f64 + v[1] * k) as i64));
            return;
        }
        distance -= lsqr.sqrt();
    }
}

fn polyline_length(pl: &[Point]) -> f64 {
    pl.windows(2).map(|w| nudl_geom::dist(w[0], w[1])).sum()
}

/// `draw_perimeters` (SupportCommon.cpp:513-532): each ring closed, the
/// holes reversed, the end clipped.
fn draw_perimeters(expoly: &ExPolygon, clip_length: f64) -> Vec<Path> {
    let mut polylines = Vec::with_capacity(expoly.holes.len() + 1);
    for i in 0..=expoly.holes.len() {
        let ring = if i == 0 { &expoly.contour } else { &expoly.holes[i - 1] };
        if ring.is_empty() {
            continue;
        }
        let mut pl = ring.clone();
        pl.push(pl[0]);
        if i > 0 {
            // It is a hole, reverse it.
            pl.reverse();
        }
        clip_end(&mut pl, clip_length);
        polylines.push(pl);
    }
    polylines
}

/// The object origin a region's pattern is anchored to (the filler's
/// `bounding_box` is ±1 mm around it: its centre).
pub(crate) type Origin<'a> = &'a dyn Fn(Point) -> Point;

/// `FillRectilinear::fill_surface` (`fill_surface_by_lines`, `dont_adjust`,
/// `link_max_length` 0, no `layer_id`): the direction is the filler's angle
/// + 90°, in float (`_infill_direction`).
fn fill_rectilinear(ex: &ExPolygon, angle: f32, refpt: Point, spacing: f64, density: f32) -> Vec<Path> {
    let params = LinesParams {
        angle: f64::from(angle + std::f32::consts::FRAC_PI_2),
        refpt,
        spacing,
        overlap: 0.0,
        density: f64::from(density),
        dont_adjust: true,
        monotonic: false,
        dont_connect: false,
        link_max_length: 0.0,
        consistent: None,
    };
    let mut out = Vec::new();
    let _ = fill_by_lines(ex, &params, &mut out);
    out
}

/// `fill_expolygons_generate_paths` (SupportCommon.cpp:465-511) with a
/// `FillRectilinear` or `FillSupportBase` filler.
#[allow(clippy::too_many_arguments)]
fn fill_expolygons_generate_paths(
    dst: &mut Vec<Oriented>,
    expolygons: &[ExPolygon],
    fill: BaseFill,
    angle: f32,
    spacing: f64,
    density: f32,
    role: Role,
    flow: Flow,
    origin: Origin<'_>,
) {
    for ex in expolygons {
        let Some(&at) = ex.contour.first() else { continue };
        let refpt = origin(at);
        let polylines = match fill {
            BaseFill::Rectilinear => fill_rectilinear(ex, angle, refpt, spacing, density),
            BaseFill::SupportBase => {
                let p = SupportBaseParams { angle: angle + std::f32::consts::FRAC_PI_2, refpt, spacing, overlap: 0.0, density };
                fill_support_base(ex, &p)
            }
        };
        append_paths(dst, polylines, role, flow, true);
    }
}

// ---------------------------------------------------------------------------
// Tree branch walls.

/// `shrink_expolygon_with_contour_idx` (SupportCommon.cpp:539-626): the
/// expolygon shrunk by `delta`, every vertex tagged with the ring it was
/// offset from (0 the contour, 1 + i hole i) or -1 where an offset hole cuts
/// the offset contour. clipper2 has no Z fill: the tags are matched by
/// coordinates (a point of the difference that is not a vertex of an offset
/// ring is an intersection). Clipper1's `ShortestEdgeLength = 0.005 delta`
/// (2 µm here) has no clipper2 counterpart and is left out.
fn shrink_expolygon_with_contour_idx(expoly: &ExPolygon, delta: f64) -> Vec<Vec<(Point, i64)>> {
    use std::collections::HashMap;
    let off = |ring: &Path, d: f64| -> Paths {
        clipper2_rust::inflate_paths_64(&vec![ring.clone()], d, clipper2_rust::JoinType::Miter, clipper2_rust::EndType::Polygon, 1.2, 0.0)
    };
    // 1) Offset the outer contour.
    let contours = off(&expoly.contour, -delta);
    if contours.is_empty() {
        // No need to try to offset the holes.
        return Vec::new();
    }
    let mut tags: HashMap<(i64, i64), i64> = HashMap::new();
    for p in contours.iter().flatten() {
        tags.insert((p.x, p.y), 0);
    }
    // 2) Offset the holes one by one (oriented as outer contours, so they grow).
    let mut holes = Paths::new();
    for (i, h) in expoly.holes.iter().enumerate() {
        let mut ring = h.clone();
        if nudl_geom::area(&ring) < 0.0 {
            ring.reverse();
        }
        let grown = off(&ring, delta);
        for p in grown.iter().flatten() {
            tags.insert((p.x, p.y), 1 + i as i64);
        }
        holes.extend(grown);
    }
    // 3) Subtract holes from the contours.
    let result = if holes.is_empty() {
        contours
    } else {
        let output = clipper2_rust::difference_64(&contours, &holes, clipper2_rust::FillRule::NonZero);
        if output.is_empty() {
            // The offsetted holes have eaten up the offsetted outer contour.
            return Vec::new();
        }
        output
    };
    result.into_iter().map(|p| p.into_iter().map(|q| (q, tags.get(&(q.x, q.y)).copied().unwrap_or(-1))).collect()).collect()
}

fn area_ex(polys: &[ExPolygon]) -> f64 {
    polys.iter().map(ExPolygon::area).sum()
}

/// `tree_supports_generate_paths` (SupportCommon.cpp:534-761): each branch
/// island gets one wall (a second one inside on islands over
/// `double_wall_area`); every loop is opened clockwise, an anchor cut from
/// the offset of the same loop one width in is appended, and the whole is
/// reversed so the loop starts with the anchor and runs counter-clockwise.
fn tree_supports_generate_paths(dst: &mut Vec<Entity>, polygons: &Paths, flow: Flow, double_wall_area: f64) {
    let spacing = flow.scaled_spacing();
    // Clip the sheath path to avoid the extruder to get exactly on the first point of the loop.
    let clip_length = spacing * 0.15;
    let anchor_length = spacing * 6.0;
    let w = flow.scaled_width();
    for expoly in closing_ex(polygons, SCALED_EPSILON, SCALED_EPSILON + 0.5 * w) {
        let mut eec: Option<Vec<Oriented>> = None;
        let mut regions_to_draw_inner_wall = vec![expoly.clone()];
        let area = expoly.area();
        if double_wall_area > 0.0 && area > double_wall_area {
            let mut c = Vec::new();
            // Make the tree branch stable by adding another perimeter.
            let level2 = nudl_geom::offset2_ex(std::slice::from_ref(&expoly), -1.5 * w, 0.5 * w, Join::Miter);
            if !level2.is_empty() {
                regions_to_draw_inner_wall = level2.clone();
                // Disable reversal of the path, always start with the anchor, always print CCW.
                append_paths(&mut c, draw_perimeters(&expoly, clip_length), Role::Support, flow, false);
                // Bambu then sets `expoly = level2.front()`, which nothing reads.
            }
            // Don't reorder internal / external loops of the same island.
            eec = Some(c);
        }
        let regions_area = area_ex(&regions_to_draw_inner_wall);
        for expoly in &regions_to_draw_inner_wall {
            // The anchor candidates: one more loop inside, tagged with its source loop.
            let mut anchor_candidates = shrink_expolygon_with_contour_idx(expoly, w);
            // Orient all contours CW.
            for p in &mut anchor_candidates {
                let pts: Path = p.iter().map(|x| x.0).collect();
                if nudl_geom::area(&pts) > 0.0 {
                    p.reverse();
                }
            }
            let mut polylines: Vec<Path> = Vec::with_capacity(expoly.holes.len() + 1);
            for (idx_loop, ring) in std::iter::once(&expoly.contour).chain(expoly.holes.iter()).enumerate() {
                let idx_loop = idx_loop as i64;
                // Open the loop with a seam.
                let mut pl = ring.clone();
                // Orient all contours CW, because the anchor will be added to the end of polyline while we want to start a loop with the anchor.
                if idx_loop == 0 {
                    // It is an outer contour.
                    pl.reverse();
                }
                let Some(&front) = pl.first() else { continue };
                pl.push(front);
                clip_end(&mut pl, clip_length);
                if pl.len() < 2 {
                    continue;
                }
                // Find the foot of the seam point on anchor_candidates. Only pick an anchor point that was created by offsetting the source contour.
                let mut closest: Option<(usize, usize, f64, (f64, f64))> = None;
                let mut d2min = f64::MAX;
                let seam = pl[pl.len() - 1];
                let (sx, sy) = (seam.x as f64, seam.y as f64);
                for (ci, path) in anchor_candidates.iter().enumerate() {
                    let n = path.len();
                    for i in 0..n {
                        let j = (i + 1) % n;
                        let (pi, pj) = (path[i], path[j]);
                        if pi.1 == idx_loop || pj.1 == idx_loop {
                            let (ix, iy) = (pi.0.x as f64, pi.0.y as f64);
                            let (vx, vy) = (pj.0.x as f64 - ix, pj.0.y as f64 - iy);
                            let l2 = vx * vx + vy * vy;
                            let t = (if l2 == 0.0 { 0.0 } else { (vx * (sx - ix) + vy * (sy - iy)) / l2 }).clamp(0.0, 1.0);
                            if (pi.1 == idx_loop || t > EPSILON) && (pj.1 == idx_loop || t < 1.0 - EPSILON) {
                                // Closest point.
                                let fp = (ix + vx * t, iy + vy * t);
                                let d2 = (fp.0 - sx).powi(2) + (fp.1 - sy).powi(2);
                                if d2 < d2min {
                                    d2min = d2;
                                    closest = Some((ci, i, t, fp));
                                }
                            }
                        }
                    }
                }
                // `!shrink_ex({expoly}, -2 w).empty()`: `shrink_ex` with a
                // negative distance grows the island, so the test always
                // holds for an island; kept as that.
                let grows_nonempty = !expoly.contour.is_empty();
                if let Some((ci, closest_point_idx, closest_point_t, cp)) = closest
                    && d2min < (w * 3.0).powi(2)
                    && regions_area + scale_(EPSILON) > area
                    && grows_nonempty
                {
                    // Try to cut an anchor from the closest_contour.
                    // Both closest_contour and pl are CW oriented.
                    pl.push(Point::new(cp.0 as i64, cp.1 as i64));
                    let path = &anchor_candidates[ci];
                    let n = path.len();
                    let mut remaining_length = (anchor_length - (sx - cp.0).hypot(sy - cp.1)).min(polyline_length(&pl) / 12.0);
                    let mut i = closest_point_idx;
                    let mut j = (i + 1) % n;
                    let mut pi = (path[i].0.x as f64, path[i].0.y as f64);
                    let mut pj = (path[j].0.x as f64, path[j].0.y as f64);
                    let mut v = (pj.0 - pi.0, pj.1 - pi.1);
                    let mut l = v.0.hypot(v.1);
                    if remaining_length < (1.0 - closest_point_t) * l {
                        // Just trim the current line.
                        pl.push(Point::new((cp.0 + v.0 * (remaining_length / l)) as i64, (cp.1 + v.1 * (remaining_length / l)) as i64));
                    } else {
                        // Take the rest of the current line, continue with the other lines.
                        pl.push(path[j].0);
                        pi = pj;
                        i = j;
                        while path[i].1 == idx_loop && remaining_length > 0.0 {
                            j = (i + 1) % n;
                            pj = (path[j].0.x as f64, path[j].0.y as f64);
                            v = (pj.0 - pi.0, pj.1 - pi.1);
                            l = v.0.hypot(v.1);
                            if i == closest_point_idx {
                                // Back at the first segment. Most likely this should not happen and we may end the anchor.
                                break;
                            }
                            if remaining_length <= l {
                                pl.push(Point::new((pi.0 + v.0 * (remaining_length / l)) as i64, (pi.1 + v.1 * (remaining_length / l)) as i64));
                                break;
                            }
                            pl.push(path[j].0);
                            remaining_length -= l;
                            i = j;
                            pi = pj;
                        }
                    }
                }
                // Start with the anchor.
                pl.reverse();
                polylines.push(pl);
            }
            match &mut eec {
                Some(c) => append_paths(c, polylines, Role::Support, flow, false),
                None => {
                    let mut v = Vec::new();
                    append_paths(&mut v, polylines, Role::Support, flow, false);
                    dst.extend(v.into_iter().map(Entity::Path));
                }
            }
        }
        if let Some(mut c) = eec {
            // Always start with the internal loop.
            c.reverse();
            if !c.is_empty() {
                dst.push(Entity::Collection(c));
            }
        }
    }
}

/// `fill_expolygons_with_sheath_generate_paths` (SupportCommon.cpp:763-810).
#[allow(clippy::too_many_arguments)]
fn fill_expolygons_with_sheath_generate_paths(
    dst: &mut Vec<Entity>,
    polygons: &Paths,
    fill: BaseFill,
    angle: f32,
    filler_spacing: f64,
    density: f32,
    flow: Flow,
    with_sheath: bool,
    no_sort: bool,
    double_wall_area: f64,
    origin: Origin<'_>,
) {
    if polygons.is_empty() {
        return;
    }
    if with_sheath {
        if density == 0.0 {
            tree_supports_generate_paths(dst, polygons, flow, double_wall_area);
            return;
        }
    } else {
        let mut v = Vec::new();
        fill_expolygons_generate_paths(&mut v, &closing_ex(polygons, SCALED_EPSILON, SCALED_EPSILON), fill, angle, filler_spacing, density, Role::Support, flow, origin);
        dst.extend(v.into_iter().map(Entity::Path));
        return;
    }
    let spacing = flow.scaled_spacing();
    // Clip the sheath path to avoid the extruder to get exactly on the first point of the loop.
    let clip_length = spacing * 0.15;
    for expoly in closing_ex(polygons, SCALED_EPSILON, SCALED_EPSILON + 0.5 * flow.scaled_width()) {
        let mut out = Vec::new();
        append_paths(&mut out, draw_perimeters(&expoly, clip_length), Role::Support, flow, true);
        // Fill in the rest.
        let inner = nudl_geom::offset_ex(std::slice::from_ref(&expoly), f64::from((-0.4 * spacing) as f32), Join::Miter);
        fill_expolygons_generate_paths(&mut out, &inner, fill, angle, filler_spacing, density, Role::Support, flow, origin);
        if no_sort {
            // Don't reorder the skirt and its infills.
            if !out.is_empty() {
                dst.push(Entity::Collection(out));
            }
        } else {
            dst.extend(out.into_iter().map(Entity::Path));
        }
    }
}

// ---------------------------------------------------------------------------
// Cooling and chaining.

/// `polygons_covered_by_width` overlaps the layer's cooling areas
/// (SupportCommon.cpp:1832-1848: such paths get overhang degree 10).
fn overlaps_cooldown(p: &ExtrusionPath, cooldown: &Paths, cooldown_box: (Point, Point)) -> bool {
    let half = scale_(p.width / 2.0);
    let (lo, hi) = nudl_geom::bounds_of(std::slice::from_ref(&p.points));
    let h = half as i64 + 1;
    if lo.x - h > cooldown_box.1.x || hi.x + h < cooldown_box.0.x || lo.y - h > cooldown_box.1.y || hi.y + h < cooldown_box.0.y {
        return false;
    }
    let covered = nudl_geom::offset_polylines(&vec![p.points.clone()], f64::from(half as f32), Join::Square);
    !nudl_geom::intersection(&covered, cooldown).is_empty()
}

/// `chain_and_reorder_extrusion_entities` as `GCode::extrude_support`
/// applies it (GCode.cpp:6113-6178): the entities chained nearest first
/// from `pos` (a path reversed when its far end is nearer and it may be),
/// a collection as one entity from its first to its last path, then its own
/// paths chained again. Returns the paths with their overhang degrees.
fn chain(entities: Vec<(Entity, f64)>, mut pos: Point, out: &mut Vec<(ExtrusionPath, f64)>) -> Point {
    let mut items = entities;
    while !items.is_empty() {
        let mut best = (0usize, f64::MAX, false);
        for (i, (e, _)) in items.iter().enumerate() {
            let (first, last, can_reverse) = match e {
                Entity::Path((p, r)) => (p.first_point(), p.last_point(), *r),
                Entity::Collection(c) => (c[0].0.first_point(), c[c.len() - 1].0.last_point(), false),
            };
            let d = nudl_geom::dist(pos, first);
            if d < best.1 {
                best = (i, d, false);
            }
            if can_reverse {
                let d = nudl_geom::dist(pos, last);
                if d < best.1 {
                    best = (i, d, true);
                }
            }
        }
        let (e, degree) = items.swap_remove(best.0);
        match e {
            Entity::Path((mut p, _)) => {
                if best.2 {
                    p.points.reverse();
                }
                pos = p.last_point();
                out.push((p, degree));
            }
            Entity::Collection(c) => {
                let inner: Vec<(Entity, f64)> = c.into_iter().map(|o| (Entity::Path(o), degree)).collect();
                pos = chain(inner, pos, out);
            }
        }
    }
    pos
}

// ---------------------------------------------------------------------------
// The layer.

/// The support's extrusions on one layer (`generate_support_toolpaths`, the
/// per-layer body :1690-1931, without raft, ironing or loop interfaces),
/// chained for printing, with each path's overhang degree. `first` is the
/// object's first layer (`bottom_z < EPSILON`), `support_layer_id` the
/// number of support layers below, `cooldown` the cooling areas Bambu picks
/// with `support_layer_id`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn toolpaths(
    s: &SupportLayer,
    support_layer_id: usize,
    first: bool,
    cooldown: &Paths,
    layer: Layer,
    cfg: &PrintConfig,
    tree: bool,
    origin: Origin<'_>,
) -> (Vec<ExtrusionPath>, Vec<f64>) {
    let p = Params::new(cfg);
    let mut base_polys = s.base.clone();
    let mut roof = s.roof.clone();
    let mut floor = s.floor.clone();
    // :1712-1730: without top interface layers the contacts print as base;
    // without bottom ones the bottom contacts join the base (one filament:
    // the regions can merge).
    if !p.top_interfaces && !roof.is_empty() {
        base_polys.append(&mut roof);
    }
    if (!p.top_interfaces || cfg.support.interface_bottom_layers == 0) && !floor.is_empty() {
        base_polys.append(&mut floor);
    }

    // Top and bottom contacts, interface layers (:1745-1781). The interface
    // filler is FillRectilinear for `auto`, `rectilinear` and
    // `rectilinear_interlaced`; grid and concentric are not ported and
    // print as rectilinear.
    let extrude_interface = |polys: &Paths, interface_as_base: bool| -> Vec<Entity> {
        if polys.is_empty() {
            return Vec::new();
        }
        let flow = if interface_as_base { p.support_flow } else { p.interface_flow }.with_height(layer.height);
        let angle = if interface_as_base {
            p.angles[support_layer_id % p.angles.len()]
        } else {
            p.interface_angles[support_layer_id % p.interface_angles.len()]
        };
        let density = if interface_as_base { p.support_density } else { p.interface_density };
        let spacing = if interface_as_base { p.support_flow.spacing() } else { p.interface_flow.spacing() };
        let regions = nudl_geom::union_ex(&nudl_geom::offset(polys, CLIPPER_SAFETY_OFFSET, Join::Miter));
        let mut v = Vec::new();
        fill_expolygons_generate_paths(&mut v, &regions, BaseFill::Rectilinear, angle, spacing, density as f32, Role::SupportInterface, flow, origin);
        v.into_iter().map(Entity::Path).collect()
    };
    // The layer's extrusions, in Bambu's order (bottom contact, top contact,
    // interface, base interface, base: :1606-1609; all the same height).
    let mut entities: Vec<Entity> = Vec::new();
    entities.extend(extrude_interface(&floor, !p.bottom_interfaces));
    entities.extend(extrude_interface(&roof, !p.top_interfaces));

    // Base support or flange (:1784-1830).
    if !base_polys.is_empty() {
        let flow = p.support_flow.with_height(layer.height);
        if first {
            // Base flange (the 1st layer).
            let flow = p.first_layer_flow;
            fill_expolygons_with_sheath_generate_paths(
                &mut entities,
                &base_polys,
                BaseFill::Rectilinear,
                p.first_layer_angle,
                flow.spacing(),
                p.raft_first_layer_density as f32,
                flow,
                true,
                true,
                p.double_wall_area,
                origin,
            );
        } else if tree {
            // If the tree supports are too tall, use double wall to make it stronger.
            let double_wall_area = if layer.print_z > 100.0 { 0.1 } else { p.double_wall_area };
            tree_supports_generate_paths(&mut entities, &base_polys, flow, double_wall_area);
        } else {
            fill_expolygons_with_sheath_generate_paths(
                &mut entities,
                &base_polys,
                p.base_fill,
                p.angles[support_layer_id % p.angles.len()],
                p.support_flow.spacing(),
                p.support_density as f32,
                flow,
                p.with_sheath,
                false,
                p.double_wall_area,
                origin,
            );
        }
    }

    // Cooling areas: an entity touching them prints with overhang degree 10.
    let cooldown_box = (!cooldown.is_empty()).then(|| nudl_geom::bounds_of(cooldown));
    let degree_of = |paths: &[&ExtrusionPath]| match cooldown_box {
        Some(b) if paths.iter().any(|q| overlaps_cooldown(q, cooldown, b)) => 10.0,
        _ => 0.0,
    };
    let mut with_degrees: Vec<(Entity, f64)> = Vec::with_capacity(entities.len());
    for e in entities {
        match e {
            Entity::Path(o) => {
                let d = degree_of(&[&o.0]);
                with_degrees.push((Entity::Path(o), d));
            }
            Entity::Collection(c) => {
                // A collection is tested as a whole, then path by path.
                if degree_of(&c.iter().map(|o| &o.0).collect::<Vec<_>>()) > 0.0 {
                    for o in c {
                        let d = degree_of(&[&o.0]);
                        with_degrees.push((Entity::Collection(vec![o]), d));
                    }
                } else {
                    with_degrees.push((Entity::Collection(c), 0.0));
                }
            }
        }
    }
    let mut out = Vec::new();
    chain(with_degrees, Point::new(0, 0), &mut out);
    out.into_iter().unzip()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn cfg() -> PrintConfig {
        PrintConfig::from_raw(&nudl_profile::bundled::a1_standard_pla().unwrap().merged(), nudl_profile::BedType::TexturedPei).unwrap()
    }

    fn square(x: f64, y: f64, side: f64) -> Path {
        vec![point_mm(x, y), point_mm(x + side, y), point_mm(x + side, y + side), point_mm(x, y + side)]
    }

    fn circle(cx: f64, cy: f64, r: f64) -> Path {
        (0..64)
            .map(|k| {
                let a = std::f64::consts::TAU * f64::from(k) / 64.0;
                point_mm(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    }

    fn origin_at(o: Point) -> impl Fn(Point) -> Point {
        move |_| o
    }

    fn layer(i: usize) -> Layer {
        Layer { print_z: 0.2 * (i + 1) as f64, height: 0.2 }
    }

    /// The direction of a straight segment, degrees in [0, 180).
    fn dir(a: Point, b: Point) -> i64 {
        (((b.y - a.y) as f64).atan2((b.x - a.x) as f64).to_degrees().rem_euclid(180.0)).round() as i64 % 180
    }

    /// The direction most of the length runs in.
    fn main_dir(paths: &[ExtrusionPath]) -> i64 {
        let mut by = [0.0f64; 180];
        for w in paths.iter().flat_map(|p| p.points.windows(2)) {
            by[dir(w[0], w[1]) as usize] += nudl_geom::dist(w[0], w[1]);
        }
        by.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0 as i64
    }

    /// Interface lines turn with the support layer counter (not the
    /// object's layer): support angle on even support layers, +90° on odd
    /// ones; they are FillRectilinear's (pulled in half a line, joined along
    /// the boundary into one path on a square).
    #[test]
    fn interface_lines_follow_the_support_layer_id() {
        let cfg = cfg();
        let roof = vec![square(100.0, 100.0, 10.0)];
        let s = SupportLayer { roof, ..SupportLayer::default() };
        let o = origin_at(point_mm(128.0, 128.0));
        let (even, _) = toolpaths(&s, 4, false, &Paths::new(), layer(7), &cfg, true, &o);
        let (odd, _) = toolpaths(&s, 5, false, &Paths::new(), layer(7), &cfg, true, &o);
        assert!(even.iter().all(|p| p.role == Role::SupportInterface));
        assert_eq!(main_dir(&even), 0, "support_angle 0 on support layer 4");
        assert_eq!(main_dir(&odd), 90, "+90° on support layer 5");
        assert_eq!(even.len(), 1, "one zig-zag: {}", even.len());
        // The lines end 0.05 spacing in (the outer offset, `INFILL_OVERLAP_OVER_SPACING`).
        let sp = scale_(Params::new(&cfg).interface_flow.spacing());
        let (lo, hi) = nudl_geom::bounds_of(&even.iter().map(|p| p.points.clone()).collect::<Paths>());
        assert!((lo.x as f64 - (point_mm(100.0, 0.0).x as f64 + 0.05 * sp)).abs() < 20.0, "{lo:?} {hi:?}");
        assert!((hi.x as f64 - (point_mm(110.0, 0.0).x as f64 - 0.05 * sp)).abs() < 20.0, "{lo:?} {hi:?}");
    }

    /// The first layer: a sheath around the island (holes reversed so all
    /// loops run CCW) and dense lines inside at `support_angle + 90°`, with
    /// the first layer's width.
    #[test]
    fn the_first_layer_is_a_sheathed_flange() {
        let cfg = cfg();
        let mut hole = square(105.0, 105.0, 4.0);
        hole.reverse();
        let s = SupportLayer { base: vec![square(100.0, 100.0, 14.0), hole], ..SupportLayer::default() };
        let o = origin_at(point_mm(128.0, 128.0));
        let (paths, degrees) = toolpaths(&s, 0, true, &Paths::new(), Layer { print_z: 0.2, height: 0.2 }, &cfg, true, &o);
        assert_eq!(degrees.len(), paths.len());
        assert!(paths.iter().all(|p| (p.width - cfg.first_layer_line_width).abs() < 1e-6));
        // The 2 sheath loops: closed rings (the end clipped), both CCW.
        let loops: Vec<&ExtrusionPath> = paths.iter().filter(|p| p.points.len() > 4).collect();
        let rings: Vec<&ExtrusionPath> = loops.iter().copied().filter(|p| nudl_geom::dist(p.points[0], p.points[p.points.len() - 1]) < 100_000.0).collect();
        assert_eq!(rings.len(), 2, "{:?}", paths.iter().map(|p| p.points.len()).collect::<Vec<_>>());
        // `draw_perimeters` gives both loops CCW (the hole reversed); the
        // chaining may then reverse either (Bambu appends them reversible).
        let ex = nudl_geom::union_ex(&s.base).remove(0);
        for pl in draw_perimeters(&ex, 1000.0) {
            assert!(nudl_geom::area(&pl) > 0.0, "draw_perimeters runs CCW");
        }
        // The lines inside at 90°.
        let lines: Vec<ExtrusionPath> = paths.iter().filter(|p| !rings.iter().any(|r| std::ptr::eq(*r, *p))).cloned().collect();
        assert_eq!(main_dir(&lines), 90);
    }

    /// An organic branch island: one loop, started with its anchor (the
    /// anchor runs inside the island, ~6 spacings or 1/12 of the loop long)
    /// and running CCW; never reversed by the chaining.
    #[test]
    fn a_branch_wall_starts_with_its_anchor_and_runs_ccw() {
        let cfg = cfg();
        let s = SupportLayer { base: vec![circle(120.0, 120.0, 3.0)], ..SupportLayer::default() };
        let o = origin_at(point_mm(128.0, 128.0));
        let (paths, _) = toolpaths(&s, 3, false, &Paths::new(), layer(3), &cfg, true, &o);
        assert_eq!(paths.len(), 1);
        let pl = &paths[0].points;
        let c = point_mm(120.0, 120.0);
        // The first point is the anchor's end, one width further in than the wall.
        let r_wall = nudl_geom::dist(pl[pl.len() - 1], c);
        let r_anchor = nudl_geom::dist(pl[0], c);
        let w = scale_(cfg.support.line_width);
        assert!((r_wall - r_anchor - w).abs() < 0.1 * w, "{r_wall} {r_anchor}");
        // CCW after the anchor: the signed area of the loop part is positive.
        assert!(nudl_geom::area(&pl[3..].to_vec()) > 0.0);
    }

    /// A wide branch island gets a second wall; the inner loop comes first
    /// (Bambu reverses the double-wall collection), and with no anchor on
    /// either (the inner region is smaller than the island).
    #[test]
    fn a_thick_branch_gets_a_double_wall_inner_first() {
        let cfg = cfg();
        // impact strength 13.8 mm: islands over pi/4 * 13.8^2 = 150 mm^2.
        let s = SupportLayer { base: vec![circle(120.0, 120.0, 8.0)], ..SupportLayer::default() };
        let o = origin_at(point_mm(128.0, 128.0));
        let (paths, _) = toolpaths(&s, 3, false, &Paths::new(), layer(3), &cfg, true, &o);
        assert_eq!(paths.len(), 2);
        let c = point_mm(120.0, 120.0);
        let r = |p: &ExtrusionPath| nudl_geom::dist(p.points[0], c);
        assert!(r(&paths[0]) < r(&paths[1]), "inner loop first");
        // No anchor on the inner loop: every point at the same radius.
        let rs: Vec<f64> = paths[0].points.iter().map(|q| nudl_geom::dist(*q, c)).collect();
        let (mn, mx) = rs.iter().fold((f64::MAX, f64::MIN), |a, &x| (a.0.min(x), a.1.max(x)));
        assert!(mx - mn < 0.2 * scale_(cfg.support.line_width), "{mn} {mx}");
        // Over 100 mm high every branch gets 2 walls.
        let s2 = SupportLayer { base: vec![circle(120.0, 120.0, 3.0)], ..SupportLayer::default() };
        let (tall, _) = toolpaths(&s2, 3, false, &Paths::new(), Layer { print_z: 120.0, height: 0.2 }, &cfg, true, &o);
        assert_eq!(tall.len(), 2);
    }

    /// Normal supports: the base filled by FillSupportBase at the support
    /// angle on every layer (vertical lines joined along the boundary).
    #[test]
    fn normal_support_base_uses_the_support_base_filler() {
        let cfg = cfg();
        let s = SupportLayer { base: vec![square(100.0, 100.0, 20.0)], ..SupportLayer::default() };
        let o = origin_at(point_mm(128.0, 128.0));
        let (a, _) = toolpaths(&s, 4, false, &Paths::new(), layer(4), &cfg, false, &o);
        let (b, _) = toolpaths(&s, 5, false, &Paths::new(), layer(5), &cfg, false, &o);
        assert!(!a.is_empty());
        assert_eq!(main_dir(&a), 0);
        assert_eq!(main_dir(&b), 0, "the base does not turn");
        let expected = Params::new(&cfg).base_fill;
        assert_eq!(expected, BaseFill::SupportBase);
    }

    /// A path over a cooling area gets overhang degree 10, others 0.
    #[test]
    fn paths_over_cooling_areas_get_degree_ten() {
        let cfg = cfg();
        let s = SupportLayer { base: vec![circle(120.0, 120.0, 3.0), circle(140.0, 120.0, 3.0)], ..SupportLayer::default() };
        let o = origin_at(point_mm(128.0, 128.0));
        let cool = vec![circle(140.0, 120.0, 2.9)];
        let (paths, degrees) = toolpaths(&s, 3, false, &cool, layer(3), &cfg, true, &o);
        assert_eq!(paths.len(), 2);
        for (p, d) in paths.iter().zip(&degrees) {
            let near = nudl_geom::dist(p.points[0], point_mm(140.0, 120.0)) < scale_(5.0);
            assert_eq!(*d, if near { 10.0 } else { 0.0 });
        }
    }

    #[test]
    fn clip_end_as_libslic3r() {
        let mut pl = vec![Point::new(0, 0), Point::new(10, 0), Point::new(10, 10)];
        clip_end(&mut pl, 4.0);
        assert_eq!(pl, vec![Point::new(0, 0), Point::new(10, 0), Point::new(10, 6)]);
    }
}
