//! The writer on hand-built prints: file structure, extrusion math, speed
//! caps, progress lines, and the `.gcode.3mf` round trip.

use std::io::Read;

use nudl_engine::{ExtrusionPath, LayerToolpaths, Role, SlicedPrint};
use nudl_gcode::export::export_gcode_3mf;
use nudl_gcode::{WriterOptions, mm3_per_mm, write_gcode};
use nudl_geom::point_mm;
use nudl_profile::{BedType, PrintConfig, RawConfig};

fn a1() -> (PrintConfig, RawConfig) {
    let raw = nudl_profile::bundled::a1_standard_pla().unwrap().merged();
    let cfg = PrintConfig::from_raw(&raw, BedType::TexturedPei).unwrap();
    (cfg, raw)
}

/// `layers` layers of a 20 mm square: 2 walls and a few infill lines.
fn squares(layers: usize, h: f64) -> SlicedPrint {
    squares_of(layers, h, 20.0)
}

/// `layers` layers of a square of side `size` centred on the bed.
fn squares_of(layers: usize, h: f64, size: f64) -> SlicedPrint {
    let x0 = 128.0 - size / 2.0;
    let sq = |o: f64, s: f64| {
        vec![
            point_mm(x0 + o, x0 + o),
            point_mm(x0 + s - o, x0 + o),
            point_mm(x0 + s - o, x0 + s - o),
            point_mm(x0 + o, x0 + s - o),
        ]
    };
    let layers = (0..layers)
        .map(|i| {
            let mut paths = vec![
                ExtrusionPath { role: Role::InnerWall, points: sq(0.62, size), closed: true, width: 0.45, height: h, speed_cap: 0.0 },
                ExtrusionPath { role: Role::OuterWall, points: sq(0.21, size), closed: true, width: 0.42, height: h, speed_cap: 0.0 },
            ];
            let lines = ((size - 4.0) / 2.0) as u32;
            for k in 0..lines {
                let y = x0 + 2.0 + 2.0 * f64::from(k);
                paths.push(ExtrusionPath {
                    role: if i == 0 { Role::BottomSurface } else { Role::SparseInfill },
                    points: vec![point_mm(x0 + 1.5, y), point_mm(x0 + size - 1.5, y)],
                    closed: false,
                    width: 0.45,
                    height: h,
                    speed_cap: 0.0,
                });
            }
            LayerToolpaths { index: i, print_z: h * (i + 1) as f64, height: h, paths, ..LayerToolpaths::default() }
        })
        .collect::<Vec<_>>();
    let top = h * layers.len() as f64;
    let x1 = x0 + size;
    SlicedPrint {
        layers,
        first_layer_bounds: ((x0, x0), (x1, x1)),
        leveling_bounds: ((x0, x0), (x1, x1)),
        bounds: ((x0, x0, 0.0), (x1, x1, top)),
        timings: Vec::new(),
    }
}

#[test]
fn file_has_bambus_blocks_and_one_change_per_layer() {
    let (cfg, raw) = a1();
    let out = write_gcode(&squares(10, 0.2), &cfg, &raw, &WriterOptions::default()).unwrap();
    let g = String::from_utf8(out.gcode).unwrap();
    for marker in [
        "; HEADER_BLOCK_START\n",
        "; total layer number: 10\n",
        "; CONFIG_BLOCK_START\n",
        "; layer_height = 0.2\n",
        "; CONFIG_BLOCK_END\n",
        "; EXECUTABLE_BLOCK_START\nM73 P0 R",
        "; MACHINE_START_GCODE_END\n",
        "M83 ; use relative distances for extrusion\n",
        "; FEATURE: Outer wall\n",
        "; LINE_WIDTH: 0.42\n",
        "M991 S0 P9 ;notify layer change\n",
        "; MACHINE_END_GCODE_START\n",
        "M73 P100 R0\n; EXECUTABLE_BLOCK_END\n",
    ] {
        assert!(g.contains(marker), "missing {marker:?}");
    }
    assert_eq!(g.matches("; CHANGE_LAYER\n").count(), 10);
    // The A1 levels the bed over the print's footprint.
    assert!(g.contains("G29 A1 X118 Y118 I20 J20"));
    // Progress never goes back.
    let mut last = 0;
    for l in g.lines().filter(|l| l.starts_with("M73 P")) {
        let p: u32 = l[5..].split(' ').next().unwrap().parse().unwrap();
        assert!(p >= last, "{l}");
        last = p;
    }
    assert_eq!(out.stats.layer_count, 10);
    assert!(out.stats.total_time_s > out.stats.model_time_s);
}

