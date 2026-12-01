use crate::{ClippingPlane, Cursor, CursorKind, IDENTITY, PaintData, State, TriangleSelector, Vec3, face_neighbors};

fn area(f: &crate::Facets) -> f64 {
    f.indices
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| f.vertices[i as usize].map(f64::from));
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let x = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            0.5 * (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt()
        })
        .sum()
}

/// A 10 x 10 mm square in two triangles, facing up.
fn square() -> (Vec<Vec3>, Vec<[u32; 3]>) {
    (
        vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]],
        vec![[0, 1, 2], [0, 2, 3]],
    )
}

#[test]
fn strings_round_trip() {
    // Whole triangles, a 3-split with mixed children, a 1-split nested in
    // a 2-split, and an extended state (filament 5).
    let strings: Vec<(u32, &str)> = vec![(0, "4"), (1, "8"), (2, "40083"), (3, "0C"), (5, "40C8461")];
    let data = PaintData::from_strings(strings.iter().copied());
    for &(t, s) in &strings {
        assert_eq!(data.triangle_string(t), s);
    }
    assert_eq!(data.triangle_string(4), "");
    // Through a selector: deserialize then serialize gives the same data.
    let vertices: Vec<Vec3> = (0..8).map(|i| [i as f32, (i * i) as f32 * 0.5, (i % 3) as f32]).collect();
    let faces: Vec<[u32; 3]> = (0..6).map(|i| [i, i + 1, i + 2]).collect();
    let mut sel = TriangleSelector::new(&vertices, &faces);
    sel.deserialize(&data);
    let back = sel.serialize();
    assert_eq!(back, data);
    let got: Vec<(u32, String)> = back.strings();
    let want: Vec<(u32, String)> = strings.iter().map(|&(t, s)| (t, s.to_owned())).collect();
    assert_eq!(got, want);
    assert!(data.has_state(State::ENFORCER));
    assert!(data.has_state(State::BLOCKER));
    assert!(data.has_state(State(3)));
    assert!(!data.has_state(State(4)));
    assert!(sel.has_facets(State(5)) || sel.has_facets(State(3)));
}

#[test]
fn strings_refuse_garbage() {
    let mut d = PaintData::default();
    assert!(!d.push_triangle_string(0, ""));
    assert!(!d.push_triangle_string(0, "4x"));
    assert!(d.is_empty());
}

#[test]
fn neighbors_pair_opposite_edges() {
    let (v, f) = square();
    let n = face_neighbors(&f, v.len());
    // Edge (2, 0) of face 0 is edge (0, 2) of face 1.
    assert_eq!(n[0], [-1, -1, 1]);
    assert_eq!(n[1], [0, -1, -1]);
}

#[test]
fn circle_brush_paints_a_disc() {
    let (v, f) = square();
    let mut sel = TriangleSelector::new(&v, &f);
    let cursor = Cursor::single(CursorKind::Circle, [5.0, 5.0, 0.0], [5.0, 5.0, 100.0], 2.0, &IDENTITY, ClippingPlane::default());
    sel.select_patch(0, cursor, State::ENFORCER, true, 0.0);
    let painted = area(&sel.get_facets(State::ENFORCER));
    let disc = std::f64::consts::PI * 4.0;
    assert!((painted - disc).abs() < 0.15 * disc, "painted {painted} vs disc {disc}");
    let rest = area(&sel.get_facets(State::NONE));
    assert!((painted + rest - 100.0).abs() < 1e-3);
    // Every painted leaf lies within the brush (plus one edge limit).
    let e = sel.get_facets(State::ENFORCER);
    for p in &e.vertices {
        let d = ((p[0] - 5.0).powi(2) + (p[1] - 5.0).powi(2)).sqrt();
        assert!(d < 2.0 + 0.45, "{p:?} at {d}");
    }
    // The strict facets cover the same area.
    assert!((area(&sel.get_facets_strict(State::ENFORCER)) - painted).abs() < 1e-3);
    // Serialized and loaded again: the same leaves.
    let data = sel.serialize();
    let mut again = TriangleSelector::new(&v, &f);
    again.deserialize(&data);
    assert_eq!(again.serialize(), data);
    assert!((area(&again.get_facets(State::ENFORCER)) - painted).abs() < 1e-6);
}

