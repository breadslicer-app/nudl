//! Where branches may not go: Bambu's `TreeModelVolumes`.
//!
//! - collision(r, l): the part on layer `l` (and the layers within the Z
//!   gaps) grown by `r` plus the XY gap, and everything off the bed;
//! - avoidance(r, l): where a branch of radius `r` on layer `l` could not get
//!   down to the bed (or onto the part) any more, moving at most the
//!   branch's speed per layer; built up from layer 0;
//! - placeable(r, l): flat tops of the part a branch may stand on.
//!
//! Radii are rounded up to a few steps (`ceil_radius`), and every area is
//! computed once, on first use, from any thread.

use std::sync::OnceLock;

use nudl_geom::{Join, Paths, scaled};

/// Avoidance speeds (Bambu's `AvoidanceType`; its hole-free "fast safe"
/// variant is the fast one here).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Speed {
    Slow,
    Fast,
}

pub(crate) struct Volumes {
    /// The part's outline per layer, as closed paths.
    outlines: Vec<Paths>,
    /// Everything off the bed (a ring around it).
    off_bed: Paths,
    /// The bed.
    pub(crate) bed: Paths,
    /// The radius steps.
    radii: Vec<f64>,
    /// `xy_min_distance` and `xy_distance - xy_min_distance`.
    xy_min: f64,
    xy_delta: f64,
    z_top: usize,
    z_bottom: usize,
    max_move: f64,
    max_move_slow: f64,
    resolution: f64,
    collision: Vec<Vec<OnceLock<Paths>>>,
    placeable0: Vec<OnceLock<Paths>>,
    placeable: Vec<Vec<OnceLock<Paths>>>,
    /// [radius][slow, to model] -> per layer.
    avoidance: Vec<[OnceLock<Vec<Paths>>; 4]>,
}

impl std::fmt::Debug for Volumes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Volumes").field("layers", &self.outlines.len()).field("radii", &self.radii).finish()
    }
}

/// Parameters the volumes need.
pub(crate) struct VolumeSettings {
    pub(crate) min_radius: f64,
    pub(crate) xy: f64,
    pub(crate) xy_min: f64,
    pub(crate) z_top: usize,
    pub(crate) z_bottom: usize,
    pub(crate) max_move: f64,
    pub(crate) max_move_slow: f64,
    pub(crate) resolution: f64,
}

impl Volumes {
    pub(crate) fn new(outlines: Vec<Paths>, bed: &[(f64, f64)], s: &VolumeSettings) -> Self {
        let n = outlines.len();
        // Bambu's `ceilRadius`: the tip radius, then 1.5 mm, then ×1.5.
        let mut radii = vec![0.0, s.min_radius];
        let threshold = scaled(1.5) as f64;
        let mut r = if threshold > s.min_radius { threshold } else { s.min_radius * 1.5 };
        while r < scaled(60.0) as f64 {
            radii.push(r);
            r *= 1.5;
        }
        let bed_path: Paths = if bed.len() >= 3 {
            vec![bed.iter().map(|&(x, y)| nudl_geom::point_mm(x, y)).collect()]
        } else {
            vec![vec![
                nudl_geom::point_mm(0.0, 0.0),
                nudl_geom::point_mm(256.0, 0.0),
                nudl_geom::point_mm(256.0, 256.0),
                nudl_geom::point_mm(0.0, 256.0),
            ]]
        };
        let off_bed = nudl_geom::difference(&nudl_geom::offset(&bed_path, scaled(10.0) as f64, Join::Miter), &bed_path);
        let k = radii.len();
        Self {
            outlines,
            off_bed,
            bed: bed_path,
            xy_min: s.xy_min,
            xy_delta: s.xy - s.xy_min,
            z_top: s.z_top,
            z_bottom: s.z_bottom,
            max_move: s.max_move,
            max_move_slow: s.max_move_slow,
            resolution: s.resolution,
            collision: (0..k).map(|_| (0..n).map(|_| OnceLock::new()).collect()).collect(),
            placeable0: (0..n).map(|_| OnceLock::new()).collect(),
            placeable: (0..k).map(|_| (0..n).map(|_| OnceLock::new()).collect()).collect(),
            avoidance: (0..k).map(|_| std::array::from_fn(|_| OnceLock::new())).collect(),
            radii,
        }
    }

    /// Works out, in parallel, every collision area and avoidance chain for
    /// radii up to `max_radius` (Bambu's `precalculate`), so the layer-by-
    /// layer passes that follow only read.
    pub(crate) fn precalculate(&self, max_radius: f64, to_model: bool) {
        use rayon::prelude::*;
        let keys: Vec<usize> = (0..self.radii.len()).filter(|&k| self.radii[k] <= max_radius || k <= 2).collect();
        let n = self.outlines.len();
        keys.par_iter()
            .flat_map(|&k| (0..n).into_par_iter().map(move |l| (k, l)))
            .for_each(|(k, l)| {
                let _ = self.collision_key(k, l);
            });
        if to_model {
            (0..n).into_par_iter().for_each(|l| {
                let _ = self.placeable0(l);
            });
        }
        let mut jobs: Vec<(usize, Speed, bool)> = Vec::new();
        for &k in &keys {
            for speed in [Speed::Fast, Speed::Slow] {
                jobs.push((k, speed, false));
                if to_model {
                    jobs.push((k, speed, true));
                }
            }
        }
        jobs.par_iter().for_each(|&(k, speed, model)| {
            if n > 1 {
                let _ = self.avoidance(self.radii[k], 1, speed, model, true);
            }
        });
    }

