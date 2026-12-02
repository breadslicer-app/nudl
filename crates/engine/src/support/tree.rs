//! Bambu's organic tree support (`TreeSupport3D.cpp`): tips under the
//! overhangs, influence areas propagated down and merged, one node per
//! influence area, branches drawn around the nodes.

use std::collections::HashSet;

use nudl_geom::{Join, Path, Paths, Point, scaled};
use nudl_profile::PrintConfig;
use rayon::prelude::*;

use super::volumes::{Speed, VolumeSettings, Volumes};
use super::{Layer, SupportLayer, area, inside, move_inside_if_outside, tiny_area};

/// Bambu's `TreeSupportSettings` for this print, in integer units (as f64).
#[derive(Clone, Debug)]
pub(crate) struct Settings {
    pub(crate) branch_r: f64,
    pub(crate) min_r: f64,
    pub(crate) max_move: f64,
    pub(crate) max_move_slow: f64,
    pub(crate) tip_layers: usize,
    pub(crate) r_inc: f64,
    pub(crate) inc_until_r: f64,
    pub(crate) inc_until_layer: usize,
    pub(crate) xy: f64,
    pub(crate) xy_min: f64,
    pub(crate) bp_inc: f64,
    pub(crate) layer_start_bp: i64,
    pub(crate) z_top: usize,
    pub(crate) z_bottom: usize,
    pub(crate) roof_layers: usize,
    pub(crate) floor_layers: usize,
    pub(crate) min_dtt_to_model: usize,
    pub(crate) max_to_model_inc: f64,
    pub(crate) rests_on_model: bool,
    /// The flow spacing of the lines the tips are placed on (mm), and their
    /// density under a roof (the interface's) and without one (the tree
    /// branch distance's).
    pub(crate) tip_spacing: f64,
    pub(crate) roof_density: f64,
    /// `scaled<float>(spacing) / (scaled<float>(spacing) +
    /// float(support_tree_branch_distance))`, in float as Bambu computes it
    /// (TreeSupport3D.cpp:700).
    pub(crate) base_density: f32,
    /// The tip filler without a roof (`SupportParameters::base_fill_pattern`,
    /// SupportParameters.hpp:167-170) and under one (`interface_fill_pattern`,
    /// :171).
    pub(crate) base_pattern: TipPattern,
    pub(crate) roof_pattern: TipPattern,
    /// `SupportParameters::base_angle`, radians.
    pub(crate) base_angle: f64,
    pub(crate) connect_length: f64,
    pub(crate) min_roof_area: f64,
    pub(crate) resolution: f64,
    /// The support's line width.
    pub(crate) line_w: f64,
}

impl Settings {
    pub(crate) fn new(cfg: &PrintConfig) -> Self {
        let s = &cfg.support;
        let sc = |mm: f64| scaled(mm) as f64;
        let layer_h = sc(cfg.layer_height);
        let line_w = sc(s.line_width);
        let branch_r = (sc(s.tree_branch_diameter) / 2.0).floor();
        let min_r = sc(0.8 / 2.0).min(branch_r);
        let angle = s.tree_branch_angle.to_radians().clamp(0.0, std::f64::consts::FRAC_PI_2 - 1e-6);
        let angle_slow = 25f64.to_radians().clamp(0.0, angle - 1e-6);
        let max_move = (angle.tan() * layer_h).trunc();
        let max_move_slow = (angle_slow.tan() * layer_h).trunc();
        // Integer division as Bambu's coord_t arithmetic does.
        let tip_layers = (((branch_r - min_r) as i64) / ((line_w / 3.0) as i64)).max((branch_r as i64) / (layer_h as i64)) as usize;
        let tip_layers = tip_layers.max(1);
        let r_inc = s.tree_branch_diameter_angle.to_radians().clamp(0.0, std::f64::consts::FRAC_PI_2 - 1e-6).tan() * layer_h;
        let xy = sc(s.object_xy_distance.max(0.01));
        let xy_overhang = xy.min(0.5 * sc(cfg.outer_wall_line_width));
        let xy_min = xy.min(xy_overhang);
        let bp_r = sc(7.5) / 2.0;
        let bp_inc = (0.7f64.tan() * layer_h).min(0.5 * line_w);
        // Interface flow: the support line width at the layer height.
        let iface_spacing = line_w - layer_h * (1.0 - std::f64::consts::FRAC_PI_4);
        let iface_density = (iface_spacing / (sc(s.interface_spacing) + iface_spacing)).min(1.0);
        let base_spacing = iface_spacing;
        let branch_distance = sc(s.tree_branch_distance);
        // `SupportParameters::support_density` (SupportParameters.hpp:117-118).
        let support_density = {
            let sp = base_spacing / nudl_geom::SCALE;
            (sp / (s.base_pattern_spacing + sp)).min(1.0)
        };
        Self {
            branch_r,
            min_r,
            max_move,
            max_move_slow,
            tip_layers,
            r_inc,
            inc_until_r: branch_r,
            inc_until_layer: tip_layers,
            xy,
            xy_min,
            bp_inc,
            layer_start_bp: ((bp_r - branch_r) / bp_inc) as i64,
            z_top: (sc(s.top_z_distance) / layer_h).round() as usize,
            // `SlicingParameters::gap_object_support`: the top distance when
            // the bottom one is not above 0 (Slicing.cpp:115-118).
            z_bottom: (sc(if s.bottom_z_distance > 0.0 { s.bottom_z_distance } else { s.top_z_distance }) / layer_h).round() as usize,
            roof_layers: s.interface_top_layers as usize,
            // `TreeSupportSettings::support_floor_layers`: the raw
            // `support_interface_bottom_layers` (TreeSupportCommon.hpp:75);
            // bottom contacts only when it is > 0 (TreeSupport3D.cpp:4524).
            floor_layers: usize::try_from(s.interface_bottom_layers).unwrap_or(0),
            min_dtt_to_model: (sc(1.0) / layer_h).ceil() as usize,
            max_to_model_inc: sc(1.0) / 2.0,
            rests_on_model: !s.on_build_plate_only,
            tip_spacing: iface_spacing / nudl_geom::SCALE,
            roof_density: iface_density,
            base_density: {
                let sp = (base_spacing / nudl_geom::SCALE / 0.000_001) as f32;
                sp / (sp + branch_distance as i64 as f32)
            },
            base_pattern: if s.base_pattern == "lightning" {
                // `ipLightning`: a filler without a generator draws nothing.
                TipPattern::None
            } else if support_density > 0.95 || s.tree_wall_count > 0 {
                // `support_density > 0.95 || with_sheath`, `with_sheath` as
                // set at construction (`tree_support_wall_count > 0`).
                TipPattern::Rectilinear
            } else {
                TipPattern::SupportBase
            },
            roof_pattern: if iface_density > 0.95 { TipPattern::Rectilinear } else { TipPattern::SupportBase },
            base_angle: f64::from((s.angle as f32).to_radians()),
            connect_length: line_w * 100.0 / 30.0 + (2.0 * min_r - line_w).max(0.0),
            min_roof_area: sc(1.0) * sc(1.0),
            resolution: sc(cfg.resolution),
            line_w,
        }
    }

    /// `getRadius` (TreeSupportCommon.hpp:541-548): the tip part in integer
    /// (coord_t x size_t) arithmetic, the whole truncated to coord_t.
    fn radius_at(&self, dtt: usize, efi: f64) -> f64 {
        let base = if dtt <= self.tip_layers {
            (self.min_r as i64 + (self.branch_r - self.min_r) as i64 * dtt as i64 / self.tip_layers as i64) as f64
        } else {
            self.branch_r + (dtt - self.tip_layers) as f64 * self.r_inc
        };
        (base + efi * (self.bp_inc - self.r_inc).max(0.0)).trunc()
    }

    /// `recommendedMinRadius`: wider feet near the bed.
    fn recommended_min_radius(&self, layer: usize) -> f64 {
        let widened = self.layer_start_bp as f64 - layer as f64;
        if widened > 0.0 { (self.branch_r + widened * self.bp_inc).trunc() } else { 0.0 }
    }

    fn effective_dtt(&self, st: &State) -> usize {
        if st.eff < self.inc_until_layer { st.dtt.min(self.inc_until_layer) } else { st.eff }
    }

    /// The radius drawn (`support_element_radius`).
    fn radius(&self, st: &State) -> f64 {
        self.radius_at(self.effective_dtt(st), st.efi)
    }

    /// The radius checked against the part (`support_element_collision_radius`).
    fn collision_radius(&self, st: &State) -> f64 {
        self.radius_at(st.eff, st.efi)
    }
}

/// `SupportElementState`.
#[derive(Clone, Debug)]
struct State {
    target_height: usize,
    next_position: Point,
    layer: usize,
    /// `effective_radius_height`.
    eff: usize,
    /// `distance_to_top`.
    dtt: usize,
    to_bp: bool,
    gracious: bool,
    /// `elephant_foot_increases`.
    efi: f64,
    use_min_xy: bool,
    supports_roof: bool,
    dont_move_until: usize,
    can_use_safe: bool,
    increased_to_model_radius: f64,
    result: Option<Point>,
    marked: bool,
    deleted: bool,
}

#[derive(Clone, Debug)]
struct Element {
    st: State,
    /// Indices into the layer above.
    parents: Vec<u32>,
    area: Paths,
}

/// An element on its way down one layer, before merging.
#[derive(Clone, Debug)]
struct Merging {
    st: State,
    parents: Vec<u32>,
    influence: Paths,
    to_bp: Paths,
    to_model: Paths,
    bbox: (Point, Point),
}

fn circle(c: Point, r: f64, n: usize) -> Path {
    (0..n)
        .map(|k| {
            let a = std::f64::consts::TAU * k as f64 / n as f64;
            Point::new(c.x + (r * a.cos()).round() as i64, c.y + (r * a.sin()).round() as i64)
        })
        .collect()
}

fn bbox_of(paths: &Paths) -> (Point, Point) {
    nudl_geom::bounds_of(paths)
}

fn grown(paths: &Paths, by: f64) -> Paths {
    if by <= 0.0 || paths.is_empty() {
        return paths.clone();
    }
    // Bambu simplifies grown influence areas by 0.025 mm
    // (`polygons_simplify(increased, 0.025)`); round joins would otherwise
    // pile up vertices layer after layer.
    nudl_geom::simplify(&nudl_geom::offset(paths, by, Join::Round), scaled(0.025) as f64, true)
}

/// The filler `generate_support_infill_lines` creates for tips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TipPattern {
    /// `ipRectilinear`: `FillRectilinear`, turned 90° on odd layers.
    Rectilinear,
    /// `ipSupportBase`: `FillSupportBase` (lines joined by
    /// `connect_base_support`), the same angle on every layer.
    SupportBase,
    /// `ipLightning` without a generator: no lines.
    None,
}

