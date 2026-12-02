//! Writing an edited `.bread` file over the bytes of the original: every
//! chunk whose content the edit kept is copied as the very bytes it was
//! read as (another program's compression, its draft chunks, the chunks
//! nudl does not know), and only what changed is encoded again, where the
//! original had it. A chunk the original lacked goes where SPEC §10.1,
//! §13.1 and §14.1 ask; new meshes after the last mesh.

use bread_format::{
    BreadFile, BreadWriter, ChunkTag, HOLLOWS_TAG, HOLLOWS_VERSION, MESH_TAG, MESH_VERSION, METADATA_TAG, METADATA_VERSION,
    PROGRAM_TAG, PROGRAM_VERSION, ROLE_TAG, ROLE_VERSION, Remap, SCENE_TAG, SCENE_VERSION, SETTINGS_TAG, SETTINGS_VERSION,
    SUPPORT_PREVIEW_TAG, SUPPORT_PREVIEW_VERSION, SUPPORTS_TAG, SUPPORTS_VERSION, SURFACE_TAG, SURFACE_VERSION, Scene,
    THUMBNAIL_TAG, THUMBNAIL_VERSION, VOLUME_TAG, VOLUME_VERSION,
};

use super::{CHUNK_HEAD, CONTAINER_MAGIC, CONTAINER_VERSION};

/// A chunk of a file, by its header alone: tag, version, and where its
/// bytes (header included) are.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RawChunk {
    pub tag: [u8; 4],
    pub version: u16,
    pub start: usize,
    pub end: usize,
}

/// The chunks of a whole `.bread` file of container version 1, from their
/// headers (SPEC §4.2); `None` when it is not one or a chunk runs past the
/// end.
pub(crate) fn raw_chunks(bytes: &[u8]) -> Option<Vec<RawChunk>> {
    if bytes.get(..8)? != CONTAINER_MAGIC || u16::from_le_bytes([*bytes.get(8)?, *bytes.get(9)?]) != CONTAINER_VERSION {
        return None;
    }
    let mut out = Vec::new();
    let mut at = 10usize;
    while at < bytes.len() {
        let head = bytes.get(at..at + CHUNK_HEAD as usize)?;
        let stored = usize::try_from(u64::from_le_bytes(head[14..22].try_into().ok()?)).ok()?;
        let end = (at + CHUNK_HEAD as usize).checked_add(stored).filter(|&e| e <= bytes.len())?;
        out.push(RawChunk {
            tag: head[..4].try_into().ok()?,
            version: u16::from_le_bytes([head[4], head[5]]),
            start: at,
            end,
        });
        at = end;
    }
    Some(out)
}

/// Whether the file in `bytes` holds a supports or hollows chunk of a
/// draft version (which the crate skips, and a save keeps as it is).
pub(crate) fn has_draft_chunks(bytes: &[u8]) -> bool {
    raw_chunks(bytes).is_some_and(|chunks| {
        chunks.iter().any(|c| {
            (c.tag == SUPPORTS_TAG.0 && c.version < SUPPORTS_VERSION) || (c.tag == HOLLOWS_TAG.0 && c.version < HOLLOWS_VERSION)
        })
    })
}

/// One chunk encoded alone: its header and stored bytes.
fn chunk(tag: ChunkTag, version: u16, payload: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut w = BreadWriter::new(Vec::new())?;
    w.chunk(tag, version, payload)?;
    Ok(w.finish()?.split_off(10))
}

/// Why a splice failed.
#[derive(Debug)]
pub(crate) struct SpliceError(pub String);

impl std::fmt::Display for SpliceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn err(e: impl std::fmt::Display) -> SpliceError {
    SpliceError(e.to_string())
}

/// The scene apart from its meshes' contents.
fn same_scene(a: &Scene, b: &Scene) -> bool {
    a.meta == b.meta && a.mesh_resources == b.mesh_resources && a.nodes == b.nodes && a.subtrees == b.subtrees && a.roots == b.roots
}

/// Where a chunk the original lacked goes: before the first chunk of one of
/// these tags (the official ones nudl may add, and what comes after them).
fn goes_before(new: [u8; 4], next: [u8; 4], known: bool) -> bool {
    let after: &[[u8; 4]] = match &new {
        b"PROG" => &[*b"SURF", *b"ROLE", *b"VOLM", *b"MESH", *b"SPRV"],
        b"SURF" => &[*b"ROLE", *b"VOLM", *b"MESH", *b"SPRV"],
        b"VOLM" => &[*b"MESH", *b"SPRV"],
        _ => &[],
    };
    after.contains(&next) || !known
}

