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

/// Support extruded over nothing: per layer above the first, how many mm of
/// support have, within 2 mm of their 1 mm cell, no support or part on the
/// layer below and no part two layers below (the support's bottom Z gap).
fn floating_support(print: &SlicedPrint) -> Vec<(usize, f64)> {
    use std::collections::HashSet;
    type Cell = (i64, i64);
    // Points every 0.5 mm along a path, each with the length it stands for.
    let samples = |p: &ExtrusionPath| -> Vec<(Cell, f64)> {
        let mut pts: Vec<(f64, f64)> = p.points.iter().map(|q| (nudl_geom::unscaled(q.x), nudl_geom::unscaled(q.y))).collect();
        if p.closed {
            pts.extend(pts.first().copied());
        }
        let mut out = Vec::new();
        for w in pts.windows(2) {
            let len = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
            let n = (len / 0.5).ceil().max(1.0) as usize;
            for k in 0..n {
                let t = k as f64 / n as f64;
                let (x, y) = (w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t);
                out.push(((x.floor() as i64, y.floor() as i64), len / n as f64));
            }
        }
        out
    };
    let mut support: Vec<HashSet<Cell>> = Vec::new();
    let mut part: Vec<HashSet<Cell>> = Vec::new();
    for layer in &print.layers {
        let (mut s, mut p) = (HashSet::new(), HashSet::new());
        for path in &layer.paths {
            let set = if path.role.is_support() { &mut s } else { &mut p };
            set.extend(samples(path).into_iter().map(|(c, _)| c));
        }
        support.push(s);
        part.push(p);
    }
    let near = |set: &HashSet<Cell>, c: Cell| (-2..=2).any(|dx| (-2..=2).any(|dy| set.contains(&(c.0 + dx, c.1 + dy))));
    let mut out = Vec::new();
    for (l, layer) in print.layers.iter().enumerate().skip(1) {
        let mut mm = 0.0;
        for path in layer.paths.iter().filter(|p| p.role.is_support()) {
            for (c, len) in samples(path) {
                if !(near(&support[l - 1], c) || near(&part[l - 1], c) || (l >= 2 && near(&part[l - 2], c))) {
                    mm += len;
                }
            }
        }
        if mm > 0.0 {
            out.push((l, mm));
        }
    }
    out
}

/// A slab 8 mm over the floor of a C-shaped part: the organic tree's tips
/// under it that go down to the floor (not to the bed) must reach it. They
/// used to stop at the tip, so the dense layers under the roof spanned
/// a band with nothing under it (Z 19.2 on the #60 `inter` plates).
#[test]
fn support_never_starts_in_mid_air() {
    let floor = cuboid([100.0, 120.0, 0.0], [130.0, 140.0, 2.0]);
    let column = cuboid([100.0, 120.0, 2.0], [105.0, 140.0, 10.0]);
    let slab = cuboid([100.0, 120.0, 10.0], [130.0, 140.0, 12.0]);
    let cavity = merge(merge(floor, &column), &slab);
    for kind in ["tree(auto)", "normal(auto)"] {
        let print = slice(&cavity, &config_with(&[("enable_support", "1"), ("support_type", kind)])).unwrap();
        // Support on the floor of the cavity, under the slab.
        let on_floor = print.layers[12].paths.iter().filter(|p| p.role.is_support()).any(|p| {
            let (lo, hi) = nudl_geom::bounds_of(std::slice::from_ref(&p.points));
            let (lo, hi) = ((nudl_geom::unscaled(lo.x), nudl_geom::unscaled(lo.y)), (nudl_geom::unscaled(hi.x), nudl_geom::unscaled(hi.y)));
            lo.0 < 125.0 && hi.0 > 110.0 && lo.1 < 135.0 && hi.1 > 125.0
        });
        assert!(on_floor, "{kind}: no support on the cavity's floor");
        let floating = floating_support(&print);
        assert!(floating.is_empty(), "{kind}: support over nothing (layer, mm): {floating:?}");
    }
}

