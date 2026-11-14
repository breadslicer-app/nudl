//! Renders the A1 templates with the values Bambu Studio used for the Benchy
//! oracle (`.local/oracle/benchy`, made by `scripts/bambu_oracle.sh`) and
//! compares with Bambu's output. Skipped when the oracle is absent.

use std::path::PathBuf;

use nudl_bambu::{PlateInfo, Template, start_vars};
use nudl_profile::RawConfig;

fn oracle_dir() -> Option<PathBuf> {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.local/oracle/benchy/unpacked/Metadata");
    d.join("plate_1.gcode").exists().then_some(d)
}

fn benchy_plate() -> PlateInfo {
    // From the oracle: G29 A1 X97.9995 Y112.498 I60.001 J31.004, and
    // plate_1.json bbox_all (first layer) [114.88195, 119.90115, 153.87225, 136.09912].
    PlateInfo {
        print_min: (97.9995, 112.498),
        print_max: (97.9995 + 60.001, 112.498 + 31.004),
        first_layer_min: (114.88195, 119.90115000000002),
        first_layer_max: (153.87225, 136.09912),
        total_layer_count: 240,
        max_print_z: 48.0,
        curr_bed_type: "Cool Plate".to_owned(),
    }
}

/// Text between the line `start` (exclusive) and the line `end` (exclusive).
fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let a = text.find(start).expect("start marker") + start.len();
    let b = a + text[a..].find(end).expect("end marker");
    &text[a..b]
}

fn is_progress_line(l: &str) -> bool {
    let l = l.trim_end();
    let Some(rest) = l.strip_prefix("M73 P") else {
        return false;
    };
    let Some((p, r)) = rest.split_once(" R") else {
        return false;
    };
    !p.is_empty() && !r.is_empty() && p.bytes().chain(r.bytes()).all(|c| c.is_ascii_digit())
}

#[test]
fn a1_start_gcode_matches_bambu_byte_for_byte() {
    let Some(dir) = oracle_dir() else {
        eprintln!("oracle missing: run scripts/bambu_oracle.sh .local/models/3DBenchy.stl .local/oracle/benchy");
        return;
    };
    let raw = RawConfig::read(&dir.join("project_settings.config")).unwrap();
    let vars = start_vars(&raw, &benchy_plate());
    let tmpl = Template::parse(raw.str("machine_start_gcode").unwrap()).unwrap();
    let mut ours = tmpl.render(&vars).unwrap();
    if !ours.ends_with('\n') {
        ours.push('\n');
    }
    let gcode = std::fs::read_to_string(dir.join("plate_1.gcode")).unwrap();
    // Bambu's G-code processor inserts `M73 P<percent> R<minutes>` progress
    // lines afterwards; they are not part of the template.
    let theirs: String = between(&gcode, "; FEATURE: Custom\n", "; MACHINE_START_GCODE_END\n")
        .split_inclusive('\n')
        .filter(|l| !is_progress_line(l))
        .collect();
    if ours != theirs {
        for (i, (a, b)) in ours.lines().zip(theirs.lines()).enumerate() {
            assert_eq!(a, b, "first difference at line {}", i + 1);
        }
        assert_eq!(ours.lines().count(), theirs.lines().count(), "line count");
    }
    assert_eq!(ours, theirs);
}

#[test]
fn a1_filament_start_and_layer_change_match_bambu() {
    let Some(dir) = oracle_dir() else {
        return;
    };
    let raw = RawConfig::read(&dir.join("project_settings.config")).unwrap();
    let mut vars = start_vars(&raw, &benchy_plate());
    let gcode = std::fs::read_to_string(dir.join("plate_1.gcode")).unwrap();

    let fil = Template::parse(raw.str("filament_start_gcode").unwrap()).unwrap();
    let mut ours = fil.render(&vars).unwrap();
    if !ours.ends_with('\n') {
        ours.push('\n');
    }
    assert_eq!(ours, between(&gcode, "; MACHINE_START_GCODE_END\n", ";VT0"));

    let lc = Template::parse(raw.str("layer_change_gcode").unwrap()).unwrap();
    nudl_bambu::vars::set_layer(&mut vars, 1, 0.4, 0.4);
    let mut ours = lc.render(&vars).unwrap();
    if !ours.ends_with('\n') {
        ours.push('\n');
    }
    assert!(gcode.contains(&ours), "layer change block:\n{ours}");

    let tl = Template::parse(raw.str("time_lapse_gcode").unwrap()).unwrap();
    nudl_bambu::vars::set_layer(&mut vars, 0, 0.2, 0.2);
    let ours = tl.render(&vars).unwrap();
    assert!(gcode.contains(ours.trim_end()), "timelapse block:\n{ours}");
}

#[test]
fn every_a1_template_renders_with_the_bundled_profile() {
    let set = nudl_profile::bundled::a1_standard_pla().unwrap();
    let raw = set.merged();
    let mut vars = start_vars(&raw, &benchy_plate());
    for key in [
        "machine_start_gcode",
        "machine_end_gcode",
        "layer_change_gcode",
        "time_lapse_gcode",
        "filament_start_gcode",
        "filament_end_gcode",
    ] {
        let src = raw.str(key).unwrap_or_else(|| panic!("{key} missing"));
        nudl_bambu::vars::set_layer(&mut vars, 2, 0.6, 0.6);
        Template::parse(src)
            .and_then(|t| t.render(&vars))
            .unwrap_or_else(|e| panic!("{key}: {e}"));
    }
}
