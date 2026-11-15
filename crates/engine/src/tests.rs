use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

use crate::{ExtrusionPath, Role, SlicedPrint, slice};
use nudl_profile::{BedType, PrintConfig};

fn a1_config() -> PrintConfig {
    let set = nudl_profile::bundled::a1_standard_pla().unwrap();
    PrintConfig::from_raw(&set.merged(), BedType::TexturedPei).unwrap()
}

/// A closed box from `lo` to `hi`, mm.
fn cuboid(lo: [f32; 3], hi: [f32; 3]) -> IndexedMesh {
    let c = |x: usize, y: usize, z: usize| {
        Vertex::new([
            if x == 0 { lo[0] } else { hi[0] },
            if y == 0 { lo[1] } else { hi[1] },
            if z == 0 { lo[2] } else { hi[2] },
        ])
    };
    let vertices = vec![
        c(0, 0, 0),
        c(1, 0, 0),
        c(1, 1, 0),
        c(0, 1, 0),
        c(0, 0, 1),
        c(1, 0, 1),
        c(1, 1, 1),
        c(0, 1, 1),
    ];
    let f = IndexedTriangle::from_raw_indices;
    IndexedMesh {
        meta: None,
        vertices,
        faces: vec![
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
        ],
    }
}

fn merge(a: IndexedMesh, b: &IndexedMesh) -> IndexedMesh {
    let mut out = a;
    let off = out.vertices.len() as u32;
    out.vertices.extend_from_slice(&b.vertices);
    for t in &b.faces {
        let [x, y, z] = t.vertices;
        out.faces.push(IndexedTriangle::from_raw_indices([
            u32::try_from(usize::from(x)).unwrap() + off,
            u32::try_from(usize::from(y)).unwrap() + off,
            u32::try_from(usize::from(z)).unwrap() + off,
        ]));
    }
    out
}

fn roles_on(print: &SlicedPrint, layer: usize) -> Vec<Role> {
    let mut r: Vec<Role> = print.layers[layer].paths.iter().map(|p| p.role).collect();
    r.sort();
    r.dedup();
    r
}

fn count(print: &SlicedPrint, layer: usize, role: Role) -> usize {
    print.layers[layer].paths.iter().filter(|p| p.role == role).count()
}

#[test]
fn cube_has_two_walls_and_the_right_shells() {
    let print = slice(&cuboid([100.0, 100.0, 0.0], [120.0, 120.0, 10.0]), &a1_config()).unwrap();
    assert_eq!(print.layers.len(), 50);
    for l in 0..50 {
        assert_eq!(count(&print, l, Role::OuterWall), 1, "layer {l}");
        // Bambu's one wall on top: the topmost layer has only the outer wall.
        let inner = usize::from(l < 49);
        assert_eq!(count(&print, l, Role::InnerWall), inner, "layer {l}");
    }
    assert_eq!(roles_on(&print, 0), vec![Role::OuterWall, Role::InnerWall, Role::BottomSurface]);
    for l in 1..3 {
        assert_eq!(roles_on(&print, l), vec![Role::OuterWall, Role::InnerWall, Role::SolidInfill], "layer {l}");
    }
    for l in 3..44 {
        assert_eq!(roles_on(&print, l), vec![Role::OuterWall, Role::InnerWall, Role::SparseInfill], "layer {l}");
    }
    // Under the bridge, Bambu gives the sparse layer a solid rim along the
    // walls to carry the bridge's ends: narrow, over sparse, so a floating
    // vertical shell.
    assert_eq!(
        roles_on(&print, 44),
        vec![Role::OuterWall, Role::InnerWall, Role::SparseInfill, Role::FloatingVerticalShell]
    );
    assert_eq!(roles_on(&print, 45), vec![Role::OuterWall, Role::InnerWall, Role::Bridge], "first solid layer over sparse is a bridge");
    for l in 46..49 {
        assert_eq!(roles_on(&print, l), vec![Role::OuterWall, Role::InnerWall, Role::SolidInfill], "layer {l}");
    }
    assert_eq!(roles_on(&print, 49), vec![Role::OuterWall, Role::TopSurface]);
    // Inner wall first, then the outer wall, then infill.
    let first = &print.layers[10].paths;
    assert_eq!(first[0].role, Role::InnerWall);
    assert_eq!(first[1].role, Role::OuterWall);
    let ((x0, y0), (x1, y1)) = print.first_layer_bounds;
    assert!(x0 > 100.0 && y0 > 100.0 && x1 < 120.0 && y1 < 120.0);
}

