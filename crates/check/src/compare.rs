//! Two files side by side: what must match for the printer, and what changed.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::{Issue, Report, Severity};

/// Something both files must agree on.
#[derive(Clone, Debug)]
pub struct MustMatch {
    pub name: &'static str,
    pub reference: String,
    pub candidate: String,
    pub same: bool,
    /// How bad it is when they differ.
    pub severity: Severity,
}

/// Which direction of a metric is an improvement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Better {
    Lower,
    Neutral,
}

/// A number both files have.
#[derive(Clone, Debug)]
pub struct Metric {
    pub name: String,
    pub unit: &'static str,
    pub reference: f64,
    pub candidate: f64,
    pub better: Better,
}

impl Metric {
    /// Candidate relative to reference: `-0.25` is 25% less.
    #[must_use]
    pub fn delta(&self) -> f64 {
        if self.reference.abs() < 1e-12 {
            if self.candidate.abs() < 1e-12 {
                0.0
            } else {
                f64::INFINITY
            }
        } else {
            (self.candidate - self.reference) / self.reference
        }
    }
}

/// A layer whose material differs a lot between the files.
#[derive(Clone, Debug)]
pub struct LayerDiff {
    /// 1-based, as Bambu numbers layers.
    pub layer: usize,
    pub z: f64,
    pub reference_mm3: f64,
    pub candidate_mm3: f64,
}

/// The whole comparison.
#[derive(Debug)]
pub struct Comparison {
    pub reference: Report,
    pub candidate: Report,
    pub must_match: Vec<MustMatch>,
    pub metrics: Vec<Metric>,
    pub layer_diffs: Vec<LayerDiff>,
    /// Commands the candidate sends that the reference never does.
    pub new_commands: Vec<String>,
    /// Commands the reference sends that the candidate never does.
    pub missing_commands: Vec<String>,
    /// Package entries only the reference has.
    pub missing_entries: Vec<String>,
}

impl Comparison {
    /// The candidate is safe to send: its own check passes and nothing it
    /// must share with the reference differs at error level. With `strict`,
    /// warnings count too.
    #[must_use]
    pub fn passes(&self, strict: bool) -> bool {
        let limit = if strict {
            Severity::Warning
        } else {
            Severity::Error
        };
        self.candidate.issues.iter().all(|i| i.severity < limit)
            && self.must_match.iter().all(|m| m.same || m.severity < limit)
    }
}

/// Compares `candidate` against `reference`.
#[must_use]
pub fn compare(reference: Report, candidate: Report) -> Comparison {
    compare_within(reference, candidate, 0.0)
}

