//! Bambu's own tree supports, `Support/TreeSupport.cpp` (styles
//! `tree_slim`, `tree_strong` and `tree_hybrid`; `tree_organic` and the
//! default tree are `TreeSupport3D.cpp`, see `super::tree`).
//!
//! The pipeline is Bambu's `TreeSupport::generate()` without a raft:
//! - [`overhangs`]: `detect_overhangs`, with the overhang types the hybrid
//!   style reads (big flat areas and thin plates get area supports);
//! - [`contact`]: `generate_contact_points` (corners, points along the
//!   contours every `tree_support_branch_distance`, a rotated grid inside;
//!   hybrid polygon nodes) and `plan_layer_heights` (with
//!   `independent_support_layer_height` the support has its own layers, up
//!   to the nozzle's maximum layer height, between the contact layers);
//! - [`drop`]: `drop_nodes` (each layer's nodes grouped per part, joined
//!   by a minimum spanning tree, merged and moved towards their neighbours
//!   and out of the avoidance) and `smooth_nodes`;
//! - [`draw`]: `draw_circles` (circles, or ellipses along the move, roofs,
//!   the first-layer brim, hole repair for hollow bases);
//! - [`paths`]: `generate_toolpaths` (`tree_supports_generate_paths` walls,
//!   rectilinear interfaces, the hybrid's support-base infill, the
//!   concentric first layer).
//!
//! The data structures mirror Bambu's: nodes live in an arena and point at
//! each other by index (`SupportNode*`), node lists keep Bambu's order
//! (sorted by position where Bambu sorts them). Where Bambu runs a loop in
//! parallel and its result depends on thread timing (the second pass of
//! `drop_nodes` reads neighbours' validity while other threads write it),
//! the port reads the state the pass started with.
//!
//! Not ported, or different:
//! - honeycomb prints as the support base; `fill::substitutions` tells (the
//!   lightning base is Bambu's lightning generator, `fill::lightning`);
//! - `FillSupportBase`'s `connect_base_support` (which arches link the base
//!   lines) is FillRectilinear's zig-zag here;
//! - support ironing, rafts, and `remove_bridges_from_contacts` (only with
//!   `max_bridge_length > 0`; the A1 profiles have 0);
//! - Bambu's hole repair moves a hole by an unset direction when the lower
//!   area's boundary never enters it (the hole lands ~2 m away and never
//!   prints); such holes are not added here.

mod contact;
mod data;
mod draw;
mod drop;
mod geo;
pub(crate) use geo::polygons_simplify;
mod mst;
mod overhangs;
mod paths;

use nudl_geom::{ExPolygon, ExPolygons, Point};
use nudl_profile::PrintConfig;
use rayon::prelude::*;

use super::paint::PaintLayers;
use crate::fill::FillGroup;
use geo::BBox;

/// `TreeSupport`'s styles (after Bambu's style resolution).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TreeStyle {
    Slim,
    Strong,
    Hybrid,
}

/// `support_base_pattern` resolved to the filler the base uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BaseFill {
    Rectilinear,
    SupportBase,
    Lightning,
}

/// `MIN_BRANCH_RADIUS`, mm.
const MIN_BRANCH_RADIUS: f64 = 0.4;
/// `MAX_BRANCH_RADIUS`, mm.
const MAX_BRANCH_RADIUS: f64 = 10.0;
/// `DO_NOT_MOVER_UNDER_MM`.
const DO_NOT_MOVE_UNDER_MM: f64 = 2.0;

/// What the generator needs from the configuration (`TreeSupport`'s
/// members and `SupportParameters`).
struct Params<'a> {
    cfg: &'a PrintConfig,
    style: TreeStyle,
    auto: bool,
    is_strong: bool,
    /// `base_radius`, mm.
    base_radius: f64,
    diameter_angle_scale_factor: f64,
    with_infill: bool,
    base_fill: BaseFill,
    /// `top_z_distance`, mm (at least the minimum layer height).
    top_z_distance: f64,
    soluble_interface: bool,
    num_top_interface_layers: usize,
    /// `support_extrusion_width`, mm.
    support_width: f64,
    /// `m_slicing_params.min_layer_height`, mm.
    min_layer_height: f64,
    /// `max_suport_layer_height`, mm.
    max_support_layer_height: f64,
    independent_layer_height: bool,
    /// `tree_branch_diameter_double_wall_area_scaled`.
    double_wall_area: f64,
}