#[test]
fn solid_layers_cover_their_area() {
    // A solid bottom layer must put down about as much material as its area
    // times the layer height.
    let cfg = a1_config();
    let print = slice(&cuboid([100.0, 100.0, 0.0], [120.0, 120.0, 10.0]), &cfg).unwrap();
    let layer = &print.layers[1];
    let vol: f64 = layer
        .paths
        .iter()
        .map(|p| p.length_mm() * crate::mm3_per_mm(p.width, p.height))
        .sum();
    let ideal = 20.0 * 20.0 * layer.height;
    assert!((vol / ideal - 1.0).abs() < 0.06, "volume {vol:.2} vs {ideal:.2}");
}

#[test]
fn hole_gets_its_own_walls() {
    let mut mesh = sc_mesh_fixtures::cuboid_with_z_tunnel();
    for v in &mut mesh.vertices {
        v[0] = v[0] * 10.0 + 128.0;
        v[1] = v[1] * 10.0 + 128.0;
        v[2] *= 10.0;
    }
    let print = slice(&mesh, &a1_config()).unwrap();
    assert_eq!(print.layers.len(), 100);
    assert_eq!(count(&print, 50, Role::OuterWall), 2);
    assert_eq!(count(&print, 50, Role::InnerWall), 2);
}

#[test]
fn overhang_layer_is_a_bridge() {
    let pillar = cuboid([125.0, 125.0, 0.0], [131.0, 131.0, 10.0]);
    let plate = cuboid([113.0, 113.0, 9.95], [143.0, 143.0, 12.0]);
    let print = slice(&merge(pillar, &plate), &a1_config()).unwrap();
    assert!(count(&print, 50, Role::Bridge) > 0, "{:?}", roles_on(&print, 50));
    assert_eq!(count(&print, 49, Role::Bridge), 0);
}

#[test]
fn empty_mesh_is_an_error() {
    let mesh = IndexedMesh {
        meta: None,
        vertices: Vec::new(),
        faces: Vec::new(),
    };
    assert!(slice(&mesh, &a1_config()).is_err());
}

/// A T: a slab overhanging a column on both sides.
fn shelf() -> IndexedMesh {
    let column = cuboid([123.0, 123.0, 0.0], [133.0, 133.0, 10.0]);
    let slab = cuboid([108.0, 123.0, 10.0], [148.0, 133.0, 12.0]);
    merge(column, &slab)
}

#[test]
fn supports_only_when_asked_and_under_the_overhang() {
    let mut cfg = a1_config();
    let off = slice(&shelf(), &cfg).unwrap();
    assert!(off.layers.iter().all(|l| l.paths.iter().all(|p| !p.role.is_support())));
    cfg.support.enable = true;
    let on = slice(&shelf(), &cfg).unwrap();
    let support: Vec<&ExtrusionPath> = on.layers.iter().flat_map(|l| l.paths.iter()).filter(|p| p.role.is_support()).collect();
    assert!(!support.is_empty());
    assert!(support.iter().any(|p| p.role == Role::SupportInterface), "a roof under the slab");
    // Support never prints inside the column's footprint (it keeps its XY gap).
    for p in &support {
        for pt in &p.points {
            let (x, y) = (nudl_geom::unscaled(pt.x), nudl_geom::unscaled(pt.y));
            assert!(!(123.2..132.8).contains(&x) || !(123.2..132.8).contains(&y), "support at {x},{y}");
        }
    }
    // Supports go first on their layers, and the first layer has a dense pad.
    assert!(on.layers[0].paths[0].role.is_support());
}

#[test]
fn adaptive_layers_thicken_on_vertical_walls_in_steps() {
    let mut cfg = a1_config();
    cfg.adaptive_layer_height = true;
    let print = slice(&cuboid([100.0, 100.0, 0.0], [120.0, 120.0, 10.0]), &cfg).unwrap();
    let hs: Vec<f64> = print.layers.iter().map(|l| l.height).collect();
    assert!((hs[0] - cfg.first_layer_height).abs() < 1e-9);
    for w in hs.windows(2) {
        assert!((w[1] - w[0]).abs() <= 0.04 + 1e-9, "{w:?}");
    }
    // Vertical walls only: up to the machine's maximum.
    assert!(hs.iter().skip(3).take(10).all(|&h| (h - cfg.max_layer_height).abs() < 1e-6), "{hs:?}");
    assert!(print.layers.len() < 50);
}

