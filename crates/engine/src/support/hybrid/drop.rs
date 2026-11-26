//! `TreeSupport::drop_nodes` and `smooth_nodes`.

use std::collections::{HashMap, HashSet, VecDeque};

use nudl_geom::{ExPolygon, ExPolygons, Point};
use rayon::prelude::*;

use super::data::TsData;
use super::geo::{
    self, BBox, Contours, EPSILON, add, diff_clipped, is_inside, is_inside_ex, mul, normal, offset_ex, overlaps, projection_onto, scale, sub, unscale, vsize2_u,
};
use super::mst::Mst;
use super::{DO_NOT_MOVE_UNDER_MM, LayerHeight, MIN_BRANCH_RADIUS, NodeType, Nodes, Params};

/// What the second pass decides for one node; applied in the nodes' order.
#[derive(Default)]
struct Outcome {
    invalidate: bool,
    unsupported: bool,
    set_radius: Option<f64>,
    set_origin_area: Option<f64>,
    densify: bool,
    creates: Vec<NewChild>,
}

struct NewChild {
    position: Point,
    to_buildplate: bool,
    /// Fading: the radius to give it.
    fading_radius: Option<f64>,
    /// Polygon node: its area.
    overhang: Option<ExPolygon>,
    origin_area: f64,
    /// Circle node: the distance to the next layer's collision (mm) and
    /// whether the bottom expansion applies.
    circle: Option<(f64, bool)>,
}

/// `get_max_move_dist(node)` with its side effects (radius and max move
/// set on first use).
fn ensure_max_move(nodes: &mut Nodes, id: u32, p: &Params<'_>, tan_angle: f64) -> f64 {
    let n = nodes.get_mut(id);
    if n.max_move_dist == 0.0 {
        if n.radius == 0.0 {
            n.radius = p.calc_radius(n.dist_mm_to_top);
        }
        n.max_move_dist = (tan_angle * n.height).min(p.support_width);
    }
    n.max_move_dist
}

