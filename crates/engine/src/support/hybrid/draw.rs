//! `TreeSupport::draw_circles`: every node becomes an area on its layer
//! (a circle, an ellipse along its move, its overhang for polygon and
//! contact nodes), sorted into base, roof, first roof layer, floor and the
//! gap under the part; then holes in hollow bases are walked down so the
//! layers below support them.

use std::collections::HashMap;

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, Point};
use rayon::prelude::*;

use super::data::TsData;
use super::geo::{self, BBox, EPSILON, add, diff_clipped, diff_ex, intersection_ex, offset_ex, overlaps, scale, sub, vsize2_u};
use super::{AreaGroup, AreaKind, BaseFill, DO_NOT_MOVE_UNDER_MM, LayerHeight, MIN_BRANCH_RADIUS, NodeType, Nodes, Obj, Params, TsLayer};

pub(super) fn draw_circles(obj: &Obj<'_>, p: &Params<'_>, ts: &TsData, heights: &[LayerHeight], nodes: &Nodes, (avg_nodes, nodes_angle): (usize, f32)) -> Vec<TsLayer> {
    let cfg = p.cfg;
    let s = &cfg.support;
    // `gap_object_support` (rounded to layers without independent heights).
    let mut gap_object_support = if s.bottom_z_distance <= 0.0 { s.top_z_distance } else { s.bottom_z_distance };
    if !p.independent_layer_height {
        gap_object_support = (gap_object_support / cfg.layer_height + EPSILON).round() * cfg.layer_height;
    }
    let bottom_gap_layers = (gap_object_support / cfg.layer_height).round() as usize;
    let branch_radius = s.tree_branch_diameter / 2.0;
    let branch_radius_scaled = scale(branch_radius);
    let on_bp_only = s.on_build_plate_only;
    let square = avg_nodes > 200;
    let resolution = if square { 4 } else { 25 };
    let tau = 2.0 * std::f64::consts::PI;
    let branch_circle: Path = (0..resolution)
        .map(|i| {
            let a = if square {
                f64::from(i) / f64::from(resolution) * tau + std::f64::consts::FRAC_PI_4 + f64::from(nodes_angle)
            } else {
                f64::from(i) / f64::from(resolution) * tau
            };
            Point::new(geo::lrint(a.cos() * branch_radius_scaled), geo::lrint(a.sin() * branch_radius_scaled))
        })
        .collect();
    // Bambu only keeps the islands where a brim or skirt is drawn.
    let brim_skirt_layers = 1usize.max(if cfg.skirt_loops > 0 { cfg.skirt_height as usize } else { 0 });
    let top_interface_layers = s.interface_top_layers as usize;
    let ntil = p.num_top_interface_layers;
    let lw = scale(p.support_width);
    let tree_brim_width = s.raft_first_layer_expansion;
    let bottom_expand = s.tree_wall_count > 1 || s.tree_wall_count < 0;
    let z_overrides = false; // `top_z_overrides_xy_distance`
    let top_z = p.top_z_distance;
    let machine: ExPolygons = if obj.bed.len() >= 3 {
        vec![geo::ex(obj.bed.iter().map(|&(x, y)| nudl_geom::point_mm(x, y)).collect())]
    } else {
        Vec::new()
    };
    let clip_machine = |a: ExPolygons| if machine.is_empty() { a } else { intersection_ex(&a, &machine) };

    let mut layers: Vec<TsLayer> = (0..heights.len())
        .into_par_iter()
        .map(|layer_nr| {
            let mut ts_layer = TsLayer::default();
            let curr = &nodes.layers[layer_nr];
            if curr.is_empty() {
                return ts_layer;
            }
            ts_layer.print_z = heights[layer_nr].print_z;
            ts_layer.height = heights[layer_nr].height;
            let obj_layer = heights[layer_nr].obj_layer_nr;
            ts_layer.obj_layer_nr = obj_layer;
            if ts_layer.height < EPSILON {
                return ts_layer;
            }
            let mut collision_sharp: Option<ExPolygons> = None;
            let mut collision_base: Option<ExPolygons> = None;
            let make_collision = |sharp: bool| -> ExPolygons {
                let d = if sharp { scale(top_z) } else { scale(if obj_layer == 0 { s.object_first_layer_gap } else { ts.xy }) };
                let mut c = offset_ex(&ts.outlines[obj_layer], d);
                if top_z > EPSILON {
                    let mut accum = 0.0f32;
                    let mut l = obj_layer + 1;
                    while l < ts.outlines.len() {
                        accum += obj.height[l] as f32;
                        if f64::from(accum) > top_z {
                            break;
                        }
                        c = geo::union2_ex(&c, &offset_ex(&ts.outlines[l], scale(top_z)));
                        l += 1;
                    }
                }
                c
            };
            let mut get_collision = |sharp: bool| -> ExPolygons {
                let slot = if sharp { &mut collision_sharp } else { &mut collision_base };
                // Bambu recomputes while the cached value is empty.
                if slot.as_ref().is_none_or(Vec::is_empty) {
                    *slot = Some(make_collision(sharp));
                }
                slot.clone().unwrap_or_default()
            };
            let mut base = ExPolygons::new();
            let mut roof = ExPolygons::new();
            let mut roof1 = ExPolygons::new();
            let mut roof_gap = ExPolygons::new();
            let (mut max_base, mut max_roof, mut max_roof1) = (0.0f64, 0.0f64, 0.0f64);
            let mut interface_id = 0usize;
            let mut area_poly = ExPolygons::new();
            let mut extra_wall = ExPolygons::new();
            let mut cooldown = ExPolygons::new();
            for &id in curr {
                let node = nodes.get(id);
                let mut area: ExPolygons;
                let mut brim_width = tree_brim_width;
                if node.ty == NodeType::Polygon || (node.distance_to_top < 0 && !node.is_sharp_tail) {
                    area = offset_ex(std::slice::from_ref(&node.overhang), scale(ts.xy));
                    area = diff_clipped(&area, &get_collision(node.is_sharp_tail && node.distance_to_top <= 0));
                    if node.ty == NodeType::Polygon {
                        area_poly.extend(area.iter().cloned());
                        if node.need_extra_wall {
                            extra_wall.extend(area.iter().cloned());
                        }
                    }
                } else {
                    if top_interface_layers > 0 && (node.support_roof_layers_below > 1 || (node.support_roof_layers_below >= 0 && !node.is_sharp_tail)) && !on_bp_only {
                        if node.overhang.contour.len() > 100 || node.overhang.holes.len() > 1 {
                            area = vec![node.overhang.clone()];
                        } else {
                            area = offset_ex(std::slice::from_ref(&node.overhang), scale(ts.xy));
                        }
                    } else {
                        let k = node.radius / branch_radius;
                        let mx = node.movement.x as f64 / (k * branch_radius_scaled);
                        let my = node.movement.y as f64 / (k * branch_radius_scaled);
                        let circle: Path = if !square && mx.abs() > 0.001 && my.abs() > 0.001 {
                            let vinv = 0.5 / (0.01 + (mx * mx + my * my).sqrt());
                            let m = [k * (1.0 + mx * mx * vinv), k * (mx * my * vinv), k * (mx * my * vinv), k * (1.0 + my * my * vinv)];
                            branch_circle
                                .iter()
                                .map(|v| {
                                    let (x, y) = (v.x as f64, v.y as f64);
                                    add(node.position, Point::new(geo::lrint(m[0] * x + m[1] * y), geo::lrint(m[2] * x + m[3] * y)))
                                })
                                .collect()
                        } else {
                            branch_circle.iter().map(|v| add(geo::mul(*v, k), node.position)).collect()
                        };
                        area = geo::avoid_object_remove_extra_small_parts(&geo::ex(circle), &get_collision(node.is_sharp_tail && node.distance_to_top <= 0));
                    }
                    if node.need_extra_wall || (bottom_expand && node.print_z < DO_NOT_MOVE_UNDER_MM && node.dist_mm_to_top > DO_NOT_MOVE_UNDER_MM) {
                        extra_wall.extend(area.iter().cloned());
                    }
                    if node.overhang_degree >= 2.0 {
                        cooldown.extend(area.iter().cloned());
                    }
                }
                if layer_nr == 0 {
                    if tree_brim_width >= 0.0 {
                        brim_width = tree_brim_width;
                    } else {
                        for e in &area {
                            brim_width = brim_width.max(geo::map_moment_to_expansion(e, s.speed, node.dist_mm_to_top));
                        }
                    }
                    let coll = get_collision(false);
                    area = geo::safe_offset_inc_ex(&area, scale(brim_width), &coll, scale(MIN_BRANCH_RADIUS * 0.5), 0, 1);
                }
                if obj_layer > 0 && node.distance_to_top < 0 {
                    roof_gap.extend(area);
                } else if ntil > 0 && obj_layer > 0 && (node.support_roof_layers_below == 0 || node.support_roof_layers_below == 1) && node.distance_to_top >= ntil as i32 {
                    roof1.extend(area);
                    max_roof1 = max_roof1.max(node.dist_mm_to_top);
                } else if ntil > 0 && obj_layer > 0 && node.support_roof_layers_below > 0 {
                    roof.extend(area);
                    max_roof = if top_z == 0.0 { node.height } else { max_roof.max(node.dist_mm_to_top) };
                    interface_id = node.obj_layer_nr as usize % top_interface_layers;
                } else {
                    base.extend(area);
                    max_base = max_base.max(node.dist_mm_to_top);
                }
            }

            roof = diff_clipped(&geo::offset2_ex(&roof, lw, -lw), &get_collision(z_overrides));
            roof = clip_machine(roof);
            roof = geo::union_ex(&roof);
            let roof1_coll = if z_overrides { offset_ex(&get_collision(z_overrides), lw / 2.0) } else { get_collision(false) };
            roof1 = diff_clipped(&geo::offset2_ex(&roof1, lw, -lw), &roof1_coll);
            roof1 = diff_ex(&roof1, &roof);
            roof1 = clip_machine(roof1);
            let mut roofs = roof1.clone();
            roofs.extend(roof.iter().cloned());
            roofs.extend(roof_gap.iter().cloned());

            let coll_base = match &collision_base {
                Some(c) if !c.is_empty() => c.clone(),
                _ => (*ts.collision(0.0, obj_layer)).clone(),
            };
            base = diff_ex(&base, &coll_base);
            base = diff_clipped(&base, &roofs);
            base = clip_machine(base);
            if square {
                base = base.iter().flat_map(|e| super::data::simplify_ex(e, scale(p.support_width / 2.0))).collect();
            }
            let mut floor = ExPolygons::new();
            if bottom_gap_layers > 0 {
                if layer_nr >= bottom_gap_layers {
                    let obj_next = heights[layer_nr].obj_layer_nr;
                    let mut i = 0;
                    while i <= bottom_gap_layers && i <= obj_next {
                        floor.extend(intersection_ex(&base, obj.slices[obj_next - i].as_slice()));
                        i += 1;
                    }
                }
                if !floor.is_empty() {
                    base = diff_ex(&base, &offset_ex(&floor, 10.0));
                }
            }
            if bottom_gap_layers > 0 && obj_layer > bottom_gap_layers {
                let gap_area = intersection_ex(&floor, &obj.slices[obj_layer - bottom_gap_layers]);
                if !gap_area.is_empty() {
                    floor = diff_ex(&floor, &gap_area);
                }
            }

            ts_layer.base_areas = base;
            ts_layer.roof_gap_areas = roof_gap;
            let mut groups: Vec<AreaGroup> = Vec::new();
            for (i, e) in ts_layer.base_areas.iter().enumerate() {
                let one = std::slice::from_ref(e);
                let need_infill = overlaps(one, &area_poly);
                groups.push(AreaGroup {
                    kind: AreaKind::Base,
                    index: i,
                    need_infill,
                    need_extra_wall: overlaps(one, &extra_wall) && !need_infill,
                    need_cooling: overlaps(one, &cooldown),
                    interface_id: 0,
                });
            }
            let mut kept = ExPolygons::new();
            for e in roof {
                if e.area() < scale(1.0) * scale(1.0) {
                    if max_roof > EPSILON {
                        roof1.push(e);
                    }
                    continue;
                }
                kept.push(e);
            }
            ts_layer.roof_areas = kept;
            for i in 0..ts_layer.roof_areas.len() {
                groups.push(AreaGroup { kind: AreaKind::Roof, index: i, need_infill: false, need_extra_wall: false, need_cooling: false, interface_id });
            }
            ts_layer.floor_areas = floor;
            for i in 0..ts_layer.floor_areas.len() {
                groups.push(AreaGroup { kind: AreaKind::Floor, index: i, need_infill: false, need_extra_wall: false, need_cooling: false, interface_id: 0 });
            }
            ts_layer.roof_1st_layer = roof1;
            for i in 0..ts_layer.roof_1st_layer.len() {
                groups.push(AreaGroup { kind: AreaKind::Roof1st, index: i, need_infill: false, need_extra_wall: false, need_cooling: false, interface_id: 0 });
            }
            let small_hole = |h: &Path| {
                let sz = BBox::of_paths(std::slice::from_ref(h)).size();
                (sz.x as f64) < scale(2.0) && (sz.y as f64) < scale(2.0)
            };
            for g in &groups {
                let e: &mut ExPolygon = match g.kind {
                    AreaKind::Base => &mut ts_layer.base_areas[g.index],
                    AreaKind::Roof => &mut ts_layer.roof_areas[g.index],
                    AreaKind::Floor => &mut ts_layer.floor_areas[g.index],
                    AreaKind::Roof1st => &mut ts_layer.roof_1st_layer[g.index],
                };
                e.holes.retain(|h| !small_hole(h));
            }
            if layer_nr < brim_skirt_layers {
                let all: ExPolygons = groups.iter().map(|g| ts_layer.area(g).clone()).collect();
                ts_layer.islands = geo::union_ex(&all);
            }
            ts_layer.area_groups = groups;
            let _ = (max_base, max_roof1);
            ts_layer
        })
        .collect();

    if p.base_fill != BaseFill::Lightning && !p.with_infill {
        fix_holes(&mut layers, nodes, ts, lw);
    }
    layers
}

