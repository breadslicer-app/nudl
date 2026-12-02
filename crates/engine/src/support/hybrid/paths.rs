//! `TreeSupport::generate_toolpaths` and the `SupportCommon.cpp` path
//! generators it calls (`tree_supports_generate_paths`,
//! `fill_expolygons_with_sheath_generate_paths`, `make_perimeter_and_infill`).

use std::collections::HashMap;

use clipper2_rust::{EndType, JoinType};
use nudl_geom::{ExPolygon, ExPolygons, Join, Path, Paths, Point};
use rayon::prelude::*;

use super::geo::{self, BBox, EPSILON, SCALED_EPSILON, offset_ex, scale};
use super::{AreaKind, BaseFill, Obj, Params, PrintLayer, TsLayer, support_spacing};
use crate::fill::FillGroup;
use crate::fill::rectilinear::{LinesParams, fill_by_lines};
use crate::toolpath::{ExtrusionPath, Role};

/// A flow: line width and height, mm.
#[derive(Clone, Copy, Debug)]
struct Flow {
    width: f64,
    height: f64,
}

impl Flow {
    fn spacing(&self) -> f64 {
        support_spacing(self.width, self.height)
    }
    fn scaled_spacing(&self) -> f64 {
        scale(self.spacing())
    }
    fn scaled_width(&self) -> f64 {
        scale(self.width)
    }
}

fn open(role: Role, points: Path, f: Flow) -> ExtrusionPath {
    ExtrusionPath { role, points, closed: false, width: f.width, height: f.height, speed_cap: 0.0 }
}

fn closed(role: Role, points: Path, f: Flow) -> ExtrusionPath {
    ExtrusionPath { role, points, closed: true, width: f.width, height: f.height, speed_cap: 0.0 }
}

/// A rectilinear (or support-base) filler (`Fill`): its angle, the layer id
/// that alternates it, the spacing and the pattern's reference point.
#[derive(Clone, Copy, Debug)]
struct Filler {
    /// `Fill::angle`, radians.
    angle: f64,
    /// `Fill::layer_id` (`None` = `size_t(-1)`).
    layer_id: Option<usize>,
    spacing: f64,
    refpt: Point,
}

impl Filler {
    /// `_infill_direction`'s angle: the filler's, turned 90° on odd layer
    /// ids, plus 90°.
    fn direction(&self) -> f64 {
        let mut a = self.angle as f32;
        if let Some(id) = self.layer_id
            && id & 1 == 1
        {
            a += std::f32::consts::FRAC_PI_2;
        }
        f64::from(a + std::f32::consts::FRAC_PI_2)
    }
}

/// `FillRectilinear::fill_surface` (by lines, `dont_adjust`).
fn fill_rectilinear(area: &ExPolygon, f: &Filler, density: f64) -> Vec<Path> {
    let mut out = Vec::new();
    let params = LinesParams {
        angle: f.direction(),
        refpt: f.refpt,
        spacing: f.spacing,
        overlap: 0.0,
        density,
        dont_adjust: true,
        monotonic: false,
        dont_connect: false,
        link_max_length: 0.0,
        consistent: None,
    };
    let _ = fill_by_lines(area, &params, &mut out);
    out
}

/// `FillSupportBase::fill_surface` (FillRectilinear.cpp:3175-3197): vertical
/// lines at the support spacing joined along the boundary by
/// `connect_base_support`. `FillSupportBase::_layer_angle` is 0, so the
/// layer id never turns it. Polylines under 2 points are dropped, as
/// `extrusion_entities_append_paths` drops them (`is_valid`).
fn fill_support_base(area: &ExPolygon, f: &Filler, density: f64) -> Vec<Path> {
    use crate::fill::rectilinear::SupportBaseParams;
    let params = SupportBaseParams {
        angle: f.angle as f32 + std::f32::consts::FRAC_PI_2,
        refpt: f.refpt,
        spacing: f.spacing,
        overlap: 0.0,
        density: density as f32,
    };
    let mut out = crate::fill::rectilinear::fill_support_base(area, &params);
    out.retain(|pl| pl.len() >= 2);
    out
}

