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

/// Avoidance speeds (Bambu's `AvoidanceType`): slow, fast, and fast over
/// the hole-free collision (`FastSafe`). Slow and fast safe avoidances of
/// radii under the radius branches always grow to are built over the
/// hole-free collision: holes a branch would outgrow count as closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Speed {
    Slow,
    Fast,
    FastSafe,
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
    /// The part's outline on each layer with everything off the bed, unioned
    /// (what every collision radius grows).
    blocked: Vec<OnceLock<Paths>>,
    /// `blocked` of the layers from `z_bottom` below up to each layer,
    /// unioned: the part a branch must keep its full XY gap from.
    window: Vec<OnceLock<Paths>>,
    placeable0: Vec<OnceLock<Paths>>,
    placeable: Vec<Vec<OnceLock<Paths>>>,
    /// The hole-free collision per radius step and layer
    /// (`calculateCollisionHolefree`).
    holefree: Vec<Vec<OnceLock<Paths>>>,
    /// Bambu's `m_increase_until_radius`: branches always grow to it.
    increase_until: f64,
    /// [radius][speed (slow, fast, fast safe) x to model][layer], each layer
    /// built from the one below on first use.
    avoidance: Vec<[Vec<OnceLock<Paths>>; 6]>,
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
    /// The radius branches always grow to (the branch radius).
    pub(crate) increase_until: f64,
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
            blocked: (0..n).map(|_| OnceLock::new()).collect(),
            window: (0..n).map(|_| OnceLock::new()).collect(),
            placeable0: (0..n).map(|_| OnceLock::new()).collect(),
            placeable: (0..k).map(|_| (0..n).map(|_| OnceLock::new()).collect()).collect(),
            holefree: (0..k).map(|_| (0..n).map(|_| OnceLock::new()).collect()).collect(),
            increase_until: s.increase_until,
            avoidance: (0..k).map(|_| std::array::from_fn(|_| (0..n).map(|_| OnceLock::new()).collect())).collect(),
            radii,
        }
    }

    /// Works out, in parallel, the collision areas and avoidance chains the
    /// tree will ask for (Bambu's `precalculate`): `until` gives, per radius
    /// step, the highest layer a branch of that radius can be on (Bambu's
    /// `radius_until_layer`); collisions of the steps in `collision_too` are
    /// needed on every layer. Anything asked for later that is not here is
    /// worked out then, the same way.
    pub(crate) fn precalculate(&self, until: &[(usize, usize)], collision_too: &[usize], to_model: bool) {
        use rayon::prelude::*;
        let n = self.outlines.len();
        if n == 0 {
            return;
        }
        let mut coll: Vec<(usize, usize)> = until.iter().map(|&(k, l)| (k, l.min(n - 1))).collect();
        for &k in collision_too {
            match coll.iter_mut().find(|(c, _)| *c == k) {
                Some(e) => e.1 = n - 1,
                None => coll.push((k, n - 1)),
            }
        }
        let t = std::time::Instant::now();
        coll.par_iter()
            .flat_map(|&(k, top)| (0..=top).into_par_iter().map(move |l| (k, l)))
            .for_each(|(k, l)| {
                let _ = self.collision_key(k, l);
            });
        if to_model {
            (0..n).into_par_iter().for_each(|l| {
                let _ = self.placeable0(l);
            });
        }
        let mut jobs: Vec<(usize, usize, Speed, bool)> = Vec::new();
        for &(k, top) in until {
            for speed in [Speed::Fast, Speed::Slow, Speed::FastSafe] {
                if speed == Speed::FastSafe && !self.holefree_radius(k) {
                    continue;
                }
                jobs.push((k, top.min(n - 1), speed, false));
                if to_model {
                    jobs.push((k, top.min(n - 1), speed, true));
                }
            }
        }
        let t_coll = t.elapsed();
        jobs.par_iter().for_each(|&(k, top, speed, model)| {
            if top > 0 {
                let _ = self.avoidance_key(k, top, speed, model);
            }
        });
        if std::env::var_os("NUDL_SUPPORT_DEBUG").is_some() {
            eprintln!(
                "support volumes: collision {t_coll:?} ({} chains), avoidance {:?} ({} chains, radii {:?})",
                coll.len(),
                t.elapsed() - t_coll,
                jobs.len(),
                until.iter().map(|&(k, l)| (self.radii[k] / 1e6, l)).collect::<Vec<_>>()
            );
        }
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
    pub(crate) fn key(&self, r: f64, min_xy: bool) -> usize {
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
            let blocked = |l: usize| -> &Paths {
                self.blocked[l].get_or_init(|| {
                    let mut src = self.off_bed.clone();
                    src.extend(self.outlines[l].iter().cloned());
                    nudl_geom::union(&src)
                })
            };
            // The layers within the bottom gap all keep the full XY gap: their
            // union grows once (Bambu offsets each and unions; the same up to
            // a few nm at miter corners).
            let window = self.window[layer].get_or_init(|| {
                let lo = layer.saturating_sub(self.z_bottom);
                if lo == layer {
                    return blocked(layer).clone();
                }
                let mut src = Paths::new();
                for l in lo..=layer {
                    src.extend(blocked(l).iter().cloned());
                }
                nudl_geom::union(&src)
            });
            all.extend(nudl_geom::offset(window, r + self.xy_min, Join::Miter));
            for i in 1..=self.z_top {
                let l = layer + i;
                if l >= n {
                    break;
                }
                let half = if self.z_top == 1 { 0.5 } else { 0.0 };
                let range = self.xy_min - (i as f64 - half) * self.xy_min / self.z_top as f64;
                all.extend(nudl_geom::offset(blocked(l), r + range, Join::Miter));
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

    fn slot(speed: Speed, to_model: bool) -> usize {
        let sp = match speed {
            Speed::Slow => 0,
            Speed::Fast => 1,
            Speed::FastSafe => 2,
        };
        sp * 2 + usize::from(to_model)
    }

    /// Whether radius step `k` is under the radius branches always grow to
    /// (with the regular XY gap): only those have a hole-free collision.
    fn holefree_radius(&self, k: usize) -> bool {
        self.radii[k] < self.increase_until + self.xy_delta
    }

    /// `calculateCollisionHolefree`: the collision at the radius branches
    /// always grow to, shrunk back to radius step `k`'s, so holes a branch
    /// would outgrow are closed.
    fn collision_holefree(&self, k: usize, l: usize) -> &Paths {
        self.holefree[k][l].get_or_init(|| {
            let big = self.key(self.increase_until, false);
            let ceil = self.radii[big] - self.radii[k];
            let grown = nudl_geom::union(self.collision_key(big, l));
            nudl_geom::simplify(&nudl_geom::offset_round(&grown, 5.0 - ceil, self.resolution), self.resolution, true)
        })
    }

    /// Where a branch of radius `r` on `layer` can no longer reach the bed
    /// (`to_model`: nor a placeable top of the part).
    pub(crate) fn avoidance(&self, r: f64, layer: usize, speed: Speed, to_model: bool, min_xy: bool) -> &Paths {
        self.avoidance_key(self.key(r, min_xy), layer, speed, to_model)
    }

    fn avoidance_key(&self, k: usize, layer: usize, speed: Speed, to_model: bool) -> &Paths {
        if layer == 0 {
            return self.collision_key(k, 0);
        }
        // No holes any more at this radius, by definition.
        let speed = if speed == Speed::FastSafe && !self.holefree_radius(k) { Speed::Fast } else { speed };
        let slot = Self::slot(speed, to_model);
        let chain = &self.avoidance[k][slot];
        // Each layer grows from the one below: start above the highest one
        // already built.
        let mut from = layer;
        while from > 1 && chain[from - 1].get().is_none() {
            from -= 1;
        }
        for (l, cell) in chain.iter().enumerate().take(layer + 1).skip(from) {
            cell.get_or_init(|| self.avoidance_step(k, l, speed, to_model));
        }
        chain[layer].get().expect("just built")
    }

    /// Layer `l` of an avoidance chain, from layer `l - 1`.
    fn avoidance_step(&self, k: usize, l: usize, speed: Speed, to_model: bool) -> Paths {
        let slot = Self::slot(speed, to_model);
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
        let mut latest = if l == 1 {
            self.collision_key(k, 0).clone()
        } else {
            self.avoidance[k][slot][l - 1].get().expect("built in order").clone()
        };
        let coll = if speed != Speed::Fast && self.holefree_radius(k) { self.collision_holefree(k, l) } else { self.collision_key(k, l) };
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
        nudl_geom::simplify(&latest, self.resolution, true)
    }
}
