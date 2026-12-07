//! A filament change on the A1 (Bambu's `WipeTowerIntegration::append_tcr`
//! in `GCode.cpp`): the machine's `change_filament_gcode` rendered with the
//! variables Bambu gives it, framed as Bambu frames it, then the prime on
//! the tower.
//!
//! The purge into the chute is the template's: Bambu passes
//! `flush_length` = (flush matrix x `flush_multiplier` - `grab_length` x 2.4)
//! mm³ over the filament's section, never under 100 mm³, split into up to 4
//! `flush_length_N` of about 135 mm³ each.

use nudl_bambu::template::{Template, Vars};
use nudl_bambu::vars::outer_wall_volumetric_speed;
use nudl_profile::RawConfig;

/// Bambu's `g_min_purge_volume`, `g_purge_volume_one_time`, `g_max_flush_count`.
const MIN_PURGE: f64 = 100.0;
const PURGE_ONE_TIME: f64 = 135.0;
const MAX_FLUSH_COUNT: usize = 4;

/// What one slot's filament needs at a change.
#[derive(Clone, Debug)]
struct SlotInfo {
    area: f64,
    retract: f64,
    retract_toolchange: f64,
    retract_nc: f64,
    temp: f64,
    temp_first: f64,
    max_volumetric: f64,
    prime_volume: f64,
    long_retraction: bool,
    cut_distance: f64,
    outer_wall_volumetric: f64,
    flush_speed: f64,
    flush_temp: i64,
}

/// Renders filament changes for one print.
#[derive(Debug)]
pub struct Changer {
    template: Template,
    slots: Vec<SlotInfo>,
    /// Row-major `n x n`, mm³, already times `flush_multiplier`.
    flush: Vec<f64>,
    grab_volume: f64,
    /// Load plus unload time of a change, s (`machine_load_filament_time`
    /// + `machine_unload_filament_time`), which Bambu's estimate adds.
    pub change_time_s: f64,
    heating_rate: f64,
    /// The nozzle's volume, mm³: Bambu counts the first this much of a
    /// flush as the old filament's.
    pub nozzle_volume: f64,
    count: usize,
}

/// One rendered change.
#[derive(Clone, Debug, Default)]
pub struct Change {
    pub text: String,
    /// Filament the change flushes, mm: the extrusion between its
    /// `; FLUSH_START` and `; FLUSH_END`, what Bambu counts as used (the
    /// rest of its moves load and cut filament).
    pub flush_mm: f64,
    /// Heating and cooling waits, s (Bambu's estimate leaves them out).
    pub wait_s: f64,
}

fn arr(raw: &RawConfig, key: &str, i: usize) -> Option<f64> {
    match raw.get(key)? {
        serde_json::Value::Array(a) => a.get(i).or(a.first())?.as_str()?.trim().parse().ok(),
        serde_json::Value::String(s) => s.trim().trim_end_matches('%').parse().ok(),
        _ => None,
    }
}

