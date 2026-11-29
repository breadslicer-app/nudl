//! A `.gcode.3mf` opened as it is (issue #3): its plate G-code read back as
//! toolpaths for the paths view, its time and weight from the header, and
//! the package itself to export or send, never sliced again.

use std::sync::Arc;

use nudl_engine::{ExtrusionPath, LayerToolpaths, Role, SlicedPrint};

/// A sliced package, read.
pub(crate) struct SlicedFile {
    /// The package as opened: what is exported and sent.
    pub(crate) package: Arc<Vec<u8>>,
    /// Its G-code as paths, per layer.
    pub(crate) print: SlicedPrint,
    pub(crate) time_s: f64,
    pub(crate) grams: f64,
    pub(crate) layers: usize,
    /// It passes the printer-safety check.
    pub(crate) ok: bool,
    /// The first error (or warning) of the check, empty when there is none.
    pub(crate) finding: String,
    /// The printer model it was sliced for (`printer_model`), when it says.
    pub(crate) printer_model: Option<String>,
}

/// Whether `path` names a sliced package (`*.gcode.3mf`).
pub(crate) fn is_sliced_name(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.to_ascii_lowercase().ends_with(".gcode.3mf"))
}

/// Whether `bytes` are a package holding a plate G-code (a sliced file,
/// whatever its name).
pub(crate) fn has_plate_gcode(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK") && nudl_check::package::inspect(bytes).is_ok()
}

/// Reads a sliced package.
///
/// # Errors
///
/// When it is not a package with a plate G-code (in the interface's language, for the note).
pub(crate) fn read(bytes: Vec<u8>) -> Result<SlicedFile, String> {
    let (info, text, mut issues) = nudl_check::package::inspect(&bytes)
        .map_err(|e| crate::i18n::fill(crate::i18n::tr("it is not a sliced file that can be printed ({})"), &[&e]))?;
    let analysis = nudl_check::gcode::analyze(&text, info.settings.as_ref());
    issues.extend(analysis.issues.iter().cloned());
    issues.extend(nudl_check::package::cross_check(&info, &analysis));
    let report = nudl_check::Report {
        package: Some(info),
        gcode: analysis,
        issues,
    };
    let mut sorted = report.issues.clone();
    sorted.sort_by_key(|i| std::cmp::Reverse(i.severity));
    let finding = sorted
        .iter()
        .find(|i| i.severity >= nudl_check::Severity::Warning)
        .map_or_else(String::new, |i| i.message.clone());
    let print = toolpaths(&text);
    let printer_model = report
        .package
        .as_ref()
        .and_then(|p| p.settings.as_ref())
        .map(|l| l.printer_model.clone())
        .filter(|m| !m.is_empty());
    let h = &report.gcode.header;
    let p = report.package.as_ref();
    Ok(SlicedFile {
        time_s: h.total_time_s.or(p.and_then(|p| p.prediction_s)).unwrap_or(0.0),
        grams: h
            .weight_g
            .or(p.and_then(|p| p.weight_g))
            .unwrap_or(report.gcode.filament_weight_g),
        layers: h.total_layers.unwrap_or(print.layers.len()),
        ok: report.passes(),
        finding,
        print,
        printer_model,
        package: Arc::new(bytes),
    })
}

/// The role of a `; FEATURE:` name (Bambu's, as nudl writes them); `None`
/// for what is not printed on the part (custom G-code).
fn role_of(feature: &str) -> Option<Role> {
    const ROLES: [Role; 16] = [
        Role::OuterWall,
        Role::InnerWall,
        Role::GapFill,
        Role::SparseInfill,
        Role::SolidInfill,
        Role::TopSurface,
        Role::BottomSurface,
        Role::Bridge,
        Role::Skirt,
        Role::Brim,
        Role::FloatingVerticalShell,
        Role::OverhangWall,
        Role::Support,
        Role::SupportInterface,
        Role::SupportTransition,
        Role::Ironing,
    ];
    ROLES.into_iter().find(|r| r.bambu_feature().eq_ignore_ascii_case(feature)).or(match feature {
        // Bambu's other names for the same features.
        "Internal Bridge" | "internal bridge" => Some(Role::Bridge),
        "Prime tower" => Some(Role::Skirt),
        "Support material" => Some(Role::Support),
        "Support material interface" => Some(Role::SupportInterface),
        _ => None,
    })
}

/// A word's value: `X12.5` -> 12.5.
fn word(line: &str, letter: u8) -> Option<f64> {
    line.split_ascii_whitespace()
        .skip(1)
        .find(|w| w.as_bytes().first() == Some(&letter))
        .and_then(|w| w[1..].parse().ok())
}

