//! Saving `.bread` files back (SPEC §7.4): fixtures written with the
//! crate's writer, edited as the app edits objects, saved, checked chunk by
//! chunk and read back.

use bread_format::{
    BREADSLICER, Chunk, ChunkTag, Editor, PaintNode, ProgramEntry, Remap, SupportPreview, VolumeEntry, check_edit,
    check_edit_remapped, read_file,
};

use super::*;
use crate::bread::save::{BreadSaveError, Relinker, SaveInput, SaveNote, SavedBread, save_bread, save_bread_bytes};
use crate::bread::splice::raw_chunks;
use crate::plates::PlateInfo;

/// A file several programs share: two models (A with Breadslicer's
/// supports, B with nudl's paint and enforcer), a raft, Breadslicer's
/// settings, supports, preview and paint, a thumbnail, metadata and a
/// private chunk. Nodes: 0 A, 1 A's supports, 2 the raft, 3 B. Meshes: 0 A,
/// 1 the supports' (empty), 2 the raft, 3 B, 4 B's enforcer.
fn shared_file() -> BreadFile {
    let a = cube([10.0, 10.0, 10.0], Some("a"));
    let b = cube([5.0, 6.0, 7.0], Some("b"));
    let enforcer = cube([2.0, 2.0, 2.0], None);
    let b_fp: [u8; 48] = spec_fingerprint(&b).try_into().unwrap();
    let tree = PaintNode::Split { special: 1, children: vec![PaintNode::Leaf(1), PaintNode::Leaf(0), PaintNode::Leaf(2), PaintNode::Leaf(0)] };
    let b_paint = bread_format::encode_paint(&bread_format::PaintDocument::Trees(bread_format::PaintTrees {
        triangle_count: 12,
        fingerprint: b_fp,
        triangles: vec![
            bread_format::PaintedTriangle { triangle: 2, tree },
            bread_format::PaintedTriangle { triangle: 5, tree: PaintNode::Leaf(1) },
        ],
    }))
    .unwrap();
    BreadFile {
        scene: Scene {
            meshes: vec![a.clone(), empty_mesh("Supports"), cube([30.0, 30.0, 1.0], Some("Raft")), b, enforcer],
            nodes: vec![
                leaf(0, Some("A"), moved([5.0, 0.0, 2.0])),
                leaf(1, Some("A supports"), None),
                leaf(2, Some("raft"), moved([-5.0, -5.0, 0.0])),
                leaf(3, Some("B"), linear([[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]], [40.0, 3.0, 2.0])),
            ],
            roots: vec![0, 1, 2, 3],
            ..Scene::default()
        },
        settings: Some(b"printer = \"resin\"".to_vec()),
        supports: vec![SupportEntry { model: 0, support: 1, generator: "df".into(), version: 3, document: b"tips".to_vec() }],
        support_previews: vec![SupportPreview { leaf: 1, mesh: cube([1.0, 1.0, 4.0], None) }],
        thumbnail: Some(b"\x89PNG not checked".to_vec()),
        roles: vec![RoleEntry { leaf: 2, role: ROLE_RAFT }],
        metadata: vec![
            MetadataEntry { node: None, key: "title".into(), value: b"Shared".to_vec() },
            MetadataEntry { node: Some(3), key: "breadslicer.note".into(), value: b"b".to_vec() },
        ],
        surface: vec![
            SurfaceEntry { program: Some(BREADSLICER.into()), leaf: 0, kind: 2, version: 1, document: mask(&a, &[(4, 255), (8, 0)]) },
            SurfaceEntry { program: Some("nudl".into()), leaf: 3, kind: 3, version: 2, document: b_paint },
        ],
        volumes: vec![VolumeEntry {
            model: 3,
            kind: bread_format::VOLUME_SUPPORT_ENFORCER,
            mesh: 4,
            name: Some("chin".into()),
            transform: moved([1.0, 1.0, 1.0]),
            program: "nudl".into(),
            version: 1,
            document: b"{}".to_vec(),
        }],
        program_data: vec![ProgramEntry { program: BREADSLICER.into(), node: Some(0), version: 2, document: b"exposure".to_vec() }],
        other_chunks: vec![Chunk { tag: ChunkTag(*b"abcd"), version: 7, payload: b"private".to_vec() }],
        ..BreadFile::default()
    }
}

/// A cube as an object's mesh, centred on the origin.
fn ix_cube(size: f32) -> IndexedMesh {
    let m = cube([size; 3], None);
    IndexedMesh::new(
        None,
        m.vertices.iter().map(|v| Vertex::new(v.map(|c| c - size / 2.0))).collect(),
        m.triangles.iter().map(|&t| IndexedTriangle::from_raw_indices(t)).collect(),
    )
}

fn load(bytes: Vec<u8>) -> BreadLoad {
    let mut l = read_bread_owned(bytes, None, "shared", [128.0, 128.0]).expect("it opens");
    for o in &mut l.objects {
        o.settle_bread();
    }
    l
}

fn origin_of(objects: &[Object]) -> Option<Arc<BreadOrigin>> {
    objects.iter().find_map(|o| o.bread.as_ref().map(|b| Arc::clone(&b.origin)))
}

fn save_with(objects: &[Object], plates: &[PlateInfo]) -> Result<SavedBread, BreadSaveError> {
    let origin = origin_of(objects);
    save_bread_bytes(&SaveInput { objects, plates, origin: origin.as_ref() })
}

fn save(objects: &[Object]) -> Vec<u8> {
    save_with(objects, &[PlateInfo::default()]).expect("it saves").bytes
}

/// The raw bytes of every chunk tagged `tag`.
fn raw(bytes: &[u8], tag: &[u8; 4]) -> Vec<Vec<u8>> {
    raw_chunks(bytes).unwrap().iter().filter(|c| &c.tag == tag).map(|c| bytes[c.start..c.end].to_vec()).collect()
}

fn by_name<'a>(objects: &'a mut [Object], name: &str) -> &'a mut Object {
    objects.iter_mut().find(|o| o.name == name).expect("the object")
}

#[test]
fn saving_unchanged_gives_the_very_same_bytes() {
    let original = bytes(&shared_file());
    let l = load(original.clone());
    assert_eq!(l.objects.len(), 2, "A and B; the supports and the raft do not print");
    assert_eq!(save(&l.objects), original);
    // So does a file another writer compressed otherwise: nothing is
    // encoded again.
    let mut odd = original.clone();
    let chunks = raw_chunks(&odd).unwrap();
    let last = chunks.last().unwrap();
    assert_eq!(&last.tag, b"abcd");
    odd.truncate(last.start);
    let mut w = BreadWriter::new(Vec::new()).unwrap();
    w.chunk(ChunkTag(*b"abcd"), 7, b"private").unwrap();
    odd.extend(w.finish().unwrap().split_off(10));
    let l = load(odd.clone());
    assert_eq!(save(&l.objects), odd);
}

