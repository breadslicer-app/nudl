//! `.bread` files (Breadslicer's mesh and scene format, `bread-format`
//! crate, SPEC version 2) opened for filament printing.
//!
//! A Breadslicer file is made for resin, so only what makes sense for
//! filament is taken:
//!
//! - **Model leaves** become [`Object`]s, one per leaf the scene's walk
//!   reaches (SPEC §5.4: transforms composed in `f64`, a reference is one
//!   more copy of its subtree), placed with their world transform and then
//!   dropped onto the bed as every object is. Names come from the leaf's
//!   META `title`, else its scene name, else the nearest named group's,
//!   else the file name.
//! - **Resin supports and rafts are dropped:** the support leaves of `SUPP`
//!   entries, leaves with a `ROLE` of supports or raft, and `SPRV` (not in
//!   the scene). A file without a `ROLE` chunk tells them by their mesh's
//!   name, as Breadslicer reads its files saved before roles were kept
//!   ([`LEGACY_SUPPORT_NAMES`]). A note says so.
//! - **Hollowed models** (`HOLW`) print the solid original, placed with the
//!   model leaf's transform; paint made on the hollow is dropped (it is not
//!   the original's).
//! - **Surface paint** (`SURF`): kind 1 ("supports must touch") becomes
//!   support enforcer paint, kind 2 ("must not touch") blocker paint, whole
//!   triangles each; kind 0 (detail) is ignored. A triangle is painted from
//!   [`PAINT_THRESHOLD`] up (255 is fully painted; a soft brush's values in
//!   between). Where both kinds cover a triangle the enforcer wins. An
//!   entry whose triangle count or SHA-384 fingerprint does not match the
//!   leaf's mesh is ignored, as SPEC §10.2 asks.
//! - `PROJ` (Breadslicer's resin settings) is skipped, and so are the
//!   thumbnail and the application documents.
//!
//! What spec version 3 / crate 0.6 adds slots in here: subdivided paint
//! (`SURF` kind 3) in [`leaf_paint`], the `VOLM` volumes into
//! `Object::volumes` and the per-object support settings of nudl's private
//! chunk into `Object::settings`, both in [`read_bread`] where each object
//! is made.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use bread_format::{BreadFile, Mesh, NodeKind, ROLE_RAFT, ROLE_SUPPORTS, Scene, SurfaceEntry, Transform};
use nudl_paint::PaintData;
use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};
use sha2::{Digest, Sha384};

use crate::object::centre_group;
use crate::{LoadError, Object};

/// Surface paint values from this one up paint the triangle (0 is bare, 255
/// fully painted): half way, so a soft brush's stroke counts where it is
/// more painted than not.
pub const PAINT_THRESHOLD: u8 = 128;

/// The mesh names that made a leaf supports or a raft in Breadslicer files
/// saved before the `ROLE` chunk (Breadslicer's `MeshRole::from_legacy_name`);
/// used only when the file has no roles.
pub const LEGACY_SUPPORT_NAMES: [&str; 4] = ["Supports", "Supports (DragonFruit)", "Imported supports", "Raft"];

/// The note for a file whose supports or rafts were left out.
pub const SUPPORTS_SKIPPED: &str = "Resin supports and rafts in this file were skipped.";

/// `SURF` kinds (SPEC §10.1).
const KIND_ENFORCE: u8 = 1;
const KIND_BLOCK: u8 = 2;

/// Whole-triangle paint as Bambu's 3MF strings: an unsplit triangle in
/// state 1 (enforcer) or 2 (blocker).
const ENFORCER_STRING: &str = "4";
const BLOCKER_STRING: &str = "8";

/// True for a `.bread` file.
#[must_use]
pub fn is_bread_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("bread"))
}

/// What a `.bread` file gives: its objects, placed as [`crate::load_objects`]
/// places a file's, and the notes to tell the user (English).
#[derive(Clone, Debug, Default)]
pub struct BreadLoad {
    pub objects: Vec<Object>,
    pub notes: Vec<String>,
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
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("model");
    read_bread(&bytes, stem, center).map_err(|e| err(&e))
}

