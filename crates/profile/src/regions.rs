//! Per-region settings: what a Bambu modifier part, an object's own
//! settings or a layer range may change (Bambu's `PrintRegionConfig`), and
//! how they lay over a configuration (`region_config_from_model_volume`:
//! only region options are applied).

use serde_json::Value;

use crate::RawConfig;

/// Bambu Studio 02.07.01.62's `PrintRegionConfig` options, sorted. A
/// modifier, an object or a layer range changes only these per region;
/// anything else they carry is an object option ([`is_region_key`] false).
pub const REGION_KEYS: &[&str] = &[
    "alternate_extra_wall",
    "bottom_color_penetration_layers",
    "bottom_shell_layers",
    "bottom_shell_thickness",
    "bottom_surface_density",
    "bottom_surface_pattern",
    "bridge_angle",
    "bridge_flow",
    "bridge_speed",
    "detect_overhang_wall",
    "detect_thin_wall",
    "embedding_wall_into_infill",
    "enable_height_slowdown",
    "enable_overhang_speed",
    "ensure_vertical_shell_thickness",
    "fill_multiline",
    "filter_out_gap_fill",
    "fuzzy_skin",
    "fuzzy_skin_first_layer",
    "fuzzy_skin_mode",
    "fuzzy_skin_noise_type",
    "fuzzy_skin_octaves",
    "fuzzy_skin_persistence",
    "fuzzy_skin_point_distance",
    "fuzzy_skin_scale",
    "fuzzy_skin_thickness",
    "gap_infill_speed",
    "infill_combination",
    "infill_direction",
    "infill_instead_top_bottom_surfaces",
    "infill_lock_depth",
    "infill_rotate_step",
    "infill_shift_step",
    "infill_wall_overlap",
    "initial_layer_flow_ratio",
    "inner_wall_line_width",
    "inner_wall_speed",
    "internal_solid_infill_line_width",
    "internal_solid_infill_pattern",
    "internal_solid_infill_speed",
    "ironing_direction",
    "ironing_flow",
    "ironing_inset",
    "ironing_pattern",
    "ironing_spacing",
    "ironing_speed",
    "ironing_type",
    "locked_skeleton_infill_pattern",
    "locked_skin_infill_pattern",
    "minimum_sparse_infill_area",
    "monotonic_travel_into_wall",
    "outer_wall_line_width",
    "outer_wall_speed",
    "overhang_1_4_speed",
    "overhang_2_4_speed",
    "overhang_3_4_speed",
    "overhang_4_4_speed",
    "overhang_totally_speed",
    "override_filament_scarf_seam_setting",
    "precise_outer_wall",
    "print_flow_ratio",
    "seam_slope_conditional",
    "seam_slope_entire_loop",
    "seam_slope_gap",
    "seam_slope_inner_walls",
    "seam_slope_min_length",
    "seam_slope_start_height",
    "seam_slope_steps",
    "seam_slope_type",
    "skeleton_infill_density",
    "skeleton_infill_line_width",
    "skin_infill_density",
    "skin_infill_depth",
    "skin_infill_line_width",
    "slowdown_end_acc",
    "slowdown_end_height",
    "slowdown_end_speed",
    "slowdown_start_acc",
    "slowdown_start_height",
    "slowdown_start_speed",
    "small_perimeter_speed",
    "small_perimeter_threshold",
    "smooth_coefficient",
    "smooth_speed_discontinuity_area",
    "solid_infill_filament",
    "sparse_infill_anchor",
    "sparse_infill_anchor_max",
    "sparse_infill_density",
    "sparse_infill_filament",
    "sparse_infill_lattice_angle_1",
    "sparse_infill_lattice_angle_2",
    "sparse_infill_line_width",
    "sparse_infill_pattern",
    "sparse_infill_speed",
    "symmetric_infill_y_axis",
    "top_color_penetration_layers",
    "top_shell_layers",
    "top_shell_thickness",
    "top_solid_infill_flow_ratio",
    "top_surface_density",
    "top_surface_line_width",
    "top_surface_pattern",
    "top_surface_speed",
    "vertical_shell_speed",
    "wall_filament",
    "wall_loops",
    "wall_sequence",
];

/// Whether `key` is a per-region option (see [`REGION_KEYS`]).
#[must_use]
pub fn is_region_key(key: &str) -> bool {
    REGION_KEYS.binary_search(&key).is_ok()
}

