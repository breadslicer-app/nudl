//! Surface classification: which part of each layer's infill region is a top
//! surface, a bottom surface, internal solid or sparse.
//!
//! Same idea as libslic3r's `detect_surfaces_type` plus
//! `discover_horizontal_shells`, done in one pass per layer from the layer
//! outlines: a point is
//! - **bottom** when the layer below does not cover it (layer 0 is all bottom);
//! - **top** when the layer above does not cover it;
//! - **internal solid** when any of the next `top shell` layers above, or of
//!   the `bottom shell` layers below, does not cover it;
//! - **sparse** otherwise.
//!
//! Then, as libslic3r's `process_external_surfaces` does, the bottom (bridge)
//! and top surfaces grow into the internal solid around them by the wall
//! thickness times √2, and into sparse by one wall spacing, so they anchor
//! into the walls and the shells instead of ending at the exact edge.
//!
//! Every layer reads only the immutable outlines of its neighbours, so layers
//! run in parallel.

use nudl_geom::{ExPolygons, Join, Paths, SCALE, scaled};
use nudl_profile::PrintConfig;
use rayon::prelude::*;

use crate::perimeters::{LayerWidths, spacing};

/// The infill region of one layer split by kind.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LayerSurfaces {
    pub(crate) top: Paths,
    pub(crate) bottom: Paths,
    pub(crate) solid: Paths,
    pub(crate) sparse: Paths,
}

fn shell_layers(layers: u32, thickness: f64, layer_height: f64) -> usize {
    if layers == 0 {
        return 0;
    }
    let by_thickness = if thickness > 0.0 && layer_height > 0.0 {
        (thickness / layer_height - 1e-6).ceil() as usize
    } else {
        0
    };
    (layers as usize).max(by_thickness)
}

/// Points of `layer` not covered by every one of `others` (all must exist,
/// or the whole layer is exposed).
fn exposed(layer: &Paths, others: &[&Paths], all_exist: bool) -> Paths {
    if !all_exist {
        return layer.clone();
    }
    let mut covered: Option<Paths> = None;
    for o in others {
        covered = Some(match covered {
            None => (*o).clone(),
            Some(c) => nudl_geom::intersection(&c, o),
        });
        if covered.as_ref().is_some_and(Vec::is_empty) {
            return layer.clone();
        }
    }
    match covered {
        Some(c) => nudl_geom::difference(layer, &c),
        None => Paths::new(),
    }
}

/// Classifies every layer. `outlines[i]` is layer i's outline and `fills[i]`
/// its infill region (inside the walls), both as non-zero paths.
pub(crate) fn classify(
    outlines: &[Paths],
    fills: &[Paths],
    heights: &[f64],
    cfg: &PrintConfig,
) -> Vec<LayerSurfaces> {
    let n = outlines.len();
    let n_top = shell_layers(cfg.top_shell_layers, cfg.top_shell_thickness, cfg.layer_height);
    let n_bottom = shell_layers(cfg.bottom_shell_layers, cfg.bottom_shell_thickness, cfg.layer_height);
    let density = cfg.sparse_infill_density;
    let min_sparse_area = cfg.minimum_sparse_infill_area * SCALE * SCALE;

    let layers: Vec<LayerSurfaces> = (0..n)
        .into_par_iter()
        .map(|i| {
            let fill = &fills[i];
            if fill.is_empty() {
                return LayerSurfaces::default();
            }
            let outline = &outlines[i];
            let empty = Paths::new();
            let above = if i + 1 < n { &outlines[i + 1] } else { &empty };
            let below = if i > 0 { &outlines[i - 1] } else { &empty };

            let bottom = nudl_geom::intersection(fill, &nudl_geom::difference(outline, below));
            let top_raw = nudl_geom::intersection(fill, &nudl_geom::difference(outline, above));
            let top = nudl_geom::difference(&top_raw, &bottom);

            let mut shell = Paths::new();
            if n_top > 1 {
                let ups: Vec<&Paths> = (i + 1..(i + 1 + n_top).min(n)).map(|j| &outlines[j]).collect();
                shell.extend(exposed(outline, &ups, i + n_top < n));
            }
            if n_bottom > 1 {
                let downs: Vec<&Paths> = (i.saturating_sub(n_bottom)..i).rev().map(|j| &outlines[j]).collect();
                shell.extend(exposed(outline, &downs, i >= n_bottom));
            }
            let mut taken = bottom.clone();
            taken.extend(top.iter().cloned());
            let mut solid = if shell.is_empty() {
                Paths::new()
            } else {
                nudl_geom::difference(&nudl_geom::intersection(fill, &shell), &taken)
            };
            taken.extend(solid.iter().cloned());
            let rest: ExPolygons = nudl_geom::difference_ex(fill, &taken);

            let mut sparse = Paths::new();
            for piece in rest {
                if density >= 0.9999 || piece.area() < min_sparse_area {
                    solid.extend(piece.to_paths());
                } else if density > 0.0 {
                    sparse.extend(piece.to_paths());
                }
            }
            let mut out = LayerSurfaces {
                top,
                bottom,
                solid,
                sparse,
            };
            expand_external(&mut out, &LayerWidths::for_layer(cfg, i == 0), heights[i], cfg);
            out
        })
        .collect();
    bridge_over_infill(layers, heights, cfg)
}

