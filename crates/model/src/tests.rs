use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

use super::*;
use crate::vec3::{mul, norm, sub};

/// A closed box `size` with one corner at the origin.
pub(crate) fn cuboid(size: [f32; 3]) -> IndexedMesh {
    let [x, y, z] = size;
    let v = [
        [0.0, 0.0, 0.0],
        [x, 0.0, 0.0],
        [x, y, 0.0],
        [0.0, y, 0.0],
        [0.0, 0.0, z],
        [x, 0.0, z],
        [x, y, z],
        [0.0, y, z],
    ];
    let f: [[u32; 3]; 12] = [
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [1, 2, 6],
        [1, 6, 5],
        [2, 3, 7],
        [2, 7, 6],
        [3, 0, 4],
        [3, 4, 7],
    ];
    IndexedMesh::new(
        None,
        v.iter().map(|p| Vertex::new(*p)).collect(),
        f.iter().map(|t| IndexedTriangle::from_raw_indices(*t)).collect(),
    )
}

#[test]
fn euler_round_trip() {
    for deg in [[0.0, 0.0, 0.0], [30.0, 0.0, 0.0], [10.0, 20.0, 30.0], [-45.0, 60.0, 170.0]] {
        let m = rotation_from_euler_deg(deg);
        let back = euler_deg(&m);
        let m2 = rotation_from_euler_deg(back);
        for i in 0..3 {
            for j in 0..3 {
                assert!((m[i][j] - m2[i][j]).abs() < 1e-9, "{deg:?} → {back:?}");
            }
        }
    }
}

#[test]
fn rotation_between_maps_vectors() {
    for (a, b) in [
        ([0.0, 0.0, 1.0], [0.0, 0.0, -1.0]),
        ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.3, -0.4, 0.5], [0.0, 1.0, 0.0]),
    ] {
        let r = rotation_between(a, b);
        let out = mul(&r, a);
        let n = norm(a);
        let want = b.map(|x| x * n);
        assert!(norm(sub(out, want)) < 1e-9, "{a:?} → {out:?}");
    }
}

#[test]
fn objects_rest_on_the_bed_and_scale() {
    let mut o = Object::new("box".into(), cuboid([10.0, 20.0, 30.0]), [100.0, 50.0]);
    let (lo, hi) = o.world_bounds();
    assert!((lo[2]).abs() < 1e-6 && (hi[2] - 30.0).abs() < 1e-4);
    assert!(((lo[0] + hi[0]) / 2.0 - 100.0).abs() < 1e-4);
    o.placement.rotation = rotation_from_euler_deg([90.0, 0.0, 0.0]);
    let s = o.size();
    assert!((s[1] - 30.0).abs() < 1e-3 && (s[2] - 20.0).abs() < 1e-3, "{s:?}");
    assert!(o.world_bounds().0[2].abs() < 1e-6);
    o.placement.scale = [2.0, 2.0, 2.0];
    assert!((o.size()[2] - 40.0).abs() < 1e-3);
    assert_eq!(o.footprint().len(), 4);
}

#[test]
fn orient_lays_a_standing_plate_flat() {
    // A 60 x 40 x 3 plate standing on its 40 x 3 edge.
    let mut o = Object::new("plate".into(), cuboid([60.0, 40.0, 3.0]), [128.0, 128.0]);
    o.placement.rotation = rotation_from_euler_deg([0.0, 90.0, 0.0]);
    assert!(o.size()[2] > 50.0);
    assert!(o.auto_orient(30.0));
    let s = o.size();
    assert!((s[2] - 3.0).abs() < 1e-3, "{s:?}");
    // Already flat: it stays.
    assert!(!o.auto_orient(30.0));
}

#[test]
fn orient_puts_a_tilted_cube_on_a_face() {
    let mut o = Object::new("cube".into(), cuboid([20.0, 20.0, 20.0]), [128.0, 128.0]);
    o.placement.rotation = rotation_from_euler_deg([25.0, 35.0, 10.0]);
    o.auto_orient(30.0);
    assert!((o.size()[2] - 20.0).abs() < 1e-3, "{:?}", o.size());
}

#[test]
fn lay_on_face_puts_that_face_down() {
    let mut o = Object::new("box".into(), cuboid([10.0, 20.0, 30.0]), [128.0, 128.0]);
    // The +X face (10 mm thick along X) goes down: height becomes 10.
    o.lay_on_face([1.0, 0.0, 0.0]);
    assert!((o.size()[2] - 10.0).abs() < 1e-3, "{:?}", o.size());
}

#[test]
fn merge_keeps_every_triangle() {
    let a = Object::new("a".into(), cuboid([10.0, 10.0, 10.0]), [50.0, 50.0]);
    let b = Object::new("b".into(), cuboid([10.0, 10.0, 20.0]), [150.0, 50.0]);
    let (wa, wb) = (a.world_mesh(), b.world_mesh());
    let m = merge([&wa.mesh, &wb.mesh]);
    assert_eq!(m.faces().len(), 24);
    assert_eq!(m.vertices().len(), 16);
}

