//! `.bread` files (Breadslicer's mesh and scene format, `bread-format`
//! crate 0.6, SPEC version 3) opened for filament printing, and saved back
//! ([`save_bread`]).
//!
//! Several programs share a `.bread` file (SPEC §7.4): the scene, the meshes
//! leaves show, the metadata, roles and thumbnail belong to every program;
//! `PROJ`, `SUPP`, `HOLW` and `SPRV` to Breadslicer; each `PROG`, `SURF` and
//! `VOLM` entry to the program it names. nudl's program name is
//! [`PROGRAM`] (`nudl`). What nudl takes:
//!
//! - **Model leaves** become [`Object`]s, one per leaf the scene's walk
//!   reaches (SPEC §5.4: transforms composed in `f64`, a reference is one
//!   more copy of its subtree), placed with their world transform and then
//!   dropped onto the bed as every object is. Names come from the leaf's
//!   META `title`, else its scene name, else the nearest named group's,
//!   else the file name. Each keeps a [`BreadLink`] to its leaf, for saving.
//! - **Resin supports and rafts are dropped:** the support leaves of `SUPP`
//!   entries, leaves with a `ROLE` of supports or raft, and `SPRV` (not in
//!   the scene). A file without a `ROLE` chunk tells them by their mesh's
//!   name, as Breadslicer reads its files saved before roles were kept
//!   ([`LEGACY_SUPPORT_NAMES`]). A note says so.
//! - **Hollowed models** (`HOLW`) print the solid original, placed with the
//!   model leaf's transform; paint made on the hollow is dropped (it is not
//!   the original's).
//! - **Surface paint** (`SURF`): nudl's own entries and those that name no
//!   program (chunk version 1) become support paint (kind 3 as it is, kinds
//!   1 and 2 as enforcer and blocker from [`PAINT_THRESHOLD`] up, see
//!   [`bread_doc::leaf_paint`]). Another program's paint is its own (a resin
//!   slicer's is for resin): kept in the file, not used, and told. An entry
//!   whose triangle count or SHA-384 fingerprint does not match the leaf's
//!   mesh is ignored, as SPEC §10.2 asks.
//! - **Volumes** (`VOLM`) of nudl's become the object's volumes: support
//!   enforcers and blockers, and modifiers with their settings. A negative
//!   volume is already cut out of the mesh its leaf shows (SPEC §14.1), which
//!   is what prints; it stays in the file as it is. Another program's
//!   volumes are kept, not used, and told.
//! - **Program data** (`PROG`) of nudl's: the objects' filaments, settings
//!   and layer ranges, and their places on nudl's plates with the plates
//!   themselves and their G-code by layer ([`bread_doc`]); the marks only
//!   with the places (moved models drop both, the marks told).
//! - `PROJ` (Breadslicer's resin settings) is skipped, and so are the
//!   thumbnail and the application documents.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bread_format::{BreadFile, Mesh, ROLE_RAFT, ROLE_SUPPORTS, SurfaceEntry, VolumeEntry};
use nudl_paint::PaintData;
use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

use crate::bread_scene::{Affine, Instance, apply, compose, determinant, invert, own_node, reach_counts, translation, walk};
use crate::object::centre_group;
use crate::plates::PlateInfo;
use crate::volumes::{LayerRange, Settings, Volume, VolumeKind};
use crate::{LoadError, Object};

#[path = "bread_doc.rs"]
pub mod bread_doc;
#[path = "bread_save.rs"]
mod save;
#[path = "bread_splice.rs"]
mod splice;

pub use bread_doc::{PAINT_THRESHOLD, PROGRAM};
pub use save::{BreadSaveError, Relink, Relinker, SaveInput, SaveNote, SavedBread, save_bread, save_bread_bytes};

/// The mesh names that made a leaf supports or a raft in Breadslicer files
/// saved before the `ROLE` chunk (Breadslicer's `MeshRole::from_legacy_name`);
/// used only when the file has no roles.
pub const LEGACY_SUPPORT_NAMES: [&str; 4] = ["Supports", "Supports (DragonFruit)", "Imported supports", "Raft"];

/// The note for a file whose supports or rafts were left out.
pub const SUPPORTS_SKIPPED: &str = "Resin supports and rafts in this file were skipped.";

