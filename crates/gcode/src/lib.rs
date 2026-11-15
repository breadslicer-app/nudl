//! G-code for Bambu Lab printers.
//!
//! - [`write_gcode`]: per-layer toolpaths to G-code text in Bambu Studio's
//!   layout, with the time and filament estimate ([`PrintStats`]).
//! - [`thumbnail`]: the plate pictures the printer shows.
//! - [`export`]: both packed into the `.gcode.3mf` the printer prints.

mod arc;
mod num;
mod planner;
mod travel;
pub mod thumbnail;
mod writer;

pub use writer::{
    GcodeError, GcodeOutput, PrintStats, WriterOptions, estimate_gcode_time, mm3_per_mm, write_gcode,
};

pub mod export;
