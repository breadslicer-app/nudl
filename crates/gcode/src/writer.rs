//! The G-code writer: turns per-layer toolpaths into Bambu-style G-code.
//!
//! Each layer is first built as a list of [`Op`]s (moves with their speeds and
//! accelerations, comments and commands), then timed with the motion planner,
//! slowed down if it is shorter than the filament's minimum layer time, given
//! its fan speed, and only then written out as text. This is Bambu's
//! "cooling buffer" in one pass per layer.
//!
//! The file follows Bambu Studio's layout (header block, config block,
//! executable block with the machine start G-code, per-layer markers that the
//! printer and Bambu's viewer read, machine end G-code), and the progress
//! lines `M73 P<percent> R<minutes>` are inserted afterwards from the time
//! estimate, as Bambu's G-code processor does.

use std::fmt::Write as _;

use rayon::prelude::*;

use nudl_bambu::template::{Template, TemplateError, Vars, format_g};
use nudl_bambu::vars::{PlateInfo, set_layer, start_vars};
use nudl_engine::{ExtrusionPath, Role, SlicedPrint};
use nudl_geom::{Paths, Point};
use nudl_profile::{PrintConfig, RawConfig};

use crate::arc;
use crate::flavor::{Flavor, Machine, sets_temperature};

mod multi_state;
use multi_state::{MultiState, add_e};
use crate::num::{push_comment_num, push_fixed, push_nm};
use crate::planner::{AxisLimits, Block, Limits, plan_blocks};
use crate::travel::{
    LayerIndex, Lift, Rules, SLOPE_DEG, ZHopType, is_wall, over_overhang, spiral_offset,
};

/// Options of the writer that are not print settings.
#[derive(Clone, Debug, PartialEq)]
pub struct WriterOptions {
    /// Insert the timelapse G-code at the end of every layer.
    pub timelapse: bool,
    /// How far above the print the head rises at the end, mm, in place of
    /// the machine end G-code's own lift (the A1's: 100 mm, at 10 mm/s,
    /// before parking). `None` keeps the profile's G-code as it is.
    pub end_lift: Option<f64>,
    /// The plate's objects, named, for Klipper's object labels
    /// (`EXCLUDE_OBJECT_*`, with the profile's `exclude_object`). Only a
    /// plate of one object is labelled: the toolpaths do not say which
    /// object each path is of.
    pub objects: Vec<ObjectLabel>,
    /// The settings nudl did not apply (`nudl_engine::not_applied`): the
    /// header names each one after `HEADER_BLOCK_END`, which `nudl check`
    /// reads back. Empty: the header is as Bambu's.
    pub not_applied: Vec<nudl_profile::Substitution>,
    /// The plate's G-code by layer (pauses, custom G-code; issue #48),
    /// written at the start of its layer ([`crate::custom`]); its filament
    /// changes are the caller's (`multi::split_by_height`).
    pub custom_gcodes: nudl_model::custom_gcode::Info,
    /// The print's mode for them ([`nudl_model::custom_gcode::Mode::of_print`]).
    pub custom_mode: nudl_model::custom_gcode::Mode,
}

/// An object of the plate as Klipper's `EXCLUDE_OBJECT_DEFINE` names it.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectLabel {
    /// Its name (the model file's, or the 3MF object's).
    pub name: String,
    /// Its footprint (the XY convex hull of its mesh), bed coordinates, mm.
    pub hull: Vec<[f64; 2]>,
}

impl ObjectLabel {
    /// Bambu's `get_instance_name`: spaces become `_`, then its object and
    /// copy ids.
    fn klipper_name(&self) -> String {
        format!("{}_id_0_copy_0", self.name.replace(' ', "_"))
    }

    /// `EXCLUDE_OBJECT_DEFINE NAME=.. CENTER=x,y POLYGON=[[x,y],...]` (Bambu's
    /// `set_object_info`: the hull's bounding box centre, the hull closed).
    fn define(&self) -> String {
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for p in &self.hull {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let g = |v: f64| {
            let mut s = String::new();
            format_g(v, &mut s);
            s
        };
        let mut out = format!(
            "EXCLUDE_OBJECT_DEFINE NAME={} CENTER={},{} POLYGON=[",
            self.klipper_name(),
            g((lo[0] + hi[0]) / 2.0),
            g((lo[1] + hi[1]) / 2.0)
        );
        for p in self.hull.iter().chain(self.hull.first()) {
            out.push_str(&format!("[{},{}],", g(p[0]), g(p[1])));
        }
        out.pop();
        out.push_str("]\n");
        out
    }
}

impl Default for WriterOptions {
    fn default() -> Self {
        Self {
            timelapse: true,
            end_lift: None,
            objects: Vec::new(),
            not_applied: Vec::new(),
            custom_gcodes: nudl_model::custom_gcode::Info::default(),
            custom_mode: nudl_model::custom_gcode::Mode::SingleExtruder,
        }
    }
}

/// The machine end G-code with its big lift above the print (`max_layer_z +
/// N` with N >= 50, as the A1's `+ 100.0` then `+98.0`) brought down to
/// `lift`, keeping the offsets between its moves; small offsets (the
/// `+ 0.4` before the wipe) stay. `None` when there is no such lift.
fn with_end_lift(src: &str, lift: f64) -> Option<String> {
    const KEY: &str = "max_layer_z";
    let top = src
        .match_indices(KEY)
        .filter_map(|(i, _)| end_offset(&src[i + KEY.len()..]).map(|(n, _)| n))
        .filter(|&n| n >= 50.0)
        .fold(f64::NAN, f64::max);
    if top.is_nan() {
        return None;
    }
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(i) = rest.find(KEY) {
        let after = &rest[i + KEY.len()..];
        out.push_str(&rest[..i + KEY.len()]);
        match end_offset(after) {
            Some((n, len)) if n >= 50.0 => {
                let v = (lift - (top - n)).max(0.0);
                out.push_str(&format!(" + {v}"));
                rest = &after[len..];
            }
            _ => rest = after,
        }
    }
    out.push_str(rest);
    Some(out)
}

/// `+ 100.0` (spaces optional) at the start of `s`: the number and the
/// length of the text it takes.
fn end_offset(s: &str) -> Option<(f64, usize)> {
    let t = s.trim_start();
    let t = t.strip_prefix('+')?.trim_start();
    let digits = t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len());
    let n = t[..digits].parse().ok()?;
    Some((n, s.len() - t.len() + digits))
}

/// Why the G-code could not be written.
#[derive(Debug)]
pub enum GcodeError {
    /// Nothing to print.
    Empty,
    /// A custom G-code template of the profile failed to parse or render.
    Template { which: &'static str, error: TemplateError },
}

impl std::fmt::Display for GcodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "nothing to print"),
            Self::Template { which, error } => write!(f, "{which}: {error}"),
        }
    }
}

impl std::error::Error for GcodeError {}

const ROLES: [Role; 16] = [
    Role::OuterWall,
    Role::InnerWall,
    Role::GapFill,
    Role::SparseInfill,
    Role::SolidInfill,
    Role::TopSurface,
    Role::BottomSurface,
    Role::Bridge,
    Role::Skirt,
    Role::Brim,
    Role::FloatingVerticalShell,
    Role::OverhangWall,
    Role::Support,
    Role::SupportInterface,
    Role::SupportTransition,
    Role::Ironing,
];

fn role_index(r: Role) -> usize {
    ROLES.iter().position(|&x| x == r).unwrap_or(0)
}

/// What the print will take.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrintStats {
    /// Everything, s: the model plus the start, end and timelapse G-code.
    pub total_time_s: f64,
    /// Printing the layers, s.
    pub model_time_s: f64,
    /// Start, end and timelapse G-code, s (moves and dwells only: heating
    /// waits are not estimated).
    pub custom_time_s: f64,
    pub travel_time_s: f64,
    /// Time per extrusion feature, s.
    pub feature_times_s: Vec<(Role, f64)>,
    /// Time of each layer, s.
    pub layer_times_s: Vec<f64>,
    pub filament_length_mm: f64,
    pub filament_volume_mm3: f64,
    pub filament_weight_g: f64,
    pub filament_cost: f64,
    pub layer_count: usize,
    pub max_z: f64,
    /// Lines of G-code.
    pub line_count: usize,
    /// Filament per slot, mm (one entry with a single filament): the part,
    /// the purges into the chute and the prime tower.
    pub filament_lengths_mm: Vec<f64>,
    /// Weight per slot, g.
    pub filament_weights_g: Vec<f64>,
    /// Filament changes.
    pub tool_changes: usize,
}

/// A multi-filament print: the filament runs of each layer and each slot's
/// own configuration (machine, process and that filament merged). The
/// `raw` given to the writer is the print's (all slots, as
/// [`nudl_profile::ProfileSet::merged_slots`] writes it).
#[derive(Clone, Copy, Debug)]
pub struct MultiFilament<'a> {
    pub plan: &'a crate::multi::ToolPlan,
    pub slots: &'a [RawConfig],
    /// The slots' flush matrix, mm³ (row = from).
    pub flush: &'a [f64],
}

/// The G-code text and its statistics.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GcodeOutput {
    pub gcode: Vec<u8>,
    pub stats: PrintStats,
}

#[derive(Clone, Debug, PartialEq)]
enum Op {
    /// Text, newline-terminated (rendered templates, fixed commands).
    Raw(String),
    Static(&'static str),
    Feature(Role),
    Width(f64),
    /// Extrusion speed for the next moves, mm/s (`G1 F...`).
    Speed(f64),
    /// `M204 S...` (as the flavor writes it).
    Accel(f64),
    /// Classic jerk (`M205 X.. Y..`, Klipper's square corner velocity).
    Jerk(f64),
    /// Part fan, 0..=255; set after the layer is timed.
    Fan(f64),
    /// The auxiliary fan (`M106 P2`), percent.
    AuxFan(i64),
    Move(Move),
    /// Time of the custom G-code just written, s.
    CustomTime(f64),
    /// From here on the filament of this slot prints.
    Tool(usize),
    /// The layer's fan again whatever was set last (Bambu's
    /// `;_FORCE_RESUME_FAN_SPEED` after a filament change's G-code, which
    /// turns the fans off).
    FanResume,
    /// Filament extruded by custom G-code just written (purge, tower), mm.
    ExtraE(f64),
}

#[derive(Clone, Debug, PartialEq)]
struct Move {
    xy: Option<Point>,
    z: Option<f64>,
    e: Option<f64>,
    /// Explicit feed, mm/s (travel, retract); `None` keeps the current one.
    f: Option<f64>,
    /// Displacement, mm.
    d: [f64; 3],
    role: Option<Role>,
    /// A spiral lift (`G17` + `G3 Z.. I.. J.. P1`) around this centre offset, mm.
    spiral: Option<(f64, f64)>,
    /// An extruding arc (`G2`/`G3`): centre offset from the start, mm, and
    /// whether it turns counter-clockwise (`G3`).
    arc: Option<(f64, f64, bool)>,
}

/// Settings resolved once.
struct Ctx<'a> {
    cfg: &'a PrintConfig,
    e_per_mm3: f64,
    travel_speed: f64,
    retract_len: f64,
    retract_speed: f64,
    deretract_speed: f64,
    z_hop: f64,
    rules: Rules,
    z_hop_type: ZHopType,
    /// Lift speed of a spiral, mm/s (`travel_speed_z`, else travel speed).
    lift_speed: f64,
    /// Printable area bounds `[min x, min y, max x, max y]`, mm.
    bed: [f64; 4],
    overhang_fan: f64,
    /// `enable_overhang_bridge_fan`.
    overhang_fan_on: bool,
    /// Walls whose overhang degree is above this get the overhang fan
    /// (from `overhang_fan_threshold`; negative: every outer wall too).
    overhang_fan_degree: f64,
    slow_down: bool,
    layer_change: Template,
    timelapse: Option<Template>,
    /// `enable_arc_fitting` (and not spiral vase): extrusions become arcs
    /// where they follow a circle.
    arc_fitting: bool,
    /// `resolution` in units: the fit and simplification tolerance.
    resolution: f64,
    /// `smooth_speed_discontinuity_area`'s coefficient (`smooth_coefficient`
    /// x `filament_velocity_adaptation_factor`), 0 when off.
    smooth_k: f64,
    /// What the estimate adds for leveling and filament changes.
    machine_times: MachineTimes,
    /// The printer: Bambu's or not, its firmware flavor.
    machine: Machine,
    /// The acceleration in force before any is written: `default_acceleration`,
    /// else (none set: the firmware's) the machine's limit, as Bambu times it.
    accel0: f64,
}