/// Whole-triangle paint as Bambu's 3MF strings: an unsplit triangle in
/// state 1 (enforcer) or 2 (blocker).
pub const ENFORCER_STRING: &str = "4";
pub const BLOCKER_STRING: &str = "8";

/// True for a `.bread` file.
#[must_use]
pub fn is_bread_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("bread"))
}

/// The `.bread` file objects were opened from: its bytes as read, which
/// saving back starts from (everything nudl does not change is kept from
/// them, SPEC §7.4).
#[derive(Debug)]
pub struct BreadOrigin {
    /// Where it was read from (`None` for bytes alone).
    pub path: Option<PathBuf>,
    pub bytes: Vec<u8>,
}

/// Where an object stands in the `.bread` file it came from, and what it
/// was when it came, so a save writes only what changed.
#[derive(Clone, Debug)]
pub struct BreadLink {
    pub origin: Arc<BreadOrigin>,
    /// Its leaf, and the walk's path to it from a root.
    pub leaf: usize,
    pub path: Vec<usize>,
    /// The leaf's world transform as read.
    pub world: Affine,
    /// The leaf's mesh to `mesh`, the object's (placed with `world`, then
    /// centred, when it was read).
    pub to_object: Affine,
    /// The leaf shows a hollow (`HOLW`): the object is its solid original.
    pub hollow: bool,
    /// The object's mesh when it was read or last saved: a mesh edit since
    /// (a mirror) is measured against it.
    pub mesh: Arc<IndexedMesh>,
    /// The object's bed transform nudl's moves are measured from (see
    /// [`Object::settle_bread`]).
    pub bed: Affine,
    /// Whether `bed` is final: the open has landed (and been arranged).
    pub settled: bool,
    /// The paint and volumes as read, to tell an edit from none.
    pub paint: Arc<PaintData>,
    pub volumes: Arc<Vec<Volume>>,
}

impl Object {
    /// Takes the object's pose now as the one its `.bread` file has: what
    /// opening did after reading (centring on the plate, the arrange of what
    /// came in) is not an edit to save. Once per object; later calls do
    /// nothing.
    pub fn settle_bread(&mut self) {
        if let Some(link) = &self.bread
            && !link.settled
        {
            let mut l = (**link).clone();
            l.bed = self.world_affine();
            l.settled = true;
            self.bread = Some(Arc::new(l));
        }
    }
}

/// What a `.bread` file gives: its objects, placed as [`crate::load_objects`]
/// places a file's, and the notes to tell the user (English). When nudl
/// saved the file with its plates and every object's place still holds,
/// `placed` is set: each object stands where nudl had it, on `plates`.
#[derive(Clone, Debug, Default)]
pub struct BreadLoad {
    pub objects: Vec<Object>,
    pub notes: Vec<String>,
    pub plates: Vec<PlateInfo>,
    pub placed: bool,
}

/// Loads the `.bread` file at `path` (see the module doc), its objects'
/// footprint centred on `center`.
///
/// # Errors
///
/// When the file cannot be read, is not a valid `.bread` file, or holds no
/// model to print (empty, or only supports).
pub fn load_bread(path: &Path, center: [f64; 2]) -> Result<BreadLoad, LoadError> {
    let err = |e: &dyn std::fmt::Display| LoadError(format!("{}: {e}", path.display()));
    let bytes = std::fs::read(path).map_err(|e| err(&e))?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("model").to_owned();
    read_bread_owned(bytes, Some(path), &stem, center).map_err(|e| err(&e))
}

/// [`load_bread`] on a file's bytes; `stem` names unnamed objects.
///
/// # Errors
///
/// As [`load_bread`], the message without the path.
pub fn read_bread(bytes: &[u8], stem: &str, center: [f64; 2]) -> Result<BreadLoad, LoadError> {
    read_bread_owned(bytes.to_vec(), None, stem, center)
}

/// [`read_bread`] keeping `bytes` as the objects' origin, read from `path`.
///
/// # Errors
///
/// As [`load_bread`], the message without the path.
pub fn read_bread_owned(bytes: Vec<u8>, path: Option<&Path>, stem: &str, center: [f64; 2]) -> Result<BreadLoad, LoadError> {
    let file = read_checked(&bytes)?;
    let origin = Arc::new(BreadOrigin { path: path.map(Path::to_path_buf), bytes });
    let mut load = objects_of(&file, &origin, stem)?;
    centre_group(&mut load.objects, center);
    load.placed = restore_places(&file, &mut load);
    if !load.placed && saved_marks(&file) {
        load.notes.push(MARKS_DROPPED.to_owned());
    }
    for o in &mut load.objects {
        if let Some(link) = &o.bread {
            let mut l = (**link).clone();
            l.bed = o.world_affine();
            o.bread = Some(Arc::new(l));
        }
    }
    Ok(load)
}