/// [`load_bread`] on a file's bytes; `stem` names unnamed objects.
///
/// # Errors
///
/// As [`load_bread`], the message without the path.
pub fn read_bread(bytes: &[u8], stem: &str, center: [f64; 2]) -> Result<BreadLoad, LoadError> {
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
    let file = bread_format::read_file(bytes).map_err(|e| LoadError(format!("not a readable .bread file: {e}")))?;
    let scene = &file.scene;
    let roles = leaf_roles(&file, has_chunk(bytes, *b"SUPP"));
    let hollows: HashMap<usize, usize> = file.hollows.iter().map(|h| (h.model, h.original)).collect();

    let titles: HashMap<usize, &str> = file
        .metadata
        .iter()
        .filter(|e| e.key == "title")
        .filter_map(|e| Some((e.node?, e.as_text()?.trim())))
        .filter(|(_, t)| !t.is_empty())
        .collect();
    let instances = walk(scene, &titles);
    let many = instances.iter().filter(|i| !roles.skipped.contains(&i.leaf)).count() > 1;
    let mut fingerprints: HashMap<usize, [u8; 48]> = HashMap::new();
    let mut objects = Vec::new();
    let mut tilted = false;
    let mut dropped_paint = false;
    for inst in &instances {
        if roles.skipped.contains(&inst.leaf) {
            continue;
        }
        let hollow = hollows.get(&inst.leaf).copied();
        let Some(mesh_index) = hollow.or_else(|| leaf_mesh_index(scene, inst.leaf)) else { continue };
        let Some(mesh) = scene.meshes.get(mesh_index) else { continue };
        if mesh.triangles.is_empty() {
            continue;
        }
        let entries: Vec<&SurfaceEntry> = file.surface.iter().filter(|e| e.leaf == inst.leaf).collect();
        let paint = if hollow.is_some() {
            dropped_paint |= entries.iter().any(|e| e.kind == KIND_ENFORCE || e.kind == KIND_BLOCK);
            PaintData::default()
        } else if entries.is_empty() {
            PaintData::default()
        } else {
            let fp = *fingerprints.entry(mesh_index).or_insert_with(|| fingerprint(mesh));
            leaf_paint(&entries, mesh.triangles.len(), &fp)
        };
        tilted |= is_tilted(&inst.world);
        let mut baked = bake(mesh, &inst.world);
        let repaired = crate::repair_for_slicing_keyed(&mut baked, !paint.is_empty());
        let (lo, hi) = crate::bounds(&baked);
        let at = [f64::from(lo[0] + hi[0]) / 2.0, f64::from(lo[1] + hi[1]) / 2.0];
        let name = inst
            .name
            .clone()
            .unwrap_or_else(|| if many { format!("{stem} {}", objects.len() + 1) } else { stem.to_owned() });
        let mut object = Object::new(name, baked, at);
        // Paint is per face: a repair that changed the faces drops it.
        object.support_paint = Arc::new(if repaired.as_ref().is_some_and(|r| r.rebuilt) { PaintData::default() } else { paint });
        object.repaired = repaired;
        // Spec v3: the leaf's `VOLM` volumes go into `object.volumes`, and
        // nudl's private per-object support settings into `object.settings`.
        objects.push(object);
    }
    if objects.is_empty() {
        let only_supports = instances.iter().any(|i| roles.skipped.contains(&i.leaf)) || roles.any;
        return Err(LoadError(if only_supports {
            "this .bread file holds only resin supports or rafts: no model to print".to_owned()
        } else {
            "this .bread file is empty: no model to print".to_owned()
        }));
    }
    centre_group(&mut objects, center);

    let mut notes = Vec::new();
    if let Some(credit) = credit(&file) {
        notes.push(credit);
    }
    if roles.any {
        notes.push(SUPPORTS_SKIPPED.to_owned());
    }
    if !hollows.is_empty() {
        notes.push("Hollowed models print solid, from their original mesh.".to_owned());
    }
    if dropped_paint {
        notes.push("Support paint made on a hollowed model was dropped: it does not fit the solid original.".to_owned());
    }
    if tilted {
        notes.push("The models were tilted for resin printing: Auto orient or Lay on face can lay them flat.".to_owned());
    }
    Ok(BreadLoad { objects, notes })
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

/// Whether `bytes`, a whole `.bread` file, holds a chunk tagged `tag` of any
/// version (the crate skips a draft supports chunk without saying so). Reads
/// the chunk headers only (SPEC §4.2).
/// The most a `.bread` file's chunks may unpack to, in all: the 4 GiB a 3MF
/// may (`nudl_zip::MAX_TOTAL`).
pub const MAX_UNPACKED: u64 = nudl_zip::MAX_TOTAL;

/// The container's header: `"BREAD\0\r\n"` and its version (u16).
const CONTAINER_MAGIC: &[u8; 8] = b"BREAD\0\r\n";
/// The container version whose chunk headers [`unpacked_size`] reads.
const CONTAINER_VERSION: u16 = 1;
/// A chunk's header: tag `[u8; 4]`, version u16, raw length u64, stored
/// length u64, CRC-32 u32 (little-endian), then the stored bytes.
const CHUNK_HEAD: u64 = 26;

/// What a `.bread` file's chunks unpack to, in all: the sum of their raw
/// lengths, read from the chunk headers alone, skipping the stored bytes
/// (nothing is decompressed). `bread-format` holds each chunk's
/// decompression to its raw length (`take(raw_len + 1)`), so this bounds
/// what opening the file can take. `None` when it is not a `.bread` of the
/// container version 1, or a chunk runs past the end.
///
/// `bread-format` has no size cap nor a header API (0.5 and 0.6 alike):
/// this reads the container layout of its `container.rs` and SPEC §4,
/// which 0.6 keeps unchanged; a new container version is not measured
/// (and `bread-format` itself refuses one it does not know).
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

fn has_chunk(bytes: &[u8], tag: [u8; 4]) -> bool {
    let mut at = 10usize;
    while let Some(head) = bytes.get(at..at + 26) {
        if head[..4] == tag {
            return true;
        }
        let mut stored = [0u8; 8];
        stored.copy_from_slice(&head[14..22]);
        let Some(next) = usize::try_from(u64::from_le_bytes(stored)).ok().and_then(|n| (at + 26).checked_add(n)) else {
            return false;
        };
        at = next;
    }
    false
}

/// An affine transform, row-major `[M | t]`.
type Affine = [[f64; 4]; 3];

const IDENTITY: Affine = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];