/// `FillConcentric::fill_surface` (classic): loops `spacing / density`
/// apart from the outside in, each started at the point nearest the
/// previous end.
fn fill_concentric(area: &ExPolygon, spacing: f64, density: f64) -> Vec<Path> {
    let mut out = Vec::new();
    let min_spacing = scale(spacing) as i64;
    let distance = (min_spacing as f64 / density) as i64;
    for e in offset_ex(std::slice::from_ref(area), -0.5 * scale(spacing)) {
        let mut loops: Paths = e.to_paths();
        let mut last = vec![e];
        while !last.is_empty() {
            last = geo::offset2_ex(&last, -((distance + min_spacing / 2) as f64), (min_spacing / 2) as f64);
            loops.extend(nudl_geom::to_paths(&last));
        }
        let loops = nudl_geom::union_outside_in(&loops);
        let mut last_pos = Point::new(0, 0);
        for l in loops {
            if l.is_empty() {
                continue;
            }
            let k = l.iter().enumerate().min_by_key(|(_, q)| {
                let (dx, dy) = ((q.x - last_pos.x) as i128, (q.y - last_pos.y) as i128);
                dx * dx + dy * dy
            });
            let k = k.map_or(0, |x| x.0);
            let mut pl: Path = l[k..].iter().chain(l[..k].iter()).copied().collect();
            pl.push(l[k]);
            last_pos = pl[pl.len() - 1];
            if pl.len() >= 2 {
                out.push(pl);
            }
        }
    }
    out
}

/// `closing_ex(polygons, eps, eps + d)`.
fn closing_ex(polys: &Paths, d: f64) -> ExPolygons {
    let grown = geo::offset_paths(polys, SCALED_EPSILON, Join::Miter);
    nudl_geom::union_ex(&geo::offset_paths(&grown, -(SCALED_EPSILON + d), Join::Miter))
}

/// `Polyline::clip_end`.
fn clip_end(pl: &mut Path, mut len: f64) {
    while len > 0.0 && pl.len() >= 2 {
        let n = pl.len();
        let (a, b) = (pl[n - 2], pl[n - 1]);
        let d = geo::norm(geo::sub(b, a));
        if d > len {
            let t = (d - len) / d;
            pl[n - 1] = Point::new(a.x + ((b.x - a.x) as f64 * t) as i64, a.y + ((b.y - a.y) as f64 * t) as i64);
            return;
        }
        pl.pop();
        len -= d;
    }
}

/// `draw_perimeters`: the rings, holes reversed, closed and clipped.
fn draw_perimeters(e: &ExPolygon, clip: f64) -> Vec<Path> {
    let mut out = Vec::new();
    for (i, ring) in std::iter::once(&e.contour).chain(e.holes.iter()).enumerate() {
        let mut pl = ring.clone();
        pl.push(ring[0]);
        if i > 0 {
            pl.reverse();
        }
        clip_end(&mut pl, clip);
        out.push(pl);
    }
    out
}

/// `shrink_expolygon_with_contour_idx`: the expolygon shrunk by `delta`,
/// each vertex tagged with the ring it came from (-1 where an offset hole
/// cuts the offset contour).
fn shrink_with_contour_idx(e: &ExPolygon, delta: f64) -> Vec<Vec<(Point, i32)>> {
    let off = |ring: &Path, d: f64| -> Paths { clipper2_rust::inflate_paths_64(&vec![ring.clone()], d, JoinType::Miter, EndType::Polygon, 1.2, 0.0) };
    let contours = off(&e.contour, -delta);
    if contours.is_empty() {
        return Vec::new();
    }
    let tag = |paths: &Paths, t: i32, map: &mut HashMap<(i64, i64), i32>| {
        for p in paths {
            for q in p {
                map.insert((q.x, q.y), t);
            }
        }
    };
    let mut tags: HashMap<(i64, i64), i32> = HashMap::new();
    tag(&contours, 0, &mut tags);
    let mut holes = Paths::new();
    for (i, h) in e.holes.iter().enumerate() {
        let mut ccw = h.clone();
        if nudl_geom::area(&ccw) < 0.0 {
            ccw.reverse();
        }
        let grown = off(&ccw, delta);
        tag(&grown, 1 + i as i32, &mut tags);
        holes.extend(grown);
    }
    let result = if holes.is_empty() {
        contours
    } else {
        let d = clipper2_rust::difference_64(&contours, &holes, clipper2_rust::FillRule::NonZero);
        if d.is_empty() {
            return Vec::new();
        }
        d
    };
    result.into_iter().map(|p| p.into_iter().map(|q| (q, tags.get(&(q.x, q.y)).copied().unwrap_or(-1))).collect()).collect()
}

