//! Supports, after Bambu Studio's (`Support/TreeSupport.cpp`,
//! `TreeSupport3D.cpp`, `TreeModelVolumes.cpp`, `SupportCommon.cpp`).
//!
//! The A1 profiles ask for `tree(auto)` with style `default`, which Bambu
//! resolves to its organic tree support (Thomas Rahm's tree supports, by way
//! of PrusaSlicer): overhangs are found per layer, tips are sampled under
//! them (under 2 interface layers), and influence areas are propagated down
//! layer by layer, merged where they meet, kept out of the part's collision
//! and avoidance areas, and finally turned into round branches. The branches
//! print as one wall each, the first layer as a dense pad, the interface as
//! dense lines.
//!
//! `normal(auto)` supports use the same overhangs, projected straight down
//! to the bed or the part, filled with Bambu's grid (`SupportMaterial.cpp`
//! in its plainest form).
//!
//! `support_style` is resolved as Bambu does ([`generator`]): the styles
//! `tree_slim`, `tree_strong` and `tree_hybrid` (and `default` with variable
//! layer heights or a soluble interface) are `TreeSupport.cpp`'s own trees,
//! ported in [`hybrid`]; they print on support layers of their own height
//! ([`generate_tree_layers`]), merged with the object's layers by `print_z`.
//!
//! What is simpler than Bambu here, and may make the result differ a little:
//! the hole-free ("safe") avoidance is the fast one, moves are not limited by
//! wall restrictions, branches resting on the part end where they first can
//! (Bambu's "gracious" search is not ported), and branches are drawn as tube
//! slices per layer instead of slicing a branch mesh.
//!
//! Painted supports (a 3MF's `paint_supports`, `nudl-paint`) are sliced to
//! per-layer enforcer and blocker areas in [`paint`] ([`PaintLayers`], what
//! every generator reads) and applied with Bambu's rules in `overhangs`:
//! `(auto)` adds enforced areas and removes blocked ones, `(manual)` supports
//! only what is enforced. Supports need `enable_support` (Bambu warns that
//! enforcers do nothing otherwise; callers tell the user).

mod hybrid;
mod normal;
mod overhangs;
pub(crate) mod paint;
mod paths;
mod tree;
mod volumes;

pub(crate) use hybrid::{PrintLayer, TreeStyle};
pub(crate) use paint::PaintLayers;

use nudl_geom::{ExPolygons, Join, Paths, Point, scaled};
use nudl_profile::PrintConfig;

use crate::toolpath::ExtrusionPath;

pub(crate) use paths::toolpaths;

/// What the support prints on one layer (the object's layers; supports
/// share them).
#[derive(Clone, Debug, Default)]
pub(crate) struct SupportLayer {
    /// The support's body.
    pub(crate) base: Paths,
    /// Dense layers right under the part (top contact and top interface).
    pub(crate) roof: Paths,
    /// Dense layers where a branch stands on the part.
    pub(crate) floor: Paths,
}

impl SupportLayer {
    pub(crate) fn is_empty(&self) -> bool {
        self.base.is_empty() && self.roof.is_empty() && self.floor.is_empty()
    }
    /// Everything this layer's support covers.
    pub(crate) fn islands(&self) -> ExPolygons {
        let mut all = self.base.clone();
        all.extend(self.roof.iter().cloned());
        all.extend(self.floor.iter().cloned());
        nudl_geom::union_ex(&all)
    }
}

/// The layer heights the support works with.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Layer {
    pub(crate) print_z: f64,
    pub(crate) height: f64,
}

/// Whether supports are generated: on (`enable_support`; for normal
/// supports also `enforce_support_layers`, as Bambu's `has_support()`), and
/// automatic, or manual with something to support (painted enforcers or
/// enforced first layers).
#[must_use]
pub(crate) fn enabled(cfg: &PrintConfig, paint: &PaintLayers) -> bool {
    let s = &cfg.support;
    let on = s.enable || (!is_tree(cfg) && s.enforce_layers > 0);
    on && (s.kind.ends_with("(auto)") || s.enforce_layers > 0 || paint.enforcer_layers() > 0 || !paint.vertical_enforcers.is_empty())
}

/// Whether the support style is a tree.
fn is_tree(cfg: &PrintConfig) -> bool {
    cfg.support.kind.starts_with("tree")
}

/// Which generator Bambu runs (`SupportParameters`' style resolution).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Generator {
    /// `TreeSupport3D.cpp` ([`tree`]).
    Organic,
    /// `TreeSupport.cpp`'s own trees ([`hybrid`]).
    Tree(TreeStyle),
    /// `SupportMaterial.cpp` ([`normal`]; grid and snug alike here).
    Normal,
}

