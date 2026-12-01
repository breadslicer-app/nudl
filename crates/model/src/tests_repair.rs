//! Meshes with errors are repaired as they load (Bambu's
//! `trianglemesh_repair_on_import`), in every format; sound meshes stay as
//! the file has them. The broken cubes are generated here.

use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

use super::*;

const SIZE: f32 = 20.0;

/// A 20 mm cube's 12 faces wound outward, as corner indices (x + 2y + 4z).
fn cube_faces() -> Vec<[usize; 3]> {
    let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    quads.iter().flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]]).collect()
}

fn corner(i: usize) -> [f32; 3] {
    [(i & 1) as f32 * SIZE, ((i >> 1) & 1) as f32 * SIZE, ((i >> 2) & 1) as f32 * SIZE]
}

/// The cube with one defect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Defect {
    None,
    /// Face 0 wound the other way.
    Flipped,
    /// Face 0 left out: a hole.
    Missing,
    /// A face naming one corner twice.
    Degenerate,
    /// Face 3 stored twice.
    Duplicate,
}

fn faces(defect: Defect) -> Vec<[usize; 3]> {
    let mut f = cube_faces();
    match defect {
        Defect::None => {}
        Defect::Flipped => f[0].swap(1, 2),
        Defect::Missing => {
            f.remove(0);
        }
        Defect::Degenerate => f.push([0, 1, 1]),
        Defect::Duplicate => f.push(f[3]),
    }
    f
}

fn temp(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("nudl-repair-{}-{name}", std::process::id()))
}

fn write_stl(path: &Path, faces: &[[usize; 3]]) {
    let mut b = vec![0u8; 80];
    b.extend_from_slice(&u32::try_from(faces.len()).unwrap().to_le_bytes());
    for f in faces {
        b.extend_from_slice(&[0u8; 12]);
        for &i in f {
            for c in corner(i) {
                b.extend_from_slice(&c.to_le_bytes());
            }
        }
        b.extend_from_slice(&[0, 0]);
    }
    std::fs::write(path, b).unwrap();
}

fn write_obj(path: &Path, faces: &[[usize; 3]]) {
    let mut s = String::new();
    for i in 0..8 {
        let [x, y, z] = corner(i);
        s.push_str(&format!("v {x} {y} {z}\n"));
    }
    for f in faces {
        s.push_str(&format!("f {} {} {}\n", f[0] + 1, f[1] + 1, f[2] + 1));
    }
    std::fs::write(path, s).unwrap();
}

fn indexed(faces: &[[usize; 3]]) -> IndexedMesh {
    let vertices = (0..8).map(|i| Vertex::new(corner(i))).collect();
    let tris = faces.iter().map(|f| IndexedTriangle::from_raw_indices(f.map(|i| i as u32))).collect();
    IndexedMesh::new(None, vertices, tris)
}

/// A Bambu-style 3MF of one object with `faces`, written by nudl's saver.
fn write_3mf(path: &Path, faces: &[[usize; 3]]) {
    let object = Object::new("cube".into(), indexed(faces), [128.0, 128.0]);
    save_project(&[object], path).unwrap();
}

/// The signed volume of a mesh, mm³ (positive when it faces outward).
fn volume(mesh: &IndexedMesh) -> f64 {
    let v = mesh.vertices();
    mesh.faces()
        .iter()
        .map(|t| {
            let [a, b, c] = t.vertices.map(|i| <[f32; 3]>::from(v[usize::from(i)]).map(f64::from));
            (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0])) / 6.0
        })
        .sum()
}

fn expected(defect: Defect) -> Option<Repaired> {
    let r = Repaired::default();
    match defect {
        Defect::None => None,
        Defect::Flipped => Some(Repaired { flipped_faces: 1, ..r }),
        Defect::Missing => Some(Repaired { holes_filled: 1, faces_added: 1, rebuilt: true, ..r }),
        Defect::Degenerate | Defect::Duplicate => Some(Repaired { faces_removed: 1, rebuilt: true, ..r }),
    }
}

const DEFECTS: [Defect; 5] = [Defect::None, Defect::Flipped, Defect::Missing, Defect::Degenerate, Defect::Duplicate];