/// `tree_supports_generate_paths`: one wall per branch area (two on thick
/// ones), each loop clockwise and started with a short anchor cut from the
/// next loop inwards. Returns groups (a double wall prints inner first).
fn tree_supports_generate_paths(polys: &Paths, flow: Flow, double_wall_area: f64) -> Vec<FillGroup> {
    let mut out = Vec::new();
    let spacing = flow.scaled_spacing();
    let clip = spacing * 0.15;
    let anchor_length = spacing * 6.0;
    let w = flow.scaled_width();
    for ex in closing_ex(polys, 0.5 * w) {
        let mut eec: Option<Vec<ExtrusionPath>> = None;
        let mut regions = vec![ex.clone()];
        let area = ex.area();
        if double_wall_area > 0.0 && area > double_wall_area {
            let level2 = geo::offset2_ex(std::slice::from_ref(&ex), -1.5 * w, 0.5 * w);
            let mut c = Vec::new();
            if !level2.is_empty() {
                regions = level2.clone();
                for pl in draw_perimeters(&ex, clip) {
                    c.push(open(Role::Support, pl, flow));
                }
            }
            eec = Some(c);
        }
        let regions_area: f64 = geo::total_area(&regions);
        let mut plain = Vec::new();
        for e in &regions {
            let mut anchors = shrink_with_contour_idx(e, w);
            for a in &mut anchors {
                let pts: Path = a.iter().map(|x| x.0).collect();
                if nudl_geom::area(&pts) > 0.0 {
                    a.reverse();
                }
            }
            let can_anchor = !offset_ex(std::slice::from_ref(e), -2.0 * w).is_empty();
            for (idx_loop, ring) in std::iter::once(&e.contour).chain(e.holes.iter()).enumerate() {
                let idx_loop = idx_loop as i32;
                let mut pl = ring.clone();
                if idx_loop == 0 {
                    pl.reverse();
                }
                pl.push(pl[0]);
                clip_end(&mut pl, clip);
                if pl.len() < 2 {
                    continue;
                }
                let seam = pl[pl.len() - 1];
                let (sx, sy) = (seam.x as f64, seam.y as f64);
                let mut best: Option<(usize, usize, f64, (f64, f64))> = None;
                let mut d2min = f64::MAX;
                for (ci, path) in anchors.iter().enumerate() {
                    let n = path.len();
                    for i in 0..n {
                        let j = (i + 1) % n;
                        let (pi, pj) = (path[i], path[j]);
                        if pi.1 != idx_loop && pj.1 != idx_loop {
                            continue;
                        }
                        let (ix, iy, jx, jy) = (pi.0.x as f64, pi.0.y as f64, pj.0.x as f64, pj.0.y as f64);
                        let (vx, vy) = (jx - ix, jy - iy);
                        let l2 = vx * vx + vy * vy;
                        let t = if l2 == 0.0 { 0.0 } else { ((vx * (sx - ix) + vy * (sy - iy)) / l2).clamp(0.0, 1.0) };
                        if (pi.1 == idx_loop || t > EPSILON) && (pj.1 == idx_loop || t < 1.0 - EPSILON) {
                            let fp = (ix + vx * t, iy + vy * t);
                            let d2 = (fp.0 - sx).powi(2) + (fp.1 - sy).powi(2);
                            if d2 < d2min {
                                d2min = d2;
                                best = Some((ci, i, t, fp));
                            }
                        }
                    }
                }
                if let Some((ci, ci_idx, t, cp)) = best
                    && d2min < (w * 3.0).powi(2)
                    && regions_area + scale(EPSILON) > area
                    && can_anchor
                {
                    let path = &anchors[ci];
                    let n = path.len();
                    pl.push(Point::new(cp.0 as i64, cp.1 as i64));
                    let len = nudl_geom::length(&pl, false);
                    let mut remaining = (anchor_length - ((sx - cp.0).hypot(sy - cp.1))).min(len / 12.0);
                    let mut i = ci_idx;
                    let mut j = (i + 1) % n;
                    let (mut pix, mut piy) = (path[i].0.x as f64, path[i].0.y as f64);
                    let (mut pjx, mut pjy) = (path[j].0.x as f64, path[j].0.y as f64);
                    let (mut vx, mut vy) = (pjx - pix, pjy - piy);
                    let mut l = vx.hypot(vy);
                    if remaining < (1.0 - t) * l {
                        pl.push(Point::new((cp.0 + vx * (remaining / l)) as i64, (cp.1 + vy * (remaining / l)) as i64));
                    } else {
                        pl.push(path[j].0);
                        pix = pjx;
                        piy = pjy;
                        i = j;
                        while path[i].1 == idx_loop && remaining > 0.0 {
                            j = (i + 1) % n;
                            pjx = path[j].0.x as f64;
                            pjy = path[j].0.y as f64;
                            vx = pjx - pix;
                            vy = pjy - piy;
                            l = vx.hypot(vy);
                            if i == ci_idx {
                                break;
                            }
                            if remaining <= l {
                                pl.push(Point::new((pix + vx * (remaining / l)) as i64, (piy + vy * (remaining / l)) as i64));
                                break;
                            }
                            pl.push(path[j].0);
                            remaining -= l;
                            i = j;
                            pix = pjx;
                            piy = pjy;
                        }
                    }
                }
                pl.reverse();
                let p = open(Role::Support, pl, flow);
                match &mut eec {
                    Some(c) => c.push(p),
                    None => plain.push(p),
                }
            }
        }
        if let Some(mut c) = eec {
            c.reverse();
            out.push(FillGroup { paths: c, keep_order: true });
        }
        for p in plain {
            out.push(FillGroup { paths: vec![p], keep_order: true });
        }
    }
    out
}

