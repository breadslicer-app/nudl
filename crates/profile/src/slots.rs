//! Several filaments in one print (an AMS Lite holds 4): how Bambu Studio
//! lays their profiles into one configuration.
//!
//! With more than one filament, every option a filament profile gives as an
//! array becomes an array with one entry per filament, in slot order (the
//! first entry of each filament's own array); options given as plain strings
//! keep the first filament's value. `filament_settings_id`,
//! `filament_colour`, `filament_self_index` and `flush_volumes_matrix` are
//! written as Bambu writes them. With one filament the result is exactly
//! [`ProfileSet::merged`].

use serde_json::Value;

use crate::{ProfileSet, RawConfig, flush};

/// Keys of a filament profile that describe the file, not the filament.
const META: [&str; 7] = ["name", "inherits", "from", "type", "setting_id", "instantiation", "include"];

/// Most filaments the A1 can switch between (one AMS Lite).
pub const MAX_SLOTS: usize = 4;

/// One filament slot: its flattened profile and colour (`#RRGGBB`; empty
/// keeps the profile's own).
#[derive(Clone, Debug, Default)]
pub struct Slot {
    pub filament: RawConfig,
    pub colour: String,
}

impl Slot {
    /// The colour in force: the slot's, or the profile's `filament_colour`.
    #[must_use]
    pub fn colour(&self) -> String {
        if self.colour.is_empty() {
            self.filament.str("filament_colour").unwrap_or("#FFFFFF").to_owned()
        } else {
            self.colour.clone()
        }
    }

    /// The profile's name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.filament.str("name").unwrap_or("")
    }
}

fn first(v: &Value) -> Value {
    match v {
        Value::Array(a) => a.first().cloned().unwrap_or(Value::String(String::new())),
        other => other.clone(),
    }
}

impl ProfileSet {
    /// Machine, process and `filament` merged, as [`ProfileSet::merged`]
    /// with that filament in place of `self.filament`: the configuration one
    /// slot prints with.
    #[must_use]
    pub fn merged_with(&self, filament: &RawConfig) -> RawConfig {
        let set = ProfileSet {
            machine: self.machine.clone(),
            process: self.process.clone(),
            filament: filament.clone(),
        };
        set.merged()
    }

    /// The configuration of a print with these filament slots, as Bambu
    /// Studio writes it in `project_settings.config`. Slot 1 is `slots[0]`.
    #[must_use]
    pub fn merged_slots(&self, slots: &[Slot]) -> RawConfig {
        let Some(s0) = slots.first() else {
            return self.merged();
        };
        let mut out = self.merged_with(&s0.filament);
        if slots.len() == 1 {
            if !s0.colour.is_empty() {
                out.set("filament_colour", Value::Array(vec![Value::String(s0.colour.clone())]));
            }
            return out;
        }
        let mut keys: Vec<&String> = slots.iter().flat_map(|s| s.filament.iter().map(|(k, _)| k)).collect();
        keys.sort();
        keys.dedup();
        for key in keys {
            if META.contains(&key.as_str()) {
                continue;
            }
            let is_array = slots
                .iter()
                .any(|s| matches!(s.filament.get(key), Some(Value::Array(_))));
            if !is_array {
                continue;
            }
            let fallback = s0.filament.get(key).map(first);
            let values: Vec<Value> = slots
                .iter()
                .map(|s| {
                    s.filament
                        .get(key)
                        .map(first)
                        .or_else(|| fallback.clone())
                        .unwrap_or(Value::String(String::new()))
                })
                .collect();
            out.set(key, Value::Array(values));
        }
        let strings = |f: &dyn Fn(usize, &Slot) -> String| -> Value {
            Value::Array(slots.iter().enumerate().map(|(i, s)| Value::String(f(i, s))).collect())
        };
        out.set("filament_settings_id", strings(&|_, s| s.name().to_owned()));
        out.set("filament_colour", strings(&|_, s| s.colour()));
        out.set("filament_self_index", strings(&|i, _| (i + 1).to_string()));
        out.set(
            "filament_ids",
            strings(&|_, s| s.filament.str("filament_id").unwrap_or("").to_owned()),
        );
        let matrix = self.flush_matrix(slots);
        out.set(
            "flush_volumes_matrix",
            Value::Array(matrix.iter().map(|v| Value::String(format!("{v}"))).collect()),
        );
        out.set(
            "flush_volumes_vector",
            Value::Array(vec![Value::String("140".into()); 2 * slots.len()]),
        );
        out
    }

    /// Bambu's flush matrix for these slots (row = from, column = to), mm³,
    /// before `flush_multiplier`.
    #[must_use]
    pub fn flush_matrix(&self, slots: &[Slot]) -> Vec<f64> {
        let colours: Vec<flush::Rgb> = slots
            .iter()
            .map(|s| flush::parse_colour(&s.colour()).unwrap_or([255, 255, 255]))
            .collect();
        let mins: Vec<i32> = slots
            .iter()
            .map(|s| flush::min_flush_volume(&self.merged_with(&s.filament)))
            .collect();
        flush::flush_matrix(&colours, &mins)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> (ProfileSet, Vec<Slot>) {
        let set = crate::bundled::a1_standard_pla().unwrap();
        let slots = vec![
            Slot {
                filament: set.filament.clone(),
                colour: "#FFFFFF".into(),
            },
            Slot {
                filament: set.filament.clone(),
                colour: "#E02020".into(),
            },
        ];
        (set, slots)
    }

    #[test]
    fn one_slot_is_the_plain_merge() {
        let (set, slots) = two();
        let a = set.merged_slots(&slots[..1].iter().map(|s| Slot { colour: String::new(), ..s.clone() }).collect::<Vec<_>>());
        let b = set.merged();
        assert_eq!(a.iter().count(), b.iter().count());
        assert!(a.iter().zip(b.iter()).all(|(x, y)| x == y));
    }

    #[test]
    fn two_slots_become_arrays_as_bambu_writes_them() {
        let (set, slots) = two();
        let m = set.merged_slots(&slots);
        let arr = |k: &str| match m.get(k) {
            Some(Value::Array(a)) => a.iter().map(|v| v.as_str().unwrap_or("").to_owned()).collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        assert_eq!(arr("filament_colour"), ["#FFFFFF", "#E02020"]);
        assert_eq!(arr("filament_type"), ["PLA", "PLA"]);
        assert_eq!(arr("nozzle_temperature"), ["220", "220"]);
        assert_eq!(arr("filament_self_index"), ["1", "2"]);
        assert_eq!(arr("flush_volumes_matrix"), ["0", "252", "570", "0"]);
    }
}
