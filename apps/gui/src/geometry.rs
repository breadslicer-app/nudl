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

/// The zonal infill's pre-roof lines (sparse infill with its own speed
/// limit): a lighter red than the core, so they read as part of the infill.
const PREROOF_COLOR: [u8; 4] = [236, 128, 96, 255];

/// A path's colour by feature.
fn path_color(path: &nudl_engine::ExtrusionPath) -> [u8; 4] {
    if path.role == Role::SparseInfill && path.speed_cap > 0.0 { PREROOF_COLOR } else { role_color(path.role) }
}

/// Flag of a selected object, taken off the vertex alpha (see `fs_lit`).
pub(crate) const FLAG_SELECTED: u8 = 64;
/// Flag of an object off the printable area.
pub(crate) const FLAG_OUTSIDE: u8 = 128;
/// Flag of an object on another plate than the active one (dimmed).
pub(crate) const FLAG_OTHER_PLATE: u8 = 32;

/// The model's colour with `flags` in its alpha.
#[must_use]
pub(crate) fn model_color(flags: u8) -> [u8; 4] {
    let mut c = MODEL_COLOR;
    c[3] = 255 - flags;
    c
}

/// The transform an object is drawn with: from its mesh (as loaded) to its
/// bed-space mesh `world`, slid by `slide` (mm). The offset is the one
/// `Object::world_mesh` put its first vertex at, so the drawn object lies
/// exactly on its picking mesh without walking all its vertices.
#[must_use]
pub(crate) fn instance_affine(o: &nudl_model::Object, world: &nudl_model::WorldMesh, slide: [f32; 3]) -> [[f32; 4]; 3] {
    let m = o.placement.linear();
    let (Some(v), Some(w)) = (o.mesh.vertices().first(), world.mesh.vertices().first()) else {
        return [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
    };
    let v = [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])];
    [0, 1, 2].map(|r| {
        let moved = m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2];
        let off = f64::from(w[r]) - moved + f64::from(slide[r]);
        [m[r][0] as f32, m[r][1] as f32, m[r][2] as f32, off as f32]
    })
}

/// Every object's bed-space mesh in one vertex and index list: what the view
/// uploaded on every change before it drew instances (for `--screenshot`'s
/// measurement only).
#[must_use]
pub(crate) fn merged_for_bench(world: &[std::sync::Arc<nudl_model::WorldMesh>]) -> (Vec<Vertex>, Vec<u32>) {
    let nv: usize = world.iter().map(|w| w.mesh.vertices().len()).sum();
    let nf: usize = world.iter().map(|w| w.mesh.faces().len()).sum();
    let mut vertices = Vec::with_capacity(nv);
    let mut indices = Vec::with_capacity(nf * 3);
    for w in world {
        let base = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
        vertices.par_extend(w.mesh.vertices().par_iter().map(|v| Vertex {
            pos: [v[0], v[1], v[2]],
            color: MODEL_COLOR,
        }));
        indices.par_extend(
            w.mesh
                .faces()
                .par_iter()
                .flat_map_iter(|t| t.vertices.map(|v| u32::try_from(usize::from(v)).unwrap_or(0) + base)),
        );
    }
    (vertices, indices)
}

/// Bambu's colours for the parts that do not print (`GLVolume`'s
/// `MODEL_MIDIFIER_COL`, `MODEL_NEGTIVE_COL`, `SUPPORT_ENFORCER_COL`,
/// `SUPPORT_BLOCKER_COL`), alpha included: they are drawn see-through.
#[must_use]
pub(crate) fn volume_color(kind: nudl_model::VolumeKind) -> [u8; 4] {
    use nudl_model::VolumeKind;
    match kind {
        VolumeKind::Modifier => [255, 255, 0, 153],
        VolumeKind::Negative => [77, 77, 77, 102],
        VolumeKind::SupportEnforcer => [77, 77, 255, 102],
        VolumeKind::SupportBlocker => [255, 77, 77, 102],
        VolumeKind::Part => MODEL_COLOR,
    }
}

/// The plate's volumes (bed space) as one triangle list in their colours.
#[must_use]
pub(crate) fn volumes_mesh(volumes: &[(&IndexedMesh, nudl_model::VolumeKind)]) -> (Vec<Vertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (mesh, kind) in volumes {
        let base = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
        let color = volume_color(*kind);
        vertices.extend(mesh.vertices().iter().map(|v| Vertex { pos: [v[0], v[1], v[2]], color }));
        indices.extend(
            mesh.faces()
                .iter()
                .flat_map(|t| t.vertices.map(|v| u32::try_from(usize::from(v)).unwrap_or(0) + base)),
        );
    }
    (vertices, indices)
}