/// The file in `bytes`, checked for size before anything is decompressed.
pub(crate) fn read_checked(bytes: &[u8]) -> Result<BreadFile, LoadError> {
    // What the chunks unpack to, from their headers, before anything is
    // decompressed (a file of a few MB can declare gigabytes).
    if let Some(n) = unpacked_size(&mut std::io::Cursor::new(bytes))
        && n > MAX_UNPACKED
    {
        return Err(LoadError(format!(
            "it unpacks to {} GB, more than nudl opens ({} GB)",
            n >> 30,
            MAX_UNPACKED >> 30
        )));
    }
    bread_format::read_file(bytes).map_err(|e| LoadError(format!("not a readable .bread file: {e}")))
}

/// What nudl reads about the leaves: what each is, and nudl's own data.
pub(crate) struct Reading<'a> {
    pub file: &'a BreadFile,
    pub instances: Vec<Instance>,
    pub counts: Vec<usize>,
    pub skipped: HashSet<usize>,
    pub any_supports: bool,
    pub hollows: HashMap<usize, usize>,
    /// nudl's object documents by node.
    pub docs: HashMap<usize, bread_doc::ObjectDoc>,
}

impl<'a> Reading<'a> {
    /// # Errors
    ///
    /// When the scene asks for more than nudl opens
    /// ([`crate::bread_scene::WalkError`]).
    pub(crate) fn new(file: &'a BreadFile, bytes_have_supports: bool) -> Result<Self, crate::bread_scene::WalkError> {
        let scene = &file.scene;
        let roles = leaf_roles(file, bytes_have_supports);
        let titles: HashMap<usize, &str> = file
            .metadata
            .iter()
            .filter(|e| e.key == "title")
            .filter_map(|e| Some((e.node?, e.as_text()?.trim())))
            .filter(|(_, t)| !t.is_empty())
            .collect();
        let instances = walk(scene, &titles)?;
        let counts = reach_counts(scene.nodes.len(), &instances);
        let docs = file
            .program_data
            .iter()
            .filter(|e| e.program == PROGRAM)
            .filter_map(|e| Some((e.node?, bread_doc::from_bytes::<bread_doc::ObjectDoc>(e.version, &e.document)?)))
            .collect();
        Ok(Self {
            file,
            instances,
            counts,
            skipped: roles.skipped,
            any_supports: roles.any,
            hollows: file.hollows.iter().map(|h| (h.model, h.original)).collect(),
            docs,
        })
    }

