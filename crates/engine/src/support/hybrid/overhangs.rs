//! `TreeSupport::detect_overhangs`, line by line, with the overhang types
//! (`SharpTail`, `Cantilever`, `Small`, `BigFlat`, `ThinPlate`) that the
//! hybrid style needs. The organic tree keeps `super::super::overhangs`
//! (which this one supersedes for slim, strong and hybrid only, so the
//! organic output does not move).
//!
//! Painted supports enter as Bambu feeds them: per-layer enforcer and
//! blocker polygons (`PaintLayers`), with the trailing empty layers trimmed
//! (`trim_tail_empty`).

use nudl_geom::{ExPolygon, ExPolygons, Paths};
use rayon::prelude::*;

use super::geo::{
    self, BBox, diff_clipped, diff_ex, intersection_ex, is_inside_ex, offset_ex, offset_ex_sq, overlaps, scale, union2_ex, union_ex,
};
use super::{Obj, Params};
use crate::support::paint::PaintLayers;

pub(super) const SHARP_TAIL: u8 = 1;
pub(super) const CANTILEVER: u8 = 1 << 1;
pub(super) const SMALL: u8 = 1 << 2;
pub(super) const BIG_FLAT: u8 = 1 << 3;
pub(super) const THIN_PLATE: u8 = 1 << 4;
pub(super) const SHARP_TAIL_LOWEST: u8 = 1 << 5;

/// Per layer: the overhangs with their type (`loverhangs_with_type`).
pub(super) struct Overhangs {
    pub(super) layers: Vec<Vec<(ExPolygon, u8)>>,
}

#[derive(Default)]
struct LayerPass {
    overhangs: ExPolygons,
    sharp_tails: ExPolygons,
    sharp_tails_height: Vec<f32>,
    cantilevers: ExPolygons,
    /// More than 100 overhangs: Bambu stops looking for sharp tails and
    /// small overhangs.
    too_many: bool,
}

/// Bambu's `OverhangCluster`.
struct Cluster {
    layer_overhangs: std::collections::BTreeMap<usize, ExPolygons>,
    merged_poly: ExPolygons,
    merged_bbox: BBox,
    min_layer: usize,
    max_layer: usize,
    offset: f64,
    ty: u8,
}

impl Cluster {
    fn new(region: &ExPolygon, layer: usize) -> Self {
        let mut c = Self {
            layer_overhangs: Default::default(),
            merged_poly: ExPolygons::new(),
            merged_bbox: BBox::empty(),
            min_layer: usize::MAX,
            max_layer: 0,
            offset: 0.0,
            ty: 0,
        };
        c.layer_overhangs.entry(layer).or_default().push(region.clone());
        // `offset_ex(expoly, 0)` with the member offset still 0.
        let dilate = offset_ex(std::slice::from_ref(region), c.offset);
        if !dilate.is_empty() {
            c.merged_poly = union2_ex(&c.merged_poly, &dilate);
        }
        c.min_layer = c.min_layer.min(layer);
        c.max_layer = c.max_layer.max(layer);
        c.merged_bbox.merge(&BBox::of_exs(&dilate));
        c
    }

    fn height(&self) -> usize {
        self.max_layer - self.min_layer + 1
    }

    fn set(&mut self, mask: u8, on: bool) {
        if on {
            self.ty |= mask;
        } else {
            self.ty &= !mask;
        }
    }

    fn push_back_if_intersects(&mut self, region: &ExPolygon, layer: usize, offset: f64) -> bool {
        self.offset = offset;
        if layer < 1 {
            return false;
        }
        let Some(prev) = self.layer_overhangs.get(&(layer - 1)) else { return false };
        let dilate = offset_ex(std::slice::from_ref(region), offset);
        if dilate.is_empty() {
            return false;
        }
        let bbox = BBox::of_exs(&dilate);
        if !self.merged_bbox.overlap(&bbox) {
            return false;
        }
        if !overlaps(prev, &dilate) {
            return false;
        }
        self.layer_overhangs.entry(layer).or_default().push(region.clone());
        self.merged_poly = union2_ex(&self.merged_poly, &dilate);
        self.min_layer = self.min_layer.min(layer);
        self.max_layer = self.max_layer.max(layer);
        self.merged_bbox.merge(&bbox);
        true
    }

