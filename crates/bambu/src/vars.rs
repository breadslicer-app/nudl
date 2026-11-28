//! The variables Bambu Studio's G-code generator adds to the print options
//! before rendering the custom G-code templates (`GCode::_do_export`).

use nudl_profile::RawConfig;

use crate::template::Vars;

/// What the templates need to know about the plate being printed.
#[derive(Clone, Debug, PartialEq)]
pub struct PlateInfo {
    /// XY bounds of the whole print (the objects' footprint), mm. Bambu
    /// passes these as `first_layer_print_min`/`_size`: the A1 levels the bed
    /// over this area.
    pub print_min: (f64, f64),
    pub print_max: (f64, f64),
    /// Bounds of the first layer's extrusions, mm (for
    /// `first_layer_center_no_wipe_tower`, where the timelapse parks).
    pub first_layer_min: (f64, f64),
    pub first_layer_max: (f64, f64),
    pub total_layer_count: usize,
    /// Top of the last layer, mm.
    pub max_print_z: f64,
    /// Bambu's name of the build plate: "Textured PEI Plate", "Cool Plate", ...
    pub curr_bed_type: String,
}

/// Option prefix of the bed temperature of a plate, by Bambu's plate name.
#[must_use]
pub fn bed_temp_key(curr_bed_type: &str) -> &'static str {
    match curr_bed_type {
        "Cool Plate" => "cool_plate_temp",
        "Engineering Plate" => "eng_plate_temp",
        "High Temp Plate" => "hot_plate_temp",
        "Supertack Plate" | "Cool Plate (SuperTack)" => "supertack_plate_temp",
        "Textured Cool Plate" => "textured_cool_plate_temp",
        _ => "textured_plate_temp",
    }
}

/// Slic3r's extruded volume per mm of a line, mm³/mm.
fn mm3_per_mm(width: f64, height: f64) -> f64 {
    height * (width - height * (1.0 - std::f64::consts::FRAC_PI_4))
}

fn ints(raw: &RawConfig, key: &str) -> Vec<i64> {
    floats(raw, key).into_iter().map(|f| f.round() as i64).collect()
}

