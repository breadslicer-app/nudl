use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

use super::*;
use crate::vec3::{mul, norm, sub};

/// A closed box `size` with one corner at the origin.
fn cuboid(size: [f32; 3]) -> IndexedMesh {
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