/// The G-code's print body (from the first `; CHANGE_LAYER`) as paths per
/// layer: extruding moves of a known feature, arcs as short segments.
/// Flushes at filament changes and the start G-code's purge are left out.
#[must_use]
pub(crate) fn toolpaths(text: &str) -> SlicedPrint {
    let mut layers: Vec<LayerToolpaths> = Vec::new();
    let (mut x, mut y, mut z) = (0.0_f64, 0.0_f64, 0.0_f64);
    let mut absolute = true;
    let mut absolute_e = false;
    let mut e_now = 0.0_f64;
    let mut role: Option<Role> = None;
    let mut width = 0.42_f64;
    let mut flushing = false;
    let mut current: Option<ExtrusionPath> = None;
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    let flush = |layers: &mut Vec<LayerToolpaths>, current: &mut Option<ExtrusionPath>| {
        if let Some(p) = current.take()
            && p.points.len() >= 2
            && let Some(l) = layers.last_mut()
        {
            l.paths.push(p);
        }
    };
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(c) = line.strip_prefix(';') {
            let c = c.trim();
            if c == "CHANGE_LAYER" {
                flush(&mut layers, &mut current);
                let index = layers.len();
                layers.push(LayerToolpaths {
                    index,
                    ..LayerToolpaths::default()
                });
            } else if let Some(v) = c.strip_prefix("Z_HEIGHT:") {
                if let (Some(l), Ok(v)) = (layers.last_mut(), v.trim().parse::<f64>()) {
                    l.print_z = v;
                }
            } else if let Some(v) = c.strip_prefix("LAYER_HEIGHT:") {
                if let (Some(l), Ok(v)) = (layers.last_mut(), v.trim().parse::<f64>()) {
                    l.height = v;
                }
            } else if let Some(v) = c.strip_prefix("FEATURE:") {
                flush(&mut layers, &mut current);
                role = role_of(v.trim());
            } else if let Some(v) = c.strip_prefix("LINE_WIDTH:") {
                if let Ok(v) = v.trim().parse::<f64>() {
                    width = v;
                }
            } else if c.starts_with("FLUSH_START") {
                flush(&mut layers, &mut current);
                flushing = true;
            } else if c.starts_with("FLUSH_END") {
                flushing = false;
            }
            continue;
        }
        let code = line.split(';').next().unwrap_or("").trim();
        let cmd = code.split_ascii_whitespace().next().unwrap_or("");
        match cmd {
            "G90" => absolute = true,
            "G91" => absolute = false,
            "M82" => absolute_e = true,
            "M83" => absolute_e = false,
            "G92" => {
                if let Some(e) = word(code, b'E') {
                    e_now = e;
                }
            }
            "G0" | "G1" | "G2" | "G3" => {
                let to = |now: f64, v: Option<f64>| match v {
                    Some(v) if absolute => v,
                    Some(v) => now + v,
                    None => now,
                };
                let (nx, ny, nz) = (to(x, word(code, b'X')), to(y, word(code, b'Y')), to(z, word(code, b'Z')));
                let de = word(code, b'E').map_or(0.0, |e| {
                    if absolute_e {
                        let d = e - e_now;
                        e_now = e;
                        d
                    } else {
                        e
                    }
                });
                // A full circle ends where it starts: it moves all the same.
                let arc = (cmd == "G2" || cmd == "G3") && (word(code, b'I').is_some() || word(code, b'J').is_some());
                let moved_xy = arc || (nx - x).abs() > 1e-9 || (ny - y).abs() > 1e-9;
                let printing = de > 0.0 && moved_xy && !flushing && !layers.is_empty() && role.is_some();
                if printing && let Some(r) = role {
                    let mut pts = Vec::new();
                    if cmd == "G1" || cmd == "G0" {
                        pts.push((nx, ny));
                    } else {
                        let centre = (word(code, b'I').unwrap_or(0.0), word(code, b'J').unwrap_or(0.0));
                        arc_points((x, y), (nx, ny), centre, cmd == "G3", &mut pts);
                    }
                    let height = layers.last().map_or(0.2, |l| l.height);
                    let same = current.as_ref().is_some_and(|p| (p.width - width).abs() < 1e-9 && p.role == r);
                    if !same {
                        flush(&mut layers, &mut current);
                        current = Some(ExtrusionPath {
                            role: r,
                            points: vec![nudl_geom::point_mm(x, y)],
                            closed: false,
                            width,
                            height,
                            speed_cap: 0.0,
                        });
                    }
                    if let Some(p) = current.as_mut() {
                        p.points.extend(pts.iter().map(|&(px, py)| nudl_geom::point_mm(px, py)));
                    }
                    for (px, py) in std::iter::once((x, y)).chain(pts) {
                        lo = [lo[0].min(px), lo[1].min(py), lo[2].min(nz)];
                        hi = [hi[0].max(px), hi[1].max(py), hi[2].max(nz)];
                    }
                } else if moved_xy || (nz - z).abs() > 1e-9 {
                    flush(&mut layers, &mut current);
                }
                (x, y, z) = (nx, ny, nz);
            }
            _ => {}
        }
    }
    flush(&mut layers, &mut current);
    // Layers without a height comment: from the one below.
    let mut below = 0.0;
    for l in &mut layers {
        if l.print_z <= 0.0 {
            l.print_z = below + l.height.max(0.2);
        }
        if l.height <= 0.0 {
            l.height = (l.print_z - below).max(0.05);
        }
        below = l.print_z;
    }
    let bounds = if lo[0] <= hi[0] {
        ((lo[0], lo[1], lo[2]), (hi[0], hi[1], hi[2]))
    } else {
        ((0.0, 0.0, 0.0), (0.0, 0.0, 0.0))
    };
    SlicedPrint {
        layers,
        bounds,
        ..SlicedPrint::default()
    }
}