/// The lines tips are placed on (`generate_support_infill_lines`,
/// TreeSupport3D.cpp:648-728): Bambu fills each region with the base or
/// interface filler (`TipPattern`; honeycomb is not ported and takes the
/// density rule instead), `layer_id = layer_idx`, at the interface's density
/// under a roof, else at the branch distance. The roof's angle is always
/// -45° (Bambu's `interface_angle + (layer_idx & 1) ? ...` takes the sum as
/// the condition), the base's `support_angle`; the pattern is centred on each
/// region (the filler has no bounding box, `_infill_direction`).
fn tip_lines(s: &Settings, area: &Paths, roof: bool, layer_idx: usize) -> Vec<Path> {
    use crate::fill::rectilinear::{LinesParams, SupportBaseParams, fill_by_lines, fill_support_base};
    let pattern = if roof { s.roof_pattern } else { s.base_pattern };
    if pattern == TipPattern::None {
        return Vec::new();
    }
    // `SupportParameters::base_angle`: the profile's `support_angle`.
    let angle = if roof { -std::f64::consts::FRAC_PI_4 } else { s.base_angle };
    // `fill_params.density`, a float.
    let density = if roof { s.roof_density as f32 } else { s.base_density };
    // `_infill_direction` (FillBase.cpp:199-240), in float: the filler's
    // angle, + `_layer_angle(layer_id)` (90° on odd layers for
    // FillRectilinear, FillBase.hpp:207; 0 for FillSupportBase), + 90°.
    let mut direction = angle as f32;
    if pattern == TipPattern::Rectilinear && layer_idx & 1 == 1 {
        direction += std::f32::consts::FRAC_PI_2;
    }
    direction += std::f32::consts::FRAC_PI_2;
    let mut out = Vec::new();
    for ex in nudl_geom::union_ex(area) {
        let (lo, hi) = nudl_geom::bounds_of(std::slice::from_ref(&ex.contour));
        let refpt = Point::new((lo.x + hi.x) / 2, (lo.y + hi.y) / 2);
        match pattern {
            TipPattern::Rectilinear => {
                let params = LinesParams {
                    angle: f64::from(direction),
                    refpt,
                    spacing: s.tip_spacing,
                    overlap: 0.0,
                    density: f64::from(density),
                    dont_adjust: true,
                    monotonic: false,
                    dont_connect: false,
                    link_max_length: 0.0,
                    consistent: None,
                };
                let _ = fill_by_lines(&ex, &params, &mut out);
            }
            TipPattern::SupportBase => {
                let params = SupportBaseParams { angle: direction, refpt, spacing: s.tip_spacing, overlap: 0.0, density };
                out.extend(fill_support_base(&ex, &params));
            }
            TipPattern::None => {}
        }
    }
    out
}

/// `polyline_sample_next_point_at_distance`.
fn sample_next(pl: &[Point], start: Point, start_idx: usize, dist: f64) -> Option<(Point, usize)> {
    let dist2 = dist * dist;
    let eps = scaled(0.01) as f64;
    for i in start_idx + 1..pl.len() {
        let p1 = pl[i];
        let d1 = ((p1.x - start.x) as f64).powi(2) + ((p1.y - start.y) as f64).powi(2);
        if d1 >= dist2.trunc() {
            let p0 = pl[i - 1];
            let v = ((p1.x - p0.x) as f64, (p1.y - p0.y) as f64);
            let l2v = v.0 * v.0 + v.1 * v.1;
            if l2v < eps * eps {
                let c = Point::new((p0.x + p1.x) / 2, (p0.y + p1.y) / 2);
                if (nudl_geom::dist(start, c) - dist).abs() < eps {
                    return Some((c, i - 1));
                }
                continue;
            }
            let p0f = ((start.x - p0.x) as f64, (start.y - p0.y) as f64);
            let k = (p0f.0 * v.0 + p0f.1 * v.1) / l2v;
            let foot = (v.0 * k, v.1 * k);
            let xf = (p0f.0 - foot.0, p0f.1 - foot.1);
            let l2_from_line = xf.0 * xf.0 + xf.1 * xf.1;
            let l2i = dist2 - l2_from_line;
            // libslic3r's `SCALED_EPSILON` (100 nm).
            if l2i > -100.0 {
                let l2i = l2i.max(0.0);
                let r = (v.0 - foot.0, v.1 - foot.1);
                if r.0 * r.0 + r.1 * r.1 >= l2i {
                    let t = (l2i / l2v).sqrt();
                    let p = Point::new(p0.x + (foot.0 + v.0 * t) as i64, p0.y + (foot.1 + v.1 * t) as i64);
                    return Some((p, i - 1));
                }
            }
        }
    }
    None
}

/// `ensure_maximum_distance_polyline`: points along each polyline, each
/// at least `distance` from every point already taken on it (so a zig-zag
/// gets them about `distance` apart in both directions), at least
/// `min_points` (the distance shrinks by 10% until they fit); a closed
/// polyline starts at one of its two farthest vertices and takes the other.
fn sample_lines(input: &[Path], distance: f64, min_points: usize) -> Vec<Vec<Point>> {
    let mut out = Vec::new();
    for part in input {
        if part.is_empty() {
            continue;
        }
        let mut part = part.clone();
        let len = nudl_geom::length(&part, false);
        let mut line: Vec<Point> = Vec::new();
        let mut current = distance.max(scaled(0.1) as f64);
        if len < 2.0 * distance && min_points <= 1 {
            line.push(point_at(&part, len / 2.0));
        } else {
            let mut end = part.len() - 1;
            if part.first() == part.last() && part.len() > 1 {
                let (mut si, mut ei, mut best) = (0usize, 0usize, 0i128);
                for a in 0..part.len() - 1 {
                    for b in 0..part.len() - 1 {
                        let d = ((part[a].x - part[b].x) as i128).pow(2) + ((part[a].y - part[b].y) as i128).pow(2);
                        if d > best {
                            (si, ei, best) = (a, b, d);
                        }
                    }
                }
                let n = part.len();
                part[..n - 1].rotate_left(si);
                part[n - 1] = part[0];
                end = (n + ei - si - 1) % (n - 1);
            }
            while line.len() < min_points.max(1) && current >= scaled(0.1) as f64 {
                line.clear();
                let mut cur = part[0];
                line.push(part[0]);
                if min_points > 1 || nudl_geom::dist(part[0], part[end]) > current {
                    line.push(part[end]);
                }
                let mut idx = 0usize;
                let mut next_d = current;
                while let Some((np, ni)) = sample_next(&part, cur, idx, next_d) {
                    let mind = line.iter().map(|&p| nudl_geom::dist(p, np)).fold(f64::MAX, f64::min);
                    if mind >= current {
                        line.push(np);
                        cur = np;
                        idx = ni;
                        next_d = current;
                    } else {
                        if cur == np {
                            if next_d > 2.0 * current {
                                break;
                            }
                            next_d += current;
                            continue;
                        }
                        next_d = (current - mind).max(scaled(0.1) as f64);
                        cur = np;
                        idx = ni;
                    }
                }
                current *= 0.9;
            }
        }
        out.push(line);
    }
    out
}

fn point_at(line: &Path, at: f64) -> Point {
    let mut left = at;
    for w in line.windows(2) {
        let d = nudl_geom::dist(w[0], w[1]);
        if left <= d && d > 0.0 {
            let t = left / d;
            return Point::new(
                w[0].x + ((w[1].x - w[0].x) as f64 * t).round() as i64,
                w[0].y + ((w[1].y - w[0].y) as f64 * t).round() as i64,
            );
        }
        left -= d;
    }
    line[line.len() - 1]
}

/// Line status of a tip (`LineStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    BedSafe,
    Bed,
    ModelGraciousSafe,
    ModelGracious,
    Model,
}

struct Tips<'a> {
    s: &'a Settings,
    v: &'a Volumes,
    elements: Vec<Vec<Element>>,
    roofs: Vec<Vec<Paths>>,
    seen: Vec<HashSet<(i64, i64)>>,
}

impl Tips<'_> {
    fn status(&self, p: Point, layer: usize) -> Option<Status> {
        let s = self.s;
        if !inside(self.v.avoidance(s.min_r, layer, Speed::FastSafe, false, true), p) {
            Some(Status::BedSafe)
        } else if !inside(self.v.avoidance(s.min_r, layer, Speed::Fast, false, true), p) {
            Some(Status::Bed)
        } else if s.rests_on_model && !inside(self.v.avoidance(s.min_r, layer, Speed::FastSafe, true, true), p) {
            Some(Status::ModelGraciousSafe)
        } else if s.rests_on_model && !inside(self.v.avoidance(s.min_r, layer, Speed::Fast, true, true), p) {
            Some(Status::ModelGracious)
        } else if s.rests_on_model && !inside(self.v.collision(s.min_r, layer, true), p) {
            Some(Status::Model)
        } else {
            None
        }
    }

    fn add_tip(&mut self, p: Point, layer: usize, status: Status, roof: bool, dont_move_until: usize) {
        // `p / ((min_radius + 1) / 10)` in coord_t (TreeSupport3D.cpp:845).
        let cell = ((self.s.min_r as i64 + 1) / 10).max(1);
        let key = (p.x / cell, p.y / cell);
        if !self.seen[layer].insert(key) {
            return;
        }
        let to_bp = matches!(status, Status::BedSafe | Status::Bed);
        let st = State {
            target_height: layer,
            next_position: p,
            layer,
            eff: 0,
            dtt: 0,
            to_bp,
            gracious: to_bp || matches!(status, Status::ModelGraciousSafe | Status::ModelGracious),
            efi: 0.0,
            use_min_xy: self.s.xy > self.s.xy_min,
            supports_roof: roof,
            dont_move_until,
            can_use_safe: matches!(status, Status::BedSafe | Status::ModelGraciousSafe),
            increased_to_model_radius: 0.0,
            result: Some(p),
            marked: false,
            deleted: false,
        };
        let area = vec![circle(p, scaled(0.01) as f64, 25)];
        self.elements[layer].push(Element { st, parents: Vec::new(), area });
    }

    fn forbidden(&self, layer: usize) -> Paths {
        let c = self.v.collision(self.s.min_r, layer, true);
        nudl_geom::offset(c, scaled(0.005) as f64, Join::Miter)
    }

    /// `sample_overhang_area`.
    fn sample(&mut self, mut area_p: Paths, large_roof: bool, layer: usize) {
        let s = self.s.clone();
        let mut dtt_roof = 0usize;
        let mut lines: Option<(Vec<Vec<Point>>, usize)> = None;
        if large_roof {
            let mut added: Vec<Paths> = Vec::new();
            let mut last = area_p.clone();
            while dtt_roof < s.roof_layers && layer > dtt_roof {
                let forbidden = self.forbidden(layer - (dtt_roof + 1));
                let next = nudl_geom::difference(&area_p, &forbidden);
                if area(&next) < s.min_roof_area {
                    if dtt_roof > 0 {
                        let at = layer - (dtt_roof - 1);
                        // `generate_roof_lines(last_overhang, layer_idx - dtt_before)`.
                        let ls = sample_lines(&tip_lines(&s, &last, true, at), s.connect_length, 1);
                        lines = Some((ls, at));
                    }
                    break;
                }
                added.push(area_p.clone());
                last = std::mem::replace(&mut area_p, next);
                dtt_roof += 1;
            }
            for (k, roof) in added.into_iter().enumerate() {
                self.roofs[layer - k].push(roof);
            }
        }
        let insert_layer = layer - dtt_roof;
        let points: Vec<Vec<Point>> = match lines {
            Some((ls, _)) => ls,
            None => {
                let supports_roof = dtt_roof > 0;
                let continuous = !supports_roof && large_roof;
                // `layer_idx - layer_generation_dtt`, `layer_generation_dtt =
                // max(dtt_roof, 1) - 1` (TreeSupport3D.cpp:1041, :1064).
                let lines = tip_lines(&s, &area_p, supports_roof, layer - (dtt_roof.max(1) - 1));
                let mut pts = sample_lines(&lines, if continuous { s.min_r / 2.0 } else { s.connect_length }, 1);
                let count: usize = pts.iter().map(Vec::len).sum();
                let perimeter: f64 = area_p.iter().map(|r| nudl_geom::length(r, true)).sum();
                let min_points = ((perimeter / s.connect_length) as usize).clamp(1, 3);
                if count <= min_points {
                    let rings: Vec<Path> = area_p
                        .iter()
                        .map(|r| {
                            let mut l = r.clone();
                            if let Some(&f) = r.first() {
                                l.push(f);
                            }
                            l
                        })
                        .collect();
                    pts = sample_lines(&rings, s.connect_length, min_points);
                }
                pts
            }
        };
        if insert_layer == 0 {
            return;
        }
        let roof = dtt_roof > 0;
        let dont_move = if s.roof_layers > 0 { s.roof_layers - dtt_roof } else { 0 };
        for line in points {
            for p in line {
                if let Some(status) = self.status(p, insert_layer) {
                    self.add_tip(p, insert_layer, status, roof, dont_move);
                }
            }
        }
    }
}

