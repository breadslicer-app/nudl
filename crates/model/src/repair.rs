//! Mesh repair on import, as Bambu Studio repairs every model it loads
//! (`TriangleMesh.cpp` `trianglemesh_repair_on_import`, admesh): flipped
//! faces, open edges, degenerate and repeated faces.
//!
//! Only a mesh the slicer would refuse is touched ([`IndexedMesh::is_sliceable`]):
//! a sound mesh keeps every vertex and face as the file has them, so its
//! output never changes. The repair is `sc_mesh_core`'s (Breadslicer's):
//! where admesh leaves a hole open and Bambu's slicer closes the gap in each
//! layer, it fills the hole in 3D, which gives the same layers on the
//! defects downloaded models have (a missing or flipped facet).
//!
//! When Caliper is installed and turned on ([`crate::use_caliper`]), it gets
//! the mesh first, as in Breadslicer; its mesh is kept only if it slices,
//! else nudl's own repair runs ([`crate::caliper`]).
//!
//! A mesh with no error Bambu sees ([`has_visible_errors`]) but that nudl's
//! slicer still refuses (solids touching along edges it cannot separate on
//! its own) is only prepared: nudl's quick repair, no Caliper, and nothing
//! told ([`Repaired::quiet`]), when that loses nothing (no paint or
//! filament hangs on faces it changes) and the mesh then slices. Otherwise
//! it takes the usual way, and is told. Bambu Studio reports such files as
//! sound.

use sc_mesh_core::IndexedMesh;
use sc_mesh_core::indexed_mesh::repair::repaired_copy;
use sc_mesh_core::indexed_mesh::validated::MeshEdgeManifoldError;
use sc_mesh_core::indexed_mesh::{MeshFix, RepairPasses};

/// What the repair changed in an object's mesh (Bambu's
/// `RepairedMeshErrors`, counted as `sc_mesh_core` repairs).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Repaired {
    /// Caliper repaired it (its version); the counts below are nudl's own
    /// repair's, which then had nothing to do on that part.
    pub caliper: Option<String>,
    /// Faces turned to wind as their neighbours (Bambu's "facets reversed").
    pub flipped_faces: usize,
    /// Holes closed, and the faces that closed them.
    pub holes_filled: usize,
    pub faces_added: usize,
    /// Faces dropped: degenerate (a vertex twice, zero-area slivers),
    /// stored twice, glued face to face, or left without a neighbour.
    pub faces_removed: usize,
    /// Vertices of open edges merged with a neighbour (cracks closed).
    pub vertices_welded: usize,
    /// Edges shared by more than 2 faces, split so touching parts separate.
    pub edges_split: usize,
    /// The face list changed beyond flips (faces added, removed or
    /// reordered): what was keyed by face (painted supports,
    /// triangle-range filaments) no longer fits.
    pub rebuilt: bool,
    /// The mesh had no error Bambu sees: it was only readied for nudl's
    /// slicer, and the user is not told.
    pub quiet: bool,
}

impl Repaired {
    fn from_fixes(fixes: &[MeshFix]) -> Self {
        let mut r = Self::default();
        for fix in fixes {
            match fix {
                MeshFix::ReorientedFaces { faces } | MeshFix::TurnedShellsOutward { faces, .. } => r.flipped_faces += faces,
                MeshFix::FilledHoles { holes, added_faces, .. } => {
                    r.holes_filled += holes;
                    r.faces_added += added_faces;
                }
                MeshFix::RemovedZeroLengthEdgeFace { .. }
                | MeshFix::RemovedOutOfRangeFace { .. }
                | MeshFix::RemovedCollinearFaceByMerge { .. }
                | MeshFix::RemovedCollinearFaceBySplit { .. } => {
                    r.faces_removed += 1;
                }
                MeshFix::RemovedOppositeFaces { faces } | MeshFix::RemovedDuplicateFaces { faces } | MeshFix::RemovedUnpairedFaces { faces } => {
                    r.faces_removed += faces;
                }
                MeshFix::WeldedBoundaryVertices { vertices, collapsed_faces } => {
                    r.vertices_welded += vertices;
                    r.faces_removed += collapsed_faces;
                }
                MeshFix::SplitNonManifoldEdges { edges, .. } => r.edges_split += edges,
            }
        }
        r
    }

    /// Adds another part's repair.
    pub fn add(&mut self, other: &Self) {
        self.flipped_faces += other.flipped_faces;
        self.holes_filled += other.holes_filled;
        self.faces_added += other.faces_added;
        self.faces_removed += other.faces_removed;
        self.vertices_welded += other.vertices_welded;
        self.edges_split += other.edges_split;
        self.rebuilt |= other.rebuilt;
        self.quiet &= other.quiet;
        if self.caliper.is_none() {
            self.caliper.clone_from(&other.caliper);
        }
    }

