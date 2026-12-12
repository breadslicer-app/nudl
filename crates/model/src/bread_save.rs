//! Saving objects as a `.bread` file, by the ownership rules of SPEC §7.4.
//!
//! Back to the file they came from ([`SaveInput::origin`]): the original's
//! data is kept and nudl's edits are applied to it:
//!
//! - **Moves** (and turns, scales, mirrors) change the transform of the
//!   object's leaf in the scene, which every program shares: the leaf goes
//!   where the edit takes it, measured from where it stood once the file
//!   had opened ([`crate::bread::BreadLink::bed`]). A leaf several copies
//!   share (a referenced subtree) moves at the deepest node all its moving
//!   copies share alike; copies moved apart cannot be written.
//! - **Deleted objects** take their leaf out of the scene (with the support
//!   leaf of their `SUPP` entry), every entry about them, whoever owns it,
//!   and the meshes only they used; the other indices are renumbered in
//!   every entry. The chunks nudl does not know are dropped then, and only
//!   then: they may name a renumbered index.
//! - **New objects and copies** are new root leaves: a copy of a leaf shows
//!   its mesh, a new object its own mesh, stored once however many copies
//!   show it.
//! - **nudl's own data** is written again: its `SURF` paint (one kind 3
//!   entry per leaf), its `VOLM` volumes, its `PROG` documents
//!   ([`super::bread_doc`]). Paint that names no program (chunk version 1)
//!   gets an owner: the program that painted it when the file says
//!   (Breadslicer's detail paint, or a file Breadslicer wrote), nudl
//!   otherwise.
//! - Everything else is kept: other programs' entries as they were read,
//!   and every chunk nudl did not change as the very bytes it was read as
//!   ([`super::splice`]).
//!
//! Before anything is written the result is read back and checked with
//! `bread_format::check_edit_remapped` as nudl: a violation is a bug, and
//! the save is refused.
//!
//! A project that did not come from a `.bread` file is saved as a new file
//! holding nudl's data alone.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use bread_format::{
    BreadFile, Editor, Mesh, Meta, Node, NodeKind, PAINT_DETAIL, PAINT_SUPPORTS_BOTH_WAYS, PAINT_SUPPORTS_MUST_NOT_TOUCH,
    PAINT_SUPPORTS_MUST_TOUCH, ProgramEntry, Remap, SurfaceEntry, VOLUME_MODIFIER, VOLUME_SUPPORT_BLOCKER,
    VOLUME_SUPPORT_ENFORCER, VolumeEntry, encode_paint,
};
use nudl_paint::PaintData;
use sc_mesh_core::IndexedMesh;

use super::bread_doc::{self, FileDoc, ObjectDoc, PROGRAM, PlaceDoc, PlateDoc, VolumeDoc};
use super::{BreadLink, BreadOrigin, Reading, face_indices, fingerprint, read_checked};
use crate::Object;
use crate::bread_scene::{Affine, IDENTITY, apply, close, compose, fit, invert, own_node};
use crate::plates::PlateInfo;
use crate::volumes::{Volume, VolumeKind};

/// What to save.
#[derive(Clone, Copy, Debug)]
pub struct SaveInput<'a> {
    pub objects: &'a [Object],
    /// The project's plates, in order.
    pub plates: &'a [PlateInfo],
    /// The `.bread` file the project came from: saving starts from its
    /// bytes. `None` makes a new file of nudl's data alone.
    pub origin: Option<&'a Arc<BreadOrigin>>,
}

/// Something of nudl's a save could not write, the rest written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveNote {
    /// Support paint on a hollowed model: it is on the solid original, and
    /// the file paints the hollow.
    PaintOnHollow(String),
    /// The model's faces were rebuilt by a repair on opening: its paint (or
    /// face-by-face filaments) no longer names the file's triangles.
    RebuiltMesh(String),
    /// Copies sharing one leaf of the file: the first one's paint, volumes
    /// and settings are written for all of them.
    SharedCopy(String),
    /// Fuzzy skin paint: `.bread` has no place for it yet (#58).
    FuzzyPaintNotSaved(String),
}

/// A `.bread` written: its bytes, what of nudl's it left out, and where
/// each object (in [`SaveInput::objects`]' order) stands in it.
#[derive(Debug)]
pub struct SavedBread {
    pub bytes: Vec<u8>,
    pub notes: Vec<SaveNote>,
    pub relinks: Vec<Option<Relink>>,
}

/// Where a saved object stands in the file written: its link to that file
/// once the save is done ([`relink`]).
#[derive(Clone, Debug)]
pub struct Relink {
    pub leaf: usize,
    pub path: Vec<usize>,
    pub world: Affine,
    pub to_object: Affine,
    pub hollow: bool,
}

/// Points objects at the file a save wrote, so the next save starts from
/// it: the objects saved by position ([`Self::relink_saved`]), any other
/// (an undo step's) by the leaf it stood for ([`Self::relink`]).
#[derive(Debug)]
pub struct Relinker {
    /// The file saved from (the project's), if any.
    from: Option<Arc<BreadOrigin>>,
    /// Each saved object's link to the file written.
    links: Vec<Option<Arc<BreadLink>>>,
    meshes: Vec<Arc<IndexedMesh>>,
    /// The leaves of the file saved from, by their path there, to their link
    /// in the file written.
    by_path: HashMap<Vec<usize>, Arc<BreadLink>>,
}

impl Relinker {
    /// `from`: the origin the save started from ([`SaveInput::origin`]);
    /// `saved_objects`: what was saved; `origin`: the file written (its
    /// bytes, and its path).
    #[must_use]
    pub fn new(from: Option<&Arc<BreadOrigin>>, saved_objects: &[Object], saved: &SavedBread, origin: &Arc<BreadOrigin>) -> Self {
        let mut by_path = HashMap::new();
        let links: Vec<Option<Arc<BreadLink>>> = saved_objects
            .iter()
            .zip(&saved.relinks)
            .map(|(s, r)| {
                let r = r.as_ref()?;
                let link = Arc::new(BreadLink {
                    origin: Arc::clone(origin),
                    leaf: r.leaf,
                    path: r.path.clone(),
                    world: r.world,
                    to_object: r.to_object,
                    hollow: r.hollow,
                    mesh: Arc::clone(&s.mesh),
                    bed: s.world_affine(),
                    settled: true,
                    paint: Arc::clone(&s.support_paint),
                    volumes: Arc::clone(&s.volumes),
                });
                // The object that kept its leaf (a copy of it is a new leaf).
                if let (Some(old), Some(f)) = (&s.bread, from)
                    && Arc::ptr_eq(&old.origin, f)
                    && !by_path.contains_key(&old.path)
                {
                    by_path.insert(old.path.clone(), Arc::clone(&link));
                }
                Some(link)
            })
            .collect();
        Self { from: from.cloned(), links, meshes: saved_objects.iter().map(|o| Arc::clone(&o.mesh)).collect(), by_path }
    }

