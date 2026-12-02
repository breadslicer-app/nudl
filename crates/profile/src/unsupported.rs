//! The settings nudl does not apply, in one table ([`UNSUPPORTED`]), so a
//! print never silently comes out other than asked.
//!
//! Each row is an option and the values nudl cannot print, with what it
//! prints instead. [`not_applied`] lists the rows a configuration hits;
//! callers warn (`nudl slice` on stderr, the app in its notes), record the
//! value used in the package ([`record`]) and pass the list to the G-code
//! writer, whose header then names them, so `nudl check` warns too.
//! Implementing a feature means deleting its row.
//!
//! Left out on purpose: options the A1's own profiles set to a value nudl
//! does not apply (`pre_start_fan_time` = 2 s, the overhang fan started
//! early, #53): a warning on every slice of the default printer would only
//! teach to skip warnings, and the A1 output must stay as it is. Fill
//! patterns are told by `nudl_engine::substitutions`, which knows which
//! patterns the engine has.

use crate::RawConfig;

/// What a plate holds, for the rules that depend on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Plate {
    /// Objects on the plate, copies included (Bambu's instances).
    pub objects: usize,
    /// Filaments the plate prints with.
    pub filaments: usize,
    /// Some object prints with more than one filament or has modifiers
    /// with settings of their own (Bambu's regions).
    pub multi_material_object: bool,
    /// A 3MF placed brim ears on some object
    /// (`Metadata/brim_ear_points.txt`).
    pub brim_ear_points: bool,
}

/// When a row's value counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// Any value but this one (numbers compare as numbers, `1` = `true`).
    Not(&'static str),
    /// One of these values.
    Is(&'static [&'static str]),
    /// Any text but an empty one (custom G-code, scripts).
    Text,
}

/// What the plate must hold for a row to apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    Any,
    SeveralObjects,
    SeveralFilaments,
}

/// One option nudl does not print as asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unsupported {
    pub key: &'static str,
    /// The values nudl does not apply.
    pub when: When,
    /// What it prints with instead (written into the package).
    pub prints: &'static str,
    /// Bambu Studio's own default, for a configuration without the key.
    pub bambu_default: &'static str,
    pub needs: Needs,
    /// Other options that must hold too (else Bambu ignores the key as
    /// well): `(key, its Bambu default, when)`.
    pub only_if: &'static [(&'static str, &'static str, When)],
    /// The issue (`docs/issues/`) that would implement it.
    pub issue: u16,
}

const fn row(key: &'static str, when: When, prints: &'static str, bambu_default: &'static str, issue: u16) -> Unsupported {
    Unsupported {
        key,
        when,
        prints,
        bambu_default,
        needs: Needs::Any,
        only_if: &[],
        issue,
    }
}

const ON: When = When::Not("0");
const SUPPORT_ON: (&str, &str, When) = ("enable_support", "0", ON);
const TOWER_ON: (&str, &str, When) = ("enable_prime_tower", "0", ON);