    /// How many errors were repaired, as Bambu's object list counts them.
    #[must_use]
    pub fn errors(&self) -> usize {
        self.flipped_faces + self.holes_filled + self.faces_removed + self.vertices_welded + self.edges_split
    }
}

impl std::fmt::Display for Repaired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts = Vec::new();
        if let Some(v) = &self.caliper {
            parts.push(format!("with Caliper {v}"));
        }
        let n = |count: usize, one: &str, many: &str| format!("{count} {}", if count == 1 { one } else { many });
        if self.flipped_faces > 0 {
            parts.push(n(self.flipped_faces, "face flipped", "faces flipped"));
        }
        if self.holes_filled > 0 {
            parts.push(format!("{} ({})", n(self.holes_filled, "hole filled", "holes filled"), n(self.faces_added, "face added", "faces added")));
        }
        if self.faces_removed > 0 {
            parts.push(n(self.faces_removed, "bad face removed", "bad faces removed"));
        }
        if self.vertices_welded > 0 {
            parts.push(n(self.vertices_welded, "vertex welded", "vertices welded"));
        }
        if self.edges_split > 0 {
            parts.push(n(self.edges_split, "shared edge split", "shared edges split"));
        }
        f.write_str(&parts.join(", "))
    }
}

/// Repairs `mesh` when the slicer would refuse it, and says what changed;
/// `None` (and `mesh` as it was) for a sound mesh, an empty one, or one the
/// repair cannot change.
pub fn repair_for_slicing(mesh: &mut IndexedMesh) -> Option<Repaired> {
    repair_for_slicing_keyed(mesh, false)
}

/// [`repair_for_slicing`] for a mesh whose faces carry data (`keyed`:
/// painted supports, per-face filaments): a repair that changes its faces
/// drops that, so it is never quiet.
pub fn repair_for_slicing_keyed(mesh: &mut IndexedMesh, keyed: bool) -> Option<Repaired> {
    if mesh.faces().is_empty() || mesh.is_sliceable() {
        return None;
    }
    if !has_visible_errors(mesh) {
        // Sound to Bambu: readied for the slicer, quickly and quietly, when
        // that loses nothing and the mesh then slices.
        let mut copy = mesh.clone();
        if let Some(r) = repair_here(&mut copy)
            && copy.is_sliceable()
            && !(keyed && r.rebuilt)
        {
            *mesh = copy;
            return Some(Repaired { quiet: true, ..r });
        }
    }
    #[cfg(not(target_os = "android"))]
    if let Some(caliper) = crate::caliper::lookup()
        && let Some(r) = repair_with_caliper(mesh, &caliper)
    {
        return Some(r);
    }
    repair_here(mesh)
}

/// Whether `mesh`, as the file has it, has what Bambu Studio (admesh)
/// counts as errors: a vertex out of range or not a number, a degenerate
/// face, an open edge, a face winding against its neighbour, or an edge of
/// an odd number of faces (a face stored twice). An edge where 4, 6, ...
/// faces meet, half of them walking it each way (solids touching along it,
/// as models exported in parts often have), is none: Bambu slices such a
/// mesh as it is and reports 0 errors. Faces that walk such an edge more one
/// way than the other wind against each other: an error.
#[must_use]
pub fn has_visible_errors(mesh: &IndexedMesh) -> bool {
    if mesh.validate_vertices().is_err() {
        return true;
    }
    let Ok(faces) = mesh.validated_faces() else { return true };
    match faces.validate_edge_manifold() {
        Ok(()) => false,
        Err(errors) => errors.iter().any(|e| match e {
            MeshEdgeManifoldError::NonManifoldEdge { edge, face_indices } if face_indices.len() % 2 == 0 => {
                let (u, v) = (usize::from(edge.0), usize::from(edge.1));
                let mut ways = 0i64;
                for &f in face_indices {
                    let c = mesh.faces()[usize::from(f)].vertices.map(usize::from);
                    for k in 0..3 {
                        let (a, b) = (c[k], c[(k + 1) % 3]);
                        if (a, b) == (u, v) {
                            ways += 1;
                        } else if (a, b) == (v, u) {
                            ways -= 1;
                        }
                    }
                }
                ways != 0
            }
            _ => true,
        }),
    }
}

/// Hands `mesh` to `caliper` and keeps its mesh only if it slices; `None`
/// (and `mesh` as it was) otherwise.
#[cfg(not(target_os = "android"))]
pub(crate) fn repair_with_caliper(mesh: &mut IndexedMesh, caliper: &crate::caliper::Caliper) -> Option<Repaired> {
    use crate::caliper::Outcome;
    match caliper.repair(mesh) {
        Outcome::Repaired(mut repaired) if repaired.is_sliceable() => {
            // Caliper writes geometry only: the name stays.
            repaired.set_meta(mesh.meta().clone());
            let r = Repaired {
                caliper: Some(caliper.version.clone()),
                rebuilt: !same_faces(mesh, &repaired),
                ..Repaired::default()
            };
            *mesh = repaired;
            Some(r)
        }
        Outcome::Repaired(_) => {
            eprintln!("[nudl] caliper: its mesh still did not slice; repairing it with nudl");
            None
        }
        Outcome::AlreadyClean => None,
        Outcome::Failed(why) => {
            eprintln!("[nudl] caliper: {why}; repairing it with nudl");
            None
        }
    }
}