    /// The part's outline on `layer`.
    pub(crate) fn outline(&self, layer: usize) -> &Paths {
        &self.outlines[layer]
    }

    pub(crate) fn layer_count(&self) -> usize {
        self.outlines.len()
    }

    /// Index of the smallest radius step at least `r` (with the regular XY
    /// gap unless `min_xy`).
    fn key(&self, r: f64, min_xy: bool) -> usize {
        let r = if min_xy { r } else { r + self.xy_delta };
        if r <= 0.0 {
            return 0;
        }
        self.radii.iter().position(|&x| x >= r).unwrap_or(self.radii.len() - 1)
    }

    /// The radius a branch of radius `r` is checked with.
    pub(crate) fn ceil_radius(&self, r: f64, min_xy: bool) -> f64 {
        self.radii[self.key(r, min_xy)]
    }

    pub(crate) fn collision(&self, r: f64, layer: usize, min_xy: bool) -> &Paths {
        self.collision_key(self.key(r, min_xy), layer)
    }

    fn collision_key(&self, k: usize, layer: usize) -> &Paths {
        self.collision[k][layer].get_or_init(|| {
            let r = self.radii[k];
            let n = self.outlines.len();
            let mut all = Paths::new();
            let grow = |l: usize, by: f64, all: &mut Paths| {
                let mut src = self.off_bed.clone();
                src.extend(self.outlines[l].iter().cloned());
                all.extend(nudl_geom::offset(&nudl_geom::union(&src), by, Join::Miter));
            };
            for l in layer.saturating_sub(self.z_bottom)..=layer {
                grow(l, r + self.xy_min, &mut all);
            }
            for i in 1..=self.z_top {
                let l = layer + i;
                if l >= n {
                    break;
                }
                let half = if self.z_top == 1 { 0.5 } else { 0.0 };
                let range = self.xy_min - (i as f64 - half) * self.xy_min / self.z_top as f64;
                grow(l, r + range, &mut all);
            }
            nudl_geom::simplify(&nudl_geom::union(&all), self.resolution, true)
        })
    }

    /// Tops of the part a branch can stand on (Bambu's placeable areas at
    /// radius 0): what the layer under the bottom gap had, not covered here.
    fn placeable0(&self, layer: usize) -> &Paths {
        self.placeable0[layer].get_or_init(|| {
            if layer <= self.z_bottom {
                return Paths::new();
            }
            let below = layer - self.z_bottom - 1;
            let under = nudl_geom::offset(&self.outlines[below], self.xy_min, Join::Miter);
            let here = nudl_geom::offset(&self.outlines[layer], self.xy_min, Join::Miter);
            nudl_geom::difference(&under, &here)
        })
    }

    pub(crate) fn placeable(&self, r: f64, layer: usize) -> &Paths {
        let k = self.key(r, true);
        self.placeable[k][layer].get_or_init(|| {
            let p = self.placeable0(layer);
            if p.is_empty() {
                return Paths::new();
            }
            nudl_geom::offset(p, -(self.radii[k] + self.xy_min + self.xy_delta), Join::Miter)
        })
    }

    /// Where a branch of radius `r` on `layer` can no longer reach the bed
    /// (`to_model`: nor a placeable top of the part).
    pub(crate) fn avoidance(&self, r: f64, layer: usize, speed: Speed, to_model: bool, min_xy: bool) -> &Paths {
        let k = self.key(r, min_xy);
        if layer == 0 {
            return self.collision_key(k, 0);
        }
        let slot = usize::from(speed == Speed::Slow) * 2 + usize::from(to_model);
        let chain = self.avoidance[k][slot].get_or_init(|| {
            let n = self.outlines.len();
            let max_move = if speed == Speed::Slow { self.max_move_slow } else { self.max_move };
            let radius = self.radii[k];
            let step = 1.9 * radius.max(self.xy_min);
            let mut steps = if step > 0.0 { (max_move / step).ceil().max(1.0) as usize } else { 1 };
            let mut move_step = step.min(max_move);
            let mut last_step = max_move - (steps as f64 - 1.0) * move_step;
            if last_step < scaled(0.05) as f64 && steps > 1 {
                steps -= 1;
                move_step = max_move / steps as f64;
                last_step = move_step;
            }
            let mut out = Vec::with_capacity(n);
            let mut latest = self.collision_key(k, 0).clone();
            out.push(latest.clone());
            for l in 1..n {
                let coll = self.collision_key(k, l);
                for s in 0..steps {
                    let d = if s + 1 == steps { last_step } else { move_step };
                    let mut merged = nudl_geom::offset_round(&latest, -d, self.resolution);
                    merged.extend(coll.iter().cloned());
                    latest = nudl_geom::union(&merged);
                }
                if to_model {
                    let place = self.placeable(radius, l);
                    if !place.is_empty() {
                        latest = nudl_geom::difference(&latest, place);
                    }
                }
                latest = nudl_geom::simplify(&latest, self.resolution, true);
                out.push(latest.clone());
            }
            out
        });
        &chain[layer]
    }
}