#[test]
fn a_move_changes_the_leaf_and_nothing_else() {
    let original = bytes(&shared_file());
    let mut l = load(original.clone());
    let b = by_name(&mut l.objects, "B");
    b.placement.position[0] += 10.0;
    b.placement.position[1] -= 4.0;
    b.placement.rotate(&crate::rotation_from_euler_deg([0.0, 0.0, 90.0]));
    let saved = save(&l.objects);
    assert_ne!(saved, original);
    for tag in [b"THMB", b"META", b"PROJ", b"SUPP", b"SPRV", b"SURF", b"ROLE", b"VOLM", b"MESH", b"abcd"] {
        assert_eq!(raw(&saved, tag), raw(&original, tag), "{}", String::from_utf8_lossy(tag));
    }
    let before = read_file(original.as_slice()).unwrap();
    let after = read_file(saved.as_slice()).unwrap();
    check_edit(&before, &after, Editor::Program("nudl")).unwrap();
    // nudl wrote its places beside Breadslicer's entry, which stays.
    assert_eq!(after.program_data.iter().filter(|e| e.program == "breadslicer").collect::<Vec<_>>(), vec![&before.program_data[0]]);
    assert!(after.program_data.iter().any(|e| e.program == "nudl" && e.node.is_none()));
    // Only B's leaf moved: turned a quarter about its own centre and
    // shifted by (10, -4) in the file's space.
    for n in [0, 1, 2] {
        assert_eq!(before.scene.nodes[n], after.scene.nodes[n]);
    }
    let w0 = crate::bread_scene::affine(before.scene.nodes[3].transform.as_ref());
    let w1 = crate::bread_scene::affine(after.scene.nodes[3].transform.as_ref());
    let centre = |w: &Affine| apply(w, [2.5, 3.0, 3.5]);
    let (c0, c1) = (centre(&w0), centre(&w1));
    assert!((c1[0] - c0[0] - 10.0).abs() < 1e-6 && (c1[1] - c0[1] + 4.0).abs() < 1e-6 && (c1[2] - c0[2]).abs() < 1e-6);
    let x0 = [w0[0][0], w0[1][0]];
    let x1 = [w1[0][0], w1[1][0]];
    assert!((x1[0] + x0[1]).abs() < 1e-9 && (x1[1] - x0[0]).abs() < 1e-9, "{x0:?} {x1:?}");
    // nudl reads back the same models.
    let back = load(saved);
    assert_eq!(back.objects.len(), 2);
    assert_eq!(by_name(&mut load(original).objects, "B").support_paint, by_name(&mut back.objects.clone(), "B").support_paint);
}

#[test]
fn paint_edits_are_nudls_own_entry() {
    let original = bytes(&shared_file());
    let mut l = load(original.clone());
    let split = PaintNode::Split { special: 2, children: vec![PaintNode::Leaf(2), PaintNode::Leaf(1)] }.to_3mf().unwrap();
    let a = by_name(&mut l.objects, "A");
    a.support_paint = Arc::new(PaintData::from_strings([(1, "4"), (7, split.as_str())]));
    let painted = a.support_paint.clone();
    let b = by_name(&mut l.objects, "B");
    b.support_paint = Arc::default();
    let saved = save(&l.objects);
    let after = read_file(saved.as_slice()).unwrap();
    // Breadslicer's paint is kept; nudl's is one kind 3 entry on A, none on B.
    let mut kinds: Vec<(Option<&str>, usize, u8)> = after.surface.iter().map(|e| (e.program.as_deref(), e.leaf, e.kind)).collect();
    kinds.sort();
    assert_eq!(kinds, vec![(Some("breadslicer"), 0, 2), (Some("nudl"), 0, 3)]);
    let before = read_file(original.as_slice()).unwrap();
    assert_eq!(after.surface.iter().find(|e| e.program.as_deref() == Some("breadslicer")), before.surface.first());
    for tag in [b"SCNE", b"PROJ", b"SUPP", b"SPRV", b"VOLM", b"MESH", b"abcd"] {
        assert_eq!(raw(&saved, tag), raw(&original, tag), "{}", String::from_utf8_lossy(tag));
    }
    let back = load(saved);
    assert_eq!(back.objects[0].support_paint, painted);
    assert!(back.objects[1].support_paint.is_empty());
}

#[test]
fn paint_of_version_1_gets_an_owner() {
    let m = cube([10.0, 10.0, 10.0], None);
    let mut file = BreadFile {
        scene: Scene { meshes: vec![m.clone()], nodes: vec![leaf(0, None, None)], roots: vec![0], ..Scene::default() },
        surface: vec![
            surf(0, 0, mask(&m, &[(12, 255)])),
            surf(0, 1, mask(&m, &[(2, 255), (10, 0)])),
            surf(0, 2, mask(&m, &[(3, 0), (1, 255), (8, 0)])),
        ],
        ..BreadFile::default()
    };
    let expect: Vec<(u32, String)> = [(0, "4"), (1, "4"), (3, "8")].map(|(t, s)| (t, s.to_owned())).to_vec();
    // Painter unknown: detail is Breadslicer's, the support paint nudl's.
    let original = bytes(&file);
    assert_eq!(raw(&original, b"SURF").len(), 1);
    let l = load(original.clone());
    assert_eq!(l.objects[0].support_paint.strings(), expect);
    let saved = save(&l.objects);
    let surf_chunk = raw_chunks(&saved).unwrap().into_iter().find(|c| &c.tag == b"SURF").unwrap();
    assert_eq!(surf_chunk.version, 2);
    let after = read_file(saved.as_slice()).unwrap();
    let owners: Vec<(&str, u8)> = after.surface.iter().map(|e| (e.program.as_deref().unwrap(), e.kind)).collect();
    assert_eq!(owners, vec![("breadslicer", 0), ("nudl", 1), ("nudl", 2)]);
    let before = read_file(original.as_slice()).unwrap();
    check_edit(&before, &after, Editor::Program("nudl")).unwrap();
    assert_eq!(load(saved.clone()).objects[0].support_paint.strings(), expect);
    // Saved again, it stays as it is.
    assert_eq!(save(&load(saved.clone()).objects), saved);

    // Written by Breadslicer: its paint is Breadslicer's, and nudl keeps
    // what it prints with as its own.
    file.metadata = vec![MetadataEntry { node: None, key: "generator".into(), value: b"Breadslicer 0.9".to_vec() }];
    let original = bytes(&file);
    let saved = save(&load(original.clone()).objects);
    let after = read_file(saved.as_slice()).unwrap();
    let owners: Vec<(&str, u8)> = after.surface.iter().map(|e| (e.program.as_deref().unwrap(), e.kind)).collect();
    assert_eq!(owners, vec![("breadslicer", 0), ("breadslicer", 1), ("breadslicer", 2), ("nudl", 3)]);
    check_edit(&read_file(original.as_slice()).unwrap(), &after, Editor::Program("nudl")).unwrap();
    assert_eq!(load(saved).objects[0].support_paint.strings(), expect);
}

