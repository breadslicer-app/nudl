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

impl RawConfig {
    /// Lays a volume's, object's or layer range's settings over `self`, as
    /// Bambu's `region_config_from_model_volume`: only region options
    /// ([`is_region_key`]) are applied. An array option's `nil` entries
    /// (Bambu writes `"60,nil"` for an option set for the first extruder
    /// variant only) keep the value underneath.
    pub fn apply_region_settings(&mut self, settings: &[(String, String)]) {
        for (key, text) in settings {
            if !is_region_key(key) {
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