/// The tree's branches that land on the cavity's floor (top at Z 2.0) keep
/// Bambu's bottom Z gap: nothing on layer 2.2 over the floor, the first
/// support at 2.4 (a floor interface printed on the part at 2.2 fused to it).
#[test]
fn tree_support_keeps_the_bottom_gap_on_the_part() {
    let floor = cuboid([100.0, 120.0, 0.0], [130.0, 140.0, 2.0]);
    let column = cuboid([100.0, 120.0, 2.0], [105.0, 140.0, 10.0]);
    let slab = cuboid([100.0, 120.0, 10.0], [130.0, 140.0, 12.0]);
    let print = slice(&merge(merge(floor, &column), &slab), &config_with(&[("enable_support", "1")])).unwrap();
    let over_floor = |layer: usize| -> f64 {
        let mut mm = 0.0;
        for p in print.layers[layer].paths.iter().filter(|p| p.role.is_support()) {
            for w in p.points.windows(2) {
                let (a, b) = ((nudl_geom::unscaled(w[0].x), nudl_geom::unscaled(w[0].y)), (nudl_geom::unscaled(w[1].x), nudl_geom::unscaled(w[1].y)));
                let n = ((b.0 - a.0).hypot(b.1 - a.1) / 0.1).ceil().max(1.0) as usize;
                for k in 0..n {
                    let t = (k as f64 + 0.5) / n as f64;
                    let (x, y) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                    if (106.0..129.0).contains(&x) && (121.0..139.0).contains(&y) {
                        mm += (b.0 - a.0).hypot(b.1 - a.1) / n as f64;
                    }
                }
            }
        }
        mm
    };
    assert!((print.layers[9].print_z - 2.0).abs() < 1e-6);
    assert!(over_floor(10) < 1e-9, "{} mm of support on the floor at Z 2.2", over_floor(10));
    assert!(over_floor(11) > 10.0, "no branch stands on the floor at Z 2.4");
}

/// Boxes `(x0, y0, z0, x1, y1, z1)`, mm, centred on the bed (as `nudl
/// slice` places a model).
fn boxes(specs: &[[f32; 6]]) -> IndexedMesh {
    let (x1, y1) = specs.iter().fold((0f32, 0f32), |(x, y), b| (x.max(b[3]), y.max(b[4])));
    let (dx, dy) = (128.0 - x1 / 2.0, 128.0 - y1 / 2.0);
    let mut it = specs.iter().map(|b| cuboid([b[0] + dx, b[1] + dy, b[2]], [b[3] + dx, b[4] + dy, b[5]]));
    let first = it.next().unwrap();
    it.fold(first, |m, b| merge(m, &b))
}

/// The review's roofs over a part's top with a hole under them: a slab
/// over a ring with a 6 mm hole 30 mm deep, over a ring with a 16 mm hole,
/// and over a low ring around a column. Branches beside the hole were
/// taken as reaching the bed, went down it, could not fit as they widened
/// and died up to their tips, leaving 7 to 12 mm of roof over nothing.
/// Bambu's hole-free ("safe") avoidance keeps them on the ring's top.
#[test]
fn roofs_over_a_holed_top_stand_on_branches() {
    let ring = |x1: f32, h0: f32, h1: f32, z1: f32| {
        [[0.0, 0.0, 0.0, x1, h0, z1], [0.0, h1, 0.0, x1, x1, z1], [0.0, h0, 0.0, h0, h1, z1], [h1, h0, 0.0, x1, h1, z1]]
    };
    let mut deephole = ring(40.0, 17.0, 23.0, 30.0).to_vec();
    deephole.extend([[0.0, 0.0, 30.0, 6.0, 6.0, 40.0], [34.0, 34.0, 30.0, 40.0, 40.0, 40.0], [0.0, 0.0, 40.0, 40.0, 40.0, 42.0]]);
    let mut holebridge = ring(40.0, 12.0, 28.0, 10.0).to_vec();
    holebridge.extend([
        [0.0, 0.0, 10.0, 6.0, 6.0, 25.0],
        [34.0, 34.0, 10.0, 40.0, 40.0, 25.0],
        [0.0, 34.0, 10.0, 6.0, 40.0, 25.0],
        [34.0, 0.0, 10.0, 40.0, 6.0, 25.0],
        [0.0, 0.0, 25.0, 40.0, 40.0, 27.0],
    ]);
    let mut ringslab = ring(50.0, 10.0, 40.0, 8.0).to_vec();
    ringslab.extend([[20.0, 20.0, 0.0, 30.0, 30.0, 30.0], [0.0, 0.0, 30.0, 50.0, 50.0, 32.0]]);
    let cfg = config_with(&[("enable_support", "1")]);
    for (name, model) in [("deephole", deephole), ("holebridge", holebridge), ("ringslab", ringslab)] {
        let print = slice(&boxes(&model), &cfg).unwrap();
        // `nudl check`'s limit: more than 5 mm of support over nothing on a layer.
        let floating: Vec<(usize, f64)> = floating_support(&print).into_iter().filter(|&(_, mm)| mm > 5.0).collect();
        assert!(floating.is_empty(), "{name}: support over nothing (layer, mm): {floating:?}");
    }
}