    /// Links `objects`, the objects saved, to the file written. They must be
    /// them still (the same number, the same meshes): else nothing changes
    /// and it returns false. A move made since the save stays an edit.
    pub fn relink_saved(&self, objects: &mut [Object]) -> bool {
        if objects.len() != self.links.len() || objects.iter().zip(&self.meshes).any(|(o, m)| !Arc::ptr_eq(&o.mesh, m)) {
            return false;
        }
        for (o, l) in objects.iter_mut().zip(&self.links) {
            o.bread.clone_from(l);
        }
        true
    }

    /// Links an object of the file saved from to its leaf in the file
    /// written; one whose leaf the save took out loses its link (it is new
    /// to the file now). Other objects stay as they are.
    pub fn relink(&self, o: &mut Object) {
        if let (Some(l), Some(from)) = (&o.bread, &self.from)
            && Arc::ptr_eq(&l.origin, from)
        {
            o.bread = self.by_path.get(&l.path).cloned();
        }
    }
}


/// Why a `.bread` file was not written.
#[derive(Debug)]
pub enum BreadSaveError {
    /// The file the project came from no longer reads.
    Unreadable(String),
    /// The file on disk changed since nudl opened it: saving would lose
    /// what was saved there meanwhile.
    ChangedOnDisk,
    /// Negative volumes: the file keeps a model already cut (SPEC §14.1),
    /// which nudl cannot cut yet. The objects' names.
    NegativeVolumes(Vec<String>),
    /// Copies sharing one leaf moved apart or partly deleted: the file has
    /// one place for them all. The objects' names.
    SharedCopies(Vec<String>),
    /// An object's mesh changed past a turn, scale or mirror since it was
    /// opened. Its name.
    MeshChanged(String),
    /// The edit renumbers nodes or meshes (a deletion), and the file holds
    /// Breadslicer's supports or hollows of a draft version of the format,
    /// which nudl cannot renumber and may not drop (SPEC §7.4).
    DraftChunks,
    /// The file could not be encoded (a broken scene, a name too long).
    Encode(String),
    /// The edit broke the ownership rules (a bug: nothing is written).
    Violation(Vec<String>),
    Io(String),
}

impl fmt::Display for BreadSaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(e) => write!(f, "the original file no longer reads: {e}"),
            Self::ChangedOnDisk => f.write_str("the file changed on disk since it was opened"),
            Self::NegativeVolumes(n) => write!(f, "negative volumes cannot be cut into a .bread model yet: {}", n.join(", ")),
            Self::SharedCopies(n) => write!(f, "copies sharing one part of the file cannot be moved apart: {}", n.join(", ")),
            Self::MeshChanged(n) => write!(f, "the mesh of {n} changed past a move"),
            Self::DraftChunks => f.write_str("the file holds supports of a draft .bread version that nudl cannot renumber"),
            Self::Encode(e) => write!(f, "{e}"),
            Self::Violation(v) => write!(f, "the save would change another program's data: {}", v.join("; ")),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for BreadSaveError {}

/// Saves `input` to `path` (see the module doc): written beside it, then
/// moved over it. Saving over the file the project came from is refused
/// when it changed on disk since it was read.
///
/// # Errors
///
/// See [`BreadSaveError`]; nothing is written then.
pub fn save_bread(input: &SaveInput<'_>, path: &Path) -> Result<SavedBread, BreadSaveError> {
    if let Some(origin) = input.origin
        && let Some(from) = &origin.path
        && same_file(from, path)
        && let Ok(now) = std::fs::read(path)
        && now != origin.bytes
    {
        return Err(BreadSaveError::ChangedOnDisk);
    }
    let saved = save_bread_bytes(input)?;
    write_replacing(path, &saved.bytes).map_err(|e| BreadSaveError::Io(e.to_string()))?;
    Ok(saved)
}

/// Writes `bytes` beside `path` under a name of this save's own (two saves
/// at once never share it), flushed to the disk, then moves it over
/// `path`. On any failure the file beside is removed and `path` is as it
/// was.
pub(crate) fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// [`save_bread`]'s bytes, checked, without writing them.
///
/// # Errors
///
/// See [`BreadSaveError`].
pub fn save_bread_bytes(input: &SaveInput<'_>) -> Result<SavedBread, BreadSaveError> {
    let original = match input.origin {
        Some(o) => read_checked(&o.bytes).map_err(|e| BreadSaveError::Unreadable(e.0))?,
        None => BreadFile::default(),
    };
    let mut edit = Edit::new(&original, input)?;
    edit.apply()?;
    let Edit { file: edited, remap, renumbered, notes, relinks, .. } = edit;
    // Breadslicer's draft chunks name nodes by index and are not nudl's to
    // drop: an edit that renumbers is not written over them.
    if renumbered
        && let Some(o) = input.origin
        && super::splice::has_draft_chunks(&o.bytes)
    {
        return Err(BreadSaveError::DraftChunks);
    }
    let bytes = match input.origin {
        Some(o) => super::splice::splice(&o.bytes, &original, &edited, &remap, !renumbered)
            .map_err(|e| BreadSaveError::Encode(e.to_string()))?,
        None => bread_format::write_file(&edited, Vec::new()).map_err(|e| BreadSaveError::Encode(e.to_string()))?,
    };
    // What was written, read back as any program reads it, must be the
    // edit, and the edit must keep the rules.
    let back = bread_format::read_file(bytes.as_slice()).map_err(|e| BreadSaveError::Encode(e.to_string()))?;
    if back != edited {
        return Err(BreadSaveError::Encode(format!("the file written does not read back as saved ({})", difference(&back, &edited))));
    }
    bread_format::check_edit_remapped(&original, &back, Editor::Program(PROGRAM), &remap)
        .map_err(|v| BreadSaveError::Violation(v.iter().map(ToString::to_string).collect()))?;
    Ok(SavedBread { bytes, notes, relinks })
}

