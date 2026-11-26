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
mod project;
mod vec3;

#[cfg(test)]
mod tests;

pub use nudl_paint;
pub use arrange::{ArrangeItem, ArrangeParams, Placed, arrange};
pub use object::{Object, Placement, WorldMesh, load_objects, merge, merge_by_slot, split_by_slot};
pub use orient::best_up;
pub use project::{SaveError, project_scene, save_project, write_project};
pub use vec3::{M3, euler_deg, rotation_between, rotation_from_euler_deg};

use std::fmt;
use std::path::Path;

use nudl_paint::{PaintData, SupportFacets};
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
    load_on_bed_painted(path, center).map(|(mesh, parts, _)| (mesh, parts))
}

/// [`load_on_bed_parts`], also giving the painted supports (a 3MF's
/// `paint_supports`) on the merged mesh's faces.
///
/// # Errors
///
/// When the file cannot be read or parsed, or holds no triangles.
pub fn load_on_bed_painted(path: &Path, center: (f64, f64)) -> Result<(IndexedMesh, Vec<Footprint>, PaintData), LoadError> {
    let err = |e: &dyn fmt::Display| LoadError(format!("{}: {e}", path.display()));
    let loaded = sc_mesh_formats::load_mesh_from_path(path, None, None).map_err(|e| err(&e))?;
    let leaves = sc_sl1cer::sliceable_leaves(&loaded.graph).map_err(|e| err(&e))?;
    let paint = leaves_support_paint(&loaded.graph, &leaves);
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
    Ok((mesh, parts, paint))
}

/// The painted supports of `leaves` merged in that order (the faces of each
/// leaf follow the previous ones'), as [`sc_scene::bake::bake_leaf_to_world`]
/// lists them: a mirrored leaf's faces are re-listed the other way, so its
/// painting is rewritten for that order.
#[must_use]
pub fn leaves_support_paint(graph: &sc_scene::Scene, leaves: &[sc_scene::NodeId]) -> PaintData {
    let mut out = PaintData::default();
    let mut offset = 0u32;
    for &leaf in leaves {
        let Ok(mesh) = graph.mesh_at_leaf(leaf) else { continue };
        let faces = u32::try_from(mesh.faces().len()).unwrap_or(u32::MAX);
        if let Some(meta) = mesh.meta().as_ref()
            && !meta.support_paint.is_empty()
        {
            let mut data = PaintData::from_strings(
                meta.support_paint.iter().filter(|(t, _)| *t < faces).map(|(t, s)| (*t, s.as_str())),
            );
            if graph.world_transform_of(leaf).is_ok_and(|t| t.determinant() < 0.0) {
                data = data.with_reversed_winding();
            }
            out.append(&data, offset);
        }
        offset = offset.saturating_add(faces);
    }
    out
}

/// The painted supports `data` on `mesh`'s faces, as bed-space triangles
/// when `mesh` is in bed space.
#[must_use]
pub fn mesh_support_facets(mesh: &IndexedMesh, data: &PaintData) -> SupportFacets {
    if data.is_empty() {
        return SupportFacets::default();
    }
    let vertices: Vec<[f32; 3]> = mesh.vertices().iter().map(|v| [v[0], v[1], v[2]]).collect();
    let faces: Vec<[u32; 3]> = mesh
        .faces()
        .iter()
        .map(|t| t.vertices.map(|v| u32::try_from(usize::from(v)).unwrap_or(0)))
        .collect();
    SupportFacets::from_paint(&vertices, &faces, data)
}

/// Painted supports in bed space per filament slot (ascending, only the
/// slots that have some), from each object's bed-space mesh, painting and
/// `(first face, slot)` runs (an [`Object`]'s `filaments`).
#[must_use]
pub fn support_facets_by_slot<'a>(
    items: impl IntoIterator<Item = (&'a IndexedMesh, &'a PaintData, &'a [(usize, usize)])>,
) -> Vec<(usize, SupportFacets)> {
    let mut out: Vec<(usize, SupportFacets)> = Vec::new();
    for (world, paint, runs) in items {
        if paint.is_empty() {
            continue;
        }
        let mut slots: Vec<usize> = runs.iter().map(|r| r.1).collect();
        slots.sort_unstable();
        slots.dedup();
        if slots.is_empty() {
            slots.push(0);
        }
        for slot in slots {
            let facets = if runs.len() <= 1 {
                mesh_support_facets(world, paint)
            } else {
                let data = paint.filter(|f| {
                    let k = runs.partition_point(|r| r.0 <= f as usize);
                    k > 0 && runs[k - 1].1 == slot
                });
                mesh_support_facets(world, &data)
            };
            if facets.is_empty() {
                continue;
            }
            match out.iter_mut().find(|(s, _)| *s == slot) {
                Some((_, f)) => f.extend(facets),
                None => out.push((slot, facets)),
            }
        }
    }
    out.sort_by_key(|(s, _)| *s);
    out
}

/// [`support_facets_by_slot`] for the plate's `objects` (their bed-space
/// meshes are made for the painted ones only).
#[must_use]
pub fn plate_support_facets(objects: &[Object]) -> Vec<(usize, SupportFacets)> {
    let painted: Vec<(&Object, WorldMesh)> = objects
        .iter()
        .filter(|o| o.has_support_paint())
        .map(|o| (o, o.world_mesh()))
        .collect();
    support_facets_by_slot(painted.iter().map(|(o, w)| (&w.mesh, &*o.support_paint, o.filaments.as_slice())))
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