/// Bambu Studio 02.07.01.62's `PrintObjectConfig` options, sorted: what an
/// object's own settings change for that object alone (its layers,
/// supports, brim, wall generator...), as `Print::apply` gives each
/// `PrintObject` its own. Region options ([`REGION_KEYS`]) of an object go
/// to its regions instead; anything else an object carries (a plate or
/// machine option) Bambu ignores.
pub const OBJECT_KEYS: &[&str] = &[
    "apply_scarf_seam_on_circles",
    "bridge_no_support",
    "brim_object_gap",
    "brim_type",
    "brim_width",
    "circle_compensation_manual_offset",
    "detect_floating_vertical_shell",
    "detect_narrow_internal_solid_infill",
    "elefant_foot_compensation",
    "enable_circle_compensation",
    "enable_support",
    "enable_support_ironing",
    "enforce_support_layers",
    "flush_into_infill",
    "flush_into_objects",
    "flush_into_support",
    "interface_shells",
    "interlocking_beam",
    "interlocking_beam_layer_count",
    "interlocking_beam_width",
    "interlocking_boundary_avoidance",
    "interlocking_depth",
    "interlocking_orientation",
    "internal_bridge_support_thickness",
    "layer_height",
    "line_width",
    "max_bridge_length",
    "min_bead_width",
    "min_feature_size",
    "mmu_segmented_region_interlocking_depth",
    "mmu_segmented_region_max_width",
    "only_one_wall_first_layer",
    "precise_z_height",
    "raft_contact_distance",
    "raft_expansion",
    "raft_first_layer_density",
    "raft_first_layer_expansion",
    "raft_layers",
    "role_base_wipe_speed",
    "scarf_angle_threshold",
    "seam_gap",
    "seam_placement_away_from_overhangs",
    "seam_position",
    "slice_closing_radius",
    "slicing_mode",
    "support_angle",
    "support_base_pattern",
    "support_base_pattern_spacing",
    "support_bottom_interface_spacing",
    "support_bottom_z_distance",
    "support_critical_regions_only",
    "support_expansion",
    "support_filament",
    "support_interface_bottom_layers",
    "support_interface_filament",
    "support_interface_loop_pattern",
    "support_interface_not_for_body",
    "support_interface_pattern",
    "support_interface_spacing",
    "support_interface_speed",
    "support_interface_top_layers",
    "support_ironing_direction",
    "support_ironing_flow",
    "support_ironing_inset",
    "support_ironing_pattern",
    "support_ironing_spacing",
    "support_ironing_speed",
    "support_line_width",
    "support_object_first_layer_gap",
    "support_object_xy_distance",
    "support_on_build_plate_only",
    "support_remove_small_overhang",
    "support_speed",
    "support_style",
    "support_threshold_angle",
    "support_top_z_distance",
    "support_type",
    "thick_bridges",
    "top_area_threshold",
    "top_one_wall_type",
    "tree_support_branch_angle",
    "tree_support_branch_diameter",
    "tree_support_branch_diameter_angle",
    "tree_support_branch_distance",
    "tree_support_wall_count",
    "wall_distribution_count",
    "wall_generator",
    "wall_transition_angle",
    "wall_transition_filter_deviation",
    "wall_transition_length",
    "wipe_speed",
    "xy_contour_compensation",
    "xy_hole_compensation",
];

/// Whether `key` is a per-object option (see [`OBJECT_KEYS`]).
#[must_use]
pub fn is_object_key(key: &str) -> bool {
    OBJECT_KEYS.binary_search(&key).is_ok()
}

/// Object options nudl applies to the whole plate only, with why: the
/// G-code writer prints every object with one setting (an object's own is
/// told, not applied). Sorted.
pub const OBJECT_KEYS_PLATE_ONLY: &[(&str, &str)] = &[
    ("role_base_wipe_speed", "the wipe speed is the plate's"),
    ("seam_gap", "the seam gap is the plate's"),
    ("support_interface_speed", "support speeds are the plate's"),
    ("support_speed", "support speeds are the plate's"),
    ("wipe_speed", "the wipe speed is the plate's"),
];