    /// The instances nudl prints, with the mesh each prints.
    pub(crate) fn printed(&self) -> impl Iterator<Item = (&Instance, usize, &'a Mesh)> + '_ {
        let scene = &self.file.scene;
        self.instances.iter().filter(|i| !self.skipped.contains(&i.leaf)).filter_map(move |inst| {
            let hollow = self.hollows.get(&inst.leaf).copied();
            let index = hollow.or_else(|| crate::bread_scene::leaf_mesh_index(scene, inst.leaf))?;
            let mesh = scene.meshes.get(index)?;
            (!mesh.triangles.is_empty()).then_some((inst, index, mesh))
        })
    }

    /// nudl's document about this copy of a leaf.
    pub(crate) fn doc(&self, inst: &Instance) -> Option<&bread_doc::ObjectDoc> {
        own_node(&inst.path, &self.counts).and_then(|n| self.docs.get(&n))
    }
}

/// The objects of `file` (not yet centred on a plate) and the notes.
fn objects_of(file: &BreadFile, origin: &Arc<BreadOrigin>, stem: &str) -> Result<BreadLoad, LoadError> {
    let reading = Reading::new(file, has_chunk(&origin.bytes, *b"SUPP")).map_err(|e| LoadError(e.to_string()))?;
    let many = reading.printed().count() > 1;
    let mut fingerprints: HashMap<usize, [u8; 48]> = HashMap::new();
    let mut fp = |index: usize, mesh: &Mesh| *fingerprints.entry(index).or_insert_with(|| fingerprint(mesh));
    let mut objects = Vec::new();
    let mut tilted = false;
    let mut dropped_paint = false;
    let mut stale: Vec<String> = Vec::new();
    let mut foreign_paint: Vec<&str> = Vec::new();
    let mut foreign_volumes: Vec<&str> = Vec::new();
    let mut baked_volumes = BakedVolumes::default();
    for (inst, mesh_index, mesh) in reading.printed() {
        let hollow = reading.hollows.contains_key(&inst.leaf);
        let entries: Vec<&SurfaceEntry> = file.surface.iter().filter(|e| e.leaf == inst.leaf).collect();
        foreign_paint.extend(
            entries
                .iter()
                .filter(|e| e.kind != bread_format::PAINT_DETAIL)
                .filter_map(|e| e.program.as_deref())
                .filter(|&p| p != PROGRAM),
        );
        let leaf_fp = fp(mesh_index, mesh);
        let paint = if hollow {
            dropped_paint |= entries.iter().any(|e| e.kind != bread_format::PAINT_DETAIL);
            PaintData::default()
        } else if entries.is_empty() {
            PaintData::default()
        } else {
            let p = bread_doc::leaf_paint(&entries, mesh, &leaf_fp);
            if p.is_empty() && entries.iter().any(|e| e.program.as_deref() == Some(PROGRAM)) {
                stale.push(inst.name.clone().unwrap_or_else(|| stem.to_owned()));
            }
            p
        };
        tilted |= is_tilted(&inst.world);
        let mut baked = bake(mesh, &inst.world);
        let repaired = crate::repair_for_slicing_keyed(&mut baked, !paint.is_empty());
        // Paint is per face, in the leaf's corner order: the faces list the
        // same triangles (a mirror's bake and a repair's flips re-list
        // them), else a repair rebuilt them and the paint does not fit.
        let faces: Vec<[u32; 3]> = baked.faces().iter().map(face_indices).collect();
        let orders = bread_doc::corner_orders(mesh, baked.vertices().len(), &faces);
        let paint = match &orders {
            Some(o) if !paint.is_empty() => paint.relisted(|t| o[t as usize]),
            _ => PaintData::default(),
        };
        let (lo, hi) = crate::bounds(&baked);
        let centre = [0, 1, 2].map(|i| f64::from((lo[i] + hi[i]) / 2.0));
        let name = inst
            .name
            .clone()
            .unwrap_or_else(|| if many { format!("{stem} {}", objects.len() + 1) } else { stem.to_owned() });
        let mut object = Object::new(name, baked, [centre[0], centre[1]]);
        object.support_paint = Arc::new(paint);
        object.repaired = repaired;
        // The leaf's mesh to the object's: placed, then centred.
        let to_object = compose(&translation(centre.map(|c| -c)), &inst.world);
        let model_fp = bread_doc::hex(&leaf_fp);
        let mut volumes = Vec::new();
        for v in file.volumes.iter().filter(|v| v.model == inst.leaf) {
            if v.program != PROGRAM {
                if v.is_volume() && v.kind != bread_format::VOLUME_NEGATIVE {
                    foreign_volumes.push(v.program.as_str());
                }
                continue;
            }
            if let Some(volume) = read_volume(v, file, &to_object, &mut baked_volumes)? {
                volumes.push(volume);
            }
        }
        object.volumes = Arc::new(volumes);
        if let Some(doc) = reading.doc(inst) {
            let fits = doc.mesh.as_deref().is_none_or(|m| m == model_fp);
            if let Some(f) = &doc.filaments
                && (fits || f.len() == 1)
                && f.first().is_some_and(|r| r.0 == 0)
            {
                object.filaments.clone_from(f);
            }
            if !fits && doc.filaments.as_ref().is_some_and(|f| f.len() > 1) {
                stale.push(object.name.clone());
            }
            object.settings = Arc::new(doc.settings.clone());
            object.layer_ranges = Arc::new(doc.layer_ranges.iter().map(LayerRange::from).collect());
        }
        object.bread = Some(Arc::new(BreadLink {
            origin: Arc::clone(origin),
            leaf: inst.leaf,
            path: inst.path.clone(),
            world: inst.world,
            to_object,
            hollow,
            mesh: Arc::clone(&object.mesh),
            bed: object.world_affine(),
            settled: false,
            paint: Arc::clone(&object.support_paint),
            volumes: Arc::clone(&object.volumes),
        }));
        objects.push(object);
    }
    if objects.is_empty() {
        let only_supports = reading.instances.iter().any(|i| reading.skipped.contains(&i.leaf)) || reading.any_supports;
        return Err(LoadError(if only_supports {
            "this .bread file holds only resin supports or rafts: no model to print".to_owned()
        } else {
            "this .bread file is empty: no model to print".to_owned()
        }));
    }

    let mut notes = Vec::new();
    if let Some(credit) = credit(file) {
        notes.push(credit);
    }
    if reading.any_supports {
        notes.push(SUPPORTS_SKIPPED.to_owned());
    }
    if !reading.hollows.is_empty() {
        notes.push("Hollowed models print solid, from their original mesh.".to_owned());
    }
    if dropped_paint {
        notes.push("Support paint made on a hollowed model was dropped: it does not fit the solid original.".to_owned());
    }
    if tilted {
        notes.push("The models were tilted for resin printing: Auto orient or Lay on face can lay them flat.".to_owned());
    }
    for (what, programs) in [("support paint", foreign_paint), ("support and modifier volumes", foreign_volumes)] {
        let mut programs: Vec<&str> = programs;
        programs.sort_unstable();
        programs.dedup();
        if !programs.is_empty() {
            notes.push(format!(
                "The {what} {} made stays in the file for it: nudl does not print with it.",
                programs.join(", ")
            ));
        }
    }
    stale.sort();
    stale.dedup();
    if !stale.is_empty() {
        notes.push(format!(
            "The mesh changed since nudl saved its data on it (repaired?): what fitted the old faces was left out ({}).",
            stale.join(", ")
        ));
    }
    Ok(BreadLoad { objects, notes, plates: Vec::new(), placed: false })
}

/// The most volume triangles a file's `VOLM` entries may bake, in all (a
/// volume placed once is counted once, however many entries name it):
/// entries are a few bytes each, and each could bake a large mesh again in
/// its own place. Real volumes are boxes and cylinders of a few hundred.
pub const MAX_VOLUME_TRIANGLES: usize = 2_000_000;

/// The volume meshes baked so far: each (mesh, place) once, shared by the
/// entries that name it.
#[derive(Default)]
struct BakedVolumes {
    done: HashMap<(usize, [u64; 12]), Arc<IndexedMesh>>,
    triangles: usize,
}

/// A volume of nudl's as the object's: its mesh in the object's frame.
/// `None` for the kinds that are not nudl volumes (a negative volume is
/// already cut out of what the leaf shows; the model before the cut).
///
/// # Errors
///
/// When the file's volumes bake more than [`MAX_VOLUME_TRIANGLES`].
fn read_volume(v: &VolumeEntry, file: &BreadFile, to_object: &Affine, baked: &mut BakedVolumes) -> Result<Option<Volume>, LoadError> {
    let kind = match v.kind {
        bread_format::VOLUME_SUPPORT_ENFORCER => VolumeKind::SupportEnforcer,
        bread_format::VOLUME_SUPPORT_BLOCKER => VolumeKind::SupportBlocker,
        bread_format::VOLUME_MODIFIER => VolumeKind::Modifier,
        _ => return Ok(None),
    };
    // A modifier is its settings; the others need no document.
    let settings: Settings = if kind == VolumeKind::Modifier {
        match bread_doc::from_bytes::<bread_doc::VolumeDoc>(v.version, &v.document) {
            Some(d) => d.settings,
            None => return Ok(None),
        }
    } else {
        Vec::new()
    };
    let Some(mesh) = file.scene.meshes.get(v.mesh) else { return Ok(None) };
    // `bake` turns the faces when the whole transform mirrors.
    let to = compose(to_object, &crate::bread_scene::affine(v.transform.as_ref()));
    let key = (v.mesh, to.as_flattened().iter().map(|x| x.to_bits()).collect::<Vec<_>>().try_into().unwrap_or([0; 12]));
    let shared = match baked.done.get(&key) {
        Some(m) => Arc::clone(m),
        None => {
            baked.triangles = baked.triangles.saturating_add(mesh.triangles.len());
            if baked.triangles > MAX_VOLUME_TRIANGLES {
                return Err(LoadError(format!(
                    "its volumes come to more than {MAX_VOLUME_TRIANGLES} triangles, more than nudl opens"
                )));
            }
            let m = Arc::new(bake(mesh, &to));
            baked.done.insert(key, Arc::clone(&m));
            m
        }
    };
    Ok(Some(Volume { kind, mesh: shared, settings: Arc::new(settings), name: v.name.clone().unwrap_or_default() }))
}

/// Told when nudl's saved G-code by layer is left out with the places.
const MARKS_DROPPED: &str =
    "The pauses and G-code by layer saved with these plates were left out: the models were moved or changed since, so the heights they were set at may no longer be the same layers.";

/// Whether nudl's file document has G-code by layer on a plate.
fn saved_marks(file: &BreadFile) -> bool {
    file.program_data
        .iter()
        .find(|e| e.program == PROGRAM && e.node.is_none())
        .and_then(|e| bread_doc::from_bytes::<bread_doc::FileDoc>(e.version, &e.document))
        .is_some_and(|d| d.plates.iter().any(|p| p.custom_gcode.as_ref().is_some_and(|c| !c.marks.is_empty())))
}

/// Places every object where nudl's saved place says, when the file has
/// nudl's plates and every object's place still holds (the scene still
/// puts its leaf where nudl saved it, on the same mesh). Returns whether it
/// did.
fn restore_places(file: &BreadFile, load: &mut BreadLoad) -> bool {
    let Some(doc) = file
        .program_data
        .iter()
        .find(|e| e.program == PROGRAM && e.node.is_none())
        .and_then(|e| bread_doc::from_bytes::<bread_doc::FileDoc>(e.version, &e.document))
    else {
        return false;
    };
    if doc.plates.is_empty() {
        return false;
    }
    let Ok(reading) = Reading::new(file, false) else { return false };
    let mut placements = Vec::with_capacity(load.objects.len());
    for o in &load.objects {
        let Some(link) = &o.bread else { return false };
        let Some(inst) = reading.instances.iter().find(|i| i.path == link.path) else { return false };
        let Some(place) = reading.doc(inst).and_then(|d| d.place) else { return false };
        if !crate::bread_scene::close(&place.leaf, &inst.world, 1e-9) {
            return false;
        }
        let Some(placement) = placement_for(o, link, &place.bed) else { return false };
        placements.push(placement);
    }
    for (o, p) in load.objects.iter_mut().zip(placements) {
        o.placement = p;
    }
    load.plates = doc
        .plates
        .iter()
        .map(|p| PlateInfo {
            name: p.name.clone(),
            locked: p.locked,
            settings: p.settings.clone(),
            // Their heights hold with the places.
            custom_gcodes: p.custom_gcode.as_ref().map(crate::custom_gcode::Info::from).unwrap_or_default(),
        })
        .collect();
    true
}

/// The placement that puts the object's mesh where `bed` puts the leaf's
/// (`bed`: leaf mesh to bed), when it is a turn and a scale along the
/// object's axes.
fn placement_for(o: &Object, link: &BreadLink, bed: &Affine) -> Option<crate::Placement> {
    let to_leaf = invert(&link.to_object)?;
    let m = compose(bed, &to_leaf);
    let lin = [0, 1, 2].map(|r| [m[r][0], m[r][1], m[r][2]]);
    let scale = [0, 1, 2].map(|c| (lin[0][c] * lin[0][c] + lin[1][c] * lin[1][c] + lin[2][c] * lin[2][c]).sqrt());
    if scale.iter().any(|s| !s.is_finite() || *s < 1e-9) {
        return None;
    }
    let rotation = [0, 1, 2].map(|r| [0, 1, 2].map(|c| lin[r][c] / scale[c]));
    // A turn: orthonormal, not a mirror.
    let r4: Affine = [0, 1, 2].map(|r| [rotation[r][0], rotation[r][1], rotation[r][2], 0.0]);
    if (determinant(&r4) - 1.0).abs() > 1e-6 {
        return None;
    }
    // The footprint's centre where `m` puts the mesh.
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for v in o.mesh.vertices() {
        let p = apply(&m, [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])]);
        for i in 0..2 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    Some(crate::Placement { rotation, scale, position: [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0] })
}