impl Changer {
    /// `raw` is the print's merged configuration (all slots), `slots` each
    /// slot's own merge (machine, process, that filament) and `flush` the
    /// slot flush matrix. `None` when the machine has no change template.
    #[must_use]
    pub fn new(raw: &RawConfig, slots: &[RawConfig], flush: &[f64]) -> Option<Self> {
        let template = Template::parse(raw.str("change_filament_gcode")?).ok()?;
        let level = raw.f64_or("enable_long_retraction_when_cut", 0.0) as i64;
        let machine_long = raw.f64_or("long_retractions_when_cut", 0.0) as i64 == 1;
        let machine_cut = raw.f64_or("retraction_distances_when_cut", 18.0);
        let infos = slots
            .iter()
            .map(|s| {
                let d = s.f64_or("filament_diameter", 1.75);
                let area = std::f64::consts::PI / 4.0 * d * d;
                let filament_long = s.f64_or("filament_long_retractions_when_cut", -1.0) as i64;
                // Print applies the filament's override when the machine
                // allows it per filament (level 2).
                let long_retraction = match level {
                    2 if filament_long >= 0 => filament_long == 1,
                    1 | 2 => machine_long,
                    _ => false,
                };
                let max_vol = s.f64_or("filament_max_volumetric_speed", 0.0);
                let flush_speed = match s.f64_or("filament_flush_volumetric_speed", 0.0) {
                    v if v > 0.0 => v,
                    _ => max_vol,
                };
                let flush_temp = match s.f64_or("filament_flush_temp", 0.0) as i64 {
                    0 => s.f64_or("nozzle_temperature_range_high", 240.0) as i64,
                    t => t,
                };
                SlotInfo {
                    area,
                    retract: s.f64_or("retraction_length", 0.8),
                    retract_toolchange: s.f64_or("retract_length_toolchange", 2.0),
                    retract_nc: s.f64_or("filament_retract_length_nc", 0.0),
                    temp: s.f64_or("nozzle_temperature", 220.0),
                    temp_first: s.f64_or("nozzle_temperature_initial_layer", 220.0),
                    max_volumetric: max_vol,
                    prime_volume: s.f64_or("filament_prime_volume", 30.0),
                    long_retraction,
                    cut_distance: s.f64("filament_retraction_distances_when_cut").unwrap_or(machine_cut),
                    outer_wall_volumetric: outer_wall_volumetric_speed(s),
                    flush_speed,
                    flush_temp,
                }
            })
            .collect::<Vec<_>>();
        let multiplier = raw.f64_or("flush_multiplier", 1.0);
        Some(Self {
            template,
            slots: infos,
            flush: flush.iter().map(|v| v * multiplier).collect(),
            grab_volume: raw.f64_or("grab_length", 0.0) * 2.4,
            change_time_s: raw.f64_or("machine_load_filament_time", 0.0) + raw.f64_or("machine_unload_filament_time", 0.0),
            heating_rate: arr(raw, "hotend_heating_rate", 0).unwrap_or(2.0).max(0.1),
            nozzle_volume: raw.f64_or("nozzle_volume", 0.0),
            count: 0,
        })
    }

    /// The prime volume the tower takes after a change to `to`, mm³.
    #[must_use]
    pub fn prime_volume(&self, to: usize) -> f64 {
        self.slots.get(to).map_or(30.0, |s| s.prime_volume)
    }

    /// Slot `slot`'s nozzle temperature (on the first layer its first
    /// layer's), °C.
    #[must_use]
    pub fn nozzle_temp(&self, slot: usize, first_layer: bool) -> f64 {
        self.slots.get(slot).or(self.slots.first()).map_or(220.0, |s| if first_layer { s.temp_first } else { s.temp })
    }

    /// The retraction slot `slot` keeps after a change, mm
    /// (`retract_length_toolchange`), undone at the tower or on the next
    /// path.
    #[must_use]
    pub fn retract_toolchange(&self, slot: usize) -> f64 {
        self.slots.get(slot).map_or(2.0, |s| s.retract_toolchange)
    }

    /// The largest prime volume of the slots, mm³.
    #[must_use]
    pub fn max_prime_volume(&self) -> f64 {
        self.slots.iter().map(|s| s.prime_volume).fold(0.0, f64::max)
    }

    /// The purge into the chute from `from` to `to`, mm³ (Bambu's
    /// `volume_to_purge` as it reaches the G-code).
    #[must_use]
    pub fn purge_volume(&self, from: usize, to: usize) -> f64 {
        let n = self.slots.len();
        let v = self.flush.get(from * n + to).copied().unwrap_or(0.0);
        let v = (v - self.grab_volume).max(0.0);
        if v < 1e-6 { 0.0 } else { v.max(MIN_PURGE) }
    }