/// The A1 profile with `key=value` overrides, as `--set` gives them.
fn config_with(sets: &[(&str, &str)]) -> PrintConfig {
    let mut raw = nudl_profile::bundled::a1_standard_pla().unwrap().merged();
    for (k, v) in sets {
        raw.set_text(k, v);
    }
    PrintConfig::from_raw(&raw, BedType::TexturedPei).unwrap()
}

/// The walls of `layer` in print order, as their depth (0 = outer wall),
/// ranked by how wide each wall's bounding box is.
fn wall_depths(print: &SlicedPrint, layer: usize) -> Vec<usize> {
    let walls: Vec<&ExtrusionPath> = print.layers[layer]
        .paths
        .iter()
        .filter(|p| matches!(p.role, Role::OuterWall | Role::InnerWall))
        .collect();
    let extent = |p: &ExtrusionPath| {
        let (lo, hi) = nudl_geom::bounds_of(std::slice::from_ref(&p.points));
        hi.x - lo.x
    };
    let mut sizes: Vec<i64> = walls.iter().map(|p| extent(p)).collect();
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    sizes.dedup_by(|a, b| (*a - *b).abs() < 50_000);
    walls
        .iter()
        .map(|p| sizes.iter().position(|&s| (s - extent(p)).abs() < 50_000).unwrap())
        .collect()
}

/// `wall_sequence` on a 3-wall cube, classic and Arachne, as Bambu's
/// `process_classic` / `process_arachne` order them.
#[test]
fn wall_sequence_orders_the_walls() {
    let cube = cuboid([100.0, 100.0, 0.0], [120.0, 120.0, 10.0]);
    // (generator, wall_sequence, first layer, a middle layer)
    let cases: [(&str, &str, [usize; 3], [usize; 3]); 6] = [
        ("classic", "inner wall/outer wall", [2, 1, 0], [2, 1, 0]),
        ("classic", "outer wall/inner wall", [0, 1, 2], [0, 1, 2]),
        ("classic", "inner-outer-inner wall", [2, 0, 1], [2, 0, 1]),
        ("arachne", "inner wall/outer wall", [2, 1, 0], [2, 1, 0]),
        ("arachne", "outer wall/inner wall", [0, 1, 2], [0, 1, 2]),
        // Arachne goes inner-first on the first layer, where the reorder
        // then finds no inner wall after the outer one.
        ("arachne", "inner-outer-inner wall", [2, 1, 0], [2, 0, 1]),
    ];
    for (generator, sequence, first, middle) in cases {
        let cfg = config_with(&[
            ("wall_loops", "3"),
            ("wall_generator", generator),
            ("wall_sequence", sequence),
            ("brim_type", "no_brim"),
        ]);
        let print = slice(&cube, &cfg).unwrap();
        assert_eq!(wall_depths(&print, 0), first, "{generator} {sequence}, first layer");
        assert_eq!(wall_depths(&print, 25), middle, "{generator} {sequence}, layer 25");
    }
}

/// The legacy `wall_infill_order` still sets the order, and classic walls go
/// outer first on the first layer under an outer-only brim (Bambu's rule).
#[test]
fn legacy_wall_order_and_outer_only_brim() {
    let cube = cuboid([100.0, 100.0, 0.0], [120.0, 120.0, 10.0]);
    let mut raw = nudl_profile::bundled::a1_standard_pla().unwrap().merged();
    raw.set_text("wall_infill_order", "outer wall/inner wall/infill");
    let cfg = PrintConfig::from_raw(&raw, BedType::TexturedPei).unwrap();
    let print = slice(&cube, &cfg).unwrap();
    assert_eq!(wall_depths(&print, 25), [0, 1]);

    let brim = config_with(&[("brim_type", "outer_only"), ("brim_width", "5")]);
    let print = slice(&cube, &brim).unwrap();
    assert_eq!(wall_depths(&print, 0), [0, 1]);
    assert_eq!(wall_depths(&print, 25), [1, 0]);
}