#[test]
fn deleting_renumbers_and_drops_what_nudl_cannot_renumber() {
    let original = bytes(&shared_file());
    let before = read_file(original.as_slice()).unwrap();

    // B is the last node and its meshes the last ones: nothing else moves,
    // so the private chunk stays.
    let mut l = load(original.clone());
    l.objects.retain(|o| o.name != "B");
    let saved = save(&l.objects);
    let after = read_file(saved.as_slice()).unwrap();
    assert_eq!(after.scene.nodes.len(), 3);
    assert_eq!(after.scene.meshes.len(), 3);
    assert!(after.volumes.is_empty() && after.surface.iter().all(|e| e.leaf == 0));
    assert_eq!(raw(&saved, b"abcd"), raw(&original, b"abcd"));
    let remap = Remap { nodes: vec![Some(0), Some(1), Some(2), None], meshes: vec![Some(0), Some(1), Some(2), None, None] };
    check_edit_remapped(&before, &after, Editor::Program("nudl"), &remap).unwrap();
    assert!(check_edit(&before, &after, Editor::Program("nudl")).is_err(), "not without the remap");

    // A goes with its supports and their preview, Breadslicer's entries
    // about it included; the rest is renumbered, the private chunk dropped.
    let mut l = load(original.clone());
    l.objects.retain(|o| o.name != "A");
    let saved = save(&l.objects);
    let after = read_file(saved.as_slice()).unwrap();
    assert_eq!(after.scene.nodes.len(), 2, "the raft and B");
    assert!(after.supports.is_empty() && after.support_previews.is_empty());
    assert!(after.program_data.is_empty(), "Breadslicer's entry was about A");
    assert_eq!(after.roles, vec![RoleEntry { leaf: 0, role: ROLE_RAFT }]);
    assert_eq!(after.metadata[1].node, Some(1));
    assert_eq!(after.volumes[0].model, 1);
    assert_eq!(after.volumes[0].mesh, 2);
    assert!(raw(&saved, b"abcd").is_empty());
    assert_eq!(raw(&saved, b"PROJ"), raw(&original, b"PROJ"));
    let remap = Remap { nodes: vec![None, None, Some(0), Some(1)], meshes: vec![None, None, Some(0), Some(1), Some(2)] };
    check_edit_remapped(&before, &after, Editor::Program("nudl"), &remap).unwrap();
    let back = load(saved);
    assert_eq!(back.objects.len(), 1);
    assert_eq!(back.objects[0].volumes.len(), 1);
}

#[test]
fn new_objects_and_copies_are_new_leaves() {
    let original = bytes(&shared_file());
    let mut l = load(original.clone());
    let mut copy = by_name(&mut l.objects, "B").clone();
    copy.name = "B copy".into();
    copy.placement.position[0] += 40.0;
    let mut new = Object::new("box".into(), ix_cube(8.0), [60.0, 60.0]);
    new.set_filament(1);
    l.objects.push(copy);
    l.objects.push(new.clone());
    let mut twin = new;
    twin.placement.position[1] += 20.0;
    twin.name = "box 2".into();
    l.objects.push(twin);
    let saved = save(&l.objects);
    let after = read_file(saved.as_slice()).unwrap();
    assert_eq!(after.scene.nodes.len(), 7);
    assert_eq!(after.scene.roots, vec![0, 1, 2, 3, 4, 5, 6]);
    // The copy shows B's mesh; the two boxes share one new mesh.
    assert_eq!(after.scene.nodes[4].kind, NodeKind::Leaf { mesh: 3 });
    assert_eq!(after.scene.nodes[5].kind, NodeKind::Leaf { mesh: 5 });
    assert_eq!(after.scene.nodes[6].kind, NodeKind::Leaf { mesh: 5 });
    assert_eq!(after.scene.meshes.len(), 6);
    // The copy has nudl's paint and enforcer too.
    assert!(after.surface.iter().any(|e| e.leaf == 4 && e.program.as_deref() == Some("nudl")));
    assert!(after.volumes.iter().any(|e| e.model == 4));
    assert_eq!(raw(&saved, b"abcd"), raw(&original, b"abcd"));
    for tag in [b"PROJ", b"SUPP", b"SPRV", b"ROLE", b"THMB", b"META"] {
        assert_eq!(raw(&saved, tag), raw(&original, tag), "{}", String::from_utf8_lossy(tag));
    }
    let mut back = load(saved);
    assert_eq!(back.objects.len(), 5);
    assert_eq!(by_name(&mut back.objects, "box").filaments, vec![(0, 1)]);
    assert_eq!(by_name(&mut back.objects, "B copy").volumes.len(), 1);
    assert!(back.placed, "places are written with new objects");
}

#[test]
fn a_new_file_holds_nudls_data() {
    let mut o = Object::new("part".into(), ix_cube(10.0), [100.0, 100.0]);
    o.support_paint = Arc::new(PaintData::from_strings([(0, "4"), (5, "8")]));
    o.settings = Arc::new(vec![("wall_loops".into(), "4".into())]);
    o.layer_ranges = Arc::new(vec![LayerRange { min_z: 1.0, max_z: 2.0, settings: vec![("sparse_infill_density".into(), "40%".into())] }]);
    o.filaments = vec![(0, 2)];
    o.volumes = Arc::new(vec![
        Volume {
            kind: VolumeKind::Modifier,
            mesh: Arc::new(ix_cube(3.0)),
            settings: Arc::new(vec![("sparse_infill_density".into(), "80%".into())]),
            name: "dense".into(),
        },
        Volume { kind: VolumeKind::SupportBlocker, mesh: Arc::new(ix_cube(2.0)), settings: Arc::default(), name: String::new() },
    ]);
    let plates = [PlateInfo { name: "only".into(), ..PlateInfo::default() }];
    let saved = save_bread_bytes(&SaveInput { objects: std::slice::from_ref(&o), plates: &plates, origin: None }).unwrap();
    let file = read_file(saved.bytes.as_slice()).unwrap();
    assert!(file.surface.iter().all(|e| e.program.as_deref() == Some("nudl")));
    assert!(file.volumes.iter().all(|e| e.program == "nudl"));
    assert!(file.program_data.iter().all(|e| e.program == "nudl"));
    assert!(file.settings.is_none() && file.supports.is_empty() && file.other_chunks.is_empty());
    let back = load(saved.bytes);
    let b = &back.objects[0];
    assert_eq!(b.support_paint, o.support_paint);
    assert_eq!(b.settings, o.settings);
    assert_eq!(b.layer_ranges, o.layer_ranges);
    assert_eq!(b.filaments, o.filaments);
    // Written in the spec's order, by kind (a modifier's order among
    // modifiers is kept).
    assert_eq!(b.volumes.len(), 2);
    assert_eq!(b.volumes[0].kind, VolumeKind::SupportBlocker);
    assert_eq!((b.volumes[1].kind, b.volumes[1].name.as_str(), b.volumes[1].settings.as_ref()), (VolumeKind::Modifier, "dense", o.volumes[0].settings.as_ref()));
    assert!(back.placed);
    assert_eq!(back.plates, plates);
    assert!((b.placement.position[0] - 100.0).abs() < 1e-6 && (b.placement.position[1] - 100.0).abs() < 1e-6);
}