/// The leaves that do not print, and whether the file had any supports or
/// rafts at all (a draft `SUPP` chunk counts: its support leaves are
/// empty, so they never print anyway).
struct Roles {
    skipped: HashSet<usize>,
    any: bool,
}

fn leaf_roles(file: &BreadFile, has_supports_chunk: bool) -> Roles {
    let scene = &file.scene;
    let mut skipped: HashSet<usize> = file.supports.iter().map(|s| s.support).collect();
    if file.roles.is_empty() {
        // Files saved before roles: Breadslicer tells supports by name.
        let models: HashSet<usize> = file.supports.iter().map(|s| s.model).chain(file.hollows.iter().map(|h| h.model)).collect();
        for leaf in 0..scene.nodes.len() {
            let name = scene.leaf_mesh(leaf).and_then(|m| m.meta.as_ref()).and_then(|m| m.name.as_deref());
            if !models.contains(&leaf) && name.is_some_and(|n| LEGACY_SUPPORT_NAMES.contains(&n)) {
                skipped.insert(leaf);
            }
        }
    } else {
        skipped.extend(file.roles.iter().filter(|r| r.role == ROLE_SUPPORTS || r.role == ROLE_RAFT).map(|r| r.leaf));
    }
    let any = !skipped.is_empty() || has_supports_chunk || !file.support_previews.is_empty();
    Roles { skipped, any }
}