impl<'a> Params<'a> {
    fn new(cfg: &'a PrintConfig, style: TreeStyle) -> Self {
        let s = &cfg.support;
        let soluble_interface = s.top_z_distance == 0.0;
        let mut pattern = s.base_pattern.as_str();
        if pattern == "default" {
            pattern = if style == TreeStyle::Hybrid { "rectilinear" } else { "hollow" };
        }
        let with_infill = pattern != "hollow";
        let sp = support_spacing(s.line_width, cfg.layer_height);
        let support_density = (sp / (s.base_pattern_spacing + sp)).min(1.0);
        let with_sheath = s.tree_wall_count > 0;
        // Honeycomb is not ported: it prints as the support base
        // (`fill::substitutions` says so).
        let base_fill = match pattern {
            "lightning" => BaseFill::Lightning,
            _ if support_density > 0.95 || with_sheath => BaseFill::Rectilinear,
            _ => BaseFill::SupportBase,
        };
        let min_layer_height = cfg.min_layer_height.max(0.07).min(cfg.layer_height);
        let max_support_layer_height = cfg.max_layer_height.max(cfg.layer_height);
        let mut top_z = s.top_z_distance;
        if top_z > geo::EPSILON {
            top_z = top_z.max(min_layer_height);
        }
        // PLA's `impact_strength_z` (the bundled filament's) decides where
        // branches get a second wall.
        let double_wall_area = if s.tree_wall_count == -1 {
            let d = geo::scale(s.impact_strength_z);
            0.25 * d * d * std::f64::consts::PI
        } else if s.tree_wall_count > 1 {
            0.1
        } else {
            f64::MAX
        };
        Self {
            cfg,
            style,
            auto: s.kind.ends_with("(auto)"),
            is_strong: style == TreeStyle::Strong,
            base_radius: MIN_BRANCH_RADIUS.max(s.tree_branch_diameter / 2.0),
            diameter_angle_scale_factor: s.tree_branch_diameter_angle.to_radians().clamp(0.0, std::f64::consts::FRAC_PI_2 - geo::EPSILON),
            with_infill,
            base_fill,
            top_z_distance: top_z,
            soluble_interface,
            num_top_interface_layers: s.interface_top_layers as usize,
            support_width: s.line_width,
            min_layer_height,
            max_support_layer_height,
            independent_layer_height: s.independent_layer_height,
            double_wall_area,
        }
    }

    /// `calc_branch_radius(base_radius, mm_to_top, factor)`.
    fn calc_radius(&self, mm_to_top: f64) -> f64 {
        let tip_height = self.base_radius;
        let mut r = if mm_to_top > tip_height { self.base_radius + (mm_to_top - tip_height) * self.diameter_angle_scale_factor } else { mm_to_top };
        r = r.clamp(MIN_BRANCH_RADIUS, MAX_BRANCH_RADIUS);
        if self.cfg.support.interface_top_layers > 0 {
            r = r.max(self.base_radius);
        }
        r
    }
}

/// Slic3r's spacing of a line `w` wide and `h` high.
fn support_spacing(w: f64, h: f64) -> f64 {
    w - h * (1.0 - std::f64::consts::FRAC_PI_4)
}

/// The object as `TreeSupport` sees it.
struct Obj<'a> {
    slices: &'a [ExPolygons],
    /// `lslices_extrudable`: what is at least a line wide.
    extrudable: Vec<ExPolygons>,
    print_z: Vec<f64>,
    height: Vec<f64>,
    /// `m_object->bounding_box()`.
    bbox: BBox,
    /// External bridges per layer, with their direction in degrees
    /// (`stBottomBridge` fill surfaces and `bridge_angle`).
    bridges: Vec<Vec<(ExPolygons, f64)>>,
    /// The bed's outline, mm, in the object's coordinates.
    bed: Vec<(f64, f64)>,
}