/// The review's Benchy at 0.10 mm layers: the tips under the cabin roof's
/// lip at Z 33.8 joined a branch that went for the bed down a channel the
/// avoidance closed (its to-bed area 0.004, 0.003, ... 0 mm^2) and was
/// deleted at Z 13, leaving its roof over nothing. With
/// `increase_areas_one_layer`'s moves as Bambu's (`safe_offset_inc` against
/// the wall restriction, no extra simplify) it stands on branches. Needs
/// `.local/models/3DBenchy.stl` (skipped without it).
#[test]
fn benchy_at_a_tenth_of_a_millimetre_has_no_roof_over_nothing() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/models/3DBenchy.stl");
    if !path.exists() {
        eprintln!("skipped: {} missing", path.display());
        return;
    }
    let loaded = sc_mesh_formats::load_mesh_from_path(&path, None, None).unwrap();
    let mut mesh = loaded.graph.merge_meshes().unwrap().unwrap();
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for v in &mesh.vertices {
        for a in 0..3 {
            lo[a] = lo[a].min(v[a]);
            hi[a] = hi[a].max(v[a]);
        }
    }
    let shift = [128.0 - (lo[0] + hi[0]) / 2.0, 128.0 - (lo[1] + hi[1]) / 2.0, -lo[2]];
    for v in &mut mesh.vertices {
        for (a, d) in shift.iter().enumerate() {
            v[a] += d;
        }
    }
    let print = slice(&mesh, &config_with(&[("enable_support", "1"), ("layer_height", "0.10")])).unwrap();
    // `nudl check`'s limit: more than 5 mm of support over nothing on a layer.
    let floating: Vec<(usize, f64)> = floating_support(&print).into_iter().filter(|&(_, mm)| mm > 5.0).collect();
    assert!(floating.is_empty(), "support over nothing (layer, mm): {floating:?}");
}

