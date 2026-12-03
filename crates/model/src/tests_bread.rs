//! `.bread` files as objects: fixtures written with the `bread-format`
//! crate's writer.

use bread_format::{
    BreadFile, BreadWriter, HollowEntry, MESH_TAG, MetadataEntry, Meta, Mesh, Node, NodeKind, ROLE_RAFT, ROLE_SUPPORTS,
    RoleEntry, SCENE_TAG, SUPPORTS_TAG, Scene, SupportEntry, SurfaceEntry, Transform, encode_mesh, encode_scene,
    write_file,
};
use nudl_paint::{PaintData, State};
use sha2::{Digest, Sha384};

use super::*;

#[path = "tests_bread_save.rs"]
mod save;

/// An axis-aligned box from the origin to `size`, faces wound outward.
fn cube(size: [f32; 3], name: Option<&str>) -> Mesh {
    let vertices = (0..8)
        .map(|i| [(i & 1) as f32 * size[0], ((i >> 1) & 1) as f32 * size[1], ((i >> 2) & 1) as f32 * size[2]])
        .collect();
    let triangles = vec![
        [0, 2, 3],
        [0, 3, 1],
        [4, 5, 7],
        [4, 7, 6],
        [0, 1, 5],
        [0, 5, 4],
        [2, 6, 7],
        [2, 7, 3],
        [0, 4, 6],
        [0, 6, 2],
        [1, 3, 7],
        [1, 7, 5],
    ];
    Mesh {
        meta: name.map(|n| Meta { name: Some(n.to_owned()), comment: None }),
        vertices,
        triangles,
    }
}

fn empty_mesh(name: &str) -> Mesh {
    Mesh {
        meta: Some(Meta { name: Some(name.to_owned()), comment: None }),
        vertices: Vec::new(),
        triangles: Vec::new(),
    }
}

fn leaf(mesh: usize, name: Option<&str>, transform: Option<Transform>) -> Node {
    Node {
        meta: name.map(|n| Meta { name: Some(n.to_owned()), comment: None }),
        transform,
        kind: NodeKind::Leaf { mesh },
    }
}

fn moved(t: [f64; 3]) -> Option<Transform> {
    Some(Transform {
        linear: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        translation: t,
    })
}

fn linear(linear: [[f64; 3]; 3], t: [f64; 3]) -> Option<Transform> {
    Some(Transform { linear, translation: t })
}

/// The file's bytes. Paint that names no program goes in a `SURF` chunk
/// of version 1, as the writers before spec v3 wrote it (the crate writes
/// version 2 only).
fn bytes(file: &BreadFile) -> Vec<u8> {
    if file.surface.iter().any(|e| e.program.is_none()) {
        let mut f = file.clone();
        f.surface.clear();
        let mut out = write_file(&f, Vec::new()).expect("a valid fixture");
        out.extend(v1_surface_chunk(&file.surface));
        return out;
    }
    write_file(file, Vec::new()).expect("a valid fixture")
}

/// A `SURF` chunk of version 1 (no program per entry).
pub(super) fn v1_surface_chunk(entries: &[SurfaceEntry]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for e in entries {
        p.extend_from_slice(&(e.leaf as u32).to_le_bytes());
        p.push(e.kind);
        p.extend_from_slice(&e.version.to_le_bytes());
        p.extend_from_slice(&(e.document.len() as u32).to_le_bytes());
        p.extend_from_slice(&e.document);
    }
    let mut w = BreadWriter::new(Vec::new()).unwrap();
    w.chunk(bread_format::SURFACE_TAG, 1, &p).unwrap();
    w.finish().unwrap().split_off(10)
}

fn open(file: &BreadFile) -> Result<BreadLoad, LoadError> {
    read_bread(&bytes(file), "fixture", [128.0, 128.0])
}

/// The spec's fingerprint, written out apart from the loader's.
fn spec_fingerprint(mesh: &Mesh) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&(mesh.vertices.len() as u64).to_le_bytes());
    for v in &mesh.vertices {
        for c in v {
            b.extend_from_slice(&c.to_bits().to_le_bytes());
        }
    }
    b.extend_from_slice(&(mesh.triangles.len() as u64).to_le_bytes());
    for t in &mesh.triangles {
        for i in t {
            b.extend_from_slice(&i.to_le_bytes());
        }
    }
    Sha384::digest(&b).to_vec()
}