#[test]
fn a_mirror_writes_a_mirroring_transform_and_paint_follows() {
    let original = bytes(&shared_file());
    let mut l = load(original.clone());
    let b = by_name(&mut l.objects, "B");
    // The app's mirror along the object's X: the mesh flipped, faces
    // re-listed, paint with them.
    let flipped = IndexedMesh::new(
        None,
        b.mesh.vertices().iter().map(|v| Vertex::new([-v[0], v[1], v[2]])).collect(),
        b.mesh.faces().iter().map(|t| {
            let [x, y, z] = face_indices(t);
            IndexedTriangle::from_raw_indices([x, z, y])
        }).collect(),
    );
    b.mesh = Arc::new(flipped);
    b.support_paint = Arc::new(b.support_paint.with_reversed_winding());
    let painted = b.support_paint.clone();
    let volume_x = |o: &Object| o.volumes[0].mesh.vertices().iter().map(|v| v[0]).sum::<f32>();
    b.volumes = Arc::new(b.volumes.iter().map(|v| Volume {
        mesh: Arc::new(IndexedMesh::new(
            None,
            v.mesh.vertices().iter().map(|p| Vertex::new([-p[0], p[1], p[2]])).collect(),
            v.mesh.faces().iter().map(|t| {
                let [x, y, z] = face_indices(t);
                IndexedTriangle::from_raw_indices([x, z, y])
            }).collect(),
        )),
        ..v.clone()
    }).collect());
    let mirrored_x = volume_x(b);
    let saved = save(&l.objects);
    let after = read_file(saved.as_slice()).unwrap();
    let w = crate::bread_scene::affine(after.scene.nodes[3].transform.as_ref());
    assert!(determinant(&w) < 0.0);
    // The volume says the same of the leaf's own mesh: kept as read. The
    // paint too, though a mirrored 4-way split comes back named from
    // another corner (Bambu's canonical form): the same pieces.
    assert_eq!(raw(&saved, b"VOLM"), raw(&original, b"VOLM"));
    let before = read_file(original.as_slice()).unwrap();
    assert_eq!(after.surface[0], before.surface[0], "Breadslicer's");
    let pieces = |f: &BreadFile| {
        let e = f.surface.iter().find(|e| e.program.as_deref() == Some("nudl")).unwrap();
        let bread_format::PaintDocument::Trees(t) = bread_format::decode_paint(e.version, &e.document).unwrap() else { panic!() };
        let mut p: Vec<(u32, Vec<[u64; 9]>, u8)> = Vec::new();
        for tri in t.triangles {
            for piece in tri.tree.pieces() {
                let mut c: Vec<[u64; 3]> = piece.corners.iter().map(|w| w.map(f64::to_bits)).collect();
                c.sort_unstable();
                let flat = [c[0], c[1], c[2]].concat().try_into().unwrap();
                p.push((tri.triangle, vec![flat], piece.value));
            }
        }
        p.sort();
        p
    };
    assert_eq!(pieces(&after), pieces(&before));
    let mut back = load(saved);
    let b = by_name(&mut back.objects, "B");
    assert_eq!(b.support_paint, painted);
    assert!((volume_x(b) - mirrored_x).abs() < 1e-3);
}

#[test]
fn places_and_plates_come_back() {
    let original = bytes(&shared_file());
    let mut l = load(original);
    by_name(&mut l.objects, "B").placement.position = [330.0, 128.0];
    let plates = [PlateInfo { name: "one".into(), ..PlateInfo::default() }, PlateInfo { name: "two".into(), locked: true, settings: vec![], ..PlateInfo::default() }];
    let saved = save_with(&l.objects, &plates).unwrap().bytes;
    let back = load(saved.clone());
    assert!(back.placed);
    assert_eq!(back.plates, plates);
    for (a, b) in l.objects.iter().zip(&back.objects) {
        for k in 0..2 {
            assert!((a.placement.position[k] - b.placement.position[k]).abs() < 1e-6, "{} {:?} {:?}", a.name, a.placement, b.placement);
        }
    }
    // Opened again and saved unchanged: the same bytes.
    assert_eq!(save_with(&back.objects, &plates).unwrap().bytes, saved);
    // Another program moved B since: nudl's places no longer hold.
    let mut file = read_file(saved.as_slice()).unwrap();
    file.scene.nodes[3].transform = moved([1.0, 2.0, 3.0]);
    assert!(!load(bytes(&file)).placed);
}

/// A plate's G-code by layer (issue #48): `n` marks of every kind at layer
/// tops summed 0.2 mm at a time (long decimals: a parse 1 ULP off shows).
fn marks(n: usize, first_layer: usize) -> crate::custom_gcode::Info {
    use crate::custom_gcode::{Info, Item, Kind, Mode};
    let kinds = [Kind::PausePrint, Kind::ToolChange, Kind::Custom, Kind::Template, Kind::ColorChange];
    let mut z = 0.0;
    let mut items = Vec::new();
    for layer in 0..first_layer + n * 3 {
        z += 0.2;
        if layer >= first_layer && (layer - first_layer).is_multiple_of(3) {
            let k = items.len();
            items.push(Item {
                print_z: z,
                kind: kinds[k % kinds.len()],
                extruder: if kinds[k % kinds.len()] == Kind::ToolChange { 2 } else { 1 },
                color: if k % 2 == 0 { "#E02020".into() } else { String::new() },
                extra: if kinds[k % kinds.len()] == Kind::Custom { format!("M117 mark {k}\nG4 S1") } else { String::new() },
                // Some pauses made from a filament change.
                target: if kinds[k % kinds.len()] == Kind::PausePrint && k % 2 == 1 { 2 } else { 0 },
            });
        }
    }
    Info { mode: Mode::MultiAsSingle, items }
}

#[test]
fn marks_come_back_with_the_places() {
    let original = bytes(&shared_file());
    let l = load(original);
    // Two plates with marks: the same marks back, to the bit.
    let plates = [
        PlateInfo { custom_gcodes: marks(40, 3), ..PlateInfo::default() },
        PlateInfo { name: "two".into(), custom_gcodes: marks(7, 50), ..PlateInfo::default() },
    ];
    assert!(plates[0].custom_gcodes.items.iter().any(|i| format!("{}", i.print_z).len() > 8), "long decimals tested");
    let saved = save_with(&l.objects, &plates).unwrap().bytes;
    let back = load(saved.clone());
    assert!(back.placed);
    assert_eq!(back.plates, plates);
    // Saved again unchanged: the same bytes.
    assert_eq!(save_with(&back.objects, &plates).unwrap().bytes, saved);
    // One plate whose only data is its marks: still written.
    let one = [PlateInfo { custom_gcodes: marks(2, 10), ..PlateInfo::default() }];
    let back = load(save_with(&l.objects, &one).unwrap().bytes);
    assert!(back.placed);
    assert_eq!(back.plates, one);
    // Another program moved a model since: the places go, the marks with
    // them, told.
    let mut file = read_file(saved.as_slice()).unwrap();
    file.scene.nodes[3].transform = moved([1.0, 2.0, 3.0]);
    let back = load(bytes(&file));
    assert!(!back.placed);
    assert!(back.plates.iter().all(|p| p.custom_gcodes.is_empty()));
    assert!(back.notes.iter().any(|n| n.contains("G-code by layer")), "{:?}", back.notes);
    // A file from before marks (its plates' document has none): opens
    // with its plates, no marks, nothing told.
    let mut file = read_file(saved.as_slice()).unwrap();
    let e = file.program_data.iter_mut().find(|e| e.program == "nudl" && e.node.is_none()).unwrap();
    e.document = br#"{"plates":[{},{"name":"two"}]}"#.to_vec();
    let back = load(bytes(&file));
    assert!(back.placed);
    assert_eq!(back.plates.len(), 2);
    assert_eq!(back.plates[1].name, "two");
    assert!(back.plates.iter().all(|p| p.custom_gcodes.is_empty()));
    assert!(!back.notes.iter().any(|n| n.contains("G-code by layer")));
}