/// `edited` written over `bytes`, the original file (read as `original`),
/// with its nodes and meshes moved as `remap` says. `keep_unknown`: the
/// chunks nudl does not know (and draft chunks it cannot renumber) stay;
/// otherwise they are dropped (indices were renumbered, SPEC §7.4).
pub(crate) fn splice(
    bytes: &[u8],
    original: &BreadFile,
    edited: &BreadFile,
    remap: &Remap,
    keep_unknown: bool,
) -> Result<Vec<u8>, SpliceError> {
    let chunks = raw_chunks(bytes).ok_or_else(|| SpliceError("the original is not a .bread file".to_owned()))?;
    let scene = &edited.scene;
    let mut out = bytes[..10].to_vec();
    let raw = |c: &RawChunk, out: &mut Vec<u8>| out.extend_from_slice(&bytes[c.start..c.end]);
    let known = |tag: [u8; 4]| bread_format::supported_version(ChunkTag(tag)).is_some();
    let draft_supports = chunks.iter().any(|c| c.tag == SUPPORTS_TAG.0 && c.version < SUPPORTS_VERSION);

    // The chunks the original lacked, encoded, waiting for their place.
    let mut pending: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let has = |tag: ChunkTag| chunks.iter().any(|c| c.tag == tag.0);
    if !has(PROGRAM_TAG) && !edited.program_data.is_empty() {
        let p = bread_format::encode_program_data(&edited.program_data, scene).map_err(err)?;
        pending.push((PROGRAM_TAG.0, chunk(PROGRAM_TAG, PROGRAM_VERSION, &p).map_err(err)?));
    }
    if !has(SURFACE_TAG) && !edited.surface.is_empty() {
        let p = bread_format::encode_surface(&edited.surface, scene).map_err(err)?;
        pending.push((SURFACE_TAG.0, chunk(SURFACE_TAG, SURFACE_VERSION, &p).map_err(err)?));
    }
    if !has(VOLUME_TAG) && !edited.volumes.is_empty() {
        let p = bread_format::encode_volumes(&edited.volumes, scene).map_err(err)?;
        pending.push((VOLUME_TAG.0, chunk(VOLUME_TAG, VOLUME_VERSION, &p).map_err(err)?));
    }

    // Meshes: the original's in their order, as the remap moves them.
    let mut mesh_k = 0usize;
    let mut meshes_out = 0usize;
    let last_mesh = chunks.iter().rposition(|c| c.tag == MESH_TAG.0);
    let new_meshes = |out: &mut Vec<u8>, from: usize| -> Result<usize, SpliceError> {
        for m in &scene.meshes[from..] {
            let p = bread_format::encode_mesh_v2(m).map_err(err)?;
            out.extend(chunk(MESH_TAG, MESH_VERSION, &p).map_err(err)?);
        }
        Ok(scene.meshes.len())
    };

    for (ci, c) in chunks.iter().enumerate() {
        // A pending chunk goes before the first chunk that comes after it.
        while let Some(i) = pending.iter().position(|(tag, _)| goes_before(*tag, c.tag, known(c.tag))) {
            let (_, b) = pending.remove(i);
            out.extend(b);
        }
        let tag = ChunkTag(c.tag);
        // Same content: the original bytes; changed: encoded again; gone:
        // left out.
        let mut emit = |same: bool, present: bool, encode: &dyn Fn() -> Result<Vec<u8>, SpliceError>| -> Result<(), SpliceError> {
            if same {
                raw(c, &mut out);
            } else if present {
                out.extend(encode()?);
            }
            Ok(())
        };
        match tag {
            THUMBNAIL_TAG => {
                let t = &edited.thumbnail;
                emit(*t == original.thumbnail, t.is_some(), &|| chunk(THUMBNAIL_TAG, THUMBNAIL_VERSION, t.as_deref().unwrap_or_default()).map_err(err))?;
            }
            SCENE_TAG => emit(same_scene(&original.scene, scene) && original.scene.meshes.len() == scene.meshes.len(), true, &|| {
                chunk(SCENE_TAG, SCENE_VERSION, &bread_format::encode_scene(scene).map_err(err)?).map_err(err)
            })?,
            METADATA_TAG => emit(original.metadata == edited.metadata, !edited.metadata.is_empty(), &|| {
                chunk(METADATA_TAG, METADATA_VERSION, &bread_format::encode_metadata(&edited.metadata, scene).map_err(err)?).map_err(err)
            })?,
            SETTINGS_TAG => emit(original.settings == edited.settings, edited.settings.is_some(), &|| {
                chunk(SETTINGS_TAG, SETTINGS_VERSION, edited.settings.as_deref().unwrap_or_default()).map_err(err)
            })?,
            // A draft chunk the crate does not read: Breadslicer's, kept as
            // it is (a save that would renumber what it names is refused
            // before it gets here, `has_draft_chunks`).
            SUPPORTS_TAG if c.version < SUPPORTS_VERSION => emit(true, false, &|| Ok(Vec::new()))?,
            HOLLOWS_TAG if c.version < HOLLOWS_VERSION => emit(true, false, &|| Ok(Vec::new()))?,
            SUPPORT_PREVIEW_TAG if draft_supports => emit(true, false, &|| Ok(Vec::new()))?,
            SUPPORTS_TAG => emit(original.supports == edited.supports, !edited.supports.is_empty(), &|| {
                chunk(SUPPORTS_TAG, SUPPORTS_VERSION, &bread_format::encode_supports(&edited.supports, scene).map_err(err)?).map_err(err)
            })?,
            HOLLOWS_TAG => emit(original.hollows == edited.hollows, !edited.hollows.is_empty(), &|| {
                chunk(HOLLOWS_TAG, HOLLOWS_VERSION, &bread_format::encode_hollows(&edited.hollows, scene).map_err(err)?).map_err(err)
            })?,
            SUPPORT_PREVIEW_TAG => emit(original.support_previews == edited.support_previews, !edited.support_previews.is_empty(), &|| {
                let p = bread_format::encode_previews(&edited.support_previews, scene).map_err(err)?;
                chunk(SUPPORT_PREVIEW_TAG, SUPPORT_PREVIEW_VERSION, &p).map_err(err)
            })?,
            PROGRAM_TAG => emit(original.program_data == edited.program_data, !edited.program_data.is_empty(), &|| {
                let p = bread_format::encode_program_data(&edited.program_data, scene).map_err(err)?;
                chunk(PROGRAM_TAG, PROGRAM_VERSION, &p).map_err(err)
            })?,
            SURFACE_TAG => emit(original.surface == edited.surface, !edited.surface.is_empty(), &|| {
                chunk(SURFACE_TAG, SURFACE_VERSION, &bread_format::encode_surface(&edited.surface, scene).map_err(err)?).map_err(err)
            })?,
            ROLE_TAG => emit(original.roles == edited.roles, !edited.roles.is_empty(), &|| {
                chunk(ROLE_TAG, ROLE_VERSION, &bread_format::encode_roles(&edited.roles, scene).map_err(err)?).map_err(err)
            })?,
            VOLUME_TAG => emit(original.volumes == edited.volumes, !edited.volumes.is_empty(), &|| {
                chunk(VOLUME_TAG, VOLUME_VERSION, &bread_format::encode_volumes(&edited.volumes, scene).map_err(err)?).map_err(err)
            })?,
            MESH_TAG => {
                let k = mesh_k;
                mesh_k += 1;
                if let Some(n) = remap.meshes.get(k).copied().flatten() {
                    if n != meshes_out {
                        return Err(SpliceError("the meshes are out of order".to_owned()));
                    }
                    let m = &scene.meshes[n];
                    emit(original.scene.meshes.get(k) == Some(m), true, &|| {
                        chunk(MESH_TAG, MESH_VERSION, &bread_format::encode_mesh_v2(m).map_err(err)?).map_err(err)
                    })?;
                    meshes_out += 1;
                }
                if Some(ci) == last_mesh {
                    meshes_out = new_meshes(&mut out, meshes_out)?;
                }
            }
            // A chunk nudl does not know, official or private.
            _ => {
                let valid = c.tag[0].is_ascii_alphabetic() && c.tag.iter().all(u8::is_ascii_alphanumeric);
                emit(keep_unknown && valid, false, &|| Ok(Vec::new()))?;
            }
        }
    }
    for (_, b) in pending {
        out.extend(b);
    }
    if meshes_out < scene.meshes.len() {
        new_meshes(&mut out, meshes_out)?;
    }
    Ok(out)
}