/// One `AreaIncreaseSettings`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Increase {
    speed: Speed,
    distance: f64,
    increase_radius: bool,
    no_error: bool,
    use_min: bool,
    moving: bool,
}

/// `increase_single_area`. Returns the new state with its areas.
#[allow(clippy::too_many_arguments)]
fn increase_single(
    s: &Settings,
    v: &Volumes,
    set: &Increase,
    layer: usize,
    parent: &Element,
    relevant: &Paths,
) -> Option<(State, Paths, Paths, Paths)> {
    let mut cur = parent.st.clone();
    cur.dtt += 1;
    cur.layer -= 1;
    cur.result = None;
    if set.increase_radius {
        cur.eff += 1;
    }
    let mut radius = s.collision_radius(&cur);
    let increased = if set.moving { relevant.clone() } else { parent.area.clone() };
    let below = layer - 1;
    let mut to_model = Paths::new();
    // Every layer merges, so both are always worked out.
    let mut to_bp = nudl_geom::difference(&increased, v.avoidance(radius, below, set.speed, false, set.use_min));
    if !cur.to_bp && area(&to_bp) > tiny_area() {
        cur.to_bp = true;
    }
    if s.rests_on_model {
        to_model = nudl_geom::difference(&increased, v.avoidance(radius, below, set.speed, true, set.use_min));
        if !cur.gracious {
            if area(&to_model) >= tiny_area() {
                cur.gracious = true;
            } else {
                to_model = nudl_geom::difference(&increased, v.collision(radius, below, set.use_min));
            }
        }
    }
    let check = |cur: &State, to_bp: &Paths, to_model: &Paths| if cur.to_bp { area(to_bp) } else { area(to_model) };
    // increase_single_area (TreeSupport3D.cpp:1520-1587): the radius
    // catch-up and the wider feet near the bed.
    if set.increase_radius && check(&cur, &to_bp, &to_model) > tiny_area() {
        let valid_with = |cur: &State, radius: f64, next: f64| -> bool {
            if v.ceil_radius(next, set.use_min) <= v.ceil_radius(radius, set.use_min) {
                return true;
            }
            let data = if cur.to_bp {
                nudl_geom::difference(&increased, v.avoidance(next, below, set.speed, false, set.use_min))
            } else if s.rests_on_model {
                nudl_geom::difference(
                    &increased,
                    if cur.gracious { v.avoidance(next, below, set.speed, true, set.use_min) } else { v.collision(next, below, set.use_min) },
                )
            } else {
                Paths::new()
            };
            area(&data) > tiny_area()
        };
        let ceil_before = v.ceil_radius(radius, set.use_min);
        if s.collision_radius(&cur) < s.inc_until_r && s.collision_radius(&cur) < s.radius(&cur) {
            let target = s.radius(&cur).min(s.inc_until_r);
            let mut current_ceil = v.radius_next_ceil(radius, set.use_min);
            while current_ceil < target && valid_with(&cur, radius, v.radius_next_ceil(current_ceil + 1.0, set.use_min)) {
                current_ceil = v.radius_next_ceil(current_ceil + 1.0, set.use_min);
            }
            let mut eff = cur.eff;
            while eff + 1 < cur.dtt && s.radius_at(eff + 1, cur.efi) <= current_ceil && s.radius_at(eff + 1, cur.efi) <= s.radius(&cur) {
                eff += 1;
            }
            cur.eff = eff;
        }
        radius = s.collision_radius(&cur);
        let foot = (s.bp_inc - s.r_inc).max(0.0).trunc();
        let planned = ((s.recommended_min_radius(below) - s.radius(&cur)) / foot).min(1.0);
        if planned > 0.0
            && cur.to_bp
            && s.radius(&cur) >= s.branch_r
            && s.radius(&cur) >= s.inc_until_r
            && valid_with(&cur, radius, s.radius_at(cur.eff, cur.efi + planned))
        {
            cur.efi += planned;
            radius = s.collision_radius(&cur);
        }
        if ceil_before != v.ceil_radius(radius, set.use_min) {
            if cur.to_bp {
                to_bp = nudl_geom::difference(&increased, v.avoidance(radius, below, set.speed, false, set.use_min));
            }
            // Every layer merges (`mergelayer`), so the model side is redone too.
            if s.rests_on_model {
                to_model = nudl_geom::difference(
                    &increased,
                    if cur.gracious { v.avoidance(radius, below, set.speed, true, set.use_min) } else { v.collision(radius, below, set.use_min) },
                );
            }
        }
    }
    (check(&cur, &to_bp, &to_model) > tiny_area()).then_some((cur, to_bp, to_model, increased))
}

/// `increase_areas_one_layer` for one element.
fn increase_one(s: &Settings, v: &Volumes, layer: usize, idx: usize, parent: &Element) -> Option<Merging> {
    let elem_dtt = parent.st.dtt + 1;
    let radius_parent = s.collision_radius(&parent.st);
    let ceiled_parent = v.ceil_radius(radius_parent, parent.st.use_min_xy);
    let projected = s.radius_at(parent.st.eff + 1, parent.st.efi);
    let projected_delta = projected - radius_parent;
    let mut extra_speed = 5.0;
    let mut extra_slow = 0.0;
    if ceiled_parent == v.ceil_radius(projected, parent.st.use_min_xy) || projected < s.inc_until_r {
        extra_speed += projected_delta;
    } else {
        extra_slow += projected_delta.min((s.max_move + extra_speed) - (s.max_move_slow + extra_slow));
    }
    if s.layer_start_bp > layer as i64 && s.recommended_min_radius(layer - 1) < s.radius_at(parent.st.eff + 1, parent.st.efi) {
        if ceiled_parent == v.ceil_radius(s.radius_at(parent.st.eff + 1, parent.st.efi + 1.0), parent.st.use_min_xy) {
            extra_speed += s.bp_inc;
        } else {
            extra_slow += s.bp_inc.min(s.max_move - (s.max_move_slow + extra_slow));
        }
    }
    let fast = s.max_move + extra_speed;
    let slow = s.max_move_slow + extra_speed + extra_slow;
    let mut order: Vec<Increase> = Vec::new();
    let push = |o: &mut Vec<Increase>, i: Increase| {
        if !o.contains(&i) {
            o.push(i);
        }
    };
    let st = &parent.st;
    let inc = |speed, distance, increase_radius, moving| Increase { speed, distance, increase_radius, no_error: true, use_min: false, moving };
    if !st.can_use_safe {
        push(&mut order, inc(Speed::Slow, slow, true, false));
        if elem_dtt < s.tip_layers.div_ceil(2) {
            push(&mut order, inc(Speed::Fast, slow, true, false));
        }
        push(&mut order, inc(Speed::FastSafe, fast, true, false));
        push(&mut order, inc(Speed::FastSafe, fast, false, true));
        push(&mut order, inc(Speed::Fast, fast, false, true));
    } else {
        push(&mut order, inc(Speed::Slow, slow, true, true));
        push(&mut order, inc(Speed::Slow, slow, false, true));
        if elem_dtt < s.tip_layers {
            push(&mut order, inc(Speed::FastSafe, slow, true, true));
        }
        push(&mut order, inc(Speed::FastSafe, fast, true, true));
        push(&mut order, inc(Speed::FastSafe, fast, false, true));
    }
    if st.use_min_xy {
        order = order.into_iter().flat_map(|i| [i, Increase { use_min: true, ..i }]).collect();
    }
    if st.to_bp || (st.gracious && nudl_geom::intersection(&parent.area, v.placeable(s.collision_radius(st), layer)).is_empty()) {
        push(&mut order, Increase { speed: Speed::Fast, distance: fast, increase_radius: false, no_error: false, use_min: st.use_min_xy, moving: true });
    }
    if elem_dtt < st.dont_move_until && st.can_use_safe {
        order.insert(0, Increase { speed: Speed::Slow, distance: 0.0, increase_radius: true, no_error: true, use_min: false, moving: false });
    }
    let mut offset_slow: Option<Paths> = None;
    let mut offset_fast: Option<Paths> = None;
    for set in &order {
        let relevant = if !set.no_error {
            grown(&parent.area, (s.max_move + extra_speed) * 1.5)
        } else if !set.moving {
            parent.area.clone()
        } else if set.distance == slow {
            offset_slow.get_or_insert_with(|| grown(&parent.area, slow)).clone()
        } else {
            offset_fast.get_or_insert_with(|| grown(&parent.area, fast)).clone()
        };
        if let Some((mut cur, to_bp, to_model, increased)) = increase_single(s, v, set, layer, parent, &relevant) {
            if set.moving {
                cur.dont_move_until = 0;
            } else {
                cur.result = parent.st.result;
            }
            cur.can_use_safe = set.speed != Speed::Fast;
            if !set.use_min {
                cur.use_min_xy = false;
            }
            let radius = s.collision_radius(&cur);
            let mut influence = nudl_geom::difference(&increased, v.collision(radius, layer - 1, cur.use_min_xy));
            influence.extend(to_bp.iter().cloned());
            influence.extend(to_model.iter().cloned());
            let influence = nudl_geom::union(&influence);
            // A branch that does not move keeps its parent's area as it is
            // (Bambu: `increased = parent.influence_area`). A tip's area is
            // a 0.01 mm circle: simplified by 0.025 mm it collapsed to a
            // sliver nothing could grow from, so the branch stopped there
            // and its tip hung in mid-air.
            let influence = if set.moving { nudl_geom::simplify(&influence, scaled(0.025) as f64, true) } else { influence };
            if influence.is_empty() {
                return None;
            }
            let bypass = !set.moving || (set.use_min && cur.dtt < s.tip_layers);
            let bbox = bbox_of(&influence);
            return Some(Merging {
                st: cur,
                parents: vec![idx as u32],
                influence,
                to_bp: if bypass || !to_bp_flag(&to_bp) { Paths::new() } else { to_bp },
                to_model: if bypass { Paths::new() } else { to_model },
                bbox,
            });
        }
    }
    None
}

fn to_bp_flag(p: &Paths) -> bool {
    !p.is_empty()
}

/// `merge_support_element_states`.
fn merge_states(s: &Settings, a: &State, b: &State, next: Point) -> State {
    let mut out = a.clone();
    out.next_position = next;
    out.use_min_xy = a.use_min_xy || b.use_min_xy;
    out.supports_roof = a.supports_roof || b.supports_roof;
    out.dont_move_until = a.dont_move_until.max(b.dont_move_until);
    out.can_use_safe = a.can_use_safe || b.can_use_safe;
    if b.target_height > a.target_height {
        out.target_height = b.target_height;
    }
    out.eff = a.eff.max(b.eff);
    out.dtt = a.dtt.max(b.dtt);
    out.to_bp = a.to_bp && b.to_bp;
    out.gracious = a.gracious && b.gracious;
    out.efi = 0.0;
    let foot = s.bp_inc - s.r_inc;
    if s.bp_inc > 0.0 && foot > 0.0 {
        let r = s.collision_radius(a).max(s.collision_radius(b)) - s.collision_radius(&out);
        // A double, "often a non integer value" (TreeSupport3D.cpp:1935-1941).
        out.efi = r.abs() / foot;
    }
    out
}