/// The most a `.bread` file's chunks may unpack to, in all: the 4 GiB a 3MF
/// may (`nudl_zip::MAX_TOTAL`).
pub const MAX_UNPACKED: u64 = nudl_zip::MAX_TOTAL;

/// The container's header: `"BREAD\0\r\n"` and its version (u16).
pub(crate) const CONTAINER_MAGIC: &[u8; 8] = b"BREAD\0\r\n";
/// The container version whose chunk headers [`unpacked_size`] reads.
pub(crate) const CONTAINER_VERSION: u16 = 1;
/// A chunk's header: tag `[u8; 4]`, version u16, raw length u64, stored
/// length u64, CRC-32 u32 (little-endian), then the stored bytes.
pub(crate) const CHUNK_HEAD: u64 = 26;

/// What a `.bread` file's chunks unpack to, in all: the sum of their raw
/// lengths, read from the chunk headers alone, skipping the stored bytes
/// (nothing is decompressed). `bread-format` holds each chunk's
/// decompression to its raw length (`take(raw_len + 1)`), so this bounds
/// what opening the file can take. `None` when it is not a `.bread` of the
/// container version 1, or a chunk runs past the end.
///
/// `bread-format` has no size cap nor a header API (0.5 and 0.6 alike):
/// this reads the container layout of its `container.rs` and SPEC §4,
/// which 0.6 (spec v3) keeps unchanged; a new container version is not
/// measured (and `bread-format` itself refuses one it does not know).
pub fn unpacked_size(input: &mut (impl std::io::Read + std::io::Seek)) -> Option<u64> {
    use std::io::SeekFrom;
    let len = input.seek(SeekFrom::End(0)).ok()?;
    input.seek(SeekFrom::Start(0)).ok()?;
    let mut head = [0u8; 10];
    input.read_exact(&mut head).ok()?;
    if &head[..8] != CONTAINER_MAGIC || u16::from_le_bytes([head[8], head[9]]) != CONTAINER_VERSION {
        return None;
    }
    let mut at = 10u64;
    let mut total = 0u64;
    while at < len {
        let mut chunk = [0u8; CHUNK_HEAD as usize];
        input.read_exact(&mut chunk).ok()?;
        let raw = u64::from_le_bytes(chunk[6..14].try_into().ok()?);
        let stored = u64::from_le_bytes(chunk[14..22].try_into().ok()?);
        at = at.checked_add(CHUNK_HEAD)?.checked_add(stored).filter(|&end| end <= len)?;
        input.seek(SeekFrom::Start(at)).ok()?;
        total = total.saturating_add(raw);
    }
    Some(total)
}