fn check(o: &Object, defect: Defect, format: &str) {
    assert_eq!(o.repaired, expected(defect), "{format} {defect:?}");
    assert!(o.mesh.is_sliceable(), "{format} {defect:?}");
    assert_eq!(o.mesh.faces().len(), 12, "{format} {defect:?}");
    let v = volume(&o.mesh);
    assert!((v - 8000.0).abs() < 1e-2, "{format} {defect:?}: volume {v}");
}

#[test]
fn broken_cubes_are_repaired_on_opening_in_every_format() {
    for defect in DEFECTS {
        for (format, write) in [
            ("stl", write_stl as fn(&Path, &[[usize; 3]])),
            ("obj", write_obj),
            ("3mf", write_3mf),
        ] {
            let path = temp(&format!("{defect:?}.{format}"));
            write(&path, &faces(defect));
            let (objects, notes) = load_objects_noted(&path, [128.0, 128.0]).unwrap();
            let bed = load_on_bed_volumes(&path, (128.0, 128.0)).unwrap();
            let _ = std::fs::remove_file(&path);
            assert_eq!(objects.len(), 1);
            check(&objects[0], defect, format);
            // The loader's notes are a .bread file's; the repair has its own.
            assert!(notes.is_empty(), "{notes:?}");
            assert_eq!(repair_notes(&objects).len(), usize::from(defect != Defect::None));
            // `nudl slice`'s loader: repaired too, and told.
            assert!(bed.mesh.is_sliceable(), "{format} {defect:?}");
            assert_eq!(bed.mesh.faces().len(), 12);
            let told = bed.notes.iter().any(|n| n.contains("repaired on opening"));
            assert_eq!(told, defect != Defect::None, "{format} {defect:?}: {:?}", bed.notes);
        }
    }
}

