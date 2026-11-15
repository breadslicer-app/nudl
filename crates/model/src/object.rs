//! The objects on the plate and their placement.
//!
//! An [`Object`] keeps its mesh as loaded, centred on its own bounding box,
//! and a [`Placement`]: rotation, scale and where its footprint sits on the
//! bed. Like Bambu Studio (`ModelObject::ensure_on_bed`), an object always
//! rests on the bed: its lowest point is at Z = 0 whatever the rotation.

use std::path::Path;
use std::sync::Arc;

use rayon::prelude::*;
use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

use crate::LoadError;
use crate::vec3::{IDENTITY, M3, V3, mat_mul, mul};

/// Where and how an object stands on the bed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// Rotation, row-major.
    pub rotation: M3,
    /// Scale along the object's own axes, 1 = as loaded.
    pub scale: [f64; 3],
    /// Centre of the footprint (the XY bounding box) on the bed, mm.
    pub position: [f64; 2],
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            rotation: IDENTITY,
            scale: [1.0; 3],
            position: [128.0, 128.0],
        }
    }
}

impl Placement {
    /// The linear part: rotation after scale.
    #[must_use]
    pub fn linear(&self) -> M3 {
        let s = [
            [self.scale[0], 0.0, 0.0],
            [0.0, self.scale[1], 0.0],
            [0.0, 0.0, self.scale[2]],
        ];
        mat_mul(&self.rotation, &s)
    }

    /// Turns the object by `r` on top of its rotation.
    pub fn rotate(&mut self, r: &M3) {
        self.rotation = mat_mul(r, &self.rotation);
    }
}

/// One object on the plate.
#[derive(Clone, Debug)]
pub struct Object {
    pub name: String,
    /// The mesh, centred on its bounding box (object space).
    pub mesh: Arc<IndexedMesh>,
    pub placement: Placement,
}

/// The mesh of an object in bed space, and its bounds.
#[derive(Clone, Debug)]
pub struct WorldMesh {
    pub mesh: IndexedMesh,
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Object {
    /// An object from a mesh in any frame: the mesh is centred on its
    /// bounding box and the object placed with its footprint centred on
    /// `position`.
    #[must_use]
    pub fn new(name: String, mut mesh: IndexedMesh, position: [f64; 2]) -> Self {
        let (lo, hi) = crate::bounds(&mesh);
        let c = [0, 1, 2].map(|i| (lo[i] + hi[i]) / 2.0);
        for v in &mut mesh.vertices {
            for (i, ci) in c.iter().enumerate() {
                v[i] -= ci;
            }
        }
        Self {
            name,
            mesh: Arc::new(mesh),
            placement: Placement {
                position,
                ..Placement::default()
            },
        }
    }

    /// The vertices turned and scaled (object centre at the origin), in f64.
    #[must_use]
    pub fn linear_points(&self) -> Vec<V3> {
        let m = self.placement.linear();
        self.mesh
            .vertices()
            .par_iter()
            .with_min_len(4096)
            .map(|v| mul(&m, [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])]))
            .collect()
    }

    /// The offset that puts the turned and scaled points on the bed: the
    /// footprint centred on `position`, the lowest point at Z = 0.
    fn offset_for(&self, pts: &[V3]) -> ([f64; 3], [f64; 3], [f64; 3]) {
        let (lo, hi) = bounds_of(pts);
        let off = [
            self.placement.position[0] - (lo[0] + hi[0]) / 2.0,
            self.placement.position[1] - (lo[1] + hi[1]) / 2.0,
            -lo[2],
        ];
        let min = [lo[0] + off[0], lo[1] + off[1], 0.0];
        let max = [hi[0] + off[0], hi[1] + off[1], hi[2] + off[2]];
        (off, min, max)
    }

    /// The object's mesh in bed space.
    #[must_use]
    pub fn world_mesh(&self) -> WorldMesh {
        let pts = self.linear_points();
        let (off, min, max) = self.offset_for(&pts);
        let vertices = pts
            .par_iter()
            .with_min_len(4096)
            .map(|p| {
                Vertex::new([
                    (p[0] + off[0]) as f32,
                    (p[1] + off[1]) as f32,
                    (p[2] + off[2]) as f32,
                ])
            })
            .collect();
        WorldMesh {
            mesh: IndexedMesh::new(None, vertices, self.mesh.faces().to_vec()),
            min,
            max,
        }
    }

    /// Bounds in bed space: `(min, max)`.
    #[must_use]
    pub fn world_bounds(&self) -> ([f64; 3], [f64; 3]) {
        let pts = self.linear_points();
        let (_, min, max) = self.offset_for(&pts);
        (min, max)
    }

    /// Size in bed space (X, Y, Z), mm.
    #[must_use]
    pub fn size(&self) -> [f64; 3] {
        let (lo, hi) = self.world_bounds();
        [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]
    }

    /// Size of the mesh as loaded (scale 1, no rotation), mm.
    #[must_use]
    pub fn raw_size(&self) -> [f64; 3] {
        let (lo, hi) = crate::bounds(&self.mesh);
        [0, 1, 2].map(|i| f64::from(hi[i] - lo[i]))
    }

    /// The footprint's convex hull in bed space, counter-clockwise, mm.
    #[must_use]
    pub fn footprint(&self) -> Vec<[f64; 2]> {
        let pts = self.linear_points();
        let (off, _, _) = self.offset_for(&pts);
        crate::hull::hull_2d(pts.iter().map(|p| [p[0] + off[0], p[1] + off[1]]).collect())
    }

    /// Turns the object so its best side is down (Bambu's auto-orient), with
    /// `overhang_deg` the support threshold angle. Returns whether it turned.
    pub fn auto_orient(&mut self, overhang_deg: f64) -> bool {
        let pts = self.linear_points();
        let faces: Vec<[u32; 3]> = self
            .mesh
            .faces()
            .iter()
            .map(|t| t.vertices.map(|v| u32::try_from(usize::from(v)).unwrap_or(0)))
            .collect();
        let up = crate::orient::best_up(&pts, &faces, overhang_deg);
        if (up[2] - 1.0).abs() < 1e-9 {
            return false;
        }
        let r = crate::vec3::rotation_between(up, [0.0, 0.0, 1.0]);
        self.placement.rotate(&r);
        true
    }

    /// Turns the object so the face with bed-space normal `normal` lies on
    /// the bed (Bambu's "lay on face").
    pub fn lay_on_face(&mut self, normal: [f64; 3]) {
        let r = crate::vec3::rotation_between(normal, [0.0, 0.0, -1.0]);
        self.placement.rotate(&r);
    }
}