/// The toolpaths as boxes: per segment the top face and the 2 sides
/// (8 vertices, 18 indices). Returns the vertices, the indices and the first
/// index of every layer (plus the end), so a layer range is one draw.
#[must_use]
/// `by_filament`: colour by filament slot instead of by feature (the plan
/// and the slot colours). `tower`: the prime tower's rectangle `(x0, y0,
/// x1, y1)`, mm, and its last layer, drawn as its walls.
pub(crate) fn toolpath_mesh(
    print: &SlicedPrint,
    by_filament: Option<(&nudl_gcode::multi::ToolPlan, &[[u8; 4]])>,
    tower: Option<(f64, f64, f64, f64, usize)>,
) -> (Vec<Vertex>, Vec<u32>, Vec<u32>) {
    // Build every layer in parallel, then concatenate with offsets.
    let per_layer: Vec<(Vec<Vertex>, Vec<u32>)> = print
        .layers
        .par_iter()
        .enumerate()
        .map(|(li, layer)| {
            let top = layer.print_z as f32;
            let bottom = (layer.print_z - layer.height) as f32 + 0.01;
            let mut v = Vec::new();
            let mut idx = Vec::new();
            let runs = by_filament.and_then(|(plan, _)| plan.runs.get(li));
            let mut tower_paths = Vec::new();
            if let Some((x0, y0, x1, y1, last)) = tower
                && li <= last
            {
                let p = |x: f64, y: f64| nudl_geom::point_mm(x, y);
                tower_paths.push(nudl_engine::ExtrusionPath {
                    role: Role::Skirt,
                    points: vec![p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)],
                    closed: true,
                    width: 0.5,
                    height: layer.height,
                    speed_cap: 0.0,
                });
            }
            for (pi, path) in layer.paths.iter().chain(&tower_paths).enumerate() {
                let color = match (by_filament, runs) {
                    (Some((_, colours)), Some(runs)) if pi < layer.paths.len() => runs
                        .iter()
                        .rev()
                        .find(|r| r.0 <= pi)
                        .and_then(|r| colours.get(r.1))
                        .copied()
                        .unwrap_or_else(|| role_color(path.role)),
                    _ if pi >= layer.paths.len() => TOWER_COLOR,
                    _ => path_color(path),
                };
                let half = (path.width as f32 * 0.5).max(0.05);
                // Objects with their own layer height share a layer with
                // the others (#60): each path is as thick as it prints. A
                // bridge's thread is round (`width == height`): the layer's.
                let bottom = if (path.height - layer.height).abs() > 1e-9 && (path.width - path.height).abs() > 1e-9 {
                    (layer.print_z - path.height) as f32 + 0.01
                } else {
                    bottom
                };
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

/// What one segment of [`toolpath_mesh`] takes: 8 vertices and 18
/// indices, bytes.
const SEGMENT_BYTES: u64 = 8 * size_of::<Vertex>() as u64 + 18 * 4;

/// What [`toolpath_mesh`] of `print` (with the tower `tower`) takes, its
/// vertices and indices in bytes, counted without building it: the same
/// segments, the same ones skipped. Whether a preview fits on the GPU.
#[must_use]
pub(crate) fn toolpath_mesh_bytes(print: &SlicedPrint, tower: Option<(f64, f64, f64, f64, usize)>) -> u64 {
    let segments = |pts: &[nudl_geom::Point], closed: bool| -> u64 {
        let n = pts.len();
        if n < 2 {
            return 0;
        }
        let segs = if closed { n } else { n - 1 };
        (0..segs)
            .filter(|&i| {
                let (a, b) = (pts[i], pts[(i + 1) % n]);
                let (dx, dy) = (nudl_geom_mm(b.x) - nudl_geom_mm(a.x), nudl_geom_mm(b.y) - nudl_geom_mm(a.y));
                (dx * dx + dy * dy).sqrt() >= 1e-4
            })
            .count() as u64
    };
    let count: u64 = print
        .layers
        .par_iter()
        .enumerate()
        .map(|(li, layer)| {
            let mut n: u64 = layer.paths.iter().map(|p| segments(&p.points, p.closed)).sum();
            if let Some((x0, y0, x1, y1, last)) = tower
                && li <= last
            {
                let p = |x: f64, y: f64| nudl_geom::point_mm(x, y);
                n += segments(&[p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)], true);
            }
            n
        })
        .sum();
    count * SEGMENT_BYTES
}

/// The prime tower in the preview.
const TOWER_COLOR: [u8; 4] = [140, 150, 160, 255];

#[inline]
fn nudl_geom_mm(v: i64) -> f32 {
    nudl_geom::unscaled(v) as f32
}

/// A box from `lo` to `hi`, mm (the prime tower on the plate).
#[must_use]
pub(crate) fn cuboid(lo: [f64; 3], hi: [f64; 3]) -> IndexedMesh {
    let v = |x: f64, y: f64, z: f64| sc_mesh_core::Vertex::new([x as f32, y as f32, z as f32]);
    let vertices = vec![
        v(lo[0], lo[1], lo[2]),
        v(hi[0], lo[1], lo[2]),
        v(hi[0], hi[1], lo[2]),
        v(lo[0], hi[1], lo[2]),
        v(lo[0], lo[1], hi[2]),
        v(hi[0], lo[1], hi[2]),
        v(hi[0], hi[1], hi[2]),
        v(lo[0], hi[1], hi[2]),
    ];
    let faces = [
        [0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4],
        [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7],
    ]
    .iter()
    .map(|&f| sc_mesh_core::IndexedTriangle::from_raw_indices(f))
    .collect();
    IndexedMesh::new(None, vertices, faces)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The preview's size counted without building it is what it takes,
    /// with the tower and a segment too short to draw.
    #[test]
    fn the_preview_size_is_counted_exactly() {
        let g = "; CHANGE_LAYER
; Z_HEIGHT: 0.2
; LAYER_HEIGHT: 0.2
; FEATURE: Outer wall
; LINE_WIDTH: 0.42
G1 X0 Y0
G1 X10 Y0 E0.5
G1 X10 Y0.00001 E0.001
G1 X10 Y10 E0.5
; CHANGE_LAYER
; Z_HEIGHT: 0.4
; LAYER_HEIGHT: 0.2
G1 X20 Y10 E0.5
G1 X20 Y20 E0.5
";
        let print = crate::sliced::toolpaths(g);
        for tower in [None, Some((30.0, 30.0, 40.0, 40.0, 0))] {
            let (v, i, _) = toolpath_mesh(&print, None, tower);
            let built = (size_of_val(v.as_slice()) + size_of_val(i.as_slice())) as u64;
            assert!(built > 0);
            assert_eq!(toolpath_mesh_bytes(&print, tower), built, "tower {tower:?}");
        }
    }
}