#[test]
fn brush_twice_merges_back_to_whole_triangles() {
    let (v, f) = square();
    let mut sel = TriangleSelector::new(&v, &f);
    let big = Cursor::single(CursorKind::Sphere, [5.0, 5.0, 0.0], [5.0, 5.0, 100.0], 20.0, &IDENTITY, ClippingPlane::default());
    sel.select_patch(0, big, State::BLOCKER, true, 0.0);
    // A sphere covering everything paints both faces whole.
    let data = sel.serialize();
    assert_eq!(data.strings(), vec![(0, "8".to_owned()), (1, "8".to_owned())]);
    // A small stroke then the big one again: children merge away.
    let small = Cursor::single(CursorKind::Sphere, [2.0, 1.0, 0.0], [2.0, 1.0, 100.0], 1.0, &IDENTITY, ClippingPlane::default());
    sel.select_patch(0, small, State::ENFORCER, true, 0.0);
    assert!(sel.has_facets(State::ENFORCER));
    let big = Cursor::single(CursorKind::Sphere, [5.0, 5.0, 0.0], [5.0, 5.0, 100.0], 20.0, &IDENTITY, ClippingPlane::default());
    sel.select_patch(0, big, State::BLOCKER, true, 0.0);
    assert_eq!(sel.serialize().strings(), vec![(0, "8".to_owned()), (1, "8".to_owned())]);
}