/// The largest thumbnail [`read_thumbnail`] takes, packed or unpacked
/// (a 512 px RGBA PNG at worst is about 1 MiB).
const MAX_THUMBNAIL: u64 = 4 << 20;

/// The PNG thumbnail of the `.bread` file at `path`: its first chunk, where
/// writers put it (Breadslicer's `read_bread_thumbnail`), never the meshes.
/// `None` when the first chunk is something else, or larger than a
/// thumbnail (its header is read first, so a forged length costs nothing).
#[must_use]
pub fn read_thumbnail(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 10 + CHUNK_HEAD as usize];
    file.read_exact(&mut head).ok()?;
    let chunk = &head[10..];
    let raw = u64::from_le_bytes(chunk[6..14].try_into().ok()?);
    let stored = u64::from_le_bytes(chunk[14..22].try_into().ok()?);
    if chunk[..4] != bread_format::THUMBNAIL_TAG.0 || raw > MAX_THUMBNAIL || stored > MAX_THUMBNAIL {
        return None;
    }
    let mut reader = bread_format::BreadReader::new(std::io::BufReader::new(std::fs::File::open(path).ok()?)).ok()?;
    let chunk = reader.next_chunk().ok()??;
    (chunk.tag == bread_format::THUMBNAIL_TAG).then_some(chunk.payload)
}