/// `_make_loops` with one wall per region: the region's rings as loops;
/// with more, each next wall from `offset2(-1.4 s, +0.4 s)`, innermost
/// first in the list.
fn make_loops(areas: ExPolygons, wall_count: usize, flow: Flow, role: Role) -> Vec<ExtrusionPath> {
    let mut loops = Vec::new();
    let mut list: std::collections::VecDeque<(ExPolygon, usize)> = areas.into_iter().map(|e| (e, 0)).collect();
    let s = flow.scaled_spacing();
    while let Some((e, depth)) = list.pop_front() {
        for r in e.to_paths() {
            if r.len() >= 3 {
                loops.push(closed(role, r, flow));
            }
        }
        if depth + 1 < wall_count {
            for n in geo::offset2_ex(std::slice::from_ref(&e), -1.4 * s, 0.4 * s) {
                list.push_front((n, depth + 1));
            }
        }
    }
    loops
}

/// `make_perimeter_and_infill`: walls and the filler inside; loops first
/// unless `infill_first`.
#[allow(clippy::too_many_arguments)]
fn make_perimeter_and_infill(area: &ExPolygon, wall_count: usize, flow: Flow, role: Role, filler: &Filler, base: Option<BaseFill>, density: f64, infill_first: bool) -> FillGroup {
    let s = flow.scaled_spacing();
    let mut walls_area = geo::offset_ex_sq(std::slice::from_ref(area), -0.5 * s);
    let to_infill = geo::offset_ex_sq(std::slice::from_ref(area), -(wall_count as f64) * s);
    let mut infill = Vec::new();
    let mut boxes = Vec::new();
    for e in &to_infill {
        let lines = match base {
            Some(BaseFill::SupportBase) => fill_support_base(e, filler, density),
            _ => fill_rectilinear(e, filler, density),
        };
        let b = BBox::of_paths(&lines);
        if !lines.is_empty() {
            boxes.push(b);
        }
        infill.extend(lines.into_iter().map(|l| open(role, l, flow)));
    }
    if wall_count == 0 {
        let a = filler.angle;
        for mut b in boxes {
            if a.cos() >= a.sin() {
                b.min.x -= scale(10.0) as i64;
                b.max.x += scale(10.0) as i64;
            } else {
                b.min.y -= scale(10.0) as i64;
                b.max.y += scale(10.0) as i64;
            }
            let cut = offset_ex(&[geo::ex(b.polygon())], 0.5 * flow.scaled_width());
            walls_area = geo::diff_ex(&walls_area, &cut);
        }
        walls_area.retain(|e| !offset_ex(std::slice::from_ref(e), -flow.scaled_width()).is_empty());
    }
    let loops = make_loops(walls_area, wall_count, flow, role);
    let paths = if infill_first {
        infill.into_iter().chain(loops).collect()
    } else {
        loops.into_iter().chain(infill).collect()
    };
    FillGroup { paths, keep_order: !infill_first }
}

