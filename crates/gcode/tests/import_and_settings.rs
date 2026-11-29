//! From the file to the package: a mesh with errors is repaired on opening
//! and prints as the sound one (#44), and a setting nudl does not apply is
//! told in the package, where `nudl check` finds it (#45).

use nudl_gcode::WriterOptions;
use nudl_gcode::export::export_gcode_3mf;
use nudl_profile::{BedType, Plate, PrintConfig, RawConfig};

fn a1() -> RawConfig {
    nudl_profile::bundled::a1_standard_pla().unwrap().merged()
}

/// A 20 mm cube as an STL: its 12 faces wound outward, then `edit`ed.
fn cube_stl(name: &str, edit: impl FnOnce(&mut Vec<[usize; 3]>)) -> std::path::PathBuf {
    let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let mut faces: Vec<[usize; 3]> = quads.iter().flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]]).collect();
    edit(&mut faces);
    let corner = |i: usize| [i & 1, (i >> 1) & 1, (i >> 2) & 1].map(|k| k as f32 * 20.0);
    let mut b = vec![0u8; 80];
    b.extend_from_slice(&u32::try_from(faces.len()).unwrap().to_le_bytes());
    for f in &faces {
        b.extend_from_slice(&[0u8; 12]);
        for &i in f {
            for c in corner(i) {
                b.extend_from_slice(&c.to_le_bytes());
            }
        }
        b.extend_from_slice(&[0, 0]);
    }
    let path = std::env::temp_dir().join(format!("nudl-gcode-{}-{name}.stl", std::process::id()));
    std::fs::write(&path, b).unwrap();
    path
}

fn slice(path: &std::path::Path, raw: &RawConfig, opts: &WriterOptions) -> nudl_gcode::export::Exported {
    let cfg = PrintConfig::from_raw(raw, BedType::TexturedPei).unwrap();
    let mesh = nudl_model::load_on_bed(path, (128.0, 128.0)).unwrap();
    let print = nudl_engine::slice(&mesh, &cfg).unwrap();
    export_gcode_3mf(&print, &cfg, raw, opts, "cube").unwrap()
}

#[test]
fn broken_cubes_print_as_the_sound_one() {
    let opts = WriterOptions { timelapse: false, ..WriterOptions::default() };
    let sound = cube_stl("sound", |_| {});
    let reference = slice(&sound, &a1(), &opts).gcode.gcode;
    let _ = std::fs::remove_file(&sound);
    type Edit = fn(&mut Vec<[usize; 3]>);
    let broken: [(&str, Edit); 4] = [
        ("flipped", |f| f[0].swap(1, 2)),
        ("missing", |f| {
            f.remove(5);
        }),
        ("degenerate", |f| f.push([0, 1, 1])),
        ("duplicate", |f| f.push(f[3])),
    ];
    for (name, edit) in broken {
        let path = cube_stl(name, edit);
        let gcode = slice(&path, &a1(), &opts).gcode.gcode;
        let _ = std::fs::remove_file(&path);
        assert!(gcode == reference, "{name}: the G-code differs from the sound cube's");
    }
}

#[test]
fn a_setting_nudl_does_not_apply_reaches_nudl_check() {
    let path = cube_stl("settings", |_| {});
    let mut raw = a1();
    let plain = slice(&path, &raw, &WriterOptions::default());
    raw.set_text("spiral_mode", "1");
    let cfg = PrintConfig::from_raw(&raw, BedType::TexturedPei).unwrap();
    let plate = Plate { objects: 1, filaments: 1, ..Plate::default() };
    let subs = nudl_engine::not_applied(&cfg, &raw, &plate);
    nudl_engine::record_substitutions(&mut raw, &subs);
    let told = slice(&path, &raw, &WriterOptions { not_applied: subs, ..WriterOptions::default() });
    let _ = std::fs::remove_file(&path);

    let text = String::from_utf8(told.gcode.gcode.clone()).unwrap();
    assert!(text.contains("; HEADER_BLOCK_END\n\n; not applied by nudl: spiral_mode = 1 (printed: 0)\n; CONFIG_BLOCK_START\n"));
    // The package says what was printed.
    assert!(text.contains("\n; spiral_mode = 0\n"));
    let report = nudl_check::check_bytes(&told.package).unwrap();
    assert!(report.passes());
    let issue = report.issues.iter().find(|i| i.code == "setting-not-applied").expect("told by the check");
    assert_eq!(issue.severity, nudl_check::Severity::Warning);
    assert_eq!(issue.message, "the slicer did not apply spiral_mode = 1 (printed: 0)");
    // Nothing to tell: the header is Bambu's, and the check is quiet.
    let plain_text = String::from_utf8(plain.gcode.gcode).unwrap();
    assert!(plain_text.contains("; HEADER_BLOCK_END\n\n; CONFIG_BLOCK_START\n"));
    let report = nudl_check::check_bytes(&plain.package).unwrap();
    assert!(!report.issues.iter().any(|i| i.code == "setting-not-applied"));
}