/// `merge_influence_areas_two_elements`: merges `src` into `dst` if their
/// areas meet.
fn try_merge(s: &Settings, v: &Volumes, layer: usize, dst: &mut Merging, src: &mut Merging) -> bool {
    if dst.st.gracious != src.st.gracious || dst.st.use_min_xy != src.st.use_min_xy {
        return false;
    }
    let dst_bigger = s.collision_radius(&dst.st) > s.collision_radius(&src.st);
    let (small, big) = if dst_bigger { (&*src, &*dst) } else { (&*dst, &*src) };
    let delta = (s.radius(&big.st) - s.radius(&small.st)).abs();
    let (slo, shi) = small.bbox;
    let (blo, bhi) = big.bbox;
    let d = delta as i64;
    if slo.x - d > bhi.x || shi.x + d < blo.x || slo.y - d > bhi.y || shi.y + d < blo.y {
        return false;
    }
    let mut increased_to_model = 0.0;
    let to_bp = dst.st.to_bp && src.st.to_bp;
    if !to_bp {
        if dst.st.to_bp != src.st.to_bp {
            let (rd, rs) = (s.radius(&dst.st), s.radius(&src.st));
            if dst.st.to_bp {
                if rs < rd {
                    increased_to_model = src.st.increased_to_model_radius + rd - rs;
                }
            } else if rs > rd {
                increased_to_model = dst.st.increased_to_model_radius + rs - rd;
            }
            if increased_to_model > s.max_to_model_inc {
                return false;
            }
        }
        if !dst.st.supports_roof && !src.st.supports_roof && dst.st.dtt.max(src.st.dtt) < s.min_dtt_to_model {
            return false;
        }
    }
    if !big.st.can_use_safe && small.st.can_use_safe {
        return false;
    }
    let use_min = big.st.use_min_xy && small.st.use_min_xy;
    let small_r = s.collision_radius(&small.st);
    let collision = v.collision(small_r, layer - 1, use_min);
    let meet = |a: &Paths, b: &Paths| -> Paths {
        if a.is_empty() || b.is_empty() {
            return Paths::new();
        }
        let a = if delta > 0.0 { nudl_geom::difference(&grown(a, delta), collision) } else { a.clone() };
        nudl_geom::intersection(&a, b)
    };
    let (sa, ba) = if to_bp { (&small.to_bp, &big.to_bp) } else { (&small.to_model, &big.to_model) };
    let intersect = meet(sa, ba);
    if area(&intersect) <= tiny_area() {
        return false;
    }
    if area(&nudl_geom::offset(&intersect, -(scaled(0.025) as f64), Join::Miter)) <= tiny_area() {
        return false;
    }
    let next = move_inside_if_outside(&intersect, dst.st.next_position);
    let mut state = merge_states(s, &dst.st, &src.st, next);
    state.increased_to_model_radius = if increased_to_model == 0.0 {
        dst.st.increased_to_model_radius.max(src.st.increased_to_model_radius)
    } else {
        increased_to_model
    };
    let mut influence = meet(&small.influence, &big.influence);
    influence.extend(intersect.iter().cloned());
    let influence = nudl_geom::union(&influence);
    let to_model_new = if to_bp && s.rests_on_model {
        if state.gracious {
            let mut m = meet(&small.to_model, &big.to_model);
            m.extend(intersect.iter().cloned());
            nudl_geom::union(&m)
        } else {
            influence.clone()
        }
    } else {
        Paths::new()
    };
    let mut parents = std::mem::take(&mut dst.parents);
    parents.append(&mut src.parents);
    dst.parents = parents;
    dst.st = state;
    if to_bp {
        dst.to_bp = intersect;
        dst.to_model = to_model_new;
    } else {
        dst.to_bp = Paths::new();
        dst.to_model = intersect;
    }
    dst.influence = influence;
    let mut all = dst.influence.clone();
    all.extend(dst.to_bp.iter().cloned());
    all.extend(dst.to_model.iter().cloned());
    dst.bbox = bbox_of(&all);
    src.influence.clear();
    src.to_bp.clear();
    src.to_model.clear();
    true
}

/// Merges everything that can be merged on one layer.
fn merge_layer(s: &Settings, v: &Volumes, layer: usize, items: &mut Vec<Merging>) {
    loop {
        let mut merged_any = false;
        let n = items.len();
        let mut alive = vec![true; n];
        for i in 0..n {
            if !alive[i] {
                continue;
            }
            #[allow(clippy::needless_range_loop)]
            for j in (i + 1)..n {
                if !alive[j] {
                    continue;
                }
                // Disjoint mutable borrows.
                let (a, b) = items.split_at_mut(j);
                if try_merge(s, v, layer, &mut a[i], &mut b[0]) {
                    alive[j] = false;
                    merged_any = true;
                }
            }
        }
        if merged_any {
            let mut k = 0;
            items.retain(|_| {
                let keep = alive[k];
                k += 1;
                keep
            });
        } else {
            break;
        }
    }
}

/// Tree support for every layer.
pub(crate) fn generate(
    outlines: &[nudl_geom::ExPolygons],
    layers: &[Layer],
    overhangs: &[Paths],
    cfg: &PrintConfig,
) -> Vec<SupportLayer> {
    let s = Settings::new(cfg);
    let n = outlines.len();
    let z_delta = s.z_top + 1;
    // Only layers up to the highest overhang matter.
    let Some(top_overhang) = overhangs.iter().rposition(|o| !o.is_empty()) else {
        return Vec::new();
    };
    if top_overhang < z_delta + 1 {
        return Vec::new();
    }
    let num_layers = (top_overhang + 1).min(n);
    let v = Volumes::new(
        outlines[..num_layers].par_iter().map(|e| nudl_geom::to_paths(e)).collect(),
        &cfg.bed_shape,
        &VolumeSettings {
            min_radius: s.min_r,
            xy: s.xy,
            xy_min: s.xy_min,
            z_top: s.z_top,
            z_bottom: s.z_bottom,
            max_move: s.max_move,
            max_move_slow: s.max_move_slow,
            resolution: s.resolution,
            increase_until: s.inc_until_r,
            tip_radii: (0..=s.tip_layers).map(|dtt| s.radius_at(dtt, 0.0)).collect(),
        },
    );
    let num_support = num_layers - z_delta;
    // Feet grow to `bp_r`; the XY gap is added on top for regular checks.
    let debug = std::env::var_os("NUDL_SUPPORT_DEBUG").is_some();
    let phase = std::time::Instant::now();
    // Bambu's `radius_until_layer`: each radius step is only needed up to
    // the highest layer a branch of that radius can be on.
    let max_layer = (num_layers - 1).saturating_sub(s.z_top);
    let mut until: Vec<(usize, usize)> = Vec::new();
    for dtt in 0..=max_layer {
        let layer = max_layer - dtt;
        let r = s.radius_at(dtt, 0.0);
        for k in [v.key(r, false), v.key(r, true), v.key(s.recommended_min_radius(layer), false)] {
            if !until.iter().any(|&(c, _)| c == k) {
                until.push((k, layer));
            }
        }
    }
    let collision_too = [v.key(s.inc_until_r, false), 0, v.key(0.0, false)];
    v.precalculate(&until, &collision_too, s.rests_on_model);
    if debug {
        eprintln!("support phase: volumes {:?}", phase.elapsed());
    }

    // Tips.
    let mut tips = Tips {
        s: &s,
        v: &v,
        elements: vec![Vec::new(); num_support],
        roofs: vec![Vec::new(); num_support],
        seen: vec![HashSet::new(); num_support],
    };
    // The areas each overhang layer is sampled in, worked out in parallel.
    let parts: Vec<(usize, Vec<(Paths, bool)>)> = (1..num_support)
        .into_par_iter()
        .filter(|&l| !overhangs[l + z_delta].is_empty())
        .map(|l| {
            let forbidden = tips.forbidden(l);
            let regular = nudl_geom::difference(&overhangs[l + z_delta], &forbidden);
            let mut out = Vec::new();
            if s.roof_layers > 0 {
                for part in nudl_geom::union_ex(&regular) {
                    out.push((part.to_paths(), true));
                }
            } else {
                for part in nudl_geom::union_ex(&regular) {
                    out.push((part.to_paths(), false));
                }
            }
            (l, out)
        })
        .collect();
    for (l, ps) in parts {
        for (p, roof) in ps {
            tips.sample(p, roof, l);
        }
    }
    let Tips { mut elements, roofs, .. } = tips;
    if debug {
        eprintln!("support phase: tips {:?}", phase.elapsed());
    }
    let t0 = std::time::Instant::now();
    if debug {
        eprintln!("support: {} tips over {} layers", elements.iter().map(Vec::len).sum::<usize>(), num_support);
    }

    // Influence areas, layer by layer down.
    for layer in (1..num_support).rev() {
        if elements[layer].is_empty() {
            continue;
        }
        let mut current = std::mem::take(&mut elements[layer]);
        let grown: Vec<Option<Merging>> = current
            .par_iter()
            .enumerate()
            .map(|(i, e)| increase_one(&s, &v, layer, i, e))
            .collect();
        // Elements that could not move along keep no child, and lose the
        // place a tip that has not moved yet carries and their gracious
        // landing (Bambu's `result_on_layer_reset`): `create_nodes` then
        // rests them on the part or drops them, never keeps one in the air.
        for (e, g) in current.iter_mut().zip(&grown) {
            if g.is_none() {
                e.st.result = None;
                e.st.gracious = false;
            }
        }
        let mut items: Vec<Merging> = grown.into_iter().flatten().collect();
        elements[layer] = current;
        let (bypass, mut rest): (Vec<Merging>, Vec<Merging>) =
            items.drain(..).partition(|m| m.to_bp.is_empty() && m.to_model.is_empty());
        let before = rest.len() + bypass.len();
        let tm = std::time::Instant::now();
        merge_layer(&s, &v, layer, &mut rest);
        if debug {
            eprintln!("  layer {layer}: {before} -> {} ({} bypass) ({:?} merge, {:?} total)", rest.len() + bypass.len(), bypass.len(), tm.elapsed(), t0.elapsed());
        }
        for m in bypass.into_iter().chain(rest) {
            if m.influence.is_empty() {
                continue;
            }
            let area = nudl_geom::union(&m.influence);
            elements[layer - 1].push(Element { st: m.st, parents: m.parents, area });
        }
    }

    if debug {
        eprintln!("support phase: areas {:?}", phase.elapsed());
    }
    // Nodes, bottom up.
    create_nodes(&s, &v, &mut elements);

    // Branches.
    smooth(&s, &v, &mut elements, layers);
    if debug {
        eprintln!("support phase: nodes+smooth {:?}", phase.elapsed());
    }
    let out = draw(&s, &v, &elements, &roofs, num_layers, layers);
    if debug {
        eprintln!("support phase: draw {:?}", phase.elapsed());
    }
    out
}

/// `create_nodes_from_area`: from the bed up, every element gets a point
/// inside its influence area, as close as possible to its child's.
fn create_nodes(s: &Settings, v: &Volumes, elements: &mut [Vec<Element>]) {
    let n = elements.len();
    for layer in 0..n {
        if layer + 1 < n {
            for e in &mut elements[layer + 1] {
                e.st.marked = false;
            }
        }
        for i in 0..elements[layer].len() {
            // Elements a landing below already dropped only pass that on.
            if !elements[layer][i].st.deleted {
                let e = &mut elements[layer][i];
                if layer == 0 {
                    e.st.result = Some(move_inside_if_outside(&e.area, e.st.next_position));
                } else if e.st.result.is_none() {
                    if e.st.to_bp || (e.st.dtt < s.min_dtt_to_model && !e.st.supports_roof) {
                        e.st.deleted = true;
                    } else if e.st.gracious {
                        land_gracious(s, v, elements, layer, i);
                    } else {
                        contact_simple(&mut elements[layer][i]);
                    }
                }
                // A tip nothing below reached.
                let e = &mut elements[layer][i];
                if layer > 0 && !e.st.deleted && !e.st.marked && e.st.target_height == layer {
                    e.st.deleted = true;
                }
            }
            let (lower, upper) = elements.split_at_mut(layer + 1);
            let e = &lower[layer][i];
            let Some(above) = upper.first_mut() else { continue };
            if e.st.deleted {
                for &p in &e.parents {
                    above[p as usize].st.result = None;
                }
                continue;
            }
            if let Some(r) = e.st.result {
                for &p in &e.parents {
                    let pe = &mut above[p as usize];
                    if pe.st.result.is_none() {
                        pe.st.result = Some(move_inside_if_outside(&pe.area, r));
                    }
                    pe.st.marked = true;
                }
            }
        }
    }
}