/// An object's own settings nudl applies to it: its object options
/// ([`OBJECT_KEYS`]) but those of [`OBJECT_KEYS_PLATE_ONLY`], sorted by
/// key (one entry per key, the last given), for grouping objects that
/// slice alike. Region options are not here: they go to the object's
/// regions.
#[must_use]
pub fn object_overrides(settings: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, v) in settings {
        if !is_object_key(k) || OBJECT_KEYS_PLATE_ONLY.iter().any(|(p, _)| p == k) {
            continue;
        }
        match out.iter_mut().find(|(o, _)| o == k) {
            Some(e) => v.trim().clone_into(&mut e.1),
            None => out.push((k.clone(), v.trim().to_owned())),
        }
    }
    out.sort();
    out
}

/// [`object_overrides`] that change something over `plate`: an object
/// option set to the plate's own value (a `layer_height` of 0.2 on a 0.2
/// plate, Bambu's "Add" at the current value) slices with the plate, so the
/// G-code is the same as without it. Numbers compare as numbers ("0.20" is
/// 0.2).
/// An override is compared as the slicer reads it: one that leaves the
/// plate's `PrintConfig` as it is changes nothing (an option the plate does
/// not set at its built-in default, e.g. `brim_type` = `auto_brim`; one
/// nudl prints otherwise, as `raft_layers`, which [`object_not_applied`]
/// tells; the support's options while supports are off).
#[must_use]
pub fn effective_overrides(plate: &RawConfig, bed: crate::BedType, settings: &[(String, String)]) -> Vec<(String, String)> {
    let base = std::cell::OnceCell::new();
    let overrides = object_overrides(settings);
    // Whether the object's support prints, with all its settings at once:
    // an object that turns its own supports on keeps its own support type
    // even while the plate's are off.
    let object_on = std::cell::OnceCell::new();
    let object_on = || {
        *object_on.get_or_init(|| {
            let mut all = plate.clone();
            all.apply_object_settings(&overrides);
            crate::PrintConfig::from_raw(&all, bed).map_or(true, |c| supports_on(&c))
        })
    };
    overrides
        .clone()
        .into_iter()
        .filter(|(k, v)| {
            let mut one = RawConfig::default();
            if let Some(b) = plate.get(k) {
                one.set(k, b.clone());
            }
            one.apply_object_settings(&[(k.clone(), v.clone())]);
            if same_value(one.get(k), plate.get(k)) {
                return false;
            }
            let mut with = plate.clone();
            with.apply_object_settings(&[(k.clone(), v.clone())]);
            let Ok(mut changed) = crate::PrintConfig::from_raw(&with, bed) else { return true };
            let Some(base) = base.get_or_init(|| crate::PrintConfig::from_raw(plate, bed).ok()) else { return true };
            // Support options do nothing while the object's supports are off
            // (unless this one turns them on or off).
            if supports_on(&changed) == supports_on(base) && !object_on() {
                changed.support = base.support.clone();
            }
            changed != *base
        })
        .collect()
}

/// Whether the support prints (nudl's `support::enabled` without paint:
/// on, or a normal support's enforced layers).
fn supports_on(cfg: &crate::PrintConfig) -> bool {
    cfg.support.enable || (!cfg.support.kind.starts_with("tree") && cfg.support.enforce_layers > 0)
}

/// What an object's own settings ask that nudl prints otherwise and that
/// [`effective_overrides`] left out (they change nothing nudl prints, e.g.
/// `raft_layers`): each row of `unsupported::not_applied` they hit and the
/// plate does not, naming `object`.
#[must_use]
pub fn object_not_applied(plate: &RawConfig, bed: crate::BedType, settings: &[(String, String)], object: &str) -> Vec<crate::Substitution> {
    let kept = effective_overrides(plate, bed, settings);
    let dropped: Vec<(String, String)> = object_overrides(settings).into_iter().filter(|o| !kept.contains(o)).collect();
    if dropped.is_empty() {
        return Vec::new();
    }
    let facts = crate::unsupported::Plate { objects: 1, filaments: 1, ..crate::unsupported::Plate::default() };
    let mut with = plate.clone();
    with.apply_object_settings(&dropped);
    let before = crate::unsupported::not_applied(plate, &facts);
    crate::unsupported::not_applied(&with, &facts)
        .into_iter()
        .filter(|s| !before.contains(s) && dropped.iter().any(|(k, _)| k == s.key))
        .map(|s| crate::Substitution { object: Some(object.to_owned()), ..s })
        .collect()
}