    fn check_small_overhang(&mut self, w: f64, length_thresh: f64, radius_thresh: f64) {
        if self.ty & (SHARP_TAIL | CANTILEVER) != 0 {
            self.set(SMALL, false);
            return;
        }
        let mut all_small = true;
        let (mut avg_width, mut avg_area) = (0.0f32, 0.0f32);
        let mut n = 0;
        for polys in self.layer_overhangs.values() {
            let eroded = offset_ex(polys, -w / 2.0);
            let mut narrow = 0i64;
            for p in &eroded {
                let s = BBox::of_ex(p).size();
                narrow = narrow.max(s.x.min(s.y));
            }
            if narrow as f64 > w {
                all_small = false;
            }
            avg_width += narrow as f32;
            avg_area += geo::total_area(polys) as f32;
            n += 1;
        }
        avg_width /= n as f32;
        avg_area /= n as f32;
        if all_small && f64::from(avg_width) < w / 2.0 && f64::from(avg_area) < length_thresh * length_thresh && self.height() < 3 {
            self.set(SMALL, true);
            return;
        }
        let eroded = offset_ex(&self.merged_poly, -radius_thresh);
        let s = BBox::of_exs(&eroded).size();
        if eroded.is_empty() || ((s.x as f64) < length_thresh && (s.y as f64) < length_thresh && (self.height() as f64) < length_thresh / 2.0) {
            self.set(SMALL, true);
        }
    }

    fn check_polygon_node(&mut self, thresh_big: f64, below: &ExPolygons) {
        let eroded = offset_ex(below, -self.offset);
        if geo::total_area(&self.merged_poly) > thresh_big * thresh_big {
            self.set(BIG_FLAT, true);
        } else {
            let s = self.merged_bbox.size();
            if ((s.x as f64) > thresh_big || (s.y as f64) > thresh_big) && self.min_layer < 20 && !overlaps(&self.merged_poly, &eroded) {
                self.set(THIN_PLATE, true);
            }
        }
    }
}

