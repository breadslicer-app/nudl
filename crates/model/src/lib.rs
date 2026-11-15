//! The plate: loading models as objects, placing, arranging and orienting
//! them.
//!
//! - [`Object`] / [`Placement`]: one object, its rotation, scale and place;
//!   objects always rest on the bed.
//! - [`arrange`]: Bambu's arrange (no-fit polygons, `Arrange.cpp`).
//! - [`Object::auto_orient`]: Bambu's auto-orient (`Orient.cpp`).
//!
//! Only geometry is read. A 3MF from MakerWorld or Bambu Studio carries its
//! author's printer, filament and process settings; nudl ignores them on
//! purpose, so opening a project never changes the user's setup.

mod arrange;
pub mod filaments;
mod hull;
mod object;
mod orient;
mod vec3;

#[cfg(test)]
mod tests;

pub use arrange::{ArrangeItem, ArrangeParams, Placed, arrange};
pub use object::{Object, Placement, WorldMesh, load_objects, merge, merge_by_slot, split_by_slot};
pub use orient::best_up;
pub use vec3::{M3, euler_deg, rotation_between, rotation_from_euler_deg};

use std::fmt;
use std::path::Path;

use sc_mesh_core::{IndexedMesh, IndexedTriangle};

/// Why a model could not be loaded.
#[derive(Debug)]
pub struct LoadError(pub(crate) String);

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LoadError {}

/// True for a `.3mf` file, whose embedded settings are left out.
#[must_use]
pub fn is_project_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("3mf"))
}

/// Centre of the printable area (the bed polygon's bounding box), mm.
#[must_use]
pub fn bed_center(shape: &[(f64, f64)]) -> (f64, f64) {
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

/// Axis-aligned bounds of a mesh: `(min, max)`.
#[must_use]
pub fn bounds(mesh: &IndexedMesh) -> ([f32; 3], [f32; 3]) {
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for v in mesh.vertices() {
        for i in 0..3 {
            lo[i] = lo[i].min(v[i]);
            hi[i] = hi[i].max(v[i]);
        }
    }
    (lo, hi)
}

/// Loads `path` (STL, OBJ or 3MF), bakes every part to world space, merges
/// them into one mesh and moves it so its footprint is centred on `center`
/// and it rests on Z = 0.
///
/// # Errors
///
/// When the file cannot be read or parsed, or holds no triangles.
pub fn load_on_bed(path: &Path, center: (f64, f64)) -> Result<IndexedMesh, LoadError> {
    load_on_bed_parts(path, center).map(|(mesh, _)| mesh)
}

/// Where a part sits on the bed: its footprint (XY convex hull,
/// counter-clockwise) and its bounds, mm.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Footprint {
    pub hull: Vec<[f64; 2]>,
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// The footprint of a mesh already in bed space.
#[must_use]
pub fn footprint_of(mesh: &IndexedMesh) -> Footprint {
    let (lo, hi) = bounds(mesh);
    let pts: Vec<[f64; 2]> = mesh.vertices().iter().map(|v| [f64::from(v[0]), f64::from(v[1])]).collect();
    Footprint {
        hull: hull::hull_2d(pts),
        min: lo.map(f64::from),
        max: hi.map(f64::from),
    }
}

/// [`load_on_bed`], also giving each part's footprint on the bed (the parts
/// the slicer decides per object for, such as the auto brim).
///
/// # Errors
///
/// When the file cannot be read or parsed, or holds no triangles.
pub fn load_on_bed_parts(path: &Path, center: (f64, f64)) -> Result<(IndexedMesh, Vec<Footprint>), LoadError> {
    let err = |e: &dyn fmt::Display| LoadError(format!("{}: {e}", path.display()));
    let loaded = sc_mesh_formats::load_mesh_from_path(path, None, None).map_err(|e| err(&e))?;
    let leaves = sc_sl1cer::sliceable_leaves(&loaded.graph).map_err(|e| err(&e))?;
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    // Each part's range of vertices.
    let mut ranges = Vec::new();
    for leaf in leaves {
        let m = sc_scene::bake::bake_leaf_to_world(&loaded.graph, leaf).map_err(|e| err(&e))?;
        let base = u32::try_from(vertices.len()).map_err(|_| err(&"model too large"))?;
        vertices.extend_from_slice(m.vertices());
        ranges.push(base as usize..vertices.len());
        for t in m.faces() {
            let [a, b, c] = t.vertices;
            let shift = |v| u32::try_from(usize::from(v)).unwrap_or(u32::MAX).saturating_add(base);
            faces.push(IndexedTriangle::from_raw_indices([shift(a), shift(b), shift(c)]));
        }
    }
    if vertices.is_empty() {
        return Err(err(&"no triangles"));
    }
    let mut mesh = IndexedMesh::new(None, vertices, faces);
    place(&mut mesh, center);
    let placed = mesh.vertices();
    let parts = ranges
        .into_iter()
        .filter(|r| !r.is_empty())
        .map(|r| {
            let vs = &placed[r];
            let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
            for v in vs {
                for i in 0..3 {
                    lo[i] = lo[i].min(f64::from(v[i]));
                    hi[i] = hi[i].max(f64::from(v[i]));
                }
            }
            Footprint {
                hull: hull::hull_2d(vs.iter().map(|v| [f64::from(v[0]), f64::from(v[1])]).collect()),
                min: lo,
                max: hi,
            }
        })
        .collect();
    Ok((mesh, parts))
}

/// Moves `mesh` so its footprint is centred on `center` and it rests on Z = 0.
pub fn place(mesh: &mut IndexedMesh, center: (f64, f64)) {
    let (lo, hi) = bounds(mesh);
    let shift = [
        center.0 as f32 - (lo[0] + hi[0]) / 2.0,
        center.1 as f32 - (lo[1] + hi[1]) / 2.0,
        -lo[2],
    ];
    for v in &mut mesh.vertices {
        for i in 0..3 {
            v[i] += shift[i];
        }
    }
}
