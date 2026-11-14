//! Slices a model with the bundled A1 profile, writes the `.gcode.3mf` and
//! prints nudl's numbers next to the Bambu oracle's (when present).
//!
//! `cargo run --profile quick-release -p nudl-gcode --example benchy -- [model.stl] [out.gcode.3mf]`

use std::path::PathBuf;
use std::time::Instant;

use nudl_gcode::WriterOptions;
use nudl_gcode::export::export_gcode_3mf;
use nudl_profile::{BedType, PrintConfig};
use sc_mesh_core::IndexedMesh;

fn load_on_bed(path: &std::path::Path, cx: f64, cy: f64) -> IndexedMesh {
    let loaded = sc_mesh_formats::load_mesh_from_path(path, None, None).expect("load");
    let leaves = sc_sl1cer::sliceable_leaves(&loaded.graph).expect("leaves");
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    for leaf in leaves {
        let m = sc_scene::bake::bake_leaf_to_world(&loaded.graph, leaf).expect("bake");
        let base = vertices.len();
        vertices.extend_from_slice(m.vertices());
        for t in m.faces() {
            let [a, b, c] = t.vertices;
            let idx = |v| u32::try_from(usize::from(v) + base).unwrap_or(u32::MAX);
            faces.push(sc_mesh_core::IndexedTriangle::from_raw_indices([idx(a), idx(b), idx(c)]));
        }
    }
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for v in &vertices {
        for i in 0..3 {
            lo[i] = lo[i].min(v[i]);
            hi[i] = hi[i].max(v[i]);
        }
    }
    let shift = [
        cx as f32 - (lo[0] + hi[0]) / 2.0,
        cy as f32 - (lo[1] + hi[1]) / 2.0,
        -lo[2],
    ];
    for v in &mut vertices {
        for i in 0..3 {
            v[i] += shift[i];
        }
    }
    IndexedMesh::new(None, vertices, faces)
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let args: Vec<String> = std::env::args().collect();
    let model = args
        .get(1)
        .map_or_else(|| root.join(".local/models/3DBenchy.stl"), PathBuf::from);
    let out = args
        .get(2)
        .map_or_else(|| root.join(".local/out/benchy.gcode.3mf"), PathBuf::from);
    let bed = match std::env::var("NUDL_BED").as_deref() {
        Ok("cool") => BedType::CoolPlate,
        _ => BedType::TexturedPei,
    };

    let t0 = Instant::now();
    let set = nudl_profile::bundled::a1_standard_pla().expect("profile");
    let raw = set.merged();
    let cfg = PrintConfig::from_raw(&raw, bed).expect("config");
    let mesh = load_on_bed(&model, 128.0, 128.0);
    let t_load = t0.elapsed();

    let t1 = Instant::now();
    let print = nudl_engine::slice(&mesh, &cfg).expect("slice");
    let t_slice = t1.elapsed();

    let t2 = Instant::now();
    let name = model.file_name().and_then(|n| n.to_str()).unwrap_or("model");
    let exported = export_gcode_3mf(&print, &cfg, &raw, &WriterOptions::default(), name).expect("export");
    let t_export = t2.elapsed();
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    std::fs::write(&out, &exported.package).expect("write");
    let gcode_path = out.with_extension("").with_extension("gcode");
    std::fs::write(&gcode_path, &exported.gcode.gcode).expect("write gcode");

    let s = &exported.gcode.stats;
    println!("load {t_load:.2?}  slice {t_slice:.2?}  export {t_export:.2?}");
    for (k, d) in print.timings.iter().chain(exported.timings.iter()) {
        println!("  {k:<12} {d:.2?}");
    }
    println!(
        "nudl : {} layers, {} lines, {:.0} s total ({:.0} model + {:.0} custom), {:.2} g, {:.2} m, package {} KB",
        s.layer_count,
        s.line_count,
        s.total_time_s,
        s.model_time_s,
        s.custom_time_s,
        s.filament_weight_g,
        s.filament_length_mm / 1000.0,
        exported.package.len() / 1024
    );
    let mut feats: Vec<_> = s.feature_times_s.iter().map(|(r, t)| format!("{}={t:.0}", r.bambu_feature())).collect();
    feats.push(format!("Travel={:.0}", s.travel_time_s));
    println!("       {}", feats.join(", "));

    let oracle = root.join(".local/oracle/benchy/result.json");
    if let Ok(text) = std::fs::read_to_string(&oracle) {
        let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let p = &v["sliced_plates"][0];
        println!(
            "bambu: {} s total, {:.2} g, features {}",
            p["total_predication"].as_f64().unwrap_or(0.0).round(),
            p["filaments"][0]["total_used_g"].as_f64().unwrap_or(0.0),
            p["feature_type_times"]
        );
    }
    println!("wrote {} and {}", out.display(), gcode_path.display());
}