pub(super) fn drop_nodes(p: &Params<'_>, ts: &TsData, heights: &[LayerHeight], nodes: &mut Nodes) {
    let cfg = p.cfg;
    let s = &cfg.support;
    let support_w = p.support_width;
    let layer_height = cfg.layer_height;
    let angle = s.tree_branch_angle.to_radians();
    let wall_count = s.tree_wall_count.max(1);
    let tan_angle = angle.tan();
    let max_move = if angle < std::f64::consts::FRAC_PI_2 { (tan_angle * layer_height) * f64::from(wall_count) } else { f64::MAX };
    let max_move2 = max_move * max_move;
    let res = ts.resolution;
    let on_bp_only = s.on_build_plate_only;
    nodes.diameter_angle_scale_factor = p.diameter_angle_scale_factor;
    let bottom_expand = s.tree_wall_count > 1 || s.tree_wall_count < 0;
    let ntil = p.num_top_interface_layers as i32;
    if heights.is_empty() {
        return;
    }
    let n_layers = nodes.layers.len();

    // Precompute the avoidance of every radius the nodes will have.
    {
        let mut layer_radius: Vec<HashSet<i64>> = vec![HashSet::new(); n_layers];
        let mut node_dist: Vec<Vec<f64>> = vec![Vec::new(); n_layers];
        for l in (1..n_layers).rev() {
            let mut d: Vec<f64> = nodes.layers[l].iter().map(|&i| nodes.get(i).dist_mm_to_top).collect();
            d.append(&mut node_dist[l]);
            d.sort_by(f64::total_cmp);
            d.dedup();
            if l > 1 {
                node_dist[l - 1].extend(d.iter().map(|x| x + heights[l].height));
            }
            for x in &d {
                layer_radius[l].insert((ts.ceil_radius(p.calc_radius(*x)) * 1e6).round() as i64);
            }
        }
        let mut top: HashMap<i64, usize> = HashMap::new();
        for (l, rs) in layer_radius.iter().enumerate() {
            for &r in rs {
                let e = top.entry(r).or_insert(0);
                *e = (*e).max(heights[l].obj_layer_nr);
            }
        }
        let mut jobs: Vec<(i64, usize)> = top.into_iter().collect();
        jobs.sort_unstable();
        jobs.par_iter().for_each(|&(r, l)| {
            let _ = ts.avoidance(r as f64 / 1e6, l);
        });
    }

    for layer_nr in (1..n_layers).rev() {
        let layer_nodes = nodes.layers[layer_nr].clone();
        if layer_nodes.is_empty() {
            continue;
        }
        let next = layer_nr - 1;
        let print_z_next = heights[next].print_z;
        let height_next = heights[next].height;
        let obj_layer = heights[layer_nr].obj_layer_nr;
        let obj_next = heights[next].obj_layer_nr;
        let mut unsupported: VecDeque<(usize, u32)> = VecDeque::new();
        let contours = Contours::new(ts.contours_with_holes(obj_layer));
        let parts = &ts.outlines_below[obj_layer];
        let collision0 = ts.collision(0.0, obj_layer);
        let mut per_part: Vec<HashMap<(i64, i64), u32>> = vec![HashMap::new(); 1 + parts.len()];
        for &id in &layer_nodes {
            let n = nodes.get(id).clone();
            if !n.to_buildplate {
                if on_bp_only {
                    unsupported.push_front((layer_nr, id));
                    continue;
                }
                let inner = offset_ex(&collision0, -scale(n.radius));
                if !inner.is_empty() && is_inside_ex(&inner, n.position) {
                    continue;
                }
                let r = scale(n.radius);
                let mut circle = geo::make_circle(r, 0.00789 * r);
                for q in &mut circle {
                    *q = add(*q, n.position);
                }
                let area = geo::avoid_object_remove_extra_small_parts(&geo::ex(circle), &collision0);
                if let Some(a) = area.into_iter().next() {
                    let small = a.area() < scale(1.0) * scale(1.0);
                    let parent = n.parent.map(|pi| nodes.get(pi));
                    let detached = parent.is_some_and(|pa| !pa.to_buildplate && !geo::ex_overlaps(&a, &pa.overhang) && !geo::ex_overlaps(&pa.overhang, &a));
                    let nm = nodes.get_mut(id);
                    nm.overhang = a;
                    if small || detached {
                        nm.valid = false;
                        nm.is_processed = true;
                        continue;
                    }
                } else {
                    continue;
                }
            }
            let n = nodes.get(id);
            let group = if n.to_buildplate || parts.is_empty() {
                0
            } else {
                let mut closest = usize::MAX;
                let mut closest_d2 = f64::MAX;
                for (k, part) in parts.iter().enumerate() {
                    if is_inside(part, n.position) {
                        closest = k;
                        break;
                    }
                    let c = geo::closest_vertex(&part.contour, n.position);
                    let d2 = vsize2_u(sub(n.position, c));
                    if d2 < closest_d2 {
                        closest_d2 = d2;
                        closest = k;
                    }
                }
                closest.wrapping_add(1)
            };
            if group >= per_part.len() {
                continue;
            }
            let (ty, mut pos) = (n.ty, n.position);
            if ty == NodeType::Circle && per_part[group].contains_key(&(pos.x, pos.y)) {
                pos = add(pos, Point::new(1, 1));
                nodes.get_mut(id).position = pos;
            }
            per_part[group].insert((pos.x, pos.y), id);
        }

        let msts: Vec<Mst> = per_part
            .iter()
            .map(|g| {
                let mut pts: Vec<Point> = g.keys().map(|&(x, y)| Point::new(x, y)).collect();
                pts.sort_by_key(|q| (q.x, q.y));
                Mst::new(&pts)
            })
            .collect();

        for (gi, part) in per_part.iter().enumerate() {
            let mst = &msts[gi];
            let mut vec: Vec<(Point, u32)> = part.iter().map(|(k, v)| (Point::new(k.0, k.1), *v)).collect();
            vec.sort_by_key(|(q, _)| (q.x, q.y));

            // First pass: merge nodes that are close together.
            'first: for &(_, pid) in &vec {
                let n = nodes.get(pid);
                if !n.valid || n.fading {
                    continue;
                }
                let pos = n.position;
                let neighbours = mst.adjacent(pos).to_vec();
                if n.ty == NodeType::Polygon {
                    for nbp in &neighbours {
                        let Some(&nid) = part.get(&(nbp.x, nbp.y)) else { continue };
                        let mut can_merge = false;
                        let (nb, me) = (nodes.get(nid).clone(), nodes.get(pid).clone());
                        if !nb.valid || nb.fading {
                            continue;
                        }
                        if nb.ty == NodeType::Polygon {
                            if (me.distance_to_top < 0 && nb.distance_to_top < 0) || (me.distance_to_top > ntil + 1 && nb.distance_to_top > ntil + 1) {
                                let shrunk = offset_ex(std::slice::from_ref(&me.overhang), -scale(support_w));
                                if !shrunk.is_empty() && overlaps(&shrunk, std::slice::from_ref(&nb.overhang)) {
                                    let tmp = geo::union2_ex(std::slice::from_ref(&me.overhang), std::slice::from_ref(&nb.overhang));
                                    if tmp.len() == 1 {
                                        let next_pt = geo::centroid(&tmp[0].contour);
                                        let c = nodes.create(
                                            next_pt,
                                            me.distance_to_top.max(nb.distance_to_top) + 1,
                                            obj_next as i32,
                                            me.support_roof_layers_below.max(nb.support_roof_layers_below) - 1,
                                            true,
                                            Some(pid),
                                            print_z_next,
                                            height_next,
                                            0.0,
                                            0.0,
                                        );
                                        let area = tmp[0].area();
                                        let cn = nodes.get_mut(c);
                                        cn.max_move_dist = 0.0;
                                        cn.overhang = tmp.into_iter().next().unwrap_or_default();
                                        cn.target_radius = me.target_radius.max(nb.target_radius);
                                        cn.origin_area = area;
                                        nodes.layers[next].push(c);
                                        nodes.get_mut(pid).valid = false;
                                        nodes.get_mut(nid).valid = false;
                                        continue 'first;
                                    }
                                }
                            }
                        } else {
                            let nr = scale(nb.radius) as i64;
                            let q = *nbp;
                            let ov = &me.overhang;
                            let inside = |x: Point| is_inside(ov, x);
                            can_merge = inside(q)
                                && inside(Point::new(q.x, q.y + nr))
                                && inside(Point::new(q.x, q.y - nr))
                                && inside(Point::new(q.x - nr, q.y))
                                && inside(Point::new(q.x + nr, q.y));
                            if !can_merge && inside(q) {
                                nodes.get_mut(nid).fading = true;
                                if BBox::of_points(me.overhang.contour.iter()).radius() < nr as f64 {
                                    nodes.get_mut(pid).target_radius = nb.radius;
                                }
                            }
                        }
                        if nodes.get(pid).valid && can_merge {
                            let theirs: Vec<u32> = nodes.get(nid).merged_neighbours.iter().copied().collect();
                            let m = &mut nodes.get_mut(pid).merged_neighbours;
                            m.push_front(nid);
                            m.extend(theirs);
                            nodes.get_mut(nid).valid = false;
                        }
                    }
                } else if neighbours.len() == 1
                    && vsize2_u(sub(neighbours[0], pos)) < {
                        let m = ensure_max_move(nodes, pid, p, tan_angle);
                        m * m
                    }
                    && mst.adjacent(neighbours[0]).len() == 1
                    && part.get(&(neighbours[0].x, neighbours[0].y)).is_some_and(|&i| nodes.get(i).ty != NodeType::Polygon)
                {
                    // Two nodes left, close together: a new node between.
                    let nid = part[&(neighbours[0].x, neighbours[0].y)];
                    let me = nodes.get(pid).clone();
                    let nb = nodes.get(nid).clone();
                    let mut next_pos = Point::new((pos.x + neighbours[0].x) / 2, (pos.y + neighbours[0].y) / 2);
                    let next_radius = p.calc_radius(me.dist_mm_to_top + height_next);
                    if gi == 0 {
                        let avoid = ts.avoidance(next_radius, obj_next);
                        let mbs = max_move + res + EPSILON;
                        geo::move_out_expolys(&avoid, &mut next_pos, res + EPSILON, mbs);
                    }
                    let parent_id = if me.parent.is_some() && nb.parent.is_some() {
                        if me.radius >= nb.radius { pid } else { nid }
                    } else if me.parent.is_some() {
                        pid
                    } else {
                        nid
                    };
                    let other = if parent_id == pid { nid } else { pid };
                    nodes.get_mut(parent_id).merged_neighbours.push_front(other);
                    let to_bp = !is_inside_ex(&ts.collision(0.0, obj_next), next_pos);
                    let pn = nodes.get(parent_id).clone();
                    let c = nodes.create(next_pos, pn.distance_to_top + 1, obj_next as i32, pn.support_roof_layers_below - 1, to_bp, Some(parent_id), print_z_next, height_next, 0.0, 0.0);
                    let d_node = geo::norm(sub(next_pos, me.position));
                    let d_nb = geo::norm(sub(next_pos, nb.position));
                    nodes.get_mut(c).orig_pos = if d_nb < d_node { me.orig_pos } else { nb.orig_pos };
                    ensure_max_move(nodes, c, p, tan_angle);
                    nodes.layers[next].push(c);
                    nodes.get_mut(nid).valid = false;
                    nodes.get_mut(pid).valid = false;
                } else if neighbours.len() > 1 {
                    for nbp in &neighbours {
                        let m = ensure_max_move(nodes, pid, p, tan_angle);
                        if vsize2_u(sub(*nbp, pos)) < m * m {
                            let Some(&nid) = part.get(&(nbp.x, nbp.y)) else { continue };
                            let nb = nodes.get(nid);
                            if nb.ty == NodeType::Polygon || nodes.get(pid).radius < nb.radius {
                                continue;
                            }
                            if nodes.get(pid).valid {
                                let theirs: Vec<u32> = nb.merged_neighbours.iter().copied().collect();
                                let mm = &mut nodes.get_mut(pid).merged_neighbours;
                                mm.push_front(nid);
                                mm.extend(theirs);
                                nodes.get_mut(nid).valid = false;
                            }
                        }
                    }
                }
            }

            // Second pass: move the nodes (Bambu runs it in parallel).
            for &(_, pid) in &vec {
                let n = nodes.get(pid);
                if n.valid && !n.fading && n.ty == NodeType::Circle {
                    ensure_max_move(nodes, pid, p, tan_angle);
                }
            }
            let nodes_ro: &Nodes = nodes;
            let collision_next = ts.collision(0.0, obj_next);
            let outcomes: Vec<Outcome> = vec
                .par_iter()
                .map(|&(_, pid)| {
                    let n = nodes_ro.get(pid);
                    let mut out = Outcome::default();
                    if !n.valid {
                        return out;
                    }
                    if n.fading {
                        let r = n.radius - max_move;
                        if r >= EPSILON {
                            out.creates.push(NewChild { position: n.position, to_buildplate: n.to_buildplate, fading_radius: Some(r), overhang: None, origin_area: 0.0, circle: None });
                        }
                        return out;
                    }
                    if n.ty == NodeType::Polygon {
                        polygon_step(n, ts, obj_layer, obj_next, &collision_next, max_move, bottom_expand, ntil, &mut out);
                        return out;
                    }
                    if gi > 0 && is_inside_ex(&collision0, n.position) {
                        let r = if n.radius == 0.0 { p.calc_radius(n.dist_mm_to_top) } else { n.radius };
                        if n.radius == 0.0 {
                            out.set_radius = Some(r);
                        }
                        let to_out = projection_onto(&collision0, n.position);
                        if vsize2_u(sub(n.position, to_out)) >= r * r {
                            if on_bp_only {
                                out.unsupported = true;
                            } else {
                                out.invalidate = true;
                            }
                            return out;
                        }
                        if let Some(pa) = n.parent
                            && contours.cuts(n.position, nodes_ro.get(pa).position)
                        {
                            out.invalidate = true;
                            return out;
                        }
                    }
                    let mmd = n.max_move_dist;
                    let mut to_center = Point::new(0, 0);
                    let neighbours = mst.adjacent(n.position);
                    let d2_first = if neighbours.is_empty() { 0.0f32 } else { vsize2_u(sub(neighbours[0], n.position)) as f32 };
                    if n.print_z > DO_NOT_MOVE_UNDER_MM && (neighbours.len() > 1 || (neighbours.len() == 1 && f64::from(d2_first) >= mmd * mmd)) {
                        let mut sum = Point::new(0, 0);
                        for nbp in neighbours {
                            let Some(&nid) = part.get(&(nbp.x, nbp.y)) else { continue };
                            let nb = nodes_ro.get(nid);
                            if !nb.valid {
                                continue;
                            }
                            let dir = if nb.ty == NodeType::Polygon && nb.overhang.contour.len() >= 3 {
                                sub(projection_onto(std::slice::from_ref(&nb.overhang), n.position), n.position)
                            } else {
                                sub(*nbp, n.position)
                            };
                            let d2 = vsize2_u(dir) as f32;
                            let r1 = p.calc_radius(n.dist_mm_to_top + n.print_z);
                            let r2 = p.calc_radius(nb.dist_mm_to_top + nb.print_z);
                            let mcd = tan_angle * (n.print_z - DO_NOT_MOVE_UNDER_MM) + r1.max(r2);
                            if f64::from(d2) > mcd * mcd {
                                continue;
                            }
                            if contours.cuts(n.position, *nbp) {
                                continue;
                            }
                            sum = if p.is_strong { add(sum, dir) } else { add(sum, mul(dir, f64::from(1.0f32 / d2))) };
                        }
                        to_center = if !p.is_strong || vsize2_u(sum) <= mmd * mmd { sum } else { normal(sum, scale(mmd)) };
                    }
                    let next_radius = p.calc_radius(n.dist_mm_to_top + height_next);
                    let avoidance_next = ts.avoidance(next_radius, obj_next);
                    let to_outside = projection_onto(&avoidance_next, n.position);
                    let mut dir_out = sub(to_outside, n.position);
                    if n.skin_direction != Point::new(0, 0) && n.dist_mm_to_top < 3.0 {
                        dir_out = normal(n.skin_direction, scale(max_move));
                        to_center = dir_out;
                    }
                    let mut d2_out = vsize2_u(dir_out);
                    if contours.cuts(n.position, to_outside) || d2_out > max_move2 * (obj_layer * obj_layer) as f64 || !is_inside_ex(&avoidance_next, n.position) {
                        let mut cand = n.position;
                        let mbs = max_move + res + EPSILON;
                        let coll = ts.collision(next_radius, obj_next);
                        if geo::move_out_expolys(&coll, &mut cand, mbs, mbs) {
                            dir_out = sub(cand, n.position);
                            d2_out = vsize2_u(dir_out);
                        } else {
                            dir_out = Point::new(0, 0);
                            d2_out = 0.0;
                        }
                    }
                    let mut movement = if on_bp_only {
                        add(to_center, Point::new(dir_out.x * 2, dir_out.y * 2))
                    } else if !p.is_strong {
                        let away = if d2_out > EPSILON { mul(dir_out, 1.0 / d2_out) } else { Point::new(0, 0) };
                        add(Point::new(to_center.x * 2, to_center.y * 2), away)
                    } else if to_center == Point::new(0, 0) {
                        add(dir_out, to_center)
                    } else {
                        to_center
                    };
                    if vsize2_u(movement) > mmd * mmd {
                        movement = normal(movement, scale(mmd));
                    }
                    let next_pos = add(n.position, movement);
                    let to_bp = !is_inside_ex(&ts.outlines[obj_next], next_pos);
                    let to_outside = projection_onto(&collision_next, next_pos);
                    let dist_to_outer = unscale(geo::norm(sub(to_outside, n.position)));
                    out.creates.push(NewChild {
                        position: next_pos,
                        to_buildplate: to_bp,
                        fading_radius: None,
                        overhang: None,
                        origin_area: 0.0,
                        circle: Some((dist_to_outer, bottom_expand && print_z_next < DO_NOT_MOVE_UNDER_MM && n.dist_mm_to_top > DO_NOT_MOVE_UNDER_MM)),
                    });
                    out
                })
                .collect();

            // Apply, in the nodes' order.
            for (&(_, pid), o) in vec.iter().zip(outcomes) {
                if let Some(r) = o.set_radius {
                    nodes.get_mut(pid).radius = r;
                }
                if o.invalidate {
                    nodes.get_mut(pid).valid = false;
                }
                if o.unsupported {
                    unsupported.push_front((layer_nr, pid));
                }
                if let Some(a) = o.set_origin_area {
                    nodes.get_mut(pid).origin_area = a;
                }
                if o.densify {
                    let n = nodes.get_mut(pid);
                    n.overhang.contour = geo::densify(&n.overhang.contour, 2.0);
                }
                for c in o.creates {
                    let me = nodes.get(pid).clone();
                    let id = nodes.create(c.position, me.distance_to_top + 1, obj_next as i32, me.support_roof_layers_below - 1, c.to_buildplate, Some(pid), print_z_next, height_next, 0.0, 0.0);
                    if let Some(r) = c.fading_radius {
                        let cn = nodes.get_mut(id);
                        cn.max_move_dist = 0.0;
                        cn.radius = r;
                        cn.fading = true;
                    } else if let Some(ov) = c.overhang {
                        let cn = nodes.get_mut(id);
                        cn.max_move_dist = 0.0;
                        cn.overhang = ov;
                        cn.target_radius = me.target_radius;
                        cn.origin_area = c.origin_area;
                    } else if let Some((dist_to_outer, expand)) = c.circle {
                        let cn = nodes.get_mut(id);
                        cn.radius = if expand { me.radius + support_w / 2.0 } else { me.radius.max(cn.radius.min(dist_to_outer)) };
                        ensure_max_move(nodes, id, p, tan_angle);
                    }
                    nodes.layers[next].push(id);
                }
            }
            // Bambu sorts the next layer for a deterministic order.
            let all = &nodes.all;
            nodes.layers[next].sort_by_key(|&i| {
                let q = all[i as usize].position;
                (q.x, q.y)
            });
        }

        if next == 0 && on_bp_only {
            for &id in &nodes.layers[0] {
                if !nodes.get(id).to_buildplate {
                    unsupported.push_front((0, id));
                }
            }
        }

        // Prune the branches that found no support.
        while let Some(&(layer, start)) = unsupported.back() {
            let mut cur = Some(start);
            while let Some(i) = cur {
                let me = nodes.get(i).clone();
                if let Some(pa) = me.parent {
                    nodes.get_mut(pa).child = me.child;
                    for &q in &me.parents {
                        if nodes.get(q).child == Some(i) {
                            nodes.get_mut(q).child = me.child;
                        }
                    }
                }
                if let Some(ch) = me.child {
                    let c = nodes.get_mut(ch);
                    c.parent = me.parent;
                    if let Some(k) = c.parents.iter().position(|&q| q == i) {
                        c.parents.remove(k);
                    }
                    if !me.parents.is_empty() {
                        c.parents.extend(me.parents.iter().copied());
                    }
                }
                nodes.get_mut(i).is_processed = true;
                for &nb in &me.merged_neighbours {
                    if !nodes.get(nb).is_processed {
                        unsupported.push_front((layer, nb));
                    }
                }
                cur = me.parent;
            }
            unsupported.pop_back();
        }
        let all = &nodes.all;
        for l in &mut nodes.layers {
            l.retain(|&i| !all[i as usize].is_processed);
        }

        // Make sure r[i - 1] - r[i] <= line width at the foot.
        let threshold = (max_move + max_move) / ((max_move + MIN_BRANCH_RADIUS).powi(2) - MIN_BRANCH_RADIUS * MIN_BRANCH_RADIUS);
        for &id in &nodes.layers[0].clone() {
            let mut cur = id;
            let stable = |n: &super::Node| ((n.dist_mm_to_top + unscale(geo::norm(sub(n.position, n.orig_pos)))) / threshold).sqrt();
            let mut st = stable(nodes.get(cur));
            while nodes.get(cur).radius < st {
                nodes.get_mut(cur).radius = st;
                let n = nodes.get(cur);
                match n.parent {
                    Some(pa) if n.parents.len() <= 1 => {
                        cur = pa;
                        st = stable(nodes.get(cur));
                    }
                    _ => break,
                }
            }
        }
    }
}