/// An object as the save writes it: the leaf it keeps (`kept`, original
/// index) or a new one, and how its mesh relates to the leaf's.
struct Written<'a> {
    object: &'a Object,
    /// The original instance it stands for (its path), if it keeps one.
    kept: Option<Vec<usize>>,
    link: Option<&'a BreadLink>,
    /// The leaf's mesh to the object's mesh now (`None`: the object's mesh
    /// is the leaf's, a new leaf).
    to_object: Option<Affine>,
    /// The change of the leaf's world transform (file space), identity
    /// when it did not move.
    delta: Affine,
    moved: bool,
    /// Its leaf in the edited scene, once known.
    leaf: usize,
    /// The node that stands for it alone in the edited scene.
    own: Option<usize>,
}

struct Edit<'a> {
    original: &'a BreadFile,
    input: &'a SaveInput<'a>,
    file: BreadFile,
    remap: Remap,
    renumbered: bool,
    notes: Vec<SaveNote>,
    relinks: Vec<Option<Relink>>,
}

impl<'a> Edit<'a> {
    fn new(original: &'a BreadFile, input: &'a SaveInput<'a>) -> Result<Self, BreadSaveError> {
        Ok(Self {
            original,
            input,
            file: original.clone(),
            remap: Remap::identity(original),
            renumbered: false,
            notes: Vec::new(),
            relinks: Vec::new(),
        })
    }

    fn apply(&mut self) -> Result<(), BreadSaveError> {
        let original = self.original;
        let reading = Reading::new(original, false).map_err(|e| BreadSaveError::Unreadable(e.to_string()))?;
        let origin = self.input.origin;
        let negatives: Vec<String> = self
            .input
            .objects
            .iter()
            .filter(|o| o.volumes.iter().any(|v| v.kind == VolumeKind::Negative))
            .map(|o| o.name.clone())
            .collect();
        if !negatives.is_empty() {
            return Err(BreadSaveError::NegativeVolumes(negatives));
        }

        // Which original copy each object keeps; later objects linked to a
        // copy already kept are copies of it (new leaves).
        let printed: HashSet<Vec<usize>> = reading.printed().map(|(i, _, _)| i.path.clone()).collect();
        let mut claimed: HashSet<Vec<usize>> = HashSet::new();
        let mut written: Vec<Written<'_>> = Vec::with_capacity(self.input.objects.len());
        for o in self.input.objects {
            let link = o.bread.as_deref().filter(|l| origin.is_some_and(|or| Arc::ptr_eq(&l.origin, or)));
            let link = link.filter(|l| printed.contains(&l.path));
            let kept = link.filter(|l| claimed.insert(l.path.clone())).map(|l| l.path.clone());
            let (to_object, delta, moved) = match link {
                Some(l) if !(kept.is_none() && l.hollow) => pose(o, l)?,
                _ => (None, IDENTITY, false),
            };
            let link = if kept.is_some() || to_object.is_some() { link } else { None };
            written.push(Written { object: o, kept, link, to_object, delta, moved, leaf: usize::MAX, own: None });
        }

        // Deleted: printed copies no object keeps, with the support leaves
        // standing on them.
        let deleted_paths: Vec<&Vec<usize>> = reading
            .printed()
            .map(|(i, _, _)| &i.path)
            .filter(|p| !claimed.contains(*p))
            .collect();
        let kept_leaves: HashSet<usize> = claimed.iter().filter_map(|p| p.last().copied()).collect();
        let gone_models: HashSet<usize> =
            deleted_paths.iter().filter_map(|p| p.last().copied()).filter(|l| !kept_leaves.contains(l)).collect();
        // A leaf another program keeps supports in goes with its model.
        let mut doomed: Vec<&Vec<usize>> = deleted_paths.clone();
        for inst in &reading.instances {
            if original.supports.iter().any(|s| s.support == inst.leaf && gone_models.contains(&s.model)) {
                doomed.push(&inst.path);
            }
        }
        let doomed_set: HashSet<&Vec<usize>> = doomed.iter().copied().collect();
        let mut removed: HashSet<usize> = HashSet::new();
        let mut shared = Vec::new();
        for path in &doomed {
            // The highest node every copy under it goes with (a copy through
            // a reference: the reference; what it referenced goes when no
            // reference is left, see `remove_nodes`).
            let node = path.iter().copied().find(|&n| {
                reading.instances.iter().filter(|i| i.path.contains(&n)).all(|i| doomed_set.contains(&i.path))
            });
            match node {
                Some(n) => {
                    removed.insert(n);
                }
                None => shared.push(path.last().map_or_else(String::new, |&l| node_label(original, l))),
            }
        }

        // Moves. A copy's change at a node is taken in that node's parent's
        // frame on the copy's path (P⁻¹ D P): copies that share the node
        // move alike there when those agree, whatever their frames. Each
        // moved copy moves at the deepest node of its path where every copy
        // under it agrees (its own reference node, if no shared one does).
        let delta_of = |p: &Vec<usize>| written.iter().find(|x| x.kept.as_ref() == Some(p)).map(|x| x.delta);
        let local = |path: &[usize], n: usize, delta: &Affine| -> Option<Affine> {
            let upto = &path[..=path.iter().position(|&p| p == n)?];
            let parent = crate::bread_scene::parent_world(&original.scene, upto);
            Some(compose(&invert(&parent)?, &compose(delta, &parent)))
        };
        let mut moves: HashMap<usize, Affine> = HashMap::new();
        for w in written.iter().filter(|w| w.moved) {
            let Some(path) = &w.kept else { continue };
            let agree = |n: usize| -> Option<Affine> {
                let mine = local(path, n, &w.delta)?;
                let all = reading.instances.iter().filter(|i| i.path.contains(&n) && !doomed_set.contains(&i.path)).all(|i| {
                    delta_of(&i.path).and_then(|d| local(&i.path, n, &d)).is_some_and(|l| close(&l, &mine, 1e-9))
                });
                all.then_some(mine)
            };
            match path.iter().rev().find_map(|&n| agree(n).map(|l| (n, l))) {
                Some((n, l)) => match moves.get(&n) {
                    Some(m) if !close(m, &l, 1e-9) => shared.push(w.object.name.clone()),
                    _ => {
                        moves.insert(n, l);
                    }
                },
                None => shared.push(w.object.name.clone()),
            }
        }
        if !shared.is_empty() {
            shared.sort();
            shared.dedup();
            return Err(BreadSaveError::SharedCopies(shared));
        }
        for (&n, l) in &moves {
            let own = crate::bread_scene::affine(original.scene.nodes[n].transform.as_ref());
            self.file.scene.nodes[n].transform = crate::bread_scene::transform(&compose(l, &own));
        }
        // Every copy kept stands where its object was taken, and no other
        // moved: a move written at a shared node is checked on each copy.
        if !moves.is_empty() {
            let titles = HashMap::new();
            let after = crate::bread_scene::walk(&self.file.scene, &titles).map_err(|e| BreadSaveError::Encode(e.to_string()))?;
            let mut wrong: Vec<String> = Vec::new();
            for (inst, now) in reading.instances.iter().zip(&after) {
                let want = delta_of(&inst.path).map_or(inst.world, |d| compose(&d, &inst.world));
                if !close(&now.world, &want, 1e-9) {
                    let name = written.iter().find(|x| x.kept.as_ref() == Some(&inst.path)).map_or_else(|| node_label(original, inst.leaf), |x| x.object.name.clone());
                    wrong.push(name);
                }
            }
            if !wrong.is_empty() {
                wrong.sort();
                wrong.dedup();
                return Err(BreadSaveError::SharedCopies(wrong));
            }
        }

        // Out with the deleted nodes, every index renumbered.
        if !removed.is_empty() {
            self.remove_nodes(&removed)?;
        }

        // The entries as they stand before nudl writes its own: when nudl's
        // say the same, the list keeps its order (and its bytes).
        let before = (self.file.surface.clone(), self.file.volumes.clone(), self.file.program_data.clone());
        // nudl's entries are written again below, but for those it cannot
        // read (a newer nudl's): they stay unless one about the same
        // subject replaces them.
        self.file.program_data.retain(|e| e.program != PROGRAM || !readable(e));
        let counts_after = {
            let titles = HashMap::new();
            let after = crate::bread_scene::walk(&self.file.scene, &titles).map_err(|e| BreadSaveError::Encode(e.to_string()))?;
            crate::bread_scene::reach_counts(self.file.scene.nodes.len(), &after)
        };
        // New leaves for copies and new objects; their meshes stored once.
        let mut new_meshes: HashMap<*const IndexedMesh, usize> = HashMap::new();
        let file_frame = written.iter().find_map(|w| {
            let l = w.link?;
            w.kept.as_ref()?;
            Some(compose(&compose(&l.world, &invert(&l.to_object)?), &invert(&l.bed)?))
        });
        for w in &mut written {
            if let Some(path) = &w.kept {
                let new_path: Vec<usize> = path.iter().filter_map(|&n| self.remap.nodes[n]).collect();
                w.leaf = *new_path.last().unwrap_or(&usize::MAX);
                w.own = own_node(&new_path, &counts_after);
                continue;
            }
            let (mesh, world) = match (w.link, w.to_object) {
                // A copy of a leaf: shows the leaf's mesh.
                (Some(l), Some(_)) => {
                    let index = crate::bread_scene::leaf_mesh_index(&original.scene, l.leaf).and_then(|m| self.remap.meshes[m]);
                    let Some(index) = index else { continue };
                    (index, compose(&w.delta, &l.world))
                }
                _ => {
                    let key = Arc::as_ptr(&w.object.mesh);
                    let index = *new_meshes.entry(key).or_insert_with(|| {
                        self.file.scene.meshes.push(object_mesh(&w.object.mesh));
                        self.file.scene.meshes.len() - 1
                    });
                    let world = compose(&file_frame.unwrap_or(IDENTITY), &w.object.world_affine());
                    (index, world)
                }
            };
            self.file.scene.nodes.push(Node {
                meta: Some(Meta { name: Some(w.object.name.clone()), comment: None }),
                transform: crate::bread_scene::transform(&world),
                kind: NodeKind::Leaf { mesh },
            });
            let leaf = self.file.scene.nodes.len() - 1;
            self.file.scene.roots.push(leaf);
            w.leaf = leaf;
            w.own = Some(leaf);
        }

        self.write_paint(&written)?;
        self.write_volumes(&written)?;
        self.write_program_data(&written, &reading)?;
        keep_order(&mut self.file.surface, before.0);
        keep_order(&mut self.file.volumes, before.1);
        keep_order(&mut self.file.program_data, before.2);
        self.compact_meshes();
        // A chunk nudl does not know may name a renumbered index: dropped
        // then, and only then (SPEC §7.4).
        if self.renumbered {
            self.file.other_chunks.clear();
        }
        // Where each object stands now, for the next save.
        let titles = HashMap::new();
        let after = crate::bread_scene::walk(&self.file.scene, &titles).map_err(|e| BreadSaveError::Encode(e.to_string()))?;
        self.relinks = written
            .iter()
            .map(|w| {
                if w.leaf == usize::MAX {
                    return None;
                }
                let path = match &w.kept {
                    Some(old) => old.iter().filter_map(|&n| self.remap.nodes[n]).collect(),
                    None => vec![w.leaf],
                };
                let world = after.iter().find(|i| i.path == path)?.world;
                Some(Relink {
                    leaf: w.leaf,
                    path,
                    world,
                    to_object: w.to_object.unwrap_or(IDENTITY),
                    hollow: w.kept.is_some() && w.link.is_some_and(|l| l.hollow),
                })
            })
            .collect();
        Ok(())
    }