#[test]
fn a_sound_mesh_is_never_touched() {
    let path = temp("sound.stl");
    write_stl(&path, &faces(Defect::None));
    let before = sc_mesh_formats::load_mesh_from_path(&path, None, None).unwrap();
    let leaves = sc_sl1cer::sliceable_leaves(&before.graph).unwrap();
    let raw = sc_scene::bake::bake_leaf_to_world(&before.graph, leaves[0]).unwrap();
    let mut mesh = raw.clone();
    assert_eq!(repair_for_slicing(&mut mesh), None);
    assert_eq!(mesh.vertices(), raw.vertices());
    assert_eq!(mesh.faces(), raw.faces());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_repair_note_says_what_changed() {
    let r = Repaired { flipped_faces: 1, holes_filled: 2, faces_added: 3, ..Repaired::default() };
    assert_eq!(repair_note("cube", &r), "cube: the mesh had errors, repaired on opening: 1 face flipped, 2 holes filled (3 faces added)");
    assert_eq!(r.errors(), 3);
}

/// A mesh Bambu sees no error in, but nudl's slicer refuses as it is (edges
/// where 4 faces meet that do not part into 2 solids), is readied quietly:
/// no note, no Caliper. Each real defect is one Bambu sees.
#[test]
fn a_mesh_sound_to_bambu_is_readied_quietly() {
    // Face 3 lies there twice more, both ways round: its edges have 4 faces.
    let mut f = cube_faces();
    let extra = f[3];
    f.push(extra);
    f.push([extra[0], extra[2], extra[1]]);
    let mut mesh = indexed(&f);
    assert!(!has_visible_errors(&mesh));
    assert!(!mesh.is_sliceable(), "the slicer refuses it as it is");
    let r = repair_for_slicing(&mut mesh).expect("readied");
    assert!(r.quiet, "{r:?}");
    assert!(mesh.is_sliceable());
    let mut object = Object::new("fin".into(), indexed(&cube_faces()), [128.0, 128.0]);
    object.repaired = Some(r);
    assert!(repair_notes(&[object]).is_empty());
    for d in [Defect::Flipped, Defect::Missing, Defect::Degenerate, Defect::Duplicate] {
        assert!(has_visible_errors(&indexed(&faces(d))), "{d:?}");
    }
    assert!(!has_visible_errors(&indexed(&faces(Defect::None))));
}

/// Four faces on an edge, three walking it one way: they wind against each
/// other, which Bambu counts (an even count alone is not sound).
#[test]
fn an_even_edge_whose_faces_walk_it_unevenly_is_an_error() {
    let mut f = cube_faces();
    let extra = f[3];
    f.push(extra);
    f.push(extra);
    assert!(has_visible_errors(&indexed(&f)));
}

/// A quiet repair loses nothing: on a mesh whose faces carry paint, one
/// that changes its faces takes the usual way and is told.
#[test]
fn a_repair_that_would_drop_paint_is_never_quiet() {
    let mut f = cube_faces();
    let extra = f[3];
    f.push(extra);
    f.push([extra[0], extra[2], extra[1]]);
    let mut plain = indexed(&f);
    let quiet = repair_for_slicing(&mut plain).expect("readied");
    assert!(quiet.quiet && quiet.rebuilt);
    let mut painted = indexed(&f);
    let told = repair_for_slicing_keyed(&mut painted, true).expect("repaired");
    assert!(!told.quiet, "{told:?}");
    assert!(painted.is_sliceable());
}

/// A Bambu 3MF lists each object's filament in `model_settings.config`:
/// that hangs on no face, so a mesh sound to Bambu stays a quiet repair
/// (Caliper and a notice for every object of every Bambu project before).
/// A part given as a triangle range does hang on faces.
#[test]
fn a_bambu_projects_filament_list_does_not_make_a_repair_loud() {
    use std::io::Write as _;
    let mut f = cube_faces();
    let extra = f[3];
    f.push(extra);
    f.push([extra[0], extra[2], extra[1]]);
    let write = |path: &Path, settings: &str| {
        let vx: String = (0..8).map(corner).map(|[x, y, z]| format!("<vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>")).collect();
        let tx: String = f.iter().map(|t| format!("<triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>", t[0], t[1], t[2])).collect();
        let model = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><resources><object id=\"1\" type=\"model\"><mesh><vertices>{vx}</vertices><triangles>{tx}</triangles></mesh></object></resources><build><item objectid=\"1\" transform=\"1 0 0 0 1 0 0 0 1 128 128 0\"/></build></model>"
        );
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("[Content_Types].xml", o).unwrap();
        z.write_all(b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/></Types>").unwrap();
        z.start_file("_rels/.rels", o).unwrap();
        z.write_all(b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Target=\"/3D/3dmodel.model\" Id=\"rel0\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/></Relationships>").unwrap();
        z.start_file("3D/3dmodel.model", o).unwrap();
        z.write_all(model.as_bytes()).unwrap();
        z.start_file("Metadata/model_settings.config", o).unwrap();
        z.write_all(settings.as_bytes()).unwrap();
        z.finish().unwrap();
    };
    let plain = temp("bambu-list.3mf");
    write(&plain, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<config><object id=\"1\"><metadata key=\"name\" value=\"fin\"/><metadata key=\"extruder\" value=\"1\"/><part id=\"1\" subtype=\"normal_part\"><metadata key=\"name\" value=\"fin\"/></part></object></config>");
    let objects = load_objects(&plain, [128.0, 128.0]).unwrap();
    let r = objects[0].repaired.as_ref().expect("readied");
    assert!(r.quiet, "{r:?}");
    assert!(repair_notes(&objects).is_empty());
    // A part given as a triangle range: faces carry its filament.
    let ranged = temp("bambu-ranges.3mf");
    write(&ranged, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<config><object id=\"1\"><metadata key=\"name\" value=\"fin\"/><metadata key=\"extruder\" value=\"1\"/><volume firstid=\"0\" lastid=\"13\"><metadata key=\"extruder\" value=\"2\"/></volume></object></config>");
    let objects = load_objects(&ranged, [128.0, 128.0]).unwrap();
    let r = objects[0].repaired.as_ref().expect("repaired");
    assert!(!r.quiet, "faces carry a filament: {r:?}");
    let _ = std::fs::remove_file(&plain);
    let _ = std::fs::remove_file(&ranged);
}
