//! The objects on the plate and their placement.
//!
//! An [`Object`] keeps its mesh as loaded, centred on its own bounding box,
//! and a [`Placement`]: rotation, scale and where its footprint sits on the
//! bed. Like Bambu Studio (`ModelObject::ensure_on_bed`), an object always
//! rests on the bed: its lowest point is at Z = 0 whatever the rotation.

use std::path::Path;
use std::sync::Arc;

use nudl_paint::PaintData;
use rayon::prelude::*;
use sc_mesh_core::transform::{AffineTransform3D, Transform3D};
use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

use crate::LoadError;
use crate::volumes::{BedShape, BedVolume, LayerRange, Settings, Volume, VolumeKind, has_region_settings, settings_regions};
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
    /// Which filament slot (0-based) prints which faces: `(first face,
    /// slot)` runs in face order, from face 0. One run for a one-filament
    /// object.
    pub filaments: Vec<(usize, usize)>,
    /// Painted support enforcers and blockers on the mesh's faces (Bambu's
    /// `paint_supports`, edited with a `nudl_paint::TriangleSelector` on
    /// `mesh`). Empty when nothing is painted.
    pub support_paint: Arc<PaintData>,
    /// Painted fuzzy skin on the mesh's faces (Bambu's `paint_fuzzy_skin`,
    /// state 1 painted). Empty when nothing is painted.
    pub fuzzy_paint: Arc<PaintData>,
    /// Its parts that do not print (Bambu's modifiers, negative volumes,
    /// support enforcers and blockers), in file order and in the same frame
    /// as `mesh`.
    pub volumes: Arc<Vec<Volume>>,
    /// The object's own settings (`model_settings.config`), as written.
    pub settings: Arc<Settings>,
    /// Its layer range settings (`layer_config_ranges.xml`).
    pub layer_ranges: Arc<Vec<LayerRange>>,
    /// Its variable layer height profile (Bambu's
    /// `ModelObject::layer_height_profile`, `Metadata/layer_heights_profile.txt`):
    /// `z, h` pairs from its bottom; empty when none.
    pub layer_height_profile: Arc<Vec<f64>>,
    /// What the repair on opening changed in its mesh, when it had errors
    /// ([`crate::repair_for_slicing`]).
    pub repaired: Option<crate::Repaired>,
    /// Its 3MF placed brim ears (printed as an outer brim).
    pub brim_ears: bool,
    /// Where it stands in the `.bread` file it came from, for saving back.
    pub bread: Option<Arc<crate::bread::BreadLink>>,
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
            filaments: vec![(0, 0)],
            support_paint: Arc::default(),
            fuzzy_paint: Arc::default(),
            volumes: Arc::default(),
            settings: Arc::default(),
            layer_ranges: Arc::default(),
            layer_height_profile: Arc::default(),
            repaired: None,
            brim_ears: false,
            bread: None,
        }
    }

    /// Whether the object has volumes or settings that change how it
    /// slices (see [`Self::bed_volumes`]).
    #[must_use]
    pub fn has_volumes(&self) -> bool {
        !self.volumes.is_empty() || has_region_settings(&self.settings) || !self.layer_ranges.is_empty()
    }

    /// The object's non-printing volumes and settings regions in bed space,
    /// in Bambu's order: its own settings, its layer ranges, then its
    /// volumes in file order. Empty when it has none.
    #[must_use]
    pub fn bed_volumes(&self) -> Vec<BedVolume> {
        if !self.has_volumes() {
            return Vec::new();
        }
        let pts = self.linear_points();
        let (off, min, max) = self.offset_for(&pts);
        let m = self.placement.linear();
        let hull = crate::hull::hull_2d(pts.iter().map(|p| [p[0] + off[0], p[1] + off[1]]).collect());
        let mut out = settings_regions(&hull, min[2], max[2], &self.settings, &self.layer_ranges);
        for v in self.volumes.iter() {
            let vertices = v
                .mesh
                .vertices()
                .iter()
                .map(|p| {
                    let q = mul(&m, [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]);
                    Vertex::new([(q[0] + off[0]) as f32, (q[1] + off[1]) as f32, (q[2] + off[2]) as f32])
                })
                .collect();
            out.push(BedVolume {
                kind: v.kind,
                shape: BedShape::Mesh(IndexedMesh::new(None, vertices, v.mesh.faces().to_vec())),
                settings: Arc::clone(&v.settings),
                name: v.name.clone(),
            });
        }
        out
    }

    /// Whether the object has painted supports.
    #[must_use]
    pub fn has_support_paint(&self) -> bool {
        !self.support_paint.is_empty()
    }

    /// Whether the object has painted fuzzy skin.
    #[must_use]
    pub fn has_fuzzy_paint(&self) -> bool {
        !self.fuzzy_paint.is_empty()
    }



    /// Prints the whole object with slot `slot`.
    pub fn set_filament(&mut self, slot: usize) {
        self.filaments = vec![(0, slot)];
    }

    /// The slots the object uses, ascending.
    #[must_use]
    pub fn slots(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.filaments.iter().map(|&(_, s)| s).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// The object's slot: its first part's.
    #[must_use]
    pub fn slot(&self) -> usize {
        self.filaments.first().map_or(0, |&(_, s)| s)
    }

    /// Slots past `count` fall back to the last one (a project with more
    /// filaments than the user has slots).
    pub fn clamp_slots(&mut self, count: usize) {
        let max = count.max(1) - 1;
        for r in &mut self.filaments {
            r.1 = r.1.min(max);
        }
    }

    /// The bed-space mesh of each slot the object uses.
    #[must_use]
    pub fn world_meshes_by_slot(&self) -> Vec<(usize, IndexedMesh)> {
        split_by_slot(&self.world_mesh().mesh, &self.filaments)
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

    /// The transform from `mesh` to bed space, row-major 3 x 4 (rotation
    /// and scale, then the offset that puts the object on the bed): what
    /// [`Self::world_mesh`] applies, and the `trafo` painting brushes take.
    #[must_use]
    pub fn world_affine(&self) -> [[f64; 4]; 3] {
        let pts = self.linear_points();
        let (off, _, _) = self.offset_for(&pts);
        let m = self.placement.linear();
        [0, 1, 2].map(|r| [m[r][0], m[r][1], m[r][2], off[r]])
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

    /// Bambu's arrange on a bed slinger (`align_to_y_axis`, on for the A1's
    /// `printer_structure` i3): an object whose footprint's smallest
    /// bounding box is more than 10% longer one way is turned about Z so
    /// the long side runs along Y, the axis the bed moves on. Returns
    /// whether it turned.
    pub fn align_to_y_axis(&mut self) -> bool {
        let hull = self.footprint();
        let n = hull.len();
        if n < 3 {
            return false;
        }
        // Smallest-area box over the hull's edge directions (rotating calipers).
        let mut best: Option<(f64, f64, f64, f64)> = None; // (area, angle, w along edge, h)
        for i in 0..n {
            let (a, b) = (hull[i], hull[(i + 1) % n]);
            let ang = (b[1] - a[1]).atan2(b[0] - a[0]);
            let (c, s) = (ang.cos(), ang.sin());
            let (mut u0, mut u1, mut v0, mut v1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
            for p in &hull {
                let u = p[0] * c + p[1] * s;
                let v = -p[0] * s + p[1] * c;
                u0 = u0.min(u);
                u1 = u1.max(u);
                v0 = v0.min(v);
                v1 = v1.max(v);
            }
            let (w, h) = (u1 - u0, v1 - v0);
            if best.is_none_or(|bb| w * h < bb.0 - 1e-9) {
                best = Some((w * h, ang, w, h));
            }
        }
        let Some((_, ang, w, h)) = best else { return false };
        if !(w > h * 1.1 || h > w * 1.1) {
            return false;
        }
        // The long side's direction, then the turn that lays it on Y.
        let long = if w >= h { ang } else { ang + std::f64::consts::FRAC_PI_2 };
        let mut turn = std::f64::consts::FRAC_PI_2 - long;
        // The smallest equivalent turn (a box is the same every half turn).
        turn = (turn + std::f64::consts::FRAC_PI_2).rem_euclid(std::f64::consts::PI) - std::f64::consts::FRAC_PI_2;
        if turn.abs() < 1e-3 {
            return false;
        }
        let (c, s) = (turn.cos(), turn.sin());
        self.placement.rotate(&[[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]);
        true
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
    load_objects_noted(path, center).map(|(objects, _)| objects)
}

/// [`load_objects`], also giving what to tell the user about what was left
/// out or changed (English: a `.bread` file's, see [`crate::bread`]).
/// Meshes with errors are repaired as they load ([`Object::repaired`]; the
/// notes do not tell it, [`repair_notes`] does).
///
/// # Errors
///
/// As [`load_objects`].
pub fn load_objects_noted(path: &Path, center: [f64; 2]) -> Result<(Vec<Object>, Vec<String>), LoadError> {
    if crate::bread::is_bread_file(path) {
        return crate::bread::load_bread(path, center).map(|l| (l.objects, l.notes));
    }
    load_mesh_objects(path, Some(center)).map(|(objects, _)| (objects, Vec::new()))
}

/// The objects of a mesh file, each with the index of its file object (a
/// 3MF's build item); centred together on `center`, or where the file has
/// them when `None`.
pub(crate) fn load_mesh_objects(path: &Path, center: Option<[f64; 2]>) -> Result<(Vec<Object>, Vec<usize>), LoadError> {
    let err = |e: &dyn std::fmt::Display| LoadError(format!("{}: {e}", path.display()));
    let loaded = sc_mesh_formats::load_mesh_from_path(path, None, None).map_err(|e| err(&e))?;
    let graph = &loaded.graph;
    let leaves = sc_sl1cer::sliceable_leaves(graph).map_err(|e| err(&e))?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model")
        .to_owned();

    // Group the leaves by the top-level node they hang from. A file whose
    // only root is a group (a 3MF's build) has its objects one level down.
    let project = crate::is_project_file(path);
    let file_filaments = if project { crate::filaments::read_3mf_filaments(path) } else { None };
    let file_settings = if project { crate::volumes::read_3mf_settings(path) } else { None };
    let ear_objects = if project { crate::brim_ear_objects(path) } else { Vec::new() };
    let groups = object_groups(graph, &leaves, file_settings.as_ref().map(Vec::len));

    let many = groups.len() > 1;
    let mut objects = Vec::new();
    let mut items = Vec::new();
    for (i, (name, ids)) in groups.into_iter().enumerate() {
        let settings = file_settings.as_ref().and_then(|f| f.get(i));
        let kinds = crate::volumes::part_kinds(settings, ids.len());
        let printed: Vec<sc_scene::NodeId> =
            ids.iter().zip(&kinds).filter(|(_, k)| **k == VolumeKind::Part).map(|(&id, _)| id).collect();
        let mut paint = crate::leaves_support_paint(graph, &printed);
        let mut fuzzy = crate::leaves_fuzzy_paint(graph, &printed);
        let mut parts = Vec::new();
        let mut volumes = Vec::new();
        let mut repaired: Option<crate::Repaired> = None;
        // Baked about the object's own place (its first part's X and Y, in
        // f64), so its mesh keeps the same precision wherever it stands in
        // the file: a far plate of a Bambu project lies hundreds of mm out.
        let anchor = ids
            .first()
            .and_then(|&l| graph.world_transform_of(l).ok())
            .map_or([0.0; 2], |t| match t {
                Transform3D::Affine(a) => [a.translation()[0], a.translation()[1]],
                Transform3D::Identity => [0.0; 2],
            });
        for (k, (&leaf, &kind)) in ids.iter().zip(&kinds).enumerate() {
            let world = match graph.world_transform_of(leaf).map_err(|e| err(&e))? {
                Transform3D::Affine(a) => {
                    let t = a.translation();
                    Transform3D::Affine(AffineTransform3D::from_linear_and_translation(*a.linear(), [t[0] - anchor[0], t[1] - anchor[1], t[2]]))
                }
                Transform3D::Identity if anchor != [0.0; 2] => {
                    let id = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
                    Transform3D::Affine(AffineTransform3D::from_linear_and_translation(id, [-anchor[0], -anchor[1], 0.0]))
                }
                Transform3D::Identity => Transform3D::Identity,
            };
            let source = graph.mesh_at_leaf(leaf).map_err(|e| err(&e))?;
            let mut mesh = sc_scene::bake::bake_mesh_to_world(source, &world).map_err(|e| err(&e))?;
            // Paint or per-face filaments (a part given as a triangle range)
            // hang on the faces: a repair that changes them is never quiet.
            // A Bambu 3MF lists every object's filament: that alone is not.
            let keyed = !paint.is_empty()
                || !fuzzy.is_empty()
                || file_filaments.as_ref().and_then(|f| f.get(i)).is_some_and(|f| f.parts.iter().any(|p| p.triangles.is_some()));
            if let Some(r) = crate::repair_for_slicing_keyed(&mut mesh, keyed) {
                match &mut repaired {
                    Some(all) => all.add(&r),
                    none => *none = Some(r),
                }
            }
            if kind == VolumeKind::Part {
                parts.push(mesh);
            } else {
                let part = settings.and_then(|s| s.parts.get(k));
                volumes.push(Volume {
                    kind,
                    mesh: Arc::new(mesh),
                    settings: Arc::new(part.map(|p| p.settings.clone()).unwrap_or_default()),
                    name: part.map(|p| p.name.clone()).unwrap_or_default(),
                });
            }
        }
        // The filaments of the printed parts only.
        let runs = file_filaments.as_ref().and_then(|f| f.get(i)).map(|f| {
            let mut f = f.clone();
            if f.parts.len() == kinds.len() && kinds.iter().any(|k| *k != VolumeKind::Part) {
                f.parts = f.parts.into_iter().zip(&kinds).filter(|(_, k)| **k == VolumeKind::Part).map(|(p, _)| p).collect();
            }
            filament_runs(&f, &parts)
        });
        let mesh = merge(&parts);
        if mesh.vertices().is_empty() {
            continue;
        }
        // The name Bambu Studio lists the object by, else the node's.
        let name = settings
            .and_then(|s| s.name.clone())
            .or(name)
            .unwrap_or_else(|| if many { format!("{stem} {}", i + 1) } else { stem.clone() });
        // Keep the file's own layout (a 3MF of several objects): the object
        // starts where it was, relative to the group; the caller recentres
        // or arranges.
        let (lo, hi) = crate::bounds(&mesh);
        let at = [
            anchor[0] + f64::from(lo[0] + hi[0]) / 2.0,
            anchor[1] + f64::from(lo[1] + hi[1]) / 2.0,
        ];
        // The volumes move with the mesh, which `Object::new` centres.
        let c = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
        for v in &mut volumes {
            for p in &mut Arc::make_mut(&mut v.mesh).vertices {
                for (k, ck) in c.iter().enumerate() {
                    p[k] -= ck;
                }
            }
        }
        let mut object = Object::new(name, mesh, at);
        if let Some(runs) = runs {
            object.filaments = runs;
        }
        // Paint is per face: a repair that changed the faces drops it.
        if repaired.as_ref().is_some_and(|r| r.rebuilt) {
            paint = PaintData::default();
            fuzzy = PaintData::default();
        }
        object.support_paint = Arc::new(paint);
        object.fuzzy_paint = Arc::new(fuzzy);
        object.volumes = Arc::new(volumes);
        object.repaired = repaired;
        object.brim_ears = ear_objects.contains(&i);
        if let Some(s) = settings {
            object.settings = Arc::new(s.settings.clone());
            object.layer_ranges = Arc::new(s.layer_ranges.clone());
            object.layer_height_profile = Arc::new(s.layer_height_profile.clone());
        }
        objects.push(object);
        items.push(i);
    }
    if objects.is_empty() {
        return Err(err(&"no triangles"));
    }
    if let Some(center) = center {
        centre_group(&mut objects, center);
    }
    Ok((objects, items))
}

/// What to tell about the objects whose mesh was repaired on opening
/// (English).
#[must_use]
pub fn repair_notes(objects: &[Object]) -> Vec<String> {
    objects.iter().filter_map(|o| o.repaired.as_ref().filter(|r| !r.quiet).map(|r| crate::repair_note(&o.name, r))).collect()
}

/// Moves `objects` together so their footprint is centred on `center`.
pub(crate) fn centre_group(objects: &mut [Object], center: [f64; 2]) {
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for o in objects.iter() {
        let (a, b) = o.world_bounds();
        for k in 0..2 {
            lo[k] = lo[k].min(a[k]);
            hi[k] = hi[k].max(b[k]);
        }
    }
    let shift = [center[0] - (lo[0] + hi[0]) / 2.0, center[1] - (lo[1] + hi[1]) / 2.0];
    for o in objects {
        o.placement.position[0] += shift[0];
        o.placement.position[1] += shift[1];
    }
}

/// The leaves grouped by object: by the top-level node they hang from (a
/// file whose only root is a group, a 3MF's build, has its objects one level
/// down), with the object's name when it has one. All in one group when
/// nothing groups them. `items`, when the file says how many objects it
/// has (a Bambu project's build items), stops there: a one-object project's
/// parts stay one object.
pub(crate) fn object_groups(
    graph: &sc_scene::Scene,
    leaves: &[sc_scene::NodeId],
    items: Option<usize>,
) -> Vec<(Option<String>, Vec<sc_scene::NodeId>)> {
    let mut tops: Vec<sc_scene::NodeId> = graph.roots().to_vec();
    while let [only] = tops[..]
        && items != Some(1)
        && let Some(sc_scene::NodeKind::Group { children }) = graph.node(only).map(|n| &n.kind)
        && !children.is_empty()
    {
        tops.clone_from(children);
    }
    let mut groups: Vec<(Option<String>, Vec<sc_scene::NodeId>)> = Vec::new();
    for &root in &tops {
        let mut under = Vec::new();
        collect_leaves(graph, root, leaves, &mut under);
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
        groups.push((None, leaves.to_vec()));
    }
    groups
}

/// The face runs of an object from its 3MF filaments: by triangle range
/// when the file gives ranges for a one-mesh object, else part by part.
fn filament_runs(f: &crate::filaments::ObjectFilaments, parts: &[IndexedMesh]) -> Vec<(usize, usize)> {
    let slot = |e: usize| if e == 0 { f.extruder.max(1) - 1 } else { e - 1 };
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut push = |start: usize, s: usize| {
        if runs.last().is_none_or(|r| r.1 != s) {
            runs.push((start, s));
        }
    };
    if parts.len() == 1 && !f.parts.is_empty() && f.parts.iter().all(|p| p.triangles.is_some()) {
        let mut ranges: Vec<(usize, usize)> = f
            .parts
            .iter()
            .filter_map(|p| p.triangles.map(|(a, _)| (a, slot(p.extruder))))
            .collect();
        ranges.sort_unstable();
        for (a, s) in ranges {
            push(a, s);
        }
    } else if f.parts.len() == parts.len() && !parts.is_empty() {
        let mut start = 0;
        for (p, mesh) in f.parts.iter().zip(parts) {
            push(start, slot(p.extruder));
            start += mesh.faces().len();
        }
    } else {
        push(0, slot(0));
    }
    if let Some(r) = runs.first_mut() {
        r.0 = 0;
    }
    if runs.is_empty() {
        runs.push((0, 0));
    }
    runs
}

/// `mesh` cut by filament: `runs` are `(first face, slot)` in face order
/// (an [`Object`]'s `filaments`). Each slot's faces keep only the vertices
/// they use.
#[must_use]
pub fn split_by_slot(mesh: &IndexedMesh, runs: &[(usize, usize)]) -> Vec<(usize, IndexedMesh)> {
    let slot0 = runs.first().map_or(0, |r| r.1);
    if runs.len() <= 1 {
        return vec![(slot0, mesh.clone())];
    }
    let faces = mesh.faces();
    let mut slots: Vec<usize> = runs.iter().map(|r| r.1).collect();
    slots.sort_unstable();
    slots.dedup();
    let mut out = Vec::new();
    for slot in slots {
        let mut remap = vec![u32::MAX; mesh.vertices().len()];
        let mut vertices = Vec::new();
        let mut tris = Vec::new();
        for (k, &(start, s)) in runs.iter().enumerate() {
            if s != slot {
                continue;
            }
            let end = runs.get(k + 1).map_or(faces.len(), |r| r.0).min(faces.len());
            for t in &faces[start.min(end)..end] {
                let idx = t.vertices.map(|v| {
                    let v = usize::from(v);
                    if remap[v] == u32::MAX {
                        remap[v] = u32::try_from(vertices.len()).unwrap_or(u32::MAX);
                        vertices.push(mesh.vertices()[v]);
                    }
                    remap[v]
                });
                tris.push(IndexedTriangle::from_raw_indices(idx));
            }
        }
        if !tris.is_empty() {
            out.push((slot, IndexedMesh::new(None, vertices, tris)));
        }
    }
    out
}

/// The bed-space meshes of `objects` merged per filament slot, ascending:
/// what each filament prints.
#[must_use]
pub fn merge_by_slot(objects: &[Object]) -> Vec<(usize, IndexedMesh)> {
    let per: Vec<Vec<(usize, IndexedMesh)>> = objects.par_iter().map(Object::world_meshes_by_slot).collect();
    let mut slots: Vec<usize> = per.iter().flatten().map(|(s, _)| *s).collect();
    slots.sort_unstable();
    slots.dedup();
    slots
        .into_iter()
        .map(|s| (s, merge(per.iter().flatten().filter(|(k, _)| *k == s).map(|(_, m)| m))))
        .collect()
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