/// Builds the ops of one layer, tracking the nozzle.
struct LayerBuilder<'c, 'a, 'p> {
    ctx: &'c Ctx<'a>,
    ops: Vec<Op>,
    pos: Point,
    /// False after custom G-code moved the head somewhere we don't track.
    pos_known: bool,
    z: f64,
    /// Walls and internal regions of the layer, for the retraction rule.
    index: LayerIndex,
    /// Overhangs of the layers in the last 0.4 mm, for the lift type.
    overhangs: Vec<&'p Paths>,
    /// The layer's support islands: no retraction for a travel to a support
    /// path that stays inside one.
    support_islands: &'p [nudl_geom::ExPolygon],
    retracted: bool,
    /// What the next unretract restores when it is not the usual length
    /// (after a filament change without a tower: its toolchange length).
    unretract: Option<f64>,
    /// Points to wipe along after the last extrusion.
    wipe_path: Vec<Point>,
    /// How fast to wipe, mm/s: Bambu's role-based wipe speed is the speed
    /// of the extrusion just printed, before any cooling slowdown.
    wipe_speed: f64,
    feature: Option<Role>,
    width: f64,
    accel: f64,
    /// Jerk last written, 0 = none yet.
    jerk: f64,
    fan_idx: usize,
    /// The overhang fan is on for a bridge.
    bridge_fan: bool,
    /// Speed limit of the path being extruded (overhang degree), mm/s; 0 =
    /// none.
    speed_cap: f64,
    /// The overhang degree of the path being written (0 to 5).
    overhang_degree: f64,
}

impl Ctx<'_> {
    /// The speed `path` prints at, mm/s: its role's, under its speed cap
    /// (`0` = none) and the filament's volumetric limit.
    fn path_speed(&self, path: &ExtrusionPath, cap: f64, first: bool) -> f64 {
        let flow = mm3_per_mm(path.width, path.height);
        let mut v = self.speed(path.role, first);
        if cap > 0.0 {
            v = v.min(cap);
        }
        if self.cfg.max_volumetric_speed > 0.0 && flow > 0.0 {
            v = v.min(self.cfg.max_volumetric_speed / flow);
        }
        v
    }

    fn speed(&self, role: Role, first: bool) -> f64 {
        let c = self.cfg;
        if first {
            return match role {
                Role::OuterWall
                | Role::InnerWall
                | Role::OverhangWall
                | Role::GapFill
                | Role::Skirt
                | Role::Brim
                | Role::Support
                | Role::SupportInterface
                | Role::SupportTransition => c.first_layer.speed,
                _ => c.first_layer_infill_speed,
            };
        }
        match role {
            Role::OuterWall => c.outer_wall.speed,
            Role::InnerWall => c.inner_wall.speed,
            Role::GapFill => c.gap_infill.speed,
            Role::SparseInfill => c.sparse_infill.speed,
            Role::SolidInfill | Role::BottomSurface => c.solid_infill.speed,
            Role::TopSurface => c.top_surface.speed,
            Role::Bridge | Role::OverhangWall => c.bridge.speed,
            Role::FloatingVerticalShell => c.floating_vertical_shell.speed,
            Role::Ironing => c.ironing.speed,
            Role::Skirt | Role::Brim => c.first_layer.speed,
            Role::Support => c.support.speed,
            Role::SupportInterface => c.support.interface_speed,
            // Bambu prints the transition at the bridge speed.
            Role::SupportTransition => c.bridge.speed,
        }
    }

    fn accel(&self, role: Role, first: bool) -> f64 {
        let c = self.cfg;
        if first {
            return c.first_layer.accel;
        }
        match role {
            Role::OuterWall => c.outer_wall.accel,
            Role::InnerWall => c.inner_wall.accel,
            Role::GapFill => c.gap_infill.accel,
            Role::SparseInfill => c.sparse_infill.accel,
            Role::SolidInfill | Role::BottomSurface => c.solid_infill.accel,
            Role::TopSurface => c.top_surface.accel,
            Role::Bridge => c.bridge.accel,
            Role::OverhangWall => c.outer_wall.accel,
            Role::FloatingVerticalShell => c.floating_vertical_shell.accel,
            Role::Ironing => c.default_accel,
            Role::Skirt | Role::Brim => c.first_layer.accel,
            Role::Support | Role::SupportInterface | Role::SupportTransition => c.default_accel,
        }
    }
}

fn mm(p: Point) -> (f64, f64) {
    (nudl_geom::unscaled(p.x), nudl_geom::unscaled(p.y))
}

/// Slic3r's extruded volume per mm, mm³/mm.
#[must_use]
pub fn mm3_per_mm(width: f64, height: f64) -> f64 {
    height * (width - height * (1.0 - std::f64::consts::FRAC_PI_4))
}

