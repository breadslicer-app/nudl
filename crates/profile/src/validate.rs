//! Bambu Studio's checks before slicing (`Print::validate`, `Print.cpp`)
//! that apply to a printer with one extruder, and the nozzle hardness check
//! it makes before sending (`SelectMachine.cpp`). Where Bambu refuses to
//! slice, so does nudl, with Bambu's reason ([`Refusal`]); its warnings are
//! [`PrintWarning`]s. Both say in English what Bambu says; the app shows its
//! own translation of each variant.

use crate::unsupported::Plate;
use crate::{BedType, RawConfig};

/// Why Bambu Studio would not slice this plate.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// Spiral vase with several objects printed layer by layer.
    SpiralSeveralObjects,
    /// Spiral vase with an object of several filaments or regions.
    SpiralSeveralMaterials,
    /// Smooth timelapse with several objects printed one by one.
    SmoothTimelapseByObject,
    /// `layer_height` or `initial_layer_print_height` above the nozzle.
    LayerAboveNozzle { key: &'static str },
    /// A line width not above the layer height.
    LineTooThin { key: &'static str },
    /// A line width above 2.5 nozzles.
    LineTooWide { key: &'static str },
    /// Filament diameters more than 10% apart with a prime tower.
    TowerFilamentDiameters,
    /// A prime tower with absolute extrusion.
    TowerAbsoluteE,
    /// A prime tower with ooze prevention.
    TowerOozePrevention,
    /// The plate type has no bed temperature for a filament (it is 0).
    BedTypeFilament { bed: BedType, filament: usize },
    /// High- and low-temperature filaments together.
    HighLowTemperatures,
    /// An object's own layer height (or one of its layer ranges', `key`
    /// `layer_config_ranges`) is not above 0 (Bambu's config `validate`:
    /// "invalid value").
    ObjectLayerHeight { object: String, key: &'static str, value: f64 },
    /// An object's own layer height (or a layer range's) above the nozzle.
    ObjectLayerAboveNozzle { object: String, key: &'static str, value: f64 },
    /// Objects of different layer heights with a prime tower (Bambu: "The
    /// prime tower requires that all objects have the same layer heights").
    TowerLayerHeights { object: String },
    /// Objects that print nothing (Bambu: "The following object(s) have
    /// empty initial layer and can't be printed").
    ObjectsPrintNothing { objects: String },
    /// Organic tree support on an object whose layer ranges change its layer
    /// heights (Bambu: "Variable layer height is not supported with Organic
    /// supports."); `nudl_engine::organic_tree_on_variable_layers` is the
    /// condition.
    OrganicVariableLayers { object: String },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SpiralSeveralObjects => {
                f.write_str("Please select \"By object\" print sequence to print multiple objects in spiral vase mode.")
            }
            Self::SpiralSeveralMaterials => {
                f.write_str("The spiral vase mode does not work when an object contains more than one materials.")
            }
            Self::SmoothTimelapseByObject => {
                f.write_str("Smooth mode of timelapse is not supported when \"by object\" sequence is enabled.")
            }
            Self::LayerAboveNozzle { key } => write!(f, "Layer height cannot exceed nozzle diameter ({key})"),
            Self::LineTooThin { key } => write!(f, "Too small line width ({key})"),
            Self::LineTooWide { key } => write!(f, "Too large line width ({key})"),
            Self::TowerFilamentDiameters => f.write_str(
                "Different nozzle diameters and different filament diameters is not allowed when prime tower is enabled.",
            ),
            Self::TowerAbsoluteE => f.write_str(
                "The Wipe Tower is currently only supported with the relative extruder addressing (use_relative_e_distances=1).",
            ),
            Self::TowerOozePrevention => f.write_str("Ooze prevention is currently not supported with the prime tower enabled."),
            Self::BedTypeFilament { bed, filament } => {
                write!(f, "Plate 1: {} does not support filament {filament}", bed.bambu_name())
            }
            Self::HighLowTemperatures => f.write_str(
                "Printing high-temp and low-temp filaments together may cause nozzle clogging or printer damage.",
            ),
            Self::ObjectLayerHeight { object, key, value } => write!(f, "{object}: invalid value {value} ({key})"),
            Self::ObjectLayerAboveNozzle { object, key, value } => {
                write!(f, "{object}: Layer height cannot exceed nozzle diameter ({key} = {value})")
            }
            Self::TowerLayerHeights { object } => {
                write!(f, "The prime tower requires that all objects have the same layer heights ({object})")
            }
            Self::ObjectsPrintNothing { objects } => {
                write!(f, "The following object(s) print nothing and can't be printed: {objects}")
            }
            Self::OrganicVariableLayers { object } => {
                write!(f, "{object}: Variable layer height is not supported with Organic supports.")
            }
        }
    }
}

impl std::error::Error for Refusal {}

/// What Bambu Studio warns about but slices.
#[derive(Clone, Debug, PartialEq)]
pub enum PrintWarning {
    /// `precise_outer_wall` with walls not inner/outer: Bambu ignores it.
    PreciseOuterWallIgnored,
    /// High- and mid-temperature filaments together.
    HighMidTemperatures,
    /// Mid- and low-temperature filaments together.
    MidLowTemperatures,
    /// A filament harder on the nozzle than the nozzle (`required_nozzle_HRC`
    /// above the nozzle type's hardness).
    NozzleTooSoft { filament: String, nozzle: String },
    /// An object's own layer height (or a layer range's) outside the
    /// printer's `min_layer_height`..`max_layer_height` (Bambu's settings
    /// warn and slice it as asked).
    LayerHeightOutsideLimits { object: String, value: f64, min: f64, max: f64 },
}

impl std::fmt::Display for PrintWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PreciseOuterWallIgnored => {
                f.write_str("Precise outer wall will be ignored unless the order of walls is set to inner/outer")
            }
            Self::HighMidTemperatures => f.write_str(
                "Printing high-temp and mid-temp filaments together may cause nozzle clogging or printer damage.",
            ),
            Self::MidLowTemperatures => f.write_str(
                "Printing mid-temp and low-temp filaments together may cause nozzle clogging or printer damage.",
            ),
            Self::NozzleTooSoft { filament, nozzle } => write!(
                f,
                "The hardness of current material ({filament}) exceeds the hardness of the nozzle ({nozzle}). It may cause nozzle wear, leading to material leakage and unstable flow. Please exercise caution when using it."
            ),
            Self::LayerHeightOutsideLimits { object, value, min, max } => write!(
                f,
                "{object}: layer height {value} exceeds the limit in Printer Settings -> Extruder -> Layer height limits ({min} to {max}), this may cause printing quality issues."
            ),
        }
    }
}