/// [`compare`], with start and end G-code lines that differ only in their
/// numbers, each by at most `rounding`, counted as the same (a leveling
/// area or a park move a fraction of a millimetre off).
#[must_use]
pub fn compare_within(reference: Report, candidate: Report, rounding: f64) -> Comparison {
    let (r, c) = (&reference.gcode, &candidate.gcode);
    let mut must = Vec::new();
    let (start_same, start_desc) = block_diff(&r.start_block, &c.start_block, rounding);
    let (end_same, end_desc) = block_diff(&r.end_block, &c.end_block, rounding);
    let mut item = |name, a: String, b: String, severity| {
        let same = match name {
            "start G-code" => start_same,
            "end G-code" => end_same,
            _ => a == b,
        };
        must.push(MustMatch {
            name,
            same,
            reference: a,
            candidate: b,
            severity,
        });
    };
    item(
        "printer model",
        r.limits.printer_model.clone(),
        c.limits.printer_model.clone(),
        Severity::Error,
    );
    item(
        "nozzle diameter",
        format!("{}", r.limits.nozzle_diameter),
        format!("{}", c.limits.nozzle_diameter),
        Severity::Error,
    );
    item(
        "filament type",
        r.limits.filament_type.clone(),
        c.limits.filament_type.clone(),
        Severity::Warning,
    );
    item(
        "bed type",
        r.limits.bed_type.clone(),
        c.limits.bed_type.clone(),
        Severity::Warning,
    );
    item(
        "layer count",
        r.change_layer_count.to_string(),
        c.change_layer_count.to_string(),
        Severity::Warning,
    );
    item(
        "first layer height",
        format!("{}", r.limits.first_layer_height),
        format!("{}", c.limits.first_layer_height),
        Severity::Warning,
    );
    item(
        "start G-code",
        format!("{} lines", r.start_block.len()),
        start_desc,
        Severity::Warning,
    );
    item(
        "end G-code",
        format!("{} lines", r.end_block.len()),
        end_desc,
        Severity::Warning,
    );

    let rc: BTreeSet<&String> = r.commands.keys().collect();
    let cc: BTreeSet<&String> = c.commands.keys().collect();
    let new_commands: Vec<String> = cc.difference(&rc).map(|s| (*s).clone()).collect();
    let missing_commands: Vec<String> = rc.difference(&cc).map(|s| (*s).clone()).collect();

    let missing_entries = match (&reference.package, &candidate.package) {
        (Some(rp), Some(cp)) => {
            let have: BTreeSet<&str> = cp.entries.iter().map(|(n, _)| n.as_str()).collect();
            rp.entries
                .iter()
                .filter(|(n, _)| !have.contains(n.as_str()))
                .map(|(n, _)| n.clone())
                .collect()
        }
        _ => Vec::new(),
    };

    let mut metrics = Vec::new();
    let mut m = |name: &str, unit, a: f64, b: f64, better| {
        metrics.push(Metric {
            name: name.to_owned(),
            unit,
            reference: a,
            candidate: b,
            better,
        });
    };
    let opt = |v: Option<f64>| v.unwrap_or(0.0);
    m(
        "estimated time",
        "s",
        opt(r.header.total_time_s),
        opt(c.header.total_time_s),
        Better::Lower,
    );
    m(
        "model time",
        "s",
        opt(r.header.model_time_s),
        opt(c.header.model_time_s),
        Better::Lower,
    );
    m(
        "filament",
        "g",
        r.filament_weight_g,
        c.filament_weight_g,
        Better::Neutral,
    );
    m(
        "filament",
        "m",
        r.filament_mm / 1000.0,
        c.filament_mm / 1000.0,
        Better::Neutral,
    );
    m(
        "extrusion path",
        "m",
        r.extrude_mm / 1000.0,
        c.extrude_mm / 1000.0,
        Better::Neutral,
    );
    m(
        "travel",
        "m",
        r.travel_mm / 1000.0,
        c.travel_mm / 1000.0,
        Better::Lower,
    );
    m(
        "retractions",
        "",
        f64::from(r.retractions),
        f64::from(c.retractions),
        Better::Lower,
    );
    if r.tool_changes + c.tool_changes > 0 {
        m("filament changes", "", r.tool_changes as f64, c.tool_changes as f64, Better::Lower);
        m("flushed filament", "m", r.flush_mm / 1000.0, c.flush_mm / 1000.0, Better::Lower);
    }
    m(
        "z-hops",
        "",
        f64::from(r.z_hops),
        f64::from(c.z_hops),
        Better::Lower,
    );
    m(
        "arcs (G2/G3)",
        "",
        f64::from(r.arcs),
        f64::from(c.arcs),
        Better::Neutral,
    );
    m(
        "max flow",
        "mm³/s",
        r.max_flow_mm3s,
        c.max_flow_mm3s,
        Better::Neutral,
    );
    m(
        "G-code lines",
        "",
        r.lines as f64,
        c.lines as f64,
        Better::Lower,
    );
    m(
        "G-code size",
        "KB",
        r.bytes as f64 / 1024.0,
        c.bytes as f64 / 1024.0,
        Better::Lower,
    );
    if let (Some(rp), Some(cp)) = (&reference.package, &candidate.package) {
        m(
            "package size",
            "KB",
            rp.package_size as f64 / 1024.0,
            cp.package_size as f64 / 1024.0,
            Better::Lower,
        );
    }
    let features: BTreeSet<&String> = r
        .feature_volume
        .keys()
        .chain(c.feature_volume.keys())
        .collect();
    for f in features {
        let a = r.feature_volume.get(f).copied().unwrap_or(0.0);
        let b = c.feature_volume.get(f).copied().unwrap_or(0.0);
        m(&format!("  {f}"), "mm³", a, b, Better::Neutral);
    }

    let mut layer_diffs: Vec<LayerDiff> = r
        .layers
        .iter()
        .zip(&c.layers)
        .enumerate()
        .filter(|(_, (a, b))| {
            let d = (a.volume_mm3 - b.volume_mm3).abs();
            d > 2.0 && d > 0.15 * a.volume_mm3.max(b.volume_mm3)
        })
        .map(|(i, (a, b))| LayerDiff {
            layer: i + 1,
            z: a.z,
            reference_mm3: a.volume_mm3,
            candidate_mm3: b.volume_mm3,
        })
        .collect();
    layer_diffs.sort_by(|a, b| {
        let da = (a.reference_mm3 - a.candidate_mm3).abs();
        let db = (b.reference_mm3 - b.candidate_mm3).abs();
        db.total_cmp(&da)
    });

    Comparison {
        reference,
        candidate,
        must_match: must,
        metrics,
        layer_diffs,
        new_commands,
        missing_commands,
        missing_entries,
    }
}