fn bounds_of(pts: &[V3]) -> ([f64; 3], [f64; 3]) {
    pts.par_iter()
        .with_min_len(8192)
        .fold(
            || ([f64::MAX; 3], [f64::MIN; 3]),
            |(mut lo, mut hi), p| {
                for i in 0..3 {
                    lo[i] = lo[i].min(p[i]);
                    hi[i] = hi[i].max(p[i]);
                }
                (lo, hi)
            },
        )
        .reduce(
            || ([f64::MAX; 3], [f64::MIN; 3]),
            |a, b| {
                (
                    [0, 1, 2].map(|i| a.0[i].min(b.0[i])),
                    [0, 1, 2].map(|i| a.1[i].max(b.1[i])),
                )
            },
        )
}

/// Merges meshes (the objects' bed-space meshes) into one, for the slicer.
#[must_use]
pub fn merge<'a>(meshes: impl IntoIterator<Item = &'a IndexedMesh>) -> IndexedMesh {
    let meshes: Vec<&IndexedMesh> = meshes.into_iter().collect();
    let nv: usize = meshes.iter().map(|m| m.vertices().len()).sum();
    let nf: usize = meshes.iter().map(|m| m.faces().len()).sum();
    let mut vertices = Vec::with_capacity(nv);
    let mut faces = Vec::with_capacity(nf);
    for m in meshes {
        let base = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
        vertices.extend_from_slice(m.vertices());
        faces.extend(m.faces().iter().map(|t| {
            let [a, b, c] = t.vertices.map(|v| u32::try_from(usize::from(v)).unwrap_or(0).saturating_add(base));
            IndexedTriangle::from_raw_indices([a, b, c])
        }));
    }
    IndexedMesh::new(None, vertices, faces)
}