    /// Sets the per-filament options Bambu resolves before printing (the
    /// filament's long retraction when cutting overrides the machine's).
    pub fn set_filament_vars(&self, vars: &mut Vars) {
        let long: Vec<bool> = self.slots.iter().map(|s| s.long_retraction).collect();
        let cut: Vec<f64> = self.slots.iter().map(|s| s.cut_distance).collect();
        vars.set_bools("long_retractions_when_cut", &long);
        vars.set_floats("retraction_distances_when_cut", &cut);
        let speeds: Vec<f64> = self.slots.iter().map(|s| s.flush_speed).collect();
        let temps: Vec<i64> = self.slots.iter().map(|s| s.flush_temp).collect();
        vars.set_floats("flush_volumetric_speeds", &speeds);
        vars.set_ints("flush_temperatures", &temps);
        vars.set_floats("filament_cooling_before_tower", &vec![0.0; self.slots.len()]);
    }

    /// Renders the change from `from` to `to` on layer `layer` (0-based)
    /// at `layer_z`, the nozzle at `z`, continuing at `after` (the purge's
    /// start on the tower).
    ///
    /// # Errors
    ///
    /// A template error.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        vars: &mut Vars,
        from: usize,
        to: usize,
        layer: usize,
        layer_z: f64,
        max_layer_z: f64,
        z: f64,
        after: (f64, f64),
        tower_center: (f64, f64),
    ) -> Result<Change, nudl_bambu::template::TemplateError> {
        self.count += 1;
        let first = layer == 0;
        let (o, n) = (&self.slots[from.min(self.slots.len() - 1)], &self.slots[to.min(self.slots.len() - 1)]);
        let purge = self.purge_volume(from, to);
        let purge_len = purge / n.area;
        let old_temp = if first { o.temp_first } else { o.temp };
        let new_temp = if first { n.temp_first } else { n.temp };
        let ef = |vol: f64, area: f64| -> i64 {
            match (60.0 * vol / area) as i64 {
                0 => 100,
                v => v,
            }
        };
        vars.set_int("previous_extruder", from as i64);
        vars.set_int("next_extruder", to as i64);
        vars.set_int("next_hotend", 0);
        vars.set_int("layer_num", layer as i64);
        vars.set_float("layer_z", layer_z);
        vars.set_float("toolchange_z", z);
        vars.set_float("max_layer_z", max_layer_z);
        vars.set_float("outer_wall_volumetric_speed", n.outer_wall_volumetric);
        for (k, v) in [
            ("current_extruder_id", 0),
            ("next_extruder_id", 0),
            ("current_nozzle_id", 0),
            ("next_nozzle_id", 0),
            ("current_filament_id", from as i64),
            ("next_filament_id", to as i64),
            ("toolchange_count", self.count as i64),
            ("fan_speed", 0),
            ("old_filament_temp", old_temp as i64),
            ("new_filament_temp", new_temp as i64),
            ("old_filament_e_feedrate", ef(o.max_volumetric, n.area)),
            ("new_filament_e_feedrate", ef(n.max_volumetric, n.area)),
        ] {
            vars.set_int(k, v);
        }
        vars.set_bool("relative_e_axis", true);
        for (k, v) in [
            ("old_retract_length", o.retract),
            ("new_retract_length", n.retract),
            ("filament_retract_length_nc", o.retract_nc),
            ("old_retract_length_toolchange", o.retract_toolchange),
            ("new_retract_length_toolchange", n.retract_toolchange),
            ("new_extruder_retracted_length", 0.0),
            ("x_after_toolchange", after.0),
            ("y_after_toolchange", after.1),
            ("z_after_toolchange", z),
            ("first_flush_volume", purge_len / 2.0),
            ("second_flush_volume", purge_len / 2.0),
            ("flush_length", purge_len),
            ("wipe_avoid_pos_x", 0.0),
            ("filament_tower_interface_purge_volume", 0.0),
            ("wipe_tower_center_pos_x", tower_center.0),
            ("wipe_tower_center_pos_y", tower_center.1),
            ("travel_point_1_x", 0.0),
            ("travel_point_1_y", 0.0),
            ("travel_point_2_x", 0.0),
            ("travel_point_2_y", 0.0),
            ("travel_point_3_x", 0.0),
            ("travel_point_3_y", 0.0),
        ] {
            vars.set_float(k, v);
        }
        vars.set_floats("nozzle_diameter_at_nozzle_id", &[0.4]);
        vars.set_strs("nozzle_volume_types", &["Standard"]);
        vars.set_str("old_extruder_variant", "Direct Drive Standard");
        vars.set_str("new_extruder_variant", "Direct Drive Standard");
        vars.set_bool("wipe_avoid_perimeter", false);
        vars.set_bool("is_prime_tower_interface", false);
        vars.set_int("filament_tower_interface_print_temp", -1);
        vars.set_bool("wipe_tower_center_pos_valid", true);
        let count = if purge > 0.0 {
            ((purge / PURGE_ONE_TIME).round() as usize).clamp(1, MAX_FLUSH_COUNT)
        } else {
            0
        };
        for i in 0..MAX_FLUSH_COUNT {
            let v = if i < count { purge_len / count as f64 } else { 0.0 };
            vars.set_float(&format!("flush_length_{}", i + 1), v);
        }
        let text = self.template.render(vars)?;
        // Net extrusion of the change (the purge): E of its G0/G1 moves in
        // relative E.
        let mut e = 0.0;
        let mut temp = old_temp;
        let mut wait = 0.0;
        let mut flushing = false;
        for line in text.lines() {
            if line.starts_with("; FLUSH_START") {
                flushing = true;
            } else if line.starts_with("; FLUSH_END") {
                flushing = false;
            }
            let code = line.split(';').next().unwrap_or("").trim();
            let mut words = code.split_ascii_whitespace();
            match words.next() {
                Some("G1" | "G0") if flushing => {
                    for w in words {
                        if let Some(v) = w.strip_prefix('E').and_then(|v| v.parse::<f64>().ok())
                            && v > 0.0
                        {
                            e += v;
                        }
                    }
                }
                Some("M109") => {
                    for w in words {
                        if let Some(v) = w.strip_prefix('S').and_then(|v| v.parse::<f64>().ok()) {
                            wait += (v - temp).abs() / self.heating_rate;
                            temp = v;
                        }
                    }
                }
                Some("M104") => {
                    for w in words {
                        if let Some(v) = w.strip_prefix('S').and_then(|v| v.parse::<f64>().ok()) {
                            temp = v;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(Change {
            text,
            flush_mm: e,
            wait_s: wait,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_profile::Slot;

    #[test]
    fn white_to_red_purges_like_bambu() {
        let set = nudl_profile::bundled::a1_standard_pla().unwrap();
        let slots = [
            Slot {
                filament: set.filament.clone(),
                colour: "#FFFFFF".into(),
            },
            Slot {
                filament: set.filament.clone(),
                colour: "#E02020".into(),
            },
        ];
        let raw = set.merged_slots(&slots);
        let per: Vec<RawConfig> = slots.iter().map(|s| set.merged_with(&s.filament)).collect();
        let flush = set.flush_matrix(&slots);
        let mut c = Changer::new(&raw, &per, &flush).unwrap();
        let mut vars = Vars::from_config(&raw);
        c.set_filament_vars(&mut vars);
        let ch = c.render(&mut vars, 0, 1, 0, 0.2, 0.2, 0.6, (17.51, 222.549), (25.0, 230.0)).unwrap();
        // Bambu 02.07.01.62, same plate: "M620.10 A1 F523.843 L87.4076 H0.4 T240".
        assert!(ch.text.contains("M620.10 A1 F523.843 L87.4076 H0.4 T240"), "{}", ch.text);
        assert!(ch.text.contains("M620.11 S1 I0 E-18 F1200"));
        assert!(ch.text.contains("G1 E0.400076 F50"));
        assert!(ch.text.contains("M621 S1A"));
    }
}