/// A `SURF` document of version 1 for `mesh`, from `(length, value)` runs.
fn mask(mesh: &Mesh, runs: &[(u32, u8)]) -> Vec<u8> {
    let mut d = Vec::new();
    d.extend_from_slice(&(mesh.triangles.len() as u32).to_le_bytes());
    d.extend_from_slice(&spec_fingerprint(mesh));
    d.extend_from_slice(&(runs.len() as u32).to_le_bytes());
    for &(len, value) in runs {
        d.extend_from_slice(&len.to_le_bytes());
        d.push(value);
    }
    d
}

fn surf(leaf: usize, kind: u8, document: Vec<u8>) -> SurfaceEntry {
    SurfaceEntry { program: None, leaf, kind, version: 1, document }
}

fn size(o: &Object) -> [f64; 3] {
    let (lo, hi) = o.world_bounds();
    [0, 1, 2].map(|k| ((hi[k] - lo[k]) * 1000.0).round() / 1000.0)
}

fn signed_volume(o: &Object) -> f64 {
    let w = o.world_mesh().mesh;
    let v = w.vertices();
    w.faces()
        .iter()
        .map(|t| {
            let [a, b, c] = t.vertices.map(|i| v[usize::from(i)].coords().map(f64::from));
            let cross = [b[1] * c[2] - b[2] * c[1], b[2] * c[0] - b[0] * c[2], b[0] * c[1] - b[1] * c[0]];
            (a[0] * cross[0] + a[1] * cross[1] + a[2] * cross[2]) / 6.0
        })
        .sum()
}

#[test]
fn whole_triangle_strings_are_enforcer_and_blocker() {
    let e = PaintData::from_strings([(0, ENFORCER_STRING)]);
    let b = PaintData::from_strings([(0, BLOCKER_STRING)]);
    assert!(e.has_state(State::ENFORCER) && !e.has_state(State::BLOCKER));
    assert!(b.has_state(State::BLOCKER) && !b.has_state(State::ENFORCER));
}

#[test]
fn model_leaves_become_objects_and_supports_are_skipped() {
    let file = BreadFile {
        scene: Scene {
            meshes: vec![cube([10.0, 20.0, 30.0], None), empty_mesh("Supports"), cube([5.0, 5.0, 5.0], None), cube([40.0, 40.0, 1.0], None)],
            nodes: vec![
                // Lifted 8 mm for resin supports.
                leaf(0, Some("Wolf"), moved([0.0, 0.0, 8.0])),
                leaf(1, None, None),
                leaf(2, Some("Boar"), moved([30.0, 0.0, 8.0])),
                leaf(3, Some("Base"), None),
                leaf(2, Some("Pillars"), None),
            ],
            roots: vec![0, 1, 2, 3, 4],
            ..Scene::default()
        },
        supports: vec![SupportEntry { model: 0, support: 1, generator: "df".into(), version: 1, document: vec![1, 2, 3] }],
        roles: vec![RoleEntry { leaf: 3, role: ROLE_RAFT }, RoleEntry { leaf: 4, role: ROLE_SUPPORTS }],
        metadata: vec![MetadataEntry::text(Some(2), "title", "Wild boar")],
        settings: Some(b"version = 1\n".to_vec()),
        ..BreadFile::default()
    };
    let l = open(&file).unwrap();
    let names: Vec<&str> = l.objects.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["Wolf", "Wild boar"]);
    assert_eq!(size(&l.objects[0]), [10.0, 20.0, 30.0]);
    assert_eq!(size(&l.objects[1]), [5.0, 5.0, 5.0]);
    // On the bed, keeping their layout, centred on the bed together.
    for o in &l.objects {
        assert!(o.world_bounds().0[2].abs() < 1e-6);
    }
    let gap = l.objects[1].world_bounds().0[0] - l.objects[0].world_bounds().0[0];
    assert!((gap - 30.0).abs() < 1e-4, "{gap}");
    assert!(l.notes.iter().any(|n| n == SUPPORTS_SKIPPED), "{:?}", l.notes);
    assert!(l.objects.iter().all(|o| !o.has_support_paint()));
}

