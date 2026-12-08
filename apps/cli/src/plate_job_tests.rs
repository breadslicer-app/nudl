//! The shared plate step (`plate_job.rs`) on plates whose objects have
//! settings of their own (#60), checked on the G-code it writes: Z only
//! rises and every extrusion is at its layer's Z, `; LAYER_HEIGHT:` is the
//! step from the layer below and each object's own height where it prints,
//! the plastic per mm matches the height it prints at, the prime tower's
//! per Z step, no support inside another object, and `nudl check` passes.
//! Each review finding of the per-object series is one of these tests.

use std::sync::Arc;

use nudl_gcode::WriterOptions;
use nudl_model::{Object, WorldMesh};
use nudl_profile::{BedType, RawConfig, Refusal};
use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

use super::plate_job::{self, MultiJob, PlateInput, Stop};

/// A box from `lo` to `hi`, mm, faces outward.
fn cuboid(lo: [f32; 3], hi: [f32; 3]) -> IndexedMesh {
    let v = |x: usize, y: usize, z: usize| Vertex::new([[lo[0], hi[0]][x], [lo[1], hi[1]][y], [lo[2], hi[2]][z]]);
    let vertices = vec![v(0, 0, 0), v(1, 0, 0), v(1, 1, 0), v(0, 1, 0), v(0, 0, 1), v(1, 0, 1), v(1, 1, 1), v(0, 1, 1)];
    let f = IndexedTriangle::from_raw_indices;
    let faces = vec![
        f([0, 3, 2]),
        f([0, 2, 1]),
        f([4, 5, 6]),
        f([4, 6, 7]),
        f([3, 7, 6]),
        f([3, 6, 2]),
        f([0, 1, 5]),
        f([0, 5, 4]),
        f([1, 2, 6]),
        f([1, 6, 5]),
        f([0, 4, 7]),
        f([0, 7, 3]),
    ];
    IndexedMesh::new(None, vertices, faces)
}

/// A T: a 10 x 10 column 20 mm tall under a 10 x 40 slab 3 mm thick (both
/// ends overhang 15 mm), along Y.
fn shelf() -> IndexedMesh {
    nudl_model::merge([&cuboid([-5.0, -5.0, 0.0], [5.0, 5.0, 20.0]), &cuboid([-5.0, -20.0, 20.0], [5.0, 20.0, 23.0])])
}

/// An object of `mesh` with its footprint centred on `at` and `settings`.
fn object(name: &str, mesh: IndexedMesh, at: [f64; 2], settings: &[(&str, &str)]) -> Object {
    let mut o = Object::new(name.to_owned(), mesh, at);
    o.settings = Arc::new(settings.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect());
    o
}

fn raw(sets: &[(&str, &str)]) -> RawConfig {
    let mut r = nudl_profile::bundled::a1_standard_pla().unwrap().merged();
    for (k, v) in sets {
        r.set_text(k, v);
    }
    r
}

/// Two filaments, each object on `slots[i]`.
fn two_filaments(raw: &RawConfig, slots: &[usize]) -> MultiJob {
    MultiJob {
        slot_raws: vec![raw.clone(), raw.clone()],
        flush: vec![0.0, 200.0, 200.0, 0.0],
        runs: slots.iter().map(|&s| vec![(0, s)]).collect(),
        height_changes: Vec::new(),
    }
}

/// The plate sliced and exported: its G-code and its package.
fn run(objects: &[Object], raw: &RawConfig, multi: Option<&MultiJob>) -> Result<(String, Vec<u8>), Stop> {
    let meshes: Vec<Arc<WorldMesh>> = objects.iter().map(|o| Arc::new(o.world_mesh())).collect();
    let input = PlateInput { objects, meshes: &meshes, raw, bed: BedType::TexturedPei, multi, cancel: nudl_engine::Cancel::NEVER };
    let sliced = plate_job::slice(&input)?;
    let writer = WriterOptions { timelapse: false, end_lift: None, ..WriterOptions::default() };
    let exported = plate_job::export(&input, &sliced, &writer, "test", nudl_gcode::Plate::FIRST).map_err(Stop::Failed)?;
    Ok((String::from_utf8(exported.gcode.gcode.clone()).unwrap(), exported.package))
}