/// Every option nudl does not apply. Keep one row per option.
pub const UNSUPPORTED: &[Unsupported] = &[
    row("spiral_mode", ON, "0", "0", 46),
    Unsupported {
        needs: Needs::SeveralObjects,
        ..row("print_sequence", When::Is(&["by object"]), "by layer", "by layer", 47)
    },
    row("seam_slope_type", When::Not("none"), "none", "none", 49),
    row("filament_scarf_seam_type", When::Not("none"), "none", "none", 49),
    Unsupported {
        only_if: &[("wall_sequence", "inner wall/outer wall", When::Is(&["inner wall/outer wall"]))],
        ..row("precise_outer_wall", ON, "0", "0", 50)
    },
    Unsupported {
        only_if: &[("wall_generator", "classic", When::Is(&["classic"]))],
        ..row("detect_thin_wall", ON, "0", "0", 50)
    },
    row("alternate_extra_wall", ON, "0", "0", 50),
    row("small_perimeter_threshold", ON, "0", "0", 50),
    row("z_direction_outwall_speed_continuous", ON, "0", "0", 50),
    row("is_infill_first", ON, "0", "0", 50),
    row("xy_hole_compensation", ON, "0", "0", 51),
    row("xy_contour_compensation", ON, "0", "0", 51),
    row("enable_circle_compensation", ON, "0", "0", 51),
    row("filament_shrink", When::Not("100%"), "100%", "100%", 51),
    row("slicing_mode", When::Not("regular"), "regular", "regular", 51),
    row("precise_z_height", ON, "0", "0", 51),
    row("infill_combination", ON, "0", "0", 52),
    row("infill_instead_top_bottom_surfaces", ON, "0", "0", 52),
    row("interface_shells", ON, "0", "0", 52),
    Unsupported {
        only_if: &[("ironing_type", "no ironing", When::Not("no ironing"))],
        ..row("ironing_fan_speed", When::Not("-1"), "-1", "-1", 53)
    },
    row("cooling_slowdown_logic", When::Not("uniform_cooling"), "uniform_cooling", "uniform_cooling", 53),
    row("no_slow_down_for_cooling_on_outwalls", ON, "0", "0", 53),
    row("print_flow_ratio", When::Not("1"), "1", "1", 53),
    row("initial_layer_flow_ratio", When::Not("1"), "1", "1", 53),
    row("enable_height_slowdown", ON, "0", "0", 53),
    row("reduce_crossing_wall", ON, "0", "0", 54),
    row("before_layer_change_gcode", When::Text, "", "", 55),
    row("enable_pressure_advance", ON, "0", "0", 55),
    row("use_relative_e_distances", When::Not("1"), "1", "1", 55),
    row("use_firmware_retraction", ON, "0", "0", 55),
    row("retract_restart_extra", ON, "0", "0", 55),
    row("silent_mode", ON, "0", "0", 55),
    row("post_process", When::Text, "", "", 55),
    row("gcode_add_line_number", ON, "0", "0", 55),
    // Bambu prints no brim when no ears are placed; nudl prints an outer brim
    // instead, so the part still gets the adhesion that was asked for.
    row("brim_type", When::Is(&["brim_ears"]), "outer_only", "auto_brim", 56),
    row("draft_shield", When::Not("disabled"), "disabled", "disabled", 56),
    Unsupported {
        only_if: &[SUPPORT_ON, ("support_type", "normal(auto)", When::Is(&["normal(auto)", "normal(manual)"]))],
        ..row("support_style", When::Is(&["snug"]), "grid", "default", 57)
    },
    Unsupported {
        only_if: &[SUPPORT_ON],
        ..row("top_z_overrides_xy_distance", ON, "0", "0", 57)
    },
    Unsupported {
        only_if: &[SUPPORT_ON],
        ..row("enable_support_ironing", ON, "0", "0", 10)
    },
    row("raft_layers", ON, "0", "0", 10),
    Unsupported {
        needs: Needs::SeveralFilaments,
        only_if: &[SUPPORT_ON],
        ..row("support_filament", ON, "0", "0", 57)
    },
    Unsupported {
        needs: Needs::SeveralFilaments,
        only_if: &[SUPPORT_ON],
        ..row("support_interface_filament", ON, "0", "0", 57)
    },
    Unsupported {
        only_if: &[("fuzzy_skin", "none", When::Not("none"))],
        ..row("fuzzy_skin_noise_type", When::Not("classic"), "classic", "classic", 58)
    },
    Unsupported {
        only_if: &[("fuzzy_skin", "none", When::Not("none"))],
        ..row("fuzzy_skin_mode", When::Not("displacement"), "displacement", "displacement", 58)
    },
    Unsupported {
        needs: Needs::SeveralFilaments,
        only_if: &[TOWER_ON],
        ..row("prime_tower_rib_wall", ON, "0", "1", 61)
    },
    Unsupported {
        needs: Needs::SeveralFilaments,
        ..row("wall_filament", ON, "0", "0", 62)
    },
    Unsupported {
        needs: Needs::SeveralFilaments,
        ..row("sparse_infill_filament", ON, "0", "0", 62)
    },
    Unsupported {
        needs: Needs::SeveralFilaments,
        ..row("solid_infill_filament", ON, "0", "0", 62)
    },
    Unsupported {
        needs: Needs::SeveralFilaments,
        ..row("flush_into_infill", ON, "0", "0", 62)
    },
    Unsupported {
        needs: Needs::SeveralFilaments,
        ..row("flush_into_objects", ON, "0", "0", 62)
    },
    Unsupported {
        needs: Needs::SeveralFilaments,
        only_if: &[SUPPORT_ON],
        ..row("flush_into_support", ON, "0", "1", 62)
    },
    Unsupported {
        needs: Needs::SeveralFilaments,
        ..row("interlocking_beam", ON, "0", "0", 62)
    },
    row("timelapse_type", ON, "0", "0", 63),
];