#[test]
fn extrusion_follows_the_flow_model() {
    let (cfg, raw) = a1();
    let print = squares(3, 0.2);
    let out = write_gcode(&print, &cfg, &raw, &WriterOptions { timelapse: false, end_lift: None, objects: Vec::new(), not_applied: Vec::new() }).unwrap();
    // Expected filament: sum over paths of length * mm3/mm / filament area * flow ratio.
    let mut expect = 0.0;
    for l in &print.layers {
        for p in &l.paths {
            expect += p.length_mm() * mm3_per_mm(p.width, p.height);
        }
    }
    expect *= cfg.filament_flow_ratio / cfg.filament_area();
    let got = out.stats.filament_length_mm;
    assert!((got - expect).abs() < 1e-3 * expect, "{got} vs {expect}");
    // One 17 mm sparse line, 0.45 x 0.2: E = 17 * 0.081416 / 2.405 * 0.98.
    let e = 17.0 * mm3_per_mm(0.45, 0.2) / cfg.filament_area() * cfg.filament_flow_ratio;
    let g = String::from_utf8(out.gcode).unwrap();
    let line = format!("G1 X136.5 Y120 E{}", format!("{e:.5}").trim_start_matches('0'));
    assert!(g.contains("; LINE_WIDTH: 0.42
"));
    assert!(g.contains(&line), "missing {line}");
}

#[test]
fn speed_is_capped_by_volumetric_flow() {
    let (cfg, raw) = a1();
    let out = write_gcode(&squares_of(3, 0.2, 100.0), &cfg, &raw, &WriterOptions { timelapse: false, end_lift: None, objects: Vec::new(), not_applied: Vec::new() }).unwrap();
    let g = String::from_utf8(out.gcode).unwrap();
    // A big layer is not slowed down for cooling. Inner wall 300 mm/s at 0.45 x 0.2 exceeds 21 mm³/s: 21 / 0.081416 = 257.93 mm/s,
    // what Bambu writes for the same wall (F15476.087).
    assert!(g.contains("G1 F15476.087\n"));
    // The first layer uses the first-layer speed (50 mm/s).
    assert!(g.contains("G1 F3000\n"));
}

#[test]
fn short_layers_slow_down_and_cool() {
    let (cfg, raw) = a1();
    let out = write_gcode(&squares(5, 0.2), &cfg, &raw, &WriterOptions { timelapse: false, end_lift: None, objects: Vec::new(), not_applied: Vec::new() }).unwrap();
    // A 20 mm square layer takes well under 6 s: it is slowed to about the
    // minimum layer time and gets the full fan.
    let t = out.stats.layer_times_s[3];
    assert!(t > 0.8 * cfg.slow_down_layer_time, "layer time {t}");
    let g = String::from_utf8(out.gcode).unwrap();
    let full = format!("M106 S{}", (cfg.fan_max_speed * 2.55).round());
    assert!(g.contains(&full), "missing {full}");
}

#[test]
fn package_round_trip() {
    let (cfg, raw) = a1();
    let ex = export_gcode_3mf(&squares(10, 0.2), &cfg, &raw, &WriterOptions::default(), "cube").unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(ex.package)).unwrap();
    let mut g = Vec::new();
    zip.by_name("Metadata/plate_1.gcode").unwrap().read_to_end(&mut g).unwrap();
    assert_eq!(g, ex.gcode.gcode);
    let mut md5 = String::new();
    zip.by_name("Metadata/plate_1.gcode.md5").unwrap().read_to_string(&mut md5).unwrap();
    assert_eq!(md5, nudl_bambu::package::md5_upper_hex(&g));
    let mut png = Vec::new();
    zip.by_name("Metadata/plate_1.png").unwrap().read_to_end(&mut png).unwrap();
    assert_eq!(&png[..4], b"\x89PNG");
}

/// Several filaments loaded, one used (no change, no prime tower): the
/// print is the one-filament print, the A1's timelapse on every layer
/// included, as Bambu's (Benchy with four filaments loaded took 6 minutes
/// less and cooled otherwise without it).
#[test]
fn one_filament_used_of_several_keeps_the_timelapse() {
    let (cfg, raw) = a1();
    let print = squares(6, 0.2);
    let opts = WriterOptions { timelapse: true, ..WriterOptions::default() };
    let count = |g: &[u8]| String::from_utf8_lossy(g).matches("; SKIPTYPE: timelapse").count();
    let single = write_gcode(&print, &cfg, &raw, &opts).unwrap();
    assert!(count(&single.gcode) >= 6);
    let plan = nudl_gcode::multi::ToolPlan { runs: vec![vec![(0, 0)]; 6], first_filament: 0, slots: 4 };
    let slots = vec![raw.clone(); 4];
    let flush = vec![0.0; 16];
    let multi = nudl_gcode::MultiFilament { plan: &plan, slots: &slots, flush: &flush };
    let out = nudl_gcode::write_gcode_multi(&print, &cfg, &raw, &opts, &multi).unwrap();
    assert_eq!(count(&out.gcode), count(&single.gcode), "a timelapse per layer");
    assert!((out.stats.total_time_s - single.stats.total_time_s).abs() < 1.0, "{} vs {}", out.stats.total_time_s, single.stats.total_time_s);
}
