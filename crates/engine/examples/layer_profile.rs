//! nudl's port of Bambu's variable layer height on a model, for comparing
//! with Bambu's own code (numbers as `%.17e` pairs):
//! `cargo run --profile quick-release -p nudl-engine --example layer_profile --
//! <model.stl> <layer_h> <first_h> <min_h> <max_h> <object_h> <quality> <radius> <keep_min 0|1> <smooth 0|1>`.
//! The model is taken as it is (already on the bed: its bottom at Z 0).
//! `--adjust <layer_h> <first_h> <min_h> <max_h> <object_h> <z> <delta> <band> <action 0..3>`: one
//! stroke (`adjust_layer_height_profile`) on the plain profile.

use std::path::Path;

use anyhow::{Context, Result};
use nudl_engine::layer_profile::{LayerHeightEditAction, SlicingParams, adjust_layer_height_profile, layer_height_profile_adaptive, smooth_height_profile};

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.get(1).is_some_and(|s| s == "--adjust") {
        let n = |i: usize| -> Result<f64> { a[i].parse::<f64>().with_context(|| format!("argument {i}")) };
        let params = SlicingParams {
            layer_height: n(2)?,
            first_object_layer_height: n(3)?,
            min_layer_height: n(4)?,
            max_layer_height: n(5)?,
            object_height: n(6)?,
        };
        let action = match a[10].as_str() {
            "0" => LayerHeightEditAction::Increase,
            "1" => LayerHeightEditAction::Decrease,
            "2" => LayerHeightEditAction::Reduce,
            _ => LayerHeightEditAction::Smooth,
        };
        let mut p = vec![0.0, params.first_object_layer_height, params.object_height, params.layer_height];
        adjust_layer_height_profile(&params, &mut p, n(7)?, n(8)?, n(9)?, action);
        for c in p.chunks(2) {
            println!("{:.16e} {:.16e}", c[0], c[1]);
        }
        return Ok(());
    }
    anyhow::ensure!(a.len() >= 11, "usage: layer_profile <model.stl> <layer_h> <first_h> <min_h> <max_h> <object_h> <quality> <radius> <keep_min> <smooth>");
    let n = |i: usize| -> Result<f64> { a[i].parse::<f64>().with_context(|| format!("argument {i}")) };
    let loaded = sc_mesh_formats::load_mesh_from_path(Path::new(&a[1]), None, None).map_err(|e| anyhow::anyhow!("{e}"))?;
    let mesh = loaded.graph.merge_meshes().map_err(|e| anyhow::anyhow!("{e}"))?.context("the model has no faces")?;
    let params = SlicingParams {
        layer_height: n(2)?,
        first_object_layer_height: n(3)?,
        min_layer_height: n(4)?,
        max_layer_height: n(5)?,
        object_height: n(6)?,
    };
    #[allow(clippy::cast_possible_truncation)]
    let quality = n(7)? as f32;
    let radius: u32 = a[8].parse()?;
    let mut p = layer_height_profile_adaptive(&params, &mesh, quality);
    if a[10] != "0" {
        p = smooth_height_profile(&p, &params, radius, a[9] != "0");
    }
    for c in p.chunks(2) {
        println!("{:.16e} {:.16e}", c[0], c[1]);
    }
    Ok(())
}