#[test]
fn arrange_objects_on_the_bed() {
    let objects: Vec<Object> = (0..6)
        .map(|i| Object::new(format!("o{i}"), cuboid([30.0, 20.0, 10.0]), [128.0, 128.0]))
        .collect();
    let items: Vec<ArrangeItem> = objects
        .iter()
        .map(|o| ArrangeItem {
            footprint: o.footprint(),
            fixed: false,
        })
        .collect();
    let res = arrange(
        &items,
        &ArrangeParams {
            bed_min: [0.0, 0.0],
            bed_max: [256.0, 256.0],
            spacing: 5.0,
            edge: 0.0,
        },
    );
    assert!(res.iter().all(|p| matches!(p, Placed::Moved(_))));
}

/// A 3MF of 3 cubes in one build: 3 objects, named, in the file's layout.
#[test]
fn a_3mf_brings_every_object() {
    use std::io::Write as _;
    let cube = |ox: f32, s: f32| {
        let v = [
            [0.0, 0.0, 0.0],
            [s, 0.0, 0.0],
            [s, s, 0.0],
            [0.0, s, 0.0],
            [0.0, 0.0, s],
            [s, 0.0, s],
            [s, s, s],
            [0.0, s, s],
        ];
        let f = [
            [0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4],
            [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7],
        ];
        let vs: String = v
            .iter()
            .map(|p| format!(r#"<vertex x="{}" y="{}" z="{}"/>"#, p[0] + ox, p[1], p[2]))
            .collect();
        let ts: String = f
            .iter()
            .map(|t| format!(r#"<triangle v1="{}" v2="{}" v3="{}"/>"#, t[0], t[1], t[2]))
            .collect();
        (vs, ts)
    };
    let mut objects = String::new();
    let mut items = String::new();
    for (i, (ox, s)) in [(0.0, 20.0), (40.0, 10.0), (80.0, 15.0)].into_iter().enumerate() {
        let (vs, ts) = cube(ox, s);
        objects += &format!(
            r#"<object id="{}" name="Cubo {}" type="model"><mesh><vertices>{vs}</vertices><triangles>{ts}</triangles></mesh></object>"#,
            i + 1,
            i + 1
        );
        items += &format!(r#"<item objectid="{}"/>"#, i + 1);
    }
    let model = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>{objects}</resources><build>{items}</build></model>"#
    );
    let path = std::env::temp_dir().join(format!("nudl-model-test-{}.3mf", std::process::id()));
    {
        let file = std::fs::File::create(&path).expect("create");
        let mut z = zip::ZipWriter::new(file);
        let opt = zip::write::SimpleFileOptions::default();
        z.start_file("[Content_Types].xml", opt).expect("zip");
        z.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>"#).expect("zip");
        z.start_file("_rels/.rels", opt).expect("zip");
        z.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#).expect("zip");
        z.start_file("3D/3dmodel.model", opt).expect("zip");
        z.write_all(model.as_bytes()).expect("zip");
        z.finish().expect("zip");
    }
    let loaded = load_objects(&path, [128.0, 128.0]);
    let _ = std::fs::remove_file(&path);
    let objects = loaded.expect("load");
    assert_eq!(objects.len(), 3);
    assert_eq!(objects[0].name, "Cubo 1");
    // The layout is kept: 40 mm between the first two, centred on the bed.
    let d = objects[1].placement.position[0] - objects[0].placement.position[0];
    assert!((d - 35.0).abs() < 1e-3, "{d}");
    let (lo, _) = objects[0].world_bounds();
    let (_, hi) = objects[2].world_bounds();
    assert!(((lo[0] + hi[0]) / 2.0 - 128.0).abs() < 1e-3);
}

#[test]
fn a_3mf_keeps_bambus_filament_of_each_object_and_part() {
    let dir = std::env::temp_dir().join(format!("nudl-model-filaments-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/make_multi_models.py");
    let ok = std::process::Command::new("python")
        .args(["-I", script, dir.to_str().unwrap()])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("python not available: skipped");
        return;
    }
    let two = load_objects(&dir.join("two-cubes.3mf"), [128.0, 128.0]).unwrap();
    assert_eq!(two.iter().map(Object::slot).collect::<Vec<_>>(), [0, 1]);
    let capped = load_objects(&dir.join("capped-cube.3mf"), [128.0, 128.0]).unwrap();
    assert_eq!(capped.len(), 1);
    assert_eq!(capped[0].filaments, [(0, 0), (12, 1)]);
    let by_slot = merge_by_slot(&capped);
    assert_eq!(by_slot.len(), 2);
    assert_eq!(by_slot[1].1.faces().len(), 12);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bed_slinger_arrange_lays_long_parts_along_y() {
    // A 60 x 20 mm bar along X turns to run along Y, as Bambu's arrange
    // does on the A1; a near-square block stays.
    let mut bar = Object::new("bar".into(), cuboid([60.0, 20.0, 10.0]), [128.0, 128.0]);
    assert!(bar.align_to_y_axis());
    let (lo, hi) = bar.world_bounds();
    assert!((hi[1] - lo[1] - 60.0).abs() < 1e-6 && (hi[0] - lo[0] - 20.0).abs() < 1e-6, "{lo:?} {hi:?}");
    assert!(!bar.align_to_y_axis());
    let mut block = Object::new("block".into(), cuboid([20.0, 21.0, 10.0]), [128.0, 128.0]);
    assert!(!block.align_to_y_axis());
}

/// A one-box 3MF whose bottom faces carry `paint_supports` and whose +X side
/// `paint_fuzzy_skin`, placed by the build item's `transform`.
fn painted_box_3mf(name: &str, transform: &str) -> std::path::PathBuf {
    use std::io::Write as _;
    let v = [[0, 0, 0], [20, 0, 0], [20, 10, 0], [0, 10, 0], [0, 0, 5], [20, 0, 5], [20, 10, 5], [0, 10, 5]];
    let f = [[0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4], [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7]];
    let paint = |i: usize| match i {
        0 => r#" paint_supports="40083""#,
        1 => r#" paint_supports="4""#,
        6 | 7 => r#" paint_fuzzy_skin="4""#,
        _ => "",
    };
    let vs: String = v.iter().map(|p| format!(r#"<vertex x="{}" y="{}" z="{}"/>"#, p[0], p[1], p[2])).collect();
    let ts: String = f
        .iter()
        .enumerate()
        .map(|(i, t)| format!(r#"<triangle v1="{}" v2="{}" v3="{}"{}/>"#, t[0], t[1], t[2], paint(i)))
        .collect();
    let model = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model"><mesh><vertices>{vs}</vertices><triangles>{ts}</triangles></mesh></object></resources><build><item objectid="1" transform="{transform}"/></build></model>"#
    );
    let path = std::env::temp_dir().join(format!("nudl-paint-{name}-{}.3mf", std::process::id()));
    let file = std::fs::File::create(&path).expect("create");
    let mut z = zip::ZipWriter::new(file);
    let opt = zip::write::SimpleFileOptions::default();
    z.start_file("[Content_Types].xml", opt).expect("zip");
    z.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>"#).expect("zip");
    z.start_file("_rels/.rels", opt).expect("zip");
    z.write_all(br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#).expect("zip");
    z.start_file("3D/3dmodel.model", opt).expect("zip");
    z.write_all(model.as_bytes()).expect("zip");
    z.finish().expect("zip");
    path
}

fn facets_area(tris: &[[[f32; 3]; 3]]) -> f64 {
    tris.iter()
        .map(|t| {
            let [a, b, c] = t.map(|p| p.map(f64::from));
            0.5 * ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs()
        })
        .sum()
}

fn x_range(tris: &[[[f32; 3]; 3]]) -> (f64, f64) {
    let xs = tris.iter().flatten().map(|p| f64::from(p[0]));
    (xs.clone().fold(f64::MAX, f64::min), xs.fold(f64::MIN, f64::max))
}

#[test]
fn painted_supports_load_with_the_objects_even_mirrored() {
    let plain = painted_box_3mf("plain", "1 0 0 0 1 0 0 0 1 0 0 0");
    let mirrored = painted_box_3mf("mirror", "-1 0 0 0 1 0 0 0 1 0 0 0");
    let load = |p: &Path| {
        let (mesh, _, data) = load_on_bed_painted(p, (128.0, 128.0)).expect("load");
        let objects = load_objects(p, [128.0, 128.0]).expect("objects");
        (mesh_support_facets(&mesh, &data), objects)
    };
    let (a, objects) = load(&plain);
    let (b, mirrored_objects) = load(&mirrored);
    let _ = std::fs::remove_file(&plain);
    let _ = std::fs::remove_file(&mirrored);
    // Face 1 whole (100 mm²) plus a quarter of face 0; another quarter of it
    // blocked.
    assert!((facets_area(&a.enforcers) - 125.0).abs() < 1e-3, "{}", facets_area(&a.enforcers));
    assert!((facets_area(&a.blockers) - 25.0).abs() < 1e-3);
    assert!((facets_area(&b.enforcers) - facets_area(&a.enforcers)).abs() < 1e-3);
    assert!((facets_area(&b.blockers) - 25.0).abs() < 1e-3);
    // The mirror image (about the bed centre, where both boxes sit).
    let (lo, hi) = x_range(&a.blockers);
    let (mlo, mhi) = x_range(&b.blockers);
    assert!((mlo - (256.0 - hi)).abs() < 1e-3 && (mhi - (256.0 - lo)).abs() < 1e-3, "{lo} {hi} / {mlo} {mhi}");
    // The objects keep the same painting, and give the same facets.
    assert!(objects[0].has_support_paint() && mirrored_objects[0].has_support_paint());
    let by_slot = plate_support_facets(&objects);
    assert_eq!(by_slot.len(), 1);
    assert!((facets_area(&by_slot[0].1.enforcers) - facets_area(&a.enforcers)).abs() < 1e-3);
    let by_slot = plate_support_facets(&mirrored_objects);
    assert!((facets_area(&by_slot[0].1.blockers) - 25.0).abs() < 1e-3);
}

#[test]
fn painted_fuzzy_skin_loads_with_the_objects_even_mirrored_and_saves_back() {
    let plain = painted_box_3mf("fuzzy", "1 0 0 0 1 0 0 0 1 0 0 0");
    let mirrored = painted_box_3mf("fuzzy-mirror", "-1 0 0 0 1 0 0 0 1 0 0 0");
    let bed = load_on_bed_volumes(&plain, (128.0, 128.0)).expect("load");
    let objects = load_objects(&plain, [128.0, 128.0]).expect("objects");
    let mirrored_objects = load_objects(&mirrored, [128.0, 128.0]).expect("objects");
    let _ = std::fs::remove_file(&plain);
    let _ = std::fs::remove_file(&mirrored);
    // The +X side's two triangles, apart from the painted supports.
    let facets = mesh_paint_facets(&bed.mesh, &bed.paint, &bed.fuzzy_paint);
    assert_eq!(facets.fuzzy.len(), 2);
    assert!((facets_area(&facets.enforcers) - 125.0).abs() < 1e-3);
    let (lo, hi) = x_range(&facets.fuzzy);
    assert!((lo - 138.0).abs() < 1e-3 && (hi - 138.0).abs() < 1e-3, "{lo} {hi}");
    assert!(objects[0].has_fuzzy_paint() && mirrored_objects[0].has_fuzzy_paint());
    let a = &plate_support_facets(&objects)[0].1;
    assert_eq!(a.fuzzy.len(), 2);
    let (lo, _) = x_range(&a.fuzzy);
    assert!((lo - 138.0).abs() < 1e-3, "{lo}");
    // Mirrored: the painted side is now at -X.
    let b = &plate_support_facets(&mirrored_objects)[0].1;
    let (lo, hi) = x_range(&b.fuzzy);
    assert!((lo - 118.0).abs() < 1e-3 && (hi - 118.0).abs() < 1e-3, "{lo} {hi}");
    // Saved into a project and back.
    let path = std::env::temp_dir().join(format!("nudl-save-fuzzy-{}.3mf", std::process::id()));
    save_project(&objects, &path).expect("save");
    let back = load_objects(&path, [128.0, 128.0]).expect("reload");
    let _ = std::fs::remove_file(&path);
    assert_eq!(back[0].fuzzy_paint.strings(), objects[0].fuzzy_paint.strings());
    assert_eq!(back[0].support_paint.strings(), objects[0].support_paint.strings());
}

#[test]
fn a_saved_project_keeps_geometry_placement_and_painting() {
    let src = painted_box_3mf("save-src", "1 0 0 0 1 0 0 0 1 0 0 0");
    let mut objects = load_objects(&src, [128.0, 128.0]).expect("objects");
    let _ = std::fs::remove_file(&src);
    // Turned and moved, as the user may leave it.
    objects[0].placement.rotate(&rotation_from_euler_deg([0.0, 0.0, 30.0]));
    objects[0].placement.position = [100.0, 140.0];
    let before = plate_support_facets(&objects);
    let path = std::env::temp_dir().join(format!("nudl-save-{}.3mf", std::process::id()));
    save_project(&objects, &path).expect("save");
    let back = load_objects(&path, [100.0, 140.0]).expect("reload");
    let _ = std::fs::remove_file(&path);
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].mesh.faces().len(), objects[0].mesh.faces().len());
    assert_eq!(back[0].support_paint.strings(), objects[0].support_paint.strings());
    let after = plate_support_facets(&back);
    for (a, b) in [(&before[0].1.enforcers, &after[0].1.enforcers), (&before[0].1.blockers, &after[0].1.blockers)] {
        assert!((facets_area(a) - facets_area(b)).abs() < 1e-3);
        // Same place on the bed (the reload is centred where it was).
        let (alo, ahi) = x_range(a);
        let (blo, bhi) = x_range(b);
        assert!((alo - blo).abs() < 1e-2 && (ahi - bhi).abs() < 1e-2, "{alo} {ahi} / {blo} {bhi}");
    }
}

#[test]
fn a_3mf_keeps_bambus_modifiers_and_support_volumes_apart() {
    let dir = std::env::temp_dir().join(format!("nudl-model-volumes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/make_volume_models.py");
    let ok = std::process::Command::new("python")
        .args(["-I", script, dir.to_str().unwrap()])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("python not available: skipped");
        return;
    }
    // The bed path: only the printed part is in the mesh.
    let walls = load_on_bed_volumes(&dir.join("vol-walls.3mf"), (128.0, 128.0)).unwrap();
    assert_eq!(walls.mesh.faces().len(), 12);
    assert_eq!(walls.volumes.len(), 1);
    assert_eq!(walls.volumes[0].kind, VolumeKind::Modifier);
    assert!(walls.volumes[0].settings.iter().any(|(k, v)| k == "wall_loops" && v == "4"));
    let BedShape::Mesh(m) = &walls.volumes[0].shape else { panic!("a modifier is a mesh") };
    let (lo, hi) = bounds(m);
    assert!((lo[2] - 4.0).abs() < 1e-3 && (hi[2] - 16.0).abs() < 1e-3, "{lo:?} {hi:?}");
    let negative = load_on_bed_volumes(&dir.join("vol-negative.3mf"), (128.0, 128.0)).unwrap();
    assert_eq!(negative.volumes.iter().filter(|v| v.kind == VolumeKind::Negative).count(), 2);
    // The plate's objects: one object, its volumes beside the mesh, in bed
    // space where the mesh is.
    let objects = load_objects(&dir.join("vol-enforcer.3mf"), [128.0, 128.0]).unwrap();
    assert_eq!(objects.len(), 1);
    assert_eq!(objects[0].mesh.faces().len(), 24);
    let bed = objects[0].bed_volumes();
    assert_eq!(bed.len(), 1);
    assert_eq!(bed[0].kind, VolumeKind::SupportEnforcer);
    let BedShape::Mesh(m) = &bed[0].shape else { panic!("a mesh") };
    let (lo, hi) = bounds(m);
    assert!((lo[0] - 124.0).abs() < 1e-3 && (hi[1] - 122.0).abs() < 1e-3 && (lo[2] - 10.0).abs() < 1e-3, "{lo:?} {hi:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_saved_project_keeps_bambus_volumes() {
    let dir = std::env::temp_dir().join(format!("nudl-model-save-volumes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/make_volume_models.py");
    let ok = std::process::Command::new("python")
        .args(["-I", script, dir.to_str().unwrap()])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("python not available: skipped");
        return;
    }
    for name in ["vol-walls.3mf", "vol-negative.3mf", "vol-enforcer.3mf"] {
        let mut objects = load_objects(&dir.join(name), [128.0, 128.0]).unwrap();
        assert!(objects[0].has_volumes(), "{name}");
        // Turned and moved: the volumes go with the object.
        objects[0].placement.rotate(&rotation_from_euler_deg([0.0, 0.0, 30.0]));
        objects[0].placement.position = [100.0, 140.0];
        let path = dir.join(format!("saved-{name}"));
        save_project(&objects, &path).expect("save");
        let back = load_objects(&path, [100.0, 140.0]).expect("reload");
        assert_eq!(back.len(), objects.len(), "{name}");
        for (a, b) in objects.iter().zip(&back) {
            assert_eq!(a.mesh.faces().len(), b.mesh.faces().len(), "{name}");
            assert_eq!(a.volumes.len(), b.volumes.len(), "{name}");
            assert_eq!(*a.settings, *b.settings, "{name}");
            assert_eq!(*a.layer_ranges, *b.layer_ranges, "{name}");
            for (va, vb) in a.volumes.iter().zip(b.volumes.iter()) {
                assert_eq!(va.kind, vb.kind, "{name}");
                assert_eq!(va.name, vb.name, "{name}");
                assert_eq!(*va.settings, *vb.settings, "{name}");
                assert_eq!(va.mesh.faces().len(), vb.mesh.faces().len(), "{name}");
            }
            // Same place on the bed.
            for (va, vb) in a.bed_volumes().iter().zip(&b.bed_volumes()) {
                let (BedShape::Mesh(ma), BedShape::Mesh(mb)) = (&va.shape, &vb.shape) else { continue };
                let ((alo, ahi), (blo, bhi)) = (bounds(ma), bounds(mb));
                for k in 0..3 {
                    assert!((alo[k] - blo[k]).abs() < 1e-2 && (ahi[k] - bhi[k]).abs() < 1e-2, "{name}: {alo:?} {ahi:?} / {blo:?} {bhi:?}");
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_saved_project_keeps_its_plates_names_and_places() {
    use crate::plates::{PlateInfo, PlateLayout, SavePlates, load_project};
    let layout = PlateLayout::new([0.0, 0.0], [256.0, 256.0]);
    // Two cubes on plate 1, one on plate 2, one on plate 3 (next row's
    // first is plate 5: three plates fill the first row).
    let at = |plate: usize, d: [f64; 2]| {
        let c = layout.centre(plate);
        [c[0] + d[0], c[1] + d[1]]
    };
    let mut objects = vec![
        Object::new("a".into(), cuboid([20.0, 20.0, 10.0]), at(0, [-40.0, 10.0])),
        Object::new("b".into(), cuboid([10.0, 30.0, 5.0]), at(0, [50.0, -20.0])),
        Object::new("c".into(), cuboid([15.0, 15.0, 15.0]), at(1, [3.5, -60.25])),
        Object::new("d".into(), cuboid([25.0, 12.0, 8.0]), at(2, [0.0, 0.0])),
    ];
    objects[2].placement.rotate(&rotation_from_euler_deg([0.0, 0.0, 30.0]));
    let plates = vec![
        PlateInfo { name: "Base & feet".into(), ..PlateInfo::default() },
        PlateInfo { name: String::new(), locked: false, settings: vec![("curr_bed_type".into(), "Cool Plate".into())], ..PlateInfo::default() },
        PlateInfo { name: "Lid".into(), ..PlateInfo::default() },
    ];
    let plate_of: Vec<Option<usize>> =
        objects.iter().map(|o| { let (lo, hi) = o.world_bounds(); layout.plate_of(3, lo, hi) }).collect();
    assert_eq!(plate_of, vec![Some(0), Some(0), Some(1), Some(2)]);
    let path = std::env::temp_dir().join(format!("nudl-plates-{}.3mf", std::process::id()));
    let save = SavePlates { layout, plates: &plates, plate_of: &plate_of, machine_gcodes: ("", "") };
    save_project_plates(&objects, Some(&save), &path).expect("save");
    // On Bambu's grid in the file: 3 plates are 2 columns, plate 3 in row 2
    // (towards -Y), a fifth of the bed between plates.
    let fp = plates::read_plates(&path).expect("plate list");
    assert_eq!(fp.plates, plates);
    assert_eq!(fp.listed, vec![Some(0), Some(0), Some(1), Some(2)]);
    let raw = load_objects(&path, [128.0, 128.0]).expect("raw");
    assert_eq!(raw.len(), 4);
    let back = load_project(&path, &layout).expect("reload");
    let _ = std::fs::remove_file(&path);
    assert!(back.placed);
    assert_eq!(back.plates, plates);
    assert_eq!(back.objects.len(), 4);
    for (a, b) in objects.iter().zip(&back.objects) {
        assert_eq!(a.name, b.name);
        let (alo, ahi) = a.world_bounds();
        let (blo, bhi) = b.world_bounds();
        for k in 0..3 {
            assert!((alo[k] - blo[k]).abs() < 1e-3 && (ahi[k] - bhi[k]).abs() < 1e-3, "{}: {alo:?} {ahi:?} / {blo:?} {bhi:?}", a.name);
        }
    }
    // With the model's metadata and a file of the caller's (what makes it
    // Bambu Studio's own project): written, and read back the same.
    let settings = br#"{"name":"project_settings"}"#;
    let meta = ProjectMeta {
        metadata: &[("Application", "BambuStudio-02.07.01.62"), ("BambuStudio:3mfVersion", "1"), ("nudl:Version", "9.9.9")],
        namespaces: &[("BambuStudio", "http://schemas.bambulab.com/package/2021"), ("nudl", "https://nudl.synrgs.tech/3mf/2026")],
        files: &[("Metadata/project_settings.config", settings)],
    };
    save_project_meta(&objects, Some(&save), &meta, &path).expect("save with metadata");
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut model = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("3D/3dmodel.model").unwrap(), &mut model).unwrap();
    assert!(model.contains(r#"xmlns:BambuStudio="http://schemas.bambulab.com/package/2021""#), "{}", &model[..400]);
    assert!(model.contains(r#"<metadata name="Application">BambuStudio-02.07.01.62</metadata><metadata name="BambuStudio:3mfVersion">1</metadata><metadata name="nudl:Version">9.9.9</metadata><resources>"#));
    let mut s = Vec::new();
    std::io::Read::read_to_end(&mut zip.by_name("Metadata/project_settings.config").unwrap(), &mut s).unwrap();
    assert_eq!(s, settings);
    drop(zip);
    let tagged = load_project(&path, &layout).expect("reload");
    assert_eq!(tagged.plates, plates);
    for (a, b) in objects.iter().zip(&tagged.objects) {
        let (alo, ahi) = a.world_bounds();
        let (blo, bhi) = b.world_bounds();
        assert!((0..3).all(|k| (alo[k] - blo[k]).abs() < 1e-3 && (ahi[k] - bhi[k]).abs() < 1e-3), "{}", a.name);
    }
    // Opened on another printer's plates (the A1 mini's 180 mm bed): each
    // object on the same plate, kept from the plate's centre.
    save_project_plates(&objects, Some(&save), &path).expect("save");
    let mini = PlateLayout::new([0.0, 0.0], [180.0, 180.0]);
    let back = load_project(&path, &mini).expect("reload on a mini");
    let _ = std::fs::remove_file(&path);
    let on: Vec<Option<usize>> = back.objects.iter().map(|o| { let (lo, hi) = o.world_bounds(); mini.plate_of(3, lo, hi) }).collect();
    assert_eq!(on, plate_of);
}

/// An object parked off the plates stays off them in the file (outside every
/// cell of Bambu's grid, on no plate's list) and back in nudl (where it
/// was), and an object no plate lists in a Bambu file stays off nudl's.
#[test]
fn an_object_off_the_plates_stays_off_them() {
    use crate::plates::{BambuGrid, PlateInfo, PlateLayout, SavePlates, load_project};
    let layout = PlateLayout::new([0.0, 0.0], [256.0, 256.0]);
    let c = |p: usize| layout.centre(p);
    // Three plates; the fourth object in front of plate 1, on none (in
    // Bambu's grid, -Y is where its plate 3 is).
    let objects = vec![
        Object::new("a".into(), cuboid([20.0, 20.0, 10.0]), c(0)),
        Object::new("b".into(), cuboid([30.0, 20.0, 10.0]), c(1)),
        Object::new("c".into(), cuboid([12.0, 12.0, 30.0]), c(2)),
        Object::new("parked".into(), cuboid([10.0, 10.0, 10.0]), [128.0, -150.0]),
    ];
    let plates = vec![PlateInfo::default(); 3];
    let plate_of: Vec<Option<usize>> =
        objects.iter().map(|o| { let (lo, hi) = o.world_bounds(); layout.plate_of(3, lo, hi) }).collect();
    assert_eq!(plate_of, vec![Some(0), Some(1), Some(2), None]);
    let path = std::env::temp_dir().join(format!("nudl-parked-{}.3mf", std::process::id()));
    let save = SavePlates { layout, plates: &plates, plate_of: &plate_of, machine_gcodes: ("", "") };
    save_project_plates(&objects, Some(&save), &path).expect("save");
    let fp = plates::read_plates(&path).expect("plate list");
    assert_eq!(fp.listed, vec![Some(0), Some(1), Some(2), None]);
    // Where Bambu Studio sees it: on no plate of its grid.
    let raw = object::load_mesh_objects(&path, None).expect("raw").0;
    let grid = BambuGrid { bed_min: [0.0, 0.0], bed_max: [256.0, 256.0], count: 3 };
    let (lo, hi) = raw[3].world_bounds();
    assert_eq!(grid.plate_at([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]), None, "Bambu prints it: {lo:?} {hi:?}");
    // Back in nudl: on no plate, where it was.
    let back = load_project(&path, &layout).expect("reload");
    let _ = std::fs::remove_file(&path);
    let on: Vec<Option<usize>> = back.objects.iter().map(|o| { let (lo, hi) = o.world_bounds(); layout.plate_of(3, lo, hi) }).collect();
    assert_eq!(on, plate_of);
    for (a, b) in objects.iter().zip(&back.objects) {
        let (alo, _) = a.world_bounds();
        let (blo, _) = b.world_bounds();
        assert!((alo[0] - blo[0]).abs() < 1e-3 && (alo[1] - blo[1]).abs() < 1e-3, "{}: {alo:?} / {blo:?}", a.name);
    }

    // A Bambu project whose plate lists leave out an object that stands
    // where nudl has a plate: it stays off nudl's plates.
    let bambu = std::env::temp_dir().join(format!("nudl-unlisted-{}.3mf", std::process::id()));
    let save = SavePlates { layout, plates: &plates, plate_of: &[Some(0), Some(1), Some(2), Some(0)], machine_gcodes: ("", "") };
    let mut moved = objects.clone();
    // At Bambu's x of nudl's plate 3, behind Bambu's grid (y > 256).
    moved[3].placement.position = [c(2)[0], 400.0];
    save_project_plates(&moved, Some(&save), &bambu).expect("save");
    // Take it off plate 1's list, as Bambu leaves an object off the plates.
    let text = {
        let mut z = zip::ZipArchive::new(std::fs::File::open(&bambu).unwrap()).unwrap();
        let mut s = String::new();
        std::io::Read::read_to_string(&mut z.by_name("Metadata/model_settings.config").unwrap(), &mut s).unwrap();
        s
    };
    let last = text.rfind("    <model_instance>").unwrap();
    let plate1_end = text.find("  </plate>").unwrap();
    let ids = plates::parse_plates(&text);
    assert_eq!(ids[0].2.len(), 2);
    let cut = text[..plate1_end].rfind("    <model_instance>").unwrap();
    let end = cut + text[cut..].find("    </model_instance>\n").unwrap() + "    </model_instance>\n".len();
    assert!(cut < last);
    let edited = format!("{}{}", &text[..cut], &text[end..]);
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    {
        let mut z = zip::ZipArchive::new(std::fs::File::open(&bambu).unwrap()).unwrap();
        for i in 0..z.len() {
            let mut f = z.by_index(i).unwrap();
            let mut d = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut d).unwrap();
            let name = f.name().to_owned();
            // Bambu's file: no nudl hint.
            if name == plates::BED_FILE {
                continue;
            }
            files.push((name, d));
        }
    }
    {
        let mut w = zip::ZipWriter::new(std::fs::File::create(&bambu).unwrap());
        for (name, d) in &files {
            w.start_file(name.as_str(), zip::write::SimpleFileOptions::default()).unwrap();
            let d = if name == "Metadata/model_settings.config" { edited.as_bytes() } else { d.as_slice() };
            std::io::Write::write_all(&mut w, d).unwrap();
        }
        w.finish().unwrap();
    }
    let back = load_project(&bambu, &layout).expect("reload Bambu's");
    let _ = std::fs::remove_file(&bambu);
    let (lo, hi) = back.objects[3].world_bounds();
    assert_eq!(layout.plate_of(3, lo, hi), None, "{lo:?} {hi:?}");
    assert_eq!(layout.plate_of(4, lo, hi), None, "a fourth plate would take it: {lo:?} {hi:?}");
}

#[test]
fn a_one_plate_project_opens_as_before() {
    use crate::plates::{PlateLayout, load_project};
    let layout = PlateLayout::new([0.0, 0.0], [256.0, 256.0]);
    let objects = vec![Object::new("a".into(), cuboid([20.0, 20.0, 10.0]), [30.0, 40.0])];
    let path = std::env::temp_dir().join(format!("nudl-one-plate-{}.3mf", std::process::id()));
    save_project(&objects, &path).expect("save");
    let p = load_project(&path, &layout).expect("load");
    let before = load_objects(&path, [128.0, 128.0]).expect("load");
    let _ = std::fs::remove_file(&path);
    assert!(!p.placed);
    assert_eq!(p.plates.len(), 1);
    assert_eq!(p.objects[0].placement, before[0].placement);
}

/// An object's variable layer height profile goes into
/// `Metadata/layer_heights_profile.txt` as Bambu writes it (`object_id=N|`,
/// `%f` numbers, keyed by the object's 1-based index) and comes back.
#[test]
fn a_saved_project_keeps_the_layer_height_profile() {
    let plain = Object::new("plain".into(), cuboid([10.0, 10.0, 10.0]), [60.0, 60.0]);
    let mut varied = Object::new("varied".into(), cuboid([10.0, 10.0, 10.0]), [160.0, 60.0]);
    varied.layer_height_profile = std::sync::Arc::new(vec![0.0, 0.2, 0.2, 0.2, 0.2, 0.123_456_7, 10.0, 0.28]);
    let path = std::env::temp_dir().join(format!("nudl-model-profile-{}.3mf", std::process::id()));
    save_project(&[plain, varied], &path).expect("save");
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let text = nudl_zip::text(&mut zip, "Metadata/layer_heights_profile.txt", nudl_zip::MAX_TEXT, &mut nudl_zip::Budget::default()).unwrap();
    assert_eq!(text, "object_id=2|0.000000;0.200000;0.200000;0.200000;0.200000;0.123457;10.000000;0.280000\n");
    let back = load_objects(&path, [128.0, 128.0]).expect("reload");
    let _ = std::fs::remove_file(&path);
    assert!(back[0].layer_height_profile.is_empty());
    assert_eq!(*back[1].layer_height_profile, vec![0.0, 0.2, 0.2, 0.2, 0.2, 0.123_457, 10.0, 0.28]);
}

/// Bambu numbers a 3MF's objects by build item (`_create_object_instance`),
/// not by `<object>` resource: with a modifier on an earlier object (its
/// parts are resources of their own) a later object's profile and layer
/// ranges are still keyed by its place on the plate, and read back onto it.
#[test]
fn profiles_and_ranges_are_keyed_by_build_item_as_bambu() {
    let mut first = Object::new("first".into(), cuboid([10.0, 10.0, 10.0]), [60.0, 60.0]);
    first.volumes = std::sync::Arc::new(vec![Volume {
        kind: VolumeKind::Modifier,
        mesh: std::sync::Arc::new(cuboid([4.0, 4.0, 4.0])),
        settings: std::sync::Arc::new(vec![("sparse_infill_density".into(), "40%".into())]),
        name: "modifier".into(),
    }]);
    let mut second = Object::new("second".into(), cuboid([10.0, 10.0, 10.0]), [160.0, 60.0]);
    second.layer_height_profile = std::sync::Arc::new(vec![0.0, 0.2, 0.2, 0.2, 0.2, 0.12, 10.0, 0.12]);
    second.layer_ranges = std::sync::Arc::new(vec![LayerRange { min_z: 2.0, max_z: 4.0, settings: vec![("layer_height".into(), "0.1".into())] }]);
    let path = std::env::temp_dir().join(format!("nudl-model-keyed-{}.3mf", std::process::id()));
    save_project(&[first, second], &path).expect("save");
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut budget = nudl_zip::Budget::default();
    let profiles = nudl_zip::text(&mut zip, "Metadata/layer_heights_profile.txt", nudl_zip::MAX_TEXT, &mut budget).unwrap();
    let ranges = nudl_zip::text(&mut zip, "Metadata/layer_config_ranges.xml", nudl_zip::MAX_TEXT, &mut budget).unwrap();
    let model = nudl_zip::text(&mut zip, "3D/3dmodel.model", nudl_zip::MAX_PART, &mut budget).unwrap();
    // More resources than objects: the modifier made the first a component object.
    assert!(model.matches("<object ").count() > 2, "{model}");
    assert!(profiles.starts_with("object_id=2|"), "{profiles}");
    assert!(ranges.contains(r#"<object id="2">"#), "{ranges}");
    let back = load_objects(&path, [128.0, 128.0]).expect("reload");
    let _ = std::fs::remove_file(&path);
    let second = back.iter().find(|o| o.name == "second").unwrap();
    let first = back.iter().find(|o| o.name == "first").unwrap();
    assert_eq!(second.layer_height_profile.len(), 8);
    assert_eq!(second.layer_ranges.len(), 1);
    assert!(first.layer_height_profile.is_empty() && first.layer_ranges.is_empty());
}