/// `set_to_model_contact_simple` (TreeSupport3D.cpp:2427-2432): a branch
/// that does not reach the bed is placed where it is, inside its influence
/// area; `organic_draw_branches` carries its root down to the part
/// (`bottom_extra_slices`, [`extend_roots`]).
fn contact_simple(e: &mut Element) {
    e.st.result = Some(move_inside_if_outside(&e.area, e.st.next_position));
}

/// `set_to_model_contact_to_model_gracious`: a branch that can rest on the
/// part gracefully lands on the highest layer, up its own branch to where
/// it merged, whose influence area still meets a placeable top: the part's
/// top under the bottom Z gap. What is below that layer is dropped. Without
/// one it is placed as any other ([`contact_simple`]).
fn land_gracious(s: &Settings, v: &Volumes, elements: &mut [Vec<Element>], layer: usize, idx: usize) {
    let mut last = None;
    let (mut l, mut k) = (layer, idx);
    while l < elements.len() && l < v.layer_count() {
        let e = &elements[l][k];
        if nudl_geom::intersection(&e.area, v.placeable(s.collision_radius(&e.st), l)).is_empty() {
            break;
        }
        last = Some((l, k));
        if e.parents.len() != 1 {
            break;
        }
        k = e.parents[0] as usize;
        l += 1;
    }
    let Some((top, top_idx)) = last else {
        elements[layer][idx].st.gracious = false;
        contact_simple(&mut elements[layer][idx]);
        return;
    };
    let (mut l, mut k) = (layer, idx);
    while (l, k) != (top, top_idx) {
        elements[l][k].st.deleted = true;
        k = elements[l][k].parents[0] as usize;
        l += 1;
    }
    let e = &mut elements[top][top_idx];
    e.st.result = Some(move_inside_if_outside(&e.area, e.st.next_position));
}

/// The lines of one layer's collision outline, in mm, bucketed on a uniform
/// grid for nearest-line queries (Bambu keeps an AABB tree of them).
struct LineGrid {
    lines: Vec<[f64; 4]>,
    origin: (f64, f64),
    cell: f64,
    cols: usize,
    rows: usize,
    /// Per cell, the lines whose bounding box touches it.
    cells: Vec<Vec<u32>>,
}

impl LineGrid {
    const CELL_MM: f64 = 2.0;

    fn new(paths: &Paths) -> Option<Self> {
        let mut lines = Vec::new();
        for ring in paths {
            let n = ring.len();
            if n < 2 {
                continue;
            }
            for k in 0..n {
                let (a, b) = (ring[k], ring[(k + 1) % n]);
                lines.push([
                    nudl_geom::unscaled(a.x),
                    nudl_geom::unscaled(a.y),
                    nudl_geom::unscaled(b.x),
                    nudl_geom::unscaled(b.y),
                ]);
            }
        }
        if lines.is_empty() {
            return None;
        }
        let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
        for l in &lines {
            lo = (lo.0.min(l[0]).min(l[2]), lo.1.min(l[1]).min(l[3]));
            hi = (hi.0.max(l[0]).max(l[2]), hi.1.max(l[1]).max(l[3]));
        }
        let cell = Self::CELL_MM;
        let cols = (((hi.0 - lo.0) / cell).floor() as usize + 1).max(1);
        let rows = (((hi.1 - lo.1) / cell).floor() as usize + 1).max(1);
        let mut cells = vec![Vec::new(); cols * rows];
        for (i, l) in lines.iter().enumerate() {
            let c0 = ((l[0].min(l[2]) - lo.0) / cell) as usize;
            let r0 = ((l[1].min(l[3]) - lo.1) / cell) as usize;
            let c1 = (((l[0].max(l[2]) - lo.0) / cell) as usize).min(cols - 1);
            let r1 = (((l[1].max(l[3]) - lo.1) / cell) as usize).min(rows - 1);
            for r in r0..=r1 {
                for c in c0..=c1 {
                    cells[r * cols + c].push(i as u32);
                }
            }
        }
        Some(Self { lines, origin: lo, cell, cols, rows, cells })
    }

