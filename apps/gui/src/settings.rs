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
            let new = match raw.get(k) {
                Some(Value::Array(a)) => Value::Array(vec![Value::String(v.clone()); a.len().max(1)]),
                _ => Value::String(v.clone()),
            };
            raw.set(k, new);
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