#[test]
fn circle_brush_skips_faces_turned_away() {
    // A thin box's top and bottom: a circle from above paints only the top.
    let v: Vec<Vec3> = vec![
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [10.0, 10.0, 0.0],
        [0.0, 10.0, 0.0],
        [0.0, 0.0, 0.1],
        [10.0, 0.0, 0.1],
        [10.0, 10.0, 0.1],
        [0.0, 10.0, 0.1],
    ];
    let f: Vec<[u32; 3]> = vec![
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
    let mut sel = TriangleSelector::new(&v, &f);
    let c = Cursor::single(CursorKind::Circle, [5.0, 5.0, 0.1], [5.0, 5.0, 100.0], 30.0, &IDENTITY, ClippingPlane::default());
    sel.select_patch(2, c, State::ENFORCER, true, 0.0);
    let s = sel.serialize();
    let faces: Vec<u32> = s.triangles.iter().map(|t| t.0).collect();
    assert!(faces.contains(&2) && faces.contains(&3));
    assert!(!faces.contains(&0) && !faces.contains(&1), "{faces:?}");
}

#[test]
fn reversed_winding_keeps_the_painted_area() {
    let (v, f) = square();
    let mut sel = TriangleSelector::new(&v, &f);
    let c = Cursor::single(CursorKind::Circle, [3.0, 4.0, 0.0], [3.0, 4.0, 100.0], 2.5, &IDENTITY, ClippingPlane::default());
    sel.select_patch(1, c, State::ENFORCER, true, 0.0);
    let data = sel.serialize();
    let painted = sel.get_facets(State::ENFORCER);
    let flipped: Vec<[u32; 3]> = f.iter().map(|t| [t[0], t[2], t[1]]).collect();
    let mut other = TriangleSelector::new(&v, &flipped);
    other.deserialize(&data.with_reversed_winding());
    let moved = other.get_facets(State::ENFORCER);
    assert!((area(&moved) - area(&painted)).abs() < 1e-6);
    // The same sub-triangles, as point sets.
    let key = |fs: &crate::Facets| {
        let mut k: Vec<Vec<[u32; 3]>> = fs
            .indices
            .iter()
            .map(|t| {
                let mut p: Vec<[u32; 3]> = t.iter().map(|&i| fs.vertices[i as usize].map(f32::to_bits)).collect();
                p.sort_unstable();
                p
            })
            .collect();
        k.sort_unstable();
        k
    };
    assert_eq!(key(&moved), key(&painted));
    // Twice is the identity.
    assert_eq!(data.with_reversed_winding().with_reversed_winding(), data);
    assert_eq!(data.relisted(|_| [0, 2, 1]), data.with_reversed_winding());
    // Any re-listing keeps the pieces, and its inverse brings the data back.
    let turned: Vec<[u32; 3]> = f.iter().map(|t| [t[1], t[2], t[0]]).collect();
    let mut third = TriangleSelector::new(&v, &turned);
    let relisted = data.relisted(|_| [1, 2, 0]);
    third.deserialize(&relisted);
    assert_eq!(key(&third.get_facets(State::ENFORCER)), key(&painted));
    assert_eq!(relisted.relisted(|_| [2, 0, 1]), data);
}

#[test]
fn bucket_fill_marks_connected_leaves() {
    let (v, f) = square();
    let mut sel = TriangleSelector::new(&v, &f);
    sel.set_facet(0, State::ENFORCER);
    sel.bucket_fill_select_triangles([1.0, 8.0, 0.0], 1, &ClippingPlane::default(), 30.0, true, false);
    assert!(!sel.get_seed_fill_contour().is_empty());
    sel.seed_fill_apply_on_triangles(State::BLOCKER);
    assert_eq!(sel.serialize().strings(), vec![(0, "4".to_owned()), (1, "8".to_owned())]);
    sel.seed_fill_select_triangles([1.0, 8.0, 0.0], 1, &IDENTITY, &ClippingPlane::default(), 30.0, 0.0, true);
    sel.seed_fill_apply_on_triangles(State::NONE);
    assert!(sel.serialize().is_empty());
}

#[test]
fn extract_and_append_split_by_part() {
    let d = PaintData::from_strings([(1, "4"), (5, "8"), (7, "40083")]);
    let a = d.extract(0..5);
    let b = d.extract(5..10);
    assert_eq!(a.strings(), vec![(1, "4".to_owned())]);
    assert_eq!(b.strings(), vec![(0, "8".to_owned()), (2, "40083".to_owned())]);
    let mut m = a.clone();
    m.append(&b, 5);
    assert_eq!(m, d);
}

#[test]
fn touched_and_leaves_follow_the_brush() {
    let (v, f) = square();
    let mut sel = TriangleSelector::new(&v, &f);
    assert!(sel.take_touched().is_empty());
    let cursor = Cursor::single(CursorKind::Circle, [8.0, 2.0, 0.0], [8.0, 2.0, 50.0], 1.0, &IDENTITY, ClippingPlane::default());
    sel.select_patch(0, cursor, State::ENFORCER, true, 0.0);
    let touched = sel.take_touched();
    assert!(touched.contains(&0));
    assert!(sel.take_touched().is_empty(), "taking clears the record");
    // The leaves of face 0 cover it and some are painted; face 1 is whole.
    let (mut painted, mut total) = (0.0f64, 0.0f64);
    let tri_area = |t: [Vec3; 3]| {
        let [a, b, c] = t.map(|p| p.map(f64::from));
        ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() * 0.5
    };
    sel.for_each_leaf(0, &mut |s, _, t| {
        let a = tri_area(t);
        total += a;
        if s == State::ENFORCER {
            painted += a;
        }
    });
    assert!((total - 50.0).abs() < 1e-3, "leaves cover the face: {total}");
    assert!(painted > 1.0 && painted < 5.0, "about a unit disc: {painted}");
    let mut n1 = 0;
    sel.for_each_leaf(1, &mut |s, _, _| {
        assert_eq!(s, State::NONE);
        n1 += 1;
    });
    assert_eq!(n1, 1);
    // A seed fill marks both faces (coplanar); applying it records them.
    sel.seed_fill_select_triangles([5.0, 5.0, 0.0], 0, &IDENTITY, &ClippingPlane::default(), 30.0, 0.0, true);
    assert_eq!(sel.seed_fill_marked(), vec![0, 1]);
    sel.seed_fill_apply_on_triangles(State::BLOCKER);
    assert_eq!(sel.take_touched(), vec![0, 1]);
}