/// Loads `path` (STL, OBJ or 3MF) as objects: one per top-level object of
/// the file (a 3MF's build items; an STL is one object), each centred on
/// `center` for now (arrange spreads them). The parts of an object are
/// merged. Geometry only: a 3MF's printer, filament and process settings are
/// never read.
///
/// # Errors
///
/// When the file cannot be read or parsed, or holds no triangles.
pub fn load_objects(path: &Path, center: [f64; 2]) -> Result<Vec<Object>, LoadError> {
    let err = |e: &dyn std::fmt::Display| LoadError(format!("{}: {e}", path.display()));
    let loaded = sc_mesh_formats::load_mesh_from_path(path, None, None).map_err(|e| err(&e))?;
    let graph = &loaded.graph;
    let leaves = sc_sl1cer::sliceable_leaves(graph).map_err(|e| err(&e))?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("modelo")
        .to_owned();

    // Group the leaves by the top-level node they hang from. A file whose
    // only root is a group (a 3MF's build) has its objects one level down.
    let mut tops: Vec<sc_scene::NodeId> = graph.roots().to_vec();
    while let [only] = tops[..]
        && let Some(sc_scene::NodeKind::Group { children }) = graph.node(only).map(|n| &n.kind)
        && !children.is_empty()
    {
        tops.clone_from(children);
    }
    let mut groups: Vec<(Option<String>, Vec<sc_scene::NodeId>)> = Vec::new();
    for &root in &tops {
        let mut under = Vec::new();
        collect_leaves(graph, root, &leaves, &mut under);
        if under.is_empty() {
            continue;
        }
        // The node's name, else the mesh's (where 3MF and OBJ readers put
        // the object's name).
        let name = graph
            .node(root)
            .and_then(|n| n.meta.as_ref())
            .and_then(|m| m.name.clone())
            .or_else(|| {
                under.iter().find_map(|&leaf| {
                    graph
                        .mesh_at_leaf(leaf)
                        .ok()
                        .and_then(|m| m.meta.as_ref())
                        .and_then(|m| m.name.clone())
                })
            })
            .filter(|n| !n.trim().is_empty());
        groups.push((name, under));
    }
    if groups.is_empty() {
        groups.push((None, leaves.clone()));
    }

    let many = groups.len() > 1;
    let mut objects = Vec::new();
    for (i, (name, ids)) in groups.into_iter().enumerate() {
        let mut parts = Vec::new();
        for leaf in ids {
            parts.push(sc_scene::bake::bake_leaf_to_world(graph, leaf).map_err(|e| err(&e))?);
        }
        let mesh = merge(&parts);
        if mesh.vertices().is_empty() {
            continue;
        }
        let name = name.unwrap_or_else(|| if many { format!("{stem} {}", i + 1) } else { stem.clone() });
        // Keep the file's own layout (a 3MF of several objects): the object
        // starts where it was, relative to the group; the caller recentres
        // or arranges.
        let (lo, hi) = crate::bounds(&mesh);
        let at = [
            f64::from(lo[0] + hi[0]) / 2.0,
            f64::from(lo[1] + hi[1]) / 2.0,
        ];
        objects.push(Object::new(name, mesh, at));
    }
    if objects.is_empty() {
        return Err(err(&"no triangles"));
    }
    // Move the group so its footprint is centred on `center`.
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for o in &objects {
        let (a, b) = o.world_bounds();
        for k in 0..2 {
            lo[k] = lo[k].min(a[k]);
            hi[k] = hi[k].max(b[k]);
        }
    }
    let shift = [center[0] - (lo[0] + hi[0]) / 2.0, center[1] - (lo[1] + hi[1]) / 2.0];
    for o in &mut objects {
        o.placement.position[0] += shift[0];
        o.placement.position[1] += shift[1];
    }
    Ok(objects)
}

fn collect_leaves(
    graph: &sc_scene::Scene,
    id: sc_scene::NodeId,
    leaves: &[sc_scene::NodeId],
    out: &mut Vec<sc_scene::NodeId>,
) {
    if leaves.contains(&id) {
        out.push(id);
        return;
    }
    let Some(node) = graph.node(id) else { return };
    if let sc_scene::NodeKind::Group { children } | sc_scene::NodeKind::Csg { children, .. } = &node.kind {
        for &c in children {
            collect_leaves(graph, c, leaves, out);
        }
    }
}
