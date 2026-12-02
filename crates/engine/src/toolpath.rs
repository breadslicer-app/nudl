//! What the engine hands to the G-code writer: per layer, the extrusions in
//! the order they are printed.

use nudl_geom::{Path, Point};

/// What an extrusion is, which decides its speed, acceleration, fan and the
/// feature name in the G-code (`; FEATURE: ...`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    OuterWall,
    InnerWall,
    GapFill,
    SparseInfill,
    SolidInfill,
    TopSurface,
    BottomSurface,
    Bridge,
    Skirt,
    Brim,
    /// Narrow internal solid over sparse infill, filled concentric (Bambu's
    /// `erFloatingVerticalShell`).
    FloatingVerticalShell,
    /// The part of a wall that sticks out past the layer below by more
    /// than half the nozzle: printed like a bridge (Bambu's
    /// `erOverhangPerimeter`).
    OverhangWall,
    /// Support body (Bambu's `erSupportMaterial`).
    Support,
    /// Dense support under and over the part (`erSupportMaterialInterface`).
    SupportInterface,
    /// Between interface and body when they differ in filament
    /// (`erSupportTransition`).
    SupportTransition,
    /// A second, nearly dry pass over a top surface (Bambu's `erIroning`).
    Ironing,
}

impl Role {
    /// The feature name Bambu Studio writes after `; FEATURE: `, which its
    /// G-code viewer and the printer's progress reader recognise.
    #[must_use]
    pub fn bambu_feature(self) -> &'static str {
        match self {
            Role::OuterWall => "Outer wall",
            Role::InnerWall => "Inner wall",
            Role::GapFill => "Gap infill",
            Role::SparseInfill => "Sparse infill",
            Role::SolidInfill => "Internal solid infill",
            Role::TopSurface => "Top surface",
            Role::BottomSurface => "Bottom surface",
            Role::Bridge => "Bridge",
            Role::Skirt => "Skirt",
            Role::Brim => "Brim",
            Role::FloatingVerticalShell => "Floating vertical shell",
            Role::OverhangWall => "Overhang wall",
            Role::Support => "Support",
            Role::SupportInterface => "Support interface",
            Role::SupportTransition => "Support transition",
            Role::Ironing => "Ironing",
        }
    }

    /// Any of the support roles.
    #[must_use]
    pub fn is_support(self) -> bool {
        matches!(self, Role::Support | Role::SupportInterface | Role::SupportTransition)
    }
}

/// One continuous extrusion. Points are in integer units (see
/// [`nudl_geom::SCALE`]), in bed coordinates. A closed path returns to its
/// first point; the writer adds that last segment.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtrusionPath {
    pub role: Role,
    pub points: Path,
    pub closed: bool,
    /// Line width, mm.
    pub width: f64,
    /// Line height, mm (the layer height, or the first layer's). The
    /// extruded section is Slic3r's rectangle with semicircular sides,
    /// `height * (width - height * (1 - π/4))` ([`crate::mm3_per_mm`]); a
    /// bridge is a round thread, written as `width == height` (its diameter),
    /// which that formula turns into the circle's area. This is the flow
    /// height only: the nozzle prints at the layer's `print_z`.
    pub height: f64,
    /// Speed limit of this path, mm/s (0: none). Only the zonal infill's
    /// pre-roof lines set it; the engine moves it into
    /// [`LayerToolpaths::speed_caps`], which is what the writer reads.
    pub speed_cap: f64,
}

impl ExtrusionPath {
    /// Where the nozzle starts this path.
    #[must_use]
    pub fn first_point(&self) -> Point {
        self.points[0]
    }

    /// Where the nozzle ends this path.
    #[must_use]
    pub fn last_point(&self) -> Point {
        if self.closed {
            self.points[0]
        } else {
            self.points[self.points.len() - 1]
        }
    }

