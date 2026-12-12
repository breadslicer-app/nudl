//! The plate: loading models as objects, placing, arranging and orienting
//! them.
//!
//! - [`Object`] / [`Placement`]: one object, its rotation, scale and place;
//!   objects always rest on the bed.
//! - [`arrange`]: Bambu's arrange (no-fit polygons, `Arrange.cpp`).
//! - [`Object::auto_orient`]: Bambu's auto-orient (`Orient.cpp`).
//! - [`plan_fill_bed`]: Bambu's "Fill bed with copies" (`FillBedJob.cpp`).
//!
//! A `.bread` file (Breadslicer's format) opens without what is only for
//! resin: its supports, rafts and settings ([`bread`]).
//!
//! A 3MF from MakerWorld or Bambu Studio carries its author's printer,
//! filament and process settings; nudl ignores them on purpose, so opening a
//! project never changes the user's setup. What belongs to the model is
//! read: each object's filaments ([`filaments`]) and its non-printing parts
//! and per-region settings ([`volumes`]: modifiers, negative volumes,
//! support volumes, objects' settings and layer ranges).

mod arrange;
pub mod bread_scene;
pub mod bread;
#[cfg(not(target_os = "android"))]
pub mod caliper;
pub mod custom_gcode;
mod fill_bed;
pub mod filaments;
pub mod flatten;
mod hull;
mod object;
mod orient;
mod pack;
pub mod plates;
mod project;
mod repair;
mod vec3;
pub mod volumes;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_repair;

pub use nudl_paint;
pub use arrange::{ArrangeItem, ArrangeParams, OnPlate, Placed, PlateItem, PlatePlan, arrange, arrange_plates, arrange_with};
pub use fill_bed::{FillPlan, GRID_MIN_CAPACITY, plan_fill_bed};
pub use object::{
    Object, Placement, WorldMesh, load_objects, load_objects_noted, merge, merge_by_slot, repair_notes, split_by_slot,
};
pub use orient::best_up;
pub use pack::{PackOutcome, PackSettings, Packed, pack, variant_count};
pub use project::{
    ProjectMeta, SaveError, project_scene, save_project, save_project_meta, save_project_plates, write_project, write_project_meta, write_project_plates,
};
pub use repair::{Repaired, has_visible_errors, repair_for_slicing, repair_for_slicing_keyed, repair_note};

/// Lets the repair on opening hand broken meshes to Caliper when it is
/// installed (see [`caliper`]); off by default. Android has no Caliper.
pub fn use_caliper(on: bool) {
    #[cfg(not(target_os = "android"))]
    caliper::use_caliper(on);
    #[cfg(target_os = "android")]
    let _ = on;
}
pub use vec3::{M3, euler_deg, rotation_between, rotation_from_euler_deg};
pub use volumes::{BedShape, BedVolume, LayerRange, Settings, Volume, VolumeKind};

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

/// The objects of a 3MF that have brim ears placed (Bambu's
/// `Metadata/brim_ear_points.txt`), 0-based in the file's object order.
/// nudl does not print ears: they become an outer brim
/// (`nudl_profile::unsupported`).
#[must_use]
pub fn brim_ear_objects(path: &Path) -> Vec<usize> {
    let text = std::fs::File::open(path)
        .ok()
        .and_then(|f| zip::ZipArchive::new(f).ok())
        .and_then(|mut z| nudl_zip::text(&mut z, "Metadata/brim_ear_points.txt", nudl_zip::MAX_TEXT, &mut nudl_zip::Budget::default()).ok());
    let Some(text) = text else { return Vec::new() };
    // `object_id=N|x y z r [volume] ...` per object, after a version line.
    text.lines()
        .filter_map(|l| {
            let (id, points) = l.split_once('|')?;
            let n: usize = id.split_once('=')?.1.trim().parse().ok()?;
            (n > 0 && !points.trim().is_empty()).then(|| n - 1)
        })
        .collect()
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

/// Loads `path` (STL, OBJ, 3MF or `.bread`), bakes every part to world space, merges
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
    load_on_bed_volumes(path, center).map(|l| (l.mesh, l.parts, l.paint))
}