/// `intersects_contour`: whether the boundary of `e` comes within
/// `thresh` (Bambu compares mm² with mm) of the hole's vertices; the
/// nearest pair and the farthest hole vertex. `None` when no part of `e`'s
/// boundary lies in the hole.
fn intersects_contour(hole: &Path, e: &ExPolygon, thresh: f64) -> Option<(bool, Point, Point, Point)> {
    let lines: nudl_geom::Paths = std::iter::once(&e.contour)
        .chain(e.holes.iter())
        .map(|r| {
            let mut l = r.clone();
            l.push(r[0]);
            l
        })
        .collect();
    let mut hole_ccw = hole.clone();
    if nudl_geom::area(&hole_ccw) < 0.0 {
        hole_ccw.reverse();
    }
    if nudl_geom::clip_polylines(&lines, &vec![hole_ccw]).is_empty() {
        return None;
    }
    let (mut min_d, mut max_d) = (f32::MAX, 0.0f32);
    let (mut on_poly, mut on_ex, mut far) = (Point::new(0, 0), Point::new(0, 0), Point::new(0, 0));
    for &from in hole {
        for ring in std::iter::once(&e.contour).chain(e.holes.iter()) {
            let c = geo::closest_vertex(ring, from);
            let d2 = vsize2_u(sub(c, from));
            if d2 < f64::from(min_d) {
                min_d = d2 as f32;
                on_poly = from;
                on_ex = c;
            }
            if d2 > f64::from(max_d) {
                max_d = d2 as f32;
                far = from;
            }
            if d2 < thresh {
                return Some((true, on_poly, on_ex, far));
            }
        }
    }
    Some((false, on_poly, on_ex, far))
}