/// One extruding move: from, to, mm of filament, feature, line width and
/// the height it prints at (the last `; LAYER_HEIGHT:`), layer Z, the Z it
/// moved at.
#[derive(Clone, Debug)]
struct Move {
    a: (f64, f64),
    b: (f64, f64),
    e: f64,
    feature: String,
    width: f64,
    height: f64,
    layer_z: f64,
    z: f64,
}

/// A G-code's layers (Z, first marker) and extruding moves of the body.
struct Facts {
    layers: Vec<(f64, Option<f64>)>,
    moves: Vec<Move>,
}

fn facts(gcode: &str) -> Facts {
    let mut layers: Vec<(f64, Option<f64>)> = Vec::new();
    let mut moves = Vec::new();
    let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
    let (mut feature, mut width, mut height) = (String::new(), 0.0, 0.0);
    let mut body = false;
    let word = |line: &str, k: char| line.split_whitespace().find_map(|w| w.strip_prefix(k).and_then(|v| v.parse::<f64>().ok()));
    for line in gcode.lines() {
        if let Some(c) = line.strip_prefix("; ") {
            if c.starts_with("MACHINE_START_GCODE_END") {
                body = true;
            } else if c.starts_with("MACHINE_END_GCODE_START") {
                body = false;
            } else if let Some(v) = c.strip_prefix("Z_HEIGHT: ") {
                layers.push((v.parse().unwrap(), None));
            } else if let Some(v) = c.strip_prefix("LAYER_HEIGHT: ") {
                height = v.parse().unwrap();
                if let Some(l) = layers.last_mut()
                    && l.1.is_none()
                {
                    l.1 = Some(height);
                }
            } else if let Some(v) = c.strip_prefix("FEATURE: ") {
                v.clone_into(&mut feature);
            } else if let Some(v) = c.strip_prefix("LINE_WIDTH: ") {
                width = v.parse().unwrap();
            }
            continue;
        }
        let code = line.split(';').next().unwrap_or("");
        if !(code.starts_with("G1 ") || code.starts_with("G2 ") || code.starts_with("G3 ")) {
            continue;
        }
        let (nx, ny, nz) = (word(code, 'X').unwrap_or(x), word(code, 'Y').unwrap_or(y), word(code, 'Z').unwrap_or(z));
        let e = word(code, 'E').unwrap_or(0.0);
        if body && e > 0.0 && (nx - x).hypot(ny - y) > 0.0 && !layers.is_empty() {
            moves.push(Move {
                a: (x, y),
                b: (nx, ny),
                e,
                feature: feature.clone(),
                width,
                height,
                layer_z: layers.last().map_or(0.0, |l| l.0),
                z: nz,
            });
        }
        (x, y, z) = (nx, ny, nz);
    }
    Facts { layers, moves }
}

/// What every plate must give: Z only rises, every extrusion at its
/// layer's Z, each layer's first marker the step from the layer below,
/// walls' plastic per mm as for the height they print at, and `nudl check`
/// passes.
fn assert_sound(gcode: &str, package: &[u8]) -> Facts {
    let f = facts(gcode);
    assert!(!f.layers.is_empty());
    let mut below = 0.0;
    for &(z, first) in &f.layers {
        assert!(z > below + 1e-6, "Z {z} after {below}");
        let step = first.expect("every layer says its height");
        assert!((step - (z - below)).abs() < 2e-3, "layer {z}: LAYER_HEIGHT {step}, step {}", z - below);
        below = z;
    }
    for m in &f.moves {
        assert!((m.z - m.layer_z).abs() < 2e-3, "extrudes at Z {} on the layer at {}", m.z, m.layer_z);
    }
    // Plastic per mm of walls: Slic3r's section at the marked height, over
    // the 1.75 mm filament (flow ratio near 1).
    let area = std::f64::consts::PI * 0.875 * 0.875;
    for m in f.moves.iter().filter(|m| m.feature == "Inner wall") {
        let len = (m.b.0 - m.a.0).hypot(m.b.1 - m.a.1);
        if len < 2.0 {
            continue;
        }
        let want = nudl_engine::mm3_per_mm(m.width, m.height) / area;
        let ratio = m.e / len / want;
        assert!((0.85..1.15).contains(&ratio), "inner wall at Z {}: E/mm {} for height {} ({ratio:.2} of it)", m.layer_z, m.e / len, m.height);
    }
    let report = nudl_check::check_bytes(package).unwrap();
    assert!(report.passes(), "nudl check: {:?}", report.issues);
    f
}

