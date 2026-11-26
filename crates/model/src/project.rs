//! Saving the plate as a 3MF project: each object's mesh as loaded, placed
//! by its build item's transform, with its painted supports as Bambu's
//! per-triangle `paint_supports` strings. Bambu Studio opens it with the
//! painting (it reads `paint_supports` from any 3MF and bakes a single
//! instance's transform into the mesh), and so does nudl.
//!
//! Only geometry and painting are written: no printer, filament or process
//! settings (nudl never reads them back either), and an object's filament
//! slots are not kept.

use std::fmt;
use std::io::Write;
use std::sync::Arc;

use sc_mesh_core::MeshMetadata;
use sc_mesh_core::transform::{AffineTransform3D, Transform3D};
use sc_scene::{LeafPayload, Scene, SceneMetadata};

use crate::Object;

/// Why the project could not be written.
#[derive(Debug)]
pub struct SaveError(String);

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SaveError {}

/// The plate as a 3MF scene: one build item per object.
///
/// # Errors
///
/// When an object cannot become a scene node (never for a loaded object).
pub fn project_scene(objects: &[Object]) -> Result<Scene, SaveError> {
    let err = |e: &dyn fmt::Display| SaveError(e.to_string());
    let mut scene = Scene::new();
    for o in objects {
        let mut mesh = (*o.mesh).clone();
        let mut meta = mesh.meta().clone().unwrap_or_default();
        meta.name = Some(o.name.clone());
        meta.declared_facet_normals = None;
        meta.support_paint = o.support_paint.strings();
        mesh.set_meta(Some(MeshMetadata { ..meta }));
        let a = o.world_affine();
        let linear = [0, 1, 2].map(|r| [a[r][0], a[r][1], a[r][2]]);
        let translation = [a[0][3], a[1][3], a[2][3]];
        let transform = Transform3D::Affine(AffineTransform3D::from_linear_and_translation(linear, translation));
        let name = Some(SceneMetadata {
            name: Some(o.name.clone()),
            comment: None,
        });
        let leaf = scene
            .add_leaf(name, transform, LeafPayload::Mesh(Arc::new(mesh)))
            .map_err(|e| err(&e))?;
        scene.add_root(leaf).map_err(|e| err(&e))?;
    }
    Ok(scene)
}

/// Writes the plate as a 3MF project to `out`.
///
/// # Errors
///
/// When the package cannot be built or written.
pub fn write_project(objects: &[Object], out: &mut impl Write) -> Result<(), SaveError> {
    let scene = project_scene(objects)?;
    sc_mesh_formats::threemf::write_threemf(&scene, out).map_err(|e| SaveError(e.to_string()))
}

/// Writes the plate as a 3MF project at `path` (through a temporary file,
/// so a failed save never leaves half a project).
///
/// # Errors
///
/// When the package cannot be built or the file written.
pub fn save_project(objects: &[Object], path: &std::path::Path) -> Result<(), SaveError> {
    let mut buf = Vec::new();
    write_project(objects, &mut buf)?;
    let tmp = path.with_extension("3mf.part");
    std::fs::write(&tmp, &buf).map_err(|e| SaveError(format!("{}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, path).map_err(|e| SaveError(format!("{}: {e}", path.display())))
}