/// The printer's nozzle and layer height limits, mm: `(nozzle, min, max)`,
/// as Bambu reads them (`min_layer_height_from_nozzle`: 0 is 0.07, at least
/// 0.01; `max_layer_height_from_nozzle`: 0 is 3/4 of the nozzle).
#[must_use]
pub fn layer_limits(raw: &RawConfig) -> (f64, f64, f64) {
    let first = |k: &str| entries(raw, k).first().and_then(|s| number(s));
    let nozzle = first("nozzle_diameter").unwrap_or(0.4);
    let min = match first("min_layer_height") {
        Some(m) if m > 0.0 => m.max(0.01),
        _ => 0.07,
    };
    let max = match first("max_layer_height") {
        Some(m) if m > 0.0 => m,
        _ => 0.75 * nozzle,
    }
    .max(min);
    (nozzle, min, max)
}

/// Bambu's checks of an object's own layer height (`layer_height`, when
/// it sets one) and its layer ranges' heights: not above 0 or above the
/// nozzle is refused (its config `validate` and `Print::validate`), outside
/// the printer's limits is warned about (its settings dialog) and sliced
/// as asked. `object` names it in the message.
///
/// # Errors
///
/// [`Refusal::ObjectLayerHeight`] or [`Refusal::ObjectLayerAboveNozzle`].
pub fn validate_object_layers(
    raw: &RawConfig,
    object: &str,
    layer_height: Option<f64>,
    ranges: &[f64],
) -> Result<Vec<PrintWarning>, Refusal> {
    const EPSILON: f64 = 1e-4;
    let (nozzle, min, max) = layer_limits(raw);
    let mut warnings = Vec::new();
    let all = layer_height.map(|h| ("layer_height", h)).into_iter().chain(ranges.iter().map(|&h| ("layer_config_ranges", h)));
    for (key, value) in all {
        if value.is_nan() || value <= 0.0 {
            return Err(Refusal::ObjectLayerHeight { object: object.to_owned(), key, value });
        }
        if value > nozzle + EPSILON {
            return Err(Refusal::ObjectLayerAboveNozzle { object: object.to_owned(), key, value });
        }
        if value < min - EPSILON || value > max + EPSILON {
            let w = PrintWarning::LayerHeightOutsideLimits { object: object.to_owned(), value, min, max };
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
    }
    Ok(warnings)
}

/// Bambu's filament groups by temperature (`resources/info/filament_info.json`
/// of 02.07).
const HIGH_TEMP: &[&str] = &[
    "ABS", "ASA", "ASA-CF", "PC", "PA", "PA-CF", "PA-GF", "PA6-CF", "PET-CF", "PPS", "PPS-CF", "PPA-CF", "PPA-GF", "ABS-GF",
    "ASA-AERO",
];
const LOW_TEMP: &[&str] = &["PLA", "TPU", "TPU-AMS", "PLA-CF", "PLA-AERO", "PVA", "BVOH", "PCTG", "PETG", "PETG-CF"];
const MID_TEMP: &[&str] = &["HIPS", "PE", "PP", "EVA", "PE-CF", "PP-CF", "PP-GF", "PHA"];

/// Hardness of each nozzle type (`resources/info/nozzle_info.json`).
const NOZZLE_HRC: &[(&str, i64, &str)] = &[
    ("hardened_steel", 55, "Hardened Steel"),
    ("stainless_steel", 20, "Stainless Steel"),
    ("tungsten_carbide", 85, "Tungsten Carbide"),
    ("brass", 2, "Brass"),
    ("E3D", 55, "E3D"),
];

/// Every entry of a per-filament option (one for a plain value).
fn entries(raw: &RawConfig, key: &str) -> Vec<String> {
    match raw.get(key) {
        Some(serde_json::Value::Array(a)) => a.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).collect(),
        Some(serde_json::Value::String(s)) => vec![s.clone()],
        Some(v) => vec![v.to_string()],
        None => Vec::new(),
    }
}