/// A filament change turned into a pause on the slider keeps its target
/// filament and colour through a `.bread`, and turns back.
#[test]
fn a_change_turned_into_a_pause_comes_back() {
    use crate::custom_gcode::{Info, Item, Kind, Mode};
    let l = load(bytes(&shared_file()));
    let change = Item { print_z: f64::from(2.2_f32), kind: Kind::ToolChange, extruder: 2, color: "#000000".into(), ..Item::default() };
    let info = Info { mode: Mode::MultiAsSingle, items: vec![change.as_pause(1)] };
    let plates = [PlateInfo { custom_gcodes: info, ..PlateInfo::default() }];
    let back = load(save_with(&l.objects, &plates).unwrap().bytes);
    assert_eq!(back.plates, plates);
    let pause = &back.plates[0].custom_gcodes.items[0];
    assert_eq!(pause.kind, Kind::PausePrint);
    assert_eq!((pause.extruder, pause.color.as_str()), (1, ""), "Bambu's pause");
    assert_eq!(pause.remembered_filament(), Some(2));
    assert_eq!(pause.as_tool_change(2, change.color.clone()), change);
}

/// A mark whose height is no number (a 3MF said `top_z="nan"`) never makes
/// nudl's file document unreadable: it is left out, and the plates, their
/// names and the places come back.
#[test]
fn a_mark_that_is_no_number_does_not_lose_the_plates() {
    let original = bytes(&shared_file());
    let l = load(original);
    let mut info = marks(2, 5);
    info.items.insert(1, crate::custom_gcode::Item { print_z: f64::NAN, ..crate::custom_gcode::Item::default() });
    info.items.push(crate::custom_gcode::Item { print_z: f64::INFINITY, ..crate::custom_gcode::Item::default() });
    let plates = [PlateInfo { name: "one".into(), locked: true, custom_gcodes: info, ..PlateInfo::default() }, PlateInfo { name: "two".into(), ..PlateInfo::default() }];
    let back = load(save_with(&l.objects, &plates).unwrap().bytes);
    assert!(back.placed, "the places came back");
    assert_eq!(back.plates.len(), 2);
    assert_eq!((back.plates[0].name.as_str(), back.plates[0].locked, back.plates[1].name.as_str()), ("one", true, "two"));
    assert_eq!(back.plates[0].custom_gcodes, marks(2, 5), "the marks that are numbers");
}

#[test]
fn saved_twice_the_second_save_starts_from_the_first() {
    let original = bytes(&shared_file());
    let mut l = load(original);
    let b = by_name(&mut l.objects, "B");
    b.placement.rotate(&crate::rotation_from_euler_deg([0.0, 0.0, 30.0]));
    b.placement.position[0] += 7.0;
    let mut copy = b.clone();
    copy.name = "B copy".into();
    copy.placement.position[1] += 30.0;
    l.objects.push(copy);
    let from = origin_of(&l.objects);
    let first = save_with(&l.objects, &[PlateInfo::default()]).unwrap();
    let origin = Arc::new(BreadOrigin { path: None, bytes: first.bytes.clone() });
    let snapshot = l.objects.clone();
    let relinker = Relinker::new(from.as_ref(), &snapshot, &first, &origin);
    // An undo step from before the save: its B follows B's leaf.
    let mut undo_step = load(bytes(&shared_file())).objects;
    undo_step.retain(|o| o.name == "B");
    let mut stale = undo_step.clone();
    for o in &mut undo_step {
        o.bread = o.bread.as_ref().map(|l| Arc::new(BreadLink { origin: Arc::clone(from.as_ref().unwrap()), ..(**l).clone() }));
        relinker.relink(o);
    }
    assert!(undo_step[0].bread.as_ref().is_some_and(|l| Arc::ptr_eq(&l.origin, &origin) && l.leaf == 3));
    // One of another file is left alone.
    relinker.relink(&mut stale[0]);
    assert!(stale[0].bread.as_ref().is_some_and(|l| !Arc::ptr_eq(&l.origin, &origin)));
    assert!(relinker.relink_saved(&mut l.objects));
    // Undone to B's pose before the save, saved again: B's leaf goes back.
    let mut undone = l.objects.clone();
    undone[1] = undo_step[0].clone();
    let back = read_file(save(&undone).as_slice()).unwrap();
    let orig = read_file(bytes(&shared_file()).as_slice()).unwrap();
    let (w0, w1) = (crate::bread_scene::affine(orig.scene.nodes[3].transform.as_ref()), crate::bread_scene::affine(back.scene.nodes[3].transform.as_ref()));
    assert!(crate::bread_scene::close(&w0, &w1, 1e-9), "{w0:?} {w1:?}");
    // Saved again unchanged: the same bytes.
    assert_eq!(save(&l.objects), first.bytes);
    // Turned again: only the leaf of that object changes, from where the
    // first save put it.
    let b = by_name(&mut l.objects, "B");
    b.placement.rotate(&crate::rotation_from_euler_deg([0.0, 0.0, 60.0]));
    let second = save(&l.objects);
    let (a, z) = (read_file(first.bytes.as_slice()).unwrap(), read_file(second.as_slice()).unwrap());
    check_edit(&a, &z, Editor::Program("nudl")).unwrap();
    assert_eq!(a.scene.nodes.len(), z.scene.nodes.len());
    for (n, (x, y)) in a.scene.nodes.iter().zip(&z.scene.nodes).enumerate() {
        assert_eq!(x == y, n != 3, "node {n}");
    }
    // Read back, every object stands where nudl had it.
    let back = load(second);
    for o in &l.objects {
        let b = back.objects.iter().find(|b| b.name == o.name).unwrap();
        let (p, q) = (o.world_bounds(), b.world_bounds());
        for k in 0..3 {
            assert!((p.0[k] - q.0[k]).abs() < 1e-4 && (p.1[k] - q.1[k]).abs() < 1e-4, "{}: {p:?} {q:?}", o.name);
        }
    }
}

#[test]
fn what_cannot_be_written_is_refused_or_told() {
    let original = bytes(&shared_file());
    let mut l = load(original);
    let b = by_name(&mut l.objects, "B");
    b.volumes = Arc::new(vec![Volume { kind: VolumeKind::Negative, mesh: Arc::new(ix_cube(1.0)), settings: Arc::default(), name: String::new() }]);
    assert!(matches!(save_with(&l.objects, &[]), Err(BreadSaveError::NegativeVolumes(n)) if n == ["B"]));

    // Paint on a hollowed model is on its solid original: told, not written.
    let mut file = shared_file();
    file.scene.meshes.push(cube([10.0, 10.0, 10.0], Some("solid")));
    file.hollows = vec![HollowEntry { model: 3, original: 5, generator: "df".into(), version: 1, document: Vec::new() }];
    file.surface.retain(|e| e.leaf != 3);
    let original = bytes(&file);
    let mut l = load(original.clone());
    by_name(&mut l.objects, "B").support_paint = Arc::new(PaintData::from_strings([(0, "4")]));
    let saved = save_with(&l.objects, &[PlateInfo::default()]).unwrap();
    assert_eq!(saved.notes, vec![SaveNote::PaintOnHollow("B".into())]);
    assert_eq!(raw(&saved.bytes, b"SURF"), raw(&original, b"SURF"));

    // Fuzzy skin paint has no place in the file yet: told, not written.
    let mut l = load(original.clone());
    by_name(&mut l.objects, "B").fuzzy_paint = Arc::new(PaintData::from_strings([(0, "4")]));
    let saved = save_with(&l.objects, &[PlateInfo::default()]).unwrap();
    assert!(saved.notes.contains(&SaveNote::FuzzyPaintNotSaved("B".into())), "{:?}", saved.notes);
    assert_eq!(raw(&saved.bytes, b"SURF"), raw(&original, b"SURF"));
}