#[test]
fn transforms_compose_down_the_scene_and_mirrors_stay_outward() {
    let mirror = linear([[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]);
    let file = BreadFile {
        scene: Scene {
            meshes: vec![cube([1.0, 2.0, 3.0], None)],
            nodes: vec![
                leaf(0, None, moved([5.0, 0.0, 0.0])),
                leaf(0, None, mirror),
                Node {
                    meta: Some(Meta { name: Some("Kit".into()), comment: None }),
                    // Scaled twice, and moved.
                    transform: linear([[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 2.0]], [100.0, 0.0, 0.0]),
                    kind: NodeKind::Group { children: vec![0, 1] },
                },
            ],
            roots: vec![2],
            ..Scene::default()
        },
        ..BreadFile::default()
    };
    let l = open(&file).unwrap();
    assert_eq!(l.objects.len(), 2);
    for o in &l.objects {
        assert_eq!(o.name, "Kit", "the group's name passes to its leaves");
        assert_eq!(size(o), [2.0, 4.0, 6.0]);
        assert!(signed_volume(o) > 47.9, "faces point out: {}", signed_volume(o));
    }
    // Leaf 0 at x 110..112, the mirrored one at 98..100: 12 mm apart.
    let gap = l.objects[0].world_bounds().0[0] - l.objects[1].world_bounds().0[0];
    assert!((gap - 12.0).abs() < 1e-4, "{gap}");
}

#[test]
fn references_copy_subtrees_and_unreferenced_ones_are_not_shown() {
    let file = BreadFile {
        scene: Scene {
            meshes: vec![cube([4.0, 4.0, 4.0], None), cube([9.0, 9.0, 9.0], None)],
            nodes: vec![
                leaf(0, Some("Peg"), None),
                leaf(1, Some("Hidden"), None),
                Node { meta: None, transform: moved([0.0, 0.0, 0.0]), kind: NodeKind::Reference { subtree: 0 } },
                Node { meta: None, transform: moved([20.0, 0.0, 0.0]), kind: NodeKind::Reference { subtree: 0 } },
            ],
            subtrees: vec![0, 1],
            roots: vec![2, 3],
            ..Scene::default()
        },
        ..BreadFile::default()
    };
    let l = open(&file).unwrap();
    let names: Vec<&str> = l.objects.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["Peg", "Peg"]);
}

#[test]
fn a_hollowed_model_prints_its_solid_original_without_the_hollows_paint() {
    let hollow = cube([2.0, 2.0, 2.0], None);
    let file = BreadFile {
        scene: Scene {
            meshes: vec![hollow.clone(), cube([12.0, 6.0, 3.0], None)],
            nodes: vec![leaf(0, Some("Worm"), moved([0.0, 0.0, 5.0]))],
            roots: vec![0],
            ..Scene::default()
        },
        hollows: vec![HollowEntry { model: 0, original: 1, generator: "hollower".into(), version: 1, document: Vec::new() }],
        surface: vec![surf(0, 1, mask(&hollow, &[(12, 255)]))],
        ..BreadFile::default()
    };
    let l = open(&file).unwrap();
    assert_eq!(l.objects.len(), 1);
    assert_eq!(size(&l.objects[0]), [12.0, 6.0, 3.0]);
    assert!(!l.objects[0].has_support_paint());
    assert!(l.notes.iter().any(|n| n.contains("hollowed")), "{:?}", l.notes);
}

