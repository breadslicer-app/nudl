//! Checks a Bambu `.gcode.3mf` (or a plain `.gcode`) for anything that would
//! make the print fail or misbehave on the printer, and compares 2 files (for
//! example Bambu Studio's and nudl's for the same model).
//!
//! - [`package`]: the zip itself: required entries, the G-code's MD5, XML and
//!   JSON that parse, metadata that agrees with the G-code.
//! - [`gcode`]: one pass over the G-code: syntax, numbers, extrusion inside
//!   the bed, extrusion at the layer's height (no print in the air after a
//!   z-hop), hot nozzle before extruding, temperatures in the filament's
//!   range, flow under the filament's limit, monotonic progress, layer
//!   counts that agree, and the metrics used to compare files.
//! - [`compare`]: the same analysis on 2 files, side by side: what must
//!   match for the printer, and what changed (time, material, travel,
//!   retractions, size).
//!
//! Every finding is an [`Issue`] with a [`Severity`]: an `Error` means the
//! file should not be sent to the printer.

pub mod compare;
mod conflict;
pub mod gcode;
pub mod package;

use std::fmt;
use std::path::Path;

/// How bad a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Worth knowing; nothing to fix.
    Info,
    /// Probably fine on the printer, but not what Bambu Studio would write.
    Warning,
    /// The print is likely to fail, damage something, or be refused.
    Error,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "ERROR",
        })
    }
}

/// One finding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    /// Short stable code, for example `extrude-outside-bed`.
    pub code: &'static str,
    pub message: String,
}

impl Issue {
    pub(crate) fn new(severity: Severity, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            severity,
            code,
            message: message.into(),
        }
    }
}

/// Everything learned from one file.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// The package part; `None` for a plain G-code file.
    pub package: Option<package::PackageInfo>,
    /// The (first) plate's G-code.
    pub gcode: gcode::Analysis,
    /// Every plate of a package of several (`(plate, its G-code)`); empty
    /// otherwise.
    pub plates: Vec<(u32, gcode::Analysis)>,
    pub issues: Vec<Issue>,
}

impl Report {
    /// True when no finding is an error.
    #[must_use]
    pub fn passes(&self) -> bool {
        !self.issues.iter().any(|i| i.severity == Severity::Error)
    }

    /// Number of findings of `severity`.
    #[must_use]
    pub fn count(&self, severity: Severity) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == severity)
            .count()
    }
}

/// Why a file could not be checked at all.
#[derive(Debug)]
pub enum CheckError {
    Io(std::io::Error),
    /// Not a zip, or a zip without `Metadata/plate_1.gcode`.
    NotAPackage(String),
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckError::Io(e) => write!(f, "{e}"),
            CheckError::NotAPackage(m) => write!(f, "not a printable .gcode.3mf: {m}"),
        }
    }
}

impl std::error::Error for CheckError {}

/// Checks the file at `path`: a `.gcode.3mf` package or a plain G-code.
///
/// # Errors
///
/// When the file cannot be read, or is a zip with no plate G-code.
pub fn check_file(path: &Path) -> Result<Report, CheckError> {
    let bytes = std::fs::read(path).map_err(CheckError::Io)?;
    check_bytes(&bytes)
}

/// Checks a file already in memory. A zip is read as a package; anything
/// else as plain G-code.
///
/// # Errors
///
/// See [`check_file`].
pub fn check_bytes(bytes: &[u8]) -> Result<Report, CheckError> {
    if bytes.starts_with(b"PK") {
        // One plate's G-code in memory at a time.
        let mut plates = Vec::new();
        let mut found = Vec::new();
        let (info, mut issues) = package::inspect_each(bytes, |info, entry, text| {
            let analysis = gcode::analyze(text, info.settings.as_ref());
            // The cross-check of plate `n` reads its own slice_info block.
            let own = package::PackageInfo {
                prediction_s: entry.prediction_s,
                weight_g: entry.weight_g,
                objects: entry.objects.clone(),
                ..package::PackageInfo::default()
            };
            found.push((entry.plate, analysis.issues.iter().cloned().chain(package::cross_check(&own, &analysis)).collect::<Vec<_>>()));
            plates.push((entry.plate, analysis));
        })?;
        let several = plates.len() > 1;
        for (n, list) in found {
            issues.extend(list.into_iter().map(|mut i| {
                if several {
                    i.message = format!("plate {n}: {}", i.message);
                }
                i
            }));
        }
        let gcode = plates.first().map(|p| p.1.clone()).unwrap_or_default();
        if !several {
            plates.clear();
        }
        Ok(Report {
            package: Some(info),
            gcode,
            plates,
            issues,
        })
    } else {
        let text = String::from_utf8_lossy(bytes);
        let analysis = gcode::analyze(&text, None);
        let issues = analysis.issues.clone();
        Ok(Report {
            package: None,
            gcode: analysis,
            plates: Vec::new(),
            issues,
        })
    }
}