    /// The nearest point of any line to `p` closer than `sqrt(max_sq)`, and
    /// its squared distance (`AABBTreeLines::squared_distance_to_indexed_lines`).
    fn nearest(&self, p: (f64, f64), max_sq: f64) -> Option<(f64, (f64, f64))> {
        let reach = max_sq.sqrt();
        let c0 = ((p.0 - reach - self.origin.0) / self.cell).floor();
        let c1 = ((p.0 + reach - self.origin.0) / self.cell).floor();
        let r0 = ((p.1 - reach - self.origin.1) / self.cell).floor();
        let r1 = ((p.1 + reach - self.origin.1) / self.cell).floor();
        if c1 < 0.0 || r1 < 0.0 || c0 >= self.cols as f64 || r0 >= self.rows as f64 {
            return None;
        }
        let (c0, r0) = (c0.max(0.0) as usize, r0.max(0.0) as usize);
        let (c1, r1) = ((c1 as usize).min(self.cols - 1), (r1 as usize).min(self.rows - 1));
        let mut best: Option<(f64, (f64, f64))> = None;
        let mut best_sq = max_sq;
        for r in r0..=r1 {
            for c in c0..=c1 {
                for &i in &self.cells[r * self.cols + c] {
                    let l = &self.lines[i as usize];
                    let (dx, dy) = (l[2] - l[0], l[3] - l[1]);
                    let len2 = dx * dx + dy * dy;
                    let t = if len2 > 0.0 { (((p.0 - l[0]) * dx + (p.1 - l[1]) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                    let q = (l[0] + t * dx, l[1] + t * dy);
                    let d2 = (p.0 - q.0).powi(2) + (p.1 - q.1).powi(2);
                    if d2 < best_sq {
                        best_sq = d2;
                        best = Some((d2, q));
                    }
                }
            }
        }
        best
    }
}

/// One node of the organic smoothing.
struct Sphere {
    layer: usize,
    idx: usize,
    below: Option<usize>,
    parents: Vec<usize>,
    locked: bool,
    radius: f64,
    pos: (f64, f64),
    layer_begin: usize,
    layer_end: usize,
}

/// Organic smoothing, a line-by-line port of Bambu's
/// `organic_smooth_branches_avoid_collisions` (the
/// `TREE_SUPPORT_ORGANIC_NUDGE_NEW` variant it builds). Every node is a
/// sphere of its branch radius; tips and roots resting on the part (above
/// layer 0) are locked. Up to 100 passes: a sphere that reaches the lines of
/// the radius-0 collision outline on any layer it spans in Z (bounded by its
/// tree's bottom and its branch's lowest tip) is pushed away from the
/// deepest hit by `d^2` with `d = min(depth + 0.1, 0.5)` mm (Bambu scales the
/// unit vector by `d` twice), then moved halfway to the average of its
/// neighbours' previous positions (parents weighted by its own radius, the
/// child by their sum), at most 0.2 mm. It stops when no sphere collides
/// deeper than `EPSILON`.
fn smooth(s: &Settings, v: &Volumes, elements: &mut [Vec<Element>], layers: &[Layer]) {
    const EPSILON: f64 = 1e-4;
    const COLLISION_EXTRA_GAP: f64 = 0.1;
    const MAX_NUDGE_COLLISION: f64 = 0.5;
    const MAX_NUDGE_SMOOTHING: f64 = 0.2;
    const NUM_ITER: usize = 100;

    let n = elements.len();
    let first_h = layers.first().map_or(0.2, |l| l.height);
    let layer_h = layers.get(1).map_or(first_h, |l| l.height);
    let layer_z = |l: usize| first_h + l as f64 * layer_h;
    // Ids of the elements kept (not deleted, placed), layer by layer.
    let mut ids: Vec<Vec<Option<usize>>> = elements.iter().map(|l| vec![None; l.len()]).collect();
    let mut order: Vec<(usize, usize)> = Vec::new();
    for (layer, es) in elements.iter().enumerate() {
        for (i, e) in es.iter().enumerate() {
            if !e.st.deleted && e.st.result.is_some() {
                ids[layer][i] = Some(order.len());
                order.push((layer, i));
            }
        }
    }
    if order.is_empty() {
        return;
    }
    // Link down: the element below whose parents include this one.
    let mut below: Vec<Option<usize>> = vec![None; order.len()];
    for (id, &(layer, i)) in order.iter().enumerate() {
        if layer + 1 >= n {
            continue;
        }
        for &p in &elements[layer][i].parents {
            if let Some(pid) = ids[layer + 1][p as usize] {
                below[pid] = Some(id);
            }
        }
    }
    let mut spheres: Vec<Sphere> = order
        .iter()
        .enumerate()
        .map(|(id, &(layer, i))| {
            let e = &elements[layer][i];
            let parents: Vec<usize> = if layer + 1 < n {
                e.parents.iter().filter_map(|&p| ids[layer + 1][p as usize]).collect()
            } else {
                Vec::new()
            };
            let p = e.st.result.unwrap_or_default();
            Sphere {
                layer,
                idx: i,
                below: below[id],
                locked: parents.is_empty() || (below[id].is_none() && layer > 0),
                parents,
                radius: s.radius(&e.st) / nudl_geom::SCALE,
                pos: (nudl_geom::unscaled(p.x), nudl_geom::unscaled(p.y)),
                layer_begin: 0,
                layer_end: 0,
            }
        })
        .collect();
    // Z span of each sphere's collision check: from the bottom of its tree
    // to the lowest tip above it, within its radius.
    let mut min_z = vec![0.0; spheres.len()];
    for id in 0..spheres.len() {
        min_z[id] = match spheres[id].below {
            Some(b) => min_z[b],
            None => layer_z(spheres[id].layer),
        };
    }
    let mut max_z = vec![f64::MAX; spheres.len()];
    for id in (0..spheres.len()).rev() {
        max_z[id] = if spheres[id].parents.is_empty() {
            layer_z(spheres[id].layer)
        } else {
            spheres[id].parents.iter().map(|&p| max_z[p]).fold(f64::MAX, f64::min)
        };
    }
    let cache_len = spheres.iter().map(|sp| sp.layer).max().unwrap_or(0) + 1;
    for (id, sp) in spheres.iter_mut().enumerate() {
        let z = layer_z(sp.layer);
        let lo = min_z[id].max(z - sp.radius);
        let hi = max_z[id].min(z + sp.radius);
        let ceil = ((lo - first_h) / layer_h).ceil().max(0.0) as usize;
        let floor = ((hi - first_h) / layer_h).floor().max(0.0) as usize;
        sp.layer_begin = sp.layer.min(ceil);
        sp.layer_end = cache_len.min(sp.layer.max(floor) + 1);
    }
    // The collision lines of every layer some element is on.
    let mut has_element = vec![false; cache_len];
    for sp in &spheres {
        has_element[sp.layer] = true;
    }
    let grids: Vec<Option<LineGrid>> = (0..cache_len)
        .into_par_iter()
        .map(|l| if has_element[l] && l < v.layer_count() { LineGrid::new(v.collision(0.0, l, true)) } else { None })
        .collect();

    for _ in 0..NUM_ITER {
        let prev: Vec<(f64, f64)> = spheres.iter().map(|sp| sp.pos).collect();
        let moved: Vec<(Option<(f64, f64)>, bool)> = spheres
            .par_iter()
            .map(|sp| {
                if sp.locked {
                    return (None, false);
                }
                let mut pos = sp.pos;
                let mut depth = f64::MIN;
                let mut hit = (0.0, 0.0);
                for l in sp.layer_begin..sp.layer_end {
                    let dz = (l as f64 - sp.layer as f64) * layer_h;
                    let r2 = sp.radius * sp.radius - dz * dz;
                    if r2 <= 0.0 {
                        continue;
                    }
                    let Some(grid) = grids.get(l).and_then(Option::as_ref) else { continue };
                    if let Some((d2, q)) = grid.nearest(pos, r2) {
                        let dd = r2.sqrt() - d2.sqrt();
                        if dd > depth {
                            depth = dd;
                            hit = q;
                        }
                    }
                }
                let mut collides = false;
                if depth > 0.0 {
                    collides = depth > EPSILON;
                    let nudge = (depth + COLLISION_EXTRA_GAP).clamp(0.0, MAX_NUDGE_COLLISION);
                    let (dx, dy) = (pos.0 - hit.0, pos.1 - hit.1);
                    let len = dx.hypot(dy);
                    if len > 0.0 {
                        pos.0 += dx / len * nudge * nudge;
                        pos.1 += dy / len * nudge * nudge;
                    }
                }
                // Laplacian smoothing.
                let mut avg = (0.0, 0.0);
                let mut weight = 0.0;
                for &p in &sp.parents {
                    avg.0 += sp.radius * prev[p].0;
                    avg.1 += sp.radius * prev[p].1;
                    weight += sp.radius;
                }
                if let Some(b) = sp.below {
                    let w = weight;
                    avg.0 += w * prev[b].0;
                    avg.1 += w * prev[b].1;
                    weight += w;
                }
                if weight > 0.0 {
                    let shift = (0.5 * (avg.0 / weight - pos.0), 0.5 * (avg.1 / weight - pos.1));
                    let len = shift.0.hypot(shift.1);
                    if len > 0.0 {
                        let d = len.min(MAX_NUDGE_SMOOTHING);
                        pos.0 += shift.0 / len * d;
                        pos.1 += shift.1 / len * d;
                    }
                }
                (Some(pos), collides)
            })
            .collect();
        let mut num_moved = 0usize;
        for (sp, (pos, collides)) in spheres.iter_mut().zip(moved) {
            if let Some(p) = pos {
                sp.pos = p;
            }
            num_moved += usize::from(collides);
        }
        if std::env::var_os("NUDL_SUPPORT_DEBUG").is_some() {
            let shift: f64 = spheres.iter().zip(&prev).map(|(a, b)| (a.pos.0 - b.0).hypot(a.pos.1 - b.1)).fold(0.0, f64::max);
            eprintln!("smooth: {} spheres, {} locked, {num_moved} colliding, max shift {shift:.3}", spheres.len(), spheres.iter().filter(|s| s.locked).count());
        }
        if num_moved == 0 {
            break;
        }
    }
    for sp in &spheres {
        elements[sp.layer][sp.idx].st.result = Some(nudl_geom::point_mm(sp.pos.0, sp.pos.1));
    }
}

/// `bottom_extra_slices` of `organic_draw_branches` (TreeSupport3D.cpp:
/// 4528-4582): the root of a branch that rests on the part without a
/// placeable top under it (not gracious, above layer 0) is carried down from
/// its slice (already cut by the part's collision and the bed), each layer
/// minus the part's radius-0 collision there, at most `5 r / layer height`
/// layers and while what is left keeps `max(0.2 pi r^2, 0.5 pi R^2)`. With
/// floor layers, each extra slice but the lowest meets the placeable top one
/// layer under it as a bottom contact. An empty root slice is not carried.
fn extend_roots(
    s: &Settings,
    v: &Volumes,
    elements: &[Vec<Element>],
    child: &[Vec<Option<u32>>],
    layers: &[Layer],
    out: &mut [SupportLayer],
) {
    let layer_h = scaled(layers.get(1).map_or(0.2, |l| l.height)) as f64;
    for (layer, es) in elements.iter().enumerate().skip(1) {
        for (i, e) in es.iter().enumerate() {
            if e.st.deleted || e.st.gracious || child[layer][i].is_some() || layer >= out.len() {
                continue;
            }
            let Some(p) = e.st.result else { continue };
            let r = s.radius(&e.st);
            let collision0 = v.collision(0.0, layer.min(v.layer_count() - 1), true);
            let slice = nudl_geom::intersection(&nudl_geom::difference(&vec![circle(p, r, 25)], collision0), &v.bed);
            if slice.is_empty() {
                continue;
            }
            let stop = (0.2 * std::f64::consts::PI * r * r).max(0.5 * std::f64::consts::PI * s.branch_r * s.branch_r);
            let max_layers = (5.0 * r / layer_h) as usize;
            let mut extra: Vec<Paths> = Vec::new();
            let mut rest = slice;
            for k in (layer.saturating_sub(max_layers)..layer).rev() {
                rest = nudl_geom::difference(&rest, v.collision(0.0, k.min(v.layer_count() - 1), false));
                if area(&rest) < stop {
                    break;
                }
                extra.push(rest.clone());
            }
            let n = extra.len();
            for (j, slice) in extra.into_iter().enumerate() {
                let k = layer - 1 - j;
                if s.floor_layers > 0 && j + 2 <= n {
                    // TreeSupport3D.cpp:4573-4576 (one layer under: Bambu's
                    // index runs from the layer the branch started on).
                    let placeable = v.placeable(0.0, (layer - 1 - j).min(v.layer_count() - 1));
                    let contact = nudl_geom::intersection(&slice, placeable);
                    if !contact.is_empty() {
                        let mut f = std::mem::take(&mut out[k].floor);
                        f.extend(contact);
                        out[k].floor = nudl_geom::union(&f);
                    }
                }
                // Part of the tree's slices: smoothed and cut with the rest.
                out[k].base.extend(slice);
            }
        }
    }
}

/// Removes, from the bed up, support islands with nothing under them (no
/// support within 2 mm on the 2 layers below, no part on the layers down to
/// the top under the bottom Z gap of `z_bottom` layers), so no branch can
/// start in mid-air whatever went wrong above. Roofs and floors too: a roof
/// whose tips were all dropped (Bambu keeps it) would otherwise print over
/// nothing. What is removed is gone for the layers above too.
///
/// An island that overlaps something below is kept at once; only the others
/// are measured against the 2 mm grown union, built from what lies near them.
fn drop_floating(v: &Volumes, z_bottom: usize, out: &mut [SupportLayer]) {
    let reach = scaled(2.0) as f64;
    // Miter offsets reach at most MITER_LIMIT times the distance.
    let margin = (reach * nudl_geom::MITER_LIMIT) as i64 + 1;
    let overlaps = |a: &(Point, Point), b: &(Point, Point), m: i64| {
        a.0.x - m <= b.1.x && b.0.x - m <= a.1.x && a.0.y - m <= b.1.y && b.0.y - m <= a.1.y
    };
    for l in 1..out.len() {
        if out[l].is_empty() {
            continue;
        }
        let mut under: Vec<&Path> = Vec::new();
        #[allow(clippy::needless_range_loop)]
        for k in l.saturating_sub(2)..l {
            under.extend(out[k].base.iter());
            under.extend(out[k].floor.iter());
            under.extend(out[k].roof.iter());
        }
        // The part's top under the bottom Z gap: `z_bottom` layers between.
        for k in l.saturating_sub(2.max(z_bottom + 1))..l.min(v.layer_count()) {
            under.extend(v.outline(k).iter());
        }
        if under.is_empty() {
            out[l] = SupportLayer::default();
            continue;
        }
        let boxes: Vec<(Point, Point)> = under.iter().map(|p| nudl_geom::bounds_of(std::slice::from_ref(*p))).collect();
        // The islands of `paths` that stand on something, and how many there were.
        let standing = |paths: &Paths| -> (Vec<Paths>, usize) {
            let islands = nudl_geom::union_ex(paths);
            let kept = islands
                .par_iter()
                .filter_map(|isl| {
                    let ip = isl.to_paths();
                    let ib = bbox_of(&ip);
                    let near: Paths = under
                        .iter()
                        .zip(&boxes)
                        .filter(|(_, b)| overlaps(&ib, b, 0))
                        .map(|(p, _)| (*p).clone())
                        .collect();
                    if !near.is_empty() && !nudl_geom::intersection(&ip, &nudl_geom::union(&near)).is_empty() {
                        return Some(ip);
                    }
                    let near: Paths = under
                        .iter()
                        .zip(&boxes)
                        .filter(|(_, b)| overlaps(&ib, b, margin))
                        .map(|(p, _)| (*p).clone())
                        .collect();
                    if near.is_empty() {
                        return None;
                    }
                    let grown = nudl_geom::offset(&nudl_geom::union(&near), reach, Join::Miter);
                    (!nudl_geom::intersection(&ip, &grown).is_empty()).then_some(ip)
                })
                .collect();
            (kept, islands.len())
        };
        let base = (!out[l].base.is_empty()).then(|| standing(&out[l].base).0.into_iter().flatten().collect());
        // Roofs and floors are left as they are unless an island goes.
        let rest = |paths: &Paths| {
            let (kept, n) = standing(paths);
            (kept.len() < n).then(|| kept.into_iter().flatten().collect())
        };
        let roof = (!out[l].roof.is_empty()).then(|| rest(&out[l].roof)).flatten();
        let floor = (!out[l].floor.is_empty()).then(|| rest(&out[l].floor)).flatten();
        if let Some(b) = base {
            out[l].base = b;
        }
        if let Some(r) = roof {
            out[l].roof = r;
        }
        if let Some(f) = floor {
            out[l].floor = f;
        }
    }
}

/// Carries down the gaps that open in a branch island over its hollow
/// inside. A branch island prints as its walls only
/// (`tree_supports_generate_paths`, as Bambu): where branches merged, their
/// inside is not printed, and where they part higher up, as a hole between
/// them (a 2 mm ring 2.5 to 4.65 mm from anything at Z 33.4 in the supported
/// Benchy's cabin) or a split of the island in two (the wide feet of a tree
/// near the bed), the new walls would print over nothing. From the top down,
/// each part of the layer below that this layer leaves open (no branch,
/// roof, floor or part over it) and that reaches the unprinted core of the
/// islands below (farther than 2 mm from where their walls print, and from
/// roofs, floors and the part) is cut out of that layer too, so the
/// new walls print there and carry them, down to where they stand. Layers
/// with no such gap are left as they are.
fn carry_gaps_down(v: &Volumes, line_w: f64, out: &mut [SupportLayer]) {
    let reach = scaled(2.0) as f64;
    // An island narrower than this has no core.
    let min_width = 2.0 * (0.5 * line_w + reach);
    let overlaps = |a: &(Point, Point), b: &(Point, Point), m: f64| {
        let m = m as i64;
        a.0.x - m <= b.1.x && b.0.x - m <= a.1.x && a.0.y - m <= b.1.y && b.0.y - m <= a.1.y
    };
    let near = |paths: &Paths, bb: &(Point, Point), m: f64| -> Paths {
        paths.iter().filter(|p| overlaps(&bbox_of(&vec![(*p).clone()]), bb, m)).cloned().collect()
    };
    // The first layer is a dense pad: it has no core.
    for l in (2..out.len()).rev() {
        if out[l - 1].base.is_empty() {
            continue;
        }
        let below = &out[l - 1];
        // Only the islands wide enough to have a core are looked at; most
        // layers have none (no ring of theirs is that wide).
        let wide_ring = |r: &Path| {
            let (lo, hi) = nudl_geom::bounds_of(std::slice::from_ref(r));
            ((hi.x - lo.x).min(hi.y - lo.y) as f64) > min_width
        };
        if !below.base.iter().any(wide_ring) {
            continue;
        }
        let wide: Vec<Paths> = nudl_geom::union_ex(&below.base)
            .into_iter()
            .filter(|isl| wide_ring(&isl.contour))
            .map(|isl| isl.to_paths())
            .collect();
        if wide.is_empty() {
            continue;
        }
        let mut hanging = Paths::new();
        for isl in &wide {
            // The walls print along the island shrunk by half a line
            // (`tree_walls`' closing: a slit narrower than a line prints none).
            let walls = nudl_geom::offset(&nudl_geom::offset(isl, 10.0, Join::Miter), -(10.0 + 0.5 * line_w), Join::Miter);
            let core = nudl_geom::offset(&walls, -reach, Join::Miter);
            if core.is_empty() {
                continue;
            }
            let cb = bbox_of(&core);
            let margin = reach * nudl_geom::MITER_LIMIT + 1.0;
            let mut solid = near(&below.roof, &cb, margin);
            solid.extend(near(&below.floor, &cb, margin));
            if l - 1 < v.layer_count() {
                solid.extend(near(v.outline(l - 1), &cb, margin));
            }
            let core = if solid.is_empty() { core } else { nudl_geom::difference(&core, &nudl_geom::offset(&solid, reach, Join::Miter)) };
            if area(&core) <= tiny_area() {
                continue;
            }
            let ib = bbox_of(isl);
            let mut covered = near(&out[l].base, &ib, 0.0);
            covered.extend(near(&out[l].roof, &ib, 0.0));
            covered.extend(near(&out[l].floor, &ib, 0.0));
            covered.extend(near(v.collision(0.0, l.min(v.layer_count() - 1), true), &ib, 0.0));
            let open = if covered.is_empty() { isl.clone() } else { nudl_geom::difference(isl, &covered) };
            let cb = bbox_of(&core);
            hanging.extend(
                nudl_geom::union_ex(&open)
                    .into_iter()
                    .map(|g| g.to_paths())
                    .filter(|g| overlaps(&bbox_of(g), &cb, 0.0) && area(&nudl_geom::intersection(g, &core)) > tiny_area())
                    .flatten(),
            );
        }
        if !hanging.is_empty() {
            out[l - 1].base = nudl_geom::difference(&out[l - 1].base, &hanging);
        }
    }
}

/// Layer `l`'s height in units.
fn height_units(layers: &[Layer], l: usize) -> f64 {
    scaled(layers.get(l).map_or(0.2, |x| x.height)) as f64
}

/// The slice, half way up, of a round tube of radius `r` from `a` (one layer
/// down) to `b`, `h` units higher: an ellipse stretched along the tube by
/// 1/cos of its slant (Bambu slices the branch tubes it builds as a mesh).
fn tube_slice(a: Point, b: Point, r: f64, h: f64, n: usize) -> Path {
    let (dx, dy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let d = dx.hypot(dy);
    let c = Point::new((a.x + b.x) / 2, (a.y + b.y) / 2);
    if d < 1.0 {
        return circle(c, r, n);
    }
    let cos = h / (h * h + d * d).sqrt();
    // The tube ends at the 2 nodes: the slice cannot reach past them.
    let major = (r / cos).min(r + d / 2.0);
    let (ux, uy) = (dx / d, dy / d);
    (0..n)
        .map(|k| {
            let t = std::f64::consts::TAU * k as f64 / n as f64;
            let (ca, sa) = (t.cos() * major, t.sin() * r);
            Point::new(c.x + (ca * ux - sa * uy).round() as i64, c.y + (ca * uy + sa * ux).round() as i64)
        })
        .collect()
}

/// Draws the branches as circles per layer, cut away from the part, and
/// adds the roofs and floors (`organic_draw_branches`,
/// `finalize_interface_and_support_areas`).
fn draw(
    s: &Settings,
    v: &Volumes,
    elements: &[Vec<Element>],
    roofs: &[Vec<Paths>],
    num_layers: usize,
    layers: &[Layer],
) -> Vec<SupportLayer> {
    let n_el = elements.len();
    // Circles per layer: the segment from each node to its child, sliced in
    // the middle of the layer.
    let mut child: Vec<Vec<Option<u32>>> = elements.iter().map(|l| vec![None; l.len()]).collect();
    for layer in 0..n_el.saturating_sub(1) {
        for (i, e) in elements[layer].iter().enumerate() {
            if e.st.deleted || e.st.result.is_none() {
                continue;
            }
            for &p in &e.parents {
                child[layer + 1][p as usize] = Some(i as u32);
            }
        }
    }
    let circle_points = 25;
    let mut out: Vec<SupportLayer> = (0..num_layers)
        .into_par_iter()
        .map(|layer| {
            let mut circles = Paths::new();
            let mut floors = Paths::new();
            if layer < n_el {
                for (i, e) in elements[layer].iter().enumerate() {
                    if e.st.deleted {
                        continue;
                    }
                    let Some(p) = e.st.result else { continue };
                    let r = s.radius(&e.st);
                    match child[layer][i].and_then(|c| elements[layer - 1][c as usize].st.result.map(|q| (c, q))) {
                        Some((c, q)) => {
                            let rc = s.radius(&elements[layer - 1][c as usize].st);
                            circles.push(tube_slice(q, p, (r + rc) / 2.0, height_units(layers, layer), circle_points));
                        }
                        None => {
                            circles.push(circle(p, r, circle_points));
                            if layer > 0 && s.floor_layers > 0 && e.st.gracious {
                                // A root resting gracefully on the part: its
                                // slice where it meets the placeable top is
                                // a bottom contact (TreeSupport3D.cpp:4522-4527;
                                // the slice is cut by the collision below).
                                floors.push(circle(p, r, circle_points));
                            }
                        }
                    }
                }
            }
            let collision0 = v.collision(0.0, layer.min(v.layer_count() - 1), true);
            let base = if circles.is_empty() {
                Paths::new()
            } else {
                nudl_geom::intersection(&nudl_geom::difference(&nudl_geom::union(&circles), collision0), &v.bed)
            };
            let roof = if layer < roofs.len() && !roofs[layer].is_empty() {
                let all: Paths = roofs[layer].iter().flatten().cloned().collect();
                nudl_geom::intersection(&nudl_geom::union(&all), &v.bed)
            } else {
                Paths::new()
            };
            // Bambu's floor is the root's slice once the part's collision is
            // cut away: none in the bottom Z gap, where it would print on
            // the part.
            let floor = if floors.is_empty() {
                Paths::new()
            } else {
                let slices = nudl_geom::intersection(&nudl_geom::difference(&nudl_geom::union(&floors), collision0), &v.bed);
                nudl_geom::intersection(&slices, v.placeable(0.0, layer.min(v.layer_count() - 1)))
            };
            SupportLayer { base, roof, floor }
        })
        .collect();
    out.truncate(num_layers);
    let t = std::time::Instant::now();
    extend_roots(s, v, elements, &child, layers, &mut out);
    // TreeSupport3D.cpp:4686-4712: each layer's branches unioned and
    // `smooth_outward` by a line width, simplified, then the top contacts and
    // the bottom contacts (themselves minus the top contacts) cut out.
    let simplify = scaled(0.03).min(s.resolution as i64) as f64;
    out.par_iter_mut().for_each(|l| {
        if !l.base.is_empty() {
            let smooth = super::mutable_polygon::smooth_outward(&nudl_geom::union(&l.base), s.line_w as i64);
            l.base = super::hybrid::polygons_simplify(&smooth, simplify);
        }
        if !l.roof.is_empty() {
            if !l.base.is_empty() {
                l.base = nudl_geom::difference(&l.base, &l.roof);
            }
            if !l.floor.is_empty() {
                l.floor = nudl_geom::difference(&l.floor, &l.roof);
            }
        }
        if !l.floor.is_empty() && !l.base.is_empty() {
            l.base = nudl_geom::difference(&l.base, &l.floor);
        }
    });
    let t_roots = t.elapsed();
    drop_floating(v, s.z_bottom, &mut out);
    let t_drop = t.elapsed();
    carry_gaps_down(v, s.line_w, &mut out);
    if std::env::var_os("NUDL_SUPPORT_DEBUG").is_some() {
        eprintln!("support draw: roots {t_roots:?}, floating {:?}, gaps {:?}", t_drop - t_roots, t.elapsed() - t_drop);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A square of `side` mm at (`x`, `y`) mm.
    fn square(x: f64, y: f64, side: f64) -> Paths {
        let p = |a: f64, b: f64| nudl_geom::point_mm(a, b);
        vec![vec![p(x, y), p(x + side, y), p(x + side, y + side), p(x, y + side)]]
    }

    fn volume_settings() -> VolumeSettings {
        VolumeSettings {
            min_radius: scaled(0.4) as f64,
            xy: scaled(0.35) as f64,
            xy_min: scaled(0.2) as f64,
            z_top: 1,
            z_bottom: 1,
            max_move: scaled(0.2) as f64,
            max_move_slow: scaled(0.09) as f64,
            resolution: scaled(0.0125) as f64,
            increase_until: scaled(1.0) as f64,
            tip_radii: vec![scaled(0.4) as f64],
        }
    }

    /// A branch over a part's top (layers 0..=2) from a tip on layer 5: it
    /// lands on the highest layer whose area still meets a placeable top
    /// (layer 4, over the bottom Z gap layer 3), and what is below goes.
    #[test]
    fn a_gracious_branch_lands_as_high_as_it_can() {
        let cfg = PrintConfig::from_raw(
            &nudl_profile::bundled::a1_standard_pla().unwrap().merged(),
            nudl_profile::BedType::TexturedPei,
        )
        .unwrap();
        let s = Settings::new(&cfg);
        let part = square(100.0, 100.0, 20.0);
        let outlines = vec![part.clone(), part.clone(), part, Paths::new(), Paths::new(), Paths::new(), Paths::new()];
        let v = Volumes::new(outlines, &[(0.0, 0.0), (256.0, 0.0), (256.0, 256.0), (0.0, 256.0)], &volume_settings());
        let at = nudl_geom::point_mm(110.0, 110.0);
        let element = |layer: usize, parents: Vec<u32>| Element {
            st: State {
                target_height: 5,
                next_position: at,
                layer,
                eff: 5 - layer,
                dtt: 5 - layer,
                to_bp: false,
                gracious: true,
                efi: 0.0,
                use_min_xy: false,
                supports_roof: true,
                dont_move_until: 0,
                can_use_safe: false,
                increased_to_model_radius: 0.0,
                result: None,
                marked: false,
                deleted: false,
            },
            parents,
            area: vec![circle(at, scaled(1.0) as f64, 25)],
        };
        let mut elements: Vec<Vec<Element>> = (0..6).map(|_| Vec::new()).collect();
        for (l, layer) in elements.iter_mut().enumerate().skip(3) {
            layer.push(element(l, if l < 5 { vec![0] } else { Vec::new() }));
        }
        land_gracious(&s, &v, &mut elements, 3, 0);
        assert!(elements[3][0].st.deleted);
        assert!(!elements[4][0].st.deleted && elements[4][0].st.result == Some(at));
        assert!(!elements[5][0].st.deleted && elements[5][0].st.result.is_none());
    }

    /// A hole that opens in the middle of a merged island (layer 4) is cut
    /// out of the layers below down to where it stands (the first layer's
    /// pad); one beside a wall below, or with the part in it, is left.
    #[test]
    fn a_hole_opening_inside_an_island_is_carried_down() {
        let ring = |x: f64, y: f64, side: f64| -> Path {
            let mut r = square(x, y, side).remove(0);
            r.reverse();
            r
        };
        let mut part = vec![Paths::new(); 6];
        part[4] = square(37.0, 37.0, 1.0);
        let v = Volumes::new(part, &[(0.0, 0.0), (200.0, 0.0), (200.0, 200.0), (0.0, 200.0)], &volume_settings());
        let line_w = scaled(0.42) as f64;
        let island = |holes: &[Path]| {
            let mut p = square(10.0, 10.0, 30.0);
            p.extend(holes.iter().cloned());
            p
        };
        // Holes: one in the middle, one whose wall prints 1.8 mm from the
        // island's wall, one around the part.
        let middle = ring(24.0, 24.0, 2.0);
        let edge = ring(10.8, 24.0, 1.0);
        let around = ring(36.0, 36.0, 3.0);
        let mut out: Vec<SupportLayer> = (0..5).map(|_| SupportLayer { base: island(&[]), ..SupportLayer::default() }).collect();
        out[4].base = island(&[middle.clone(), edge, around]);
        carry_gaps_down(&v, line_w, &mut out);
        let has_hole_at = |p: &Paths, x: f64, y: f64| !inside(p, nudl_geom::point_mm(x, y));
        for (l, layer) in out.iter().enumerate().take(4).skip(1) {
            assert!(has_hole_at(&layer.base, 25.0, 25.0), "layer {l}: the middle hole was not carried down");
            assert!(!has_hole_at(&layer.base, 11.3, 24.5), "layer {l}: the hole by the wall was carried down");
            assert!(!has_hole_at(&layer.base, 37.5, 37.5), "layer {l}: the hole around the part was carried down");
        }
        assert!(!has_hole_at(&out[0].base, 25.0, 25.0), "the first layer's pad was cut");
    }

    /// An island that splits in two higher up (a 2 mm channel through its
    /// middle on layer 4): the channel is cut down the layers below, so the
    /// facing walls print on walls, down to the first layer's pad.
    #[test]
    fn a_split_inside_an_island_is_carried_down() {
        let v = Volumes::new(vec![Paths::new(); 6], &[(0.0, 0.0), (200.0, 0.0), (200.0, 200.0), (0.0, 200.0)], &volume_settings());
        let mut out: Vec<SupportLayer> = (0..5).map(|_| SupportLayer { base: square(10.0, 10.0, 30.0), ..SupportLayer::default() }).collect();
        let p = |x: f64, y: f64| nudl_geom::point_mm(x, y);
        out[4].base = vec![
            vec![p(10.0, 10.0), p(24.0, 10.0), p(24.0, 40.0), p(10.0, 40.0)],
            vec![p(26.0, 10.0), p(40.0, 10.0), p(40.0, 40.0), p(26.0, 40.0)],
        ];
        carry_gaps_down(&v, scaled(0.42) as f64, &mut out);
        for (l, layer) in out.iter().enumerate().take(4) {
            assert_eq!(inside(&layer.base, p(25.0, 25.0)), l == 0, "layer {l}");
            assert!(inside(&layer.base, p(20.0, 25.0)) && inside(&layer.base, p(30.0, 25.0)), "layer {l}");
        }
    }

    /// The per-island carry (only islands wide enough to have a core, with
    /// box prefilters) cuts exactly what the whole-layer one did: narrow
    /// branches, a wide island with a hole opening and one splitting.
    #[test]
    fn the_local_carry_matches_the_whole_layer_one() {
        fn whole_layer(v: &Volumes, line_w: f64, out: &mut [SupportLayer]) {
            let reach = scaled(2.0) as f64;
            for l in (2..out.len()).rev() {
                if out[l - 1].base.is_empty() {
                    continue;
                }
                let below = &out[l - 1];
                let walls = nudl_geom::offset(&nudl_geom::offset(&below.base, 10.0, Join::Miter), -(10.0 + 0.5 * line_w), Join::Miter);
                let core = nudl_geom::offset(&walls, -reach, Join::Miter);
                if core.is_empty() {
                    continue;
                }
                let mut covered = out[l].base.clone();
                covered.extend(out[l].roof.iter().cloned());
                covered.extend(out[l].floor.iter().cloned());
                covered.extend(v.collision(0.0, l.min(v.layer_count() - 1), true).iter().cloned());
                let open = nudl_geom::difference(&out[l - 1].base, &covered);
                let hanging: Paths = nudl_geom::union_ex(&open)
                    .into_iter()
                    .map(|g| g.to_paths())
                    .filter(|g| area(&nudl_geom::intersection(g, &core)) > tiny_area())
                    .flatten()
                    .collect();
                if !hanging.is_empty() {
                    out[l - 1].base = nudl_geom::difference(&out[l - 1].base, &hanging);
                }
            }
        }
        let p = |x: f64, y: f64| nudl_geom::point_mm(x, y);
        let v = Volumes::new(vec![Paths::new(); 6], &[(0.0, 0.0), (200.0, 0.0), (200.0, 200.0), (0.0, 200.0)], &volume_settings());
        let narrow: Paths = (0..8).map(|k| circle(p(100.0 + 3.0 * f64::from(k), 100.0), scaled(1.0) as f64, 25)).collect();
        let layer = |top: bool| {
            let mut base = narrow.clone();
            base.extend(square(10.0, 10.0, 30.0));
            if top {
                let mut hole = square(24.0, 24.0, 2.0).remove(0);
                hole.reverse();
                base.push(hole);
                base.push(vec![p(50.0, 10.0), p(64.0, 10.0), p(64.0, 40.0), p(50.0, 40.0)]);
                base.push(vec![p(66.0, 10.0), p(80.0, 10.0), p(80.0, 40.0), p(66.0, 40.0)]);
            } else {
                base.extend(square(50.0, 10.0, 30.0));
            }
            SupportLayer { base: nudl_geom::union(&base), ..SupportLayer::default() }
        };
        let make = || -> Vec<SupportLayer> { (0..5).map(|l| layer(l == 4)).collect() };
        let (mut a, mut b) = (make(), make());
        carry_gaps_down(&v, scaled(0.42) as f64, &mut a);
        whole_layer(&v, scaled(0.42) as f64, &mut b);
        for (l, (x, y)) in a.iter().zip(&b).enumerate() {
            let diff = |m: &Paths, n: &Paths| area(&nudl_geom::difference(m, n)) + area(&nudl_geom::difference(n, m));
            assert!(diff(&x.base, &y.base) < tiny_area(), "layer {l}");
        }
        // And the cuts happened: the hole and the split reach layer 1.
        assert!(!inside(&a[1].base, p(25.0, 25.0)) && !inside(&a[1].base, p(65.0, 25.0)));
    }

    /// `polyline_sample_next_point_at_distance` takes a segment the circle
    /// only grazes (`l2_intersection > -SCALED_EPSILON`, 100 nm short), and
    /// the base's tip lines follow `support_angle`.
    #[test]
    fn tip_sampling_matches_bambus_tolerance_and_angle() {
        let line = [Point::new(0, 0), Point::new(10_000, 0)];
        let start = Point::new(5_000, 1_000);
        // 50 nm² short of touching the segment (nudl's old -1 refused it).
        let dist = (1_000_000f64 - 50.0).sqrt();
        assert!(sample_next(&line, start, 0, dist).is_some());
        assert!(sample_next(&line, start, 0, 900.0).is_none());
        let angle_of = |deg: &str| {
            let raw = {
                let mut r = nudl_profile::bundled::a1_standard_pla().unwrap().merged();
                r.set_text("support_angle", deg);
                r
            };
            let cfg = PrintConfig::from_raw(&raw, nudl_profile::BedType::TexturedPei).unwrap();
            let s = Settings::new(&cfg);
            let lines = tip_lines(&s, &square(100.0, 100.0, 20.0), false, 0);
            // The direction most of the length runs in: the infill lines
            // (the joined polylines also run along the square's sides).
            let mut by_dir = [0.0f64; 180];
            for w in lines.iter().flat_map(|l| l.windows(2)) {
                let deg = ((w[1].y - w[0].y) as f64).atan2((w[1].x - w[0].x) as f64).to_degrees().rem_euclid(180.0);
                by_dir[(deg.round() as usize) % 180] += nudl_geom::dist(w[0], w[1]);
            }
            by_dir.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0 as f64
        };
        let (zero, ninety) = (angle_of("0"), angle_of("90"));
        assert!(((zero - ninety).abs() - 90.0).abs() < 1.0, "{zero} {ninety}");
    }

    /// Bambu's `ensure_maximum_distance_polyline` on a zig-zag (lines 0.92
    /// mm apart, as the roof's tip lines): every point stays the distance
    /// away from every other, so tips spread about 1.78 mm in both
    /// directions, not in rows 0.92 mm apart; a short line gets its middle.
    #[test]
    fn tips_on_a_zig_zag_keep_their_distance_both_ways() {
        let p = |x: f64, y: f64| nudl_geom::point_mm(x, y);
        let mut zig = Path::new();
        for k in 0..12 {
            let x = 0.92 * f64::from(k);
            let (a, b) = if k % 2 == 0 { (0.0, 10.0) } else { (10.0, 0.0) };
            zig.push(p(x, a));
            zig.push(p(x, b));
        }
        let d = scaled(1.78) as f64;
        let pts = sample_lines(&[zig], d, 1).remove(0);
        for (i, a) in pts.iter().enumerate() {
            for b in &pts[i + 1..] {
                assert!(nudl_geom::dist(*a, *b) >= d - 2.0, "{a:?} {b:?}");
            }
        }
        // About one tip per 1.78 mm square over the 10 x 10 mm area, not
        // the 12 x 6 = 72 of rows along each line.
        assert!((20..50).contains(&pts.len()), "{} tips", pts.len());
        let short = sample_lines(&[vec![p(0.0, 0.0), p(2.0, 0.0)]], d, 1).remove(0);
        assert_eq!(short, vec![p(1.0, 0.0)]);
    }

    #[test]
    fn nothing_is_left_over_nothing() {
        let settings = volume_settings();
        // No part: a branch at (10, 10) from the bed up, with a roof on
        // layers 3 and 4; a roof at (50, 50) and a floor at (80, 80) on no
        // branch.
        let v = Volumes::new(vec![Paths::new(); 5], &[(0.0, 0.0), (200.0, 0.0), (200.0, 200.0), (0.0, 200.0)], &settings);
        let mut out: Vec<SupportLayer> = (0..5)
            .map(|l| SupportLayer { base: if l < 3 { square(10.0, 10.0, 3.0) } else { Paths::new() }, ..SupportLayer::default() })
            .collect();
        for layer in &mut out[3..5] {
            layer.roof = [square(9.0, 9.0, 5.0), square(50.0, 50.0, 5.0)].concat();
        }
        out[2].floor = square(80.0, 80.0, 3.0);
        drop_floating(&v, 1, &mut out);
        let at = |p: &Paths, x: f64| p.iter().flatten().any(|q| (nudl_geom::unscaled(q.x) - x).abs() < 6.0);
        for (l, layer) in out.iter().enumerate() {
            if l < 3 {
                assert!(at(&layer.base, 10.0), "layer {l}: the branch went");
            } else {
                assert!(at(&layer.roof, 10.0), "layer {l}: the roof on the branch went");
                assert!(!at(&layer.roof, 50.0), "layer {l}: the roof over nothing stayed");
            }
        }
        assert!(out[2].floor.is_empty(), "the floor over nothing stayed");
    }
}
