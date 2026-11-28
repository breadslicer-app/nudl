//! What the G-code writer does differently per printer, as Bambu Studio's
//! `GCode.cpp` / `GCodeWriter.cpp` decide it: whether the printer is one of
//! Bambu Lab's (`Print::is_BBL_Printer`: its `printer_model` starts with
//! "Bambu Lab") and its firmware's `gcode_flavor`.
//!
//! Bambu Lab printers get Bambu's own commands (spaghetti detector `M981`,
//! power-loss recovery `M1003`, object labels `M624`/`M625`) and the header
//! Bambu's firmware reads. Every other printer gets plain G-code for its
//! flavor: machine limits (`M201`-`M205`) only for Marlin, accelerations as
//! its firmware takes them (`M204 S`, `M204 P`, Klipper's
//! `SET_VELOCITY_LIMIT`), the profile's jerk per feature, nozzle
//! temperatures as `M104`/`M109` (RepRapFirmware: `G10` + `M116`), the
//! first-layer temperatures when the start G-code does not set them, and
//! the thumbnail as a `; thumbnail begin` block.

use nudl_engine::Role;
use nudl_profile::RawConfig;

/// Bambu's `GCodeFlavor`, from `gcode_flavor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    /// `marlin`: Bambu's "Marlin (legacy)" (Bambu's printers too).
    MarlinLegacy,
    /// `marlin2`: upstream Marlin 2 (separate travel acceleration).
    Marlin2,
    Klipper,
    RepRapFirmware,
    /// Anything else nudl does not write specially (treated as legacy
    /// Marlin, without machine limits).
    Other,
}

impl Flavor {
    #[must_use]
    pub fn parse(s: Option<&str>) -> Self {
        match s.unwrap_or("marlin") {
            "marlin" => Self::MarlinLegacy,
            "marlin2" => Self::Marlin2,
            "klipper" => Self::Klipper,
            "reprapfirmware" => Self::RepRapFirmware,
            _ => Self::Other,
        }
    }

    /// Marlin's machine envelope (`M201`-`M205` at the start), and the
    /// estimator reads the profile's limits (Klipper too, without them in
    /// the file).
    #[must_use]
    pub fn is_marlin(self) -> bool {
        matches!(self, Self::MarlinLegacy | Self::Marlin2)
    }

    /// Firmwares whose limits Bambu's writer clamps accelerations and jerk
    /// to, and whose limits its time estimate uses (`GCodeWriter::
    /// apply_print_config`, `GCodeProcessor::apply_config`).
    #[must_use]
    pub fn uses_machine_limits(self) -> bool {
        matches!(self, Self::MarlinLegacy | Self::Marlin2 | Self::Klipper)
    }
}

/// The printer as the writer sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    /// One of Bambu Lab's printers (`printer_model` starts with "Bambu Lab").
    pub bbl: bool,
    pub flavor: Flavor,
    /// `printer_structure` is `i3` (a bed slinger): Bambu's "traditional"
    /// timelapse goes between an island's walls and its infill; on others
    /// at the layer change.
    pub i3: bool,
    /// Lifts (z-hop) only happen with the nozzle between these heights
    /// (`retract_lift_above`, `retract_lift_below`, Bambu's `lazy_lift`).
    pub lift_above: f64,
    pub lift_below: f64,
    /// Share of the retraction done before a wipe (`retract_before_wipe`).
    pub before_wipe: f64,
    /// Accelerations are clamped to this (`machine_max_acceleration_extruding`
    /// on Marlin and Klipper), 0 = none.
    pub max_accel: f64,
    /// Jerk is clamped to this (min of `machine_max_jerk_x/y`), 0 = none.
    pub max_jerk: f64,
    /// Per-feature jerk, non-Bambu printers with `default_jerk` > 0.
    pub jerk: Option<Jerk>,
    /// Klipper's `accel_to_decel_enable` / `accel_to_decel_factor` (%).
    pub accel_to_decel: Option<f64>,
    /// `auxiliary_fan`: the end turns `M106 P2` off too.
    pub auxiliary_fan: bool,
}

/// Bambu's per-feature jerk options (0 = use `default_jerk`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Jerk {
    pub default: f64,
    pub initial_layer: f64,
    pub outer_wall: f64,
    pub inner_wall: f64,
    pub infill: f64,
    pub top_surface: f64,
    pub travel: f64,
}

/// The first entry of option `key` as a number.
fn first(raw: &RawConfig, key: &str, default: f64) -> f64 {
    raw.f64_or(key, default)
}