/// The hollow base's hole repair: a hole that opens above solid support
/// is copied down (moved towards the support's edge and shrunk) until it
/// reaches the edge, then moved out and closed over up to 25 layers.
fn fix_holes(layers: &mut [TsLayer], nodes: &Nodes, ts: &TsData, lw: f64) {
    // A hole's propagation state: (depth, direction, far point), keyed by
    // (layer, group, hole index).
    let mut info: HashMap<(usize, usize, usize), (i32, Point, Point)> = HashMap::new();
    for layer_nr in (1..layers.len()).rev() {
        if nodes.layers[layer_nr].is_empty() || layers[layer_nr].height < EPSILON || layers[layer_nr].area_groups.is_empty() {
            continue;
        }
        let Some(lower_nr) = (0..layer_nr).rev().find(|&l| !layers[l].area_groups.is_empty()) else { continue };
        let (lo, hi) = layers.split_at_mut(layer_nr);
        let (cur, lower) = (&mut hi[0], &mut lo[lower_nr]);
        let obj_layer = cur.obj_layer_nr;
        for gi in 0..cur.area_groups.len() {
            let g = cur.area_groups[gi];
            if g.kind != AreaKind::Base {
                continue;
            }
            let holes = cur.base_areas[g.index].holes.clone();
            for (hi_idx, hole) in holes.iter().enumerate() {
                if hole.is_empty() {
                    continue;
                }
                for lgi in 0..lower.area_groups.len() {
                    let lg = lower.area_groups[lgi];
                    let low: &ExPolygon = lower.area(&lg);
                    let thresh = 0.01 + geo::unscale(lw) * if g.need_extra_wall { 2.0 } else { 0.5 };
                    let contains_first = geo::ring_contains(&low.contour, hole[0]);
                    let ic = if contains_first { intersects_contour(hole, low, thresh) } else { Some((true, Point::new(0, 0), Point::new(0, 0), Point::new(0, 0))) };
                    if contains_first && !ic.is_some_and(|x| x.0) {
                        // Bambu's points stay unset when the lower boundary
                        // never enters the hole; that hole goes nowhere
                        // (2 m off), so it is not added here.
                        if let Some((_, on_poly, on_ex, far)) = ic {
                            let dir = geo::normal(sub(on_ex, on_poly), lw / 2.0);
                            let moved: Path = hole.iter().map(|q| add(*q, dir)).collect();
                            if let Some(h) = geo::offset_paths(&vec![moved], -lw / 4.0, Join::Square).into_iter().next() {
                                let target = lower_mut(lower, &lg);
                                target.holes.push(h);
                                info.insert((lower_nr, lgi, target.holes.len() - 1), (25, dir, far));
                            }
                        }
                        break;
                    } else if let Some(&(depth, dir, far)) = info.get(&(layer_nr, gi, hi_idx))
                        && depth > 0
                        && geo::ring_contains(&low.contour, far)
                    {
                        let moved: Path = hole.iter().map(|q| add(*q, dir)).collect();
                        let far2 = add(far, Point::new(dir.x * 2, dir.y * 2));
                        if let Some(h) = geo::offset_paths(&vec![moved], lw / 2.0, Join::Square).into_iter().next() {
                            let target = lower_mut(lower, &lg);
                            target.holes.push(h);
                            info.insert((lower_nr, lgi, target.holes.len() - 1), (depth - 1, dir, far2));
                        }
                        break;
                    }
                }
                // A first roof layer inside the hole closes over it.
                for ri in 0..cur.roof_1st_layer.len() {
                    let r1 = &cur.roof_1st_layer[ri];
                    if r1.contour.iter().all(|q| geo::ring_contains(hole, *q)) {
                        let mut h = hole.clone();
                        if (nudl_geom::area(&r1.contour) > 0.0) != (nudl_geom::area(&h) > 0.0) {
                            h.reverse();
                        }
                        if let Some(c) = nudl_geom::union(&vec![r1.contour.clone(), h]).into_iter().next() {
                            cur.roof_1st_layer[ri].contour = c;
                        }
                        let coll = ts.collision(0.0, obj_layer);
                        let mut t = diff_ex(std::slice::from_ref(&cur.roof_1st_layer[ri]), &coll);
                        t = diff_ex(&t, &cur.roof_areas);
                        if let Some(first) = t.into_iter().next() {
                            cur.roof_1st_layer[ri] = first;
                        }
                        break;
                    }
                }
            }
        }
    }
}

fn lower_mut<'a>(l: &'a mut TsLayer, g: &AreaGroup) -> &'a mut ExPolygon {
    match g.kind {
        AreaKind::Base => &mut l.base_areas[g.index],
        AreaKind::Roof => &mut l.roof_areas[g.index],
        AreaKind::Floor => &mut l.floor_areas[g.index],
        AreaKind::Roof1st => &mut l.roof_1st_layer[g.index],
    }
}
