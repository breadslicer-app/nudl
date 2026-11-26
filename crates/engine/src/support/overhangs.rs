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
//!
//! Painted supports ([`PaintLayers`]) follow Bambu's rules:
//! - trees (`TreeSupport::detect_overhangs`): a blocker grown by 0.2 mm
//!   (`g_config_tree_support_collision_resolution`) is taken out of the
//!   automatic overhangs; where an enforcer covers what the layer adds over
//!   the one below, that area grown by 0.8 mm (the tip diameter), minus the
//!   layer below, is an overhang whatever its angle. `(manual)` keeps only
//!   those. A small cluster an enforcer touches keeps its enforced part.
//!   With `support_critical_regions_only` a layer without enforcers keeps
//!   only its cantilevers, one with enforcers its cantilevers plus what the
//!   enforcers (grown by 0.8 mm) cover.
//! - normal (`PrintObjectSupportMaterial` `detect_overhangs` /
//!   `detect_contacts`): blockers grown by 0.1 mm are taken out of the
//!   automatic overhangs and sharp tails; enforced areas are the layer's
//!   slices under an enforcer minus the layer below grown by 5% of the outer
//!   wall width ([`normal_enforced`]), never blocked.
//! - `enforce_support_layers`: the first layers overhang wherever they pass
//!   the layer below (trees: shrunk by 0.15 line widths; normal: by none).

use nudl_geom::{ExPolygon, ExPolygons, Join, Paths, scaled};
use nudl_profile::PrintConfig;
use rayon::prelude::*;

use super::Layer;
use super::paint::PaintLayers;

/// One layer's first pass: its overhang pieces (and whether each floats),
/// and the painted areas it used.
#[derive(Default)]
struct RawLayer {
    pieces: Vec<(ExPolygon, bool)>,
    /// Bambu's full cantilever test (floating, or reaching over 3 mm past
    /// the layer below) per piece, only for `support_critical_regions_only`.
    cantilever: Vec<bool>,
    /// The blocker as applied (grown).
    blocker: Paths,
    /// The enforced overhang as added (grown, minus the layer below).
    enforced: Paths,
}