/// Bambu's style resolution: grid/snug with a tree and tree styles with
/// normal supports fall back to `default`; `default` with a tree is the
/// organic tree, or the hybrid tree when the object has variable layer
/// heights (`adaptive_layer_height`, which the engine also sets for layer
/// ranges that change the heights) or a soluble interface (no top Z gap).
#[must_use]
pub(crate) fn generator(cfg: &PrintConfig) -> Generator {
    let tree = is_tree(cfg);
    let mut style = cfg.support.style.as_str();
    if ((style == "snug" || style == "grid") && tree) || (style.starts_with("tree_") && !tree) {
        style = "default";
    }
    if style == "default" {
        if !tree {
            return Generator::Normal;
        }
        let soluble_interface = cfg.support.top_z_distance == 0.0;
        style = if !cfg.adaptive_layer_height && !soluble_interface { "tree_organic" } else { "tree_hybrid" };
    }
    match style {
        "tree_slim" => Generator::Tree(TreeStyle::Slim),
        "tree_strong" => Generator::Tree(TreeStyle::Strong),
        "tree_hybrid" => Generator::Tree(TreeStyle::Hybrid),
        "tree_organic" => Generator::Organic,
        _ => Generator::Normal,
    }
}

/// The supports of Bambu's own trees (slim, strong, hybrid): layers with
/// their own heights and extrusions, to merge with the object's layers by
/// `print_z`. Empty for the other generators. `bbox` is the object's XY
/// bounds, `bridges` each layer's external bridges and their angle
/// (degrees).
#[must_use]
pub(crate) fn generate_tree_layers(
    outlines: &[ExPolygons],
    collide: &[ExPolygons],
    layers: &[Layer],
    bbox: (Point, Point),
    bridges: Vec<Vec<(ExPolygons, f64)>>,
    paint: &PaintLayers,
    cfg: &PrintConfig,
) -> Vec<PrintLayer> {
    let Generator::Tree(style) = generator(cfg) else { return Vec::new() };
    if !enabled(cfg, paint) || outlines.len() < 3 {
        return Vec::new();
    }
    hybrid::generate(outlines, collide, layers, bbox, bridges, paint, cfg, style)
}

/// Generates the support for every layer. `outlines` are the part's layers
/// (polygons with holes), `layers` their heights; `collide` is what the
/// support must keep away from on each layer: the part, and on a plate
/// sliced in groups the other groups' objects too (their overhangs are not
/// this support's). Empty when supports are off or nothing needs them.
#[must_use]
pub(crate) fn generate(outlines: &[ExPolygons], collide: &[ExPolygons], layers: &[Layer], paint: &PaintLayers, cfg: &PrintConfig) -> Vec<SupportLayer> {
    if !enabled(cfg, paint) || outlines.len() < 3 || matches!(generator(cfg), Generator::Tree(_)) {
        return Vec::new();
    }
    let mut overhangs = overhangs::detect(outlines, layers, cfg, is_tree(cfg), paint);
    let enforced = if is_tree(cfg) { Vec::new() } else { overhangs::normal_enforced(outlines, cfg, paint) };
    if is_tree(cfg) && !paint.vertical_enforcers.is_empty() {
        // Bambu's organic tree: a 0.5 mm circle at each painted vertical
        // face's centroid, on the first layer whose slicing plane is at or
        // above it.
        let n = overhangs.len();
        let mut touched = vec![false; n];
        for &(k, c) in &paint.vertical_enforcers {
            if k > 0 && k < n {
                overhangs[k].push(paint::circle(c, scaled(0.5) as f64));
                touched[k] = true;
            }
        }
        for (k, o) in overhangs.iter_mut().enumerate() {
            if touched[k] {
                *o = nudl_geom::union(o);
            }
        }
    }
    if overhangs.iter().all(Vec::is_empty) && enforced.iter().all(Vec::is_empty) {
        return Vec::new();
    }
    let out = if is_tree(cfg) {
        tree::generate(collide, layers, &overhangs, cfg)
    } else {
        normal::generate(collide, layers, &overhangs, &enforced, cfg)
    };
    if out.iter().all(SupportLayer::is_empty) {
        return Vec::new();
    }
    let mut out = out;
    if let (Some(first), Some(object0)) = (out.first_mut(), collide.first()) {
        expand_first_layer(first, object0, cfg);
    }
    out
}

