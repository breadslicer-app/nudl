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

/// The index of `value` in the list of values of option `key`, when the
/// Avanzado list shows it as a combo.
pub(crate) fn choice(key: &str, value: &str) -> Option<usize> {
    match key {
        "sparse_infill_pattern" => INFILL_PATTERNS.iter().position(|p| *p == value),
        _ => None,
    }
}

/// The value at `index` of option `key`'s list.
pub(crate) fn choice_value(key: &str, index: usize) -> Option<&'static str> {
    match key {
        "sparse_infill_pattern" => INFILL_PATTERNS.get(index).copied(),
        _ => None,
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
        let start = src.find("infill-patterns: [").expect("infill-patterns");
        let end = start + src[start..].find("];").expect("end of the list");
        assert_eq!(src[start..end].matches('"').count() / 2, INFILL_PATTERNS.len());
    }
}