/// Overhang polygons per layer (index = the layer that overhangs).
pub(crate) fn detect(outlines: &[ExPolygons], layers: &[Layer], cfg: &PrintConfig, tree: bool, paint: &PaintLayers) -> Vec<Paths> {
    let n = outlines.len();
    let auto = cfg.support.kind.ends_with("(auto)");
    let enforce_layers = cfg.support.enforce_layers as usize;
    let critical_only = cfg.support.critical_regions_only && auto && tree;
    let enforcer_layers = paint.enforcer_layers();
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
    let raw: Vec<RawLayer> = (0..n)
        .into_par_iter()
        .map(|l| {
            if l == 0 {
                return RawLayer::default();
            }
            let enforcer = if l < enforcer_layers { paint.enforcer(l) } else { &[] };
            // Bambu's tree skips a layer unless automatic, past the enforced
            // first layers (sic), or enforced.
            if tree && !(auto || (enforce_layers > 0 && l >= enforce_layers) || !enforcer.is_empty()) {
                return RawLayer::default();
            }
            let lower = &extrudable[l - 1];
            let lower_paths = nudl_geom::to_paths(lower);
            let mut out = RawLayer::default();
            let over: ExPolygons = if tree {
                let reach = if l < enforce_layers {
                    -0.15 * line_width
                } else {
                    scaled(layers[l - 1].height / tan) as f64
                };
                // Enforced: what the layer adds over the one below, under
                // an enforcer, grown by the tip diameter.
                let mut enforced = Paths::new();
                if !enforcer.is_empty() {
                    let added = nudl_geom::difference(&nudl_geom::to_paths(&extrudable[l]), &lower_paths);
                    let e = nudl_geom::intersection(&added, &enforcer.to_vec());
                    if !e.is_empty() {
                        enforced = nudl_geom::difference(&nudl_geom::offset(&e, scaled(0.8) as f64, Join::Miter), &lower_paths);
                    }
                }
                if auto {
                    let grown = nudl_geom::offset(&lower_paths, reach, Join::Square);
                    let mut over = nudl_geom::difference_ex(&nudl_geom::to_paths(&extrudable[l]), &grown);
                    let blocker = paint.blocker(l);
                    if !blocker.is_empty() {
                        out.blocker = nudl_geom::offset(&nudl_geom::union(&blocker.to_vec()), scaled(0.2) as f64, Join::Miter);
                        if !out.blocker.is_empty() {
                            over = nudl_geom::difference_ex(&nudl_geom::to_paths(&over), &out.blocker);
                        }
                    }
                    if !enforced.is_empty() {
                        let mut all = nudl_geom::to_paths(&over);
                        all.extend(enforced.iter().cloned());
                        over = nudl_geom::union_ex(&all);
                    }
                    out.enforced = enforced;
                    over
                } else {
                    let over = if enforced.is_empty() { ExPolygons::new() } else { nudl_geom::union_ex(&enforced) };
                    out.enforced = enforced;
                    over
                }
            } else {
                // Normal supports: the automatic overhangs (enforced areas
                // come from `normal_enforced`).
                if !auto && l >= enforce_layers {
                    return RawLayer::default();
                }
                let reach = if l < enforce_layers { 0.0 } else { scaled(layers[l - 1].height / tan) as f64 };
                let grown = nudl_geom::offset(&lower_paths, reach, Join::Square);
                let mut over = nudl_geom::difference_ex(&nudl_geom::to_paths(&extrudable[l]), &grown);
                let blocker = paint.blocker(l);
                if !blocker.is_empty() {
                    out.blocker = nudl_geom::offset(&nudl_geom::union(&blocker.to_vec()), scaled(0.1) as f64, Join::Miter);
                    over = nudl_geom::difference_ex(&nudl_geom::to_paths(&over), &out.blocker);
                }
                over
            };
            let support_thresh = nudl_geom::offset(&lower_paths, line_width, Join::Square);
            out.pieces = over
                .into_iter()
                .map(|p| {
                    let floating = p
                        .to_paths()
                        .iter()
                        .any(|ring| ring.iter().all(|&pt| !super::inside(&support_thresh, pt)));
                    (p, floating)
                })
                .collect();
            if critical_only {
                let reach = if l < enforce_layers { -0.15 * cfg.line_width } else { layers[l - 1].height / tan };
                let base = nudl_geom::offset(
                    &nudl_geom::offset(&lower_paths, scaled(reach) as f64, Join::Square),
                    scaled((cfg.line_width - reach).max(0.0) + 0.1) as f64,
                    Join::Miter,
                );
                out.cantilever = out.pieces.iter().map(|(p, floating)| *floating || reaches_far(p, &base)).collect();
            }
            out
        })
        .collect();

    // Clusters of overlapping overhangs across consecutive layers.
    let mut clusters: Vec<Cluster> = Vec::new();
    for (l, layer) in raw.iter().enumerate() {
        for (i, (piece, floating)) in layer.pieces.iter().enumerate() {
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
                        critical_cantilever: false,
                    });
                    clusters.len() - 1
                }
            };
            let c = &mut clusters[k];
            c.layers.push((l, piece.clone()));
            c.max_layer = c.max_layer.max(l);
            c.merged = nudl_geom::union(&[c.merged.clone(), grown].concat());
            c.cantilever |= *floating;
            c.critical_cantilever |= layer.cantilever.get(i).copied().unwrap_or(false);
        }
    }

    let mut out: Vec<Paths> = vec![Paths::new(); n];
    // What each layer got, and whether its cluster is a cantilever (for
    // `support_critical_regions_only`).
    let mut added: Vec<Vec<(Paths, bool)>> = if critical_only { vec![Vec::new(); n] } else { Vec::new() };
    let small_len = scaled(2.0) as f64;
    for c in &clusters {
        let keep = !cfg.support.remove_small_overhang || !tree || !auto || c.cantilever || !is_small(c, line_width, small_len);
        if keep {
            for (l, p) in &c.layers {
                out[*l].extend(p.to_paths());
                if critical_only {
                    added[*l].push((p.to_paths(), c.critical_cantilever));
                }
            }
        } else if enforcer_layers > 0 {
            // A small cluster an enforcer touches keeps what is enforced.
            for (l, p) in &c.layers {
                let e = if *l < enforcer_layers { paint.enforcer(*l) } else { &[] };
                if !e.is_empty() {
                    let kept = nudl_geom::intersection(&p.to_paths(), &e.to_vec());
                    out[*l].extend(kept.iter().cloned());
                    if critical_only {
                        added[*l].push((kept, false));
                    }
                }
            }
        }
    }

    if critical_only {
        // Only cantilevers, and what the enforcers (grown) cover.
        for l in 0..n {
            let e = if l < enforcer_layers { paint.enforcer(l) } else { &[] };
            if l == 0 || e.is_empty() {
                out[l] = raw[l]
                    .pieces
                    .iter()
                    .zip(&raw[l].cantilever)
                    .filter(|(_, c)| **c)
                    .flat_map(|((p, _), _)| p.to_paths())
                    .collect();
            } else {
                let grown = nudl_geom::offset(&e.to_vec(), scaled(0.8) as f64, Join::Miter);
                let mut kept = Paths::new();
                for (p, cantilever) in &added[l] {
                    if *cantilever {
                        kept.extend(p.iter().cloned());
                    } else {
                        kept.extend(nudl_geom::intersection(&grown, p));
                    }
                }
                out[l] = kept;
            }
        }
    }

    // Sharp tails: islands with nothing under them, supported whole (tree
    // supports grow them by 0.2 mm, Bambu's `SharpTail` handling). Bambu
    // looks for them only with automatic supports, in the layer minus its
    // blockers plus its enforced overhangs.
    if auto {
        for l in 1..n {
            let lower = &extrudable[l - 1];
            let lower2 = if l >= 2 { Some(&extrudable[l - 2]) } else { None };
            let lower_paths = nudl_geom::to_paths(lower);
            let painted;
            let islands: &ExPolygons = if raw[l].blocker.is_empty() && raw[l].enforced.is_empty() {
                &extrudable[l]
            } else {
                let mut curr = nudl_geom::to_paths(&extrudable[l]);
                if !raw[l].blocker.is_empty() {
                    curr = nudl_geom::difference(&curr, &raw[l].blocker);
                }
                curr.extend(raw[l].enforced.iter().cloned());
                painted = nudl_geom::union_ex(&curr);
                &painted
            };
            for island in islands {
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
                if !tree && !raw[l].blocker.is_empty() {
                    tail = nudl_geom::difference(&tail, &raw[l].blocker);
                }
                if tree {
                    tail = nudl_geom::offset(&tail, scaled(0.2) as f64, Join::Miter);
                }
                out[l].extend(tail);
            }
        }
    }
    out.into_par_iter().map(|p| if p.is_empty() { p } else { nudl_geom::union(&p) }).collect()
}