fn floats(raw: &RawConfig, key: &str) -> Vec<f64> {
    match raw.get(key) {
        Some(serde_json::Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_str()?.trim_end_matches('%').parse().ok())
            .collect(),
        Some(serde_json::Value::String(s)) => {
            s.trim_end_matches('%').parse().map(|f| vec![f]).unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

fn line_width(raw: &RawConfig, key: &str, nozzle: f64) -> f64 {
    let lw = raw.f64_or_percent_of("line_width", nozzle, nozzle * 1.05);
    match raw.f64_or_percent_of(key, nozzle, 0.0) {
        w if w > 0.0 => w,
        _ if lw > 0.0 => lw,
        _ => nozzle * 1.05,
    }
}

/// Volumetric speed of the outer wall (mm³/s), capped by the filament's
/// maximum, as Bambu passes it to the start G-code for the flow calibration.
#[must_use]
pub fn outer_wall_volumetric_speed(raw: &RawConfig) -> f64 {
    let nozzle = raw.f64_or("nozzle_diameter", 0.4);
    let w = line_width(raw, "outer_wall_line_width", nozzle);
    let h = raw.f64_or("layer_height", 0.2);
    let v = raw.f64_or("outer_wall_speed", 0.0) * mm3_per_mm(w, h);
    let max = raw.f64_or("filament_max_volumetric_speed", 0.0);
    if max > 0.0 && v > max { max } else { v }
}

/// The options of `raw` plus the values Bambu computes for the start G-code.
/// Defaults are filled in for options the templates use that a bare profile
/// does not carry (`spiral_mode`, `print_sequence`, ...).
#[must_use]
pub fn start_vars(raw: &RawConfig, plate: &PlateInfo) -> Vars {
    let mut v = Vars::from_config(raw);
    v.set_current_extruder(0);

    // Options a profile may lack; these are Bambu's defaults.
    for (k, d) in [
        ("spiral_mode", "0"),
        ("print_sequence", "by layer"),
        ("support_air_filtration", "0"),
        ("timelapse_type", "0"),
    ] {
        v.default_str(k, d);
    }
    if !v.contains("activate_air_filtration") {
        v.set_bools("activate_air_filtration", &[false]);
    }

    for k in [
        "current_extruder",
        "initial_extruder",
        "initial_tool",
        "initial_no_support_extruder",
        "initial_no_support_tool",
        "initial_extruder_id",
        "initial_no_support_extruder_id",
        "initial_no_support_filament_id",
        "current_object_idx",
        "current_extruder_id",
        "previous_extruder",
        "next_extruder",
        "layer_num",
    ] {
        v.set_int(k, 0);
    }
    v.set_int("initial_no_support_hotend", -1);
    v.set_int("total_layer_count", plate.total_layer_count as i64);
    v.set_int("total_toolchanges", 0);
    v.set_bool("has_wipe_tower", false);
    v.set_bool("has_wipe_tower_this_layer", false);
    v.set_float("layer_z", 0.0);
    v.set_float("max_layer_z", 0.0);
    v.set_int("max_print_z", plate.max_print_z.ceil() as i64);
    v.set_str("curr_bed_type", &plate.curr_bed_type);

    let (lo, hi) = (plate.print_min, plate.print_max);
    v.set_floats("first_layer_print_min", &[lo.0, lo.1]);
    v.set_floats("first_layer_print_max", &[hi.0, hi.1]);
    v.set_floats("first_layer_print_size", &[hi.0 - lo.0, hi.1 - lo.1]);
    let (flo, fhi) = (plate.first_layer_min, plate.first_layer_max);
    v.set_floats(
        "first_layer_center_no_wipe_tower",
        &[(flo.0 + fhi.0) / 2.0, (flo.1 + fhi.1) / 2.0],
    );

    let bed = raw.points("printable_area");
    if !bed.is_empty() {
        let (mut bx0, mut by0, mut bx1, mut by1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (x, y) in &bed {
            bx0 = bx0.min(*x);
            by0 = by0.min(*y);
            bx1 = bx1.max(*x);
            by1 = by1.max(*y);
        }
        v.set_floats("print_bed_min", &[bx0, by0]);
        v.set_floats("print_bed_max", &[bx1, by1]);
        v.set_floats("print_bed_size", &[bx1 - bx0, by1 - by0]);
    }

    // The head-wrap zone: does the print's footprint reach it?
    let zone = raw.points("head_wrap_detect_zone");
    let in_zone = if zone.is_empty() {
        false
    } else {
        let zx0 = zone.iter().map(|p| p.0).fold(f64::MAX, f64::min);
        let zy0 = zone.iter().map(|p| p.1).fold(f64::MAX, f64::min);
        let zx1 = zone.iter().map(|p| p.0).fold(f64::MIN, f64::max);
        let zy1 = zone.iter().map(|p| p.1).fold(f64::MIN, f64::max);
        let (px0, py0) = (lo.0.min(flo.0), lo.1.min(flo.1));
        let (px1, py1) = (hi.0.max(fhi.0), hi.1.max(fhi.1));
        px0 < zx1 && px1 > zx0 && py0 < zy1 && py1 > zy0
    };
    v.set_bool("in_head_wrap_detect_zone", in_zone);

    // Bed temperatures of the chosen plate.
    let key = bed_temp_key(&plate.curr_bed_type);
    let bed_temps = ints(raw, key);
    let mut first = ints(raw, &format!("{key}_initial_layer"));
    if first.is_empty() {
        first.clone_from(&bed_temps);
    }
    if !bed_temps.is_empty() {
        v.set_ints("bed_temperature", &bed_temps);
    }
    if !first.is_empty() {
        v.set_ints("bed_temperature_initial_layer", &first);
        v.set_ints("first_layer_bed_temperature", &first);
        v.set_int("bed_temperature_initial_layer_single", first[0]);
    }
    v.set_bool("bbl_bed_temperature_gcode", false);
    v.set_str("bed_temperature_initial_layer_vector", "");
    // The hottest chamber any filament asks for; the coolest vitrification.
    let chamber = ints(raw, "chamber_temperatures").into_iter().max().unwrap_or(0);
    v.set_ints("chamber_temperature", &[chamber]);
    v.set_int("overall_chamber_temperature", chamber);
    if let Some(t) = ints(raw, "temperature_vitrification").into_iter().min() {
        v.set_int("min_vitrification_temperature", t);
    }
    // Bambu's "hold the chamber for a flat print": only a print no taller
    // than its first layer (and wider than most of the bed) holds it; nudl
    // does not size the first layer here, so it never does.
    v.set_bool("hold_chamber_temp_for_flat_print", false);
    v.set_float("first_layer_area_sum", 0.0);

    let nozzle_first = ints(raw, "nozzle_temperature_initial_layer");
    if !nozzle_first.is_empty() {
        v.set_ints("first_layer_temperature", &nozzle_first);
    }
    v.set_int("max_print_height", raw.f64_or("printable_height", 256.0).round() as i64);
    v.set_float("z_offset", 0.0);
    v.set_str("plate_name", "");
    v.set_bool(
        "is_all_bbl_filament",
        raw.str("filament_vendor") == Some("Bambu Lab"),
    );
    v.set_float("wipe_tower_center_pos_x", 0.0);
    v.set_float("wipe_tower_center_pos_y", 0.0);
    v.set_bool("wipe_tower_center_pos_valid", false);
    v.set_bool("has_tpu_in_first_layer", raw.str("filament_type") == Some("TPU"));

    let exhaust: Vec<i64> = floats(raw, "during_print_exhaust_fan_speed")
        .iter()
        .map(|f| (f / 100.0 * 255.0) as i64)
        .collect();
    v.set_ints(
        "during_print_exhaust_fan_speed_num",
        if exhaust.is_empty() { &[0] } else { &exhaust },
    );
    v.set_float("outer_wall_volumetric_speed", outer_wall_volumetric_speed(raw));

    // Flush speed and temperature: the filament's own, or its max volumetric
    // speed and the top of its temperature range.
    let max_vol = floats(raw, "filament_max_volumetric_speed");
    let mut flush_v = floats(raw, "filament_flush_volumetric_speed");
    if flush_v.is_empty() {
        flush_v = vec![0.0; max_vol.len().max(1)];
    }
    for (i, s) in flush_v.iter_mut().enumerate() {
        if *s == 0.0 {
            *s = max_vol.get(i).or(max_vol.first()).copied().unwrap_or(0.0);
        }
    }
    v.set_floats("flush_volumetric_speeds", &flush_v);
    let high = ints(raw, "nozzle_temperature_range_high");
    let mut flush_t = ints(raw, "filament_flush_temp");
    if flush_t.is_empty() {
        flush_t = vec![0; high.len().max(1)];
    }
    for (i, t) in flush_t.iter_mut().enumerate() {
        if *t == 0 {
            *t = high.get(i).or(high.first()).copied().unwrap_or(0);
        }
    }
    v.set_ints("flush_temperatures", &flush_t);
    if !v.contains("long_retractions_when_cut") {
        v.set_bools("long_retractions_when_cut", &[false]);
    }
    if !v.contains("retraction_distances_when_cut") {
        v.set_floats("retraction_distances_when_cut", &[18.0]);
    }
    v
}

/// Sets the per-layer variables of the layer-change and timelapse templates.
pub fn set_layer(v: &mut Vars, layer_num: usize, layer_z: f64, max_layer_z: f64) {
    v.set_int("layer_num", layer_num as i64);
    v.set_float("layer_z", layer_z);
    v.set_float("max_layer_z", max_layer_z);
}