/// libslic3r's `bridge_over_infill`: internal solid laid straight over the
/// sparse infill of the layer below has nothing solid under it, so it is
/// printed as a bridge (round threads, bridge speed and fan) over the sparse
/// lines. Strips too narrow for a few threads stay solid.
fn bridge_over_infill(mut layers: Vec<LayerSurfaces>, heights: &[f64], cfg: &PrintConfig) -> Vec<LayerSurfaces> {
    let bridges: Vec<Paths> = (0..layers.len())
        .into_par_iter()
        .map(|i| {
            if i == 0 || layers[i].solid.is_empty() || layers[i - 1].sparse.is_empty() {
                return Paths::new();
            }
            let over = nudl_geom::intersection(&layers[i].solid, &layers[i - 1].sparse);
            if over.is_empty() {
                return over;
            }
            let r = scaled(spacing(cfg.solid_infill_line_width, heights[i])) as f64;
            nudl_geom::offset(&nudl_geom::offset(&over, -r, Join::Square), r, Join::Square)
        })
        .collect();
    for (layer, b) in layers.iter_mut().zip(bridges) {
        if b.is_empty() {
            continue;
        }
        let b = nudl_geom::intersection(&b, &layer.solid);
        layer.solid = nudl_geom::difference(&layer.solid, &b);
        layer.bottom.extend(b);
        layer.bottom = nudl_geom::union(&layer.bottom);
    }
    layers
}

/// Grows the bottom and top surfaces into the solid and sparse regions next
/// to them (libslic3r: `expansion_top`, `expansion_min`).
fn expand_external(s: &mut LayerSurfaces, w: &LayerWidths, height: f64, cfg: &PrintConfig) {
    if cfg.wall_loops == 0 || (s.top.is_empty() && s.bottom.is_empty()) {
        return;
    }
    let inner_spacing = spacing(w.inner, height);
    let shell_width = 0.5 * w.outer + spacing(w.outer, height) + inner_spacing * f64::from(cfg.wall_loops - 1);
    let into_solid = scaled(shell_width * std::f64::consts::SQRT_2) as f64;
    let into_sparse = scaled(inner_spacing) as f64;
    for surface in [&mut s.bottom, &mut s.top] {
        if surface.is_empty() {
            continue;
        }
        let mut grown = surface.clone();
        if !s.solid.is_empty() {
            let take = nudl_geom::intersection(&nudl_geom::offset(surface, into_solid, Join::Square), &s.solid);
            if !take.is_empty() {
                s.solid = nudl_geom::difference(&s.solid, &take);
                grown.extend(take);
            }
        }
        if !s.sparse.is_empty() {
            let take = nudl_geom::intersection(&nudl_geom::offset(surface, into_sparse, Join::Square), &s.sparse);
            if !take.is_empty() {
                s.sparse = nudl_geom::difference(&s.sparse, &take);
                grown.extend(take);
            }
        }
        *surface = nudl_geom::union(&grown);
    }
}