    /// Takes `removed` out of the scene and renumbers every index in every
    /// entry; entries about a removed node go, whoever owns them.
    fn remove_nodes(&mut self, removed: &HashSet<usize>) -> Result<(), BreadSaveError> {
        let scene = &mut self.file.scene;
        let n = scene.nodes.len();
        // What goes with them: a removed group's children, a reference to a
        // removed subtree, and a subtree whose last reference went (one no
        // reference showed before is left as it was).
        let referenced = |s: usize, gone: &HashSet<usize>| {
            scene.nodes.iter().enumerate().any(|(i, node)| !gone.contains(&i) && matches!(node.kind, NodeKind::Reference { subtree } if subtree == s))
        };
        let shown_before: Vec<bool> = (0..scene.subtrees.len()).map(|s| referenced(s, &HashSet::new())).collect();
        let mut removed = removed.clone();
        loop {
            let before = removed.len();
            for (i, node) in scene.nodes.iter().enumerate() {
                let gone = match &node.kind {
                    NodeKind::Reference { subtree } => scene.subtrees.get(*subtree).is_some_and(|r| removed.contains(r)),
                    _ => false,
                };
                if gone || removed.contains(&i) {
                    removed.insert(i);
                    if let NodeKind::Group { children } = &node.kind {
                        removed.extend(children.iter().copied());
                    }
                }
            }
            for (s, &root) in scene.subtrees.iter().enumerate() {
                if shown_before[s] && !referenced(s, &removed) {
                    removed.insert(root);
                }
            }
            if removed.len() == before {
                break;
            }
        }
        let removed = &removed;
        // A removed subtree root takes its subtree, whose references must
        // all be gone too.
        let mut map: Vec<Option<usize>> = vec![None; n];
        let mut next = 0;
        for (i, slot) in map.iter_mut().enumerate() {
            if !removed.contains(&i) {
                *slot = Some(next);
                next += 1;
            }
        }
        let subtree_map: Vec<Option<usize>> = {
            let mut next = 0;
            scene
                .subtrees
                .iter()
                .map(|&root| {
                    map[root].map(|_| {
                        next += 1;
                        next - 1
                    })
                })
                .collect()
        };
        let mut nodes = Vec::with_capacity(next);
        for (i, node) in std::mem::take(&mut scene.nodes).into_iter().enumerate() {
            if map[i].is_none() {
                continue;
            }
            let kind = match node.kind {
                NodeKind::Group { children } => NodeKind::Group { children: children.iter().filter_map(|&c| map[c]).collect() },
                NodeKind::Reference { subtree } => match subtree_map.get(subtree).copied().flatten() {
                    Some(s) => NodeKind::Reference { subtree: s },
                    None => return Err(BreadSaveError::Encode("a reference to a removed part stays".to_owned())),
                },
                other => other,
            };
            nodes.push(Node { kind, ..node });
        }
        scene.nodes = nodes;
        scene.roots = scene.roots.iter().filter_map(|&r| map[r]).collect();
        scene.subtrees = scene.subtrees.iter().filter_map(|&r| map[r]).collect();
        let f = &mut self.file;
        let node = |i: usize| map.get(i).copied().flatten();
        f.supports = f
            .supports
            .iter()
            .filter_map(|e| Some(bread_format::SupportEntry { model: node(e.model)?, support: node(e.support)?, ..e.clone() }))
            .collect();
        f.hollows = f.hollows.iter().filter_map(|e| Some(bread_format::HollowEntry { model: node(e.model)?, ..e.clone() })).collect();
        f.support_previews = f
            .support_previews
            .iter()
            .filter_map(|e| Some(bread_format::SupportPreview { leaf: node(e.leaf)?, ..e.clone() }))
            .collect();
        f.surface = f.surface.iter().filter_map(|e| Some(SurfaceEntry { leaf: node(e.leaf)?, ..e.clone() })).collect();
        f.roles = f.roles.iter().filter_map(|e| Some(bread_format::RoleEntry { leaf: node(e.leaf)?, ..*e })).collect();
        f.metadata = f
            .metadata
            .iter()
            .filter_map(|e| {
                let n = match e.node {
                    Some(n) => Some(node(n)?),
                    None => None,
                };
                Some(bread_format::MetadataEntry { node: n, ..e.clone() })
            })
            .collect();
        f.volumes = f.volumes.iter().filter_map(|e| Some(VolumeEntry { model: node(e.model)?, ..e.clone() })).collect();
        f.program_data = f
            .program_data
            .iter()
            .filter_map(|e| {
                let n = match e.node {
                    Some(n) => Some(node(n)?),
                    None => None,
                };
                Some(ProgramEntry { node: n, ..e.clone() })
            })
            .collect();
        self.renumbered |= map.iter().enumerate().any(|(i, m)| m.is_some_and(|m| m != i));
        self.remap.nodes = map;
        Ok(())
    }