impl LayerBuilder<'_, '_, '_> {
    fn push_move(&mut self, xy: Option<Point>, z: Option<f64>, e: Option<f64>, f: Option<f64>, role: Option<Role>) {
        let (dx, dy) = match xy {
            Some(p) => {
                let (a, b) = (mm(self.pos), mm(p));
                (b.0 - a.0, b.1 - a.1)
            }
            None => (0.0, 0.0),
        };
        let dz = z.map_or(0.0, |z| z - self.z);
        if let Some(p) = xy {
            self.pos = p;
        }
        if let Some(z) = z {
            self.z = z;
        }
        self.ops.push(Op::Move(Move {
            xy,
            z,
            e,
            f,
            d: [dx, dy, dz],
            role,
            spiral: None,
            arc: None,
        }));
    }

    /// A spiral lift to `z` around `pos + offset`: one full turn.
    fn push_spiral(&mut self, z: f64, offset: (f64, f64)) {
        let r = offset.0.hypot(offset.1);
        let dz = z - self.z;
        self.z = z;
        self.ops.push(Op::Move(Move {
            xy: None,
            z: Some(z),
            e: None,
            f: Some(self.ctx.lift_speed),
            // Timed as the helix: one circumference in XY.
            d: [2.0 * std::f64::consts::PI * r, 0.0, dz],
            role: None,
            spiral: Some(offset),
            arc: None,
        }));
    }

    /// Lifts by `z_hop` where the nozzle is (Bambu's eager lift at a layer
    /// change): a spiral when the position is known and the circle fits the
    /// bed, else straight up.
    fn eager_lift(&mut self, lift: Lift) {
        let c = self.ctx;
        if c.z_hop <= 0.0 || c.retract_len <= 0.0 || !c.machine.lift_at(self.z) {
            return;
        }
        let target = self.z + c.z_hop;
        if lift == Lift::Spiral && self.pos_known {
            let dirs = [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)];
            if let Some(off) = spiral_offset(mm(self.pos), c.z_hop, &dirs, c.bed) {
                self.set_accel(c.cfg.travel.accel);
                self.push_spiral(target, off);
                return;
            }
        }
        self.push_move(None, Some(target), None, Some(c.lift_speed), None);
    }

    fn set_accel(&mut self, a: f64) {
        // No `default_acceleration`: Bambu leaves the firmware's.
        if self.ctx.cfg.default_accel <= 0.0 {
            return;
        }
        // As Bambu writes it: rounded, clamped to the machine's limit.
        let a = self.ctx.machine.accel(a);
        if (a - self.accel).abs() > 1e-6 {
            self.accel = a;
            self.ops.push(Op::Accel(a));
        }
    }

    /// Bambu's `set_jerk_xy`: only a change is written.
    fn set_jerk(&mut self, j: Option<f64>) {
        if let Some(j) = j
            && j >= 0.01
            && (j - self.jerk).abs() > 1e-9
        {
            self.jerk = j;
            self.ops.push(Op::Jerk(j));
        }
    }

    /// Retracts, wiping along the last extrusion first when it can.
    fn retract(&mut self) {
        self.retract_by(self.ctx.retract_len, self.wipe_speed);
    }

    /// [`Self::retract`] by `len` mm, wiping at `wipe_speed` mm/s: Bambu's
    /// `GCode::retract` (a filament change's is its toolchange length at
    /// the tower's speed, `Wipe::wipe(toolchange)`).
    fn retract_by(&mut self, len: f64, wipe_speed: f64) {
        if self.retracted {
            return;
        }
        let c = self.ctx;
        if len <= 0.0 {
            self.retracted = true;
            return;
        }
        let mut left = len;
        if c.cfg.wipe && c.cfg.wipe_distance > 0.0 && self.wipe_path.len() > 1 {
            // Bambu retracts `retract_before_wipe` first, 95% of the rest
            // while wiping and what is left after.
            let before = c.machine.before_wipe * len;
            if before > 0.0 {
                self.push_move(None, None, Some(-before), Some(c.retract_speed), None);
                left -= before;
            }
            let wipe_e = 0.95 * (len - before);
            let path = std::mem::take(&mut self.wipe_path);
            let mut budget = c.cfg.wipe_distance;
            let mut moves = Vec::new();
            for w in path.windows(2) {
                let (a, b) = (mm(w[0]), mm(w[1]));
                let seg = (b.0 - a.0).hypot(b.1 - a.1);
                if seg < 1e-6 {
                    continue;
                }
                if seg >= budget {
                    let t = budget / seg;
                    let end = Point::new(
                        w[0].x + ((w[1].x - w[0].x) as f64 * t) as i64,
                        w[0].y + ((w[1].y - w[0].y) as f64 * t) as i64,
                    );
                    moves.push((end, budget));
                    budget = 0.0;
                    break;
                }
                moves.push((w[1], seg));
                budget -= seg;
            }
            let wiped = c.cfg.wipe_distance - budget;
            if wiped > 1e-3 {
                self.ops.push(Op::Static("; WIPE_START\n"));
                for (p, seg) in moves {
                    let e = -wipe_e * seg / wiped;
                    self.push_move(Some(p), None, Some(e), Some(wipe_speed), None);
                }
                self.ops.push(Op::Static("; WIPE_END\n"));
                left -= wipe_e;
            }
        }
        if left > 1e-9 {
            self.push_move(None, None, Some(-left), Some(c.retract_speed), None);
        }
        self.retracted = true;
        self.wipe_path.clear();
    }

    fn deretract(&mut self) {
        if self.retracted {
            let c = self.ctx;
            let len = self.unretract.take().unwrap_or(c.retract_len);
            if len > 0.0 {
                self.push_move(None, None, Some(len), Some(c.deretract_speed), None);
            }
            self.retracted = false;
        }
    }

    /// Moves to `to` at `z` on the way to print a `next` path, retracting
    /// and lifting the way Bambu Studio decides (see [`crate::travel`]).
    fn travel_to(&mut self, to: Point, z: f64, first_layer: bool, next: Role) {
        let c = self.ctx;
        let dist = nudl_geom::dist(self.pos, to) / nudl_geom::SCALE;
        let z_change = (z - self.z).abs() > 1e-6;
        if dist < 1e-4 && !z_change {
            return;
        }
        // Bambu (`GCode::travel_to`): a short travel into an outer or
        // overhang wall uses the gentle short-travel acceleration, against
        // VFA; never on the first layer.
        let short = !first_layer
            && c.cfg.travel_short_accel > 0.0
            && matches!(next, Role::OuterWall | Role::OverhangWall)
            && dist < c.rules.min_travel;
        let travel_accel = if first_layer {
            c.cfg.default_accel
        } else if short {
            c.cfg.travel_short_accel
        } else {
            c.cfg.travel.accel
        };
        if self.z > z + 1e-6 {
            // Still lifted from the layer change: travel at this height and
            // come down at the start of the extrusion.
            if dist >= c.rules.min_travel {
                self.retract();
            }
            self.set_accel(travel_accel);
            self.set_jerk(c.machine.travel_jerk(first_layer));
            if dist >= 1e-4 {
                self.push_move(Some(to), None, None, Some(c.travel_speed), None);
            }
            self.push_move(None, Some(z), None, Some(c.travel_speed), None);
            self.pos_known = true;
            return;
        }
        // Bambu: no retraction travelling inside a support island to support
        // (after its outer-wall rule, which `needs_retraction` applies first).
        let in_support = matches!(next, Role::Support | Role::SupportTransition)
            && !matches!(self.feature, Some(Role::OuterWall | Role::OverhangWall))
            && crate::travel::inside_one_island(self.support_islands, self.pos, to);
        let retract = z_change
            || (!in_support && c.rules.needs_retraction(&self.index, mm(self.pos), mm(to), self.feature, next));
        if !retract {
            self.set_accel(travel_accel);
            self.set_jerk(c.machine.travel_jerk(first_layer));
            self.push_move(Some(to), None, None, Some(c.travel_speed), None);
            self.pos_known = true;
            return;
        }
        self.retract();
        self.set_accel(travel_accel);
        self.set_jerk(c.machine.travel_jerk(first_layer));
        if c.z_hop > 0.0 && c.retract_len > 0.0 && c.machine.lift_at(self.z) {
            let lifted = z + c.z_hop;
            let reach = c.z_hop / SLOPE_DEG.to_radians().tan();
            let lift = c
                .z_hop_type
                .travel_lift(|| over_overhang(self.pos, to, reach, &self.overhangs));
            let (from, dest) = (mm(self.pos), mm(to));
            let dir = (dest.0 - from.0, dest.1 - from.1);
            match lift {
                Lift::Spiral if self.pos_known && dist > 0.0 => {
                    // Centre to the side of the travel, either side.
                    let dirs = [(-dir.1, dir.0), (dir.1, -dir.0)];
                    if let Some(off) = spiral_offset(from, lifted - self.z, &dirs, c.bed) {
                        self.push_spiral(lifted, off);
                    } else {
                        self.push_move(None, Some(lifted), None, Some(c.lift_speed), None);
                    }
                    self.push_move(Some(to), None, None, Some(c.travel_speed), None);
                }
                Lift::Normal => {
                    self.push_move(None, Some(lifted), None, Some(c.lift_speed), None);
                    self.push_move(Some(to), None, None, Some(c.travel_speed), None);
                }
                _ => {
                    // Slope: climb over the first `reach` mm, then fly level.
                    if self.pos_known && dist > reach {
                        let t = reach / dist;
                        let top = Point::new(
                            self.pos.x + ((to.x - self.pos.x) as f64 * t) as i64,
                            self.pos.y + ((to.y - self.pos.y) as f64 * t) as i64,
                        );
                        self.push_move(Some(top), Some(lifted), None, Some(c.travel_speed), None);
                        self.push_move(Some(to), None, None, None, None);
                    } else {
                        self.push_move(Some(to), Some(lifted), None, Some(c.travel_speed), None);
                    }
                }
            }
            self.push_move(None, Some(z), None, None, None);
        } else {
            if z_change {
                self.push_move(None, Some(z), None, Some(c.travel_speed), None);
            }
            self.push_move(Some(to), None, None, Some(c.travel_speed), None);
        }
        self.pos_known = true;
    }

    /// `fitted` is the path's arc fit ([`fit_path`]) when arc fitting is on.
    fn extrude(&mut self, path: &ExtrusionPath, fitted: Option<&Fitted>, z: f64, first_layer: bool, layer_fan: f64) {
        if path.points.len() < 2 {
            return;
        }
        let c = self.ctx;
        self.travel_to(path.first_point(), z, first_layer, path.role);
        self.deretract();
        if path.role == Role::Ironing {
            self.ops.push(Op::Static("M1031 S1 ;IRONING_EXTRUSIONS_START
"));
        }
        if self.feature != Some(path.role) {
            self.feature = Some(path.role);
            self.ops.push(Op::Feature(path.role));
            self.width = f64::NAN;
        }
        // Bambu's overhang fan (`_OVERHANG_FAN_START`): bridges, and walls
        // hanging past `overhang_fan_threshold` (all outer walls at 0%).
        let overhang_fan = c.overhang_fan_on
            && (matches!(path.role, Role::Bridge | Role::OverhangWall)
                || self.overhang_degree > c.overhang_fan_degree
                || (c.overhang_fan_degree < 0.0 && path.role == Role::OuterWall));
        if overhang_fan {
            if !self.bridge_fan && c.overhang_fan > layer_fan {
                self.ops.push(Op::Fan(c.overhang_fan));
                self.bridge_fan = true;
            }
        } else if self.bridge_fan {
            // Back from an overhang: restore the layer's fan (patched later).
            self.ops.push(Op::Fan(f64::NAN));
            self.bridge_fan = false;
        }
        if self.width.is_nan() || (path.width - self.width).abs() > 1e-6 {
            self.width = path.width;
            self.ops.push(Op::Width(path.width));
        }
        let flow = mm3_per_mm(path.width, path.height);
        let v = c.path_speed(path, self.speed_cap, first_layer);
        self.ops.push(Op::Speed(v));
        self.set_accel(c.accel(path.role, first_layer));
        self.set_jerk(c.machine.extrusion_jerk(path.role, first_layer));
        let e_per_mm = flow * c.e_per_mm3;
        if let Some(fitted) = fitted {
            self.extrude_fitted(fitted, path.role, e_per_mm);
        } else {
            let pts = loop_points(path, c.cfg.seam_gap);
            for &p in pts.iter().skip(1) {
                let seg = nudl_geom::dist(self.pos, p) / nudl_geom::SCALE;
                if seg < 1e-4 {
                    continue;
                }
                self.push_move(Some(p), None, Some(seg * e_per_mm), None, Some(path.role));
            }
        }
        if path.role == Role::Ironing {
            self.ops.push(Op::Static("M1031 S0 ;IRONING_EXTRUSIONS_END
"));
        }
        // Wipe along the start of a loop (from where the clipped loop
        // ended, as Bambu), or back along an open path.
        self.wipe_path.clear();
        self.wipe_speed = if c.cfg.role_based_wipe_speed { v } else { c.cfg.wipe_speed };
        if path.closed {
            self.wipe_path.push(self.pos);
            self.wipe_path.extend(path.points.iter().skip(1).take(16).copied());
        } else {
            self.wipe_path.extend(path.points.iter().rev().take(16).copied());
        }
    }
}

impl LayerBuilder<'_, '_, '_> {
    /// Extrudes a path through its arc fit: runs of points on a circle are
    /// one `G2`/`G3`, straight runs simplified. Same flow per mm either way;
    /// an arc's E is its length times `e_per_mm`.
    fn extrude_fitted(&mut self, fitted: &Fitted, role: Role, e_per_mm: f64) {
        let (pts, fits) = (&fitted.0, &fitted.1);
        for f in fits.iter().copied() {
            match f.kind {
                arc::FitKind::Line => {
                    for &p in &pts[f.start + 1..=f.end] {
                        let seg = nudl_geom::dist(self.pos, p) / nudl_geom::SCALE;
                        if seg < 1e-4 {
                            continue;
                        }
                        self.push_move(Some(p), None, Some(seg * e_per_mm), None, Some(role));
                    }
                }
                arc::FitKind::Arc { center, ccw, length } => {
                    let len = length / nudl_geom::SCALE;
                    if len < 1e-4 {
                        continue;
                    }
                    self.push_arc(pts[f.end], center, ccw, len, len * e_per_mm, role);
                }
            }
        }
    }

    /// An extruding arc from the current position to `to` around `center`.
    fn push_arc(&mut self, to: Point, center: Point, ccw: bool, len: f64, e: f64, role: Role) {
        let (a, b) = (mm(self.pos), mm(to));
        let c = mm(center);
        // Timed along the chord's direction with the arc's length.
        let (cx, cy) = (b.0 - a.0, b.1 - a.1);
        let chord = cx.hypot(cy);
        let d = if chord > 1e-9 { [cx / chord * len, cy / chord * len, 0.0] } else { [len, 0.0, 0.0] };
        self.pos = to;
        self.ops.push(Op::Move(Move {
            xy: Some(to),
            z: None,
            e: Some(e),
            f: None,
            d,
            role: Some(role),
            spiral: None,
            arc: Some((c.0 - a.0, c.1 - a.1, ccw)),
        }));
    }
}

/// A path's simplified points and its runs of lines and arcs.
type Fitted = (Vec<Point>, Vec<arc::Fit>);

/// Bambu's arc fitting of one extrusion path (`simplify_by_fitting_arc`):
/// sparse infill at 0.04 mm, everything else at `resolution` (units).
/// What Bambu's `has_infill` counts: an island's fills, gap fill included
/// (its thin fills go with the fills).
fn is_island_fill(role: Role) -> bool {
    matches!(
        role,
        Role::GapFill
            | Role::SparseInfill
            | Role::SolidInfill
            | Role::TopSurface
            | Role::BottomSurface
            | Role::Bridge
            | Role::FloatingVerticalShell
    )
}

impl LayerBuilder<'_, '_, '_> {
    /// Retracts, lifts and writes the timelapse G-code; the head comes back
    /// down on the next travel.
    fn insert_timelapse(&mut self, tl: &Template, vars: &Vars, limits: &Limits, print_z: f64) -> Result<(), GcodeError> {
        let c = self.ctx;
        self.retract();
        self.eager_lift(c.z_hop_type.layer_change_lift());
        self.insert_timelapse_text(tl, vars, limits, print_z)
    }

    /// Writes the timelapse G-code where the head is (nothing for an empty
    /// template); the head comes back down on the next travel.
    fn insert_timelapse_text(&mut self, tl: &Template, vars: &Vars, limits: &Limits, print_z: f64) -> Result<(), GcodeError> {
        let c = self.ctx;
        let text = render(tl, vars, "time_lapse_gcode")?;
        if text.trim().is_empty() {
            return Ok(());
        }
        let (hx, hy) = mm(self.pos);
        let t = estimate_text(&text, limits, c.accel0, [hx, hy, self.z], &c.machine_times);
        // Where the timelapse leaves the head, so the way back is timed.
        let end = last_xy(&text, (hx, hy));
        self.ops.push(Op::Raw(text));
        self.ops.push(Op::CustomTime(t));
        self.pos = Point::new(nudl_geom::scaled(end.0), nudl_geom::scaled(end.1));
        self.z = print_z + 0.4;
        self.pos_known = false;
        Ok(())
    }
}

/// The last absolute X/Y a block of G-code moves to, from `start`.
fn last_xy(text: &str, start: (f64, f64)) -> (f64, f64) {
    let mut p = start;
    let mut relative = false;
    for line in text.lines() {
        let code = line.split(';').next().unwrap_or("").trim();
        let mut words = code.split_ascii_whitespace();
        match words.next() {
            Some("G90") => relative = false,
            Some("G91") => relative = true,
            Some("G0" | "G1" | "G2" | "G3") => {
                for w in words {
                    let v = |w: &str| w[1..].parse::<f64>().ok();
                    match w.as_bytes().first() {
                        Some(b'X') => {
                            if let Some(x) = v(w) {
                                p.0 = if relative { p.0 + x } else { x };
                            }
                        }
                        Some(b'Y') => {
                            if let Some(y) = v(w) {
                                p.1 = if relative { p.1 + y } else { y };
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    p
}

/// The points a path is extruded through: a closed loop goes back towards
/// its start and stops `seam_gap` mm short of it (Bambu's loop clipping, so
/// the nozzle does not run over the seam).
fn loop_points(path: &ExtrusionPath, seam_gap: f64) -> Vec<Point> {
    let mut pts = path.points.clone();
    if !path.closed || pts.is_empty() {
        return pts;
    }
    pts.push(path.points[0]);
    let mut left = nudl_geom::scaled(seam_gap) as f64;
    while left > 0.0 && pts.len() >= 2 {
        let n = pts.len();
        let (a, b) = (pts[n - 2], pts[n - 1]);
        let seg = nudl_geom::dist(a, b);
        if seg > left {
            let t = (seg - left) / seg;
            pts[n - 1] = Point::new(
                a.x + ((b.x - a.x) as f64 * t).round() as i64,
                a.y + ((b.y - a.y) as f64 * t).round() as i64,
            );
            break;
        }
        left -= seg;
        pts.pop();
    }
    pts
}

fn fit_path(path: &ExtrusionPath, resolution: f64, seam_gap: f64) -> Fitted {
    let mut pts = loop_points(path, seam_gap);
    // Bambu neither fits nor simplifies the skirt and brim.
    if matches!(path.role, Role::Skirt | Role::Brim) {
        let end = pts.len().saturating_sub(1);
        return (pts, vec![arc::Fit { start: 0, end, kind: arc::FitKind::Line }]);
    }
    let tol = if path.role == Role::SparseInfill {
        nudl_geom::scaled(0.04) as f64
    } else if path.role.is_support() {
        // libslic3r's SUPPORT_RESOLUTION.
        nudl_geom::scaled(0.0375) as f64
    } else {
        resolution
    };
    let fits = arc::fit_and_simplify(&mut pts, tol);
    (pts, fits)
}

/// Planner state carried across layers (only positions; every layer's chain
/// starts and ends at rest).
struct Timer {
    limits: Limits,
    feed: f64,
    accel: f64,
    /// Jerk in force (`M205 X`), mm/s: the machine's until one is written.
    jerk: f64,
    blocks: Vec<Block>,
    times: Vec<f64>,
    scratch: Vec<f64>,
}

impl Timer {
    /// Times the moves of `ops` (from the current feed and acceleration), in
    /// order. Returns the times in `self.times`; updates feed and accel.
    /// Plans `ops` with the extrusion speeds capped at `cap` (see
    /// [`scaled_speed`]).
    fn time_ops(&mut self, ops: &[Op], cap: f64, min_speed: f64) {
        self.blocks.clear();
        for op in ops {
            match op {
                Op::Speed(v) => self.feed = scaled_speed(*v, cap, min_speed),
                Op::Accel(a) => self.accel = *a,
                Op::Jerk(j) => self.jerk = *j,
                Op::Move(m) => {
                    if let Some(f) = m.f {
                        self.feed = f;
                    }
                    let de = m.e.unwrap_or(0.0);
                    let mut b = self.limits.block(m.d[0], m.d[1], m.d[2], de, self.feed, self.accel);
                    b.jerk = self.jerk;
                    b.arc = m.arc;
                    self.blocks.push(b);
                }
                _ => {}
            }
        }
        plan_blocks(&self.blocks, &self.limits, &mut self.times, &mut self.scratch);
    }
}

/// An extrusion speed under the layer's cooling cap: Bambu lowers what is
/// faster than the cap to the cap (never under `min_speed`), and leaves
/// slower moves alone.
fn scaled_speed(v: f64, cap: f64, min_speed: f64) -> f64 {
    if v > cap { cap.max(min_speed).min(v) } else { v }
}

/// The fastest extrusion speed of a layer's ops, mm/s.
fn max_speed(ops: &[Op]) -> f64 {
    ops.iter()
        .filter_map(|op| if let Op::Speed(v) = op { Some(*v) } else { None })
        .fold(0.0, f64::max)
}

/// Bambu's CoolingBuffer layer time, s: every move's length over its
/// feedrate, with no acceleration; G-code blocks (the timelapse) by their
/// own moves. Extrusion speeds are capped at `cap`.
fn cooling_time(ops: &[Op], start: [f64; 3], start_feed: f64, cap: f64, min_speed: f64) -> f64 {
    let mut feed = start_feed.max(1e-3);
    let mut t = 0.0;
    let mut last_raw: Option<&str> = None;
    // Where the head is, as CoolingBuffer tracks it through the layer, so a
    // G-code block's first move is timed from there.
    let mut pos = start;
    for op in ops {
        match op {
            Op::Speed(v) => feed = scaled_speed(*v, cap, min_speed),
            Op::Raw(text) => last_raw = Some(text),
            Op::CustomTime(_) => {
                if let Some(text) = last_raw.take() {
                    let (dt, end, f) = plain_text_time(text, pos, feed);
                    t += dt;
                    pos = end;
                    feed = f;
                }
            }
            Op::Move(m) => {
                if let Some(f) = m.f {
                    feed = f;
                }
                if let Some(p) = m.xy {
                    pos[0] = nudl_geom::unscaled(p.x);
                    pos[1] = nudl_geom::unscaled(p.y);
                }
                if let Some(z) = m.z {
                    pos[2] = z;
                }
                let xyz = (m.d[0] * m.d[0] + m.d[1] * m.d[1] + m.d[2] * m.d[2]).sqrt();
                let len = if xyz > 0.0 { xyz } else { m.e.unwrap_or(0.0).abs() };
                if feed > 0.0 {
                    t += len / feed;
                }
            }
            _ => {}
        }
    }
    t
}

/// [`cooling_time`] of a G-code text starting with the head at `from`
/// (mm) and feed `feed` (mm/s): `G0`-`G3` moves (straight distance) over
/// their feedrate, and `G4` dwells, as CoolingBuffer parses them. Returns
/// the time, where the head ends and the feed in force.
fn plain_text_time(text: &str, from: [f64; 3], feed: f64) -> (f64, [f64; 3], f64) {
    let (mut pos, mut feed, mut t) = ([from[0], from[1], from[2], 0.0f64], feed, 0.0);
    for line in text.lines() {
        let code = line.split(';').next().unwrap_or("").trim();
        let mut words = code.split_ascii_whitespace();
        match words.next() {
            Some("G0" | "G1" | "G2" | "G3") => {
                let mut next = pos;
                for w in words {
                    let Ok(v) = w[1..].parse::<f64>() else { continue };
                    match w.as_bytes()[0] {
                        b'X' => next[0] = v,
                        b'Y' => next[1] = v,
                        b'Z' => next[2] = v,
                        b'E' => next[3] = v,
                        b'F' => feed = v / 60.0,
                        _ => {}
                    }
                }
                let d = ((next[0] - pos[0]).powi(2) + (next[1] - pos[1]).powi(2) + (next[2] - pos[2]).powi(2)).sqrt();
                let len = if d > 0.0 { d } else { next[3].abs() };
                if feed > 0.0 {
                    t += len / feed;
                }
                next[3] = 0.0;
                pos = next;
            }
            Some("G4") => {
                for w in words {
                    if let Ok(v) = w[1..].parse::<f64>() {
                        match w.as_bytes()[0] {
                            b'S' => t += v,
                            b'P' => t += v / 1000.0,
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (t, [pos[0], pos[1], pos[2]], feed)
}

/// Machine limits of the time estimate, from the machine options. Bambu's
/// estimator reads the profile's limits on Marlin and Klipper only; other
/// firmwares are timed with Bambu's default limits.
fn limits_from(raw: &RawConfig) -> Limits {
    let flavor = Flavor::parse(raw.str("gcode_flavor"));
    let raw = if flavor.uses_machine_limits() { raw } else { nudl_profile::bambu_defaults() };
    let extruding = raw.f64_or("machine_max_acceleration_extruding", 12_000.0);
    let travel = if flavor == Flavor::MarlinLegacy || flavor == Flavor::Other {
        extruding
    } else {
        raw.f64_or("machine_max_acceleration_travel", extruding)
    };
    let xy = raw.f64_or("machine_max_acceleration_x", 12_000.0).min(raw.f64_or("machine_max_acceleration_y", 12_000.0));
    // Every printer is timed as Bambu's estimator times it; `NUDL_PLANNER=nudl`
    // (debug) times it with nudl's own planner instead.
    let own = std::env::var("NUDL_PLANNER").as_deref() == Ok("nudl");
    let bambu = (!own).then(|| AxisLimits {
        max_feed: ["x", "y", "z", "e"].map(|a| raw.f64_or(&format!("machine_max_speed_{a}"), 0.0)),
        max_accel: ["x", "y", "z", "e"].map(|a| raw.f64_or(&format!("machine_max_acceleration_{a}"), 0.0)),
        jerk_ze: [raw.f64_or("machine_max_jerk_z", 0.4), raw.f64_or("machine_max_jerk_e", 2.5)],
        max_extruding: extruding,
        max_travel: travel,
        retract: raw.f64_or("machine_max_acceleration_retracting", 1_500.0),
    });
    Limits {
        bambu,
        max_accel_travel: xy.min(travel),
        max_speed_xy: raw
            .f64_or("machine_max_speed_x", 500.0)
            .min(raw.f64_or("machine_max_speed_y", 500.0)),
        max_speed_z: raw.f64_or("machine_max_speed_z", 30.0),
        max_speed_e: raw.f64_or("machine_max_speed_e", 30.0),
        max_accel_xy: raw
            .f64_or("machine_max_acceleration_x", 12_000.0)
            .min(raw.f64_or("machine_max_acceleration_y", 12_000.0))
            .min(raw.f64_or("machine_max_acceleration_extruding", 12_000.0)),
        max_accel_z: raw.f64_or("machine_max_acceleration_z", 1_500.0),
        accel_retract: raw.f64_or("machine_max_acceleration_retracting", 5_000.0),
        jerk_xy: raw.f64_or("machine_max_jerk_x", 9.0),
    }
}

/// The fixed times Bambu's `GCodeProcessor` adds for machine commands, s.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MachineTimes {
    /// `machine_prepare_compensation_time`: a `G29` inside an `M622 J1`
    /// block (the A1's bed leveling).
    pub(crate) prepare_compensation: f64,
    /// `machine_load_filament_time` / `machine_unload_filament_time`: a
    /// `T<n>` to another filament (unload only after a first load).
    pub(crate) load: f64,
    pub(crate) unload: f64,
}

impl MachineTimes {
    pub(crate) fn from_raw(raw: &RawConfig) -> Self {
        Self {
            prepare_compensation: raw.f64_or("machine_prepare_compensation_time", 0.0),
            load: raw.f64_or("machine_load_filament_time", 0.0),
            unload: raw.f64_or("machine_unload_filament_time", 0.0),
        }
    }
}

/// Estimated time (s) of any G-code text with this machine's limits, as
/// Bambu's `GCodeProcessor` times it: moves (`G0`-`G3`, absolute or
/// relative; `G28` as a move to 0 on its axes), accelerations (`M204 S`),
/// dwells (`G4`, `M400 S/P`), a `G29` inside `M622 J1` (the A1's bed
/// leveling, `machine_prepare_compensation_time`) and filament changes
/// (`T<n>`: load and unload times). Heating waits are not counted. Used for
/// the custom G-code blocks, and to check the estimator against other
/// slicers' files.
#[must_use]
pub fn estimate_gcode_time(text: &str, raw: &RawConfig) -> f64 {
    estimate_text(text, &limits_from(raw), raw.f64_or("default_acceleration", 6_000.0), [0.0; 3], &MachineTimes::from_raw(raw))
}

/// `start` is where the head is when the text begins, mm.
fn estimate_text(text: &str, limits: &Limits, accel: f64, start: [f64; 3], machine: &MachineTimes) -> f64 {
    estimate_text_marked(text, limits, accel, start, machine, None)
}

/// [`estimate_text`], also giving the time from the text's start after each
/// move, dwell, leveling and filament change line (byte offset of the
/// line's end, s) when `marks` is given: where Bambu writes its progress.
fn estimate_text_marked(
    text: &str,
    limits: &Limits,
    accel: f64,
    start: [f64; 3],
    machine: &MachineTimes,
    mut marks: Option<&mut Vec<(usize, f64)>>,
) -> f64 {
    let mut relative = false;
    // `m_measure_g29_time`: inside `M622 J1` .. `M623`.
    let mut measure_g29 = false;
    // The filament in the nozzle (`T<n>`); none loaded at the start.
    let mut tool: Option<u32> = None;
    let mut pos = start;
    let mut feed = 50.0;
    let mut accel = accel;
    let mut t = 0.0;
    let mut blocks: Vec<Block> = Vec::new();
    let (mut times, mut scratch) = (Vec::new(), Vec::new());
    // Move lines waiting for their planned times: (line end, last block).
    let mut pending: Vec<(usize, usize)> = Vec::new();
    let mut flush = |blocks: &mut Vec<Block>, t: &mut f64, pending: &mut Vec<(usize, usize)>, marks: &mut Option<&mut Vec<(usize, f64)>>| {
        plan_blocks(blocks, limits, &mut times, &mut scratch);
        if let Some(m) = marks.as_deref_mut() {
            let (mut acc, mut next) = (*t, 0);
            for &(off, last) in pending.iter() {
                while next <= last && next < times.len() {
                    acc += times[next];
                    next += 1;
                }
                m.push((off, acc));
            }
        }
        pending.clear();
        *t += times.iter().sum::<f64>();
        blocks.clear();
    };
    let mut line_end = 0usize;
    for raw_line in text.split_inclusive('\n') {
        line_end += raw_line.len();
        let line = raw_line.trim_end_matches(['\n', '\r']);
        let code = line.split(';').next().unwrap_or("").trim();
        let mut words = code.split_ascii_whitespace();
        let Some(cmd) = words.next() else { continue };
        match cmd {
            "G90" => relative = false,
            "G91" => relative = true,
            "M204" => {
                for w in words {
                    if let Some(v) = w.strip_prefix('S').and_then(|v| v.parse::<f64>().ok()) {
                        accel = v;
                    }
                }
            }
            "G0" | "G1" | "G2" | "G3" => {
                let mut target = if relative { [0.0; 3] } else { pos };
                let (mut de, mut i, mut j) = (0.0, 0.0, 0.0);
                for w in words {
                    if w.len() < 2 {
                        continue;
                    }
                    let (k, v) = w.split_at(1);
                    let Ok(v) = v.parse::<f64>() else { continue };
                    match k {
                        "X" => target[0] = v,
                        "Y" => target[1] = v,
                        "Z" => target[2] = v,
                        "E" => de = v,
                        "F" => feed = v / 60.0,
                        "I" => i = v,
                        "J" => j = v,
                        _ => {}
                    }
                }
                let d = if relative {
                    target
                } else {
                    [target[0] - pos[0], target[1] - pos[1], target[2] - pos[2]]
                };
                let start = pos;
                for k in 0..3 {
                    pos[k] = if relative { pos[k] + target[k] } else { target[k] };
                }
                let mut b = limits.block(d[0], d[1], d[2], de, feed.max(1.0), accel);
                if (cmd == "G2" || cmd == "G3") && (i != 0.0 || j != 0.0) {
                    // Arc length around the centre (start + I/J).
                    let (cx, cy) = (start[0] + i, start[1] + j);
                    let r = i.hypot(j);
                    let a0 = (start[1] - cy).atan2(start[0] - cx);
                    let a1 = (pos[1] - cy).atan2(pos[0] - cx);
                    let mut sweep = a1 - a0;
                    if cmd == "G3" && sweep <= 0.0 {
                        sweep += std::f64::consts::TAU;
                    }
                    if cmd == "G2" && sweep >= 0.0 {
                        sweep -= std::f64::consts::TAU;
                    }
                    let arc = (r * sweep.abs()).hypot(d[2]);
                    if arc > b.len {
                        b.len = arc;
                    }
                    b.arc = Some((i, j, cmd == "G3"));
                }
                blocks.push(b);
                pending.push((line_end, blocks.len() - 1));
            }
            "G28" => {
                // `process_G28`: `G1` to 0 on the named axes (all when none),
                // at the current feed, in the current positioning mode.
                let axes: Vec<usize> = words
                    .filter_map(|w| match w.as_bytes().first() {
                        Some(b'X') => Some(0),
                        Some(b'Y') => Some(1),
                        Some(b'Z') => Some(2),
                        _ => None,
                    })
                    .collect();
                let axes = if axes.is_empty() { vec![0, 1, 2] } else { axes };
                if !relative {
                    let mut d = [0.0; 3];
                    for &k in &axes {
                        d[k] = -pos[k];
                        pos[k] = 0.0;
                    }
                    blocks.push(limits.block(d[0], d[1], d[2], 0.0, feed.max(1.0), accel));
                    pending.push((line_end, blocks.len() - 1));
                }
            }
            "M622" => {
                if words.any(|w| w.strip_prefix('J').and_then(|v| v.parse::<f64>().ok()).is_some_and(|j| j.round() == 1.0)) {
                    measure_g29 = true;
                }
            }
            "M623" => measure_g29 = false,
            "G29" if measure_g29 => {
                flush(&mut blocks, &mut t, &mut pending, &mut marks);
                t += machine.prepare_compensation;
                if let Some(m) = marks.as_deref_mut() {
                    m.push((line_end, t));
                }
            }
            _ if cmd.len() > 1 && cmd.starts_with('T') => {
                // `process_T`: T255, T1000 and T1100 cost nothing.
                if let Ok(id) = cmd[1..].parse::<u32>()
                    && id < 255
                    && tool != Some(id)
                {
                    flush(&mut blocks, &mut t, &mut pending, &mut marks);
                    if tool.is_some() {
                        t += machine.unload;
                    }
                    t += machine.load;
                    tool = Some(id);
                    if let Some(m) = marks.as_deref_mut() {
                        m.push((line_end, t));
                    }
                }
            }
            "G4" | "M400" => {
                flush(&mut blocks, &mut t, &mut pending, &mut marks);
                for w in words {
                    if w.len() < 2 {
                        continue;
                    }
                    let (k, v) = w.split_at(1);
                    let Ok(v) = v.parse::<f64>() else { continue };
                    match k {
                        "S" => t += v,
                        "P" => t += v / 1000.0,
                        _ => {}
                    }
                }
                if let Some(m) = marks.as_deref_mut() {
                    m.push((line_end, t));
                }
            }
            _ => {}
        }
    }
    flush(&mut blocks, &mut t, &mut pending, &mut marks);
    t
}

fn render(t: &Template, vars: &Vars, which: &'static str) -> Result<String, GcodeError> {
    let mut s = t
        .render(vars)
        .map_err(|error| GcodeError::Template { which, error })?;
    if !s.is_empty() && !s.ends_with('\n') {
        s.push('\n');
    }
    Ok(s)
}

fn parse(raw: &RawConfig, key: &'static str) -> Result<Option<Template>, GcodeError> {
    match raw.str(key) {
        Some(src) if !src.is_empty() => Template::parse(src)
            .map(Some)
            .map_err(|error| GcodeError::Template { which: key, error }),
        _ => Ok(None),
    }
}

fn time_dhms(s: f64) -> String {
    let s = s.round().max(0.0) as u64;
    let (d, h, m, sec) = (s / 86_400, s / 3_600 % 24, s / 60 % 60, s % 60);
    if d > 0 {
        format!("{d}d {h}h {m}m {sec}s")
    } else if h > 0 {
        format!("{h}h {m}m {sec}s")
    } else if m > 0 {
        format!("{m}m {sec}s")
    } else {
        format!("{sec}s")
    }
}

/// The config block value of an option, as Bambu serializes it: vectors of
/// numbers joined by `,`, vectors of strings quoted and joined by `;`, and
/// newlines escaped.
fn config_value(v: &serde_json::Value, out: &mut String) {
    fn esc(s: &str, out: &mut String) {
        for c in s.chars() {
            match c {
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                _ => out.push(c),
            }
        }
    }
    match v {
        serde_json::Value::String(s) => esc(s, out),
        serde_json::Value::Array(a) => {
            let items: Vec<&str> = a.iter().filter_map(serde_json::Value::as_str).collect();
            let numeric = items.iter().all(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'x' | b'%' | b'e' | b'+'))
            });
            if numeric {
                out.push_str(&items.join(","));
            } else {
                for (i, s) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(';');
                    }
                    out.push('"');
                    esc(s, out);
                    out.push('"');
                }
            }
        }
        other => {
            let _ = write!(out, "{other}");
        }
    }
}

/// Writes the G-code of `print`.
///
/// `raw` is the merged configuration (machine, process, filament): it holds
/// the custom G-code templates and the options they reference.
///
/// # Errors
///
/// [`GcodeError::Empty`] when there is nothing to print, and template errors
/// from the profile's custom G-code.
pub fn write_gcode(
    print: &SlicedPrint,
    cfg: &PrintConfig,
    raw: &RawConfig,
    opts: &WriterOptions,
) -> Result<GcodeOutput, GcodeError> {
    write_gcode_inner(print, cfg, raw, opts, None)
}

/// [`write_gcode`] for several filaments: filament changes (the machine's
/// `change_filament_gcode`) where `multi.plan` switches filament, and the
/// prime tower.
///
/// # Errors
///
/// As [`write_gcode`].
pub fn write_gcode_multi(
    print: &SlicedPrint,
    cfg: &PrintConfig,
    raw: &RawConfig,
    opts: &WriterOptions,
    multi: &MultiFilament<'_>,
) -> Result<GcodeOutput, GcodeError> {
    write_gcode_inner(print, cfg, raw, opts, Some(multi))
}

#[allow(clippy::too_many_lines)]
fn write_gcode_inner(
    print: &SlicedPrint,
    cfg: &PrintConfig,
    raw: &RawConfig,
    opts: &WriterOptions,
    multi: Option<&MultiFilament<'_>>,
) -> Result<GcodeOutput, GcodeError> {
    if print.layers.is_empty() {
        return Err(GcodeError::Empty);
    }
    let limits = limits_from(raw);
    let machine_times = MachineTimes::from_raw(raw);
    let machine = Machine::from_raw(raw);
    // Bambu's printers take the timelapse as the app sets it; on others it
    // is the profile's template (usually none).
    let timelapse = if opts.timelapse || !machine.bbl { parse(raw, "time_lapse_gcode")? } else { None };
    let accel0 = if cfg.default_accel > 0.0 {
        cfg.default_accel
    } else {
        match raw.f64_or("machine_max_acceleration_extruding", 0.0) {
            a if a > 0.0 => a,
            _ => 1_500.0,
        }
    };
    let ctx = Ctx {
        accel0,
        machine: machine.clone(),
        machine_times,
        cfg,
        e_per_mm3: cfg.filament_flow_ratio / cfg.filament_area(),
        travel_speed: cfg.travel.speed,
        retract_len: cfg.retraction_length,
        retract_speed: cfg.retraction_speed,
        deretract_speed: cfg.deretraction_speed,
        z_hop: cfg.z_hop,
        rules: Rules {
            min_travel: cfg.retraction_minimum_travel,
            reduce_infill: reduce_infill_retraction(raw, cfg),
            wall_proximity: if cfg.inner_wall_line_width > 0.0 {
                cfg.inner_wall_line_width
            } else {
                cfg.nozzle_diameter
            },
        },
        z_hop_type: ZHopType::parse(raw.str("z_hop_types")),
        lift_speed: {
            let v = raw.f64_or("travel_speed_z", 0.0);
            if v > 0.0 { v } else { cfg.travel.speed }
        },
        bed: bed_bounds(&cfg.bed_shape),
        overhang_fan: raw.f64_or("overhang_fan_speed", 100.0) * 2.55,
        overhang_fan_on: raw.bool_or("enable_overhang_bridge_fan", true),
        // "0%" (none), "10%", "25%", "50%", "75%", "95%" (bridges only)
        // are thresholds 0..5; a wall needs a degree above threshold - 1.
        overhang_fan_degree: match raw.str("overhang_fan_threshold").unwrap_or("50%") {
            "0%" => -1.0,
            "10%" => 0.0,
            "25%" => 1.0,
            "75%" => 3.0,
            "95%" => 4.0,
            _ => 2.0,
        },
        slow_down: raw.bool_or("slow_down_for_layer_cooling", true),
        layer_change: parse(raw, "layer_change_gcode")?.unwrap_or_default(),
        // Bambu's traditional timelapse (a bed slinger) retracts between
        // the walls and the infill even with no template.
        timelapse: timelapse.or_else(|| (!machine.bbl && machine.i3).then(Template::default)),
        arc_fitting: raw.bool_or("enable_arc_fitting", false) && !raw.bool_or("spiral_mode", false),
        resolution: nudl_geom::scaled(cfg.resolution) as f64,
        smooth_k: if cfg.detect_overhang_wall && raw.bool_or("smooth_speed_discontinuity_area", true) {
            raw.f64_or("smooth_coefficient", 80.0) * raw.f64_or("filament_velocity_adaptation_factor", 1.0)
        } else {
            0.0
        },
    };

    let ((bx0, by0, _), (bx1, by1, top)) = print.bounds;
    let ((fx0, fy0), (fx1, fy1)) = print.first_layer_bounds;
    // The leveled area: Bambu's `first_layer_projection` when the engine
    // gave it.
    let ((lx0, ly0), (lx1, ly1)) = if print.leveling_bounds.1.0 > print.leveling_bounds.0.0 {
        print.leveling_bounds
    } else {
        ((bx0, by0), (bx1, by1))
    };
    let plate = PlateInfo {
        print_min: (lx0, ly0),
        print_max: (lx1, ly1),
        first_layer_min: (fx0, fy0),
        first_layer_max: (fx1, fy1),
        total_layer_count: print.layers.len(),
        max_print_z: top,
        curr_bed_type: cfg.bed_type.bambu_name().to_owned(),
    };
    let mut vars = start_vars(raw, &plate);
    vars.set_int("filament_extruder_id", 0);
    vars.set_int("current_filament_id", 0);
    let mut mf = multi.and_then(|m| MultiState::new(m, raw, print));
    if let Some(m) = &mf {
        m.changer.set_filament_vars(&mut vars);
        for k in [
            "initial_extruder",
            "initial_tool",
            "initial_no_support_extruder",
            "initial_no_support_tool",
            "initial_extruder_id",
            "initial_no_support_extruder_id",
            "initial_no_support_filament_id",
            "current_extruder",
        ] {
            vars.set_int(k, m.current as i64);
        }
        vars.set_bool("has_wipe_tower", m.tower.is_some());
        vars.set_int("total_toolchanges", m.plan.change_count() as i64);
    }

    let mut timer = Timer {
        jerk: limits.jerk_xy,
        limits,
        feed: 50.0,
        accel: accel0,
        blocks: Vec::new(),
        times: Vec::new(),
        scratch: Vec::new(),
    };

    // --- Body: start G-code, layers, end G-code. ---------------------------
    let mut body: Vec<u8> = Vec::with_capacity(print.layers.len() * 16 * 1024);
    // (byte offset after a line, cumulative time at that point)
    let mut timeline: Vec<(usize, f32)> = Vec::with_capacity(print.layers.len() * 600);
    let mut now = 0.0f64;
    let mut stats = PrintStats {
        layer_count: print.layers.len(),
        max_z: top,
        ..PrintStats::default()
    };
    let mut role_time = [0.0f64; ROLES.len()];

    // Machine limits and the start G-code.
    let lim_line = |key: &str| raw.f64_or(key, 0.0).round() as i64;
    if ctx.machine.flavor.is_marlin() {
    let _ = write!(
        body_str(&mut body),
        "M201 X{} Y{} Z{} E{}\nM203 X{} Y{} Z{} E{}\nM204 P{} R{} T{}\nM205 X{:.2} Y{:.2} Z{:.2} E{:.2}\n",
        lim_line("machine_max_acceleration_x"),
        lim_line("machine_max_acceleration_y"),
        lim_line("machine_max_acceleration_z"),
        lim_line("machine_max_acceleration_e"),
        lim_line("machine_max_speed_x"),
        lim_line("machine_max_speed_y"),
        lim_line("machine_max_speed_z"),
        lim_line("machine_max_speed_e"),
        lim_line("machine_max_acceleration_extruding"),
        lim_line("machine_max_acceleration_retracting"),
        // Legacy Marlin (Bambu's "marlin") takes the printing acceleration for travel.
        if raw.str("gcode_flavor") == Some("marlin") {
            lim_line("machine_max_acceleration_extruding")
        } else {
            lim_line("machine_max_acceleration_travel")
        },
        raw.f64_or("machine_max_jerk_x", 9.0),
        raw.f64_or("machine_max_jerk_y", 9.0),
        raw.f64_or("machine_max_jerk_z", 3.0),
        raw.f64_or("machine_max_jerk_e", 3.0),
    );
    }
    // Bambu: the first layers' part fan, and the auxiliary fan off.
    let fans = FanRules::from_raw(raw, cfg);
    let mut fan_line = String::new();
    push_fan(&mut fan_line, fans.first_part * 2.55);
    body.extend_from_slice(fan_line.as_bytes());
    if ctx.machine.auxiliary_fan && cfg.close_fan_first_layers > 0 {
        body.extend_from_slice(b"M106 P2 S0\n");
    }
    let mut custom_text = String::new();
    let start = match parse(raw, "machine_start_gcode")? {
        Some(t) => render(&t, &vars, "machine_start_gcode")?,
        None => String::new(),
    };
    // Bambu (`_print_first_layer_bed/extruder_temperatures`): what the start
    // G-code does not heat is heated before it (not on Klipper, whose start
    // macro does) and the nozzle waited for after it.
    let rrf = ctx.machine.flavor == Flavor::RepRapFirmware;
    let sets_nozzle = sets_temperature(&start, 104, 109, rrf).is_some();
    if ctx.machine.flavor != Flavor::Klipper {
        if sets_temperature(&start, 140, 190, false).is_none() {
            custom_text.push_str(&Machine::bed_temp(cfg.bed_temperature_first_layer, true));
        }
        if !sets_nozzle {
            custom_text.push_str(&ctx.machine.nozzle_temp(cfg.nozzle_temperature_first_layer, false));
        }
    }
    custom_text.push_str("; FEATURE: Custom\n");
    custom_text.push_str(&start);
    custom_text.push_str("; MACHINE_START_GCODE_END\n");
    if let Some(t) = parse(raw, "filament_start_gcode")? {
        custom_text.push_str(&render(&t, &vars, "filament_start_gcode")?);
    }
    custom_text.push_str(";VT0 H-1\n");
    if !sets_nozzle {
        custom_text.push_str(&ctx.machine.nozzle_temp(cfg.nozzle_temperature_first_layer, true));
    }
    custom_text.push_str("G90\nG21\nM83 ; use relative distances for extrusion\n");
    if ctx.machine.bbl {
        custom_text.push_str("M981 S1 P20000 ;open spaghetti detector\n");
    }
    // Progress through the start G-code too: Bambu's preparation takes
    // minutes on the A1 (heating, leveling, calibrations).
    let mut marks = Vec::new();
    let t_start = estimate_text_marked(&custom_text, &limits, accel0, [0.0; 3], &machine_times, Some(&mut marks));
    let base = body.len();
    timeline.extend(marks.iter().map(|&(off, t)| (base + off, (now + t) as f32)));
    body.extend_from_slice(custom_text.as_bytes());
    now += t_start;
    stats.custom_time_s += t_start;
    timeline.push((body.len(), now as f32));

    // Layers.
    let mut pos = Point::new(0, 0);
    // The start G-code leaves the head somewhere we don't track.
    let mut pos_known = false;
    // Bambu's writer starts at Z 0, so the first layer lifts and comes down
    // to its height; nudl's output for Bambu's printers starts at it.
    let mut z = if ctx.machine.bbl { cfg.first_layer_height } else { 0.0 };
    let mut retracted = false;
    let mut feature: Option<Role> = None;
    let mut width = f64::NAN;
    let mut accel = accel0;
    let mut jerk = 0.0f64;
    // Klipper's object labels (`exclude_object`), for a plate of one object.
    let object = (ctx.machine.flavor == Flavor::Klipper && raw.bool_or("exclude_object", true) && opts.objects.len() == 1)
        .then(|| &opts.objects[0]);
    let label = object.map(ObjectLabel::klipper_name);
    let mut fan = -1.0f64;
    let mut aux_fan = -1i64;
    let mut cur_f = f64::NAN;
    let mut wipe_path: Vec<Point> = Vec::new();
    let mut wipe_speed = cfg.wipe_speed;
    let last = print.layers.len() - 1;
    // The slot printing, for the per-filament totals.
    let mut tool = mf.as_ref().map_or(0, |m| m.current);

    // The retraction rule's per-layer indexes, built in parallel up front.
    let mut indexes: Vec<LayerIndex> = print
        .layers
        .par_iter()
        .map(|layer| {
            LayerIndex::build(
                layer
                    .paths
                    .iter()
                    .filter(|p| is_wall(p.role))
                    .map(|p| (&p.points, p.closed)),
                &layer.internal_regions,
            )
        })
        .collect();
    // Arc fits only depend on each path, so they run in parallel up front.
    // Path by path, not layer by layer: a few long loops make the cost.
    let fitted: Vec<Vec<Fitted>> = if ctx.arc_fitting {
        let mut flat: Vec<Fitted> = print
            .layers
            .iter()
            .flat_map(|l| l.paths.iter())
            .collect::<Vec<_>>()
            .par_iter()
            .map(|p| fit_path(p, ctx.resolution, cfg.seam_gap))
            .collect();
        let mut out = Vec::with_capacity(print.layers.len());
        for l in print.layers.iter().rev() {
            out.push(flat.split_off(flat.len() - l.paths.len()));
        }
        out.reverse();
        out
    } else {
        Vec::new()
    };
    // Speed ramps along wall loops split by overhang (Bambu's
    // `smooth_speed_discontinuity_area`); not on the first layer, where
    // every wall prints at one speed.
    let smoothed: Vec<Vec<crate::smooth::Replacement>> = if ctx.smooth_k > 0.0 {
        let speed_of = |p: &ExtrusionPath, cap: f64| ctx.path_speed(p, cap, false);
        print
            .layers
            .par_iter()
            .enumerate()
            .map(|(li, layer)| {
                if li == 0 { Vec::new() } else { crate::smooth::smooth_layer(layer, ctx.smooth_k, &speed_of) }
            })
            .collect()
    } else {
        Vec::new()
    };
    // Each layer's mark (Bambu's `assign_custom_gcodes`), and the machine's
    // pause and template G-code it may write.
    let custom_at = if opts.custom_gcodes.is_empty() {
        Vec::new()
    } else {
        let layer_z: Vec<f64> = print.layers.iter().map(|l| l.print_z).collect();
        let (printing, filaments): (Vec<Vec<usize>>, usize) = match multi {
            Some(m) => (m.plan.runs.iter().map(|r| r.iter().map(|&(_, f)| f).collect()).collect(), m.plan.slots),
            None => (vec![vec![0]; layer_z.len()], 1),
        };
        crate::custom::assign(&opts.custom_gcodes, &layer_z, &printing, filaments, opts.custom_mode)
    };
    // Parsed only for a plate with marks: nothing else reads them.
    let (pause_gcode, template_gcode) = if custom_at.iter().any(Option::is_some) {
        (parse(raw, "machine_pause_gcode")?, parse(raw, "template_custom_gcode")?)
    } else {
        (None, None)
    };
    for (li, layer) in print.layers.iter().enumerate() {
        let first = li == 0;
        // Overhangs of this layer and those up to 0.4 mm below it.
        let overhangs: Vec<&Paths> = print.layers[..=li]
            .iter()
            .rev()
            .take_while(|l| l.print_z >= layer.print_z - 0.4 - 1e-6)
            .map(|l| &l.overhang_regions)
            .collect();
        let index = std::mem::take(&mut indexes[li]);
        let layer_start = [nudl_geom::unscaled(pos.x), nudl_geom::unscaled(pos.y), z];
        let mut b = LayerBuilder {
            ctx: &ctx,
            ops: Vec::with_capacity(layer.paths.len() * 8 + 32),
            pos,
            pos_known,
            z,
            index,
            overhangs,
            support_islands: &layer.support_islands,
            retracted,
            unretract: None,
            wipe_path: std::mem::take(&mut wipe_path),
            wipe_speed,
            feature,
            width,
            accel,
            jerk,
            fan_idx: 0,
            bridge_fan: false,
            speed_cap: 0.0,
            overhang_degree: 0.0,
        };
        // Layer change.
        let mut head = String::with_capacity(160);
        head.push_str("; CHANGE_LAYER\n; Z_HEIGHT: ");
        // Bambu's `%g` (`GCode::change_layer`): variable layers can print two
        // layers within 0.001 mm, which 3 decimals would show as one Z.
        format_g(layer.print_z, &mut head);
        head.push_str("\n; LAYER_HEIGHT: ");
        push_str_num(&mut head, layer.height);
        head.push('\n');
        b.ops.push(Op::Raw(head));
        if cfg.retract_when_changing_layer || first {
            b.retract();
        }
        set_layer(&mut vars, li, layer.print_z, layer.print_z);
        b.ops.push(Op::Raw(render(&ctx.layer_change, &vars, "layer_change_gcode")?));
        // The layer's pause or custom G-code (`emit_custom_gcode_per_print_z`):
        // after the layer change, before the lift and the travel into the
        // layer, so the printer stops with the layer below finished.
        if let Some(item) = custom_at.get(li).copied().flatten().map(|k| &opts.custom_gcodes.items[k]) {
            let rendered = |t: &Option<Template>, which: &'static str| -> Result<String, GcodeError> {
                t.as_ref().map_or_else(|| Ok(String::new()), |t| t.render(&vars).map_err(|error| GcodeError::Template { which, error }))
            };
            let pause = if item.kind == nudl_model::custom_gcode::Kind::PausePrint {
                rendered(&pause_gcode, "machine_pause_gcode")?
            } else {
                String::new()
            };
            let template = if item.kind == nudl_model::custom_gcode::Kind::Template {
                rendered(&template_gcode, "template_custom_gcode")?
            } else {
                String::new()
            };
            let text = crate::custom::emit(item, &pause, &template);
            let (hx, hy) = mm(b.pos);
            let t = estimate_text(&text, &limits, ctx.accel0, [hx, hy, b.z], &ctx.machine_times);
            b.ops.push(Op::Raw(text));
            b.ops.push(Op::CustomTime(t));
        }
        // Bambu lifts right away at a layer change (a spiral with Auto Lift),
        // unless the timelapse at the end of the last layer already did, or
        // the layer starts with a filament change without a tower, which
        // lifts after its retraction (`GCode::set_extruder`).
        let change_lifts = mf.as_ref().is_some_and(|m| m.changes_at_start(li));
        if !first && cfg.retract_when_changing_layer && b.z <= layer.print_z + 1e-6 && !change_lifts {
            b.eager_lift(ctx.z_hop_type.layer_change_lift());
        }
        // Not a bed slinger: Bambu's timelapse goes here, at the layer change.
        if !ctx.machine.i3
            && mf.is_none()
            && let Some(tl) = &ctx.timelapse
        {
            b.insert_timelapse_text(tl, &vars, &limits, layer.print_z)?;
        }
        b.fan_idx = b.ops.len();
        b.ops.push(Op::Fan(0.0));
        if ctx.machine.auxiliary_fan {
            let a = fans.auxiliary(li);
            if a != aux_fan {
                aux_fan = a;
                b.ops.push(Op::AuxFan(a));
            }
        }
        if li == 1 {
            if ctx.machine.bbl {
                b.ops.push(Op::Static("; open powerlost recovery\nM1003 S1\n"));
            }
            if (cfg.nozzle_temperature - cfg.nozzle_temperature_first_layer).abs() > 0.5 && cfg.nozzle_temperature > 0.0 {
                b.ops.push(Op::Raw(ctx.machine.nozzle_temp(cfg.nozzle_temperature, false)));
            }
            if (cfg.bed_temperature - cfg.bed_temperature_first_layer).abs() > 0.5 {
                b.ops.push(Op::Raw(Machine::bed_temp(cfg.bed_temperature, false)));
            }
        }
        // The layer's fan is decided after timing; bridges compare against
        // the minimum so they always get the overhang fan.
        let fan_floor = cfg.fan_min_speed * 2.55;
        let mut tower_done = false;
        if let Some(m) = &mf {
            b.ops.push(Op::Tool(m.current));
        }
        // Bambu's traditional timelapse on a bed slinger (no wipe tower):
        // between the walls and the infill of the first island with infill
        // (`GCode::process_layer`), else at the end of the layer. Every
        // layer, the last one too: the A1's end G-code waits for its frame
        // (a print missing it stalled at the last layer, heaters on).
        let mut timelapse_done = ctx.timelapse.is_none() || mf.as_ref().is_some_and(|m| m.tower.is_some()) || !ctx.machine.i3;
        // Klipper's object label: around the object's paths (after a skirt,
        // which is the plate's).
        let mut label_open = false;
        // Bambu writes the height again where a path prints another one
        // (objects at their own layer heights in one layer); each group's
        // part is named for `nudl check` (which paths are whose).
        let mut written_height = layer.height;
        let mut marks = layer.height_marks.iter().peekable();
        for (pi, path) in layer.paths.iter().enumerate() {
            while let Some(&&m) = marks.peek()
                && m.first <= pi
            {
                marks.next();
                if m.first != pi {
                    continue;
                }
                b.ops.push(Op::Raw(format!("; {}{}\n", nudl_engine::toolpath::GROUP_MARK, m.group)));
                if (m.height - written_height).abs() > 1e-6 {
                    written_height = m.height;
                    let mut s = String::from("; LAYER_HEIGHT: ");
                    push_str_num(&mut s, m.height);
                    s.push('\n');
                    b.ops.push(Op::Raw(s));
                }
            }
            if let Some(name) = &label
                && !label_open
                && path.role != Role::Skirt
            {
                b.ops.push(Op::Raw(format!("EXCLUDE_OBJECT_START NAME={name}\n")));
                label_open = true;
            }
            if let Some(m) = &mut mf {
                m.before_path(&mut b, &mut vars, li, pi, layer, top, &limits, &mut tower_done)?;
            }
            if !timelapse_done
                && pi > 0
                && is_island_fill(path.role)
                && matches!(layer.paths[pi - 1].role, Role::OuterWall | Role::InnerWall | Role::OverhangWall)
                && let Some(tl) = &ctx.timelapse
            {
                b.insert_timelapse(tl, &vars, &limits, layer.print_z)?;
                timelapse_done = true;
            }
            b.speed_cap = layer.speed_caps.get(pi).copied().unwrap_or(0.0);
            b.overhang_degree = layer.overhang_degrees.get(pi).copied().unwrap_or(0.0);
            let pieces = smoothed
                .get(li)
                .and_then(|r| r.binary_search_by_key(&pi, |x| x.0).ok().map(|k| &r[k].1));
            if let Some(pieces) = pieces {
                for (piece, v) in pieces {
                    b.speed_cap = *v;
                    let fit = ctx.arc_fitting.then(|| fit_path(piece, ctx.resolution, cfg.seam_gap));
                    b.extrude(piece, fit.as_ref(), layer.print_z, first, fan_floor);
                }
            } else {
                let fit = fitted.get(li).and_then(|f| f.get(pi));
                b.extrude(path, fit, layer.print_z, first, fan_floor);
            }
        }
        if let Some(m) = &mut mf
            && !tower_done
        {
            m.tower_only(&mut b, li, layer);
        }
        if !timelapse_done && let Some(tl) = &ctx.timelapse {
            b.insert_timelapse(tl, &vars, &limits, layer.print_z)?;
        }
        if let Some(name) = label.as_ref().filter(|_| label_open) {
            b.ops.push(Op::Raw(format!("EXCLUDE_OBJECT_END NAME={name}\n")));
        }
        if li == last {
            if ctx.machine.bbl {
                b.ops.push(Op::Static("; close powerlost recovery\nM1003 S0\n"));
                b.retract();
                b.push_move(None, Some(b.z + ctx.z_hop.max(0.4)), None, Some(ctx.travel_speed), None);
            } else {
                // Bambu's last retraction: a spiral lift where the window allows.
                b.retract();
                b.eager_lift(Lift::Spiral);
            }
        }

        // Slow the layer down if too short and pick the fan, as Bambu's
        // CoolingBuffer: layer time is length / feedrate of every move (no
        // acceleration), and the extrusions are capped at one feedrate,
        // fastest first, until the layer takes `slow_down_layer_time`
        // (`extruder_range_slow_down_non_proportional`).
        let min_v = cfg.slow_down_min_speed;
        let mut cap = f64::INFINITY;
        let target = cfg.slow_down_layer_time * 1.001;
        let plain = cooling_time(&b.ops, layer_start, timer.feed, cap, min_v);
        if ctx.slow_down && !first && target > 0.0 && plain < target {
            let slowest = cooling_time(&b.ops, layer_start, timer.feed, min_v, min_v);
            if slowest > target {
                let (mut lo, mut hi) = (min_v, max_speed(&b.ops).max(min_v));
                for _ in 0..40 {
                    let mid = 0.5 * (lo + hi);
                    if cooling_time(&b.ops, layer_start, timer.feed, mid, min_v) > target {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                cap = lo;
            } else {
                cap = min_v;
            }
        }
        let layer_t = cooling_time(&b.ops, layer_start, timer.feed, cap, min_v);
        timer.time_ops(&b.ops, cap, min_v);
        let fan_pct = if li < fans.close_first {
            fans.first_part
        } else {
            let f = if layer_t < cfg.slow_down_layer_time {
                cfg.fan_max_speed
            } else if layer_t < cfg.fan_cooling_layer_time && cfg.fan_cooling_layer_time > cfg.slow_down_layer_time {
                let t = (layer_t - cfg.slow_down_layer_time) / (cfg.fan_cooling_layer_time - cfg.slow_down_layer_time);
                cfg.fan_max_speed - (cfg.fan_max_speed - cfg.fan_min_speed) * t
            } else if fans.keep_min {
                cfg.fan_min_speed
            } else {
                // `reduce_fan_stop_start_freq` off: long layers get no fan.
                0.0
            };
            fans.ramp(li, f)
        };
        let layer_fan = (fan_pct * 2.55).clamp(0.0, 255.0);
        b.ops[b.fan_idx] = Op::Fan(layer_fan);
        for op in &mut b.ops[b.fan_idx + 1..] {
            if let Op::Fan(f) = op
                && f.is_nan()
            {
                *f = layer_fan;
            }
        }

        // Emit.
        let mut mi = 0;
        for op in &b.ops {
            match op {
                Op::Raw(s) => body.extend_from_slice(s.as_bytes()),
                Op::Static(s) => body.extend_from_slice(s.as_bytes()),
                Op::FanResume => {
                    if fan >= 0.0 {
                        body.extend_from_slice(b"M106 S");
                        push_fixed(&mut body, fan, 2);
                        body.push(b'\n');
                    }
                }
                Op::Feature(r) => {
                    body.extend_from_slice(b"; FEATURE: ");
                    body.extend_from_slice(r.bambu_feature().as_bytes());
                    body.push(b'\n');
                }
                Op::Width(w) => {
                    body.extend_from_slice(b"; LINE_WIDTH: ");
                    let mut s = String::new();
                    format_g(*w, &mut s);
                    body.extend_from_slice(s.as_bytes());
                    body.push(b'\n');
                }
                Op::Speed(v) => {
                    let v = scaled_speed(*v, cap, cfg.slow_down_min_speed);
                    if (v - cur_f).abs() > 1e-9 || cur_f.is_nan() {
                        cur_f = v;
                        body.extend_from_slice(b"G1 F");
                        push_fixed(&mut body, v * 60.0, 3);
                        body.push(b'\n');
                    }
                }
                Op::Accel(a) => ctx.machine.push_accel(&mut body, *a),
                Op::Jerk(j) => ctx.machine.push_jerk(&mut body, *j),
                Op::AuxFan(a) => {
                    let _ = writeln!(body_str(&mut body), "M106 P2 S{}", (255.0 * *a as f64 / 100.0) as i64);
                }
                Op::Fan(f) => {
                    if (f - fan).abs() > 1e-6 || li == 0 {
                        fan = *f;
                        body.extend_from_slice(b"M106 S");
                        push_fixed(&mut body, *f, 2);
                        body.push(b'\n');
                    }
                }
                Op::Move(m) if m.arc.is_some() => {
                    let (i, j, ccw) = m.arc.unwrap_or_default();
                    body.extend_from_slice(if ccw { b"G3" } else { b"G2" });
                    if let Some(p) = m.xy {
                        body.extend_from_slice(b" X");
                        push_nm(&mut body, p.x);
                        body.extend_from_slice(b" Y");
                        push_nm(&mut body, p.y);
                    }
                    body.extend_from_slice(b" I");
                    push_fixed(&mut body, i, 3);
                    body.extend_from_slice(b" J");
                    push_fixed(&mut body, j, 3);
                    if let Some(e) = m.e {
                        body.extend_from_slice(b" E");
                        push_fixed(&mut body, e, 5);
                        stats.filament_length_mm += e;
                        add_e(&mut stats, tool, e);
                    }
                    body.push(b'\n');
                    let t = timer.times[mi];
                    mi += 1;
                    now += t;
                    match m.role {
                        Some(r) => role_time[role_index(r)] += t,
                        None => stats.travel_time_s += t,
                    }
                    timeline.push((body.len(), now as f32));
                }
                Op::Move(m) if m.spiral.is_some() => {
                    let (i, j) = m.spiral.unwrap_or_default();
                    body.extend_from_slice(b"G17\nG3 Z");
                    push_fixed(&mut body, m.z.unwrap_or(0.0), 3);
                    body.extend_from_slice(b" I");
                    push_fixed(&mut body, i, 3);
                    body.extend_from_slice(b" J");
                    push_fixed(&mut body, j, 3);
                    body.extend_from_slice(b" P1  F");
                    let f = m.f.unwrap_or(ctx.lift_speed);
                    cur_f = f;
                    push_fixed(&mut body, f * 60.0, 3);
                    body.push(b'\n');
                    let t = timer.times[mi];
                    mi += 1;
                    now += t;
                    stats.travel_time_s += t;
                    timeline.push((body.len(), now as f32));
                }
                Op::Move(m) => {
                    body.extend_from_slice(b"G1");
                    if let Some(p) = m.xy {
                        body.extend_from_slice(b" X");
                        push_nm(&mut body, p.x);
                        body.extend_from_slice(b" Y");
                        push_nm(&mut body, p.y);
                    }
                    if let Some(z) = m.z {
                        body.extend_from_slice(b" Z");
                        push_fixed(&mut body, z, 3);
                    }
                    if let Some(e) = m.e {
                        body.extend_from_slice(b" E");
                        push_fixed(&mut body, e, 5);
                        if m.role.is_some() {
                            stats.filament_length_mm += e;
                            add_e(&mut stats, tool, e);
                        }
                    }
                    if let Some(f) = m.f {
                        cur_f = f;
                        body.extend_from_slice(b" F");
                        push_fixed(&mut body, f * 60.0, 3);
                    }
                    body.push(b'\n');
                    let t = timer.times[mi];
                    mi += 1;
                    now += t;
                    match m.role {
                        Some(r) => role_time[role_index(r)] += t,
                        None => stats.travel_time_s += t,
                    }
                    timeline.push((body.len(), now as f32));
                }
                Op::CustomTime(t) => {
                    now += t;
                    stats.custom_time_s += t;
                    timeline.push((body.len(), now as f32));
                }
                Op::Tool(f) => {
                    tool = *f;
                }
                Op::ExtraE(e) => {
                    stats.filament_length_mm += e;
                    add_e(&mut stats, tool, *e);
                }
            }
        }
        let custom_in_layer: f64 = b
            .ops
            .iter()
            .map(|o| if let Op::CustomTime(t) = o { *t } else { 0.0 })
            .sum();
        stats.layer_times_s.push(layer_t + custom_in_layer);
        stats.model_time_s += layer_t;

        pos = b.pos;
        pos_known = b.pos_known;
        z = b.z;
        retracted = b.retracted;
        wipe_path = b.wipe_path;
        wipe_speed = b.wipe_speed;
        feature = b.feature;
        width = b.width;
        accel = b.accel;
        jerk = b.jerk;
    }

    // End G-code.
    set_layer(&mut vars, last, print.layers[last].print_z, top);
    let mut end = String::from("M106 S0\n");
    if ctx.machine.auxiliary_fan {
        end.push_str("M106 P2 S0\n");
    }
    if ctx.machine.bbl {
        end.push_str("M981 S0 P20000 ; close spaghetti detector\n");
    }
    end.push_str("; FEATURE: Custom\n; MACHINE_END_GCODE_START\n");
    if let Some(t) = parse(raw, "filament_end_gcode")? {
        end.push_str(&render(&t, &vars, "filament_end_gcode")?);
    }
    // The app's lower end lift is for Bambu's end G-code; another vendor's
    // stays as it is.
    let lifted = opts
        .end_lift
        .filter(|_| ctx.machine.bbl)
        .and_then(|lift| raw.str("machine_end_gcode").and_then(|src| with_end_lift(src, lift)));
    let machine_end = match &lifted {
        Some(src) => Some(
            Template::parse(src).map_err(|error| GcodeError::Template { which: "machine_end_gcode", error })?,
        ),
        None => parse(raw, "machine_end_gcode")?,
    };
    if let Some(t) = machine_end {
        end.push_str(&render(&t, &vars, "machine_end_gcode")?);
    }
    let (ex, ey) = mm(pos);
    let mut marks = Vec::new();
    let t_end = estimate_text_marked(&end, &limits, accel0, [ex, ey, z], &machine_times, Some(&mut marks));
    let base = body.len();
    timeline.extend(marks.iter().map(|&(off, t)| (base + off, (now + t) as f32)));
    body.extend_from_slice(end.as_bytes());
    now += t_end;
    stats.custom_time_s += t_end;
    timeline.push((body.len(), now as f32));

    let total = now;
    stats.total_time_s = total;
    stats.feature_times_s = ROLES
        .iter()
        .zip(role_time)
        .filter(|(_, t)| *t > 0.0)
        .map(|(r, t)| (*r, t))
        .collect();
    stats.filament_volume_mm3 = stats.filament_length_mm * cfg.filament_area();
    if stats.filament_lengths_mm.is_empty() {
        stats.filament_lengths_mm.push(stats.filament_length_mm);
    }
    stats.filament_weights_g = match &mf {
        Some(m) => stats
            .filament_lengths_mm
            .iter()
            .enumerate()
            .map(|(i, l)| l * cfg.filament_area() * m.density(i) / 1000.0)
            .collect(),
        None => vec![stats.filament_length_mm * cfg.filament_area() * cfg.filament_density / 1000.0],
    };
    stats.tool_changes = mf.as_ref().map_or(0, |m| m.changes);
    stats.filament_weight_g = stats.filament_volume_mm3 * cfg.filament_density / 1000.0;
    stats.filament_cost = stats.filament_weight_g / 1000.0 * cfg.filament_cost_per_kg;

    // --- Assemble: header, config, executable block with progress. ---------
    let mut out: Vec<u8> = Vec::with_capacity(body.len() + body.len() / 40 + 64 * 1024);
    {
        let mut h = String::with_capacity(1024);
        // Bambu's printers read the model and total time; others (Klipper's
        // and OctoPrint's estimators) Bambu's "estimated printing time".
        let times = if ctx.machine.bbl {
            format!(
                "; model printing time: {}; total estimated time: {}",
                time_dhms(total - t_start - t_end),
                time_dhms(total)
            )
        } else {
            format!("; estimated printing time (normal mode) = {}", time_dhms(total))
        };
        let _ = write!(
            h,
            "; HEADER_BLOCK_START\n; nudl {} (Bambu Studio {} compatible)\n{}\n; total layer number: {}\n; total filament length [mm] : {:.2}\n; total filament volume [cm^3] : {:.2}\n; total filament weight [g] : {:.2}\n; filament_density: {}\n; filament_diameter: {}\n; max_z_height: {:.2}\n; filament: 1\n; HEADER_BLOCK_END\n\n",
            env!("CARGO_PKG_VERSION"),
            nudl_bambu::package::BAMBU_COMPAT_VERSION,
            // Bambu's model time leaves out only the start and end G-code:
            // the timelapse is part of printing the layers.
            times,
            print.layers.len(),
            stats.filament_length_mm,
            // Bambu labels mm³ as cm³ here; the printer reads it as written.
            stats.filament_volume_mm3,
            stats.filament_weight_g,
            g(cfg.filament_density),
            g(cfg.filament_diameter),
            top,
        );
        for n in &opts.not_applied {
            h.push_str(&n.header_line());
            h.push('\n');
        }
        h.push_str("; CONFIG_BLOCK_START\n");
        if let Some(m) = &mf {
            m.header_lists(&mut h, &stats, cfg);
        }
        for (k, v) in raw.iter() {
            h.push_str("; ");
            h.push_str(k);
            h.push_str(" = ");
            config_value(v, &mut h);
            h.push('\n');
        }
        h.push_str("; CONFIG_BLOCK_END\n\n");
        // Other printers read the plate's picture from the G-code (Bambu's
        // from the package).
        if !ctx.machine.bbl {
            let mut sizes = raw.points("thumbnail_size");
            if sizes.is_empty() {
                sizes.push((50.0, 50.0));
            }
            let colour = match raw.get("filament_colour") {
                Some(serde_json::Value::Array(a)) => a.first().and_then(|v| v.as_str()).unwrap_or("#FFFFFF"),
                Some(serde_json::Value::String(s)) => s.as_str(),
                _ => "#FFFFFF",
            };
            h.push_str(&crate::thumbnail::gcode_block(print, &sizes, crate::thumbnail::parse_color(colour)));
        }
        h.push_str("; EXECUTABLE_BLOCK_START\n");
        if let Some(o) = object {
            h.push_str(&o.define());
        }
        out.extend_from_slice(h.as_bytes());
    }
    // Progress: percent done and minutes left, written whenever either changes.
    let progress = |t: f64| -> (u32, u32) {
        let p = if total > 0.0 { (100.0 * t / total).floor().clamp(0.0, 99.0) } else { 0.0 };
        // Bambu's `time_in_minutes`: int((t + 0.5) / 60), in floats.
        (p as u32, (((total - t).max(0.0) as f32 + 0.5) / 60.0) as u32)
    };
    let mut buf = itoa::Buffer::new();
    let mut put_m73 = |out: &mut Vec<u8>, (p, r): (u32, u32)| {
        out.extend_from_slice(b"M73 P");
        out.extend_from_slice(buf.format(p).as_bytes());
        out.extend_from_slice(b" R");
        out.extend_from_slice(buf.format(r).as_bytes());
        out.push(b'\n');
    };
    let mut last_pr = progress(0.0);
    put_m73(&mut out, last_pr);
    let mut cursor = 0usize;
    for &(off, t) in &timeline {
        out.extend_from_slice(&body[cursor..off]);
        cursor = off;
        let pr = progress(f64::from(t));
        if pr != last_pr {
            last_pr = pr;
            put_m73(&mut out, pr);
        }
    }
    out.extend_from_slice(&body[cursor..]);
    out.extend_from_slice(b"M73 P100 R0\n; EXECUTABLE_BLOCK_END\n\n");
    stats.line_count = memchr_count(&out);
    Ok(GcodeOutput { gcode: out, stats })
}

/// Bambu's fan rules beyond the layer-time ones (`GCodeEditor`'s
/// `change_extruder_set_fan`).
struct FanRules {
    /// Layers with the first layers' part fan (`close_fan_the_first_x_layers`,
    /// at least 1 with a ramp).
    close_first: usize,
    /// `first_x_layer_part_fan_speed`, percent.
    first_part: f64,
    /// `full_fan_speed_layer`: the part fan ramps up to it (0: none).
    full_layer: usize,
    /// `reduce_fan_stop_start_freq`: long layers keep the minimum fan.
    keep_min: bool,
    /// Auxiliary fan: `additional_cooling_fan_speed`, its first layers'
    /// speed (`first_x_layer_fan_speed`) up to
    /// `close_additional_fan_first_x_layers`, a ramp to
    /// `additional_fan_full_speed_layer`.
    aux: f64,
    aux_first: f64,
    aux_close: usize,
    aux_full: usize,
}

impl FanRules {
    fn from_raw(raw: &RawConfig, cfg: &PrintConfig) -> Self {
        let full_layer = raw.f64_or("full_fan_speed_layer", 0.0).max(0.0) as usize;
        let mut close_first = cfg.close_fan_first_layers as usize;
        if close_first == 0 && full_layer > 0 {
            close_first = 1;
        }
        Self {
            close_first,
            first_part: raw.f64_or("first_x_layer_part_fan_speed", 0.0),
            full_layer,
            keep_min: raw.bool_or("reduce_fan_stop_start_freq", true),
            aux: raw.f64_or("additional_cooling_fan_speed", 0.0),
            aux_first: raw.f64_or("first_x_layer_fan_speed", 0.0),
            aux_close: raw.f64_or("close_additional_fan_first_x_layers", 1.0).max(0.0) as usize,
            aux_full: raw.f64_or("additional_fan_full_speed_layer", 0.0).max(0.0) as usize,
        }
    }

    /// The part fan of layer `li` after the first ones, from the
    /// layer-time speed `f` (percent): ramped up to `full_fan_speed_layer`.
    fn ramp(&self, li: usize, f: f64) -> f64 {
        if li >= self.close_first && li + 1 < self.full_layer {
            let k = (li + 1 - self.close_first) as f64 / (self.full_layer - self.close_first) as f64;
            (self.first_part * (1.0 - k) + f * k + 0.5).floor().clamp(0.0, 255.0)
        } else {
            f
        }
    }

    /// The auxiliary fan of layer `li`, percent.
    fn auxiliary(&self, li: usize) -> i64 {
        if li < self.aux_close {
            self.aux_first as i64
        } else if li + 1 < self.aux_full && self.aux_full > self.aux_close {
            let k = (li + 1 - self.aux_close) as f64 / (self.aux_full - self.aux_close) as f64;
            ((self.aux_first * (1.0 - k) + self.aux * k + 0.5) as i64).clamp(0, 100)
        } else {
            self.aux as i64
        }
    }
}

/// `M106 S<0..255>` as Bambu's `set_fan` writes it.
fn push_fan(out: &mut String, value: f64) {
    out.push_str("M106 S");
    format_g(value, out);
    out.push('\n');
}

/// Bambu's `reduce_infill_retraction_mode`: Enabled always, Auto for a
/// filament of low or unknown metal stickiness, and only with sparse infill.
fn reduce_infill_retraction(raw: &RawConfig, cfg: &PrintConfig) -> bool {
    if cfg.sparse_infill_density <= 0.0 {
        return false;
    }
    match raw.str("reduce_infill_retraction_mode") {
        Some("Enabled") => true,
        Some("Disabled") => false,
        _ => matches!(raw.str("filament_metal_stickiness"), None | Some("None" | "Low")),
    }
}

/// Bounds of the printable area, mm.
fn bed_bounds(shape: &[(f64, f64)]) -> [f64; 4] {
    if shape.is_empty() {
        return [0.0, 0.0, 256.0, 256.0];
    }
    shape.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, &(x, y)| {
        [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]
    })
}

fn memchr_count(b: &[u8]) -> usize {
    b.iter().filter(|&&c| c == b'\n').count()
}

fn g(v: f64) -> String {
    let mut s = String::new();
    format_g(v, &mut s);
    s
}

fn push_str_num(s: &mut String, v: f64) {
    let mut b = Vec::with_capacity(12);
    push_comment_num(&mut b, v, 3);
    s.push_str(std::str::from_utf8(&b).unwrap_or("0"));
}

/// `write!` into a byte buffer.
fn body_str(b: &mut Vec<u8>) -> ByteWriter<'_> {
    ByteWriter(b)
}

struct ByteWriter<'a>(&'a mut Vec<u8>);

impl std::fmt::Write for ByteWriter<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

#[cfg(test)]
mod end_lift_tests {
    use super::*;

    /// The A1's end G-code: the big lift is brought down, its 2 mm drop and
    /// the 256 mm cap kept, the small lift before the wipe untouched.
    #[test]
    fn brings_the_a1_end_lift_down() {
        let src = "G1 Z{max_layer_z + 0.4} F900\n{if (max_layer_z + 100.0) < 256}\n    G1 Z{max_layer_z + 100.0} F600\n    G1 Z{max_layer_z +98.0}\n{else}\n    G1 Z256 F600\n{endif}\n";
        let out = with_end_lift(src, 15.0).unwrap();
        assert_eq!(
            out,
            "G1 Z{max_layer_z + 0.4} F900\n{if (max_layer_z + 15) < 256}\n    G1 Z{max_layer_z + 15} F600\n    G1 Z{max_layer_z + 13}\n{else}\n    G1 Z256 F600\n{endif}\n"
        );
        assert_eq!(with_end_lift("G1 Z{max_layer_z + 0.4}\n", 15.0), None);
        assert_eq!(with_end_lift("M104 S0\n", 15.0), None);
    }
}

#[cfg(test)]
mod estimate_tests {
    use super::*;

    /// Bambu's `GCodeProcessor`: a `G29` counts only inside `M622 J1`, the
    /// first `T` loads (no unload), `T1000`/`T255` cost nothing, `G28` homes.
    #[test]
    fn times_leveling_filament_changes_and_homing() {
        let raw = nudl_profile::bundled::a1_standard_pla().expect("profile").merged();
        let level = estimate_gcode_time("M622 J1\nG29 A1 X1 Y1 I1 J1\nM623\nG29 A1\n", &raw);
        assert!((level - 260.0).abs() < 1e-6, "{level}");
        let tools = estimate_gcode_time("T1000\nT0\nT0\nT255\nT1\n", &raw);
        assert!((tools - (25.0 + 29.0 + 25.0)).abs() < 1e-6, "{tools}");
        let home = estimate_gcode_time("G1 X100 F6000\nG28 X\n", &raw);
        let there = estimate_gcode_time("G1 X100 F6000\nG1 X0\n", &raw);
        assert!((home - there).abs() < 1e-6 && home > 1.0, "{home} {there}");
    }
}