/// The second pass for a polygon node (hybrid area support): it goes
/// straight down, grown where it must reach bigger branches, kept out of
/// the part, smoothed and shrunk where it would fall to the bed.
#[allow(clippy::too_many_arguments)]
fn polygon_step(
    n: &super::Node,
    ts: &TsData,
    obj_layer: usize,
    obj_next: usize,
    collision_next: &ExPolygons,
    max_move: f64,
    bottom_expand: bool,
    ntil: i32,
    out: &mut Outcome,
) {
    if n.overhang.contour.is_empty() {
        out.invalidate = true;
        return;
    }
    let mut next: ExPolygons = vec![n.overhang.clone()];
    let poly_radius = BBox::of_points(n.overhang.contour.iter()).radius();
    let tr = scale(n.target_radius);
    let mut offseted = false;
    if (bottom_expand && n.print_z < DO_NOT_MOVE_UNDER_MM) || (poly_radius < tr || n.overhang.area() < 3.0 * tr * tr) {
        next = offset_ex(std::slice::from_ref(&n.overhang), scale(max_move / 2.0));
        offseted = true;
    }
    next = diff_clipped(&next, collision_next);
    let mut origin_area = n.origin_area;
    if n.distance_to_top == 0 {
        next = geo::offset2_ex(&next, scale(max_move), -scale(max_move));
        origin_area = n.overhang.area();
        out.set_origin_area = Some(origin_area);
        out.densify = true;
    }
    if ntil > 0 && obj_next > 0 && n.support_roof_layers_below == 1 && n.distance_to_top >= ntil {
        next = geo::safe_offset_inc_ex(&next, scale(max_move), collision_next, scale(MIN_BRANCH_RADIUS * 1.75), 0, 1);
    }
    let big = scale(10.0) * scale(10.0);
    for mut o in next {
        if o.contour.is_empty() {
            continue;
        }
        if o.area() > origin_area / 2.0 && o.area() > big {
            let contour = o.contour.clone();
            let moves = geo::smooth_filter(&contour, 2, max_move / 2.0);
            let mut by_point: HashMap<(i64, i64), Point> = HashMap::with_capacity(contour.len());
            for (q, m) in contour.iter().zip(&moves) {
                by_point.insert((q.x, q.y), *m);
            }
            let contour_ex = [geo::ex(contour)];
            for q in &mut o.contour {
                let t = add(*q, by_point[&(q.x, q.y)]);
                if !is_inside_ex(&contour_ex, t) && !is_inside_ex(&ts.outlines_below[obj_layer], t) {
                    *q = t;
                }
            }
        }
        if !offseted && n.support_roof_layers_below < 0 && o.area() > origin_area / 2.0 && o.area() > big {
            let shrunk = geo::union_ex(&nudl_geom::union_ex(&geo::offset_paths(&geo::safe_union(&o.to_paths()), -scale(max_move / 2.0), nudl_geom::Join::Miter)));
            if shrunk.len() == 1 && shrunk[0].area() > big && !overlaps(std::slice::from_ref(&o), &ts.outlines_below[obj_next]) {
                let grown = offset_ex(std::slice::from_ref(&shrunk[0]), scale(max_move));
                if geo::diff_ex(std::slice::from_ref(&o), &grown).is_empty() {
                    o = shrunk[0].clone();
                }
            }
        }
        out.creates.push(NewChild {
            position: geo::centroid(&o.contour),
            to_buildplate: true,
            fading_radius: None,
            overhang: Some(o),
            origin_area,
            circle: None,
        });
    }
}