/// The lightning support base (`with_lightning_infill` at the end of
/// `draw_circles`): Bambu's lightning generator over the base areas, the
/// trees of each layer kept by its lower layer's `print_z`.
#[derive(Debug)]
pub(super) struct LightningBase {
    generator: crate::fill::lightning::Generator,
    by_z: HashMap<u64, usize>,
}

/// `MultiPoint::remove_colinear_points` (not around the start).
fn remove_colinear_points(ring: &mut Path) {
    if ring.len() < 3 {
        return;
    }
    let mut i = 1;
    while i + 1 < ring.len() {
        let (a, p, b) = (ring[i - 1], ring[i], ring[i + 1]);
        let (vx, vy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
        let (wx, wy) = ((p.x - a.x) as f64, (p.y - a.y) as f64);
        let l2 = vx * vx + vy * vy;
        let d2 = if l2 == 0.0 {
            wx * wx + wy * wy
        } else {
            let t = (wx * vx + wy * vy) / l2;
            (t * vx - wx).powi(2) + (t * vy - wy).powi(2)
        };
        if d2 < SCALED_EPSILON {
            ring.remove(i);
        } else {
            i += 1;
        }
    }
    if ring.len() < 3 {
        ring.clear();
    }
}

/// Builds the lightning support base: per support layer with nodes, its
/// lower base area as the outline and what of the lower area (shrunk by
/// 2.5 lines) this layer's base does not cover as the overhang.
pub(super) fn lightning_base(p: &Params<'_>, layers: &[TsLayer], node_layers: usize, has_nodes: impl Fn(usize) -> bool) -> LightningBase {
    let cfg = p.cfg;
    let lw = scale(p.support_width);
    let mut contours: Vec<Paths> = Vec::new();
    let mut overhangs: Vec<Paths> = Vec::new();
    let mut by_z = HashMap::new();
    for layer_nr in 1..node_layers.min(layers.len()) {
        let ts = &layers[layer_nr];
        if !has_nodes(layer_nr) || ts.height < EPSILON || ts.area_groups.is_empty() {
            continue;
        }
        let Some(lower) = (0..layer_nr).rev().find(|&l| !layers[l].area_groups.is_empty()) else { continue };
        if lower == 0 {
            continue;
        }
        let base_lower = &layers[lower].base_areas;
        // `offset_ex_2`: Clipper2, round joins.
        let shrunk = nudl_geom::union_ex(&nudl_geom::offset_round(&nudl_geom::to_paths(base_lower), -2.5 * lw, 0.0));
        let mut overhang = geo::diff_ex(&shrunk, &ts.base_areas);
        for e in &mut overhang {
            remove_colinear_points(&mut e.contour);
            if e.contour.len() < 3 {
                e.contour.clear();
                e.holes.clear();
            }
            for h in &mut e.holes {
                remove_colinear_points(h);
            }
        }
        overhang.retain(|e| !e.contour.is_empty());
        overhangs.push(nudl_geom::to_paths(&overhang));
        contours.push(nudl_geom::to_paths(base_lower));
        by_z.insert(layers[lower].print_z.to_bits(), overhangs.len() - 1);
    }
    let flow = Flow { width: p.support_width, height: cfg.layer_height };
    let spacing = cfg.support.base_pattern_spacing + flow.spacing();
    // Lightning's density is defined differently: Bambu doubles it.
    let density = (flow.spacing() / spacing * 2.0).min(1.0) as f32;
    LightningBase {
        generator: crate::fill::lightning::Generator::for_support(&contours, &overhangs, cfg.sparse_infill_line_width, density, cfg.layer_height),
        by_z,
    }
}

/// Bambu's support layers with their extrusions.
pub(super) fn generate_toolpaths(obj: &Obj<'_>, p: &Params<'_>, layers: &mut [TsLayer], lightning: Option<&LightningBase>) -> Vec<PrintLayer> {
    let cfg = p.cfg;
    let s = &cfg.support;
    let wall_count = s.tree_wall_count;
    let interface_flow0 = Flow { width: p.support_width, height: cfg.layer_height };
    let interface_spacing = s.interface_spacing + interface_flow0.spacing();
    let interface_density = (interface_flow0.spacing() / interface_spacing).min(1.0);
    let bottom_interface_density = interface_density;
    let refpt = obj.bbox.center();
    let first_flow_width = cfg.first_layer_line_width;
    let support_angle = s.angle;
    let cfg_default_pattern = s.base_pattern == "default";
    let contact_rectilinear = matches!(s.interface_pattern.as_str(), "auto" | "rectilinear" | "rectilinear_interlaced") || interface_density > 0.95;
    let grid_interface = s.interface_pattern == "grid";
    let layer_height = cfg.layer_height;
    let n = layers.len();
    let layers_ro: &[TsLayer] = layers;
    let out: Vec<Option<PrintLayer>> = (0..n)
        .into_par_iter()
        .map(|layer_id| {
            let ts = &layers_ro[layer_id];
            if ts.height < EPSILON {
                return None;
            }
            let support_flow = Flow { width: p.support_width, height: ts.height };
            let interface_flow = Flow { width: p.support_width, height: ts.height };
            let support_spacing = s.base_pattern_spacing + support_flow.spacing();
            let support_density = (support_flow.spacing() / support_spacing).min(1.0);
            let mut groups: Vec<FillGroup> = Vec::new();
            let mut cooled_upto = 0usize;
            let mut interface = Filler { angle: 0.0, layer_id: None, spacing: 0.0, refpt };
            for g in &ts.area_groups {
                interface.angle = (support_angle + 90.0).to_radians();
                let mut roof1 = Filler { angle: (support_angle + 90.0).to_radians(), layer_id: None, spacing: 0.0, refpt };
                let poly = ts.area(g);
                let mut polys: ExPolygons = Vec::new();
                if g.kind != AreaKind::Base {
                    if layer_id == 0 {
                        let flow = Flow { width: first_flow_width, height: ts.height };
                        let role = if g.kind == AreaKind::Roof { Role::SupportInterface } else { Role::Support };
                        let inner = geo::offset_ex_sq(std::slice::from_ref(poly), -0.5 * flow.scaled_spacing());
                        let loops = make_loops(inner, wall_count.max(0) as usize, flow, role);
                        if !loops.is_empty() {
                            groups.push(FillGroup { paths: loops, keep_order: false });
                        }
                        polys = offset_ex(std::slice::from_ref(poly), -flow.scaled_spacing());
                    } else if g.kind == AreaKind::Roof1st {
                        polys = offset_ex(std::slice::from_ref(poly), 0.5 * support_flow.scaled_width());
                    } else {
                        polys.push(poly.clone());
                    }
                }
                match g.kind {
                    AreaKind::Roof1st => {
                        roof1.spacing = interface_flow.spacing();
                        // Bridges right above: the transition runs across them.
                        let above = layer_id + p.num_top_interface_layers;
                        if above < layers_ro.len() {
                            let z = layers_ro[above].print_z + s.top_z_distance;
                            if let Some(ol) = obj.layer_at_bottom_z(z, layer_height / 10.0)
                                && let Some((_, a)) = obj.bridges[ol].iter().find(|(area, _)| geo::overlaps(&polys, area))
                            {
                                roof1.angle = a.to_radians() + (p.num_top_interface_layers as f64 - 1.0) * std::f64::consts::FRAC_PI_2;
                            }
                        }
                        let gr = make_perimeter_and_infill(poly, 1, interface_flow, Role::SupportTransition, &roof1, None, interface_density, false);
                        if !gr.paths.is_empty() {
                            groups.push(gr);
                        }
                    }
                    AreaKind::Floor => {
                        interface.spacing = interface_flow.spacing();
                        for e in &polys {
                            let lines = fill_rectilinear(e, &interface, bottom_interface_density);
                            if !lines.is_empty() {
                                groups.push(FillGroup { paths: lines.into_iter().map(|l| open(Role::SupportInterface, l, interface_flow)).collect(), keep_order: false });
                            }
                        }
                    }
                    AreaKind::Roof => {
                        interface.spacing = interface_flow.spacing();
                        if grid_interface {
                            interface.angle = support_angle.to_radians();
                        }
                        if contact_rectilinear {
                            let mut found = false;
                            for i in 0..p.num_top_interface_layers {
                                let Some(cur) = layers_ro.get(layer_id + i) else { break };
                                let z = cur.print_z + s.top_z_distance;
                                if let Some(ol) = obj.layer_at_bottom_z(z, layer_height / 10.0)
                                    && let Some((_, a)) = obj.bridges[ol].iter().find(|(area, _)| geo::overlaps(&polys, area))
                                {
                                    interface.angle = a.to_radians() + (i as f64 + 1.0) * std::f64::consts::FRAC_PI_2;
                                    found = true;
                                }
                                if found {
                                    break;
                                }
                            }
                            interface.layer_id = Some(if found { 0 } else { g.interface_id });
                        }
                        let mut gr = FillGroup { paths: Vec::new(), keep_order: true };
                        for single in geo::union_ex(&polys) {
                            gr.paths.extend(make_perimeter_and_infill(&single, 1, interface_flow, Role::SupportInterface, &interface, None, interface_density, false).paths);
                        }
                        if !gr.paths.is_empty() {
                            groups.push(gr);
                        }
                    }
                    AreaKind::Base => {
                        let flow = if layer_id == 0 { Flow { width: first_flow_width, height: ts.height } } else { support_flow };
                        let mut need_infill = p.with_infill;
                        if cfg_default_pattern {
                            need_infill &= g.need_infill;
                        }
                        let filler = Filler { angle: support_angle.to_radians(), layer_id: None, spacing: support_flow.spacing(), refpt };
                        let loops: Paths = poly.to_paths();
                        if layer_id == 0 {
                            let density = s.raft_first_layer_density * 0.01;
                            for e in closing_ex(&loops, 0.5 * flow.scaled_width()) {
                                let clip = flow.scaled_spacing() * 0.15;
                                for pl in draw_perimeters(&e, clip) {
                                    groups.push(FillGroup { paths: vec![open(Role::Support, pl, flow)], keep_order: false });
                                }
                                for inner in offset_ex(std::slice::from_ref(&e), -0.4 * flow.scaled_spacing()) {
                                    let lines = fill_concentric(&inner, filler.spacing, density);
                                    for l in lines {
                                        groups.push(FillGroup { paths: vec![open(Role::Support, l, flow)], keep_order: false });
                                    }
                                }
                            }
                        } else if need_infill && p.base_fill != BaseFill::Lightning {
                            let min_wall = if wall_count == 0 { 0 } else { 1 };
                            let gr = make_perimeter_and_infill(poly, min_wall.max(wall_count) as usize, flow, Role::Support, &filler, Some(p.base_fill), support_density, true);
                            for path in gr.paths {
                                groups.push(FillGroup { paths: vec![path], keep_order: false });
                            }
                        } else {
                            let dw = if g.need_extra_wall && wall_count == -1 { 0.1 } else { p.double_wall_area };
                            groups.extend(tree_supports_generate_paths(&loops, flow, dw));
                        }
                        if g.need_cooling {
                            cooled_upto = groups.len();
                        }
                    }
                }
            }
            // The lightning base inside the walls, lines under 1 mm left out.
            if let Some(lb) = lightning
                && let Some(&k) = lb.by_z.get(&ts.print_z.to_bits())
            {
                let flow = if layer_id == 0 { Flow { width: first_flow_width, height: ts.height } } else { support_flow };
                for area in offset_ex(&ts.base_areas, -flow.scaled_spacing()) {
                    for l in crate::fill::lightning::support_lines(&lb.generator, k, &area) {
                        groups.push(FillGroup { paths: vec![open(Role::Support, l, flow)], keep_order: false });
                    }
                }
            }
            let cooling: Vec<bool> = (0..groups.len()).map(|i| i < cooled_upto).collect();
            let (groups, cooling): (Vec<FillGroup>, Vec<bool>) = groups.into_iter().zip(cooling).filter(|(g, _)| !g.paths.is_empty()).unzip();
            Some(PrintLayer { print_z: ts.print_z, height: ts.height, groups, cooling, islands: ts.islands.clone() })
        })
        .collect();
    out.into_iter().flatten().collect()
}