/// nudl's own repair (mesh-core's).
fn repair_here(mesh: &mut IndexedMesh) -> Option<Repaired> {
    let (report, copy) = repaired_copy(mesh, RepairPasses::default_repair());
    let copy = copy?;
    let mut r = Repaired::from_fixes(&report.fixes);
    r.rebuilt = !same_faces(mesh, &copy);
    *mesh = copy;
    Some(r)
}

/// Whether `b` has `a`'s faces in `a`'s order, each with the same corners
/// (a flip only changes their order within the face).
fn same_faces(a: &IndexedMesh, b: &IndexedMesh) -> bool {
    let corners = |m: &IndexedMesh, i: usize| {
        let mut c = m.faces()[i].vertices.map(|v| <[f32; 3]>::from(m.vertices()[usize::from(v)]).map(f32::to_bits));
        c.sort_unstable();
        c
    };
    a.faces().len() == b.faces().len() && (0..a.faces().len()).all(|i| corners(a, i) == corners(b, i))
}

#[cfg(test)]
pub(crate) mod tests_support {
    use sc_mesh_core::{IndexedMesh, IndexedTriangle, Vertex};

    pub(crate) const SOUND: u8 = 0;
    pub(crate) const FLIPPED: u8 = 1;
    pub(crate) const MISSING: u8 = 2;

    /// A 20 mm cube wound outward, sound, with face 0 flipped, or without it.
    pub(crate) fn cube(defect: u8) -> IndexedMesh {
        let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let mut faces: Vec<[u32; 3]> = quads.iter().flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]]).collect();
        match defect {
            FLIPPED => faces[0].swap(1, 2),
            MISSING => {
                faces.remove(0);
            }
            _ => {}
        }
        let vertices = (0..8u32).map(|i| Vertex::new([i & 1, (i >> 1) & 1, (i >> 2) & 1].map(|k| k as f32 * 20.0))).collect();
        IndexedMesh::new(None, vertices, faces.into_iter().map(IndexedTriangle::from_raw_indices).collect())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::tests_support::{FLIPPED, MISSING, SOUND, cube};
    use super::*;
    use crate::caliper::Caliper;

    /// A stand-in for `caliper-cli`: a batch file that answers `repair <in>
    /// --output <out> ...` by copying `answer` to `<out>` and exiting with
    /// `code`.
    fn fake(dir: &std::path::Path, name: &str, answer: &IndexedMesh, code: i32) -> Caliper {
        let stl = dir.join(format!("{name}.stl"));
        let mut b = Vec::new();
        sc_mesh_formats::stl::write_stlb(answer, &mut b).unwrap();
        std::fs::write(&stl, b).unwrap();
        let exe = dir.join(format!("{name}.cmd"));
        std::fs::write(&exe, format!("@echo off\r\ncopy /y \"{}\" %4 >nul\r\nexit /b {code}\r\n", stl.display())).unwrap();
        Caliper { exe, version: "0.9.9-test".into() }
    }

    #[test]
    fn calipers_mesh_is_taken_only_when_it_slices() {
        let dir = std::env::temp_dir().join(format!("nudl-fake-caliper-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // It answers with a sound cube: kept, and told.
        let good = fake(&dir, "good", &cube(SOUND), 0);
        let mut mesh = cube(MISSING);
        let r = repair_with_caliper(&mut mesh, &good).expect("Caliper repaired it");
        assert_eq!(r.caliper.as_deref(), Some("0.9.9-test"));
        assert!(r.rebuilt);
        assert!(mesh.is_sliceable());
        assert_eq!(repair_note("cube", &r), "cube: the mesh had errors, repaired on opening: with Caliper 0.9.9-test");
        // Its mesh still does not slice, or it fails: nudl repairs it.
        for bad in [fake(&dir, "open", &cube(MISSING), 0), fake(&dir, "fails", &cube(SOUND), 6)] {
            let mut mesh = cube(FLIPPED);
            assert_eq!(repair_with_caliper(&mut mesh, &bad), None);
            assert_eq!(mesh.faces(), cube(FLIPPED).faces());
            let r = repair_here(&mut mesh).unwrap();
            assert_eq!((r.caliper, r.flipped_faces), (None, 1));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The note to tell about an object's repair (English).
#[must_use]
pub fn repair_note(name: &str, r: &Repaired) -> String {
    format!("{name}: the mesh had errors, repaired on opening: {r}")
}