/// The points of an arc from `(x0, y0)` to `(x1, y1)` around the centre at
/// offset `(i, j)` from the start, counter-clockwise when `ccw`, every ~0.5 mm (the end
/// included).
fn arc_points((x0, y0): (f64, f64), (x1, y1): (f64, f64), (i, j): (f64, f64), ccw: bool, out: &mut Vec<(f64, f64)>) {
    let (cx, cy) = (x0 + i, y0 + j);
    let r = (i * i + j * j).sqrt();
    let a0 = (y0 - cy).atan2(x0 - cx);
    let a1 = (y1 - cy).atan2(x1 - cx);
    let tau = std::f64::consts::TAU;
    let mut sweep = a1 - a0;
    if ccw {
        while sweep <= 0.0 {
            sweep += tau;
        }
    } else {
        while sweep >= 0.0 {
            sweep -= tau;
        }
    }
    // A full circle when start and end meet.
    if (x1 - x0).hypot(y1 - y0) < 1e-6 {
        sweep = if ccw { tau } else { -tau };
    }
    let steps = ((sweep.abs() * r / 0.5).ceil() as usize).clamp(1, 720);
    for k in 1..steps {
        let a = a0 + sweep * k as f64 / steps as f64;
        out.push((cx + r * a.cos(), cy + r * a.sin()));
    }
    out.push((x1, y1));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_layers_features_and_arcs() {
        let g = "\
G1 X10 Y10 E5 ; start purge, before the first layer: left out
; CHANGE_LAYER
; Z_HEIGHT: 0.2
; LAYER_HEIGHT: 0.2
; FEATURE: Outer wall
; LINE_WIDTH: 0.42
G1 X0 Y0
G1 X10 Y0 E0.5
G1 X10 Y10 E0.5
G1 X20 Y10
; FEATURE: Sparse infill
G1 X30 Y10 E0.5
G3 X30 Y10 I5 J0 E1
; CHANGE_LAYER
; Z_HEIGHT: 0.4
; LAYER_HEIGHT: 0.2
; FEATURE: Custom
G1 X40 Y40 E1
; FEATURE: Inner wall
G1 X0 Y0
G1 X5 Y0 E0.2
; FLUSH_START
G1 X6 Y0 E5
; FLUSH_END
";
        let p = toolpaths(g);
        assert_eq!(p.layers.len(), 2);
        assert!((p.layers[1].print_z - 0.4).abs() < 1e-9);
        let l0 = &p.layers[0].paths;
        assert_eq!(l0.len(), 2);
        assert_eq!(l0[0].role, Role::OuterWall);
        assert_eq!(l0[0].points.len(), 3);
        assert_eq!(l0[1].role, Role::SparseInfill);
        // The full circle of radius 5 is sampled every ~0.5 mm.
        assert!(l0[1].points.len() > 60, "{}", l0[1].points.len());
        let l1 = &p.layers[1].paths;
        assert_eq!(l1.len(), 1);
        assert_eq!(l1[0].role, Role::InnerWall);
        assert_eq!(l1[0].points.len(), 2);
    }
}