    /// Length, mm.
    #[must_use]
    pub fn length_mm(&self) -> f64 {
        nudl_geom::length(&self.points, self.closed) / nudl_geom::SCALE
    }
}

/// One printed layer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerToolpaths {
    /// 0-based.
    pub index: usize,
    /// Height of the top of this layer above the bed, mm (the Z the nozzle
    /// prints at).
    pub print_z: f64,
    /// Thickness of this layer, mm: on a plate whose objects have their own
    /// layer heights, how far it is above the layer before (what Bambu's
    /// `; LAYER_HEIGHT:` at the layer change says).
    pub height: f64,
    /// On such a plate, where each group of objects' part of the layer
    /// starts, how thick it prints and whose it is, in path order (Bambu
    /// writes `; LAYER_HEIGHT:` again where the height changes; the group
    /// tells `nudl check` which paths are which objects'). The skirt and
    /// brim in front belong to no part. Empty on a plate sliced as one.
    pub height_marks: Vec<PartMark>,
    /// Extrusions in print order. Consecutive paths of one island stay
    /// together so travel is short.
    pub paths: Vec<ExtrusionPath>,
    /// The layer's internal regions (closed rings, holes clockwise): the
    /// outline minus what is top or bottom, libslic3r's `stInternal` region
    /// slices. A travel that stays inside them without crossing a wall may
    /// skip its retraction (Bambu's `reduce_infill_retraction`). Empty on
    /// the first and last layer.
    pub internal_regions: nudl_geom::Paths,
    /// What of this layer overhangs the layer below (Bambu's `loverhangs`):
    /// travels starting over it lift in a spiral instead of a slope.
    pub overhang_regions: nudl_geom::Paths,
    /// Speed limits per path, mm/s, parallel to `paths` (0 or missing = no
    /// limit): the overhang speeds of walls over the edge of the layer below
    /// (Bambu's overhang degrees). Empty when no path is limited.
    pub speed_caps: Vec<f64>,
    /// Overhang degree of each wall path (0 to 5, Bambu's scale: how far
    /// it hangs past the layer below), parallel to `paths` like
    /// `speed_caps`; empty when none overhangs. Decides the overhang fan
    /// (`overhang_fan_threshold`).
    pub overhang_degrees: Vec<f64>,
    /// What the support covers on this layer (Bambu's `support_islands`): a
    /// travel to a support path that stays inside one of them needs no
    /// retraction.
    pub support_islands: nudl_geom::ExPolygons,
}

/// The comment (after `; `) that starts a group's part of a shared layer
/// in the G-code, followed by the group's number: `; nudl group: 2`.
/// `nudl check` reads it to tell the groups' paths apart.
pub const GROUP_MARK: &str = "nudl group: ";

/// Where a group's part of a shared layer starts (see
/// [`LayerToolpaths::height_marks`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PartMark {
    /// Its first path's index in the layer.
    pub first: usize,
    /// How thick it prints, mm.
    pub height: f64,
    /// Its group (the index of its `ObjectGroup`).
    pub group: usize,
}

/// The whole sliced plate.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlicedPrint {
    pub layers: Vec<LayerToolpaths>,
    /// Bounds of everything printed on the first layer, mm: `(min, max)`.
    /// The A1 start G-code levels the bed only over this area.
    pub first_layer_bounds: ((f64, f64), (f64, f64)),
    /// The area the A1 levels before printing, mm: `(min, max)`. Bambu's
    /// `first_layer_projection`: every object's bounding box and the first
    /// layer's convex hull (islands, support, brim, skirt). All zero when
    /// unknown; the writer then uses the print's bounds.
    pub leveling_bounds: ((f64, f64), (f64, f64)),
    /// Bounds of the whole print, mm: `((min x, min y, min z), (max ...))`.
    pub bounds: ((f64, f64, f64), (f64, f64, f64)),
    /// How long each stage took, for `nudl bench`.
    pub timings: Vec<(&'static str, std::time::Duration)>,
}