/// What [`load_on_bed_volumes`] loads.
#[derive(Clone, Debug)]
pub struct BedModel {
    /// The printed parts merged, on the bed.
    pub mesh: IndexedMesh,
    /// Each printed part's footprint.
    pub parts: Vec<Footprint>,
    /// The painted supports on `mesh`'s faces.
    pub paint: PaintData,
    /// The painted fuzzy skin on `mesh`'s faces.
    pub fuzzy_paint: PaintData,
    /// The non-printing volumes and settings regions (Bambu's modifiers,
    /// negative volumes, support volumes, objects' settings and layer
    /// ranges), on the bed, in Bambu's order.
    pub volumes: Vec<BedVolume>,
    /// Settings of the file's objects that only Bambu's per-object slicing
    /// applies: `(object name, keys)` (see
    /// [`volumes::object_only_settings`]).
    pub object_only: Vec<(String, Vec<String>)>,
    /// Some object has settings of its own that make it slice apart
    /// ([`volumes::has_object_settings`]): only the plate path slices it so.
    pub own_settings: bool,
    /// What to tell the user about what was left out or changed (English;
    /// a `.bread` file's resin supports, a mesh repaired on opening).
    pub notes: Vec<String>,
    /// Some object has brim ears placed (a 3MF's; see [`brim_ear_objects`]).
    pub brim_ear_points: bool,
}