/// `smooth_nodes`: each branch's positions and radii averaged with their
/// neighbours 100 times; branches that move or merge get an extra wall.
pub(super) fn smooth_nodes(p: &Params<'_>, nodes: &mut Nodes) {
    for l in &nodes.layers {
        for &i in l {
            nodes.all[i as usize].is_processed = false;
        }
    }
    let max_move = scale(p.cfg.support.line_width / 2.0) as f32;
    let tall = 100.0f32;
    let near_top = 30.0;
    for layer in 0..nodes.layers.len() {
        for k in 0..nodes.layers[layer].len() {
            let id = nodes.layers[layer][k];
            if nodes.get(id).is_processed {
                continue;
            }
            let mut pts: Vec<Point> = Vec::new();
            let mut radii: Vec<f64> = Vec::new();
            let mut branch: Vec<u32> = Vec::new();
            let mut total_height = 0.0f32;
            if let Some(ch) = nodes.get(id).child
                && nodes.get(ch).ty != NodeType::Polygon
            {
                let c = nodes.get(ch);
                pts.push(c.position);
                radii.push(c.radius);
                branch.push(ch);
                total_height += c.height as f32;
            }
            let mut cur = Some(id);
            while let Some(i) = cur {
                let n = nodes.get(i);
                pts.push(n.position);
                radii.push(n.radius);
                branch.push(i);
                total_height += n.height as f32;
                cur = n.parent.filter(|&pa| !nodes.get(pa).is_processed);
            }
            if pts.len() < 3 {
                continue;
            }
            let mut pts1 = pts.clone();
            let mut radii1 = radii.clone();
            let iterations = 100;
            for it in 0..iterations {
                for i in 1..pts.len() - 1 {
                    let s = add(add(pts[i - 1], pts[i]), pts[i + 1]);
                    let pt = Point::new(s.x / 3, s.y / 3);
                    pts1[i] = pt;
                    radii1[i] = (radii[i - 1] + radii[i] + radii[i + 1]) / 3.0;
                    if it == iterations - 1 {
                        let movement = sub(pts[i + 1], pts[i - 1]);
                        let movement = Point::new(movement.x / 2, movement.y / 2);
                        let n = nodes.get_mut(branch[i]);
                        n.position = pt;
                        n.radius = radii1[i];
                        n.movement = movement;
                        n.is_processed = true;
                        n.overhang_degree = (unscale(geo::norm(movement)) / p.cfg.support.line_width * 10.0).min(10.0);
                        if n.parents.len() > 1 || movement.x as f32 > max_move || movement.y as f32 > max_move || (total_height > tall && n.dist_mm_to_top < near_top) {
                            n.need_extra_wall = true;
                        }
                    }
                }
                if it < iterations - 1 {
                    std::mem::swap(&mut pts, &mut pts1);
                    std::mem::swap(&mut radii, &mut radii1);
                }
            }
            let first = branch.iter().position(|&b| nodes.get(b).need_extra_wall);
            let last = branch.iter().rposition(|&b| nodes.get(b).need_extra_wall);
            if let (Some(f), Some(l)) = (first, last)
                && l > f
            {
                for &b in &branch[f + 1..l] {
                    nodes.get_mut(b).need_extra_wall = true;
                }
            }
        }
    }
}