/// Bambu's `generate_raft_base` without a raft: the support's first layer
/// grows by `raft_first_layer_expansion` (its default -1 means 2 mm; the A1
/// profiles keep the default, so it is not read from the config yet) so
/// the columns stand steadier, in at least 5 steps of at most a first-layer
/// line width, each kept `support_object_first_layer_gap` away from the
/// part's first layer; the interface there is taken out of the base.
fn expand_first_layer(first: &mut SupportLayer, object0: &ExPolygons, cfg: &PrintConfig) {
    if first.base.is_empty() {
        return;
    }
    let expansion = 2.0;
    let trimming = nudl_geom::offset(&nudl_geom::to_paths(object0), scaled(cfg.support.object_first_layer_gap) as f64, Join::Square);
    let mut base = std::mem::take(&mut first.base);
    // Bambu's `inflate_factor_fine` is EPSILON without a raft.
    let inflate = scaled(expansion) as f64 - 1.0;
    if inflate > 1.0 {
        let width = scaled(cfg.first_layer_line_width) as f64;
        let steps = ((inflate / width).ceil() as usize).max(5);
        let step = inflate / steps as f64;
        for _ in 0..steps {
            base = nudl_geom::difference(&nudl_geom::offset(&base, step, Join::Miter), &trimming);
        }
    } else {
        base = nudl_geom::difference(&base, &trimming);
    }
    let mut interface = first.roof.clone();
    interface.extend(first.floor.iter().cloned());
    if !interface.is_empty() {
        base = nudl_geom::difference(&base, &interface);
    }
    // Bambu's "hack" keeping every support layer on the bed.
    if cfg.bed_shape.len() >= 3 {
        let bed: Paths = vec![cfg.bed_shape.iter().map(|&(x, y)| nudl_geom::point_mm(x, y)).collect()];
        base = nudl_geom::intersection(&base, &bed);
    }
    first.base = base;
}

/// Total signed area of closed paths, square units.
fn area(paths: &Paths) -> f64 {
    paths.iter().map(nudl_geom::area).sum()
}

/// Areas below this are nothing (libslic3r's `tiny_area_threshold`, 1 µm²
/// in its units... here 0.001 mm squared).
fn tiny_area() -> f64 {
    let a = scaled(0.001) as f64;
    a * a
}

/// Even-odd point in polygons (rings as Clipper returns them).
fn inside(paths: &Paths, p: Point) -> bool {
    let mut c = false;
    for ring in paths {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        let mut j = n - 1;
        for i in 0..n {
            let (a, b) = (ring[i], ring[j]);
            if (a.y > p.y) != (b.y > p.y) {
                let x = a.x as f64 + (p.y - a.y) as f64 * (b.x - a.x) as f64 / (b.y - a.y) as f64;
                if (p.x as f64) < x {
                    c = !c;
                }
            }
            j = i;
        }
    }
    c
}

/// The closest point to `p` on the rings of `paths`, and its distance.
fn closest_on_rings(paths: &Paths, p: Point) -> Option<(Point, f64)> {
    let mut best: Option<(Point, f64)> = None;
    for ring in paths {
        let n = ring.len();
        for i in 0..n {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            let (ax, ay, bx, by) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64);
            let (dx, dy) = (bx - ax, by - ay);
            let l2 = dx * dx + dy * dy;
            let t = if l2 > 0.0 {
                (((p.x as f64 - ax) * dx + (p.y as f64 - ay) * dy) / l2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let q = Point::new((ax + t * dx).round() as i64, (ay + t * dy).round() as i64);
            let d = nudl_geom::dist(p, q);
            if best.is_none_or(|(_, bd)| d < bd) {
                best = Some((q, d));
            }
        }
    }
    best
}

/// `p` if it is inside `paths`, else the nearest point of their rings
/// (libslic3r's `move_inside_if_outside`).
fn move_inside_if_outside(paths: &Paths, p: Point) -> Point {
    if paths.is_empty() || inside(paths, p) {
        return p;
    }
    closest_on_rings(paths, p).map_or(p, |(q, _)| q)
}

/// The support's extrusions on one layer, for the engine.
#[must_use]
pub(crate) fn layer_paths(
    support: &[SupportLayer],
    index: usize,
    layer: Layer,
    cfg: &PrintConfig,
) -> Vec<ExtrusionPath> {
    support
        .get(index)
        .map_or_else(Vec::new, |s| toolpaths(s, index, layer, cfg, is_tree(cfg)))
}