/// An option nudl prints other than asked, and what it prints instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Substitution {
    /// The option (`spiral_mode`, `sparse_infill_pattern`, ...).
    pub key: &'static str,
    /// The value asked for, on one line (the first line of a G-code
    /// template, then `...`).
    pub requested: String,
    pub used: &'static str,
    /// The objects whose own setting it is (`None`: the plate's).
    pub object: Option<String>,
}

impl std::fmt::Display for Substitution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let used = if self.used.is_empty() { "nothing" } else { self.used };
        if let Some(o) = &self.object {
            write!(f, "{o}: ")?;
        }
        write!(f, "{} = {} is not implemented in nudl: printing {used} instead", self.key, self.requested)
    }
}

impl Substitution {
    /// The line the G-code header carries for it (read by `nudl check`).
    #[must_use]
    pub fn header_line(&self) -> String {
        let of = self.object.as_ref().map_or_else(String::new, |o| format!("{o}: "));
        format!("{HEADER_PREFIX}{of}{} = {} (printed: {})", self.key, self.requested, self.used)
    }
}

/// How the G-code header names a setting nudl did not apply: this, then
/// `key = asked (printed: used)`.
pub const HEADER_PREFIX: &str = "; not applied by nudl: ";

fn one_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or("");
    if line.len() < s.len() { format!("{line}...") } else { line.to_owned() }
}

/// A value as the table compares it: the first entry of a list, a bool as
/// `0`/`1`.
fn value_of<'a>(raw: &'a RawConfig, key: &str, default: &'a str) -> Option<&'a str> {
    match raw.get(key) {
        Some(serde_json::Value::Bool(b)) => Some(if *b { "1" } else { "0" }),
        Some(_) => raw.str(key).filter(|v| *v != "nil"),
        None => (!default.is_empty()).then_some(default),
    }
}

fn same(a: &str, b: &str) -> bool {
    let norm = |s: &str| match s.trim() {
        "true" => "1".to_owned(),
        "false" => "0".to_owned(),
        t => t.trim_end_matches('%').to_owned(),
    };
    let (a, b) = (norm(a), norm(b));
    a == b || matches!((a.parse::<f64>(), b.parse::<f64>()), (Ok(x), Ok(y)) if x == y)
}

fn hits(when: When, value: &str) -> bool {
    match when {
        When::Not(v) => !same(value, v),
        When::Is(vs) => vs.iter().any(|v| same(value, v)),
        When::Text => !value.trim().is_empty(),
    }
}

/// The rows of [`UNSUPPORTED`] that `raw` hits on `plate`, in table order.
#[must_use]
pub fn not_applied(raw: &RawConfig, plate: &Plate) -> Vec<Substitution> {
    UNSUPPORTED
        .iter()
        .filter(|r| match r.needs {
            Needs::Any => true,
            Needs::SeveralObjects => plate.objects > 1,
            Needs::SeveralFilaments => plate.filaments > 1,
        })
        .filter(|r| {
            r.only_if
                .iter()
                .all(|&(k, d, w)| value_of(raw, k, d).is_some_and(|v| hits(w, v)))
        })
        .filter_map(|r| {
            let v = value_of(raw, r.key, r.bambu_default)?;
            hits(r.when, v).then(|| Substitution {
                key: r.key,
                requested: one_line(v),
                used: r.prints,
                object: None,
            })
        })
        .collect()
}

