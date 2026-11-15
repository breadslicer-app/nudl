//! Ironing: a second, nearly dry pass over the top surfaces with the hot
//! nozzle. A port of Bambu Studio's `Layer::make_ironing` (Fill/Fill.cpp):
//!
//! - `ironing_type` `top` irons every top surface, `topmost` only those of
//!   the last layer, `solid` also the bottom surfaces and the internal solid
//!   infill;
//! - the area is the top surface of the layer's slices (walls included),
//!   kept `ironing_inset` inside the outline (half a nozzle when 0);
//! - lines `ironing_spacing` apart at `ironing_direction` +
//!   `infill_direction`, linked up to 3 spacings;
//! - the flow is `ironing_flow` of a layer-height line, spread over the
//!   spacing: height `layer_height * flow * spacing / nozzle`.

use nudl_geom::{ExPolygons, Paths, scaled};
use nudl_profile::PrintConfig;

use crate::toolpath::{ExtrusionPath, Role};

/// What decides where to iron on one layer.
pub(crate) struct LayerIroning<'a> {
    pub(crate) last: bool,
    /// This layer's outline and the next one's.
    pub(crate) outline: &'a ExPolygons,
    pub(crate) upper: Option<&'a ExPolygons>,
    /// The layer's solid fill areas that Bambu irons with `solid`: bottom
    /// surfaces and internal solid infill.
    pub(crate) solid: Paths,
}

/// The ironing paths of one layer, or none.
pub(crate) fn make(l: &LayerIroning<'_>, cfg: &PrintConfig) -> Vec<ExtrusionPath> {
    let ir = &cfg.ironing;
    let kind = ir.kind.as_str();
    let wanted = match kind {
        "top" => cfg.top_shell_layers > 0,
        "topmost" => cfg.top_shell_layers > 0 && l.last,
        "solid" => true,
        _ => false,
    };
    if !wanted || l.outline.is_empty() || ir.spacing <= 0.0 {
        return Vec::new();
    }
    let nozzle = cfg.nozzle_diameter;
    // Top: what of this layer the next one does not cover, without slivers
    // (Bambu's detect_surfaces_type opens the difference by a tenth of the
    // outer wall).
    let mut top: Paths = match l.upper {
        Some(up) if !l.last => {
            let diff = nudl_geom::difference_ex(&nudl_geom::to_paths(l.outline), &nudl_geom::to_paths(up));
            let open = scaled(cfg.outer_wall_line_width / 10.0) as f64;
            nudl_geom::to_paths(&nudl_geom::offset2_ex(&diff, -open, open, nudl_geom::Join::Miter))
        }
        _ => nudl_geom::to_paths(l.outline),
    };
    if kind == "solid" {
        top.extend(l.solid.iter().cloned());
        top = nudl_geom::to_paths(&nudl_geom::union_ex(&top));
    }
    if top.is_empty() {
        return Vec::new();
    }
    let inset = if ir.inset == 0.0 { 0.5 * nozzle } else { ir.inset };
    let inner = nudl_geom::offset_ex(l.outline, -(scaled(inset) as f64), nudl_geom::Join::Miter);
    let area = nudl_geom::intersection_ex(&top, &nudl_geom::to_paths(&inner));
    if area.is_empty() {
        return Vec::new();
    }
    let angle = ir.angle_deg;
    let spacing = scaled(ir.spacing) as f64;
    let lines = crate::infill::rectilinear(&area, angle, spacing, 3.0 * spacing);
    // Flow: Bambu's height and its rounded-rectangle width from the spacing.
    let height = cfg.layer_height * ir.flow / 100.0 * ir.spacing / nozzle;
    let width = nozzle + height * (1.0 - std::f64::consts::FRAC_PI_4);
    lines
        .into_iter()
        .filter(|p| p.len() >= 2)
        .map(|points| ExtrusionPath { role: Role::Ironing, points, closed: false, width, height })
        .collect()
}