#[test]
fn a_file_changed_on_disk_is_not_saved_over() {
    let dir = std::env::temp_dir().join(format!("nudl-bread-save-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shared.bread");
    std::fs::write(&path, bytes(&shared_file())).unwrap();
    let mut l = load_bread(&path, [128.0, 128.0]).unwrap();
    for o in &mut l.objects {
        o.settle_bread();
    }
    l.objects[0].placement.position[0] += 5.0;
    let origin = origin_of(&l.objects);
    let input = SaveInput { objects: &l.objects, plates: &[], origin: origin.as_ref() };
    save_bread(&input, &path).unwrap();
    assert_ne!(std::fs::read(&path).unwrap(), bytes(&shared_file()));
    // Saved over by another program meanwhile: refused.
    std::fs::write(&path, bytes(&shared_file())).unwrap();
    let mut l = load_bread(&path, [128.0, 128.0]).unwrap();
    let origin = origin_of(&l.objects);
    let mut file = shared_file();
    file.settings = Some(b"printer = \"other\"".to_vec());
    std::fs::write(&path, bytes(&file)).unwrap();
    l.objects[0].placement.position[0] += 5.0;
    let input = SaveInput { objects: &l.objects, plates: &[], origin: origin.as_ref() };
    assert!(matches!(save_bread(&input, &path), Err(BreadSaveError::ChangedOnDisk)));
    assert_eq!(std::fs::read(&path).unwrap(), bytes(&file));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_size_guard_reads_spec_v3_files() {
    let original = bytes(&shared_file());
    let chunks = raw_chunks(&original).unwrap();
    let sum: u64 = chunks.iter().map(|c| u64::from_le_bytes(original[c.start + 6..c.start + 14].try_into().unwrap())).sum();
    assert_eq!(unpacked_size(&mut std::io::Cursor::new(&original)), Some(sum));
    assert!(chunks.iter().any(|c| &c.tag == b"VOLM") && chunks.iter().any(|c| &c.tag == b"PROG"));
    let mut forged = original;
    let volm = chunks.iter().find(|c| &c.tag == b"VOLM").unwrap();
    forged[volm.start + 6..volm.start + 14].copy_from_slice(&(5u64 << 30).to_le_bytes());
    let e = read_bread(&forged, "f", [0.0, 0.0]).unwrap_err();
    assert!(e.0.contains("unpacks to 5 GB"), "{e}");
}

/// Files a save left beside its target (`.<name>.<pid>-<n>.tmp`).
fn leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .filter(|n| n.ends_with(".tmp"))
        .collect()
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nudl-bread-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn saving_over_a_read_only_file_keeps_it_and_leaves_nothing() {
    let dir = temp_dir("read-only");
    let path = dir.join("shared.bread");
    let original = bytes(&shared_file());
    std::fs::write(&path, &original).unwrap();
    let mut perm = std::fs::metadata(&path).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&path, perm.clone()).unwrap();
    let mut l = load_bread(&path, [128.0, 128.0]).unwrap();
    for o in &mut l.objects {
        o.settle_bread();
    }
    l.objects[0].placement.position[0] += 5.0;
    let origin = origin_of(&l.objects);
    let r = save_bread(&SaveInput { objects: &l.objects, plates: &[], origin: origin.as_ref() }, &path);
    assert!(matches!(r, Err(BreadSaveError::Io(_))), "{r:?}");
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    let _ = std::fs::set_permissions(&path, perm);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_write_that_fails_leaves_no_temporary_file() {
    // The target is a folder that holds a file: the move over it fails
    // once the bytes are written beside it.
    let dir = temp_dir("write-fails");
    let target = dir.join("busy.bread");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("inside"), b"x").unwrap();
    assert!(crate::bread::save::write_replacing(&target, b"BREAD").is_err());
    assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
    // A folder that does not exist: nothing is made either.
    assert!(crate::bread::save::write_replacing(&dir.join("none").join("x.bread"), b"BREAD").is_err());
    assert!(leftovers(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_saves_at_once_leave_one_whole_file() {
    let dir = temp_dir("two-saves");
    let path = dir.join("shared.bread");
    // A heavier new object, so the writes take a while and differ in length.
    let n = 150u32;
    let verts: Vec<Vertex> = (0..n * n).map(|i| Vertex::new([(i % n) as f32 * 0.1, (i / n) as f32 * 0.1, ((i * 7919) % 13) as f32 * 0.01])).collect();
    let mut faces = Vec::new();
    for y in 0..n - 1 {
        for x in 0..n - 1 {
            let a = y * n + x;
            faces.push(IndexedTriangle::from_raw_indices([a, a + 1, a + n]));
            faces.push(IndexedTriangle::from_raw_indices([a + 1, a + n + 1, a + n]));
        }
    }
    let big = Object::new("big".into(), IndexedMesh::new(None, verts, faces), [60.0, 60.0]);
    for _ in 0..8 {
        std::fs::write(&path, bytes(&shared_file())).unwrap();
        let mut l = load_bread(&path, [128.0, 128.0]).unwrap();
        for o in &mut l.objects {
            o.settle_bread();
        }
        let origin = origin_of(&l.objects);
        let mut a = l.objects.clone();
        a[0].placement.position[0] += 5.0;
        let mut b = l.objects.clone();
        b.push(big.clone());
        let (ra, rb) = std::thread::scope(|s| {
            let ta = s.spawn(|| save_bread(&SaveInput { objects: &a, plates: &[], origin: origin.as_ref() }, &path));
            let tb = s.spawn(|| save_bread(&SaveInput { objects: &b, plates: &[], origin: origin.as_ref() }, &path));
            (ta.join().unwrap(), tb.join().unwrap())
        });
        // The file is one of the two saves, whole; neither leaves anything.
        let disk = std::fs::read(&path).unwrap();
        assert!([&ra, &rb].iter().any(|r| r.as_ref().is_ok_and(|s| s.bytes == disk)));
        assert!(leftovers(&dir).is_empty(), "{:?}", leftovers(&dir));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A scene whose each level references the one below twice: `2^levels`
/// copies of a leaf (or, `empty`, of a group that shows nothing).
fn doubling(levels: usize, empty: bool) -> BreadFile {
    let mut nodes = vec![if empty { Node { meta: None, transform: None, kind: NodeKind::Group { children: Vec::new() } } } else { leaf(0, Some("Peg"), None) }];
    let mut subtrees = vec![0usize];
    for k in 1..=levels {
        let a = nodes.len();
        nodes.push(Node { meta: None, transform: None, kind: NodeKind::Reference { subtree: k - 1 } });
        nodes.push(Node { meta: None, transform: moved([0.0, 0.0, 0.0]), kind: NodeKind::Reference { subtree: k - 1 } });
        nodes.push(Node { meta: None, transform: None, kind: NodeKind::Group { children: vec![a, a + 1] } });
        subtrees.push(nodes.len() - 1);
    }
    nodes.push(Node { meta: None, transform: None, kind: NodeKind::Reference { subtree: levels } });
    let root = nodes.len() - 1;
    let mut roots = vec![root];
    let mut meshes = vec![cube([1.0, 1.0, 1.0], None)];
    if empty {
        // Something to print besides.
        nodes.push(leaf(0, Some("Peg"), None));
        roots.push(nodes.len() - 1);
        meshes.truncate(1);
    }
    BreadFile { scene: Scene { meshes, nodes, subtrees, roots, ..Scene::default() }, ..BreadFile::default() }
}

#[test]
fn references_that_double_are_refused_past_the_limits() {
    use crate::bread_scene::{MAX_REFERENCE_DEPTH, MAX_SHOWN, MAX_VISITS};
    // 2^14 copies is within the limit, 2^15 is not: refused, not opened.
    const { assert!(1 << 14 <= MAX_SHOWN && 1 << 15 > MAX_SHOWN) };
    let file = bytes(&doubling(14, false));
    assert!(file.len() < 1024);
    assert_eq!(read_bread(&file, "x", [0.0, 0.0]).unwrap().objects.len(), 1 << 14);
    let t = std::time::Instant::now();
    let e = read_bread(&bytes(&doubling(15, false)), "x", [0.0, 0.0]).unwrap_err();
    assert!(e.0.contains("shows more than 20000 parts"), "{e}");
    assert!(t.elapsed().as_secs() < 5);
    // Groups that show nothing double the walk's work all the same.
    const { assert!(1usize << 25 > MAX_VISITS) };
    let e = read_bread(&bytes(&doubling(25, true)), "x", [0.0, 0.0]).unwrap_err();
    assert!(e.0.contains("more than 20000 parts"), "{e}");
    // References nested one inside another past the limit.
    let mut nodes = vec![leaf(0, Some("Peg"), None)];
    let mut subtrees = vec![0usize];
    for k in 1..=MAX_REFERENCE_DEPTH {
        nodes.push(Node { meta: None, transform: None, kind: NodeKind::Reference { subtree: k - 1 } });
        subtrees.push(nodes.len() - 1);
    }
    // One more reference, the root: one past the limit.
    nodes.push(Node { meta: None, transform: None, kind: NodeKind::Reference { subtree: MAX_REFERENCE_DEPTH } });
    let root = nodes.len() - 1;
    let deep = BreadFile { scene: Scene { meshes: vec![cube([1.0; 3], None)], nodes, subtrees, roots: vec![root], ..Scene::default() }, ..BreadFile::default() };
    let e = read_bread(&bytes(&deep), "x", [0.0, 0.0]).unwrap_err();
    assert!(e.0.contains("nests deeper"), "{e}");
    // Saving from such a file is refused the same way.
    let origin = Arc::new(BreadOrigin { path: None, bytes: bytes(&deep) });
    let r = save_bread_bytes(&SaveInput { objects: &[], plates: &[], origin: Some(&origin) });
    assert!(matches!(&r, Err(BreadSaveError::Unreadable(e)) if e.contains("nests deeper")), "{r:?}");
}

/// A model with `entries` nudl enforcers naming one 60 x 60 grid mesh
/// (6962 triangles); `spread` puts each in a place of its own.
fn many_volumes(entries: usize, spread: bool) -> BreadFile {
    let n = 60u32;
    let vertices: Vec<[f32; 3]> = (0..n * n).map(|i| [(i % n) as f32 * 0.05, (i / n) as f32 * 0.05, 1.0]).collect();
    let mut triangles = Vec::new();
    for y in 0..n - 1 {
        for x in 0..n - 1 {
            let a = y * n + x;
            triangles.push([a, a + 1, a + n]);
            triangles.push([a + 1, a + n + 1, a + n]);
        }
    }
    let volumes = (0..entries)
        .map(|i| VolumeEntry {
            model: 0,
            kind: bread_format::VOLUME_SUPPORT_ENFORCER,
            mesh: 1,
            name: None,
            transform: if spread { moved([i as f64 * 0.01, 0.0, 0.0]) } else { None },
            program: "nudl".into(),
            version: 1,
            document: b"{}".to_vec(),
        })
        .collect();
    BreadFile {
        scene: Scene {
            meshes: vec![cube([10.0, 10.0, 10.0], None), Mesh { meta: None, vertices, triangles }],
            nodes: vec![leaf(0, Some("M"), None)],
            roots: vec![0],
            ..Scene::default()
        },
        volumes,
        ..BreadFile::default()
    }
}

#[test]
fn volumes_naming_one_mesh_share_it_within_a_budget() {
    // 400 entries, one mesh in one place: one baked mesh, shared.
    let file = bytes(&many_volumes(400, false));
    assert!(file.len() < 64 * 1024);
    let l = read_bread(&file, "x", [0.0, 0.0]).unwrap();
    let v = &l.objects[0].volumes;
    assert_eq!(v.len(), 400);
    assert!(v.iter().all(|x| Arc::ptr_eq(&x.mesh, &v[0].mesh)));
    assert_eq!(v[0].mesh.faces().len(), 6962);
    // Each in a place of its own: 400 bakes, past the budget, refused.
    const { assert!(400 * 6962 > MAX_VOLUME_TRIANGLES) };
    let e = read_bread(&bytes(&many_volumes(400, true)), "x", [0.0, 0.0]).unwrap_err();
    assert!(e.0.contains("volumes come to more than 2000000 triangles"), "{e}");
    // Within it, they open.
    assert_eq!(read_bread(&bytes(&many_volumes(200, true)), "x", [0.0, 0.0]).unwrap().objects[0].volumes.len(), 200);
}

/// Two root references to one subtree whose root is the leaf "Peg"
/// (`r1`, `r2`: the references' transforms), and a plain leaf "Keep".
/// Nodes: 0 Peg, 1 and 2 the references, 3 Keep.
fn referenced(r1: Option<Transform>, r2: Option<Transform>) -> BreadFile {
    BreadFile {
        scene: Scene {
            meshes: vec![cube([4.0, 4.0, 4.0], None), cube([6.0, 6.0, 6.0], None)],
            nodes: vec![
                leaf(0, Some("Peg"), None),
                Node { meta: None, transform: r1, kind: NodeKind::Reference { subtree: 0 } },
                Node { meta: None, transform: r2, kind: NodeKind::Reference { subtree: 0 } },
                leaf(1, Some("Keep"), moved([-40.0, 0.0, 0.0])),
            ],
            subtrees: vec![0],
            roots: vec![1, 2, 3],
            ..Scene::default()
        },
        ..BreadFile::default()
    }
}

/// Each shown leaf's world transform, in walk order.
fn worlds(file: &BreadFile) -> Vec<Affine> {
    walk(&file.scene, &HashMap::new()).unwrap().into_iter().map(|i| i.world).collect()
}

#[test]
fn copies_moved_alike_through_turned_references_each_move_as_asked() {
    // The second reference turns its copy a quarter; both copies go +10 X
    // on the bed, which is a different change in the shared leaf's frame
    // for each: each is written at its own reference.
    let turn = linear([[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]], [50.0, 0.0, 0.0]);
    let original = referenced(None, turn);
    let mut l = load(bytes(&original));
    for o in l.objects.iter_mut().filter(|o| o.name == "Peg") {
        o.placement.position[0] += 10.0;
    }
    let after = read_file(save(&l.objects).as_slice()).unwrap();
    let (w0, w1) = (worlds(&original), worlds(&after));
    for k in 0..2 {
        assert!(crate::bread_scene::close(&w1[k], &compose(&translation([10.0, 0.0, 0.0]), &w0[k]), 1e-9), "copy {k}: {:?}", w1[k]);
    }
    assert_eq!(w1[2], w0[2], "Keep stays");
    assert_eq!(after.scene.nodes[0], original.scene.nodes[0], "the shared leaf stays");
}

#[test]
fn copies_turned_alike_in_their_own_frames_move_at_the_shared_node() {
    // Two plain shifts of one leaf, both copies turned 30° about their own
    // centres: one change in the leaf's frame, written once, at the leaf.
    let original = referenced(moved([0.0, 0.0, 0.0]), moved([20.0, 0.0, 0.0]));
    let mut l = load(bytes(&original));
    let turn = crate::rotation_from_euler_deg([0.0, 0.0, 30.0]);
    for o in l.objects.iter_mut().filter(|o| o.name == "Peg") {
        o.placement.rotate(&turn);
    }
    let after = read_file(save(&l.objects).as_slice()).unwrap();
    assert_eq!(after.scene.nodes[1], original.scene.nodes[1]);
    assert_eq!(after.scene.nodes[2], original.scene.nodes[2]);
    assert_ne!(after.scene.nodes[0], original.scene.nodes[0]);
    // Each copy turned about its own centre: the centre stays.
    let (w0, w1) = (worlds(&original), worlds(&after));
    for k in 0..2 {
        let (c0, c1) = (apply(&w0[k], [2.0, 2.0, 2.0]), apply(&w1[k], [2.0, 2.0, 2.0]));
        assert!((0..3).all(|i| (c0[i] - c1[i]).abs() < 1e-6), "copy {k}: {c0:?} {c1:?}");
        let x = [w1[k][0][0], w1[k][1][0]];
        assert!((x[0] - 30f64.to_radians().cos()).abs() < 1e-9 && (x[1] - 30f64.to_radians().sin()).abs() < 1e-9);
    }
}

#[test]
fn one_copy_of_a_shared_group_moved_alone_is_refused() {
    // A group of two leaves referenced twice: moving one leaf of one copy
    // has no node of its own to go to.
    let file = BreadFile {
        scene: Scene {
            meshes: vec![cube([4.0, 4.0, 4.0], None)],
            nodes: vec![
                leaf(0, Some("A"), None),
                leaf(0, Some("B"), moved([10.0, 0.0, 0.0])),
                Node { meta: None, transform: None, kind: NodeKind::Group { children: vec![0, 1] } },
                Node { meta: None, transform: None, kind: NodeKind::Reference { subtree: 0 } },
                Node { meta: None, transform: moved([0.0, 30.0, 0.0]), kind: NodeKind::Reference { subtree: 0 } },
            ],
            subtrees: vec![2],
            roots: vec![3, 4],
            ..Scene::default()
        },
        ..BreadFile::default()
    };
    let mut l = load(bytes(&file));
    assert_eq!(l.objects.len(), 4);
    l.objects[0].placement.position[0] += 5.0;
    let r = save_with(&l.objects, &[PlateInfo::default()]);
    assert!(matches!(&r, Err(BreadSaveError::SharedCopies(n)) if n == &["A".to_owned()]), "{r:?}");
    // The whole copy moved: its reference node takes it.
    let mut l = load(bytes(&file));
    for o in &mut l.objects[..2] {
        o.placement.position[1] += 5.0;
    }
    let after = read_file(save(&l.objects).as_slice()).unwrap();
    let (w0, w1) = (worlds(&file), worlds(&after));
    for k in 0..4 {
        let shift = if k < 2 { 5.0 } else { 0.0 };
        assert!(crate::bread_scene::close(&w1[k], &compose(&translation([0.0, shift, 0.0]), &w0[k]), 1e-9), "{k}");
    }
    assert_eq!(after.scene.nodes[..3], file.scene.nodes[..3]);
}

#[test]
fn deleting_every_copy_of_a_referenced_part_takes_its_references() {
    let original = referenced(None, moved([20.0, 0.0, 0.0]));
    // An unreferenced subtree another program keeps: it stays.
    let mut with_spare = original.clone();
    with_spare.scene.meshes.push(cube([1.0, 1.0, 1.0], None));
    with_spare.scene.nodes.push(leaf(2, Some("Spare"), None));
    with_spare.scene.subtrees.push(4);
    let before = read_file(bytes(&with_spare).as_slice()).unwrap();
    let mut l = load(bytes(&with_spare));
    assert_eq!(l.objects.len(), 3);
    l.objects.retain(|o| o.name != "Peg");
    let after = read_file(save(&l.objects).as_slice()).unwrap();
    // Peg, both references gone; Keep and the spare subtree stay.
    let names: Vec<Option<&str>> = after.scene.nodes.iter().map(|n| n.meta.as_ref().and_then(|m| m.name.as_deref())).collect();
    assert_eq!(names, vec![Some("Keep"), Some("Spare")]);
    assert_eq!(after.scene.subtrees, vec![1]);
    assert_eq!(after.scene.roots, vec![0]);
    let remap = Remap { nodes: vec![None, None, None, Some(0), Some(1)], meshes: vec![None, Some(0), Some(1)] };
    check_edit_remapped(&before, &after, Editor::Program("nudl"), &remap).unwrap();
    // One copy deleted: its reference goes, the other copy and Peg stay.
    let mut l = load(bytes(&original));
    let first = l.objects.iter().position(|o| o.name == "Peg").unwrap();
    l.objects.remove(first);
    let after = read_file(save(&l.objects).as_slice()).unwrap();
    assert_eq!(after.scene.nodes.len(), 3);
    assert_eq!(after.scene.subtrees, vec![0]);
    assert_eq!(after.scene.roots, vec![1, 2]);
    assert_eq!(worlds(&after)[0], worlds(&original)[1]);
}

#[test]
fn draft_supports_are_kept_and_never_renumbered_away() {
    // Two models and a supports chunk of the draft version 1, which the
    // crate does not read.
    let file = BreadFile {
        scene: Scene {
            meshes: vec![cube([4.0, 4.0, 4.0], None), cube([5.0, 5.0, 5.0], None)],
            nodes: vec![leaf(0, Some("A"), None), leaf(1, Some("B"), moved([20.0, 0.0, 0.0]))],
            roots: vec![0, 1],
            ..Scene::default()
        },
        ..BreadFile::default()
    };
    let mut original = bytes(&file);
    let mut w = BreadWriter::new(Vec::new()).unwrap();
    w.chunk(SUPPORTS_TAG, 1, b"\x00\x00\x00\x00draft supports").unwrap();
    original.extend(w.finish().unwrap().split_off(10));
    let draft = raw(&original, b"SUPP");
    assert_eq!(draft.len(), 1);
    // A move keeps it as it was.
    let mut l = load(original.clone());
    l.objects[0].placement.position[0] += 3.0;
    assert_eq!(raw(&save(&l.objects), b"SUPP"), draft);
    // So does deleting the last model: nothing is renumbered.
    let mut l = load(original.clone());
    l.objects.truncate(1);
    assert_eq!(raw(&save(&l.objects), b"SUPP"), draft);
    // Deleting the first renumbers the second: refused, not dropped.
    let mut l = load(original);
    l.objects.remove(0);
    assert!(matches!(save_with(&l.objects, &[PlateInfo::default()]), Err(BreadSaveError::DraftChunks)));
}