/// Writes what nudl printed with into `raw`, so the package's settings say
/// what was used. An option the configuration does not set (Bambu's default
/// applied) is left out of it.
pub fn record(raw: &mut RawConfig, subs: &[Substitution]) {
    for s in subs {
        if raw.get(s.key).is_some() {
            raw.set_text(s.key, s.used);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a1() -> RawConfig {
        crate::bundled::a1_standard_pla().unwrap().merged()
    }

    const ONE: Plate = Plate { objects: 1, filaments: 1, multi_material_object: false, brim_ear_points: false };

    fn with(sets: &[(&str, &str)]) -> RawConfig {
        let mut raw = a1();
        for (k, v) in sets {
            raw.set_text(k, v);
        }
        raw
    }

    fn keys(subs: &[Substitution]) -> Vec<&'static str> {
        subs.iter().map(|s| s.key).collect()
    }

    #[test]
    fn the_a1_as_it_comes_applies_everything() {
        assert_eq!(not_applied(&a1(), &ONE), []);
        assert_eq!(not_applied(&a1(), &Plate { objects: 4, ..ONE }), []);
    }

    #[test]
    fn one_row_per_key_and_its_own_value_is_applied() {
        for (i, r) in UNSUPPORTED.iter().enumerate() {
            assert!(!UNSUPPORTED[..i].iter().any(|o| o.key == r.key), "{} twice", r.key);
            assert!(!hits(r.when, r.prints), "{} prints a value it does not apply", r.key);
        }
    }

    #[test]
    fn silent_no_ops_are_told_and_recorded() {
        let mut raw = with(&[("spiral_mode", "1"), ("raft_layers", "2"), ("seam_slope_type", "all"), ("timelapse_type", "1")]);
        let subs = not_applied(&raw, &ONE);
        assert_eq!(keys(&subs), ["spiral_mode", "seam_slope_type", "raft_layers", "timelapse_type"]);
        assert_eq!(subs[0].requested, "1");
        assert_eq!(subs[0].to_string(), "spiral_mode = 1 is not implemented in nudl: printing 0 instead");
        assert_eq!(subs[0].header_line(), "; not applied by nudl: spiral_mode = 1 (printed: 0)");
        record(&mut raw, &subs);
        assert_eq!(raw.str("raft_layers"), Some("0"));
        assert_eq!(not_applied(&raw, &ONE), []);
    }

    #[test]
    fn plate_rules_decide_when_a_row_counts() {
        // By object only matters with several objects.
        let raw = with(&[("print_sequence", "by object")]);
        assert_eq!(not_applied(&raw, &ONE), []);
        assert_eq!(keys(&not_applied(&raw, &Plate { objects: 2, ..ONE })), ["print_sequence"]);
        // Brim ears print as an outer brim, with or without placed ears.
        let raw = with(&[("brim_type", "brim_ears")]);
        for plate in [ONE, Plate { brim_ear_points: true, ..ONE }] {
            let subs = not_applied(&raw, &plate);
            assert_eq!((subs[0].key, subs[0].used), ("brim_type", "outer_only"));
        }
        // The A1's prime tower is on: with several filaments Bambu's default
        // rib wall is not printed, and that default is not written back.
        let mut raw = a1();
        let subs = not_applied(&raw, &Plate { filaments: 2, ..ONE });
        assert_eq!(keys(&subs), ["prime_tower_rib_wall"]);
        assert_eq!(subs[0].requested, "1");
        record(&mut raw, &subs);
        assert!(raw.get("prime_tower_rib_wall").is_none());
    }

    #[test]
    fn a_key_counts_only_where_bambu_uses_it() {
        // Precise outer wall only with inner/outer walls (Bambu's default order).
        let raw = with(&[("precise_outer_wall", "1")]);
        assert_eq!(keys(&not_applied(&raw, &ONE)), ["precise_outer_wall"]);
        let raw = with(&[("precise_outer_wall", "1"), ("wall_sequence", "outer wall/inner wall")]);
        assert_eq!(not_applied(&raw, &ONE), []);
        // Snug supports only for normal supports that are on.
        let raw = with(&[("support_style", "snug"), ("support_type", "normal(auto)")]);
        assert_eq!(not_applied(&raw, &ONE), []);
        let raw = with(&[("support_style", "snug"), ("support_type", "normal(auto)"), ("enable_support", "1")]);
        assert_eq!(keys(&not_applied(&raw, &ONE)), ["support_style"]);
        // Numbers and percentages compare as numbers.
        assert_eq!(not_applied(&with(&[("filament_shrink", "100")]), &ONE), []);
        assert_eq!(keys(&not_applied(&with(&[("filament_shrink", "99.5%")]), &ONE)), ["filament_shrink"]);
        assert_eq!(keys(&not_applied(&with(&[("before_layer_change_gcode", "G92 E0")]), &ONE)), ["before_layer_change_gcode"]);
        let subs = not_applied(&with(&[("before_layer_change_gcode", ";BEFORE_LAYER_CHANGE\nG92 E0")]), &ONE);
        assert_eq!(subs[0].requested, ";BEFORE_LAYER_CHANGE...");
    }
}