fn affine(t: &Transform) -> Affine {
    let mut a = IDENTITY;
    for (r, row) in a.iter_mut().enumerate() {
        row[..3].copy_from_slice(&t.linear[r]);
        row[3] = t.translation[r];
    }
    a
}

/// `a ∘ b`: `b` first.
fn compose(a: &Affine, b: &Affine) -> Affine {
    let mut out = [[0.0; 4]; 3];
    for r in 0..3 {
        for c in 0..4 {
            out[r][c] = (0..3).map(|k| a[r][k] * b[k][c]).sum::<f64>() + if c == 3 { a[r][3] } else { 0.0 };
        }
    }
    out
}

fn determinant(a: &Affine) -> f64 {
    a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
}

/// Whether the transform turns the mesh's Z axis away from up (more than
/// half a degree): what a resin slicer does to tilt a model for printing.
fn is_tilted(a: &Affine) -> bool {
    let z = [a[0][2], a[1][2], a[2][2]];
    let len = (z[0] * z[0] + z[1] * z[1] + z[2] * z[2]).sqrt();
    len > 0.0 && z[2] / len < 0.5f64.to_radians().cos()
}

/// One leaf as the scene shows it: the leaf's node, its world transform and
/// the name it goes by.
struct Instance {
    leaf: usize,
    world: Affine,
    name: Option<String>,
}

/// The leaves the scene shows, in the walk's order (SPEC §5.4). `titles`
/// are the nodes' META titles.
fn walk(scene: &Scene, titles: &HashMap<usize, &str>) -> Vec<Instance> {
    let mut out = Vec::new();
    // Records name only earlier ones, so the depth is bounded by the node
    // count; the stack keeps a deep scene off the call stack.
    let mut stack: Vec<(usize, Affine, Option<String>)> =
        scene.roots.iter().rev().map(|&r| (r, IDENTITY, None)).collect();
    while let Some((index, parent, inherited)) = stack.pop() {
        let Some(node) = scene.nodes.get(index) else { continue };
        let world = node.transform.as_ref().map_or(parent, |t| compose(&parent, &affine(t)));
        let name = node_name(scene, titles, index).or(inherited);
        match &node.kind {
            NodeKind::Group { children } => {
                stack.extend(children.iter().rev().map(|&c| (c, world, name.clone())));
            }
            NodeKind::Reference { subtree } => {
                if let Some(&root) = scene.subtrees.get(*subtree) {
                    stack.push((root, world, name));
                }
            }
            NodeKind::Leaf { .. } | NodeKind::SharedLeaf { .. } => out.push(Instance { leaf: index, world, name }),
        }
    }
    out
}