impl Obj<'_> {
    fn bottom_z(&self, l: usize) -> f64 {
        self.print_z[l] - self.height[l]
    }

    /// `get_layer_at_bottomz`.
    fn layer_at_bottom_z(&self, z: f64, eps: f64) -> Option<usize> {
        (0..self.print_z.len()).find(|&l| (self.bottom_z(l) - z).abs() < eps)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NodeType {
    Circle,
    Polygon,
}

/// `SupportNode`.
#[derive(Clone, Debug)]
struct Node {
    distance_to_top: i32,
    dist_mm_to_top: f64,
    position: Point,
    movement: Point,
    orig_pos: Point,
    radius: f64,
    max_move_dist: f64,
    ty: NodeType,
    is_corner: bool,
    is_processed: bool,
    need_extra_wall: bool,
    is_sharp_tail: bool,
    valid: bool,
    fading: bool,
    overhang_degree: f64,
    overhang: ExPolygon,
    origin_area: f64,
    target_radius: f64,
    skin_direction: Point,
    support_roof_layers_below: i32,
    obj_layer_nr: i32,
    to_buildplate: bool,
    parent: Option<u32>,
    parents: Vec<u32>,
    child: Option<u32>,
    /// `std::list` (`push_front` and appends).
    merged_neighbours: std::collections::VecDeque<u32>,
    print_z: f64,
    height: f64,
}

/// The node arena (`TreeSupportData::contact_nodes`) and the per-layer
/// node lists (`TreeSupport::contact_nodes`).
struct Nodes {
    all: Vec<Node>,
    layers: Vec<Vec<u32>>,
    /// `SupportNode::diameter_angle_scale_factor` (0 until `drop_nodes`).
    diameter_angle_scale_factor: f64,
}

impl Nodes {
    /// `create_node`.
    #[allow(clippy::too_many_arguments)]
    fn create(
        &mut self,
        position: Point,
        distance_to_top: i32,
        obj_layer_nr: i32,
        roof_below: i32,
        to_buildplate: bool,
        parent: Option<u32>,
        print_z: f64,
        height: f64,
        dist_mm_to_top: f64,
        radius: f64,
    ) -> u32 {
        let mut n = Node {
            distance_to_top,
            dist_mm_to_top,
            position,
            movement: Point::new(0, 0),
            orig_pos: position,
            radius,
            max_move_dist: 0.0,
            ty: NodeType::Circle,
            is_corner: false,
            is_processed: false,
            need_extra_wall: false,
            is_sharp_tail: false,
            valid: true,
            fading: false,
            overhang_degree: 0.0,
            overhang: ExPolygon::default(),
            origin_area: 0.0,
            target_radius: -1.0,
            skin_direction: Point::new(0, 0),
            support_roof_layers_below: roof_below,
            obj_layer_nr,
            to_buildplate,
            parent,
            parents: Vec::new(),
            child: None,
            merged_neighbours: Default::default(),
            print_z,
            height,
        };
        let id = self.all.len() as u32;
        if let Some(pi) = parent {
            let p = &self.all[pi as usize];
            n.parents.push(pi);
            n.ty = p.ty;
            n.overhang = p.overhang.clone();
            n.orig_pos = p.orig_pos;
            if n.dist_mm_to_top == 0.0 {
                n.dist_mm_to_top = p.dist_mm_to_top + p.height;
            }
            if n.radius == 0.0 && p.radius > 0.0 {
                n.radius = p.radius + (n.dist_mm_to_top - p.dist_mm_to_top) * self.diameter_angle_scale_factor;
            }
            n.is_sharp_tail = p.is_sharp_tail;
            n.skin_direction = p.skin_direction;
            n.movement = geo::sub(position, p.position);
            let neighbours: Vec<u32> = p.merged_neighbours.iter().copied().collect();
            n.parents.extend(neighbours.iter().copied());
            self.all[pi as usize].child = Some(id);
            for nb in neighbours {
                self.all[nb as usize].child = Some(id);
            }
        }
        self.all.push(n);
        id
    }

    fn get(&self, i: u32) -> &Node {
        &self.all[i as usize]
    }

    fn get_mut(&mut self, i: u32) -> &mut Node {
        &mut self.all[i as usize]
    }
}

/// `LayerHeightData`.
#[derive(Clone, Copy, Debug, Default)]
struct LayerHeight {
    print_z: f64,
    height: f64,
    obj_layer_nr: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AreaKind {
    Base,
    Roof,
    Floor,
    Roof1st,
}

/// `SupportLayer::AreaGroup`, pointing into its layer's area lists.
#[derive(Clone, Copy, Debug)]
struct AreaGroup {
    kind: AreaKind,
    index: usize,
    need_infill: bool,
    need_extra_wall: bool,
    need_cooling: bool,
    interface_id: usize,
}

/// One support layer (`SupportLayer` of a tree support).
#[derive(Clone, Debug, Default)]
struct TsLayer {
    print_z: f64,
    height: f64,
    obj_layer_nr: usize,
    base_areas: ExPolygons,
    roof_areas: ExPolygons,
    roof_1st_layer: ExPolygons,
    floor_areas: ExPolygons,
    roof_gap_areas: ExPolygons,
    area_groups: Vec<AreaGroup>,
    /// `support_islands` (Bambu only fills them on the brim and skirt
    /// layers).
    islands: ExPolygons,
}

impl TsLayer {
    fn area(&self, g: &AreaGroup) -> &ExPolygon {
        match g.kind {
            AreaKind::Base => &self.base_areas[g.index],
            AreaKind::Roof => &self.roof_areas[g.index],
            AreaKind::Floor => &self.floor_areas[g.index],
            AreaKind::Roof1st => &self.roof_1st_layer[g.index],
        }
    }
}

/// A support layer ready to print: its own height, and its extrusions in
/// Bambu's groups (`support_fills`), chained by the engine.
#[derive(Clone, Debug)]
pub(crate) struct PrintLayer {
    pub(crate) print_z: f64,
    pub(crate) height: f64,
    pub(crate) groups: Vec<FillGroup>,
    /// Per group: printed with the overhang fan (Bambu gives every support
    /// extrusion made so far on the layer overhang degree 10 when a base
    /// area holds a moving branch, `need_cooling`).
    pub(crate) cooling: Vec<bool>,
    /// What the support covers (for the retraction rule and the first
    /// layer's footprint).
    pub(crate) islands: ExPolygons,
}

fn shift_path(p: &nudl_geom::Path, d: Point) -> nudl_geom::Path {
    p.iter().map(|q| geo::add(*q, d)).collect()
}

fn shift_ex(es: &[ExPolygon], d: Point) -> ExPolygons {
    es.iter().map(|e| ExPolygon { contour: shift_path(&e.contour, d), holes: e.holes.iter().map(|h| shift_path(h, d)).collect() }).collect()
}

fn shift_paint(p: &PaintLayers, d: Point) -> PaintLayers {
    let layers = |v: &[nudl_geom::Paths]| -> Vec<nudl_geom::Paths> { v.iter().map(|l| l.iter().map(|r| shift_path(r, d)).collect()).collect() };
    PaintLayers {
        enforcers: layers(&p.enforcers),
        blockers: layers(&p.blockers),
        vertical_enforcers: p.vertical_enforcers.iter().map(|&(k, q)| (k, geo::add(q, d))).collect(),
        vertical_normals: p.vertical_normals.clone(),
    }
}

/// Bambu's `TreeSupport::generate()` for slim, strong and hybrid trees.
/// `slices` are the object's layers, `layers` their heights, `bbox` the
/// object's XY bounds (min, max) and `bridges` each layer's external
/// bridges with their angle (degrees).
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate(
    slices: &[ExPolygons],
    collide: &[ExPolygons],
    layers: &[super::Layer],
    bbox: (Point, Point),
    bridges: Vec<Vec<(ExPolygons, f64)>>,
    paint: &PaintLayers,
    cfg: &PrintConfig,
    style: TreeStyle,
) -> Vec<PrintLayer> {
    let debug = std::env::var_os("NUDL_SUPPORT_DEBUG").is_some();
    let t0 = std::time::Instant::now();
    let p = Params::new(cfg, style);
    // Bambu works in the object's coordinates, its bounding box centred on
    // (0, 0); its integer rounding (and `smooth_filter`'s rescaling) depend
    // on them, so the generator runs there.
    let c = Point::new((bbox.0.x + bbox.1.x) / 2, (bbox.0.y + bbox.1.y) / 2);
    let back = Point::new(-c.x, -c.y);
    let same = std::ptr::eq(slices, collide);
    let slices: Vec<ExPolygons> = slices.par_iter().map(|s| shift_ex(s, back)).collect();
    // What the branches avoid: the part, and on a plate sliced in groups
    // the other groups' objects.
    let collide: Option<Vec<ExPolygons>> = (!same).then(|| collide.par_iter().map(|s| shift_ex(s, back)).collect());
    let bridges: Vec<Vec<(ExPolygons, f64)>> = bridges.into_iter().map(|l| l.into_iter().map(|(a, d)| (shift_ex(&a, back), d)).collect()).collect();
    let paint = shift_paint(paint, back);
    let (cx, cy) = (nudl_geom::unscaled(c.x), nudl_geom::unscaled(c.y));
    let bed: Vec<(f64, f64)> = cfg.bed_shape.iter().map(|&(x, y)| (x - cx, y - cy)).collect();
    let w = geo::scale(cfg.line_width);
    let extrudable: Vec<ExPolygons> = slices
        .par_iter()
        .map(|s| {
            let opened = geo::offset2_ex(s, -w / 2.0, w);
            geo::intersection_ex(s, &opened)
        })
        .collect();
    let obj = Obj {
        slices: &slices,
        extrudable,
        print_z: layers.iter().map(|l| l.print_z).collect(),
        height: layers.iter().map(|l| l.height).collect(),
        bbox: BBox { min: geo::sub(bbox.0, c), max: geo::sub(bbox.1, c), defined: true },
        bridges,
        bed,
    };
    let paint = &paint;
    let ts = data::TsData::new(collide.as_deref().unwrap_or(&slices), &obj.height, &obj.bed, cfg.support.object_xy_distance, cfg.support.tree_branch_angle);
    let detected = overhangs::detect(&obj, &p, paint, &ts.outlines_below);
    let t_detect = t0.elapsed();
    if detected.layers.iter().all(Vec::is_empty) && paint.vertical_enforcers.is_empty() {
        return Vec::new();
    }
    let mut nodes = Nodes { all: Vec::new(), layers: Vec::new(), diameter_angle_scale_factor: 0.0 };
    let avg = contact::generate_contact_points(&obj, &p, &ts, &detected, paint, &mut nodes);
    if nodes.layers.iter().all(Vec::is_empty) {
        return Vec::new();
    }
    let heights = contact::plan_layer_heights(&obj, &p, &mut nodes);
    let t_contact = t0.elapsed();
    drop::drop_nodes(&p, &ts, &heights, &mut nodes);
    let t_drop = t0.elapsed();
    drop::smooth_nodes(&p, &mut nodes);
    let mut ts_layers = draw::draw_circles(&obj, &p, &ts, &heights, &nodes, avg);
    let t_draw = t0.elapsed();
    let lightning = (p.base_fill == BaseFill::Lightning)
        .then(|| paths::lightning_base(&p, &ts_layers, nodes.layers.len(), |l| !nodes.layers[l].is_empty()));
    let mut out = paths::generate_toolpaths(&obj, &p, &mut ts_layers, lightning.as_ref());
    out.par_iter_mut().for_each(|l| {
        for g in &mut l.groups {
            for path in &mut g.paths {
                for q in &mut path.points {
                    *q = geo::add(*q, c);
                }
            }
        }
        l.islands = shift_ex(&l.islands, c);
    });
    if debug {
        eprintln!(
            "tree support ({style:?}): detect {:?}, contact+plan {:?}, drop {:?}, draw {:?}, toolpaths {:?}, {} nodes, {} layers",
            t_detect,
            t_contact - t_detect,
            t_drop - t_contact,
            t_draw - t_drop,
            t0.elapsed() - t_draw,
            nodes.all.len(),
            out.len()
        );
    }
    out
}