/// Whether `bytes`, a whole `.bread` file, holds a chunk tagged `tag` of any
/// version (the crate skips a draft supports chunk without saying so). Reads
/// the chunk headers only (SPEC §4.2).
fn has_chunk(bytes: &[u8], tag: [u8; 4]) -> bool {
    splice::raw_chunks(bytes).is_some_and(|chunks| chunks.iter().any(|c| c.tag == tag))
}

/// Whether the transform turns the mesh's Z axis away from up (more than
/// half a degree): what a resin slicer does to tilt a model for printing.
fn is_tilted(a: &Affine) -> bool {
    let z = [a[0][2], a[1][2], a[2][2]];
    let len = (z[0] * z[0] + z[1] * z[1] + z[2] * z[2]).sqrt();
    len > 0.0 && z[2] / len < 0.5f64.to_radians().cos()
}

pub(crate) fn face_indices(t: &IndexedTriangle) -> [u32; 3] {
    t.vertices.map(|i| u32::try_from(usize::from(i)).unwrap_or(u32::MAX))
}

/// `mesh` placed with `world`: positions in `f64`, rounded to `f32` at the
/// end; a mirroring transform has each triangle's winding turned so it
/// still faces out (`[a, c, b]`; the triangle order, which paint follows,
/// is kept).
pub(crate) fn bake(mesh: &Mesh, world: &Affine) -> IndexedMesh {
    let vertices = mesh
        .vertices
        .iter()
        .map(|v| {
            let p = apply(world, v.map(f64::from));
            Vertex::new(p.map(|c| c as f32))
        })
        .collect();
    let mirrored = determinant(world) < 0.0;
    let faces = mesh
        .triangles
        .iter()
        .map(|&[a, b, c]| IndexedTriangle::from_raw_indices(if mirrored { [a, c, b] } else { [a, b, c] }))
        .collect();
    IndexedMesh::new(None, vertices, faces)
}

/// The SHA-384 fingerprint of a mesh (SPEC §10.1): vertex count as `u64`,
/// each vertex's x, y, z bits, triangle count as `u64`, each triangle's
/// indices; all little-endian.
#[must_use]
pub fn fingerprint(mesh: &Mesh) -> [u8; 48] {
    bread_format::mesh_fingerprint(mesh)
}

/// The file's credit from its META: title, designer, license and source.
fn credit(file: &BreadFile) -> Option<String> {
    let text = |key: &str| {
        file.metadata
            .iter()
            .find(|e| e.node.is_none() && e.key == key)
            .and_then(|e| e.as_text())
            .map(str::trim)
            .filter(|t| !t.is_empty())
    };
    let mut parts = Vec::new();
    match (text("title"), text("designer")) {
        (Some(t), Some(d)) => parts.push(format!("\u{201c}{t}\u{201d} by {d}")),
        (Some(t), None) => parts.push(format!("\u{201c}{t}\u{201d}")),
        (None, Some(d)) => parts.push(format!("By {d}")),
        (None, None) => {}
    }
    if let Some(l) = text("license") {
        parts.push(format!("license {l}"));
    }
    if let Some(s) = text("source") {
        parts.push(s.to_owned());
    }
    (!parts.is_empty()).then(|| format!("{}.", parts.join(", ")))
}

#[cfg(test)]
#[path = "tests_bread.rs"]
mod tests;
