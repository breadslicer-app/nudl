//! `TreeSupportData`: the part's outlines simplified at 0.2 mm (plus the
//! machine border around the bed), everything below each layer, and the
//! collision and avoidance areas per radius (rounded up to 0.2 mm) and
//! layer, computed on demand and cached.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use nudl_geom::{ExPolygon, ExPolygons, Path, Paths};
use rayon::prelude::*;

use super::geo::{self, EPSILON, offset_ex, scale};

pub(super) struct TsData {
    /// `m_xy_distance`, mm.
    pub(super) xy: f64,
    /// `m_radius_sample_resolution`, mm.
    pub(super) resolution: f64,
    /// `m_layer_outlines`.
    pub(super) outlines: Vec<ExPolygons>,
    /// `m_layer_outlines_below`.
    pub(super) outlines_below: Vec<ExPolygons>,
    /// `m_max_move_distances`, mm.
    max_move: Vec<f64>,
    collision: RwLock<HashMap<(i64, usize), Arc<ExPolygons>>>,
    avoidance: RwLock<HashMap<(i64, usize), Arc<ExPolygons>>>,
}

/// libslic3r's `ExPolygon::simplify_p` + `union_ex`: Douglas-Peucker on
/// each ring, then a union.
pub(super) fn simplify_ex(e: &ExPolygon, tol: f64) -> ExPolygons {
    let rings: Paths = std::iter::once(&e.contour)
        .chain(e.holes.iter())
        .map(|r| nudl_geom::douglas_peucker_closed(r, tol))
        .filter(|r| r.len() >= 3)
        .collect();
    if rings.is_empty() {
        return ExPolygons::new();
    }
    nudl_geom::union_ex(&rings)
}

/// `expolygons_simplify`.
pub(crate) fn simplify_all(es: &[ExPolygon], tol: f64) -> ExPolygons {
    es.iter().flat_map(|e| simplify_ex(e, tol)).collect()
}

impl TsData {
    pub(super) fn new(slices: &[ExPolygons], heights: &[f64], bed: &[(f64, f64)], xy: f64, branch_angle_deg: f64) -> Self {
        let resolution = 0.2;
        let branch_scale = branch_angle_deg.to_radians().tan();
        // The machine border: a ring 1000 mm wide around the bed, split in
        // four around the bed's centre, 1 mm apart.
        let mut border = ExPolygons::new();
        if bed.len() >= 3 {
            let bed_ring: Path = bed.iter().map(|&(x, y)| nudl_geom::point_mm(x, y)).collect();
            let mut hole = bed_ring.clone();
            hole.reverse();
            if let Some(outer) = nudl_geom::offset(&vec![bed_ring.clone()], scale(1000.0), nudl_geom::Join::Miter).into_iter().next() {
                let ring = ExPolygon { contour: outer, holes: vec![hole] };
                border = geo::split_expoly_with_holes(&ring, scale(1.0) as i64, &[geo::ex(bed_ring)]);
            }
        }
        let outlines: Vec<ExPolygons> = slices
            .par_iter()
            .map(|s| {
                let mut o: ExPolygons = s.iter().flat_map(|p| simplify_ex(p, scale(resolution))).collect();
                o.extend(border.iter().cloned());
                o
            })
            .collect();
        let mut below: Vec<ExPolygons> = Vec::with_capacity(outlines.len());
        for (l, o) in outlines.iter().enumerate() {
            if l == 0 {
                below.push(o.clone());
            } else {
                let mut b = below[l - 1].clone();
                b.extend(o.iter().cloned());
                if l % 10 == 0 {
                    b = geo::union_ex(&b);
                }
                below.push(b);
            }
        }
        Self {
            xy,
            resolution,
            outlines,
            outlines_below: below,
            max_move: heights.iter().map(|h| h * branch_scale).collect(),
            collision: RwLock::new(HashMap::new()),
            avoidance: RwLock::new(HashMap::new()),
        }
    }

    /// `ceil_radius`.
    pub(super) fn ceil_radius(&self, r: f64) -> f64 {
        let factor = (r / self.resolution) as usize;
        let remains = r - self.resolution * factor as f64;
        if remains > EPSILON { r + self.resolution - remains } else { r }
    }

    fn key(r: f64) -> i64 {
        (r * 1e6).round() as i64
    }

    /// `get_collision`: the layer's outline grown by `radius + xy`.
    pub(super) fn collision(&self, radius: f64, layer: usize) -> Arc<ExPolygons> {
        let r = self.ceil_radius(radius);
        let k = (Self::key(r), layer);
        if let Some(c) = self.collision.read().expect("cache").get(&k) {
            return c.clone();
        }
        let grown = offset_ex(&self.outlines[layer], scale(r + self.xy));
        let c = Arc::new(simplify_all(&grown, scale(self.resolution)));
        self.collision.write().expect("cache").entry(k).or_insert(c).clone()
    }

    /// `get_avoidance`: where a branch of this radius cannot stand and still
    /// reach the bed (the layer below's avoidance shrunk by the move it
    /// allows, plus this layer's collision).
    pub(super) fn avoidance(&self, radius: f64, layer: usize) -> Arc<ExPolygons> {
        let r = self.ceil_radius(radius);
        let rk = Self::key(r);
        if let Some(a) = self.avoidance.read().expect("cache").get(&(rk, layer)) {
            return a.clone();
        }
        // Build from the highest cached layer below upwards.
        let mut start = layer;
        {
            let cache = self.avoidance.read().expect("cache");
            while start > 0 && !cache.contains_key(&(rk, start - 1)) {
                start -= 1;
            }
        }
        let mut prev: Option<Arc<ExPolygons>> = if start > 0 { self.avoidance.read().expect("cache").get(&(rk, start - 1)).cloned() } else { None };
        let mut out = None;
        for l in start..=layer {
            let mut areas = match &prev {
                Some(p) => offset_ex(p, scale(-self.max_move[l - 1])),
                None => ExPolygons::new(),
            };
            areas.extend(self.collision(r, l).iter().cloned());
            let a = Arc::new(geo::union_ex(&areas));
            let a = self.avoidance.write().expect("cache").entry((rk, l)).or_insert(a).clone();
            prev = Some(a.clone());
            out = Some(a);
        }
        out.unwrap_or_default()
    }

    /// `get_contours_with_holes`.
    pub(super) fn contours_with_holes(&self, layer: usize) -> Paths {
        self.outlines[layer].iter().flat_map(|e| std::iter::once(e.contour.clone()).chain(e.holes.iter().cloned())).collect()
    }
}