/// Two option values alike: equal, or the same numbers entry by entry.
fn same_value(a: Option<&Value>, b: Option<&Value>) -> bool {
    fn texts(v: &Value) -> Vec<String> {
        match v {
            Value::Array(a) => a.iter().map(|e| e.as_str().map_or_else(|| e.to_string(), str::to_owned)).collect(),
            Value::String(s) => s.split(',').map(str::to_owned).collect(),
            other => vec![other.to_string()],
        }
    }
    match (a, b) {
        (Some(a), Some(b)) if a == b => true,
        (Some(a), Some(b)) => {
            let (ta, tb) = (texts(a), texts(b));
            ta.len() == tb.len()
                && ta.iter().zip(&tb).all(|(x, y)| {
                    let (x, y) = (x.trim().trim_end_matches('%'), y.trim().trim_end_matches('%'));
                    x == y || matches!((x.parse::<f64>(), y.parse::<f64>()), (Ok(p), Ok(q)) if (p - q).abs() < 1e-9)
                })
        }
        _ => false,
    }
}

impl RawConfig {
    /// Lays an object's own settings over `self`, as `Print::apply` makes
    /// a `PrintObject`'s configuration: only object options
    /// ([`is_object_key`]); `nil` entries keep the value underneath.
    pub fn apply_object_settings(&mut self, settings: &[(String, String)]) {
        self.apply_settings_where(settings, is_object_key);
    }

    /// Lays a volume's, object's or layer range's settings over `self`, as
    /// Bambu's `region_config_from_model_volume`: only region options
    /// ([`is_region_key`]) are applied. An array option's `nil` entries
    /// (Bambu writes `"60,nil"` for an option set for the first extruder
    /// variant only) keep the value underneath.
    pub fn apply_region_settings(&mut self, settings: &[(String, String)]) {
        self.apply_settings_where(settings, is_region_key);
    }

