//! G-code for Bambu Lab printers.
//!
//! - [`write_gcode`]: per-layer toolpaths to G-code text in Bambu Studio's
//!   layout, with the time and filament estimate ([`PrintStats`]).
//! - [`thumbnail`]: the plate pictures the printer shows.
//! - [`export`]: both packed into the `.gcode.3mf` the printer prints.
//! - [`multi`], [`toolchange`], [`tower`]: several filaments (an AMS):
//!   per-filament slices laid together in Bambu's order, the A1's filament
//!   change G-code and the prime tower.

mod arc;
pub mod custom;
pub mod flavor;
pub mod multi;
mod num;
mod planner;
mod smooth;
mod travel;
pub mod thumbnail;
pub mod toolchange;
pub mod tower;
mod writer;

pub use export::{Plate, export_gcode_3mf_multi, export_plate};
pub use writer::{
    GcodeError, GcodeOutput, MultiFilament, ObjectLabel, PrintStats, WriterOptions, estimate_gcode_time, mm3_per_mm, write_gcode,
    write_gcode_multi,
};

pub mod export;
