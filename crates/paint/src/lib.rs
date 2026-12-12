//! Painting the triangles of a mesh: a line-by-line port of Bambu Studio's
//! `TriangleSelector` (`libslic3r/TriangleSelector.{hpp,cpp}`, 02.07.01.62)
//! and of the strings its 3MF keeps per triangle (`FacetsAnnotation` in
//! `Model.cpp`).
//!
//! Each original triangle is the root of a tree: painting at a brush's edge
//! splits triangles (one, two or three sides at their midpoints) until the
//! sides are shorter than the brush allows, and every leaf has a [`State`].
//! Support enforcers (1) and blockers (2) use it now; fuzzy skin, seams and
//! colours (states 1..=32 are filaments) use the same structure.
//!
//! # Using it
//!
//! ```
//! use nudl_paint::{Cursor, CursorKind, ClippingPlane, PaintData, State, TriangleSelector, IDENTITY};
//!
//! // A mesh: welded vertices (neighbours come from shared indices) and faces.
//! let vertices = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]];
//! let faces = [[0u32, 1, 2]];
//! let mut sel = TriangleSelector::new(&vertices, &faces);
//!
//! // Load what a 3MF holds (per triangle `paint_supports` strings)...
//! sel.deserialize(&PaintData::from_strings([(0, "4")]));
//! assert!(sel.has_facets(State::ENFORCER));
//!
//! // ...paint with a brush at a hit point (mesh coordinates; the camera
//! // position too; `trafo` is the mesh-to-world transform)...
//! let cursor = Cursor::single(CursorKind::Circle, [2.0, 2.0, 0.0], [2.0, 2.0, 50.0], 1.0, &IDENTITY, ClippingPlane::default());
//! sel.select_patch(0, cursor, State::BLOCKER, true, 0.0);
//!
//! // ...draw it (one mesh per state)...
//! let blocked = sel.get_facets(State::BLOCKER);
//! assert!(!blocked.indices.is_empty());
//!
//! // ...and save it back.
//! let data = sel.serialize();
//! let strings: Vec<(u32, String)> = data.strings();
//! assert_eq!(strings.len(), 1);
//! ```
//!
//! - [`TriangleSelector::new`] takes the mesh (vertices, faces);
//!   [`TriangleSelector::deserialize`] / [`TriangleSelector::serialize`]
//!   move the painting in and out as [`PaintData`], whose
//!   [`PaintData::from_strings`] / [`PaintData::strings`] are the 3MF's
//!   per-triangle hex strings (`paint_supports`, `paint_seam`,
//!   `paint_color`, `paint_fuzzy_skin`; PrusaSlicer's `slic3rpe:*`).
//! - Brushes: [`Cursor::single`] (circle or sphere at a hit point),
//!   [`Cursor::double`] (the capsule between two hit points, for strokes),
//!   [`Cursor::height_range`]; then [`TriangleSelector::select_patch`] with
//!   the original face the ray hit. A circle paints only faces turned to the
//!   camera; triangle splitting follows the brush's edge.
//! - Fills: [`TriangleSelector::seed_fill_select_triangles`] (smart fill by
//!   angle) and [`TriangleSelector::bucket_fill_select_triangles`] mark
//!   leaves; [`TriangleSelector::get_seed_fill_contour`] outlines the mark
//!   for hover; [`TriangleSelector::seed_fill_apply_on_triangles`] paints it.
//! - Drawing: [`TriangleSelector::get_facets`] per state (or
//!   [`TriangleSelector::get_facets_per_state`]), or the conforming
//!   [`TriangleSelector::get_facets_strict`]. A renderer draws the `NONE`
//!   leaves in the model colour and the others in the state's colour.
//! - [`TriangleSelector::set_facet`] paints a whole original face;
//!   [`TriangleSelector::reset`] clears everything.
//!
//! Coordinates are `f32` as in libslic3r, so splits and strings come out as
//! Bambu's for the same strokes.

mod cursor;
mod data;
mod math;
mod mesh;
mod mirror;
mod selector;

#[cfg(test)]
mod tests;

pub use cursor::{ClippingPlane, Cursor, CursorKind};
pub use data::PaintData;
pub use math::{Affine, IDENTITY, Vec3};
pub use mesh::{face_neighbors, face_normals};
pub use selector::{Facets, TriangleSelector};

/// What a leaf is painted with (Bambu's `EnforcerBlockerType`): 0 none,
/// 1 enforcer / fuzzy skin / first filament, 2 blocker / second filament,
/// up to 32 filaments.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct State(pub u8);

impl State {
    pub const NONE: Self = Self(0);
    /// Support enforcer (also fuzzy skin, and filament 1 in colour painting).
    pub const ENFORCER: Self = Self(1);
    /// Support blocker (also filament 2 in colour painting).
    pub const BLOCKER: Self = Self(2);
    /// The highest state (Bambu's `ExtruderMax`, filament 32).
    pub const MAX: Self = Self(32);
}

/// Painted supports as triangles in the slicer's frame (bed space, mm): what
/// the engine projects into per-layer enforcer and blocker areas. Also the
/// painted fuzzy skin, which the engine projects the same way.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SupportFacets {
    pub enforcers: Vec<[Vec3; 3]>,
    pub blockers: Vec<[Vec3; 3]>,
    /// Painted fuzzy skin (Bambu's `paint_fuzzy_skin`, `get_facets` of
    /// state 1).
    pub fuzzy: Vec<[Vec3; 3]>,
}

impl SupportFacets {
    /// Nothing painted.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.has_supports() && self.fuzzy.is_empty()
    }

    /// Some support enforcer or blocker is painted.
    #[must_use]
    pub fn has_supports(&self) -> bool {
        !self.enforcers.is_empty() || !self.blockers.is_empty()
    }

    /// The enforcer and blocker leaves of `data` painted on the mesh
    /// (`vertices`, `faces`), as Bambu's `get_facets_strict` gives them.
    /// Empty when `data` is.
    #[must_use]
    pub fn from_paint(vertices: &[Vec3], faces: &[[u32; 3]], data: &PaintData) -> Self {
        if data.is_empty() {
            return Self::default();
        }
        let mut sel = TriangleSelector::new(vertices, faces);
        sel.deserialize(data);
        let tris = |f: Facets| -> Vec<[Vec3; 3]> {
            f.indices.iter().map(|t| t.map(|i| f.vertices[i as usize])).collect()
        };
        Self {
            enforcers: tris(sel.get_facets_strict(State::ENFORCER)),
            blockers: tris(sel.get_facets_strict(State::BLOCKER)),
            fuzzy: Vec::new(),
        }
    }

    /// The fuzzy skin painted in `data` on the mesh (`vertices`, `faces`),
    /// as Bambu's slicing takes it (`FacetsAnnotation::get_facets`, state
    /// 1). Empty when `data` is.
    #[must_use]
    pub fn fuzzy_from_paint(vertices: &[Vec3], faces: &[[u32; 3]], data: &PaintData) -> Vec<[Vec3; 3]> {
        if data.is_empty() {
            return Vec::new();
        }
        let mut sel = TriangleSelector::new(vertices, faces);
        sel.deserialize(data);
        let f = sel.get_facets(State::ENFORCER);
        f.indices.iter().map(|t| t.map(|i| f.vertices[i as usize])).collect()
    }

    /// Adds `other`'s triangles.
    pub fn extend(&mut self, other: Self) {
        self.enforcers.extend(other.enforcers);
        self.blockers.extend(other.blockers);
        self.fuzzy.extend(other.fuzzy);
    }
}