    fn apply_settings_where(&mut self, settings: &[(String, String)], applies: fn(&str) -> bool) {
        for (key, text) in settings {
            if !applies(key) {
                continue;
            }
            match self.get(key) {
                Some(Value::Array(base)) => {
                    let parts: Vec<&str> = text.split(',').map(str::trim).collect();
                    let n = if base.is_empty() { parts.len() } else { base.len() };
                    let entries: Vec<Value> = (0..n)
                        .map(|i| match parts.get(i).or_else(|| (parts.len() == 1).then(|| &parts[0])) {
                            Some(&p) if p != "nil" => Value::String(p.to_owned()),
                            _ => base.get(i).or_else(|| base.first()).cloned().unwrap_or(Value::Null),
                        })
                        .collect();
                    if entries.iter().all(|v| !v.is_null()) {
                        self.set(key, Value::Array(entries));
                    }
                }
                _ => {
                    if text.trim() != "nil" {
                        self.set_text(key, text);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_keys_are_sorted() {
        assert!(REGION_KEYS.windows(2).all(|w| w[0] < w[1]));
        assert!(is_region_key("wall_loops"));
        assert!(!is_region_key("enable_support"));
    }

    #[test]
    fn overrides_at_the_plates_value_change_nothing() {
        let s = |pairs: &[(&str, &str)]| -> Vec<(String, String)> { pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect() };
        let mut plate = crate::bundled::a1_standard_pla().unwrap().merged();
        plate.set_text("layer_height", "0.2");
        plate.set_text("enable_support", "0");
        plate.set_text("brim_width", "5");
        let o = effective_overrides(&plate, crate::BedType::TexturedPei, &s(&[("layer_height", "0.20"), ("enable_support", "0"), ("brim_width", "6"), ("seam_position", "back")]));
        // Only what differs: a new width, and an option the plate lacks.
        assert_eq!(o, s(&[("brim_width", "6"), ("seam_position", "back")]));
        assert!(effective_overrides(&plate, crate::BedType::TexturedPei, &s(&[("layer_height", "0.2")])).is_empty());
        // Not in the plate's settings: as the slicer reads it (Bambu's
        // default brim is auto), but what nudl reports as not applied.
        assert!(effective_overrides(&plate, crate::BedType::TexturedPei, &s(&[("brim_type", "auto_brim")])).is_empty());
        // A raft nudl prints as none, support angles with supports off:
        // nothing changes; the raft is told, naming the object.
        let bed = crate::BedType::TexturedPei;
        assert!(effective_overrides(&plate, bed, &s(&[("raft_layers", "2")])).is_empty());
        assert!(effective_overrides(&plate, bed, &s(&[("support_angle", "30"), ("support_threshold_angle", "40")])).is_empty());
        let told = object_not_applied(&plate, bed, &s(&[("raft_layers", "2")]), "pin");
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].to_string(), "pin: raft_layers = 2 is not implemented in nudl: printing 0 instead");
        assert!(object_not_applied(&plate, bed, &s(&[("layer_height", "0.12")]), "pin").is_empty());
        // With supports on, the angle counts.
        plate.set_text("enable_support", "1");
        assert_eq!(effective_overrides(&plate, bed, &s(&[("support_threshold_angle", "40")])).len(), 1);
    }

    /// The support options are judged with the object's settings as a
    /// whole: an object that turns its own supports on keeps its own type
    /// while the plate's are off (the `inter-normal` plate printed trees);
    /// a type alone, with supports off everywhere, changes nothing.
    #[test]
    fn an_objects_own_support_type_counts_with_its_own_supports() {
        let s = |pairs: &[(&str, &str)]| -> Vec<(String, String)> { pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect() };
        let bed = crate::BedType::TexturedPei;
        let mut plate = crate::bundled::a1_standard_pla().unwrap().merged();
        plate.set_text("enable_support", "0");
        plate.set_text("support_type", "tree(auto)");
        let own = s(&[("enable_support", "1"), ("support_type", "normal(auto)")]);
        assert_eq!(effective_overrides(&plate, bed, &own), own);
        assert!(effective_overrides(&plate, bed, &s(&[("support_type", "normal(auto)")])).is_empty());
        // Turned off by the object: its type changes nothing either.
        plate.set_text("enable_support", "1");
        assert_eq!(
            effective_overrides(&plate, bed, &s(&[("enable_support", "0"), ("support_type", "normal(auto)")])),
            s(&[("enable_support", "0")])
        );
        assert_eq!(effective_overrides(&plate, bed, &s(&[("support_type", "normal(auto)")])).len(), 1);
    }

    #[test]
    fn object_keys_are_sorted_and_not_region_keys() {
        assert!(OBJECT_KEYS.windows(2).all(|w| w[0] < w[1]));
        assert!(OBJECT_KEYS_PLATE_ONLY.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(OBJECT_KEYS.iter().all(|k| !is_region_key(k)));
        assert!(OBJECT_KEYS_PLATE_ONLY.iter().all(|(k, _)| is_object_key(k)));
        let s = |pairs: &[(&str, &str)]| -> Vec<(String, String)> { pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect() };
        // Region and plate options are left out; the last value wins.
        let o = object_overrides(&s(&[
            ("sparse_infill_density", "30%"),
            ("layer_height", "0.12"),
            ("enable_support", "1"),
            ("support_speed", "40"),
            ("initial_layer_print_height", "0.3"),
            ("layer_height", " 0.16 "),
        ]));
        assert_eq!(o, s(&[("enable_support", "1"), ("layer_height", "0.16")]));
        let mut raw = RawConfig::default();
        raw.apply_object_settings(&s(&[("layer_height", "0.12"), ("wall_loops", "5")]));
        assert_eq!(raw.f64_or("layer_height", 0.0), 0.12);
        assert!(raw.str("wall_loops").is_none());
    }

    #[test]
    fn nil_entries_keep_the_base_value() {
        let mut raw = RawConfig::default();
        raw.set("outer_wall_speed", Value::Array(vec![Value::String("200".into())]));
        raw.set("wall_loops", Value::String("2".into()));
        raw.set("enable_support", Value::String("0".into()));
        raw.apply_region_settings(&[
            ("outer_wall_speed".into(), "60,nil".into()),
            ("wall_loops".into(), "4".into()),
            ("enable_support".into(), "1".into()),
        ]);
        assert_eq!(raw.get("outer_wall_speed"), Some(&Value::Array(vec![Value::String("60".into())])));
        assert_eq!(raw.str("wall_loops"), Some("4"));
        assert_eq!(raw.str("enable_support"), Some("0"));
        raw.apply_region_settings(&[("outer_wall_speed".into(), "nil".into())]);
        assert_eq!(raw.get("outer_wall_speed"), Some(&Value::Array(vec![Value::String("60".into())])));
    }
}