#[test]
fn surface_paint_becomes_enforcers_and_blockers() {
    let m = cube([10.0, 10.0, 10.0], None);
    let other = cube([10.0, 10.0, 11.0], None);
    let file = BreadFile {
        scene: Scene {
            meshes: vec![m.clone()],
            nodes: vec![leaf(0, None, None)],
            roots: vec![0],
            ..Scene::default()
        },
        surface: vec![
            // Detail: ignored.
            surf(0, 0, mask(&m, &[(12, 255)])),
            // Must touch: triangles 0 and 1 fully, 2 softly (200, painted)
            // and 3 lightly (100, bare).
            surf(0, 1, mask(&m, &[(2, 255), (1, 200), (1, 100), (8, 0)])),
            // Must not touch: 4 and 5, and 0, which the enforcer keeps.
            surf(0, 2, mask(&m, &[(1, 255), (3, 0), (2, 255), (6, 0)])),
        ],
        ..BreadFile::default()
    };
    let l = open(&file).unwrap();
    let paint = &l.objects[0].support_paint;
    let strings = paint.strings();
    let expect: Vec<(u32, String)> =
        [(0, "4"), (1, "4"), (2, "4"), (4, "8"), (5, "8")].map(|(t, s)| (t, s.to_owned())).to_vec();
    assert_eq!(strings, expect);

    // Paint made on another mesh, or whose runs do not cover it, is left
    // out; so is a newer document version or a reserved kind.
    let mut bad = file.clone();
    let mut wrong_count = mask(&m, &[(11, 255)]);
    wrong_count[56..60].copy_from_slice(&11u32.to_le_bytes());
    bad.surface = vec![
        surf(0, 1, mask(&other, &[(12, 255)])),
        surf(0, 2, mask(&m, &[(11, 255)])),
        SurfaceEntry { program: None, leaf: 0, kind: 3, version: 1, document: mask(&m, &[(12, 255)]) },
    ];
    assert!(!open(&bad).unwrap().objects[0].has_support_paint());
    bad.surface = vec![SurfaceEntry { program: None, leaf: 0, kind: 1, version: 2, document: mask(&m, &[(12, 255)]) }];
    assert!(!open(&bad).unwrap().objects[0].has_support_paint());
}

