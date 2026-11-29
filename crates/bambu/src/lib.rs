//! Bambu Lab specifics.
//!
//! - [`template`]: Bambu Studio's placeholder language, which the start, end,
//!   layer-change and timelapse G-code of the profiles are written in.
//! - [`vars`]: the variables Bambu computes for those templates.
//! - [`package`]: the `.gcode.3mf` the printer reads; [`png`] its pictures.

pub mod package;
pub mod png;
pub mod template;
pub mod vars;

pub use template::{Template, TemplateError, Value, Vars, render};
pub use vars::{PlateInfo, start_vars};
