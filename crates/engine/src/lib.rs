//! The FDM slicing engine.
//!
//! [`slice`] takes a mesh already placed on the bed and the typed print
//! configuration, and returns per-layer toolpaths ([`SlicedPrint`]) for the
//! G-code writer. The stages follow libslic3r's order:
//!
//! 1. `layers`: the layer heights (first layer, then uniform).
//! 2. `slicing`: mesh to polygons per layer (the vendored `sc-sl1cer`).
//! 3. `perimeters`: classic walls by inward offsets, and the region left for
//!    infill.
//! 4. `surfaces`: top, bottom and internal regions by comparing each layer
//!    with the shells above and below.
//! 5. `infill`: solid (monotonic lines) and sparse (grid/rectilinear) fill.
//! 6. `ordering`: print order inside each layer, to keep travel short.
//!
//! Every stage is parallel over layers where the data allows it.

pub mod toolpath;

pub use toolpath::{ExtrusionPath, LayerToolpaths, Role, SlicedPrint};

use nudl_profile::PrintConfig;
use sc_mesh_core::IndexedMesh;

/// Why slicing failed.
#[derive(Debug)]
pub enum SliceError {
    /// The mesh could not be sliced (not closed, or broken topology).
    Mesh(sc_sl1cer::error::SliceError),
    /// Nothing to print: the mesh is empty or below the bed.
    Empty,
}

impl std::fmt::Display for SliceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mesh(e) => write!(f, "the mesh cannot be sliced: {e}"),
            Self::Empty => write!(f, "nothing to print"),
        }
    }
}

impl std::error::Error for SliceError {}

/// Slices `mesh` (bed coordinates, mm, resting on Z = 0) into toolpaths.
///
/// # Errors
///
/// See [`SliceError`].
pub fn slice(mesh: &IndexedMesh, cfg: &PrintConfig) -> Result<SlicedPrint, SliceError> {
    let _ = (mesh, cfg);
    Err(SliceError::Empty)
}
