//! Checks a 3MF's painted supports against the TriangleSelector port: every
//! part's `paint_supports` strings are loaded, then serialized again, and must
//! come back identical (Bambu's own strings). Usage: `paint_roundtrip <file.3mf>`.
use nudl_paint::{PaintData, State, TriangleSelector};
fn main() {
    let path = std::env::args().nth(1).expect("3mf");
    let loaded = sc_mesh_formats::load_mesh_from_path(std::path::Path::new(&path), None, None).expect("load");
    let leaves = sc_sl1cer::sliceable_leaves(&loaded.graph).expect("leaves");
    let (mut parts, mut strings, mut same) = (0, 0, 0);
    let t = std::time::Instant::now();
    for leaf in leaves {
        let mesh = loaded.graph.mesh_at_leaf(leaf).expect("mesh");
        let Some(meta) = mesh.meta() else { continue };
        if meta.support_paint.is_empty() { continue; }
        parts += 1;
        let data = PaintData::from_strings(meta.support_paint.iter().map(|(t, s)| (*t, s.as_str())));
        let v: Vec<[f32; 3]> = mesh.vertices().iter().map(|v| [v[0], v[1], v[2]]).collect();
        let f: Vec<[u32; 3]> = mesh.faces().iter().map(|t| t.vertices.map(|v| usize::from(v) as u32)).collect();
        let mut sel = TriangleSelector::new(&v, &f);
        sel.deserialize(&data);
        let back = sel.serialize();
        for ((t, s), (t2, s2)) in meta.support_paint.iter().zip(back.strings()) {
            strings += 1;
            if *t == t2 && *s == s2 { same += 1; } else if strings - same < 5 { eprintln!("differs: {t} {s} -> {t2} {s2}"); }
        }
        println!("part: {} faces, {} painted, enforcer leaves {}, blocker leaves {}", f.len(), meta.support_paint.len(), sel.num_facets(State::ENFORCER), sel.num_facets(State::BLOCKER));
    }
    println!("{parts} painted parts, {same}/{strings} strings identical after the round trip, {:.0} ms", t.elapsed().as_secs_f64() * 1e3);
}
