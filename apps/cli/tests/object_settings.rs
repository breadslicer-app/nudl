//! `nudl slice` on projects whose objects have settings of their own (#60):
//! what it tells about the settings nudl prints with the plate's or does
//! not have, naming each object by its own name.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use nudl_model::Object;
use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

fn cuboid(x: f32, y: f32, z: f32) -> IndexedMesh {
    let v = [[0.0, 0.0, 0.0], [x, 0.0, 0.0], [x, y, 0.0], [0.0, y, 0.0], [0.0, 0.0, z], [x, 0.0, z], [x, y, z], [0.0, y, z]];
    let f: [[u32; 3]; 12] = [[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4], [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7]];
    IndexedMesh::new(
        None,
        v.iter().map(|p| Vertex::new(*p)).collect(),
        f.iter().map(|t| IndexedTriangle::from_raw_indices(*t)).collect(),
    )
}

/// A project of a "pin" with `settings` beside a plain "block", saved and
/// sliced: what `nudl slice` says on stderr.
fn told(dir: &Path, name: &str, settings: &[(&str, &str)]) -> String {
    let mut pin = Object::new("pin".into(), cuboid(8.0, 8.0, 20.0), [100.0, 128.0]);
    pin.settings = Arc::new(settings.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect());
    let block = Object::new("block".into(), cuboid(20.0, 20.0, 10.0), [156.0, 128.0]);
    let project = dir.join(format!("{name}.3mf"));
    nudl_model::save_project(&[pin, block], &project).expect("saved");
    let out = Command::new(env!("CARGO_BIN_EXE_nudl"))
        .arg("slice")
        .arg(&project)
        .args(["--no-caliper", "-o"])
        .arg(dir.join(format!("{name}.gcode.3mf")))
        .output()
        .expect("nudl runs");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn what_an_object_asks_that_nudl_does_not_apply_is_told_by_its_name() {
    let dir = std::env::temp_dir().join(format!("nudl-cli-object-settings-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A writer's option alone (the plate path is not taken) and beside a
    // layer height of its own (the plate path is).
    let note = "note: pin: its own support_speed not applied";
    assert!(told(&dir, "alone", &[("support_speed", "40")]).contains(note));
    assert!(told(&dir, "grouped", &[("support_speed", "40"), ("layer_height", "0.12")]).contains(note));
    // A raft nudl prints as none: told, naming the object.
    assert!(told(&dir, "raft", &[("raft_layers", "2")]).contains("pin: raft_layers = 2 is not implemented in nudl"));
    let _ = std::fs::remove_dir_all(&dir);
}