/// The layers an object's box (grown by 1 mm) has extrusions on.
fn layers_in(f: &Facts, lo: (f64, f64), hi: (f64, f64)) -> usize {
    let mut zs: Vec<i64> = f
        .moves
        .iter()
        .filter(|m| (lo.0 - 1.0..=hi.0 + 1.0).contains(&m.b.0) && (lo.1 - 1.0..=hi.1 + 1.0).contains(&m.b.1) && !m.feature.contains("Brim"))
        .map(|m| (m.layer_z * 1000.0).round() as i64)
        .collect();
    zs.sort_unstable();
    zs.dedup();
    zs.len()
}

#[test]
fn objects_at_their_own_heights_print_by_z() {
    // A 20 mm cube at 0.12, one at 0.28, one at the plate's 0.2.
    let objects = [
        object("fine", cuboid([0.0; 3], [20.0, 20.0, 20.0]), [80.0, 128.0], &[("layer_height", "0.12")]),
        object("coarse", cuboid([0.0; 3], [20.0, 20.0, 20.0]), [128.0, 128.0], &[("layer_height", "0.28")]),
        object("plain", cuboid([0.0; 3], [20.0, 20.0, 20.0]), [176.0, 128.0], &[]),
    ];
    let (gcode, package) = run(&objects, &raw(&[]), None).unwrap();
    let f = assert_sound(&gcode, &package);
    // Bambu's layers (generate_object_layers): 0.2, then the object's own.
    assert_eq!(layers_in(&f, (70.0, 118.0), (90.0, 138.0)), 166);
    assert_eq!(layers_in(&f, (118.0, 118.0), (138.0, 138.0)), 72);
    assert_eq!(layers_in(&f, (166.0, 118.0), (186.0, 138.0)), 100);
    // Each object's walls print at its own height, marked where it prints.
    let fine: Vec<&Move> = f.moves.iter().filter(|m| m.b.0 < 100.0 && m.layer_z > 1.0).collect();
    assert!(fine.iter().all(|m| (m.height - 0.12).abs() < 1e-6), "the fine cube printed at another height");
    let coarse: Vec<&Move> = f.moves.iter().filter(|m| (110.0..150.0).contains(&m.b.0) && m.layer_z > 1.0).collect();
    assert!(coarse.iter().all(|m| (m.height - 0.28).abs() < 1e-6));
}

#[test]
fn a_setting_at_the_plates_value_changes_nothing() {
    let plain = [
        object("a", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [100.0, 128.0], &[]),
        object("b", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [156.0, 128.0], &[]),
    ];
    let mut same = plain.clone();
    same[0].settings = Arc::new(vec![("layer_height".into(), "0.20".into()), ("enable_support".into(), "0".into())]);
    same[1].settings = Arc::new(vec![("brim_type".into(), "auto_brim".into())]);
    let r = raw(&[]);
    assert_eq!(run(&plain, &r, None).unwrap().0, run(&same, &r, None).unwrap().0);
}

#[test]
fn layer_heights_bambu_refuses_are_refused_naming_the_object() {
    let r = raw(&[]);
    for (h, nozzle) in [("0", false), ("-0.1", false), ("abc", false), ("0.9", true)] {
        let objects = [
            object("shelf", shelf(), [100.0, 128.0], &[("layer_height", h)]),
            object("plain", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [156.0, 128.0], &[]),
        ];
        match run(&objects, &r, None) {
            Err(Stop::Refused(Refusal::ObjectLayerHeight { object, .. })) if !nozzle => assert_eq!(object, "shelf"),
            Err(Stop::Refused(Refusal::ObjectLayerAboveNozzle { object, .. })) if nozzle => assert_eq!(object, "shelf"),
            other => panic!("layer height {h}: {:?}", other.map(|_| ())),
        }
    }
    // A layer range above the nozzle too; one below the printer's limits
    // is warned about and sliced.
    let ranged = |h: &str| {
        let mut o = object("ranged", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [100.0, 128.0], &[]);
        o.layer_ranges = Arc::new(vec![nudl_model::LayerRange { min_z: 2.0, max_z: 4.0, settings: vec![("layer_height".into(), h.into())] }]);
        [o, object("plain", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [156.0, 128.0], &[])]
    };
    assert!(matches!(run(&ranged("0.9"), &r, None), Err(Stop::Refused(Refusal::ObjectLayerAboveNozzle { .. }))));
    let objects = ranged("0.05");
    let meshes: Vec<Arc<WorldMesh>> = objects.iter().map(|o| Arc::new(o.world_mesh())).collect();
    let input = PlateInput { objects: &objects, meshes: &meshes, raw: &r, bed: BedType::TexturedPei, multi: None, cancel: nudl_engine::Cancel::NEVER };
    let sliced = plate_job::slice(&input).unwrap();
    assert!(sliced.warnings.iter().any(|w| matches!(w, nudl_profile::PrintWarning::LayerHeightOutsideLimits { .. })));
}