impl Machine {
    #[must_use]
    pub fn from_raw(raw: &RawConfig) -> Self {
        let bbl = raw.str("printer_model").is_some_and(|m| m.starts_with("Bambu Lab"));
        let flavor = Flavor::parse(raw.str("gcode_flavor"));
        let limited = flavor.uses_machine_limits();
        let jerk = (first(raw, "default_jerk", 0.0) > 0.0 && !bbl).then(|| Jerk {
            default: first(raw, "default_jerk", 0.0),
            initial_layer: first(raw, "initial_layer_jerk", 0.0),
            outer_wall: first(raw, "outer_wall_jerk", 0.0),
            inner_wall: first(raw, "inner_wall_jerk", 0.0),
            infill: first(raw, "infill_jerk", 0.0),
            top_surface: first(raw, "top_surface_jerk", 0.0),
            travel: first(raw, "travel_jerk", 0.0),
        });
        Self {
            bbl,
            flavor,
            i3: raw.str("printer_structure") == Some("i3"),
            lift_above: first(raw, "retract_lift_above", 0.0),
            lift_below: first(raw, "retract_lift_below", f64::INFINITY),
            before_wipe: (raw.f64_or("retract_before_wipe", 0.0) / 100.0).clamp(0.0, 1.0),
            max_accel: if limited { first(raw, "machine_max_acceleration_extruding", 0.0).round() } else { 0.0 },
            max_jerk: if limited {
                first(raw, "machine_max_jerk_x", 0.0).min(first(raw, "machine_max_jerk_y", 0.0)).round()
            } else {
                0.0
            },
            jerk,
            accel_to_decel: (flavor == Flavor::Klipper && raw.bool_or("accel_to_decel_enable", false))
                .then(|| raw.f64_or("accel_to_decel_factor", 50.0)),
            auxiliary_fan: raw.bool_or("auxiliary_fan", false),
        }
    }

    /// Whether a lift may happen with the nozzle at `z` (Bambu's
    /// `retract_lift_above <= z <= retract_lift_below`).
    #[must_use]
    pub fn lift_at(&self, z: f64) -> bool {
        z >= self.lift_above && z <= self.lift_below
    }

    /// An acceleration as written: rounded and clamped to the machine's.
    #[must_use]
    pub fn accel(&self, a: f64) -> f64 {
        let a = (a + 0.5).floor();
        if self.max_accel > 0.0 && a > self.max_accel { self.max_accel } else { a }
    }

    /// The acceleration command (Bambu's `set_acceleration_impl`).
    pub fn push_accel(&self, out: &mut Vec<u8>, a: f64) {
        let mut b = itoa::Buffer::new();
        let a = a as i64;
        match self.flavor {
            Flavor::RepRapFirmware | Flavor::Marlin2 => out.extend_from_slice(b"M204 P"),
            Flavor::Klipper if self.accel_to_decel.is_some() => {
                let f = self.accel_to_decel.unwrap_or(50.0);
                out.extend_from_slice(b"SET_VELOCITY_LIMIT ACCEL_TO_DECEL=");
                let mut s = String::new();
                nudl_bambu::template::format_g(a as f64 * f / 100.0, &mut s);
                out.extend_from_slice(s.as_bytes());
                out.extend_from_slice(b"\nM204 S");
            }
            _ => out.extend_from_slice(b"M204 S"),
        }
        out.extend_from_slice(b.format(a).as_bytes());
        out.push(b'\n');
    }

    /// The jerk of an extrusion of `role` (`GCode::_extrude`), clamped.
    #[must_use]
    pub fn extrusion_jerk(&self, role: Role, first_layer: bool) -> Option<f64> {
        let j = self.jerk?;
        let v = if first_layer && j.initial_layer > 0.0 {
            j.initial_layer
        } else if j.outer_wall > 0.0 && role == Role::OuterWall {
            j.outer_wall
        } else if j.inner_wall > 0.0 && role == Role::InnerWall {
            j.inner_wall
        } else if j.infill > 0.0 && is_infill(role) {
            j.infill
        } else if j.top_surface > 0.0 && role == Role::TopSurface {
            j.top_surface
        } else {
            j.default
        };
        Some(self.clamp_jerk(v))
    }

    /// The jerk of a travel (`GCode::travel_to`), if Bambu sets one.
    #[must_use]
    pub fn travel_jerk(&self, first_layer: bool) -> Option<f64> {
        let j = self.jerk?;
        if first_layer {
            (j.initial_layer > 0.0).then(|| self.clamp_jerk(j.initial_layer))
        } else {
            (j.travel > 0.0).then(|| self.clamp_jerk(j.travel))
        }
    }

    fn clamp_jerk(&self, j: f64) -> f64 {
        if self.max_jerk > 0.0 && j > self.max_jerk { self.max_jerk } else { j }
    }