fn number(s: &str) -> Option<f64> {
    s.trim().trim_end_matches('%').parse().ok()
}

/// The first `n` filaments' entries of `key` (the last entry repeats).
fn per_filament(raw: &RawConfig, key: &str, n: usize) -> Vec<String> {
    let all = entries(raw, key);
    (0..n.max(1)).filter_map(|i| all.get(i).or(all.last()).cloned()).collect()
}

/// Bambu's checks on `raw` for `plate` printed on `bed`: `Err` when Bambu
/// refuses to slice, else its warnings.
///
/// # Errors
///
/// The first [`Refusal`] Bambu would give, in its order.
pub fn validate(raw: &RawConfig, bed: BedType, plate: &Plate) -> Result<Vec<PrintWarning>, Refusal> {
    let on = |k: &str| raw.bool_or(k, false);
    let filaments = plate.filaments.max(1);
    let mut warnings = Vec::new();

    // Filaments of different temperatures (check_multi_filament_valid; the
    // CLI's and the app's default refuse high with low).
    if filaments > 1 {
        let types = per_filament(raw, "filament_type", filaments);
        let has = |group: &[&str]| types.iter().any(|t| group.contains(&t.as_str()));
        let (high, low, mid) = (has(HIGH_TEMP), has(LOW_TEMP), has(MID_TEMP));
        if high && low {
            return Err(Refusal::HighLowTemperatures);
        } else if high && mid {
            warnings.push(PrintWarning::HighMidTemperatures);
        } else if low && mid {
            warnings.push(PrintWarning::MidLowTemperatures);
        }
    }

    let by_object = raw.str("print_sequence") == Some("by object");
    if by_object && plate.objects > 1 && raw.str("timelapse_type") == Some("1") {
        return Err(Refusal::SmoothTimelapseByObject);
    }

    if on("spiral_mode") {
        if plate.objects > 1 && !by_object {
            return Err(Refusal::SpiralSeveralObjects);
        }
        if plate.multi_material_object {
            return Err(Refusal::SpiralSeveralMaterials);
        }
    }

    // The prime tower (has_wipe_tower: on, several filaments).
    if on("enable_prime_tower") && filaments > 1 {
        let d: Vec<f64> = per_filament(raw, "filament_diameter", filaments).iter().filter_map(|s| number(s)).collect();
        if let Some(&first) = d.first()
            && d.iter().any(|x| ((x - first) / first).abs() > 0.1)
        {
            return Err(Refusal::TowerFilamentDiameters);
        }
        if !raw.bool_or("use_relative_e_distances", true) {
            return Err(Refusal::TowerAbsoluteE);
        }
        if on("ooze_prevention") {
            return Err(Refusal::TowerOozePrevention);
        }
    }

    // Layer heights and line widths against the nozzle.
    let nozzle = raw.str("nozzle_diameter").and_then(number).unwrap_or(0.4);
    let layer = raw.str("layer_height").and_then(number).unwrap_or(0.2);
    if raw.str("initial_layer_print_height").and_then(number).is_some_and(|h| h > nozzle) {
        return Err(Refusal::LayerAboveNozzle { key: "initial_layer_print_height" });
    }
    if layer > nozzle {
        return Err(Refusal::LayerAboveNozzle { key: "layer_height" });
    }
    let width = |key: &str| -> f64 {
        match raw.str(key) {
            Some(s) if s.trim_end().ends_with('%') => number(s).map_or(0.0, |p| nozzle * p / 100.0),
            Some(s) => number(s).unwrap_or(0.0),
            None => 0.0,
        }
    };
    let support = on("enable_support") || raw.str("raft_layers").and_then(number).is_some_and(|n| n > 0.0);
    let keys = [
        ("line_width", true),
        ("support_line_width", support),
        ("inner_wall_line_width", true),
        ("outer_wall_line_width", true),
        ("sparse_infill_line_width", true),
        ("internal_solid_infill_line_width", true),
        ("top_surface_line_width", true),
        ("skin_infill_line_width", true),
        ("skeleton_infill_line_width", true),
    ];
    for (key, applies) in keys {
        let w = width(key);
        if !applies || w == 0.0 {
            continue;
        }
        if w <= layer {
            return Err(Refusal::LineTooThin { key });
        }
        if w > nozzle * 2.5 {
            return Err(Refusal::LineTooWide { key });
        }
    }

    // Each filament needs a bed temperature for the plate type.
    let temps = per_filament(raw, bed.temp_key(), filaments);
    if let Some(i) = temps.iter().position(|t| number(t) == Some(0.0)) {
        return Err(Refusal::BedTypeFilament { bed, filament: i + 1 });
    }

    if on("precise_outer_wall") && raw.str("wall_sequence").is_some_and(|s| s != "inner wall/outer wall") {
        warnings.push(PrintWarning::PreciseOuterWallIgnored);
    }

    // The nozzle's hardness: Bambu checks it when sending to one of its
    // printers, against the printer's nozzle; here against the profile's.
    let nozzle_type = raw.str("nozzle_type").unwrap_or("undefine");
    if crate::is_bambu_machine(raw)
        && let Some(&(_, hrc, name)) = NOZZLE_HRC.iter().find(|(t, _, _)| *t == nozzle_type)
    {
        let types = per_filament(raw, "filament_type", filaments);
        for (i, need) in per_filament(raw, "required_nozzle_HRC", filaments).iter().enumerate() {
            if number(need).is_some_and(|n| n > hrc as f64) {
                let filament = types.get(i).cloned().unwrap_or_default();
                let w = PrintWarning::NozzleTooSoft { filament, nozzle: name.to_owned() };
                if !warnings.contains(&w) {
                    warnings.push(w);
                }
            }
        }
    }

    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: Plate = Plate { objects: 1, filaments: 1, multi_material_object: false, brim_ear_points: false };

    fn with(sets: &[(&str, &str)]) -> RawConfig {
        let mut raw = crate::bundled::a1_standard_pla().unwrap().merged();
        for (k, v) in sets {
            raw.set_text(k, v);
        }
        raw
    }

    fn check(sets: &[(&str, &str)], plate: &Plate) -> Result<Vec<PrintWarning>, Refusal> {
        validate(&with(sets), BedType::TexturedPei, plate)
    }

    #[test]
    fn the_a1_as_it_comes_passes() {
        for bed in [BedType::TexturedPei, BedType::SmoothPei, BedType::CoolPlate] {
            assert_eq!(validate(&with(&[]), bed, &ONE), Ok(Vec::new()));
        }
    }

    #[test]
    fn spiral_vase_takes_one_object_of_one_material() {
        let spiral = [("spiral_mode", "1")];
        assert_eq!(check(&spiral, &ONE), Ok(Vec::new()));
        let two = Plate { objects: 2, ..ONE };
        assert_eq!(check(&spiral, &two), Err(Refusal::SpiralSeveralObjects));
        assert_eq!(check(&[("spiral_mode", "1"), ("print_sequence", "by object")], &two), Ok(Vec::new()));
        assert_eq!(check(&spiral, &Plate { multi_material_object: true, ..ONE }), Err(Refusal::SpiralSeveralMaterials));
    }

    #[test]
    fn smooth_timelapse_refuses_by_object_with_several_objects() {
        let sets = [("print_sequence", "by object"), ("timelapse_type", "1")];
        assert_eq!(check(&sets, &ONE), Ok(Vec::new()));
        assert_eq!(check(&sets, &Plate { objects: 2, ..ONE }), Err(Refusal::SmoothTimelapseByObject));
    }

    #[test]
    fn layers_and_lines_stay_within_the_nozzle() {
        assert_eq!(check(&[("layer_height", "0.5")], &ONE), Err(Refusal::LayerAboveNozzle { key: "layer_height" }));
        assert_eq!(
            check(&[("initial_layer_print_height", "0.45")], &ONE),
            Err(Refusal::LayerAboveNozzle { key: "initial_layer_print_height" })
        );
        assert_eq!(check(&[("outer_wall_line_width", "0.2")], &ONE), Err(Refusal::LineTooThin { key: "outer_wall_line_width" }));
        assert_eq!(check(&[("line_width", "1.2")], &ONE), Err(Refusal::LineTooWide { key: "line_width" }));
        assert_eq!(check(&[("sparse_infill_line_width", "250%")], &ONE), Ok(Vec::new()));
        assert_eq!(
            check(&[("sparse_infill_line_width", "260%")], &ONE),
            Err(Refusal::LineTooWide { key: "sparse_infill_line_width" })
        );
        // A support width counts only with supports.
        assert_eq!(check(&[("support_line_width", "0.1")], &ONE), Ok(Vec::new()));
        assert_eq!(
            check(&[("support_line_width", "0.1"), ("enable_support", "1")], &ONE),
            Err(Refusal::LineTooThin { key: "support_line_width" })
        );
    }

    #[test]
    fn the_prime_tower_needs_alike_filaments_and_relative_extrusion() {
        let two = Plate { filaments: 2, ..ONE };
        assert_eq!(check(&[], &two), Ok(Vec::new()));
        assert_eq!(check(&[("filament_diameter", "1.75,2.85")], &two), Err(Refusal::TowerFilamentDiameters));
        assert_eq!(check(&[("filament_diameter", "1.75,2.85")], &ONE), Ok(Vec::new()));
        assert_eq!(check(&[("use_relative_e_distances", "0")], &two), Err(Refusal::TowerAbsoluteE));
        assert_eq!(check(&[("ooze_prevention", "1")], &two), Err(Refusal::TowerOozePrevention));
        assert_eq!(check(&[("ooze_prevention", "1"), ("enable_prime_tower", "0")], &two), Ok(Vec::new()));
    }

    #[test]
    fn each_filament_needs_a_bed_temperature_on_the_plate() {
        // Bambu's PLA has no Engineering Plate temperature.
        let r = validate(&with(&[]), BedType::EngineeringPlate, &ONE);
        assert_eq!(r, Err(Refusal::BedTypeFilament { bed: BedType::EngineeringPlate, filament: 1 }));
        assert_eq!(r.unwrap_err().to_string(), "Plate 1: Engineering Plate does not support filament 1");
        assert_eq!(
            check(&[("textured_plate_temp", "65,0")], &Plate { filaments: 2, ..ONE }),
            Err(Refusal::BedTypeFilament { bed: BedType::TexturedPei, filament: 2 })
        );
    }

    #[test]
    fn filaments_of_far_temperatures_do_not_print_together() {
        let two = Plate { filaments: 2, ..ONE };
        assert_eq!(check(&[("filament_type", "PLA,ABS")], &two), Err(Refusal::HighLowTemperatures));
        assert_eq!(check(&[("filament_type", "PLA,PP")], &two), Ok(vec![PrintWarning::MidLowTemperatures]));
        assert_eq!(check(&[("filament_type", "ABS,HIPS")], &two), Ok(vec![PrintWarning::HighMidTemperatures]));
        assert_eq!(check(&[("filament_type", "PLA,ABS")], &ONE), Ok(Vec::new()));
    }

    #[test]
    fn bambus_warnings() {
        assert_eq!(
            check(&[("precise_outer_wall", "1"), ("wall_sequence", "outer wall/inner wall")], &ONE),
            Ok(vec![PrintWarning::PreciseOuterWallIgnored])
        );
        assert_eq!(
            check(&[("required_nozzle_HRC", "40"), ("filament_type", "PLA-CF")], &ONE),
            Ok(vec![PrintWarning::NozzleTooSoft { filament: "PLA-CF".into(), nozzle: "Stainless Steel".into() }])
        );
        assert_eq!(check(&[("required_nozzle_HRC", "40"), ("nozzle_type", "hardened_steel")], &ONE), Ok(Vec::new()));
        // Bambu checks the hardness only when sending to its own printers.
        assert_eq!(check(&[("required_nozzle_HRC", "40"), ("printer_model", "Creality K1")], &ONE), Ok(Vec::new()));
        assert_eq!(check(&[("brim_type", "brim_ears")], &ONE), Ok(Vec::new()));
    }

    #[test]
    fn an_objects_own_layer_heights_are_checked_as_bambus() {
        // The A1: 0.4 mm nozzle, layers 0.08 to 0.28 mm.
        let raw = with(&[]);
        assert_eq!(layer_limits(&raw), (0.4, 0.08, 0.28));
        let ok = |h: Option<f64>, r: &[f64]| validate_object_layers(&raw, "shelf", h, r);
        assert_eq!(ok(Some(0.12), &[0.08]), Ok(Vec::new()));
        // Zero and negative: Bambu's "invalid value", naming the object.
        assert_eq!(ok(Some(0.0), &[]), Err(Refusal::ObjectLayerHeight { object: "shelf".into(), key: "layer_height", value: 0.0 }));
        assert!(matches!(ok(Some(-0.1), &[]), Err(Refusal::ObjectLayerHeight { .. })));
        assert!(matches!(ok(Some(f64::NAN), &[]), Err(Refusal::ObjectLayerHeight { .. })));
        assert!(matches!(ok(None, &[0.0]), Err(Refusal::ObjectLayerHeight { key: "layer_config_ranges", .. })));
        // Above the nozzle: refused, for an object and for a range.
        assert!(matches!(ok(Some(0.9), &[]), Err(Refusal::ObjectLayerAboveNozzle { .. })));
        assert!(matches!(ok(None, &[0.9]), Err(Refusal::ObjectLayerAboveNozzle { key: "layer_config_ranges", .. })));
        // Outside the printer's limits: told once, sliced as asked.
        let w = ok(Some(0.3), &[0.005, 0.005]).unwrap();
        assert_eq!(w.len(), 2);
        assert!(w[0].to_string().starts_with("shelf: layer height 0.3"));
    }
}