/// Bambu's second cantilever test: the farthest point of the piece's
/// contour lies more than 3 mm from where it meets `base` (the layer below,
/// grown).
fn reaches_far(piece: &ExPolygon, base: &Paths) -> bool {
    let boundary = nudl_geom::intersection(&piece.to_paths(), base);
    if boundary.is_empty() {
        return false;
    }
    let mut far = 0.0f64;
    for &pt in &piece.contour {
        let d = super::closest_on_rings(&boundary, pt).map_or(f64::MAX, |(_, d)| d);
        far = far.max(d);
    }
    far > scaled(3.0) as f64
}

/// Normal supports' enforced overhangs per layer (Bambu's `detect_contacts`
/// with enforcers): the layer's slices under an enforcer, minus the layer
/// below grown by 5% of the outer wall width. Empty when nothing is
/// enforced.
pub(crate) fn normal_enforced(outlines: &[ExPolygons], cfg: &PrintConfig, paint: &PaintLayers) -> Vec<Paths> {
    let enforcer_layers = paint.enforcer_layers().min(outlines.len());
    if enforcer_layers == 0 {
        return Vec::new();
    }
    let margin = 0.05 * scaled(cfg.outer_wall_line_width) as f64;
    let mut out: Vec<Paths> = (0..outlines.len())
        .into_par_iter()
        .map(|l| {
            let e = paint.enforcer(l);
            if l == 0 || l >= enforcer_layers || e.is_empty() {
                return Paths::new();
            }
            let under = nudl_geom::intersection(&nudl_geom::to_paths(&outlines[l]), &e.to_vec());
            if under.is_empty() {
                return under;
            }
            let lower = nudl_geom::offset(&nudl_geom::to_paths(&outlines[l - 1]), margin, Join::Square);
            nudl_geom::difference(&under, &lower)
        })
        .collect();
    if out.iter().all(Vec::is_empty) {
        out.clear();
    }
    out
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
    /// Some piece is a cantilever by Bambu's full test (only computed for
    /// `support_critical_regions_only`).
    critical_cantilever: bool,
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