/// Bambu refuses organic supports on an object whose layer ranges change
/// its heights ("Variable layer height is not supported with Organic
/// supports."), naming it; the default tree style slices (hybrid), and so
/// does a range at the object's own height.
#[test]
fn organic_supports_on_layer_ranges_are_refused_naming_the_object() {
    let ranged = |h: &str, style: &str| {
        let mut o = object("shelf", shelf(), [100.0, 128.0], &[("enable_support", "1"), ("support_style", style)]);
        o.layer_ranges = Arc::new(vec![nudl_model::LayerRange { min_z: 5.0, max_z: 9.0, settings: vec![("layer_height".into(), h.into())] }]);
        [o, object("plain", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [156.0, 128.0], &[])]
    };
    let r = raw(&[]);
    match run(&ranged("0.08", "tree_organic"), &r, None) {
        Err(Stop::Refused(e @ Refusal::OrganicVariableLayers { .. })) => {
            assert_eq!(e.to_string(), "shelf: Variable layer height is not supported with Organic supports.");
        }
        other => panic!("{:?}", other.map(|_| ())),
    }
    assert!(run(&ranged("0.08", "default"), &r, None).is_ok());
    assert!(run(&ranged("0.2", "tree_organic"), &r, None).is_ok());
    // Bambu's `has_support_material`: enforced layers or a raft count as
    // support material too, also with `enable_support` off (and also when
    // nudl itself would print the raft as none).
    for own in [[("enforce_support_layers", "3")], [("raft_layers", "2")]] {
        let mut objects = ranged("0.08", "tree_organic");
        let mut settings = vec![("enable_support".to_owned(), "0".to_owned()), ("support_style".to_owned(), "tree_organic".to_owned())];
        settings.extend(own.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        objects[0].settings = Arc::new(settings);
        assert!(matches!(run(&objects, &r, None), Err(Stop::Refused(Refusal::OrganicVariableLayers { .. }))), "{own:?}");
    }
    let mut off = ranged("0.08", "tree_organic");
    off[0].settings = Arc::new(vec![("enable_support".into(), "0".into()), ("support_style".into(), "tree_organic".into())]);
    assert!(run(&off, &r, None).is_ok());
}

#[test]
fn an_object_that_prints_nothing_is_never_dropped() {
    // 0.05 mm tall: the first layer's plane (0.1 mm) is above it.
    let objects = [
        object("wafer", cuboid([0.0; 3], [20.0, 20.0, 0.05]), [100.0, 128.0], &[("seam_position", "back")]),
        object("plain", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [156.0, 128.0], &[]),
    ];
    match run(&objects, &raw(&[]), None) {
        Err(Stop::Refused(Refusal::ObjectsPrintNothing { objects })) => assert_eq!(objects, "wafer"),
        other => panic!("{:?}", other.map(|_| ())),
    }
}

#[test]
fn support_keeps_out_of_another_objects_group() {
    // A shelf whose slab hangs over a short block at its own layer height:
    // the shelf's support must not print through the block.
    let block = cuboid([-4.0, -4.0, 0.0], [4.0, 4.0, 10.0]);
    for style in ["normal(auto)", "tree(auto)"] {
        let objects = [
            object("shelf", shelf(), [128.0, 128.0], &[]),
            object("block", block.clone(), [128.0, 142.0], &[("layer_height", "0.12")]),
        ];
        let (gcode, package) = run(&objects, &raw(&[("enable_support", "1"), ("support_type", style)]), None).unwrap();
        let f = assert_sound(&gcode, &package);
        let inside: f64 = f
            .moves
            .iter()
            .filter(|m| m.feature.starts_with("Support") && m.layer_z < 10.0)
            .filter(|m| {
                let p = ((m.a.0 + m.b.0) / 2.0, (m.a.1 + m.b.1) / 2.0);
                (124.3..131.7).contains(&p.0) && (138.3..145.7).contains(&p.1)
            })
            .map(|m| (m.b.0 - m.a.0).hypot(m.b.1 - m.a.1))
            .sum();
        assert!(inside < 0.5, "{style}: {inside:.1} mm of support inside the block");
        assert!(f.moves.iter().any(|m| m.feature.starts_with("Support")), "{style}: no support at all");
    }
}

#[test]
fn objects_crossing_are_not_ok_to_print() {
    // Two cubes overlapping 6 mm, in two groups: Bambu's conflict check.
    let objects = [
        object("left", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [118.0, 128.0], &[]),
        object("right", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [132.0, 128.0], &[("layer_height", "0.12")]),
    ];
    let (_, package) = run(&objects, &raw(&[]), None).unwrap();
    let report = nudl_check::check_bytes(&package).unwrap();
    assert!(!report.passes());
    assert!(report.issues.iter().any(|i| i.code == "objects-collide"), "{:?}", report.issues);
}

#[test]
fn a_prime_tower_needs_every_object_on_the_same_layers() {
    let objects = [
        object("fine", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [100.0, 128.0], &[("layer_height", "0.12")]),
        object("plain", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [156.0, 128.0], &[]),
    ];
    let r = raw(&[]);
    // Bambu refuses it (its CLI returns -51 on obj-heights with two
    // filaments)...
    match run(&objects, &r, Some(&two_filaments(&r, &[0, 1]))) {
        Err(Stop::Refused(Refusal::TowerLayerHeights { .. })) => {}
        other => panic!("{:?}", other.map(|_| ())),
    }
    // ...and slices it without the tower.
    let off = raw(&[("enable_prime_tower", "0")]);
    let (gcode, package) = run(&objects, &off, Some(&two_filaments(&off, &[0, 1]))).unwrap();
    assert_sound(&gcode, &package);
}

#[test]
fn the_prime_tower_prints_for_each_z_step() {
    // Two filaments, the same layers, one object with supports of its own:
    // the tower prints, as much plastic per mm as its Z step takes.
    let objects = [
        object("shelf", shelf(), [100.0, 128.0], &[("enable_support", "1")]),
        object("plain", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [156.0, 128.0], &[]),
    ];
    let r = raw(&[]);
    let (gcode, package) = run(&objects, &r, Some(&two_filaments(&r, &[0, 1]))).unwrap();
    let f = assert_sound(&gcode, &package);
    let area = std::f64::consts::PI * 0.875 * 0.875;
    let mut below = 0.0;
    let mut seen = 0;
    for &(z, _) in &f.layers {
        let step = z - below;
        below = z;
        for m in f.moves.iter().filter(|m| m.feature == "Prime tower" && (m.layer_z - z).abs() < 1e-6 && z > 0.3) {
            let len = (m.b.0 - m.a.0).hypot(m.b.1 - m.a.1);
            if len < 2.0 {
                continue;
            }
            seen += 1;
            let want = nudl_engine::mm3_per_mm(m.width, step) / area;
            let ratio = m.e / len / want;
            assert!((0.6..1.4).contains(&ratio), "tower at Z {z}: E/mm {} for a step of {step} ({ratio:.2})", m.e / len);
        }
    }
    assert!(seen > 0, "no prime tower printed");
}

/// An object of boxes given in bed coordinates (`[x0, y0, z0, x1, y1, z1]`),
/// left where they are.
fn placed(name: &str, boxes: &[[f32; 6]], settings: &[(&str, &str)]) -> Object {
    let meshes: Vec<IndexedMesh> = boxes.iter().map(|b| cuboid([b[0], b[1], b[2]], [b[3], b[4], b[5]])).collect();
    let (x0, y0) = boxes.iter().fold((f32::MAX, f32::MAX), |(x, y), b| (x.min(b[0]), y.min(b[1])));
    let (x1, y1) = boxes.iter().fold((f32::MIN, f32::MIN), |(x, y), b| (x.max(b[3]), y.max(b[4])));
    object(name, nudl_model::merge(meshes.iter()), [f64::from(x0 + x1) / 2.0, f64::from(y0 + y1) / 2.0], settings)
}

#[test]
fn two_groups_supports_do_not_overlap() {
    // Two hooks 2 mm apart overhanging toward each other, each supported at
    // its own height: their supports' first-layer pads met (both groups
    // extruded the same lines; the conflict check refused the plate).
    for style in ["tree(auto)", "normal(auto)"] {
        let objects = [
            placed("upper hook", &[[100.0, 120.0, 0.0, 110.0, 140.0, 20.0], [100.0, 120.0, 20.0, 150.0, 140.0, 22.0]], &[("layer_height", "0.12"), ("enable_support", "1"), ("support_type", style)]),
            placed("lower hook", &[[140.0, 120.0, 0.0, 150.0, 140.0, 10.0], [112.0, 120.0, 10.0, 150.0, 140.0, 12.0]], &[("layer_height", "0.28"), ("enable_support", "1"), ("support_type", style)]),
        ];
        let (gcode, package) = run(&objects, &raw(&[]), None).unwrap();
        // Sound, and nudl check passes: no objects-collide.
        assert_sound(&gcode, &package);
        assert!(facts(&gcode).moves.iter().any(|m| m.feature.starts_with("Support")), "{style}: no support");
    }
}

#[test]
fn the_skirt_stops_after_skirt_height_layers_with_two_filaments() {
    // Objects at 0.08 and 0.2 mm on two filaments (no tower): each
    // filament's slice had its own first three layers; the plate's are
    // 0.2, 0.28 and 0.36 (Bambu: skirt_done.size() < skirt_height).
    let objects = [
        object("fine", cuboid([0.0; 3], [20.0, 20.0, 5.0]), [100.0, 128.0], &[("layer_height", "0.08")]),
        object("plain", cuboid([0.0; 3], [20.0, 20.0, 5.0]), [156.0, 128.0], &[]),
    ];
    let r = raw(&[("enable_prime_tower", "0"), ("skirt_loops", "2"), ("skirt_height", "3"), ("skirt_distance", "3")]);
    let (gcode, package) = run(&objects, &r, Some(&two_filaments(&r, &[0, 1]))).unwrap();
    let f = assert_sound(&gcode, &package);
    let mut skirt: Vec<i64> = f.moves.iter().filter(|m| m.feature == "Skirt").map(|m| (m.layer_z * 1000.0).round() as i64).collect();
    skirt.sort_unstable();
    skirt.dedup();
    assert_eq!(skirt, vec![200, 280, 360]);
}

#[test]
fn settings_that_change_nothing_do_not_split_the_plate() {
    let plain = [
        object("a", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [100.0, 128.0], &[]),
        object("b", cuboid([0.0; 3], [20.0, 20.0, 10.0]), [156.0, 128.0], &[]),
    ];
    let r = raw(&[]);
    let (want, _) = run(&plain, &r, None).unwrap();
    // Support angles with supports off: the same G-code.
    let mut angles = plain.clone();
    angles[0].settings = Arc::new(vec![("support_angle".into(), "30".into()), ("support_threshold_angle".into(), "40".into())]);
    assert_eq!(run(&angles, &r, None).unwrap().0, want);
    // A raft (nudl prints none): the same print, told naming the object.
    let mut raft = plain.clone();
    raft[0].settings = Arc::new(vec![("raft_layers".into(), "2".into())]);
    let meshes: Vec<Arc<WorldMesh>> = raft.iter().map(|o| Arc::new(o.world_mesh())).collect();
    let input = PlateInput { objects: &raft, meshes: &meshes, raw: &r, bed: BedType::TexturedPei, multi: None, cancel: nudl_engine::Cancel::NEVER };
    let sliced = plate_job::slice(&input).unwrap();
    let told: Vec<String> = sliced.substitutions.iter().map(ToString::to_string).collect();
    assert_eq!(told, vec!["a: raft_layers = 2 is not implemented in nudl: printing 0 instead".to_owned()]);
    let (gcode, _) = run(&raft, &r, None).unwrap();
    let body = |g: &str| g.lines().filter(|l| !l.starts_with("; not applied by nudl")).map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(body(&gcode), body(&want));
}

/// Bambu compares the layers each object prints on, not the profiles: a
/// profile of the plain layers (or one that no longer fits its object, so
/// is not used) keeps the prime tower; variable layers on one object only
/// do not.
#[test]
fn a_prime_tower_takes_a_profile_of_the_same_layers() {
    let r = raw(&[]);
    let with = |profile: Vec<f64>| {
        let mut a = object("a", cuboid([0.0; 3], [20.0, 20.0, 20.0]), [100.0, 128.0], &[]);
        a.layer_height_profile = Arc::new(profile);
        [a, object("b", cuboid([0.0; 3], [20.0, 20.0, 20.0]), [156.0, 128.0], &[])]
    };
    let multi = two_filaments(&r, &[0, 1]);
    assert!(run(&with(vec![0.0, 0.2, 0.2, 0.2, 20.0, 0.2]), &r, Some(&multi)).is_ok());
    assert!(run(&with(vec![0.0, 0.2, 0.2, 0.2, 12.0, 0.2]), &r, Some(&multi)).is_ok());
    match run(&with(vec![0.0, 0.2, 0.2, 0.2, 0.2, 0.1, 20.0, 0.1]), &r, Some(&multi)) {
        Err(Stop::Refused(Refusal::TowerLayerHeights { object })) => assert_eq!(object, "b"),
        other => panic!("{:?}", other.map(|_| ())),
    }
}

/// Marks for the G-code-by-layer tests: a pause at 5 mm, custom G-code at
/// 9 mm and, when `to` is given, a filament change at 7 mm to that 1-based
/// filament.
fn marks(to: Option<usize>) -> nudl_model::custom_gcode::Info {
    use nudl_model::custom_gcode::{Info, Item, Kind, Mode};
    let mut items = vec![
        Item { print_z: 5.0, kind: Kind::PausePrint, extruder: 1, ..Item::default() },
        Item { print_z: 9.0, kind: Kind::Custom, extruder: 1, extra: "M117 here\nG4 S2".into(), ..Item::default() },
    ];
    if let Some(to) = to {
        items.push(Item { print_z: 7.0, kind: Kind::ToolChange, extruder: to, color: "#E02020".into(), ..Item::default() });
    }
    items.sort_by(|a, b| a.print_z.total_cmp(&b.print_z));
    Info { mode: if to.is_some() { Mode::MultiAsSingle } else { Mode::SingleExtruder }, items }
}

/// The G-code, package and figures a plate's marks give.
fn exported_with(input: &PlateInput<'_>, sliced: &plate_job::Sliced, codes: &nudl_model::custom_gcode::Info, filaments: usize) -> (Vec<u8>, Vec<u8>, String) {
    let writer = WriterOptions {
        timelapse: true,
        end_lift: None,
        custom_gcodes: codes.clone(),
        custom_mode: nudl_model::custom_gcode::Mode::of_print(filaments, plate_job::object_filaments(input.objects)),
        ..WriterOptions::default()
    };
    let e = plate_job::export(input, sliced, &writer, "test", nudl_gcode::Plate::FIRST).unwrap();
    let s = &e.gcode.stats;
    let figures = format!("{} {} {:?} {} {}", s.total_time_s, s.filament_weight_g, s.filament_weights_g, s.tool_changes, s.layer_count);
    (e.gcode.gcode.clone(), e.package, figures)
}

/// A mark edit redoes only what Bambu redoes (`Print::apply`: a pause or
/// custom G-code `psGCodeExport`, a filament change `psWipeTower` too), on
/// the objects already sliced: the G-code, package, time and filament are
/// byte for byte a full slice's with the same marks.
#[test]
fn a_mark_edit_on_the_kept_slice_is_a_full_slice() {
    let raw = raw(&[]);
    let objects = vec![object("cube", cuboid([-10.0, -10.0, 0.0], [10.0, 10.0, 20.0]), [128.0, 128.0], &[])];
    let meshes: Vec<Arc<WorldMesh>> = objects.iter().map(|o| Arc::new(o.world_mesh())).collect();
    // One filament: pause and custom G-code re-export the same slice.
    let input = PlateInput { objects: &objects, meshes: &meshes, raw: &raw, bed: BedType::TexturedPei, multi: None, cancel: nudl_engine::Cancel::NEVER };
    let codes = marks(None);
    let kept = plate_job::slice(&input).unwrap();
    let before = exported_with(&input, &kept, &nudl_model::custom_gcode::Info::default(), 1);
    let edited = exported_with(&input, &kept, &codes, 1);
    let full = exported_with(&input, &plate_job::slice(&input).unwrap(), &codes, 1);
    assert!(edited == full, "a pause re-exported differs from a full slice");
    assert!(edited.0 != before.0 && String::from_utf8_lossy(&edited.0).contains("; PAUSE_PRINTING\nM400 U1\n"));
    // Two filaments, the plate on one: a filament change by height redoes
    // the plan on the objects sliced without it.
    let mut multi = two_filaments(&raw, &[0]);
    let codes = marks(Some(2));
    let objects_sliced = {
        let input = PlateInput { multi: Some(&multi), ..input };
        plate_job::slice_objects(&input).unwrap()
    };
    multi.height_changes = codes.tool_changes(2, 1);
    assert_eq!(multi.height_changes.len(), 1);
    let input = PlateInput { multi: Some(&multi), ..input };
    let edited = exported_with(&input, &plate_job::assemble(objects_sliced, Some(&multi)).unwrap(), &codes, 2);
    let full = exported_with(&input, &plate_job::slice(&input).unwrap(), &codes, 2);
    assert!(edited == full, "a filament change on the kept objects differs from a full slice");
    assert!(edited.2.contains(" 1 100"), "one filament change, 100 layers: {}", edited.2);
}

/// A filament change by height prints with no prime tower (#48, the user's
/// call: the A1's change block purges into the chute; Bambu builds one),
/// as Bambu's change without a tower (`GCode::set_extruder`), and keeps the
/// timelapse of every layer; objects on two filaments keep their tower.
#[test]
fn a_filament_change_by_height_has_no_prime_tower() {
    let raw = raw(&[]);
    let cube = || object("cube", cuboid([-10.0, -10.0, 0.0], [10.0, 10.0, 20.0]), [128.0, 128.0], &[]);
    let objects = vec![cube()];
    let meshes: Vec<Arc<WorldMesh>> = objects.iter().map(|o| Arc::new(o.world_mesh())).collect();
    let mut multi = two_filaments(&raw, &[0]);
    let codes = marks(Some(2));
    multi.height_changes = codes.tool_changes(2, 1);
    let input = PlateInput { objects: &objects, meshes: &meshes, raw: &raw, bed: BedType::TexturedPei, multi: Some(&multi), cancel: nudl_engine::Cancel::NEVER };
    let sliced = plate_job::slice(&input).unwrap();
    assert!(sliced.tower.is_none());
    let (gcode, package, figures) = exported_with(&input, &sliced, &codes, 2);
    let gcode = String::from_utf8(gcode).unwrap();
    for tower in ["WIPE_TOWER", "Prime tower", "CP TOOLCHANGE"] {
        assert!(!gcode.contains(tower), "{tower} in a print with no tower");
    }
    assert!(gcode.contains("M620 S1A") && gcode.contains("\nT1\n"), "the change is there");
    assert!(gcode.contains("; filament end gcode \n") && gcode.contains("M104 S220 ; set nozzle temperature\n; filament start gcode\n"));
    // The layer starts with the change: Bambu's order, the lift only after
    // the toolchange retraction and the old filament's end G-code.
    let at = gcode.find("M620 S1A").unwrap();
    let start = gcode[..at].rfind("; CHANGE_LAYER").unwrap();
    let head = &gcode[start..at];
    let pos = |s: &str| head.find(s).unwrap_or_else(|| panic!("{s} missing before the change:\n{head}"));
    assert!(pos("M991") < pos("G1 E-1.2") && pos("G1 E-1.2") < pos("; filament end gcode") && pos("; filament end gcode") < pos("G3 Z"), "{head}");
    assert_eq!(head.matches("G3 Z").count(), 1, "one lift:\n{head}");
    assert!(figures.contains(" 1 100"), "{figures}");
    let layers = gcode.matches("; CHANGE_LAYER").count();
    assert_eq!(gcode.matches("\nM1004 S5 P1").count(), layers, "a timelapse frame every layer");
    assert_sound(&gcode, &package);
    // Objects on two filaments: the tower stays.
    let two = vec![object("a", cuboid([-5.0, -5.0, 0.0], [5.0, 5.0, 10.0]), [110.0, 128.0], &[]), object("b", cuboid([-5.0, -5.0, 0.0], [5.0, 5.0, 10.0]), [146.0, 128.0], &[])];
    let (gcode, _) = run(&two, &raw, Some(&two_filaments(&raw, &[0, 1]))).unwrap();
    assert!(gcode.contains("; WIPE_TOWER_START"), "objects on two filaments keep the tower");
}
