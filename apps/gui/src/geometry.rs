//! CPU-side geometry for the 3D view: the model, and the toolpaths as thin
//! boxes coloured by feature.

use nudl_engine::{Role, SlicedPrint};
use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;

use crate::render::Vertex;

/// The model's colour: Breadslicer's warm light grey (0.82, 0.82, 0.80).
const MODEL_COLOR: [u8; 4] = [209, 209, 204, 255];

/// Bambu Studio's preview colours by feature.
#[must_use]
pub(crate) fn role_color(role: Role) -> [u8; 4] {
    match role {
        Role::OuterWall => [255, 140, 20, 255],
        Role::InnerWall => [255, 214, 92, 255],
        Role::GapFill => [235, 235, 235, 255],
        Role::SparseInfill => [178, 52, 44, 255],
        Role::SolidInfill => [156, 82, 206, 255],
        Role::TopSurface => [235, 64, 64, 255],
        Role::BottomSurface => [104, 98, 210, 255],
        Role::Bridge => [70, 140, 200, 255],
        Role::Skirt | Role::Brim => [0, 150, 120, 255],
        #[allow(unreachable_patterns)]
        _ => [180, 180, 180, 255],
    }
}

/// Flag of a selected object, taken off the vertex alpha (see `fs_lit`).
pub(crate) const FLAG_SELECTED: u8 = 64;
/// Flag of an object off the printable area.
pub(crate) const FLAG_OUTSIDE: u8 = 128;

/// The plate's objects as one triangle list, each with its flags.
#[must_use]
pub(crate) fn plate_mesh(objects: &[(&IndexedMesh, u8)]) -> (Vec<Vertex>, Vec<u32>) {
    let nv: usize = objects.iter().map(|(m, _)| m.vertices().len()).sum();
    let nf: usize = objects.iter().map(|(m, _)| m.faces().len()).sum();
    let mut vertices = Vec::with_capacity(nv);
    let mut indices = Vec::with_capacity(nf * 3);
    for (mesh, flags) in objects {
        let base = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
        let mut color = MODEL_COLOR;
        color[3] = 255 - flags;
        vertices.par_extend(mesh.vertices().par_iter().map(|v| Vertex {
            pos: [v[0], v[1], v[2]],
            color,
        }));
        indices.par_extend(
            mesh.faces()
                .par_iter()
                .flat_map_iter(|t| t.vertices.map(|v| u32::try_from(usize::from(v)).unwrap_or(0) + base)),
        );
    }
    (vertices, indices)
}

/// The toolpaths as boxes: per segment the top face and the 2 sides
/// (8 vertices, 18 indices). Returns the vertices, the indices and the first
/// index of every layer (plus the end), so a layer range is one draw.
#[must_use]
pub(crate) fn toolpath_mesh(print: &SlicedPrint) -> (Vec<Vertex>, Vec<u32>, Vec<u32>) {
    // Build every layer in parallel, then concatenate with offsets.
    let per_layer: Vec<(Vec<Vertex>, Vec<u32>)> = print
        .layers
        .par_iter()
        .map(|layer| {
            let top = layer.print_z as f32;
            let bottom = (layer.print_z - layer.height) as f32 + 0.01;
            let mut v = Vec::new();
            let mut idx = Vec::new();
            for path in &layer.paths {
                let color = role_color(path.role);
                let half = (path.width as f32 * 0.5).max(0.05);
                let pts = &path.points;
                let n = pts.len();
                if n < 2 {
                    continue;
                }
                let segs = if path.closed { n } else { n - 1 };
                for i in 0..segs {
                    let a = pts[i];
                    let b = pts[(i + 1) % n];
                    let (ax, ay) = (nudl_geom_mm(a.x), nudl_geom_mm(a.y));
                    let (bx, by) = (nudl_geom_mm(b.x), nudl_geom_mm(b.y));
                    let (dx, dy) = (bx - ax, by - ay);
                    let len = (dx * dx + dy * dy).sqrt();
                    if len < 1e-4 {
                        continue;
                    }
                    let (nx, ny) = (-dy / len * half, dx / len * half);
                    let base = u32::try_from(v.len()).unwrap_or(u32::MAX);
                    for (x, y, z) in [
                        (ax + nx, ay + ny, top),
                        (bx + nx, by + ny, top),
                        (bx - nx, by - ny, top),
                        (ax - nx, ay - ny, top),
                        (ax + nx, ay + ny, bottom),
                        (bx + nx, by + ny, bottom),
                        (bx - nx, by - ny, bottom),
                        (ax - nx, ay - ny, bottom),
                    ] {
                        v.push(Vertex { pos: [x, y, z], color });
                    }
                    for k in [0, 1, 2, 0, 2, 3, 0, 4, 5, 0, 5, 1, 3, 2, 6, 3, 6, 7] {
                        idx.push(base + k);
                    }
                }
            }
            (v, idx)
        })
        .collect();
    let total_v: usize = per_layer.iter().map(|l| l.0.len()).sum();
    let total_i: usize = per_layer.iter().map(|l| l.1.len()).sum();
    let mut vertices = Vec::with_capacity(total_v);
    let mut indices = Vec::with_capacity(total_i);
    let mut starts = Vec::with_capacity(per_layer.len() + 1);
    for (v, idx) in per_layer {
        starts.push(u32::try_from(indices.len()).unwrap_or(u32::MAX));
        let base = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
        vertices.extend_from_slice(&v);
        indices.extend(idx.into_iter().map(|i| i + base));
    }
    starts.push(u32::try_from(indices.len()).unwrap_or(u32::MAX));
    (vertices, indices, starts)
}

#[inline]
fn nudl_geom_mm(v: i64) -> f32 {
    nudl_geom::unscaled(v) as f32
}