/// [`load_on_bed_painted`], also giving a 3MF's non-printing volumes and
/// settings regions (see [`volumes`]). Only printed parts are in the mesh:
/// a modifier or a support volume never prints.
///
/// # Errors
///
/// When the file cannot be read or parsed, or holds no triangles.
pub fn load_on_bed_volumes(path: &Path, center: (f64, f64)) -> Result<BedModel, LoadError> {
    if bread::is_bread_file(path) {
        let loaded = bread::load_bread(path, [center.0, center.1])?;
        let mut notes = loaded.notes;
        notes.extend(repair_notes(&loaded.objects));
        return Ok(objects_on_bed(&loaded.objects, notes));
    }
    let err = |e: &dyn fmt::Display| LoadError(format!("{}: {e}", path.display()));
    let loaded = sc_mesh_formats::load_mesh_from_path(path, None, None).map_err(|e| err(&e))?;
    let all_leaves = sc_sl1cer::sliceable_leaves(&loaded.graph).map_err(|e| err(&e))?;
    // Each leaf's object and kind, from the file's settings.
    let settings = if is_project_file(path) { volumes::read_3mf_settings(path) } else { None };
    let mut leaves = Vec::new();
    // (object index, kind, leaf, part index in its object)
    let mut others = Vec::new();
    let groups = object::object_groups(&loaded.graph, &all_leaves, settings.as_ref().map(Vec::len));
    let mut object_of_leaf = Vec::new();
    for (i, (_, ids)) in groups.iter().enumerate() {
        let kinds = volumes::part_kinds(settings.as_ref().and_then(|s| s.get(i)), ids.len());
        for (k, (&leaf, &kind)) in ids.iter().zip(&kinds).enumerate() {
            if kind == VolumeKind::Part {
                leaves.push(leaf);
                object_of_leaf.push(i);
            } else {
                others.push((i, kind, leaf, k));
            }
        }
    }
    let mut paint = leaves_support_paint(&loaded.graph, &leaves);
    let mut fuzzy_paint = leaves_fuzzy_paint(&loaded.graph, &leaves);
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    // Each part's range of vertices.
    let mut ranges = Vec::new();
    // What the repair on opening changed, per object.
    let mut repaired: Vec<Option<Repaired>> = vec![None; groups.len()];
    // Painted supports and fuzzy skin hang on the faces: a repair that
    // changes them is never quiet.
    let keyed = !paint.is_empty() || !fuzzy_paint.is_empty();
    let mut repair = |object: usize, m: &mut IndexedMesh| {
        if let Some(r) = repair_for_slicing_keyed(m, keyed) {
            match &mut repaired[object] {
                Some(all) => all.add(&r),
                none => *none = Some(r),
            }
        }
    };
    for (&leaf, &object) in leaves.iter().zip(&object_of_leaf) {
        let mut m = sc_scene::bake::bake_leaf_to_world(&loaded.graph, leaf).map_err(|e| err(&e))?;
        repair(object, &mut m);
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
    let shift = place(&mut mesh, center);
    let placed = mesh.vertices();
    // The settings regions of each object, over its printed parts.
    let mut bed_volumes = Vec::new();
    if let Some(all) = &settings {
        for (i, s) in all.iter().enumerate().take(groups.len()) {
            if !volumes::has_region_settings(&s.settings) && s.layer_ranges.is_empty() {
                continue;
            }
            let vs: Vec<[f64; 3]> = ranges
                .iter()
                .zip(&object_of_leaf)
                .filter(|(_, o)| **o == i)
                .flat_map(|(r, _)| placed[r.clone()].iter().map(|v| [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])]))
                .collect();
            if vs.is_empty() {
                continue;
            }
            let (lo, hi) = vs.iter().fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v[2]), hi.max(v[2])));
            let hull = hull::hull_2d(vs.iter().map(|v| [v[0], v[1]]).collect());
            bed_volumes.extend(volumes::settings_regions(&hull, lo, hi, &s.settings, &s.layer_ranges));
        }
    }
    for &(i, kind, leaf, k) in &others {
        let mut m = sc_scene::bake::bake_leaf_to_world(&loaded.graph, leaf).map_err(|e| err(&e))?;
        repair(i, &mut m);
        for v in &mut m.vertices {
            for (c, d) in shift.iter().enumerate() {
                v[c] += d;
            }
        }
        let part = settings.as_ref().and_then(|s| s.get(i)).and_then(|s| s.parts.get(k));
        bed_volumes.push(BedVolume {
            kind,
            shape: BedShape::Mesh(IndexedMesh::new(None, m.vertices, m.faces)),
            settings: std::sync::Arc::new(part.map(|p| p.settings.clone()).unwrap_or_default()),
            name: part.map(|p| p.name.clone()).unwrap_or_default(),
        });
    }
    let names: Vec<String> = groups
        .iter()
        .enumerate()
        .map(|(i, (n, _))| {
            // The name Bambu Studio lists the object by, else the file's.
            let listed = settings.as_ref().and_then(|s| s.get(i)).and_then(|s| s.name.clone());
            listed.or_else(|| n.clone()).unwrap_or_else(|| {
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("object");
                if groups.len() > 1 { format!("{stem} {}", i + 1) } else { stem.to_owned() }
            })
        })
        .collect();
    // Paint is per face: a repair that changed the faces drops it.
    if repaired.iter().flatten().any(|r| r.rebuilt) {
        paint = PaintData::default();
        fuzzy_paint = PaintData::default();
    }
    let notes = names.iter().zip(&repaired).filter_map(|(n, r)| r.as_ref().filter(|r| !r.quiet).map(|r| repair_note(n, r))).collect();
    let ears = if is_project_file(path) { brim_ear_objects(path) } else { Vec::new() };
    let object_only = settings.as_ref().map_or_else(Vec::new, |all| {
        volumes::object_only_settings(
            all.iter().zip(&names).map(|(s, n)| (n.as_str(), s.settings.as_slice(), s.layer_ranges.as_slice())),
        )
    });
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
    Ok(BedModel {
        mesh,
        parts,
        paint,
        fuzzy_paint,
        volumes: bed_volumes,
        object_only,
        own_settings: settings.as_ref().is_some_and(|all| all.iter().any(|s| volumes::has_object_settings(&s.settings, &s.layer_ranges, &s.layer_height_profile))),
        notes,
        brim_ear_points: !ears.is_empty(),
    })
}

/// Objects already placed, merged into a [`BedModel`] in their order: each
/// object one part, its support paint on its faces.
fn objects_on_bed(objects: &[Object], notes: Vec<String>) -> BedModel {
    let worlds: Vec<WorldMesh> = objects.iter().map(Object::world_mesh).collect();
    let mut paint = PaintData::default();
    let mut fuzzy_paint = PaintData::default();
    let mut offset = 0u32;
    for (o, w) in objects.iter().zip(&worlds) {
        paint.append(&o.support_paint, offset);
        fuzzy_paint.append(&o.fuzzy_paint, offset);
        offset = offset.saturating_add(u32::try_from(w.mesh.faces().len()).unwrap_or(u32::MAX));
    }
    BedModel {
        mesh: merge(worlds.iter().map(|w| &w.mesh)),
        parts: worlds.iter().map(|w| footprint_of(&w.mesh)).collect(),
        paint,
        fuzzy_paint,
        volumes: Vec::new(),
        object_only: Vec::new(),
        own_settings: objects.iter().any(|o| volumes::has_object_settings(&o.settings, &o.layer_ranges, &o.layer_height_profile)),
        notes,
        brim_ear_points: objects.iter().any(|o| o.brim_ears),
    }
}