    /// The jerk command (`set_jerk_xy`).
    pub fn push_jerk(&self, out: &mut Vec<u8>, j: f64) {
        let mut s = String::new();
        nudl_bambu::template::format_g(j, &mut s);
        if self.flavor == Flavor::Klipper {
            out.extend_from_slice(b"SET_VELOCITY_LIMIT SQUARE_CORNER_VELOCITY=");
            out.extend_from_slice(s.as_bytes());
        } else {
            out.extend_from_slice(b"M205 X");
            out.extend_from_slice(s.as_bytes());
            out.extend_from_slice(b" Y");
            out.extend_from_slice(s.as_bytes());
        }
        out.push(b'\n');
    }

    /// A nozzle temperature command (`GCodeWriter::set_temperature`, one
    /// extruder).
    #[must_use]
    pub fn nozzle_temp(&self, t: f64, wait: bool) -> String {
        let t = t.round() as i64;
        match (self.flavor, wait) {
            (Flavor::RepRapFirmware, true) => {
                format!("G10 S{t} ; set nozzle temperature\nM116 ; wait for temperature to be reached\n")
            }
            (Flavor::RepRapFirmware, false) => format!("G10 S{t} ; set nozzle temperature\n"),
            (_, true) => format!("M109 S{t} ; set nozzle temperature and wait for it to be reached\n"),
            (_, false) => format!("M104 S{t} ; set nozzle temperature\n"),
        }
    }

    /// A bed temperature command (`GCodeWriter::set_bed_temperature`).
    #[must_use]
    pub fn bed_temp(t: f64, wait: bool) -> String {
        let t = t.round() as i64;
        if wait {
            format!("M190 S{t} ; set bed temperature and wait for it to be reached\n")
        } else {
            format!("M140 S{t} ; set bed temperature\n")
        }
    }
}

/// Bambu's `is_infill`: sparse and solid infill (not the top surface).
fn is_infill(role: Role) -> bool {
    matches!(role, Role::SparseInfill | Role::SolidInfill | Role::BottomSurface)
}

/// Whether custom G-code `text` sets a temperature with `M<a>` or `M<b>`:
/// Bambu's `custom_gcode_sets_temperature`. `Some(temp)` when it does, with
/// the last `S` value read (RepRapFirmware's `G10 S..` too, when `g10`).
#[must_use]
pub fn sets_temperature(text: &str, a: u32, b: u32, g10: bool) -> Option<Option<i64>> {
    let mut set = false;
    let mut temp = None;
    for line in text.lines() {
        let code = line.trim_start_matches([' ', '\t']);
        let code = code.split(';').next().unwrap_or("");
        let (is_g, rest) = match code.as_bytes().first() {
            Some(b'M') => (false, &code[1..]),
            Some(b'G') if g10 => (true, &code[1..]),
            _ => continue,
        };
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let Ok(n) = rest[..digits].parse::<u32>() else { continue };
        if (is_g && n != 10) || (!is_g && n != a && n != b) {
            continue;
        }
        set |= !is_g;
        if let Some(t) = rest[digits..].split_ascii_whitespace().find_map(|w| w.strip_prefix('S')?.parse::<i64>().ok()) {
            temp = Some(t);
        }
    }
    set.then_some(temp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperature_in_custom_gcode() {
        assert_eq!(sets_temperature("G28\nM104 S150 ; warm\n", 104, 109, false), Some(Some(150)));
        assert_eq!(sets_temperature("PRINT_START EXTRUDER=220\n", 104, 109, false), None);
        assert_eq!(sets_temperature("M1040 S2\n", 104, 109, false), None);
        assert_eq!(sets_temperature("  M190 S60\n", 140, 190, false), Some(Some(60)));
        assert_eq!(sets_temperature("M109 S[nozzle_temperature]\n", 104, 109, false), Some(None));
    }

    #[test]
    fn flavors_and_limits() {
        let mut raw = RawConfig::default();
        raw.set_text("printer_model", "Creality Ender-3 V2");
        raw.set_text("gcode_flavor", "klipper");
        raw.set_text("machine_max_acceleration_extruding", "500");
        raw.set_text("default_jerk", "8");
        raw.set_text("machine_max_jerk_x", "10");
        raw.set_text("machine_max_jerk_y", "10");
        let m = Machine::from_raw(&raw);
        assert!(!m.bbl);
        assert_eq!(m.accel(700.0), 500.0);
        assert_eq!(m.extrusion_jerk(Role::OuterWall, false), Some(8.0));
        let mut out = Vec::new();
        m.push_jerk(&mut out, 8.0);
        assert_eq!(out, b"SET_VELOCITY_LIMIT SQUARE_CORNER_VELOCITY=8\n");
        raw.set_text("printer_model", "Bambu Lab A1");
        raw.set_text("gcode_flavor", "marlin");
        let a1 = Machine::from_raw(&raw);
        assert!(a1.bbl && a1.jerk.is_none());
    }
}