/// Whether 2 blocks are identical, and a short description of the
/// candidate's block.
fn block_diff(a: &[String], b: &[String], rounding: f64) -> (bool, String) {
    if a == b {
        return (true, format!("{} lines, identical", b.len()));
    }
    let close = |x: &String, y: &String| {
        x == y || (rounding > 0.0 && (same_but_numbers(x, y, rounding) || same_object_define(x, y, rounding)))
    };
    if a.len() == b.len() && a.iter().zip(b).all(|(x, y)| close(x, y)) {
        let n = a.iter().zip(b).filter(|(x, y)| x != y).count();
        return (true, format!("{} lines, identical but {n} within {rounding} in their numbers", b.len()));
    }
    let differing = a.iter().zip(b).filter(|(x, y)| !close(x, y)).count() + a.len().abs_diff(b.len());
    let first = a
        .iter()
        .zip(b)
        .position(|(x, y)| !close(x, y))
        .unwrap_or(a.len().min(b.len()));
    let show = |v: &[String]| v.get(first).map_or("(end)".to_owned(), Clone::clone);
    (
        false,
        format!(
            "{} lines, {differing} differ; first at line {}: {:?} vs {:?}",
            b.len(),
            first + 1,
            show(a),
            show(b)
        ),
    )
}

/// Whether 2 Klipper `EXCLUDE_OBJECT_DEFINE` lines define the object at the
/// same centre (within `tol`): the name is the model file's and the polygon
/// the hull's own sampling, neither is motion.
fn same_object_define(x: &str, y: &str, tol: f64) -> bool {
    let centre = |l: &str| -> Option<(f64, f64)> {
        let rest = l.strip_prefix("EXCLUDE_OBJECT_DEFINE ")?;
        let c = rest.split_ascii_whitespace().find_map(|w| w.strip_prefix("CENTER="))?;
        let (a, b) = c.split_once(',')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    };
    matches!((centre(x), centre(y)), (Some(a), Some(b)) if (a.0 - b.0).abs() <= tol && (a.1 - b.1).abs() <= tol)
}

/// Whether 2 G-code lines have the same words, numbers within `tol`.
fn same_but_numbers(x: &str, y: &str, tol: f64) -> bool {
    let (wx, wy): (Vec<&str>, Vec<&str>) = (x.split_ascii_whitespace().collect(), y.split_ascii_whitespace().collect());
    wx.len() == wy.len()
        && wx.iter().zip(&wy).all(|(p, q)| {
            p == q || {
                let (kp, vp) = p.split_at(p.find(|c: char| c == '-' || c == '.' || c.is_ascii_digit()).unwrap_or(p.len()));
                let (kq, vq) = q.split_at(q.find(|c: char| c == '-' || c == '.' || c.is_ascii_digit()).unwrap_or(q.len()));
                kp == kq
                    && matches!((vp.parse::<f64>(), vq.parse::<f64>()), (Ok(a), Ok(b)) if (a - b).abs() <= tol + 1e-9)
            }
        })
}

/// The check of one file, as terminal text.
#[must_use]
pub fn render_check(name: &str, r: &Report) -> String {
    let mut s = String::new();
    let g = &r.gcode;
    let verdict = if r.passes() {
        "OK to print"
    } else {
        "DO NOT PRINT"
    };
    let _ = writeln!(s, "{name}: {verdict}");
    let _ = writeln!(
        s,
        "  {} layers, {:.2} g, {} lines{}",
        g.change_layer_count,
        g.filament_weight_g,
        g.lines,
        r.package.as_ref().map_or(String::new(), |p| format!(
            ", package {} KB, MD5 {}",
            p.package_size / 1024,
            if p.md5_ok { "ok" } else { "WRONG" }
        ))
    );
    let _ = writeln!(
        s,
        "  printer {:?}, nozzle {}, {} on {:?}",
        g.limits.printer_model, g.limits.nozzle_diameter, g.limits.filament_type, g.limits.bed_type
    );
    write_issues(&mut s, &r.issues);
    s
}

