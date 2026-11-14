//! Loading a model and placing it on the bed.

use std::path::Path;

use anyhow::{Context, Result, anyhow};
use sc_mesh_core::{IndexedMesh, IndexedTriangle};

/// Centre of the printable area (the bed polygon's bounding box), mm.
pub(crate) fn bed_center(shape: &[(f64, f64)]) -> (f64, f64) {
    if shape.is_empty() {
        return (128.0, 128.0);
    }
    let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
    for &(x, y) in shape {
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    ((lo.0 + hi.0) / 2.0, (lo.1 + hi.1) / 2.0)
}

/// Loads `path` (STL, OBJ or 3MF), bakes every part to world space, merges
/// them into one mesh and moves it so its footprint is centred on `center`
/// and it rests on Z = 0.
pub(crate) fn load_on_bed(path: &Path, center: (f64, f64)) -> Result<IndexedMesh> {
    let loaded = sc_mesh_formats::load_mesh_from_path(path, None, None)
        .map_err(|e| anyhow!("{e}"))
        .with_context(|| format!("cannot load {}", path.display()))?;
    let leaves = sc_sl1cer::sliceable_leaves(&loaded.graph).map_err(|e| anyhow!("{e}"))?;
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    for leaf in leaves {
        let m = sc_scene::bake::bake_leaf_to_world(&loaded.graph, leaf).map_err(|e| anyhow!("{e}"))?;
        let base = u32::try_from(vertices.len()).context("model too large")?;
        vertices.extend_from_slice(m.vertices());
        for t in m.faces() {
            let [a, b, c] = t.vertices;
            let shift = |v| u32::try_from(usize::from(v)).unwrap_or(u32::MAX).saturating_add(base);
            faces.push(IndexedTriangle::from_raw_indices([shift(a), shift(b), shift(c)]));
        }
    }
    if vertices.is_empty() {
        return Err(anyhow!("{} has no triangles", path.display()));
    }
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for v in &vertices {
        for i in 0..3 {
            lo[i] = lo[i].min(v[i]);
            hi[i] = hi[i].max(v[i]);
        }
    }
    let shift = [
        center.0 as f32 - (lo[0] + hi[0]) / 2.0,
        center.1 as f32 - (lo[1] + hi[1]) / 2.0,
        -lo[2],
    ];
    for v in &mut vertices {
        for i in 0..3 {
            v[i] += shift[i];
        }
    }
    Ok(IndexedMesh::new(None, vertices, faces))
}