    /// nudl's paint: one kind 3 entry per leaf; paint that names no program
    /// gets its owner.
    fn write_paint(&mut self, written: &[Written<'_>]) -> Result<(), BreadSaveError> {
        let generator_breadslicer = self.original.metadata.iter().any(|e| {
            e.node.is_none() && e.key == "generator" && e.as_text().is_some_and(|t| t.trim().to_ascii_lowercase().starts_with("breadslicer"))
        });
        // Version 1 paint: kind 0 is Breadslicer's (detail is for resin);
        // kinds 1 and 2 Breadslicer's when the file says Breadslicer wrote
        // it, else nudl takes them as its own.
        for e in &mut self.file.surface {
            if e.program.is_none() {
                let breadslicer = e.kind == PAINT_DETAIL || generator_breadslicer;
                e.program = Some(if breadslicer { bread_format::BREADSLICER } else { PROGRAM }.to_owned());
            }
        }
        for w in written {
            if !w.object.fuzzy_paint.is_empty() {
                self.notes.push(SaveNote::FuzzyPaintNotSaved(w.object.name.clone()));
            }
        }
        let mut done: HashSet<usize> = HashSet::new();
        for w in written {
            if w.leaf == usize::MAX || !done.insert(w.leaf) {
                let painted = !w.object.support_paint.is_empty() || !w.object.fuzzy_paint.is_empty();
                if w.leaf != usize::MAX && (painted || !w.object.volumes.is_empty()) {
                    self.notes.push(SaveNote::SharedCopy(w.object.name.clone()));
                }
                continue;
            }
            let Some(mesh) = self.file.scene.leaf_mesh(w.leaf) else { continue };
            let mesh = mesh.clone();
            let fp = fingerprint(&mesh);
            if w.link.is_some_and(|l| l.hollow) {
                if w.link.is_some_and(|l| !same_paint(&w.object.support_paint, &l.paint)) {
                    self.notes.push(SaveNote::PaintOnHollow(w.object.name.clone()));
                }
                continue;
            }
            let faces: Vec<[u32; 3]> = w.object.mesh.faces().iter().map(face_indices).collect();
            let orders = bread_doc::corner_orders(&mesh, w.object.mesh.vertices().len(), &faces);
            let Some(orders) = orders else {
                if w.link.is_none_or(|l| !same_paint(&w.object.support_paint, &l.paint)) {
                    self.notes.push(SaveNote::RebuiltMesh(w.object.name.clone()));
                }
                continue;
            };
            let paint = w.object.support_paint.relisted(|t| bread_doc::inverse_order(orders[t as usize]));
            let entries: Vec<&SurfaceEntry> = self.file.surface.iter().filter(|e| e.leaf == w.leaf).collect();
            // What nudl reads from the file now: the original's, the owners
            // just named; nothing to write when it is the paint.
            let in_file = bread_doc::leaf_paint(&entries, &mesh, &fp);
            let mine = |e: &SurfaceEntry| e.program.as_deref() == Some(PROGRAM);
            if paint == in_file {
                continue;
            }
            let leaf = w.leaf;
            self.file
                .surface
                .retain(|e| !(e.leaf == leaf && mine(e) && matches!(e.kind, PAINT_SUPPORTS_MUST_TOUCH | PAINT_SUPPORTS_MUST_NOT_TOUCH | PAINT_SUPPORTS_BOTH_WAYS)));
            if let Some(doc) = bread_doc::paint_document(&paint, &mesh, &fp) {
                let document = encode_paint(&doc).map_err(|e| BreadSaveError::Encode(e.to_string()))?;
                self.file.surface.push(SurfaceEntry {
                    program: Some(PROGRAM.to_owned()),
                    leaf,
                    kind: PAINT_SUPPORTS_BOTH_WAYS,
                    version: doc.version(),
                    document,
                });
            }
        }
        self.file.surface.sort_by(|a, b| (a.program.as_deref(), a.leaf, a.kind).cmp(&(b.program.as_deref(), b.leaf, b.kind)));
        Ok(())
    }

    /// nudl's volumes, kinds 1 to 3: an entry that still says the same is
    /// kept as it was read.
    fn write_volumes(&mut self, written: &[Written<'_>]) -> Result<(), BreadSaveError> {
        let mut done: HashSet<usize> = HashSet::new();
        for w in written {
            if w.leaf == usize::MAX || !done.insert(w.leaf) {
                continue;
            }
            if w.link.is_some_and(|l| w.kept.is_some() && Arc::ptr_eq(&w.object.volumes, &l.volumes)) {
                continue;
            }
            let leaf = w.leaf;
            let Some(model_mesh) = self.file.scene.leaf_mesh(leaf) else { continue };
            let model = Some(bread_doc::hex(&fingerprint(model_mesh)));
            // Object space to the leaf's mesh space.
            let to_leaf = match w.to_object {
                Some(t) => invert(&t).ok_or_else(|| BreadSaveError::MeshChanged(w.object.name.clone()))?,
                None => IDENTITY,
            };
            let mut old: Vec<VolumeEntry> = Vec::new();
            self.file.volumes.retain(|e| {
                let mine = e.model == leaf
                    && e.program == PROGRAM
                    && (matches!(e.kind, VOLUME_SUPPORT_ENFORCER | VOLUME_SUPPORT_BLOCKER)
                        || e.kind == VOLUME_MODIFIER && bread_doc::from_bytes::<VolumeDoc>(e.version, &e.document).is_some());
                if mine {
                    old.push(e.clone());
                }
                !mine
            });
            // A copy shows its source's mesh: its source's entries, the same
            // in the leaf's space, are taken again as they are.
            let source: Vec<VolumeEntry> = match (&w.kept, w.link) {
                (None, Some(l)) => match self.remap.nodes.get(l.leaf).copied().flatten() {
                    Some(src) => self.file.volumes.iter().filter(|e| e.model == src && e.program == PROGRAM).cloned().collect(),
                    None => Vec::new(),
                },
                _ => Vec::new(),
            };
            for v in w.object.volumes.iter() {
                let kind = match v.kind {
                    VolumeKind::SupportEnforcer => VOLUME_SUPPORT_ENFORCER,
                    VolumeKind::SupportBlocker => VOLUME_SUPPORT_BLOCKER,
                    VolumeKind::Modifier => VOLUME_MODIFIER,
                    VolumeKind::Negative | VolumeKind::Part => continue,
                };
                let settings = if kind == VOLUME_MODIFIER { v.settings.as_ref().clone() } else { Vec::new() };
                let name = (!v.name.is_empty()).then(|| v.name.clone());
                let same = old.iter().position(|e| {
                    e.kind == kind
                        && e.name == name
                        && (kind != VOLUME_MODIFIER
                            || bread_doc::from_bytes::<VolumeDoc>(e.version, &e.document).is_some_and(|d| d.settings == settings))
                        && self.file.scene.meshes.get(e.mesh).is_some_and(|m| same_volume(m, e, v, &to_leaf))
                });
                if let Some(i) = same {
                    self.file.volumes.push(old.swap_remove(i));
                    continue;
                }
                let shared = source.iter().find(|e| {
                    e.kind == kind
                        && e.name == name
                        && (kind != VOLUME_MODIFIER
                            || bread_doc::from_bytes::<VolumeDoc>(e.version, &e.document).is_some_and(|d| d.settings == settings))
                        && self.file.scene.meshes.get(e.mesh).is_some_and(|m| same_volume(m, e, v, &to_leaf))
                });
                if let Some(e) = shared {
                    self.file.volumes.push(VolumeEntry { model: leaf, ..e.clone() });
                    continue;
                }
                self.file.scene.meshes.push(object_mesh(&v.mesh));
                let document = bread_doc::to_bytes(&VolumeDoc { model: model.clone(), settings });
                self.file.volumes.push(VolumeEntry {
                    model: leaf,
                    kind,
                    mesh: self.file.scene.meshes.len() - 1,
                    name,
                    transform: crate::bread_scene::transform(&to_leaf),
                    program: PROGRAM.to_owned(),
                    version: bread_doc::DOC_VERSION,
                    document,
                });
            }
        }
        self.file.volumes.sort_by_key(|e| (e.model, e.kind));
        Ok(())
    }

    /// nudl's `PROG` entries: one per object with something to say, and
    /// the plates with every object's place when places are written.
    fn write_program_data(&mut self, written: &[Written<'_>], reading: &Reading<'_>) -> Result<(), BreadSaveError> {
        let original_places = self
            .original
            .program_data
            .iter()
            .any(|e| e.program == PROGRAM && e.node.is_none() && readable(e));
        // A plate with marks is always written (with the places its marks'
        // heights hang on).
        let default_plates = self.input.plates.len() <= 1
            && self.input.plates.iter().all(|p| p.name.is_empty() && !p.locked && p.settings.is_empty() && p.custom_gcodes.is_empty());
        let places = original_places || !default_plates || written.iter().any(|w| w.moved || w.kept.is_none());
        // The edited scene's world transforms, by path end.
        let titles = HashMap::new();
        let worlds: HashMap<usize, Affine> = crate::bread_scene::walk(&self.file.scene, &titles)
            .map_err(|e| BreadSaveError::Encode(e.to_string()))?
            .into_iter()
            .map(|i| (i.leaf, i.world))
            .collect();
        let mut subjects: HashSet<usize> = HashSet::new();
        for w in written {
            let Some(own) = w.own else {
                let o = w.object;
                if o.filaments.len() > 1 || o.filaments.first().is_some_and(|r| r.1 != 0) || !o.settings.is_empty() || !o.layer_ranges.is_empty() {
                    self.notes.push(SaveNote::SharedCopy(o.name.clone()));
                }
                continue;
            };
            if !subjects.insert(own) {
                continue;
            }
            let o = w.object;
            let Some(mesh) = self.file.scene.leaf_mesh(w.leaf) else { continue };
            let faces_kept = match w.link {
                None => true,
                Some(l) if l.hollow => false,
                Some(_) => {
                    let faces: Vec<[u32; 3]> = o.mesh.faces().iter().map(face_indices).collect();
                    bread_doc::corner_orders(mesh, o.mesh.vertices().len(), &faces).is_some()
                }
            };
            let mut doc = ObjectDoc {
                settings: o.settings.as_ref().clone(),
                layer_ranges: o.layer_ranges.iter().map(bread_doc::RangeDoc::from).collect(),
                ..ObjectDoc::default()
            };
            if o.filaments != [(0, 0)] {
                if o.filaments.len() > 1 && !faces_kept {
                    self.notes.push(SaveNote::RebuiltMesh(o.name.clone()));
                    doc.filaments = Some(vec![(0, o.slot())]);
                } else {
                    doc.filaments = Some(o.filaments.clone());
                }
            }
            if places {
                let kept_place = w
                    .kept
                    .as_ref()
                    .filter(|_| !w.moved)
                    .and_then(|path| reading.instances.iter().find(|i| &i.path == path))
                    .and_then(|i| reading.doc(i))
                    .and_then(|d| d.place);
                let leaf_world = worlds.get(&w.leaf).copied().unwrap_or(IDENTITY);
                doc.place = Some(match kept_place {
                    Some(p) if close(&p.leaf, &leaf_world, 1e-9) => p,
                    _ => PlaceDoc { leaf: leaf_world, bed: compose(&o.world_affine(), &w.to_object.unwrap_or(IDENTITY)) },
                });
            }
            if doc.place.is_some() || doc.filaments.as_ref().is_some_and(|f| f.len() > 1) {
                doc.mesh = Some(bread_doc::hex(&fingerprint(mesh)));
            }
            if doc.is_empty() {
                continue;
            }
            self.file.program_data.retain(|e| !(e.program == PROGRAM && e.node == Some(own)));
            self.file.program_data.push(ProgramEntry {
                program: PROGRAM.to_owned(),
                node: Some(own),
                version: bread_doc::DOC_VERSION,
                document: bread_doc::to_bytes(&doc),
            });
        }
        if places {
            let plates = self
                .input
                .plates
                .iter()
                .map(|p| PlateDoc {
                    name: p.name.clone(),
                    locked: p.locked,
                    settings: p.settings.clone(),
                    custom_gcode: bread_doc::CustomGcodeDoc::of(&p.custom_gcodes),
                })
                .collect::<Vec<_>>();
            let plates = if plates.is_empty() { vec![PlateDoc::default()] } else { plates };
            self.file.program_data.retain(|e| !(e.program == PROGRAM && e.node.is_none()));
            self.file.program_data.push(ProgramEntry {
                program: PROGRAM.to_owned(),
                node: None,
                version: bread_doc::DOC_VERSION,
                document: bread_doc::to_bytes(&FileDoc { plates }),
            });
        }
        // nudl's entries keep the bytes they had when they say the same.
        let before: Vec<&ProgramEntry> = self.original.program_data.iter().filter(|e| e.program == PROGRAM).collect();
        let nodes = &self.remap.nodes;
        for e in self.file.program_data.iter_mut().filter(|e| e.program == PROGRAM) {
            // The original subject (a node appended now had none).
            let old: Option<Option<usize>> = match e.node {
                None => Some(None),
                Some(n) => nodes.iter().position(|&m| m == Some(n)).map(Some),
            };
            if let Some(old) = old
                && let Some(b) = before.iter().find(|b| b.node == old)
                && from_doc_equal(b, e)
            {
                e.document.clone_from(&b.document);
                e.version = b.version;
            }
        }
        self.file.program_data.sort_by(|a, b| (&a.program, a.node.unwrap_or(usize::MAX)).cmp(&(&b.program, b.node.unwrap_or(usize::MAX))));
        Ok(())
    }

    /// Meshes this save left unused (shown and named by nothing now, though
    /// they were: the meshes of deleted objects, a hollow's original, an
    /// old volume of nudl's): taken out, the others renumbered.
    fn compact_meshes(&mut self) {
        let scene = &self.file.scene;
        let mut used: HashSet<usize> = scene.mesh_resources.iter().copied().collect();
        used.extend(scene.nodes.iter().filter_map(|n| match n.kind {
            NodeKind::Leaf { mesh } => Some(mesh),
            _ => None,
        }));
        used.extend(self.file.hollows.iter().map(|h| h.original));
        used.extend(self.file.volumes.iter().map(|v| v.mesh));
        let original_count = self.original.scene.meshes.len();
        let gone: HashSet<usize> = (0..original_count).filter(|i| !used.contains(i) && was_used(self.original, *i)).collect();
        if gone.is_empty() {
            return;
        }
        let total = self.file.scene.meshes.len();
        let mut map: Vec<Option<usize>> = vec![None; total];
        let mut next = 0;
        for (i, slot) in map.iter_mut().enumerate() {
            if !gone.contains(&i) {
                *slot = Some(next);
                next += 1;
            }
        }
        let meshes = std::mem::take(&mut self.file.scene.meshes);
        self.file.scene.meshes = meshes.into_iter().enumerate().filter(|(i, _)| map[*i].is_some()).map(|(_, m)| m).collect();
        let m = |i: usize| map[i].unwrap_or(i);
        let scene = &mut self.file.scene;
        scene.mesh_resources = scene.mesh_resources.iter().map(|&i| m(i)).collect();
        for node in &mut scene.nodes {
            if let NodeKind::Leaf { mesh } = &mut node.kind {
                *mesh = m(*mesh);
            }
        }
        for h in &mut self.file.hollows {
            h.original = m(h.original);
        }
        for v in &mut self.file.volumes {
            v.mesh = m(v.mesh);
        }
        self.remap.meshes = (0..original_count).map(|i| map[i]).collect();
        self.renumbered |= self.remap.meshes.iter().enumerate().any(|(i, m)| m.is_some_and(|m| m != i));
    }
}

/// The first part of two files that differs, for the message.
fn difference(a: &BreadFile, b: &BreadFile) -> &'static str {
    let parts: [(&str, bool); 12] = [
        ("scene", a.scene != b.scene),
        ("settings", a.settings != b.settings),
        ("supports", a.supports != b.supports),
        ("hollows", a.hollows != b.hollows),
        ("thumbnail", a.thumbnail != b.thumbnail),
        ("support previews", a.support_previews != b.support_previews),
        ("surface paint", a.surface != b.surface),
        ("roles", a.roles != b.roles),
        ("metadata", a.metadata != b.metadata),
        ("volumes", a.volumes != b.volumes),
        ("program data", a.program_data != b.program_data),
        ("other chunks", a.other_chunks != b.other_chunks),
    ];
    parts.iter().find(|(_, d)| *d).map_or("nothing", |(n, _)| n)
}

/// Whether the original showed or named mesh `i`.
fn was_used(file: &BreadFile, i: usize) -> bool {
    file.scene.mesh_resources.contains(&i)
        || file.scene.nodes.iter().any(|n| matches!(n.kind, NodeKind::Leaf { mesh } if mesh == i))
        || file.hollows.iter().any(|h| h.original == i)
        || file.volumes.iter().any(|v| v.mesh == i)
}

/// `list` as `before` had it when it holds the same entries, in any order:
/// nudl sorts what it writes (SPEC §10.1, §13.1, §14.1) but leaves an
/// unchanged list alone.
fn keep_order<T: PartialEq>(list: &mut Vec<T>, before: Vec<T>) {
    if list.len() == before.len() && before.iter().all(|e| list.contains(e)) && list.iter().all(|e| before.contains(e)) {
        *list = before;
    }
}

/// Whether nudl reads `e`, one of its `PROG` entries.
fn readable(e: &ProgramEntry) -> bool {
    match e.node {
        None => bread_doc::from_bytes::<FileDoc>(e.version, &e.document).is_some(),
        Some(_) => bread_doc::from_bytes::<ObjectDoc>(e.version, &e.document).is_some(),
    }
}

/// Two of nudl's documents that say the same (one may be written with
/// other number spellings).
fn from_doc_equal(a: &ProgramEntry, b: &ProgramEntry) -> bool {
    if a.version != b.version {
        return false;
    }
    if a.node.is_none() {
        return bread_doc::from_bytes::<FileDoc>(a.version, &a.document) == bread_doc::from_bytes::<FileDoc>(b.version, &b.document);
    }
    bread_doc::from_bytes::<ObjectDoc>(a.version, &a.document) == bread_doc::from_bytes::<ObjectDoc>(b.version, &b.document)
}

fn same_paint(a: &Arc<PaintData>, b: &Arc<PaintData>) -> bool {
    Arc::ptr_eq(a, b) || a == b
}

/// Whether the volume entry `e` (mesh `m`) is `v` in the leaf's space.
fn same_volume(m: &Mesh, e: &VolumeEntry, v: &Volume, to_leaf: &Affine) -> bool {
    if m.vertices.len() != v.mesh.vertices().len() || m.triangles.len() != v.mesh.faces().len() {
        return false;
    }
    let t = crate::bread_scene::affine(e.transform.as_ref());
    let size = v.mesh.vertices().iter().fold(1.0f64, |s, p| s.max(f64::from(p[0].abs().max(p[1].abs()).max(p[2].abs()))));
    let tol = 1e-5 * size;
    m.vertices.iter().zip(v.mesh.vertices()).all(|(a, b)| {
        let p = apply(&t, a.map(f64::from));
        let q = apply(to_leaf, [f64::from(b[0]), f64::from(b[1]), f64::from(b[2])]);
        (0..3).all(|k| (p[k] - q[k]).abs() <= tol)
    }) && m.triangles.iter().zip(v.mesh.faces()).all(|(a, f)| {
        let f = face_indices(f);
        f == *a || f == [a[0], a[2], a[1]]
    })
}

/// How the object's mesh relates to its leaf's now, and how the leaf
/// moved: `(leaf mesh to object mesh, the leaf's world change, moved)`.
fn pose(o: &Object, l: &BreadLink) -> Result<(Option<Affine>, Affine, bool), BreadSaveError> {
    // The object's mesh against the one it opened with: a mirror flips it.
    let edit = if Arc::ptr_eq(&o.mesh, &l.mesh) {
        IDENTITY
    } else {
        let before = l.mesh.vertices();
        let now = o.mesh.vertices();
        if before.len() != now.len() {
            return Err(BreadSaveError::MeshChanged(o.name.clone()));
        }
        let pts = |v: &sc_mesh_core::Vertex| [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])];
        let (f, worst) = fit(before.iter().zip(now).map(|(a, b)| (pts(a), pts(b)))).ok_or_else(|| BreadSaveError::MeshChanged(o.name.clone()))?;
        let size = before.iter().fold(1.0f64, |s, p| s.max(f64::from(p[0].abs().max(p[1].abs()).max(p[2].abs()))));
        if worst > 1e-4 * size {
            return Err(BreadSaveError::MeshChanged(o.name.clone()));
        }
        f
    };
    let to_object = compose(&edit, &l.to_object);
    let now = o.world_affine();
    if now == l.bed && edit == IDENTITY {
        return Ok((Some(to_object), IDENTITY, false));
    }
    let bad = || BreadSaveError::MeshChanged(o.name.clone());
    // The object's change in its mesh's space (from where it stood once
    // its file had opened), taken to the file's space: W L⁻¹ K L W⁻¹.
    let k = compose(&invert(&l.bed).ok_or_else(bad)?, &compose(&now, &edit));
    let file_of = compose(&l.world, &invert(&l.to_object).ok_or_else(bad)?);
    let delta = compose(&file_of, &compose(&k, &invert(&file_of).ok_or_else(bad)?));
    let moved = !close(&delta, &IDENTITY, 1e-12);
    Ok((Some(to_object), if moved { delta } else { IDENTITY }, moved))
}

/// An object's mesh as a mesh of the file.
fn object_mesh(m: &IndexedMesh) -> Mesh {
    Mesh {
        meta: None,
        vertices: m.vertices().iter().map(|v| [v[0], v[1], v[2]]).collect(),
        triangles: m.faces().iter().map(face_indices).collect(),
    }
}

fn node_label(file: &BreadFile, node: usize) -> String {
    file.scene
        .nodes
        .get(node)
        .and_then(|n| n.meta.as_ref())
        .and_then(|m| m.name.clone())
        .unwrap_or_else(|| format!("node {node}"))
}