/// The painted supports of `leaves` merged in that order (the faces of each
/// leaf follow the previous ones'), as [`sc_scene::bake::bake_leaf_to_world`]
/// lists them: a mirrored leaf's faces are re-listed the other way, so its
/// painting is rewritten for that order.
#[must_use]
pub fn leaves_support_paint(graph: &sc_scene::Scene, leaves: &[sc_scene::NodeId]) -> PaintData {
    leaves_paint(graph, leaves, |m| &m.support_paint)
}

/// [`leaves_support_paint`] for the painted fuzzy skin.
#[must_use]
pub fn leaves_fuzzy_paint(graph: &sc_scene::Scene, leaves: &[sc_scene::NodeId]) -> PaintData {
    leaves_paint(graph, leaves, |m| &m.fuzzy_paint)
}

fn leaves_paint(
    graph: &sc_scene::Scene,
    leaves: &[sc_scene::NodeId],
    strings: impl Fn(&sc_mesh_core::MeshMetadata) -> &Vec<(u32, String)>,
) -> PaintData {
    let mut out = PaintData::default();
    let mut offset = 0u32;
    for &leaf in leaves {
        let Ok(mesh) = graph.mesh_at_leaf(leaf) else { continue };
        let faces = u32::try_from(mesh.faces().len()).unwrap_or(u32::MAX);
        if let Some(meta) = mesh.meta().as_ref()
            && !strings(meta).is_empty()
        {
            let mut data = PaintData::from_strings(
                strings(meta).iter().filter(|(t, _)| *t < faces).map(|(t, s)| (*t, s.as_str())),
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
    mesh_paint_facets(mesh, data, &PaintData::default())
}

/// [`mesh_support_facets`] with the painted fuzzy skin `fuzzy` too.
#[must_use]
pub fn mesh_paint_facets(mesh: &IndexedMesh, support: &PaintData, fuzzy: &PaintData) -> SupportFacets {
    if support.is_empty() && fuzzy.is_empty() {
        return SupportFacets::default();
    }
    let vertices: Vec<[f32; 3]> = mesh.vertices().iter().map(|v| [v[0], v[1], v[2]]).collect();
    let faces: Vec<[u32; 3]> = mesh
        .faces()
        .iter()
        .map(|t| t.vertices.map(|v| u32::try_from(usize::from(v)).unwrap_or(0)))
        .collect();
    let mut out = SupportFacets::from_paint(&vertices, &faces, support);
    out.fuzzy = SupportFacets::fuzzy_from_paint(&vertices, &faces, fuzzy);
    out
}

/// Painted supports and fuzzy skin in bed space per filament slot
/// (ascending, only the slots that have some), from each object's bed-space
/// mesh, support and fuzzy skin painting and `(first face, slot)` runs (an
/// [`Object`]'s `filaments`).
#[must_use]
pub fn support_facets_by_slot<'a>(
    items: impl IntoIterator<Item = (&'a IndexedMesh, &'a PaintData, &'a PaintData, &'a [(usize, usize)])>,
) -> Vec<(usize, SupportFacets)> {
    let mut out: Vec<(usize, SupportFacets)> = Vec::new();
    for (world, paint, fuzzy, runs) in items {
        if paint.is_empty() && fuzzy.is_empty() {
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
                mesh_paint_facets(world, paint, fuzzy)
            } else {
                let in_slot = |f: u32| {
                    let k = runs.partition_point(|r| r.0 <= f as usize);
                    k > 0 && runs[k - 1].1 == slot
                };
                mesh_paint_facets(world, &paint.filter(in_slot), &fuzzy.filter(in_slot))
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
        .filter(|o| o.has_support_paint() || o.has_fuzzy_paint())
        .map(|o| (o, o.world_mesh()))
        .collect();
    support_facets_by_slot(
        painted.iter().map(|(o, w)| (&w.mesh, &*o.support_paint, &*o.fuzzy_paint, o.filaments.as_slice())),
    )
}

/// Moves `mesh` so its footprint is centred on `center` and it rests on Z = 0;
/// returns the shift.
pub fn place(mesh: &mut IndexedMesh, center: (f64, f64)) -> [f32; 3] {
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
    shift
}