#[test]
fn adaptive_layers_thicken_on_vertical_walls_in_steps() {
    let mut cfg = a1_config();
    cfg.adaptive_layer_height = true;
    cfg.adaptive_layers = true;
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

/// Direction of the segments of `paths` longer than `min_mm`, degrees in
/// 0..180, with their lengths.
fn long_dirs(paths: &[&ExtrusionPath], min_mm: f64) -> Vec<f64> {
    let mut out = Vec::new();
    for p in paths {
        for w in p.points.windows(2) {
            let (dx, dy) = ((w[1].x - w[0].x) as f64, (w[1].y - w[0].y) as f64);
            if dx.hypot(dy) / nudl_geom::SCALE >= min_mm {
                out.push(dy.atan2(dx).to_degrees().rem_euclid(180.0));
            }
        }
    }
    out
}

fn angle_gap(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(180.0);
    d.min(180.0 - d)
}

#[test]
fn zonal_prepares_the_roof_with_crossed_lines() {
    use crate::fill::zonal::{T1_SPEED, T2_SPEED};
    let print = slice(&cuboid([100.0, 100.0, 0.0], [130.0, 130.0, 6.0]), &config_with(&[("sparse_infill_pattern", "zonal")])).unwrap();
    let sparse = |i: usize| -> Vec<&ExtrusionPath> { print.layers[i].paths.iter().filter(|p| p.role == Role::SparseInfill).collect() };
    // The roof's first layer: the internal bridge over the sparse infill.
    let roof = (5..print.layers.len()).find(|&i| count(&print, i, Role::Bridge) > 0).expect("an internal bridge");
    let bridge: Vec<&ExtrusionPath> = print.layers[roof].paths.iter().filter(|p| p.role == Role::Bridge).collect();
    let b = long_dirs(&bridge, 10.0);
    assert!(!b.is_empty());

    // T-1: only lines across the bridge, at their own speed.
    let t1 = sparse(roof - 1);
    assert!(!t1.is_empty() && t1.iter().all(|p| p.speed_cap == T1_SPEED));
    let d1 = long_dirs(&t1, 5.0);
    assert!(d1.len() >= 10, "{d1:?}");
    assert!(d1.iter().all(|&d| (angle_gap(d, b[0]) - 90.0).abs() < 1.0), "T-1 {d1:?} bridge {b:?}");
    // One line every 2 mm across the infill's 40 mm diagonal (the lines
    // run at 45°), short corner lines left out.
    assert!((15..=20).contains(&d1.len()), "{} lines", d1.len());
    assert!(print.layers[roof - 1].speed_caps.contains(&T1_SPEED));

    // T-2: the core plus slower lines along the bridge.
    let t2 = sparse(roof - 2);
    let extra: Vec<&ExtrusionPath> = t2.iter().copied().filter(|p| p.speed_cap == T2_SPEED).collect();
    let core: Vec<&ExtrusionPath> = t2.iter().copied().filter(|p| p.speed_cap == 0.0).collect();
    assert!(!extra.is_empty() && !core.is_empty());
    // (Links along the walls between them are 4·√2 mm.)
    let d2 = long_dirs(&extra, 8.0);
    assert!(!d2.is_empty() && d2.iter().all(|&d| angle_gap(d, b[0]) < 1.0), "T-2 {d2:?} bridge {b:?}");

    // The core: the same 3 families on every layer, chained into at most 2
    // pieces, at the normal speed.
    let mid = roof - 6;
    let core = sparse(mid);
    assert!(core.len() <= 2, "{} pieces", core.len());
    assert!(print.layers[mid].speed_caps.is_empty());
    let mut fams: Vec<i64> = long_dirs(&core, 5.0).iter().map(|d| d.round() as i64).collect();
    fams.sort_unstable();
    fams.dedup();
    assert_eq!(fams.len(), 3, "{fams:?}");
    let segments = |paths: &[&ExtrusionPath]| {
        let mut v: Vec<((i64, i64), (i64, i64))> = paths
            .iter()
            .flat_map(|p| p.points.windows(2).map(|w| ((w[0].x, w[0].y), (w[1].x, w[1].y))))
            .map(|(a, b)| if a < b { (a, b) } else { (b, a) })
            .collect();
        v.sort_unstable();
        v
    };
    assert_eq!(segments(&core), segments(&sparse(mid - 1)), "the same trace on every layer");
}

/// The shelf's left underside (z = 10, x 108..123), facing down, painted.
fn left_underside() -> Vec<[[f32; 3]; 3]> {
    vec![
        [[108.0, 123.0, 10.0], [108.0, 133.0, 10.0], [123.0, 133.0, 10.0]],
        [[108.0, 123.0, 10.0], [123.0, 133.0, 10.0], [123.0, 123.0, 10.0]],
    ]
}

/// The X range of every support point.
fn support_x(print: &SlicedPrint) -> Option<(f64, f64)> {
    let xs: Vec<f64> = print
        .layers
        .iter()
        .flat_map(|l| l.paths.iter())
        .filter(|p| p.role.is_support())
        .flat_map(|p| p.points.iter().map(|pt| nudl_geom::unscaled(pt.x)))
        .collect();
    (!xs.is_empty()).then(|| (xs.iter().copied().fold(f64::MAX, f64::min), xs.iter().copied().fold(f64::MIN, f64::max)))
}

fn sliced_painted(sets: &[(&str, &str)], paint: &crate::SupportFacets) -> SlicedPrint {
    crate::slice_plate_painted(&shelf(), &[], paint, &config_with(sets)).unwrap()
}

#[test]
fn painted_supports_follow_bambus_rules() {
    let enforce = crate::SupportFacets { enforcers: left_underside(), blockers: Vec::new(), fuzzy: Vec::new() };
    let block = crate::SupportFacets { enforcers: Vec::new(), blockers: left_underside(), fuzzy: Vec::new() };
    // Manual supports: nothing unpainted, only the enforced side painted.
    for kind in ["tree(manual)", "normal(manual)"] {
        let sets = [("enable_support", "1"), ("support_type", kind)];
        assert!(support_x(&sliced_painted(&sets, &crate::SupportFacets::default())).is_none(), "{kind}");
        let (lo, hi) = support_x(&sliced_painted(&sets, &enforce)).expect(kind);
        assert!(lo < 115.0 && hi < 126.0, "{kind}: support from {lo} to {hi}");
    }
    // A blocker takes the left side out of automatic supports.
    let auto = [("enable_support", "1"), ("support_type", "tree(auto)")];
    let (lo, hi) = support_x(&sliced_painted(&auto, &crate::SupportFacets::default())).unwrap();
    assert!(lo < 115.0 && hi > 140.0);
    let (lo, _) = support_x(&sliced_painted(&auto, &block)).unwrap();
    assert!(lo > 130.0, "blocked side still supported from {lo}");
    // Enforcers do nothing with supports off, and the caller is told.
    let off = config_with(&[("enable_support", "0"), ("support_type", "tree(manual)")]);
    assert!(support_x(&crate::slice_plate_painted(&shelf(), &[], &enforce, &off).unwrap()).is_none());
    assert_eq!(crate::support_paint_note(&off, &enforce), Some(crate::SupportPaintNote::SupportsOff));
    assert_eq!(crate::support_paint_note(&off, &block), None);
}

#[test]
fn support_style_resolves_as_bambus() {
    use crate::support::{Generator, TreeStyle, generator};
    let g = |sets: &[(&str, &str)]| generator(&config_with(sets));
    assert_eq!(g(&[]), Generator::Organic);
    assert_eq!(g(&[("support_style", "tree_hybrid")]), Generator::Tree(TreeStyle::Hybrid));
    assert_eq!(g(&[("support_style", "tree_slim")]), Generator::Tree(TreeStyle::Slim));
    assert_eq!(g(&[("support_style", "tree_strong")]), Generator::Tree(TreeStyle::Strong));
    assert_eq!(g(&[("support_style", "tree_organic"), ("adaptive_layer_height", "1")]), Generator::Organic);
    // Variable layer heights or a soluble interface turn the default tree hybrid.
    assert_eq!(g(&[("adaptive_layer_height", "1")]), Generator::Tree(TreeStyle::Hybrid));
    assert_eq!(g(&[("support_top_z_distance", "0")]), Generator::Tree(TreeStyle::Hybrid));
    // Normal styles with a tree, and tree styles with normal supports, fall back.
    assert_eq!(g(&[("support_style", "grid")]), Generator::Organic);
    assert_eq!(g(&[("support_type", "normal(auto)"), ("support_style", "tree_hybrid")]), Generator::Normal);
}

#[test]
fn bambus_own_trees_print_on_their_own_layers() {
    for style in ["tree_slim", "tree_strong", "tree_hybrid"] {
        let cfg = config_with(&[("enable_support", "1"), ("support_style", style)]);
        let print = slice(&shelf(), &cfg).unwrap();
        let support: Vec<&ExtrusionPath> = print.layers.iter().flat_map(|l| l.paths.iter()).filter(|p| p.role.is_support()).collect();
        assert!(support.iter().any(|p| p.role == Role::SupportInterface), "{style}: a roof under the slab");
        assert!(support.iter().any(|p| p.role == Role::SupportTransition), "{style}: a first roof layer");
        // Between the bed and the roof the support has layers of its own, up
        // to the nozzle's maximum layer height, with nothing else on them.
        let own: Vec<&crate::LayerToolpaths> = print.layers.iter().filter(|l| l.paths.iter().all(|p| p.role.is_support())).collect();
        assert!(own.len() > 10, "{style}: {} support-only layers", own.len());
        assert!(own.iter().all(|l| l.height <= cfg.max_layer_height + 1e-6));
        assert!(own.iter().any(|l| (l.height - cfg.layer_height).abs() > 0.01));
        for w in print.layers.windows(2) {
            assert!(w[1].print_z > w[0].print_z, "{style}: layers out of order");
        }
        // Never inside the column (its XY gap kept).
        for p in &support {
            for pt in &p.points {
                let (x, y) = (nudl_geom::unscaled(pt.x), nudl_geom::unscaled(pt.y));
                assert!(!(123.2..132.8).contains(&x) || !(123.2..132.8).contains(&y), "{style}: support at {x},{y}");
            }
        }
        assert!(print.layers[0].paths[0].role.is_support());
    }
}

#[test]
fn hybrid_trees_follow_the_paint() {
    let enforce = crate::SupportFacets { enforcers: left_underside(), blockers: Vec::new(), fuzzy: Vec::new() };
    let block = crate::SupportFacets { enforcers: Vec::new(), blockers: left_underside(), fuzzy: Vec::new() };
    let manual = [("enable_support", "1"), ("support_type", "tree(manual)"), ("support_style", "tree_hybrid")];
    assert!(support_x(&sliced_painted(&manual, &crate::SupportFacets::default())).is_none());
    // Above the first layer (whose pad Bambu widens by up to 10 mm).
    let above = |mut p: SlicedPrint| {
        p.layers.remove(0);
        support_x(&p)
    };
    let (lo, hi) = above(sliced_painted(&manual, &enforce)).unwrap();
    // The area grows a little towards the bed (Bambu's bottom expansion).
    assert!(lo < 115.0 && hi < 128.0, "support from {lo} to {hi}");
    let auto = [("enable_support", "1"), ("support_style", "tree_hybrid")];
    let (lo, _) = above(sliced_painted(&auto, &block)).unwrap();
    assert!(lo > 130.0, "blocked side still supported from {lo}");
}

fn volumes_on(modifiers: Vec<crate::Modifier>) -> crate::Volumes {
    crate::Volumes {
        base: Some((nudl_profile::bundled::a1_standard_pla().unwrap().merged(), BedType::TexturedPei)),
        modifiers,
        ..crate::Volumes::default()
    }
}

fn modifier(lo: [f32; 3], hi: [f32; 3], sets: &[(&str, &str)]) -> crate::Modifier {
    crate::Modifier {
        shape: crate::VolumeShape::Mesh(cuboid(lo, hi)),
        settings: sets.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
    }
}

fn sparse_mm(print: &SlicedPrint, layer: usize) -> f64 {
    print.layers[layer].paths.iter().filter(|p| p.role == Role::SparseInfill).map(ExtrusionPath::length_mm).sum()
}

/// Bambu's modifiers: a region with its own settings where the modifier
/// overlaps the part; the modifier itself never prints.
#[test]
fn modifiers_change_their_region_only() {
    let cfg = a1_config();
    let cube = cuboid([100.0, 100.0, 0.0], [130.0, 130.0, 20.0]);
    let plain = slice(&cube, &cfg).unwrap();
    // Wider than the part in X and taller: only its overlap counts.
    let dense = volumes_on(vec![modifier([110.0, 90.0, 4.0], [140.0, 140.0, 16.0], &[("sparse_infill_density", "60%")])]);
    let print = crate::slice_plate_volumes(&cube, &[], &crate::SupportFacets::default(), &dense, &cfg).unwrap();
    assert_eq!(print.layers.len(), plain.layers.len());
    assert!(print.bounds.1.0 < 130.5, "the modifier printed: {:?}", print.bounds);
    assert!(sparse_mm(&print, 50) > 2.0 * sparse_mm(&plain, 50), "{} vs {}", sparse_mm(&print, 50), sparse_mm(&plain, 50));
    assert!((sparse_mm(&print, 90) - sparse_mm(&plain, 90)).abs() < 1.0);
    // Walls: its region gets 4 walls (3 inner) of its own, also along its
    // edge.
    let walls = volumes_on(vec![modifier([110.0, 90.0, 4.0], [140.0, 140.0, 16.0], &[("wall_loops", "4"), ("outer_wall_speed", "60,nil")])]);
    let print = crate::slice_plate_volumes(&cube, &[], &crate::SupportFacets::default(), &walls, &cfg).unwrap();
    let inner = |p: &SlicedPrint, l: usize| count(p, l, Role::InnerWall);
    assert!(inner(&print, 50) >= inner(&plain, 50) + 3, "{} vs {}", inner(&print, 50), inner(&plain, 50));
    assert_eq!(inner(&print, 90), inner(&plain, 90));
    // Its outer walls are capped to its speed.
    let l = &print.layers[50];
    let capped = l.paths.iter().zip(&l.speed_caps).filter(|(p, c)| p.role == Role::OuterWall && **c == 60.0).count();
    assert!(capped >= 1, "no outer wall at 60 mm/s");
    // A modifier that changes nothing makes no region.
    let same = volumes_on(vec![modifier([110.0, 90.0, 4.0], [140.0, 140.0, 16.0], &[("wall_loops", "2"), ("enable_support", "1")])]);
    let print = crate::slice_plate_volumes(&cube, &[], &crate::SupportFacets::default(), &same, &cfg).unwrap();
    assert_eq!(print.layers, plain.layers);
}

/// Negative volumes are cut out; support volumes join the painted supports.
#[test]
fn negative_and_support_volumes() {
    let cfg = a1_config();
    let cube = cuboid([100.0, 100.0, 0.0], [130.0, 130.0, 10.0]);
    let hole = crate::Volumes {
        negatives: vec![cuboid([110.0, 110.0, -1.0], [120.0, 120.0, 11.0])],
        ..crate::Volumes::default()
    };
    let print = crate::slice_plate_volumes(&cube, &[], &crate::SupportFacets::default(), &hole, &cfg).unwrap();
    // The hole has walls of its own: 2 more loops.
    assert_eq!(count(&print, 20, Role::OuterWall), 2);
    let enforcer = cuboid([108.0, 123.0, 5.0], [123.0, 133.0, 10.5]);
    let manual = config_with(&[("enable_support", "1"), ("support_type", "tree(manual)")]);
    let none = crate::slice_plate_volumes(&shelf(), &[], &crate::SupportFacets::default(), &crate::Volumes::default(), &manual).unwrap();
    assert!(support_x(&none).is_none());
    let enforced = crate::Volumes {
        enforcers: vec![enforcer.clone()],
        ..crate::Volumes::default()
    };
    let print = crate::slice_plate_volumes(&shelf(), &[], &crate::SupportFacets::default(), &enforced, &manual).unwrap();
    let (lo, hi) = support_x(&print).expect("supports under the enforcer");
    assert!(lo < 115.0 && hi < 126.0, "support from {lo} to {hi}");
    let auto = config_with(&[("enable_support", "1"), ("support_type", "tree(auto)")]);
    let blocked = crate::Volumes {
        blockers: vec![enforcer],
        ..crate::Volumes::default()
    };
    let (lo, _) = support_x(&crate::slice_plate_volumes(&shelf(), &[], &crate::SupportFacets::default(), &blocked, &auto).unwrap()).unwrap();
    assert!(lo > 130.0, "blocked side still supported from {lo}");
    let off = config_with(&[("enable_support", "0")]);
    assert_eq!(crate::support_volume_note(&off, &enforced), Some(crate::SupportPaintNote::SupportsOff));
}

#[test]
fn layer_ranges_change_the_layers_as_bambus() {
    // Bambu 02.07 (obj-ranges oracle): a 24 mm block whose 6..14 mm print at
    // 0.08 mm has 180 layers (0.2 first, 0.2 to 6, 0.08 to 14, 0.2 to 24).
    let cfg = a1_config();
    let ranges = [crate::LayerHeightRange { min_z: 6.0, max_z: 14.0, height: 0.08 }];
    let specs = crate::layers::plan_ranges(24.0, &cfg, &ranges);
    assert_eq!(specs.len(), 180);
    assert!((specs.last().unwrap().top - 24.0).abs() < 1e-6);
    assert!(specs.iter().filter(|s| (s.height() - 0.08).abs() < 1e-6).count() == 100);
    // A range at the plate's own height changes nothing.
    let same = [crate::LayerHeightRange { min_z: 6.0, max_z: 14.0, height: cfg.layer_height }];
    let plain = crate::layers::plan(24.0, &cfg);
    let ranged = crate::layers::plan_ranges(24.0, &cfg, &same);
    assert_eq!(plain.len(), ranged.len());
    for (a, b) in plain.iter().zip(&ranged) {
        assert!((a.top - b.top).abs() < 1e-9 && (a.slice_z - b.slice_z).abs() < 1e-9);
    }
    // Bambu's `check_object_layers_fixed`: only the first is variable.
    assert!(!crate::layers::ranges_keep_layers_fixed(24.0, &cfg, &ranges));
    assert!(crate::layers::ranges_keep_layers_fixed(24.0, &cfg, &same));
    assert!(crate::layers::ranges_keep_layers_fixed(24.0, &cfg, &[]));
}

/// An object whose layer ranges change its heights has variable layer
/// heights for Bambu: its default tree is the hybrid one (a first roof layer
/// of its own), never the organic tree, which works with one height.
#[test]
fn layer_ranges_turn_the_default_tree_hybrid() {
    let cfg = config_with(&[("enable_support", "1")]);
    let none = crate::SupportFacets::default();
    let vols = crate::Volumes::default();
    let mesh = shelf();
    let with = |ranges: &[crate::LayerHeightRange]| {
        let group = crate::ObjectGroup { mesh: &mesh, objects: &[], paint: &none, volumes: &vols, cfg: &cfg, layer_ranges: ranges, layer_profile: &[] };
        let print = crate::slice_groups(&[group], &cfg, crate::Cancel::NEVER).unwrap();
        print.layers.iter().flat_map(|l| l.paths.iter()).any(|p| p.role == Role::SupportTransition)
    };
    assert!(with(&[crate::LayerHeightRange { min_z: 5.0, max_z: 9.0, height: 0.08 }]));
    assert!(!with(&[crate::LayerHeightRange { min_z: 5.0, max_z: 9.0, height: cfg.layer_height }]));
}

#[test]
fn groups_at_their_own_layer_heights_print_by_z() {
    // Two cubes, one at 0.1 mm and one at 0.2 mm: each keeps its own
    // layers; where their tops meet they share a layer (Bambu's
    // `collect_layers_to_print`).
    let fine_cfg = config_with(&[("layer_height", "0.1")]);
    let plate_cfg = a1_config();
    let a = cuboid([100.0, 100.0, 0.0], [110.0, 110.0, 4.0]);
    let b = cuboid([140.0, 100.0, 0.0], [150.0, 110.0, 4.0]);
    let none = crate::SupportFacets::default();
    let vols = crate::Volumes::default();
    let group = |mesh, cfg| crate::ObjectGroup { mesh, objects: &[], paint: &none, volumes: &vols, cfg, layer_ranges: &[], layer_profile: &[] };
    let print = crate::slice_groups(&[group(&a, &fine_cfg), group(&b, &plate_cfg)], &plate_cfg, crate::Cancel::NEVER).unwrap();
    // 0.2, then 0.3..4.0 every 0.1 mm: 39 layers; the coarse cube's tops are among them.
    assert_eq!(print.layers.len(), 39);
    assert!(print.layers.windows(2).all(|w| w[0].print_z < w[1].print_z));
    let on_b = |l: &crate::LayerToolpaths| l.paths.iter().any(|p| p.role != Role::Skirt && p.points.iter().any(|q| q.x > 130_000_000));
    let coarse: Vec<&crate::LayerToolpaths> = print.layers.iter().filter(|l| on_b(l)).collect();
    assert_eq!(coarse.len(), 20);
    // Its paths keep their own height: 0.2 mm above the first layer.
    let h: Vec<f64> = coarse[1].paths.iter().filter(|p| p.points[0].x > 130_000_000).map(|p| p.height).collect();
    assert!(!h.is_empty() && h.iter().all(|&h| (h - 0.2).abs() < 1e-9), "{h:?}");
    // One layer index per layer, in order.
    assert!(print.layers.iter().enumerate().all(|(i, l)| l.index == i));
    // The same plate as one group is the old slice.
    let both = merge(a.clone(), &b);
    let one = crate::slice_groups(&[group(&both, &plate_cfg)], &plate_cfg, crate::Cancel::NEVER).unwrap();
    assert_eq!(one.layers, slice(&both, &plate_cfg).unwrap().layers);
}

#[test]
fn groups_sliced_a_few_at_a_time_print_the_same() {
    // On 16 threads four groups slice at once, never fewer than two.
    assert_eq!(crate::groups_at_once(16), 4);
    assert_eq!(crate::groups_at_once(4), 2);
    assert_eq!(crate::groups_at_once(1), 2);
    // Five cubes at three layer heights, sliced one, two and five at a
    // time: the same layers, each group's in its place.
    let heights = ["0.1", "0.2", "0.28", "0.12", "0.2"];
    let cfgs: Vec<PrintConfig> = heights.iter().map(|h| config_with(&[("layer_height", h)])).collect();
    let meshes: Vec<IndexedMesh> = (0..5)
        .map(|k| {
            let x = 60.0 + 25.0 * k as f32;
            cuboid([x, 100.0, 0.0], [x + 10.0, 110.0, 3.0 + k as f32])
        })
        .collect();
    let none = crate::SupportFacets::default();
    let vols = crate::Volumes::default();
    let groups: Vec<crate::ObjectGroup<'_>> = meshes
        .iter()
        .zip(&cfgs)
        .map(|(mesh, cfg)| crate::ObjectGroup { mesh, objects: &[], paint: &none, volumes: &vols, cfg, layer_ranges: &[], layer_profile: &[] })
        .collect();
    let plate_cfg = a1_config();
    let by = |n| crate::slice_groups_by(&groups, &plate_cfg, crate::Cancel::NEVER, n).unwrap().layers;
    let all = by(5);
    assert!(all.len() > 40);
    assert_eq!(by(1), all);
    assert_eq!(by(2), all);
}

/// An object's layer height profile spans the whole object: a filament's
/// part of it that stops lower (its own mesh, as several filaments slice)
/// still prints on the profile's layers (Bambu's `object_print_z_height`).
#[test]
fn a_profile_holds_for_a_part_lower_than_the_object() {
    let cfg = a1_config();
    let base = cuboid([100.0, 100.0, 0.0], [120.0, 120.0, 10.0]);
    let object = crate::PlateObject {
        footprint: vec![[100.0, 100.0], [120.0, 100.0], [120.0, 120.0], [100.0, 120.0]],
        bounds: ([100.0, 100.0, 0.0], [120.0, 120.0, 20.0]),
    };
    let none = crate::SupportFacets::default();
    let vols = crate::Volumes::default();
    let profile = [0.0, 0.2, 0.2, 0.2, 0.2, 0.08, 20.0, 0.08];
    let group = crate::ObjectGroup {
        mesh: &base,
        objects: std::slice::from_ref(&object),
        paint: &none,
        volumes: &vols,
        cfg: &cfg,
        layer_ranges: &[],
        layer_profile: &profile,
    };
    let print = crate::slice_groups(&[group], &cfg, crate::Cancel::NEVER).unwrap();
    // 0.2, then 0.08 mm layers up to the base's top at 10 mm.
    assert!((print.layers[1].print_z - 0.28).abs() < 1e-6, "{}", print.layers[1].print_z);
    assert!(print.layers.windows(2).skip(1).all(|w| (w[1].print_z - w[0].print_z - 0.08).abs() < 1e-6));
    assert!((print.layers.last().unwrap().print_z - 10.0).abs() < 0.08);
}

/// Bambu's prime tower check: objects on the same layers pass (a profile
/// that gives the plain layers too), different ones do not, and a shorter
/// object is compared only as far as it goes.
#[test]
fn the_prime_tower_check_compares_generated_layers_as_bambu() {
    use crate::layer_profile::{ObjectLayering, tower_layering_differs};
    let cfg = a1_config();
    let fine = config_with(&[("layer_height", "0.12")]);
    let o = |cfg, height, profile| ObjectLayering { cfg, height, profile, ranges: &[] };
    // A profile of the plain layers: same layers, not refused.
    let plain = [0.0, 0.2, 0.2, 0.2, 20.0, 0.2];
    assert_eq!(tower_layering_differs(&[o(&cfg, 20.0, &plain), o(&cfg, 20.0, &[])]), None);
    // A profile that no longer fits its object (another height) is not used.
    assert_eq!(tower_layering_differs(&[o(&cfg, 10.0, &plain), o(&cfg, 20.0, &[])]), None);
    // Another layer height, or variable layers on one only: refused.
    assert_eq!(tower_layering_differs(&[o(&cfg, 20.0, &[]), o(&fine, 20.0, &[])]), Some(1));
    let varied = [0.0, 0.2, 0.2, 0.2, 0.2, 0.1, 20.0, 0.1];
    assert_eq!(tower_layering_differs(&[o(&cfg, 20.0, &varied), o(&cfg, 20.0, &[])]), Some(1));
    // A shorter object on the same layers as far as it goes.
    let short = [0.0, 0.2, 0.2, 0.2, 0.2, 0.1, 10.0, 0.1];
    assert_eq!(tower_layering_differs(&[o(&cfg, 20.0, &varied), o(&cfg, 10.0, &short)]), None);
}