#[test]
fn paint_follows_each_object_onto_the_merged_bed_mesh() {
    let a = cube([10.0, 10.0, 10.0], None);
    let b = cube([5.0, 5.0, 5.0], None);
    let file = BreadFile {
        scene: Scene {
            meshes: vec![a.clone(), b.clone()],
            nodes: vec![leaf(0, Some("A"), None), leaf(1, Some("B"), moved([30.0, 0.0, 0.0]))],
            roots: vec![0, 1],
            ..Scene::default()
        },
        surface: vec![surf(1, 2, mask(&b, &[(1, 0), (1, 255), (10, 0)]))],
        ..BreadFile::default()
    };
    let dir = std::env::temp_dir().join(format!("nudl-bread-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("two.bread");
    std::fs::write(&path, bytes(&file)).unwrap();
    let bed = crate::load_on_bed_volumes(&path, (128.0, 128.0)).unwrap();
    let (objects, notes) = crate::load_objects_noted(&path, [128.0, 128.0]).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(objects.len(), 2);
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(bed.parts.len(), 2);
    assert_eq!(bed.mesh.faces().len(), 24);
    assert_eq!(bed.paint.strings(), vec![(13, "8".to_owned())]);
    assert!(bed.volumes.is_empty() && bed.notes.is_empty());
}

#[test]
fn a_file_of_supports_only_or_nothing_is_refused_clearly() {
    let supports_only = BreadFile {
        scene: Scene {
            meshes: vec![cube([3.0, 3.0, 3.0], None)],
            nodes: vec![leaf(0, None, None)],
            roots: vec![0],
            ..Scene::default()
        },
        roles: vec![RoleEntry { leaf: 0, role: ROLE_SUPPORTS }],
        ..BreadFile::default()
    };
    let e = open(&supports_only).unwrap_err().to_string();
    assert!(e.contains("only resin supports"), "{e}");
    let empty = BreadFile::default();
    let e = open(&empty).unwrap_err().to_string();
    assert!(e.contains("empty"), "{e}");
    let e = read_bread(b"not a bread file", "x", [0.0, 0.0]).unwrap_err().to_string();
    assert!(e.contains("not a readable .bread file"), "{e}");
}

#[test]
fn files_saved_before_roles_tell_supports_by_name() {
    // Breadslicer's draft files: a mesh named "Supports" holds supports,
    // and a draft (version 1) supports chunk the crate skips.
    let meshes = [cube([6.0, 6.0, 6.0], None), cube([1.0, 1.0, 9.0], Some("Supports")), empty_mesh("Supports")];
    let scene = Scene {
        meshes: meshes.to_vec(),
        nodes: vec![leaf(0, Some("Mini"), None), leaf(1, None, None), leaf(2, None, None)],
        roots: vec![0, 1, 2],
        ..Scene::default()
    };
    let mut w = BreadWriter::new(Vec::new()).unwrap();
    w.chunk(SCENE_TAG, 1, &encode_scene(&scene).unwrap()).unwrap();
    // u32 count, then node, name, version, document.
    let mut draft = Vec::new();
    for v in [1u32, 2, 2] {
        draft.extend_from_slice(&v.to_le_bytes());
    }
    draft.extend_from_slice(b"df");
    for v in [1u32, 0] {
        draft.extend_from_slice(&v.to_le_bytes());
    }
    w.chunk(SUPPORTS_TAG, 1, &draft).unwrap();
    for m in &meshes {
        w.chunk(MESH_TAG, 1, &encode_mesh(m).unwrap()).unwrap();
    }
    let raw = w.finish().unwrap();
    assert!(has_chunk(&raw, *b"SUPP"));
    assert!(!has_chunk(&raw, *b"HOLW"));
    let l = read_bread(&raw, "draft", [128.0, 128.0]).unwrap();
    assert_eq!(l.objects.len(), 1);
    assert_eq!(l.objects[0].name, "Mini");
    assert!(l.notes.iter().any(|n| n == SUPPORTS_SKIPPED), "{:?}", l.notes);

    // With roles, names mean nothing: a model named "Raft" prints.
    let mut file = BreadFile { scene, ..BreadFile::default() };
    file.scene.meshes[1].meta = Some(Meta { name: Some("Raft".into()), comment: None });
    file.roles = vec![RoleEntry { leaf: 2, role: ROLE_SUPPORTS }];
    let l = open(&file).unwrap();
    let names: Vec<&str> = l.objects.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["Mini", "fixture 2"]);
}

#[test]
fn tilted_models_and_credits_are_told() {
    let (s, c) = (40f64.to_radians().sin(), 40f64.to_radians().cos());
    let file = BreadFile {
        scene: Scene {
            meshes: vec![cube([10.0, 10.0, 10.0], None)],
            nodes: vec![leaf(0, None, linear([[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]], [0.0, 0.0, 12.0]))],
            roots: vec![0],
            ..Scene::default()
        },
        metadata: vec![
            MetadataEntry::text(None, "title", "Dragon"),
            MetadataEntry::text(None, "designer", "A. Designer"),
            MetadataEntry::text(None, "license", "CC-BY-4.0"),
        ],
        ..BreadFile::default()
    };
    let l = open(&file).unwrap();
    assert_eq!(l.objects[0].name, "fixture");
    assert_eq!(l.notes[0], "\u{201c}Dragon\u{201d} by A. Designer, license CC-BY-4.0.");
    assert!(l.notes.iter().any(|n| n.contains("tilted")), "{:?}", l.notes);
    // Turned about Z only is not tilted.
    let mut flat = file.clone();
    flat.scene.nodes[0].transform = linear([[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]], [0.0; 3]);
    assert!(!open(&flat).unwrap().notes.iter().any(|n| n.contains("tilted")));
}

#[test]
fn a_broken_mesh_is_repaired_on_opening() {
    // One face wound the wrong way, and one left out.
    let mut flipped = cube([10.0, 10.0, 10.0], None);
    flipped.triangles[0].swap(1, 2);
    let mut open_cube = cube([10.0, 10.0, 10.0], None);
    open_cube.triangles.remove(0);
    let file = BreadFile {
        scene: Scene {
            meshes: vec![flipped, open_cube, cube([5.0, 5.0, 5.0], None)],
            nodes: vec![leaf(0, Some("Flipped"), None), leaf(1, Some("Open"), moved([20.0, 0.0, 0.0])), leaf(2, Some("Sound"), moved([40.0, 0.0, 0.0]))],
            roots: vec![0, 1, 2],
            ..Scene::default()
        },
        ..BreadFile::default()
    };
    let l = open(&file).unwrap();
    let repaired: Vec<_> = l.objects.iter().map(|o| o.repaired.as_ref().map(|r| (r.flipped_faces, r.holes_filled))).collect();
    assert_eq!(repaired, [Some((1, 0)), Some((0, 1)), None]);
    for o in &l.objects {
        assert!(o.mesh.is_sliceable(), "{}", o.name);
        assert!((signed_volume(o) - size(o).iter().product::<f64>()).abs() < 1e-3, "{}", o.name);
    }
    assert_eq!(crate::repair_notes(&l.objects).len(), 2);
}

#[test]
fn what_a_file_unpacks_to_comes_from_its_chunk_headers() {
    let mut w = BreadWriter::new(Vec::new()).unwrap();
    w.chunk(bread_format::ChunkTag(*b"TST1"), 1, &[0u8; 1000]).unwrap();
    w.chunk(bread_format::ChunkTag(*b"TST2"), 1, &[7u8; 5000]).unwrap();
    let mut raw = w.finish().unwrap();
    assert_eq!(unpacked_size(&mut std::io::Cursor::new(&raw)), Some(6000));
    // The first chunk's raw length (after the 10-byte header, tag and version)
    // said to be 5 GiB: read from the header, nothing decompressed.
    raw[16..24].copy_from_slice(&(5u64 << 30).to_le_bytes());
    assert_eq!(unpacked_size(&mut std::io::Cursor::new(&raw)), Some((5 << 30) + 5000));
    // Not a .bread, another container version, a chunk past the end.
    assert_eq!(unpacked_size(&mut std::io::Cursor::new(b"PK\x03\x04 not bread")), None);
    let mut v2 = raw.clone();
    v2[8] = 2;
    assert_eq!(unpacked_size(&mut std::io::Cursor::new(&v2)), None);
    assert_eq!(unpacked_size(&mut std::io::Cursor::new(&raw[..raw.len() - 1])), None);
}

#[test]
fn a_file_that_unpacks_past_the_limit_is_refused_before_decoding() {
    let file = BreadFile {
        scene: Scene { meshes: vec![cube([10.0, 10.0, 10.0], None)], nodes: vec![leaf(0, Some("Cube"), None)], roots: vec![0], ..Scene::default() },
        ..BreadFile::default()
    };
    let mut raw = bytes(&file);
    assert!(read_bread(&raw, "cube", [128.0, 128.0]).is_ok());
    raw[16..24].copy_from_slice(&(5u64 << 30).to_le_bytes());
    let refused = read_bread(&raw, "cube", [128.0, 128.0]).unwrap_err();
    assert!(refused.0.contains("unpacks to 5 GB"), "{}", refused.0);
}

/// The start dialog's picture of a `.bread`: its first chunk when that is a
/// thumbnail, nothing when the file starts with something else or claims a
/// thumbnail larger than one can be.
#[test]
fn a_thumbnail_is_read_from_the_first_chunk_only() {
    use bread_format::{ChunkTag, THUMBNAIL_TAG};
    let dir = std::env::temp_dir().join(format!("nudl-bread-thumb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, chunks: &[(ChunkTag, &[u8])]| {
        let mut w = BreadWriter::new(Vec::new()).unwrap();
        for (tag, payload) in chunks {
            w.chunk(*tag, 1, payload).unwrap();
        }
        let path = dir.join(name);
        std::fs::write(&path, w.finish().unwrap()).unwrap();
        path
    };
    let png = b"\x89PNG not really".to_vec();
    let with = write("with.bread", &[(THUMBNAIL_TAG, &png), (ChunkTag(*b"SCNE"), &[7; 4096])]);
    assert_eq!(read_thumbnail(&with), Some(png.clone()));
    let later = write("later.bread", &[(ChunkTag(*b"SCNE"), &[7; 64]), (THUMBNAIL_TAG, &png)]);
    assert_eq!(read_thumbnail(&later), None);
    // A header that claims 5 GB is refused before anything is read.
    let mut forged = std::fs::read(&with).unwrap();
    forged[16..24].copy_from_slice(&(5u64 << 30).to_le_bytes());
    let forged_path = dir.join("forged.bread");
    std::fs::write(&forged_path, forged).unwrap();
    assert_eq!(read_thumbnail(&forged_path), None);
    assert_eq!(read_thumbnail(&dir.join("missing.bread")), None);
    let _ = std::fs::remove_dir_all(&dir);
}