/// A node's own name: its META title, else its name in the scene.
fn node_name(scene: &Scene, titles: &HashMap<usize, &str>, index: usize) -> Option<String> {
    if let Some(t) = titles.get(&index) {
        return Some((*t).to_owned());
    }
    scene
        .nodes
        .get(index)?
        .meta
        .as_ref()?
        .name
        .as_ref()
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
}

fn leaf_mesh_index(scene: &Scene, leaf: usize) -> Option<usize> {
    match scene.nodes.get(leaf)?.kind {
        NodeKind::Leaf { mesh } => Some(mesh),
        NodeKind::SharedLeaf { resource } => scene.mesh_resources.get(resource).copied(),
        NodeKind::Group { .. } | NodeKind::Reference { .. } => None,
    }
}

/// `mesh` in world space: positions in `f64`, rounded to `f32` at the end;
/// a mirroring transform has each triangle's winding turned so it still
/// faces out (the triangle order, which paint follows, is kept).
fn bake(mesh: &Mesh, world: &Affine) -> IndexedMesh {
    let vertices = mesh
        .vertices
        .iter()
        .map(|v| {
            let p = v.map(f64::from);
            Vertex::new([0, 1, 2].map(|r| (world[r][0] * p[0] + world[r][1] * p[1] + world[r][2] * p[2] + world[r][3]) as f32))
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
fn fingerprint(mesh: &Mesh) -> [u8; 48] {
    let mut h = Sha384::new();
    h.update((mesh.vertices.len() as u64).to_le_bytes());
    let mut buf = Vec::with_capacity(12 * 4096);
    for chunk in mesh.vertices.chunks(4096) {
        buf.clear();
        for v in chunk {
            for c in v {
                buf.extend_from_slice(&c.to_bits().to_le_bytes());
            }
        }
        h.update(&buf);
    }
    h.update((mesh.triangles.len() as u64).to_le_bytes());
    for chunk in mesh.triangles.chunks(4096) {
        buf.clear();
        for t in chunk {
            for i in t {
                buf.extend_from_slice(&i.to_le_bytes());
            }
        }
        h.update(&buf);
    }
    h.finalize().into()
}

/// The support paint of one leaf from its `SURF` entries, on a mesh of
/// `triangles` triangles whose fingerprint is `fp`. Entries of other kinds,
/// of a newer document version, malformed or made on another mesh are
/// left out.
fn leaf_paint(entries: &[&SurfaceEntry], triangles: usize, fp: &[u8; 48]) -> PaintData {
    // 0 bare, 1 enforcer, 2 blocker, per triangle.
    let mut state = vec![0u8; triangles];
    let mut painted = false;
    for e in entries {
        let set = match e.kind {
            KIND_ENFORCE => 1,
            KIND_BLOCK => 2,
            // 0 is detail, for resin only. Spec v3's kind 3 (subdivided
            // paint, Bambu's bitstream) goes here.
            _ => continue,
        };
        if e.version != 1 {
            continue;
        }
        let Some(values) = decode_mask(&e.document, triangles, fp) else { continue };
        for (s, v) in state.iter_mut().zip(values) {
            // The enforcer wins where both are painted.
            if v >= PAINT_THRESHOLD && (*s == 0 || set == 1) {
                *s = set;
                painted = true;
            }
        }
    }
    if !painted {
        return PaintData::default();
    }
    PaintData::from_strings(state.iter().enumerate().filter(|(_, s)| **s != 0).map(|(t, &s)| {
        (u32::try_from(t).unwrap_or(u32::MAX), if s == 1 { ENFORCER_STRING } else { BLOCKER_STRING })
    }))
}

/// A `SURF` document of version 1 (SPEC §10.1): one value per triangle, or
/// `None` when it is malformed or made on another mesh.
fn decode_mask(doc: &[u8], triangles: usize, fp: &[u8; 48]) -> Option<Vec<u8>> {
    let u32_at = |at: usize| doc.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    if u32_at(0)? != triangles || doc.get(4..52)? != fp {
        return None;
    }
    let runs = u32_at(52)?;
    let body = doc.get(56..)?;
    if body.len() != runs.checked_mul(5)? {
        return None;
    }
    let mut out = Vec::with_capacity(triangles);
    for run in body.as_chunks::<5>().0 {
        let len = u32::from_le_bytes([run[0], run[1], run[2], run[3]]) as usize;
        if len > triangles - out.len() {
            return None;
        }
        out.resize(out.len() + len, run[4]);
    }
    (out.len() == triangles).then_some(out)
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
