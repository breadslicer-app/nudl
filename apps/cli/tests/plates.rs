//! A project of three plates exported as one `.gcode.3mf` holds, plate by
//! plate, the G-code each plate gives sliced alone.

use std::io::Read as _;
use std::path::Path;
use std::process::Command;

use nudl_model::Object;
use nudl_model::plates::{PlateInfo, PlateLayout, SavePlates};
use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

/// A box of whole millimetres, a corner at the origin.
fn cuboid(x: f32, y: f32, z: f32) -> IndexedMesh {
    let v = [[0.0, 0.0, 0.0], [x, 0.0, 0.0], [x, y, 0.0], [0.0, y, 0.0], [0.0, 0.0, z], [x, 0.0, z], [x, y, z], [0.0, y, z]];
    let f: [[u32; 3]; 12] = [[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4], [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7]];
    IndexedMesh::new(
        None,
        v.iter().map(|p| Vertex::new(*p)).collect(),
        f.iter().map(|t| IndexedTriangle::from_raw_indices(*t)).collect(),
    )
}

fn slice(dir: &Path, project: &Path, out: &str, args: &[&str]) -> Vec<u8> {
    let out = dir.join(out);
    let status = Command::new(env!("CARGO_BIN_EXE_nudl"))
        .arg("slice")
        .arg(project)
        .args(args)
        .arg("-o")
        .arg(&out)
        .args(["--no-caliper"])
        .status()
        .expect("nudl runs");
    assert!(status.success(), "nudl slice {} {args:?}", project.display());
    std::fs::read(out).expect("package")
}

fn entry(package: &[u8], name: &str) -> Vec<u8> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(package)).expect("zip");
    let mut out = Vec::new();
    zip.by_name(name).unwrap_or_else(|e| panic!("{name}: {e}")).read_to_end(&mut out).expect("read");
    out
}

#[test]
fn each_plate_of_the_export_is_that_plate_sliced_alone() {
    let dir = std::env::temp_dir().join(format!("nudl-cli-plates-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let layout = PlateLayout::new([0.0, 0.0], [256.0, 256.0]);
    // Each plate's objects, as they stand on plate 1 (centred as a group,
    // so a plate opened alone stays where it is).
    let plates: Vec<Vec<(&str, IndexedMesh, [f64; 2])>> = vec![
        vec![("cube_a", cuboid(20.0, 20.0, 20.0), [103.0, 128.0]), ("cube_b", cuboid(20.0, 20.0, 20.0), [153.0, 128.0])],
        vec![("bar", cuboid(40.0, 15.0, 6.0), [128.0, 128.0])],
        vec![("post", cuboid(12.0, 12.0, 30.0), [128.0, 128.0])],
    ];
    let mut all = Vec::new();
    let mut plate_of = Vec::new();
    for (p, objects) in plates.iter().enumerate() {
        let o = layout.offset(p);
        for (name, mesh, at) in objects {
            all.push(Object::new((*name).into(), mesh.clone(), [at[0] + o[0], at[1] + o[1]]));
            plate_of.push(Some(p));
        }
    }
    let info = vec![
        PlateInfo { name: "Cubes".into(), ..PlateInfo::default() },
        PlateInfo { name: "Bar".into(), ..PlateInfo::default() },
        PlateInfo { name: "Post".into(), ..PlateInfo::default() },
    ];
    let project = dir.join("three.3mf");
    let save = SavePlates { layout, plates: &info, plate_of: &plate_of, machine_gcodes: ("", "") };
    nudl_model::save_project_plates(&all, Some(&save), &project).expect("save");
    let merged = slice(&dir, &project, "all.gcode.3mf", &["--all-plates"]);
    // Plate 2 alone, as Bambu exports one plate: its files numbered 2.
    let second = slice(&dir, &project, "p2.gcode.3mf", &["--plate", "2"]);
    assert_eq!(entry(&second, "Metadata/plate_2.gcode"), entry(&merged, "Metadata/plate_2.gcode"));
    for (p, objects) in plates.iter().enumerate() {
        let alone: Vec<Object> = objects.iter().map(|(name, mesh, at)| Object::new((*name).into(), mesh.clone(), *at)).collect();
        let path = dir.join(format!("alone-{}.3mf", p + 1));
        nudl_model::save_project(&alone, &path).expect("save one plate");
        let one = slice(&dir, &path, &format!("alone-{}.gcode.3mf", p + 1), &["--plate", "1"]);
        let a = entry(&merged, &format!("Metadata/plate_{}.gcode", p + 1));
        let b = entry(&one, "Metadata/plate_1.gcode");
        if a != b {
            std::fs::write(dir.join("a.gcode"), &a).unwrap();
            std::fs::write(dir.join("b.gcode"), &b).unwrap();
        }
        assert!(a == b, "plate {}: the export's G-code differs from the plate sliced alone ({} vs {} bytes, in {})", p + 1, a.len(), b.len(), dir.display());
    }
    let ms = String::from_utf8(entry(&merged, "Metadata/model_settings.config")).unwrap();
    for name in ["Cubes", "Bar", "Post"] {
        assert!(ms.contains(&format!(r#"<metadata key="plater_name" value="{name}"/>"#)), "{ms}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
