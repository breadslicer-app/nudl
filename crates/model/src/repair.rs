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

use sc_mesh_core::IndexedMesh;
use sc_mesh_core::indexed_mesh::repair::repaired_copy;
use sc_mesh_core::indexed_mesh::{MeshFix, RepairPasses};

/// What the repair changed in an object's mesh (Bambu's
/// `RepairedMeshErrors`, counted as `sc_mesh_core` repairs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Repaired {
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
    if mesh.faces().is_empty() || mesh.is_sliceable() {
        return None;
    }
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

/// The note to tell about an object's repair (English).
#[must_use]
pub fn repair_note(name: &str, r: &Repaired) -> String {
    format!("{name}: the mesh had errors, repaired on opening: {r}")
}