fn write_issues(s: &mut String, issues: &[Issue]) {
    if issues.is_empty() {
        let _ = writeln!(s, "  no findings");
        return;
    }
    let mut sorted: Vec<&Issue> = issues.iter().collect();
    sorted.sort_by_key(|i| std::cmp::Reverse(i.severity));
    for i in sorted {
        let _ = writeln!(s, "  [{}] {}: {}", i.severity, i.code, i.message);
    }
}

/// The comparison, as terminal text.
#[must_use]
pub fn render_compare(ref_name: &str, cand_name: &str, c: &Comparison, strict: bool) -> String {
    let mut s = String::new();
    let verdict = if c.passes(strict) {
        "OK to print"
    } else {
        "DO NOT PRINT"
    };
    let _ = writeln!(s, "reference: {ref_name}");
    let _ = writeln!(s, "candidate: {cand_name}");
    let _ = writeln!(
        s,
        "verdict for the candidate: {verdict}{}",
        if strict { " (strict)" } else { "" }
    );

    let _ = writeln!(s, "\nCandidate check:");
    write_issues(&mut s, &c.candidate.issues);
    if !c.reference.issues.is_empty() {
        let _ = writeln!(s, "\nReference check (for context):");
        write_issues(&mut s, &c.reference.issues);
    }

    let _ = writeln!(s, "\nMust match:");
    for m in &c.must_match {
        let mark = if m.same { "same" } else { "DIFFERENT" };
        if m.same {
            let _ = writeln!(s, "  {:<20} {mark}: {}", m.name, m.candidate);
        } else {
            let _ = writeln!(
                s,
                "  {:<20} {mark} [{}]: reference {} / candidate {}",
                m.name, m.severity, m.reference, m.candidate
            );
        }
    }
    if !c.new_commands.is_empty() {
        let _ = writeln!(
            s,
            "  commands only the candidate sends (check the firmware knows them): {}",
            c.new_commands.join(" ")
        );
    }
    if !c.missing_commands.is_empty() {
        let _ = writeln!(
            s,
            "  commands only the reference sends: {}",
            c.missing_commands.join(" ")
        );
    }
    if !c.missing_entries.is_empty() {
        let _ = writeln!(
            s,
            "  package entries only the reference has: {}",
            c.missing_entries.join(", ")
        );
    }

    let _ = writeln!(
        s,
        "\n{:<26} {:>12} {:>12} {:>9}",
        "metric", "reference", "candidate", "change"
    );
    for m in &c.metrics {
        let d = m.delta();
        let change = if d.is_infinite() {
            "new".to_owned()
        } else if d.abs() < 0.0005 {
            "=".to_owned()
        } else {
            format!("{:+.1}%", d * 100.0)
        };
        let tag = match m.better {
            Better::Lower if d < -0.0005 => " better",
            Better::Lower if d > 0.0005 => " worse",
            _ => "",
        };
        let unit = if m.unit.is_empty() {
            String::new()
        } else {
            format!(" {}", m.unit)
        };
        let _ = writeln!(
            s,
            "{:<26} {:>12} {:>12} {:>9}{tag}",
            format!("{}{unit}", m.name),
            fmt_num(m.reference),
            fmt_num(m.candidate),
            change
        );
    }

    if !c.layer_diffs.is_empty() {
        let _ = writeln!(
            s,
            "\nLayers whose material differs by more than 15% ({} layers; largest first):",
            c.layer_diffs.len()
        );
        for d in c.layer_diffs.iter().take(10) {
            let _ = writeln!(
                s,
                "  layer {:>4} (Z {:>6.2}): {:>8.1} mm³ vs {:>8.1} mm³",
                d.layer, d.z, d.reference_mm3, d.candidate_mm3
            );
        }
    }
    s
}

fn fmt_num(v: f64) -> String {
    if v.abs() >= 1000.0 || v.fract().abs() < 1e-9 {
        format!("{v:.0}")
    } else {
        format!("{v:.2}")
    }
}
