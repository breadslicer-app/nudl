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
    /// Spacing of the roof lines the tips are placed on, and of the regular
    /// lines (no roof).
    pub(crate) roof_line_step: f64,
    pub(crate) regular_line_step: f64,
    pub(crate) connect_length: f64,
    pub(crate) min_roof_area: f64,
    pub(crate) resolution: f64,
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
        let support_bottom_height = if s.interface_top_layers > 0 && s.interface_bottom_layers != 0 {
            let n = if s.interface_bottom_layers > 0 { s.interface_bottom_layers as f64 } else { f64::from(s.interface_top_layers) };
            n * layer_h
        } else {
            0.0
        };
        // Interface flow: the support line width at the layer height.
        let iface_spacing = line_w - layer_h * (1.0 - std::f64::consts::FRAC_PI_4);
        let iface_density = (iface_spacing / (sc(s.interface_spacing) + iface_spacing)).min(1.0);
        let base_spacing = iface_spacing;
        let branch_distance = sc(s.tree_branch_distance);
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
            z_bottom: (sc(s.bottom_z_distance) / layer_h).round() as usize,
            roof_layers: s.interface_top_layers as usize,
            floor_layers: ((support_bottom_height + layer_h / 2.0) / layer_h) as usize,
            min_dtt_to_model: (sc(1.0) / layer_h).ceil() as usize,
            max_to_model_inc: sc(1.0) / 2.0,
            rests_on_model: !s.on_build_plate_only,
            roof_line_step: iface_spacing / iface_density,
            regular_line_step: base_spacing + branch_distance,
            connect_length: line_w * 100.0 / 30.0 + (2.0 * min_r - line_w).max(0.0),
            min_roof_area: sc(1.0) * sc(1.0),
            resolution: sc(cfg.resolution),
        }
    }

    /// `getRadius`.
    fn radius_at(&self, dtt: usize, efi: f64) -> f64 {
        let base = if dtt <= self.tip_layers {
            self.min_r + (self.branch_r - self.min_r) * dtt as f64 / self.tip_layers as f64
        } else {
            self.branch_r + (dtt - self.tip_layers) as f64 * self.r_inc
        };
        (base + efi * (self.bp_inc - self.r_inc).max(0.0)).floor()
    }

    /// `recommendedMinRadius`: wider feet near the bed.
    fn recommended_min_radius(&self, layer: usize) -> f64 {
        let widened = self.layer_start_bp as f64 - layer as f64;
        if widened > 0.0 { self.branch_r + widened * self.bp_inc } else { 0.0 }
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

/// Lines over `area` at `angle_deg`, `step` apart, for placing tips
/// (`generate_support_infill_lines`).
fn tip_lines(area: &Paths, angle_deg: f64, step: f64) -> Vec<Path> {
    let polys = nudl_geom::union_ex(area);
    crate::infill::rectilinear(&polys, angle_deg, step, 0.0)
        .into_iter()
        .flat_map(|p| p.chunks(2).map(<[Point]>::to_vec).collect::<Vec<_>>())
        .collect()
}

/// Points along each polyline at most `distance` apart, at least
/// `min_points` per line (`ensure_maximum_distance_polyline`, simplified:
/// even spacing along the line).
fn sample_lines(lines: &[Path], distance: f64, min_points: usize) -> Vec<Vec<Point>> {
    let mut out = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let len = nudl_geom::length(line, false);
        if len < 2.0 * distance && min_points <= 1 {
            out.push(vec![point_at(line, len / 2.0)]);
            continue;
        }
        let count = ((len / distance).floor() as usize + 1).max(min_points);
        let step = if count > 1 { len / (count - 1) as f64 } else { 0.0 };
        out.push((0..count).map(|i| point_at(line, step * i as f64)).collect());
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
        if !inside(self.v.avoidance(s.min_r, layer, Speed::Fast, false, true), p) {
            Some(Status::BedSafe)
        } else if s.rests_on_model && !inside(self.v.avoidance(s.min_r, layer, Speed::Fast, true, true), p) {
            Some(Status::ModelGracious)
        } else if s.rests_on_model && !inside(self.v.collision(s.min_r, layer, true), p) {
            Some(Status::Model)
        } else {
            None
        }
    }

    fn add_tip(&mut self, p: Point, layer: usize, status: Status, roof: bool, dont_move_until: usize) {
        let cell = ((self.s.min_r + 1.0) / 10.0).max(1.0);
        let key = ((p.x as f64 / cell) as i64, (p.y as f64 / cell) as i64);
        if !self.seen[layer].insert(key) {
            return;
        }
        let to_bp = status == Status::BedSafe;
        let st = State {
            target_height: layer,
            next_position: p,
            layer,
            eff: 0,
            dtt: 0,
            to_bp,
            gracious: to_bp || status == Status::ModelGracious,
            efi: 0.0,
            use_min_xy: self.s.xy > self.s.xy_min,
            supports_roof: roof,
            dont_move_until,
            can_use_safe: to_bp,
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
                        let ls = sample_lines(&tip_lines(&last, -45.0, s.roof_line_step), s.connect_length, 1);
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
                let (angle, step) = if supports_roof { (-45.0, s.roof_line_step) } else { (0.0, s.regular_line_step) };
                let lines = tip_lines(&area_p, angle, step);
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
    if set.increase_radius && check(&cur, &to_bp, &to_model) > tiny_area() {
        // Wider feet near the bed.
        let foot_inc = (s.bp_inc - s.r_inc).max(0.0);
        if foot_inc > 0.0 && cur.to_bp {
            let planned = ((s.recommended_min_radius(below) - s.radius(&cur)) / foot_inc).min(1.0);
            if planned > 0.0 && s.radius(&cur) >= s.branch_r && s.radius(&cur) >= s.inc_until_r {
                let next = s.radius_at(cur.eff, cur.efi + planned);
                if v.ceil_radius(next, set.use_min) <= v.ceil_radius(radius, set.use_min)
                    || area(&nudl_geom::difference(&increased, v.avoidance(next, below, set.speed, false, set.use_min))) > tiny_area()
                {
                    let before = v.ceil_radius(radius, set.use_min);
                    cur.efi += planned;
                    radius = s.collision_radius(&cur);
                    if v.ceil_radius(radius, set.use_min) != before {
                        to_bp = nudl_geom::difference(&increased, v.avoidance(radius, below, set.speed, false, set.use_min));
                        if s.rests_on_model {
                            to_model = nudl_geom::difference(
                                &increased,
                                if cur.gracious {
                                    v.avoidance(radius, below, set.speed, true, set.use_min)
                                } else {
                                    v.collision(radius, below, set.use_min)
                                },
                            );
                        }
                    }
                }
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
        push(&mut order, inc(Speed::Fast, fast, true, false));
        push(&mut order, inc(Speed::Fast, fast, false, true));
    } else {
        push(&mut order, inc(Speed::Slow, slow, true, true));
        push(&mut order, inc(Speed::Slow, slow, false, true));
        if elem_dtt < s.tip_layers {
            push(&mut order, inc(Speed::Fast, slow, true, true));
        }
        push(&mut order, inc(Speed::Fast, fast, true, true));
        push(&mut order, inc(Speed::Fast, fast, false, true));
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
            let influence = nudl_geom::simplify(&nudl_geom::union(&influence), scaled(0.025) as f64, true);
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
        out.efi = (r.abs() / foot).floor();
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
        },
    );
    let num_support = num_layers - z_delta;
    // Feet grow to `bp_r`; the XY gap is added on top for regular checks.
    v.precalculate(scaled(7.5) as f64 / 2.0 + s.xy + scaled(1.0) as f64, s.rests_on_model);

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
    let debug = std::env::var_os("NUDL_SUPPORT_DEBUG").is_some();
    let t0 = std::time::Instant::now();
    if debug {
        eprintln!("support: {} tips over {} layers", elements.iter().map(Vec::len).sum::<usize>(), num_support);
    }

    // Influence areas, layer by layer down.
    for layer in (1..num_support).rev() {
        if elements[layer].is_empty() {
            continue;
        }
        let current = std::mem::take(&mut elements[layer]);
        let mut items: Vec<Merging> = current
            .par_iter()
            .enumerate()
            .filter_map(|(i, e)| increase_one(&s, &v, layer, i, e))
            .collect();
        // Elements that could not move along keep no child.
        elements[layer] = current;
        let (bypass, mut rest): (Vec<Merging>, Vec<Merging>) =
            items.drain(..).partition(|m| m.to_bp.is_empty() && m.to_model.is_empty());
        let before = rest.len() + bypass.len();
        let tm = std::time::Instant::now();
        merge_layer(&s, &v, layer, &mut rest);
        if debug {
            eprintln!("  layer {layer}: {before} -> {} ({:?} merge, {:?} total)", rest.len() + bypass.len(), tm.elapsed(), t0.elapsed());
        }
        for m in bypass.into_iter().chain(rest) {
            if m.influence.is_empty() {
                continue;
            }
            let area = nudl_geom::union(&m.influence);
            elements[layer - 1].push(Element { st: m.st, parents: m.parents, area });
        }
    }

    // Nodes, bottom up.
    create_nodes(&s, &v, &mut elements);

    // Branches.
    smooth(&s, &v, &mut elements);
    draw(&s, &v, &elements, &roofs, num_layers, layers)
}

/// `create_nodes_from_area`: from the bed up, every element gets a point
/// inside its influence area, as close as possible to its child's.
fn create_nodes(s: &Settings, v: &Volumes, elements: &mut [Vec<Element>]) {
    let n = elements.len();
    for layer in 0..n {
        let (lower, upper) = elements.split_at_mut(layer + 1);
        let here = &mut lower[layer];
        let mut above = upper.first_mut();
        if let Some(a) = above.as_deref_mut() {
            for e in a.iter_mut() {
                e.st.marked = false;
            }
        }
        for e in here.iter_mut() {
            if layer == 0 {
                e.st.result = Some(move_inside_if_outside(&e.area, e.st.next_position));
            } else if e.st.result.is_none() {
                if e.st.to_bp || (e.st.dtt < s.min_dtt_to_model && !e.st.supports_roof) {
                    e.st.deleted = true;
                } else {
                    // Rests on the part here, if the part is within reach
                    // under it; a branch ending in mid-air is dropped (and
                    // the deletion travels up its parents).
                    let p = move_inside_if_outside(&e.area, e.st.next_position);
                    let below = (layer - 1).min(v.layer_count() - 1);
                    if inside(v.collision(s.radius(&e.st), below, true), p) {
                        e.st.result = Some(p);
                    } else {
                        e.st.deleted = true;
                    }
                }
            }
            // A tip nothing below reached.
            if layer > 0 && !e.st.deleted && !e.st.marked && e.st.target_height == layer {
                e.st.deleted = true;
            }
            if e.st.deleted {
                if let Some(a) = above.as_deref_mut() {
                    for &p in &e.parents {
                        a[p as usize].st.result = None;
                    }
                }
                continue;
            }
            if let (Some(a), Some(r)) = (above.as_deref_mut(), e.st.result) {
                for &p in &e.parents {
                    let pe = &mut a[p as usize];
                    if pe.st.result.is_none() {
                        pe.st.result = Some(move_inside_if_outside(&pe.area, r));
                    }
                    pe.st.marked = true;
                }
            }
        }
    }
}

/// Organic smoothing (`organic_smooth_branches_avoid_collisions`, the
/// `TREE_SUPPORT_ORGANIC_NUDGE_NEW` variant Bambu builds), in 2D: each node
/// but the tips and the roots resting on the part moves halfway to the
/// average of its neighbours (its parents weighted by its own radius, its
/// child by their sum), at most 0.2 mm per pass, unless that puts it into
/// the part. Bambu runs another pass only while some node still collides
/// (it nudges those out; here a colliding node just does not move), so a
/// pass with no collision is the last: tips merge as sharply as they were
/// routed.
fn smooth(s: &Settings, v: &Volumes, elements: &mut [Vec<Element>]) {
    let n = elements.len();
    // Child of each element: (layer, index) -> index below.
    let mut child: Vec<Vec<Option<u32>>> = elements.iter().map(|l| vec![None; l.len()]).collect();
    for layer in 0..n.saturating_sub(1) {
        for (i, e) in elements[layer].iter().enumerate() {
            if e.st.deleted || e.st.result.is_none() {
                continue;
            }
            for &p in &e.parents {
                child[layer + 1][p as usize] = Some(i as u32);
            }
        }
    }
    let max_nudge = scaled(0.2) as f64;
    let mut last_colliding = usize::MAX;
    for _ in 0..100 {
        let prev: Vec<Vec<Option<Point>>> = elements.iter().map(|l| l.iter().map(|e| e.st.result).collect()).collect();
        let mut colliding = 0usize;
        for layer in 0..n {
            for i in 0..elements[layer].len() {
                let e = &elements[layer][i];
                let Some(pos) = prev[layer][i] else { continue };
                if e.st.deleted || e.parents.is_empty() {
                    continue;
                }
                let below = child[layer][i];
                if below.is_none() && layer > 0 {
                    continue;
                }
                let own_r = s.radius(&e.st);
                if inside(v.collision(own_r, layer.min(v.layer_count() - 1), true), pos) {
                    colliding += 1;
                }
                let mut ax = 0.0;
                let mut ay = 0.0;
                let mut w = 0.0;
                for &p in &e.parents {
                    if let Some(q) = prev.get(layer + 1).and_then(|l| l[p as usize]) {
                        ax += own_r * q.x as f64;
                        ay += own_r * q.y as f64;
                        w += own_r;
                    }
                }
                if let Some(b) = below
                    && let Some(q) = prev[layer - 1][b as usize]
                {
                    let r = w;
                    ax += r * q.x as f64;
                    ay += r * q.y as f64;
                    w += r;
                }
                if w <= 0.0 {
                    continue;
                }
                let (tx, ty) = (0.5 * pos.x as f64 + 0.5 * ax / w, 0.5 * pos.y as f64 + 0.5 * ay / w);
                let (dx, dy) = (tx - pos.x as f64, ty - pos.y as f64);
                let d = dx.hypot(dy);
                if d < 1.0 {
                    continue;
                }
                let f = d.min(max_nudge) / d;
                let np = Point::new(pos.x + (dx * f).round() as i64, pos.y + (dy * f).round() as i64);
                let r = s.radius(&elements[layer][i].st);
                if inside(v.collision(r, layer.min(v.layer_count() - 1), true), np) {
                    continue;
                }
                elements[layer][i].st.result = Some(np);
            }
        }
        // Another pass only while collisions remain and get fewer.
        if colliding == 0 || colliding >= last_colliding {
            break;
        }
        last_colliding = colliding;
    }
}

/// Branches that end on the part without a placeable top under them are
/// carried down until they land on it (Bambu's `bottom_extra_slices`): at
/// most `5 r / layer height` layers, while what is left of the branch's
/// circle (outside the part) stays big enough.
fn extend_roots(s: &Settings, v: &Volumes, elements: &[Vec<Element>], child: &[Vec<Option<u32>>], out: &mut [SupportLayer]) {
    let layer_h = scaled(0.2) as f64;
    for (layer, es) in elements.iter().enumerate().skip(1) {
        for (i, e) in es.iter().enumerate() {
            // Gracious ones too: Bambu searches down for their landing
            // (`set_to_model_contact_to_model_gracious`); this stops where
            // the part is, which is the same place.
            if e.st.deleted || child[layer][i].is_some() {
                continue;
            }
            let Some(p) = e.st.result else { continue };
            let r = s.radius(&e.st);
            let stop = (0.2 * std::f64::consts::PI * r * r).max(0.5 * std::f64::consts::PI * s.branch_r * s.branch_r);
            let max_layers = (5.0 * r / layer_h) as usize;
            let mut rest = vec![circle(p, r, 25)];
            for k in (layer.saturating_sub(max_layers)..layer).rev() {
                rest = nudl_geom::difference(&rest, v.collision(0.0, k.min(v.layer_count() - 1), false));
                if area(&rest) < stop {
                    break;
                }
                let mut b = std::mem::take(&mut out[k].base);
                b.extend(rest.iter().cloned());
                out[k].base = nudl_geom::union(&b);
            }
        }
    }
}

/// Removes, from the bed up, support islands with nothing under them (no
/// support and no part within 2 mm on the 2 layers below), so no branch can
/// start in mid-air whatever went wrong above. What is removed is gone for
/// the layers above too.
fn drop_floating(v: &Volumes, out: &mut [SupportLayer]) {
    let reach = scaled(2.0) as f64;
    for l in 1..out.len() {
        let mut under = Paths::new();
        #[allow(clippy::needless_range_loop)]
        for k in l.saturating_sub(2)..l {
            under.extend(out[k].base.iter().cloned());
            under.extend(out[k].floor.iter().cloned());
            under.extend(out[k].roof.iter().cloned());
            if k < v.layer_count() {
                under.extend(v.outline(k).iter().cloned());
            }
        }
        if under.is_empty() {
            out[l] = SupportLayer::default();
            continue;
        }
        let under = nudl_geom::offset(&nudl_geom::union(&under), reach, Join::Miter);
        let keep = |paths: &Paths| -> Paths {
            nudl_geom::union_ex(paths)
                .into_iter()
                .filter(|isl| !nudl_geom::intersection(&isl.to_paths(), &under).is_empty())
                .flat_map(|isl| isl.to_paths())
                .collect()
        };
        let base = keep(&out[l].base);
        out[l].base = base;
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
                            if layer > 0 && s.floor_layers > 0 {
                                // A branch standing on the part: floor
                                // interface where it touches a top.
                                let c = vec![circle(p, r, circle_points)];
                                floors.extend(nudl_geom::intersection(&c, &grown(v.placeable(0.0, layer), r)));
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
            let floor = if floors.is_empty() { Paths::new() } else { nudl_geom::difference(&nudl_geom::union(&floors), &roof) };
            let mut covered = roof.clone();
            covered.extend(floor.iter().cloned());
            let base = if covered.is_empty() { base } else { nudl_geom::difference(&base, &covered) };
            SupportLayer { base, roof, floor }
        })
        .collect();
    out.truncate(num_layers);
    extend_roots(s, v, elements, &child, &mut out);
    drop_floating(v, &mut out);
    out
}