/// The overhangs of every layer of `obj`.
pub(super) fn detect(obj: &Obj<'_>, p: &Params, paint: &PaintLayers, outlines_below: &[ExPolygons]) -> Overhangs {
    let n = obj.slices.len();
    let cfg = p.cfg;
    let auto = p.auto;
    let w_mm = cfg.line_width;
    let w = scale(w_mm);
    let critical_only = cfg.support.critical_regions_only;
    let mut detect_sharp_tails = true;
    let mut remove_small = cfg.support.remove_small_overhang;
    let enforce_layers = cfg.support.enforce_layers as usize;
    let length_thresh_well_supported = scale(6.0);
    let length_thresh_small = scale(2.0);
    let radius_thresh_small = 2.5 * w;
    let sharp_tail_max_support_height = 16.0f32;
    let mut thresh_angle = if cfg.support.threshold_angle > geo::EPSILON { cfg.support.threshold_angle + 1.0 } else { 30.0 };
    thresh_angle = thresh_angle.min(89.0);
    let threshold_rad = thresh_angle.to_radians();
    let enforcer_offset = scale(0.8);
    let resolution = 0.2; // g_config_tree_support_collision_resolution
    let thresh_big = scale(10.0);

    let enforcers_len = paint.enforcer_layers().min(n);
    let blockers_len = paint.blockers.iter().rposition(|p| !p.is_empty()).map_or(0, |i| i + 1).min(n);
    let enforcer = |l: usize| -> ExPolygons {
        if l < enforcers_len { nudl_geom::union_ex(&paint.enforcer(l).to_vec()) } else { ExPolygons::new() }
    };
    let blocker = |l: usize| -> ExPolygons {
        if l < blockers_len && !paint.blocker(l).is_empty() {
            offset_ex(&nudl_geom::union_ex(&paint.blocker(l).to_vec()), scale(resolution))
        } else {
            ExPolygons::new()
        }
    };

    let ex = &obj.extrudable;
    let mut pass: Vec<LayerPass> = (0..n)
        .into_par_iter()
        .map(|l| {
            let mut out = LayerPass::default();
            let enf = enforcer(l);
            if !(auto || (enforce_layers > 0 && l >= enforce_layers) || !enf.is_empty()) {
                return out;
            }
            if l == 0 {
                let mut curr = ex[0].clone();
                let b = blocker(0);
                if !b.is_empty() {
                    curr = diff_ex(&curr, &b);
                }
                for s in curr {
                    let sz = BBox::of_ex(&s).size();
                    if !((sz.x as f64) > length_thresh_well_supported || (sz.y as f64) > length_thresh_well_supported) {
                        out.sharp_tails_height.push(obj.height[0] as f32);
                        out.sharp_tails.push(s);
                    }
                }
                return out;
            }
            let lower_offset = if l < enforce_layers { -0.15 * w_mm } else { obj.height[l - 1] / threshold_rad.tan() };
            let curr = &ex[l];
            let lower = &ex[l - 1];
            let mut lower_offseted = offset_ex_sq(lower, scale(lower_offset));
            let mut enforced = ExPolygons::new();
            let mut blk = ExPolygons::new();
            if enforcers_len > 0 {
                enforced = intersection_ex(&diff_ex(curr, lower), &enf);
            }
            if auto {
                out.overhangs = diff_ex(curr, &lower_offseted);
                blk = blocker(l);
                if !blk.is_empty() {
                    out.overhangs = diff_ex(&out.overhangs, &blk);
                }
                if !enforced.is_empty() {
                    enforced = diff_ex(&offset_ex(&enforced, enforcer_offset), lower);
                    out.overhangs = union2_ex(&out.overhangs, &enforced);
                }
            } else if l < enforcers_len && !enforced.is_empty() {
                enforced = diff_ex(&offset_ex(&enforced, enforcer_offset), lower);
                out.overhangs = enforced.clone();
            }
            if out.overhangs.len() > 100 {
                out.too_many = true;
                return out;
            }
            if auto {
                let mut c = curr.clone();
                if !blk.is_empty() {
                    c = diff_ex(&c, &blk);
                }
                if !enforced.is_empty() {
                    c = union2_ex(&c, &enforced);
                }
                for e in &c {
                    let mut tail = false;
                    let grown = offset_ex(std::slice::from_ref(e), 0.1 * w);
                    if !overlaps(&grown, lower) && e.area() < thresh_big * thresh_big {
                        tail = !offset_ex(std::slice::from_ref(e), -0.1 * w).is_empty();
                    }
                    if tail && l >= 2 && overlaps(&grown, &ex[l - 2]) {
                        tail = false;
                    }
                    if tail {
                        out.sharp_tails.push(e.clone());
                        out.sharp_tails_height.push(0.0);
                    }
                }
            }
            // Cantilevers.
            let support_thresh = offset_ex_sq(lower, w);
            lower_offseted = offset_ex(&lower_offseted, scale((w_mm - lower_offset).max(0.0) + 0.1));
            for poly in &out.overhangs {
                let mut cantilever = false;
                for ring in std::iter::once(&poly.contour).chain(poly.holes.iter()) {
                    let floating = ring.iter().all(|&pt| !is_inside_ex(&support_thresh, pt));
                    if floating {
                        cantilever = true;
                        break;
                    }
                }
                if !cantilever {
                    let boundary = intersection_ex(std::slice::from_ref(poly), &lower_offseted);
                    let rings: Paths = nudl_geom::to_paths(&boundary);
                    if rings.is_empty() {
                        continue;
                    }
                    let mut dist_max = 0.0f64;
                    for &pt in &poly.contour {
                        let d = rings.iter().map(|r| geo::norm(geo::sub(geo::closest_vertex(r, pt), pt))).fold(f64::MAX, f64::min);
                        dist_max = dist_max.max(d);
                    }
                    cantilever = dist_max > scale(3.0);
                }
                if cantilever {
                    out.cantilevers.push(poly.clone());
                }
            }
            out
        })
        .collect();
    if pass.iter().any(|p| p.too_many) {
        detect_sharp_tails = false;
        remove_small = false;
    }

    // Sharp tails extended upwards.
    if auto && detect_sharp_tails {
        for l in 1..n {
            let mut curr = ex[l].clone();
            let b = blocker(l);
            if !b.is_empty() {
                curr = diff_ex(&curr, &b);
            }
            let enf = enforcer(l);
            if !enf.is_empty() {
                curr = union2_ex(&curr, &intersection_ex(&diff_ex(&ex[l], &ex[l - 1]), &enf));
            }
            let (lower_tails, lower_heights) = (pass[l - 1].sharp_tails.clone(), pass[l - 1].sharp_tails_height.clone());
            for e in &curr {
                let mut tail = false;
                let mut accum = obj.height[l] as f32;
                'check: {
                    let supported = intersection_ex(std::slice::from_ref(e), &lower_tails);
                    if supported.is_empty() {
                        break 'check;
                    }
                    let s = BBox::of_exs(&supported).size();
                    if (s.x as f64) > length_thresh_well_supported && (s.y as f64) > length_thresh_well_supported {
                        break 'check;
                    }
                    for (i, t) in lower_tails.iter().enumerate() {
                        if geo::ex_overlaps(t, e) {
                            accum += lower_heights[i];
                            break;
                        }
                    }
                    if accum > sharp_tail_max_support_height {
                        break 'check;
                    }
                    let new = diff_ex(std::slice::from_ref(e), &lower_tails);
                    let grow = geo::sub(BBox::of_exs(&new).size(), BBox::of_exs(&lower_tails).size());
                    if ((grow.x as f64) > scale(5.0) && (grow.y as f64) > scale(5.0)) || !offset_ex(&new, -5.0 * w).is_empty() {
                        break 'check;
                    }
                    tail = true;
                }
                if tail {
                    pass[l].sharp_tails.push(e.clone());
                    pass[l].sharp_tails_height.push(accum);
                }
            }
        }
    }

    // Clusters.
    let mut clusters: Vec<Cluster> = Vec::new();
    for (l, lp) in pass.iter().enumerate() {
        for o in &lp.overhangs {
            let mut found = None;
            for (i, c) in clusters.iter_mut().enumerate() {
                if c.push_back_if_intersects(o, l, w) {
                    found = Some(i);
                    break;
                }
            }
            let k = found.unwrap_or_else(|| {
                clusters.push(Cluster::new(o, l));
                clusters.len() - 1
            });
            if overlaps(std::slice::from_ref(o), &lp.cantilevers) {
                clusters[k].set(CANTILEVER, true);
            }
        }
    }

    let mut layers: Vec<Vec<(ExPolygon, u8)>> = vec![Vec::new(); n];
    for c in &mut clusters {
        let mut enforce_add = false;
        if auto && remove_small {
            c.set(SHARP_TAIL, false);
            for (l, lp) in pass.iter().enumerate().take(c.max_layer + 1).skip(c.min_layer) {
                let ov = c.layer_overhangs.entry(l).or_default();
                if overlaps(&lp.sharp_tails, ov) {
                    c.set(SHARP_TAIL, true);
                    break;
                }
            }
            if enforcers_len > 0 && c.min_layer < enforcers_len {
                for l in c.min_layer..=c.max_layer {
                    if l >= enforcers_len {
                        break;
                    }
                    let enf = enforcer(l);
                    if enf.is_empty() {
                        continue;
                    }
                    let ov = c.layer_overhangs.entry(l).or_default();
                    if overlaps(&enf, ov) {
                        enforce_add = true;
                        break;
                    }
                }
            }
            c.check_small_overhang(w, length_thresh_small, radius_thresh_small);
        }
        if c.ty & SMALL == 0 || enforce_add {
            c.check_polygon_node(thresh_big, &outlines_below[c.min_layer - 1]);
            for (&l, ovs) in &c.layer_overhangs {
                let mut ovs = ovs.clone();
                if c.ty & SMALL != 0 {
                    let enf = enforcer(l);
                    if enf.is_empty() || !overlaps(&enf, &ovs) {
                        continue;
                    }
                    ovs = intersection_ex(&ovs, &enf);
                }
                for o in ovs {
                    layers[l].push((o, c.ty));
                }
            }
        }
    }

    for l in 0..n {
        if critical_only && auto {
            let enf = enforcer(l);
            if l == 0 || enf.is_empty() {
                layers[l] = pass[l].cantilevers.iter().map(|c| (c.clone(), CANTILEVER)).collect();
            } else {
                let enforced = offset_ex(&enf, enforcer_offset);
                let mut kept = Vec::new();
                let mut bigflat = ExPolygons::new();
                for (o, ty) in &layers[l] {
                    let pieces: ExPolygons = if ty & (CANTILEVER | SHARP_TAIL) != 0 {
                        vec![o.clone()]
                    } else if overlaps(&enforced, std::slice::from_ref(o)) {
                        intersection_ex(&enforced, std::slice::from_ref(o))
                    } else {
                        ExPolygons::new()
                    };
                    if pieces.is_empty() {
                        continue;
                    }
                    if ty & BIG_FLAT != 0 {
                        bigflat.extend(pieces);
                    } else {
                        kept.extend(pieces.into_iter().map(|p| (p, *ty)));
                    }
                }
                for e in union_ex(&bigflat) {
                    kept.push((e, BIG_FLAT));
                }
                layers[l] = kept;
            }
        }
        // A support every 1 mm up a sharp tail.
        if l > 0 {
            let lower_expanded = offset_ex(&ex[l - 1], scale(0.0125));
            for (t, &h) in pass[l].sharp_tails.iter().zip(&pass[l].sharp_tails_height) {
                let areas = diff_clipped(std::slice::from_ref(t), &lower_expanded);
                if !areas.is_empty() && ((h * 10.0) as i32) % 5 == 0 {
                    let ty = if h < geo::EPSILON as f32 { SHARP_TAIL | SHARP_TAIL_LOWEST } else { SHARP_TAIL };
                    for a in areas {
                        layers[l].push((a, ty));
                    }
                }
            }
        }
    }
    Overhangs { layers }
}
