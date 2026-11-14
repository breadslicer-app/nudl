//! Slices the Benchy with the bundled A1 profile, times every stage and
//! compares the extruded volume per feature with Bambu Studio's G-code for the
//! same model (the oracle made by `scripts/bambu_oracle.sh`).
//!
//! `cargo run --profile quick-release -p nudl-engine --example bench [model.stl] [oracle.gcode]`

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use nudl_engine::{Role, SlicedPrint, mm3_per_mm, slice};
use nudl_profile::{BedType, PrintConfig};
use sc_mesh_core::IndexedMesh;

fn load(path: &Path) -> Result<IndexedMesh> {
    let loaded = sc_mesh_formats::load_mesh_from_path(path, None, None)
        .map_err(|e| anyhow::anyhow!("{e}"))
        .with_context(|| format!("loading {}", path.display()))?;
    let mut mesh = loaded
        .graph
        .merge_meshes()
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .context("the model has no faces")?;
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for v in &mesh.vertices {
        for a in 0..3 {
            lo[a] = lo[a].min(v[a]);
            hi[a] = hi[a].max(v[a]);
        }
    }
    let shift = [128.0 - (lo[0] + hi[0]) / 2.0, 128.0 - (lo[1] + hi[1]) / 2.0, -lo[2]];
    for v in &mut mesh.vertices {
        for (a, s) in shift.iter().enumerate() {
            v[a] += s;
        }
    }
    Ok(mesh)
}

/// Volume per Bambu feature name, mm³, and the layer count, from a G-code
/// with relative E.
fn oracle_volumes(gcode: &str, filament_area: f64, flow_ratio: f64) -> (BTreeMap<String, f64>, usize) {
    let mut out = BTreeMap::new();
    let mut feature = String::from("(none)");
    let mut layers = 0;
    for line in gcode.lines() {
        if let Some(f) = line.strip_prefix("; FEATURE: ") {
            feature = f.trim().to_owned();
            continue;
        }
        if line.starts_with("; CHANGE_LAYER") {
            layers += 1;
            continue;
        }
        if !(line.starts_with("G1 ") || line.starts_with("G2 ") || line.starts_with("G3 ")) {
            continue;
        }
        let code = line.split(';').next().unwrap_or("");
        let has_xy = code.split_whitespace().any(|w| w.starts_with('X') || w.starts_with('Y'));
        let e = code
            .split_whitespace()
            .find_map(|w| w.strip_prefix('E'))
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0);
        if has_xy && e > 0.0 {
            *out.entry(feature.clone()).or_insert(0.0) += e * filament_area / flow_ratio;
        }
    }
    (out, layers)
}

fn ours(print: &SlicedPrint) -> BTreeMap<Role, (f64, f64)> {
    let mut out = BTreeMap::new();
    for p in print.layers.iter().flat_map(|l| &l.paths) {
        let len = p.length_mm();
        let e = out.entry(p.role).or_insert((0.0, 0.0));
        e.0 += len;
        e.1 += len * mm3_per_mm(p.width, p.height);
    }
    out
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let model = args.get(1).map_or(".local/models/3DBenchy.stl", String::as_str);
    let oracle = args
        .get(2)
        .map_or(".local/oracle/benchy/unpacked/Metadata/plate_1.gcode", String::as_str);
    let set = nudl_profile::bundled::a1_standard_pla().map_err(|e| anyhow::anyhow!("{e}"))?;
    let cfg = PrintConfig::from_raw(&set.merged(), BedType::TexturedPei).map_err(|e| anyhow::anyhow!("{e}"))?;

    let t = Instant::now();
    let mesh = load(Path::new(model))?;
    println!("load: {:.1} ms, {} triangles", t.elapsed().as_secs_f64() * 1e3, mesh.faces.len());

    let mut best: Option<(f64, SlicedPrint)> = None;
    for _ in 0..7 {
        let t = Instant::now();
        let print = slice(&mesh, &cfg).map_err(|e| anyhow::anyhow!("{e}"))?;
        let ms = t.elapsed().as_secs_f64() * 1e3;
        if best.as_ref().is_none_or(|(b, _)| ms < *b) {
            best = Some((ms, print));
        }
    }
    let Some((ms, print)) = best else {
        anyhow::bail!("no run");
    };
    println!("slice (best of 7): {ms:.1} ms, {} layers", print.layers.len());
    for (name, d) in &print.timings {
        println!("  {name:<11} {:7.1} ms", d.as_secs_f64() * 1e3);
    }
    let paths: usize = print.layers.iter().map(|l| l.paths.len()).sum();
    println!("paths: {paths}");

    if let Ok(path) = std::env::var("NUDL_DUMP") {
        // layer,role,volume: for per-layer comparisons with the oracle.
        let mut csv = String::from("layer,feature,mm3
");
        for l in &print.layers {
            let mut per: BTreeMap<&str, f64> = BTreeMap::new();
            for p in &l.paths {
                *per.entry(p.role.bambu_feature()).or_insert(0.0) += p.length_mm() * mm3_per_mm(p.width, p.height);
            }
            for (f, v) in per {
                csv.push_str(&format!("{},{f},{v:.3}
", l.index));
            }
        }
        std::fs::write(&path, csv)?;
    }
    let mine = ours(&print);
    let oracle_text = std::fs::read_to_string(oracle).ok();
    let (theirs, their_layers) = oracle_text
        .as_deref()
        .map_or((BTreeMap::new(), 0), |g| oracle_volumes(g, cfg.filament_area(), cfg.filament_flow_ratio));
    if oracle_text.is_some() {
        println!("oracle layers: {their_layers}");
    }
    println!("{:<24} {:>10} {:>10} {:>10} {:>7}", "feature", "len mm", "vol mm3", "bambu mm3", "ratio");
    let mut total = 0.0;
    for (role, (len, vol)) in &mine {
        let name = role.bambu_feature();
        total += vol;
        let b = theirs.get(name).copied().unwrap_or(0.0);
        let ratio = if b > 0.0 { format!("{:.2}", vol / b) } else { "-".into() };
        println!("{name:<24} {len:>10.0} {vol:>10.0} {b:>10.0} {ratio:>7}");
    }
    for (name, b) in &theirs {
        if !mine.keys().any(|r| r.bambu_feature() == name) {
            println!("{name:<24} {:>10} {:>10} {b:>10.0} {:>7}", "-", "-", "-");
        }
    }
    let their_total: f64 = theirs.values().sum();
    println!(
        "total: {total:.0} mm3 ({:.2} g) vs bambu {their_total:.0} mm3 ({:.2} g)",
        total * cfg.filament_density / 1000.0,
        their_total * cfg.filament_density / 1000.0
    );
    Ok(())
}
