//! Which parts of each layer need support: Bambu's
//! `TreeSupport::detect_overhangs` (used by its tree supports, and the same
//! threshold rule as `SupportMaterial`'s contacts for normal ones).
//!
//! A layer overhangs where it reaches past the layer below by more than the
//! threshold angle allows (`support_threshold_angle` + 1°). Overhangs are
//! grouped into clusters across layers; small clusters (thin, tiny, or that
//! vanish when eroded by 2.5 lines) are dropped unless they float on
//! nothing (cantilevers). Islands with nothing at all under them ("sharp
//! tails") are supported whole.

use nudl_geom::{ExPolygon, ExPolygons, Join, Paths, scaled};
use nudl_profile::PrintConfig;
use rayon::prelude::*;

use super::Layer;

/// Overhang polygons per layer (index = the layer that overhangs).
pub(crate) fn detect(outlines: &[ExPolygons], layers: &[Layer], cfg: &PrintConfig, tree: bool) -> Vec<Paths> {
    let n = outlines.len();
    let line_width = scaled(cfg.line_width) as f64;
    // `lslices_extrudable`: what is wide enough to print.
    let extrudable: Vec<ExPolygons> = outlines
        .par_iter()
        .map(|s| {
            let opened = nudl_geom::offset2_ex(s, -line_width / 2.0, line_width, Join::Miter);
            nudl_geom::intersection_ex(&nudl_geom::to_paths(s), &nudl_geom::to_paths(&opened))
        })
        .collect();
    let mut angle = if cfg.support.threshold_angle > 1e-6 { cfg.support.threshold_angle + 1.0 } else { 30.0 };
    angle = angle.min(89.0);
    let tan = angle.to_radians().tan();
    // Raw overhangs, and whether each piece floats (a cantilever).
    let raw: Vec<Vec<(ExPolygon, bool)>> = (0..n)
        .into_par_iter()
        .map(|l| {
            if l == 0 {
                return Vec::new();
            }
            let lower = &extrudable[l - 1];
            let reach = scaled(layers[l - 1].height / tan) as f64;
            let grown = nudl_geom::offset(&nudl_geom::to_paths(lower), reach, Join::Square);
            let over = nudl_geom::difference_ex(&nudl_geom::to_paths(&extrudable[l]), &grown);
            let support_thresh = nudl_geom::offset(&nudl_geom::to_paths(lower), line_width, Join::Square);
            over.into_iter()
                .map(|p| {
                    let floating = p
                        .to_paths()
                        .iter()
                        .any(|ring| ring.iter().all(|&pt| !super::inside(&support_thresh, pt)));
                    (p, floating)
                })
                .collect()
        })
        .collect();

    // Clusters of overlapping overhangs across consecutive layers.
    let mut clusters: Vec<Cluster> = Vec::new();
    for (l, pieces) in raw.iter().enumerate() {
        for (piece, floating) in pieces {
            let grown = nudl_geom::offset(&piece.to_paths(), line_width, Join::Miter);
            let found = clusters.iter_mut().position(|c| {
                c.max_layer + 1 == l
                    && c.layers.iter().any(|(cl, cp)| {
                        *cl + 1 == l && !nudl_geom::intersection(&cp.to_paths(), &grown).is_empty()
                    })
            });
            let k = match found {
                Some(k) => k,
                None => {
                    clusters.push(Cluster {
                        layers: Vec::new(),
                        min_layer: l,
                        max_layer: l,
                        merged: Paths::new(),
                        cantilever: false,
                    });
                    clusters.len() - 1
                }
            };
            let c = &mut clusters[k];
            c.layers.push((l, piece.clone()));
            c.max_layer = c.max_layer.max(l);
            c.merged = nudl_geom::union(&[c.merged.clone(), grown].concat());
            c.cantilever |= *floating;
        }
    }

    let mut out: Vec<Paths> = vec![Paths::new(); n];
    let small_len = scaled(2.0) as f64;
    for c in &clusters {
        let keep = !cfg.support.remove_small_overhang || !tree || c.cantilever || !is_small(c, line_width, small_len);
        if keep {
            for (l, p) in &c.layers {
                out[*l].extend(p.to_paths());
            }
        }
    }

    // Sharp tails: islands with nothing under them, supported whole (tree
    // supports grow them by 0.2 mm, Bambu's `SharpTail` handling).
    for l in 1..n {
        let lower = &extrudable[l - 1];
        let lower2 = if l >= 2 { Some(&extrudable[l - 2]) } else { None };
        let lower_paths = nudl_geom::to_paths(lower);
        for island in &extrudable[l] {
            let probe = nudl_geom::offset(&island.to_paths(), 0.1 * line_width, Join::Miter);
            if !nudl_geom::intersection(&probe, &lower_paths).is_empty() {
                continue;
            }
            if nudl_geom::offset(&island.to_paths(), -0.1 * line_width, Join::Miter).is_empty() {
                continue;
            }
            if let Some(l2) = lower2
                && !nudl_geom::intersection(&probe, &nudl_geom::to_paths(l2)).is_empty()
            {
                continue;
            }
            let mut tail = island.to_paths();
            if tree {
                tail = nudl_geom::offset(&tail, scaled(0.2) as f64, Join::Miter);
            }
            out[l].extend(tail);
        }
    }
    out.into_par_iter().map(|p| if p.is_empty() { p } else { nudl_geom::union(&p) }).collect()
}

/// Overhangs that touch from one layer to the next.
struct Cluster {
    layers: Vec<(usize, ExPolygon)>,
    min_layer: usize,
    max_layer: usize,
    /// The pieces grown by a line, united.
    merged: Paths,
    /// Some piece floats on nothing.
    cantilever: bool,
}

/// Bambu's `OverhangCluster::check_small_overhang`.
fn is_small(c: &Cluster, line_width: f64, small_len: f64) -> bool {
    let mut by_layer: std::collections::BTreeMap<usize, Vec<ExPolygon>> = std::collections::BTreeMap::new();
    for (l, p) in &c.layers {
        by_layer.entry(*l).or_default().push(p.clone());
    }
    let mut all_small = true;
    let (mut width_sum, mut area_sum) = (0.0, 0.0);
    for polys in by_layer.values() {
        let eroded = nudl_geom::offset_ex(polys, -line_width / 2.0, Join::Miter);
        let mut narrow = 0i64;
        for p in &eroded {
            let (lo, hi) = p.bounds();
            narrow = narrow.max((hi.x - lo.x).min(hi.y - lo.y));
        }
        if narrow as f64 > line_width {
            all_small = false;
        }
        width_sum += narrow as f64;
        area_sum += nudl_geom::total_area(polys);
    }
    let count = by_layer.len().max(1) as f64;
    let height = c.max_layer - c.min_layer + 1;
    if all_small && width_sum / count < line_width / 2.0 && area_sum / count < small_len * small_len && height < 3 {
        return true;
    }
    let eroded = nudl_geom::offset(&c.merged, -2.5 * line_width, Join::Miter);
    if eroded.is_empty() {
        return true;
    }
    let (lo, hi) = nudl_geom::bounds_of(&eroded);
    ((hi.x - lo.x) as f64) < small_len && ((hi.y - lo.y) as f64) < small_len
}
