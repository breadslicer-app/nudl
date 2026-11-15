//! Layer heights and the slicing of the mesh into polygons per layer.

use nudl_geom::{ExPolygons, Path, Paths, Point, scaled};
use nudl_profile::PrintConfig;
use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;

use crate::SliceError;

/// One layer's place in Z, mm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LayerSpec {
    pub(crate) bottom: f64,
    pub(crate) top: f64,
    /// Where the mesh is cut: the middle of the layer.
    pub(crate) slice_z: f64,
}

impl LayerSpec {
    pub(crate) fn height(&self) -> f64 {
        self.top - self.bottom
    }
}

/// First layer at `first_layer_height`, then `layer_height`, while the middle
/// of the next layer is still inside the mesh (`max_z`).
pub(crate) fn plan(max_z: f64, cfg: &PrintConfig) -> Vec<LayerSpec> {
    let mut out = Vec::new();
    if max_z.is_nan() || max_z <= 0.0 || cfg.layer_height <= 0.0 || cfg.first_layer_height <= 0.0 {
        return out;
    }
    let mut bottom = 0.0;
    let mut h = cfg.first_layer_height;
    // Integer layer counting avoids drift: top = first + k * layer_height.
    let mut k = 0u32;
    loop {
        let slice_z = bottom + h / 2.0;
        if slice_z >= max_z {
            break;
        }
        let top = if k == 0 {
            cfg.first_layer_height
        } else {
            cfg.first_layer_height + f64::from(k) * cfg.layer_height
        };
        out.push(LayerSpec {
            bottom,
            top,
            slice_z,
        });
        bottom = top;
        h = cfg.layer_height;
        k += 1;
    }
    out
}

/// Cuts `mesh` at every layer's `slice_z` and returns the layer outlines as
/// polygons with holes, simplified by `cfg.resolution`. Layer 0 is shrunk by
/// the elephant-foot compensation; its outline before that comes second
/// (Bambu keeps it as the first layer's `lslices`, which the brim uses).
pub(crate) fn slice_layers(
    mesh: &IndexedMesh,
    specs: &[LayerSpec],
    cfg: &PrintConfig,
) -> Result<(Vec<ExPolygons>, ExPolygons), SliceError> {
    // A plane exactly on a flat face is ambiguous. sl1cer counts a face there
    // as if the plane were just above it (an up-facing face is left out, a
    // down-facing one kept); libslic3r keeps both. Where a plane sits on a
    // flat face, also cut just below it and unite the 2 cuts.
    let flat = flat_face_heights(mesh);
    let mut zs: Vec<f64> = Vec::with_capacity(specs.len() + 8);
    // For each layer, the indices of its cuts in `zs`.
    let mut cuts: Vec<(usize, Option<usize>)> = Vec::with_capacity(specs.len());
    for s in specs {
        let on_face = flat.iter().any(|&z| (z - s.slice_z).abs() < COPLANAR_TOLERANCE);
        let below = on_face.then(|| {
            zs.push(s.slice_z - COPLANAR_NUDGE);
            zs.len() - 1
        });
        zs.push(s.slice_z);
        cuts.push((zs.len() - 1, below));
    }
    let mut owned = mesh.clone();
    let stack = sc_sl1cer::slice_mesh_at_heights(&mut owned, &zs).map_err(SliceError::Mesh)?;
    let cut_layers = stack.layers();
    let eps = scaled(cfg.resolution) as f64;
    let efc = scaled(cfg.elephant_foot_compensation) as f64;
    let mut first_uncompensated = ExPolygons::new();
    let layers: Vec<(ExPolygons, Option<ExPolygons>)> = cuts
        .par_iter()
        .enumerate()
        .map(|(i, &(at, below))| {
            let mut paths = Paths::new();
            for layer in std::iter::once(at).chain(below).map(|k| &cut_layers[k]) {
                for poly in layer.polygons() {
                    push_ring(&mut paths, poly.outer().vertices(), true);
                    for hole in poly.holes() {
                        push_ring(&mut paths, hole.vertices(), false);
                    }
                }
            }
            let paths = nudl_geom::simplify(&paths, eps, true);
            let paths: Paths = paths.into_iter().filter(|p| p.len() >= 3).collect();
            let polys = nudl_geom::union_ex(&paths);
            if i == 0 && efc > 0.0 {
                let shrunk = nudl_geom::offset_ex(&polys, -efc, nudl_geom::Join::Miter);
                return (shrunk, Some(polys));
            }
            (polys, None)
        })
        .collect();
    let layers = layers
        .into_iter()
        .enumerate()
        .map(|(i, (polys, raw))| {
            if i == 0 {
                first_uncompensated = raw.unwrap_or_else(|| polys.clone());
            }
            polys
        })
        .collect();
    Ok((layers, first_uncompensated))
}

/// How close (mm) a slice plane must be to a flat face to count as on it.
const COPLANAR_TOLERANCE: f64 = 1e-5;
/// How far below a flat face the extra cut goes, mm.
const COPLANAR_NUDGE: f64 = 1e-4;

/// Heights of the faces lying flat (all 3 corners at one Z), deduplicated.
fn flat_face_heights(mesh: &IndexedMesh) -> Vec<f64> {
    let v = mesh.vertices();
    let mut zs: Vec<f64> = mesh
        .faces()
        .iter()
        .filter_map(|f| {
            let [a, b, c] = f.vertices.map(|i| v[usize::from(i)][2]);
            (a == b && b == c).then_some(f64::from(a))
        })
        .collect();
    zs.sort_by(f64::total_cmp);
    zs.dedup();
    zs
}

/// Appends a ring with the winding non-zero union expects: outer rings
/// counter-clockwise, holes clockwise.
fn push_ring(out: &mut Paths, ring: &[sc_sl1cer::geom2d::Point2D], outer: bool) {
    if ring.len() < 3 {
        return;
    }
    let mut path: Path = ring.iter().map(|p| Point::new(scaled(p.x), scaled(p.y))).collect();
    let ccw = nudl_geom::area(&path) > 0.0;
    if ccw != outer {
        path.reverse();
    }
    out.push(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn benchy_height_gives_240_layers() {
        let set = nudl_profile::bundled::a1_standard_pla().unwrap();
        let cfg = PrintConfig::from_raw(&set.merged(), nudl_profile::BedType::TexturedPei).unwrap();
        let specs = plan(48.0, &cfg);
        assert_eq!(specs.len(), 240);
        assert!((specs[239].top - 48.0).abs() < 1e-9);
        assert!((specs[0].slice_z - 0.1).abs() < 1e-9);
    }
}
