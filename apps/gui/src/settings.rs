//! The user's changes on top of the chosen profiles. Profiles are never
//! edited: every change is an override, shown with a dot and undone one by
//! one.

use std::collections::BTreeMap;

use nudl_profile::RawConfig;
use serde_json::Value;

/// Options the Lite panel shows (and the ones it writes along with them).
pub(crate) const LITE_KEYS: &[&str] = &[
    "sparse_infill_density",
    "wall_loops",
    "top_shell_layers",
    "bottom_shell_layers",
    "top_shell_thickness",
    "bottom_shell_thickness",
    "enable_support",
    "brim_type",
];

/// The sparse infill patterns the Avanzado list offers for
/// `sparse_infill_pattern`, in the order of `Strings.infill-patterns`: the
/// ones nudl prints (Bambu's names) and nudl's own `zonal`.
pub(crate) const INFILL_PATTERNS: &[&str] = &[
    "grid",
    "zig-zag",
    "zigzag",
    "alignedrectilinear",
    "line",
    "triangles",
    "tri-hexagon",
    "cubic",
    "2dlattice",
    "gyroid",
    "honeycomb",
    "concentric",
    "zonal",
];

/// Bambu's `fuzzy_skin` values, in the order of `Strings.fuzzy-skin-types`.
pub(crate) const FUZZY_SKIN_TYPES: &[&str] = &["none", "external", "all", "allwalls", "disabled_fuzzy"];

/// Bambu's `fuzzy_skin_noise_type` values, in the order of
/// `Strings.fuzzy-noise-types`.
pub(crate) const FUZZY_NOISE_TYPES: &[&str] = &["classic", "perlin", "billow", "ridgedmulti", "voronoi"];

/// Bambu's `fuzzy_skin_mode` values, in the order of `Strings.fuzzy-modes`.
pub(crate) const FUZZY_MODES: &[&str] = &["displacement", "extrusion", "combined"];

/// The values the Avanzado list offers for option `key` as a combo.
fn values(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "sparse_infill_pattern" => Some(INFILL_PATTERNS),
        "fuzzy_skin" => Some(FUZZY_SKIN_TYPES),
        "fuzzy_skin_noise_type" => Some(FUZZY_NOISE_TYPES),
        "fuzzy_skin_mode" => Some(FUZZY_MODES),
        _ => None,
    }
}

/// The index of `value` in the list of values of option `key`, when the
/// Avanzado list shows it as a combo.
pub(crate) fn choice(key: &str, value: &str) -> Option<usize> {
    values(key)?.iter().position(|p| *p == value)
}

/// The value at `index` of option `key`'s list.
pub(crate) fn choice_value(key: &str, index: usize) -> Option<&'static str> {
    values(key)?.get(index).copied()
}

/// Whether the Avanzado list shows option `key` with the settings `raw`:
/// Bambu's `ConfigManipulation::toggle_print_fff_options` lines for fuzzy
/// skin (its options hidden when it is Disabled, the coherent noise ones by
/// noise type).
pub(crate) fn shown(key: &str, raw: &RawConfig) -> bool {
    let on = raw.str("fuzzy_skin").unwrap_or("none") != "disabled_fuzzy";
    let noise = raw.str("fuzzy_skin_noise_type").unwrap_or("classic");
    match key {
        "fuzzy_skin_thickness" | "fuzzy_skin_point_distance" | "fuzzy_skin_first_layer" | "fuzzy_skin_noise_type"
        | "fuzzy_skin_mode" => on,
        "fuzzy_skin_scale" => on && noise != "classic",
        "fuzzy_skin_octaves" => on && noise != "classic" && noise != "voronoi",
        "fuzzy_skin_persistence" => on && (noise == "perlin" || noise == "billow"),
        _ => true,
    }
}

/// Keys of the process profile the Avanzado list leaves out: names and
/// bookkeeping, not print options.
const HIDDEN: &[&str] = &[
    "name",
    "print_settings_id",
    "compatible_printers",
    "compatible_printers_condition",
    "inherits",
    "from",
    "version",
    "description",
    "setting_id",
    "instantiation",
];

