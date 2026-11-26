//! `TreeSupport::generate_contact_points` and `plan_layer_heights`.

use std::collections::{BTreeMap, HashSet};

use nudl_geom::{ExPolygon, ExPolygons, Point};
use rayon::prelude::*;

use super::data::TsData;
use super::geo::{self, BBox, EdgeCache, EPSILON, is_inside_ex, offset_ex, scale, unscale};
use super::overhangs::{BIG_FLAT, Overhangs, SHARP_TAIL, THIN_PLATE};
use super::{LayerHeight, MIN_BRANCH_RADIUS, NodeType, Nodes, Obj, Params, TreeStyle};
use crate::support::paint::PaintLayers;

/// A node as `insert_point` makes it, before it gets its arena slot.
struct NewNode {
    position: Point,
    overhang: ExPolygon,
    radius: f64,
    roof_layers: i32,
    is_sharp_tail: bool,
    is_corner: bool,
    polygon: bool,
    skin_direction: Point,
    /// Bambu appends polygon nodes twice to the layer's list.
    twice: bool,
}

/// Places the tips under every overhang. Returns `avg_node_per_layer`
/// and `nodes_angle`.
pub(super) fn generate_contact_points(obj: &Obj<'_>, p: &Params<'_>, ts: &TsData, ov: &Overhangs, paint: &PaintLayers, nodes: &mut Nodes) -> (usize, f32) {
    let cfg = p.cfg;
    let s = &cfg.support;
    let n_layers = obj.slices.len();
    let point_spread = scale(s.tree_branch_distance);
    let max_bridge_length = scale(s.max_bridge_length.max(0.0));
    let radius_scaled = scale(p.base_radius) as i64;
    let roof_enabled = s.interface_top_layers > 0;
    let force_tip_to_roof = roof_enabled && p.soluble_interface;
    let extrusion_width = cfg.line_width;

    // The rotated grid over the object.
    let bb = obj.bbox;
    let size = bb.size();
    let rotate_angle = 22.0f64 / 180.0 * std::f64::consts::PI;
    let center = bb.center();
    let (sin_a, cos_a) = rotate_angle.sin_cos();
    let rot = Point::new(
        geo::lrint(size.x as f64 * cos_a + size.y as f64 * sin_a) / 2,
        geo::lrint(size.x as f64 * sin_a + size.y as f64 * cos_a) / 2,
    );
    let mut grid = Vec::new();
    let step = point_spread.max(max_bridge_length / 2.0);
    let mut x = -rot.x;
    while x < rot.x {
        let mut y = -rot.y;
        while y < rot.y {
            let (fx, fy) = (x as f64, y as f64);
            let q = Point::new((cos_a * fx - sin_a * fy).round() as i64 + center.x, (cos_a * fy + sin_a * fx).round() as i64 + center.y);
            if bb.contains(q) {
                grid.push(q);
            }
            y = (y as f64 + step) as i64;
        }
        x = (x as f64 + step) as i64;
    }

    let layer_height = cfg.layer_height;
    let z_distance_top = p.top_z_distance;
    let (zt, lh) = (scale(z_distance_top), scale(layer_height));
    let z_distance_top_layers = ((zt + lh - 1.0) / lh) as i64 + 1;
    let gap_layers: i32 = if z_distance_top == 0.0 { 0 } else { 1 };
    let mut support_roof_layers = s.interface_top_layers as i32;
    if support_roof_layers > 0 {
        support_roof_layers += 1;
    }
    let mut xy_expansion = scale(s.expansion);
    if p.soluble_interface && xy_expansion < EPSILON {
        xy_expansion = scale(2.0);
    }
    nodes.layers = vec![Vec::new(); n_layers];
    if n_layers as i64 <= z_distance_top_layers + 1 {
        return (0, 0.0);
    }

    let mut vertical: Vec<Vec<(Point, Point)>> = vec![Vec::new(); n_layers];
    for (i, &(k, pt)) in paint.vertical_enforcers.iter().enumerate() {
        if k > 0 && k < n_layers {
            vertical[k].push((pt, paint.vertical_normals.get(i).copied().unwrap_or(Point::new(0, 0))));
        }
    }

    let layer0_print_z = obj.print_z[0];
    let per_layer: Vec<Vec<NewNode>> = (0..n_layers)
        .into_par_iter()
        .map(|layer_nr| {
            let mut out: Vec<NewNode> = Vec::new();
            if layer_nr == 0 {
                return out;
            }
            let mut already: HashSet<(i64, i64)> = HashSet::new();
            let bottom_z = obj.bottom_z(layer_nr);
            let insert = |out: &mut Vec<NewNode>, already: &mut HashSet<(i64, i64)>, pt: Point, overhang: &ExPolygon, radius: f64, force: bool, add_interface: bool, sharp: bool| -> Option<usize> {
                let d = radius_scaled + 1;
                let hash = (pt.x / d, pt.y / d);
                if force || !already.contains(&hash) {
                    already.insert(hash);
                    let roof = if add_interface { support_roof_layers } else { 0 };
                    if bottom_z - z_distance_top < layer0_print_z {
                        return None;
                    }
                    out.push(NewNode {
                        position: pt,
                        overhang: overhang.clone(),
                        radius,
                        roof_layers: roof + i32::from(gap_layers > 0),
                        is_sharp_tail: sharp,
                        is_corner: false,
                        polygon: false,
                        skin_direction: Point::new(0, 0),
                        twice: false,
                    });
                    return Some(out.len() - 1);
                }
                None
            };
            let extrudable_collision = offset_ex(&obj.extrudable[layer_nr - 1], ts.xy);
            for (overhang_part, ty) in &ov.layers[layer_nr] {
                let sharp = ty & SHARP_TAIL != 0;
                let mut add_interface = force_tip_to_roof || overhang_part.area() > scale(1.0) * scale(1.0);
                let forbidden = ts.collision(0.0, layer_nr - 1);
                let mut overhangs: ExPolygons = vec![overhang_part.clone()];
                let mut regular: ExPolygons;
                if !sharp && s.expansion > EPSILON {
                    overhangs = geo::safe_offset_inc_ex(&overhangs, scale(s.expansion), &forbidden, scale(MIN_BRANCH_RADIUS * 1.75), 0, 1);
                }
                if p.style == TreeStyle::Hybrid && ty & (BIG_FLAT | THIN_PLATE) != 0 {
                    let below_grown = offset_ex(&ts.outlines_below[layer_nr - 1], scale(s.object_xy_distance));
                    regular = geo::intersection_ex(&overhangs, &below_grown);
                    let mut normal = geo::offset2_ex(&geo::diff_ex(std::slice::from_ref(overhang_part), &regular), scale(extrusion_width), -scale(extrusion_width));
                    if add_interface && xy_expansion > EPSILON && !sharp {
                        normal = geo::safe_offset_inc_ex(&normal, xy_expansion, &below_grown, scale(MIN_BRANCH_RADIUS * 1.75), 0, 1);
                    }
                    let gap_width = scale(extrusion_width / 2.0) as i64 + scale(ts.xy) as i64;
                    let collision = ts.collision(0.0, layer_nr);
                    let mut split = ExPolygons::new();
                    for o in &normal {
                        let sub = geo::split_expoly_with_holes(o, gap_width, &collision);
                        if sub.is_empty() {
                            split.push(o.clone());
                        } else {
                            split.extend(sub);
                        }
                    }
                    for o in &split {
                        if !geo::is_stable(bottom_z as f32, o) || o.area() < scale(2.0) * scale(2.0) {
                            regular.extend(geo::intersection_ex(std::slice::from_ref(o), &overhangs));
                            continue;
                        }
                        let b = BBox::of_ex(o);
                        let radius = unscale(b.radius());
                        if let Some(k) = insert(&mut out, &mut already, b.center(), o, radius, true, true, sharp) {
                            out[k].polygon = true;
                            out[k].twice = true;
                        }
                    }
                } else {
                    regular = overhangs.clone();
                }
                if !sharp {
                    regular = geo::diff_ex(&regular, &extrudable_collision);
                }
                for o in &regular {
                    if sharp && !p.soluble_interface && o.area() < scale(2.0) * scale(2.0) {
                        add_interface = false;
                    }
                    let b = BBox::of_ex(o);
                    let radius = unscale(b.radius()).clamp(MIN_BRANCH_RADIUS, p.base_radius);
                    // Corners.
                    let pts = &o.contour;
                    let n = pts.len();
                    for i in 0..n {
                        let pt = pts[i];
                        let (a, c) = (pts[(i + n - 1) % n], pts[(i + 1) % n]);
                        let v1 = unit(pt, a);
                        let v2 = unit(pt, c);
                        if v1.0 * v2.0 + v1.1 * v2.1 > -0.7
                            && let Some(k) = insert(&mut out, &mut already, pt, o, radius, false, add_interface, sharp)
                        {
                            out[k].is_corner = true;
                        }
                    }
                    // Along the contours.
                    for ring in std::iter::once(&o.contour).chain(o.holes.iter()) {
                        let e = EdgeCache::new(ring);
                        let step = point_spread / e.circumference();
                        let mut d = 0.0;
                        while d < 1.0 {
                            let q = e.coords(d);
                            insert(&mut out, &mut already, q, o, radius, false, add_interface, sharp);
                            d += step;
                        }
                    }
                    if sharp {
                        insert(&mut out, &mut already, geo::centroid(&o.contour), o, radius, false, add_interface, sharp);
                        continue;
                    }
                    // Inside: the grid (Bambu's shrunk box is discarded).
                    let inner = offset_ex(std::slice::from_ref(o), -(radius_scaled as f64));
                    for &cand in &grid {
                        if b.contains(cand) && is_inside_ex(&inner, cand) {
                            insert(&mut out, &mut already, cand, o, radius, false, add_interface, sharp);
                        }
                    }
                }
            }
            for &(pt, normal) in &vertical[layer_nr] {
                // A fake sharp tail: no gap to the part.
                if let Some(k) = insert(&mut out, &mut already, pt, &ExPolygon::default(), 0.0, false, true, true) {
                    out[k].skin_direction = normal;
                }
            }
            out
        })
        .collect();

    let mut all_pos: Vec<Point> = Vec::new();
    let mut nonempty = 0usize;
    for (layer_nr, list) in per_layer.into_iter().enumerate() {
        if list.is_empty() {
            continue;
        }
        nonempty += 1;
        let bottom_z = if layer_nr > 0 { obj.bottom_z(layer_nr) } else { 0.0 };
        for nn in list {
            let id = nodes.create(nn.position, -gap_layers, layer_nr as i32 - 1, nn.roof_layers, true, None, bottom_z, z_distance_top, 0.0, nn.radius);
            let n = nodes.get_mut(id);
            n.overhang = nn.overhang;
            n.is_sharp_tail = nn.is_sharp_tail;
            n.is_corner = nn.is_corner;
            n.skin_direction = nn.skin_direction;
            if nn.polygon {
                n.ty = NodeType::Polygon;
            }
            nodes.layers[layer_nr - 1].push(id);
            all_pos.push(nn.position);
            if nn.twice {
                nodes.layers[layer_nr - 1].push(id);
                all_pos.push(nn.position);
            }
        }
    }
    let mut avg = 0;
    let mut angle = 0.0f32;
    if !all_pos.is_empty() {
        let nn = all_pos.len();
        avg = nn / nonempty;
        let (mut mx, mut my, mut mxy, mut mx2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for q in &all_pos {
            let x = unscale(q.x as f64) as f32;
            let y = unscale(q.y as f64) as f32;
            mx += x;
            my += y;
            mxy += x * y;
            mx2 += x * x;
        }
        let n = nn as f32;
        angle = (n * mxy - mx * my).atan2(n * mx2 - mx * mx);
    }
    (avg, angle)
}

/// `(a - b).normalized()` in doubles.
fn unit(a: Point, b: Point) -> (f64, f64) {
    let (x, y) = ((a.x - b.x) as f64, (a.y - b.y) as f64);
    let l = x.hypot(y);
    if l == 0.0 { (0.0, 0.0) } else { (x / l, y / l) }
}

/// `plan_layer_heights`: the support's layers, and the contact nodes moved
/// to them.
pub(super) fn plan_layer_heights(obj: &Obj<'_>, p: &Params<'_>, nodes: &mut Nodes) -> Vec<LayerHeight> {
    let n_obj = obj.print_z.len();
    let mut heights: Vec<LayerHeight> = Vec::new();
    if !p.independent_layer_height {
        heights = (0..n_obj).map(|l| LayerHeight { print_z: obj.print_z[l], height: obj.height[l], obj_layer_nr: l }).collect();
    } else {
        let max_h = p.max_support_layer_height;
        let min_h = p.min_layer_height;
        let mut bounds: BTreeMap<OrdF, f64> = BTreeMap::new();
        bounds.insert(OrdF(obj.print_z[0]), obj.height[0]);
        let obj_zs: Vec<f32> = obj.print_z.iter().map(|&z| z as f32).collect();
        let mut z_heights: BTreeMap<OrdF, f64> = BTreeMap::new();
        z_heights.insert(OrdF(obj.print_z[0]), obj.height[0]);
        for layer in nodes.layers.iter().skip(1) {
            if let Some(&f) = layer.first() {
                let n = nodes.get(f);
                bounds.entry(OrdF(n.print_z)).or_insert(n.height);
                bounds.entry(OrdF(n.print_z - n.height)).or_insert(0.0);
            }
        }
        let keys: Vec<f64> = bounds.keys().map(|k| k.0).collect();
        let mut i1 = 0;
        for i2 in 1..keys.len() {
            let (z1, z2) = (keys[i1], keys[i2]);
            let dist = z2 - z1;
            if dist < min_h - EPSILON {
                continue;
            }
            let n_extra = (dist / max_h).ceil() as usize;
            let step = dist / n_extra as f64;
            let mut z = z1 + step;
            for _ in 0..n_extra {
                z_heights.insert(OrdF(z), step);
                z += step;
            }
            i1 = i2;
        }
        let mut obj_layer = 0usize;
        for (z, h) in &z_heights {
            while obj_layer < obj_zs.len() && f64::from(obj_zs[obj_layer]) < z.0 - h / 2.0 {
                obj_layer += 1;
            }
            heights.push(LayerHeight { print_z: z.0, height: *h, obj_layer_nr: obj_layer });
        }
    }

    // The contact nodes go to the support layer nearest their print_z.
    let mut redistributed: Vec<Vec<u32>> = vec![Vec::new(); heights.len()];
    for layer in &nodes.layers {
        let Some(&f) = layer.first() else { continue };
        let z = nodes.get(f).print_z;
        let mut best = 0;
        for (i, h) in heights.iter().enumerate() {
            if (h.print_z - z).abs() < (heights[best].print_z - z).abs() {
                best = i;
            }
        }
        redistributed[best].extend(layer.iter().copied());
    }
    nodes.layers = redistributed;

    // Contact layers thinner than their gap: split the gap over layers.
    for layer_nr in 0..nodes.layers.len() {
        let Some(&f) = nodes.layers[layer_nr].first() else { continue };
        let new_height = heights[layer_nr].height;
        let h1 = nodes.get(f).height;
        if (h1 - new_height).abs() < EPSILON {
            continue;
        }
        if p.top_z_distance < EPSILON && h1 < EPSILON {
            continue;
        }
        let mut accum = 0.0;
        let mut num = 0i32;
        for i in (0..=layer_nr).rev() {
            if heights[i].height > EPSILON {
                accum += heights[i].height;
                num += 1;
                if accum > h1 - EPSILON {
                    break;
                }
            }
        }
        for &id in &nodes.layers[layer_nr].clone() {
            let n = nodes.get_mut(id);
            n.height = new_height;
            n.distance_to_top = -num;
            n.support_roof_layers_below += num - 1;
        }
    }
    let _ = n_obj;
    heights
}

/// A float key ordered as `std::map<double, ...>`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct OrdF(f64);

impl Eq for OrdF {}

impl PartialOrd for OrdF {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

impl Ord for OrdF {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&o.0)
    }
}