/// Overrides by option name.
#[derive(Clone, Debug, Default)]
pub(crate) struct Overrides {
    pub(crate) map: BTreeMap<String, String>,
}

impl Overrides {
    pub(crate) fn set(&mut self, key: &str, value: String) {
        self.map.insert(key.to_owned(), value);
    }

    pub(crate) fn reset(&mut self, key: &str) {
        self.map.remove(key);
    }

    /// Applies the overrides: an array option (one entry per extruder) gets
    /// the value in every entry.
    pub(crate) fn apply(&self, raw: &mut RawConfig) {
        for (k, v) in &self.map {
            raw.set_text(k, v);
        }
    }

    /// Changed options the Lite panel does not show.
    pub(crate) fn hidden_count(&self) -> usize {
        self.map.keys().filter(|k| !LITE_KEYS.contains(&k.as_str())).count()
    }
}

/// How an option is shown and edited: a string as is, an array by its first
/// entry.
pub(crate) fn display(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.first().map_or_else(String::new, |f| match f {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        }),
        other => other.to_string(),
    }
}

/// The options of the process profile the Avanzado list shows, sorted.
pub(crate) fn process_keys(process: &RawConfig) -> Vec<String> {
    process
        .iter()
        .map(|(k, _)| k.clone())
        .filter(|k| !HIDDEN.contains(&k.as_str()))
        .collect()
}

/// An option name as a label: `sparse_infill_density` → `sparse infill density`.
pub(crate) fn label(key: &str) -> String {
    key.replace('_', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_infill_pattern_is_printed_as_itself() {
        for p in INFILL_PATTERNS {
            assert!(nudl_engine::SPARSE_PATTERNS.contains(p), "{p}");
        }
        let zonal = choice("sparse_infill_pattern", "zonal").expect("zonal is listed");
        assert_eq!(choice_value("sparse_infill_pattern", zonal), Some("zonal"));
        // A pattern nudl lacks stays a text field, as every other option.
        assert_eq!(choice("sparse_infill_pattern", "lightning"), None);
        assert_eq!(choice("wall_loops", "2"), None);
    }

    #[test]
    fn the_combo_labels_match_the_values() {
        let src = include_str!("../ui/strings.slint");
        for (name, values) in [
            ("infill-patterns", INFILL_PATTERNS),
            ("fuzzy-skin-types", FUZZY_SKIN_TYPES),
            ("fuzzy-noise-types", FUZZY_NOISE_TYPES),
            ("fuzzy-modes", FUZZY_MODES),
        ] {
            let start = src.find(&format!("{name}: [")).expect(name);
            let end = start + src[start..].find("];").expect("end of the list");
            assert_eq!(src[start..end].matches("@tr(").count(), values.len(), "{name}");
        }
    }

    #[test]
    fn fuzzy_skin_options_show_as_bambu_toggles_them() {
        let mut raw = RawConfig::default();
        raw.set_text("fuzzy_skin", "none");
        raw.set_text("fuzzy_skin_noise_type", "classic");
        assert!(shown("fuzzy_skin_thickness", &raw) && !shown("fuzzy_skin_scale", &raw));
        raw.set_text("fuzzy_skin_noise_type", "voronoi");
        assert!(shown("fuzzy_skin_scale", &raw) && !shown("fuzzy_skin_octaves", &raw) && !shown("fuzzy_skin_persistence", &raw));
        raw.set_text("fuzzy_skin_noise_type", "perlin");
        assert!(shown("fuzzy_skin_octaves", &raw) && shown("fuzzy_skin_persistence", &raw));
        raw.set_text("fuzzy_skin", "disabled_fuzzy");
        assert!(shown("fuzzy_skin", &raw) && !shown("fuzzy_skin_mode", &raw) && !shown("fuzzy_skin_octaves", &raw));
        assert_eq!(choice_value("fuzzy_skin_mode", choice("fuzzy_skin_mode", "combined").expect("listed")), Some("combined"));
    }
}
