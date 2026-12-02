//! What `nudl check` found, in the interface's language: each finding is
//! said by its code (`nudl_check::Issue::code`), keeping the plate, layer or
//! line it points at and how many more there are; a code without a text
//! here shows the check's own English message.

use crate::i18n::{fill, tr};

/// A finding as the verdict line shows it.
pub(crate) fn issue_text(issue: &nudl_check::Issue) -> String {
    let mut rest = issue.message.as_str();
    // "plate 2: ", "line 812: " / "layer 29: ", "... (and 9 more)".
    let plate = take_number(&mut rest, "plate ");
    let line = take_number(&mut rest, "line ");
    let layer = if line.is_none() { take_number(&mut rest, "layer ") } else { None };
    let more = rest
        .rfind(" (and ")
        .and_then(|at| rest[at + 6..].strip_suffix(" more)").and_then(|n| n.parse::<usize>().ok()).map(|n| (at, n)));
    let detail = more.map_or(rest, |(at, _)| &rest[..at]);
    let Some(what) = describe(issue.code, detail) else { return issue.message.clone() };
    let mut out = String::new();
    if let Some(p) = plate {
        out.push_str(&fill(tr("plate {}: "), &[&p]));
    }
    if let Some(l) = line {
        out.push_str(&fill(tr("line {}: "), &[&l]));
    }
    if let Some(l) = layer {
        out.push_str(&fill(tr("layer {}: "), &[&l]));
    }
    out.push_str(&what);
    if let Some((_, n)) = more {
        out.push_str(&fill(tr(" (and {} more)"), &[&n]));
    }
    out
}

/// `prefix` and a number with its colon at the start of `rest`, taken off.
fn take_number(rest: &mut &str, prefix: &str) -> Option<usize> {
    let after = rest.strip_prefix(prefix)?;
    let (n, tail) = after.split_once(": ")?;
    let n = n.parse().ok()?;
    *rest = tail;
    Some(n)
}

/// The finding `code` in words; `detail` is the check's message without
/// its place (some keep a value from it).
fn describe(code: &str, detail: &str) -> Option<String> {
    let t = match code {
        "bad-command" => tr("a line that is not a G-code command"),
        "bad-fan" => tr("a fan speed outside 0-255"),
        "bad-feedrate" => tr("a speed of zero or less"),
        "bad-json" | "bad-xml" | "bad-png" | "missing-entry" | "missing-thumbnail" | "md5-case" => tr("the package has a damaged or missing file"),
        "bad-machine-limit" => tr("a machine limit of zero or absurd"),
        "bad-number" => tr("a number that is not a number"),
        "bad-progress" | "progress-goes-back" | "progress-not-100" | "m73-layers" => tr("the progress the printer shows is wrong"),
        "bed-not-heated" | "print-starts-cold" => tr("it starts printing before the bed and nozzle are hot"),
        "cold-extrusion" => tr("it extrudes with the nozzle cold"),
        "e-mode-unknown" => tr("it does not say whether extrusion is relative or absolute"),
        "extrude-above-height" => tr("it prints above the printer's height"),
        "extrude-below-bed" => tr("it prints below the bed"),
        "extrude-in-excluded-area" => tr("it prints in an area the printer keeps clear"),
        "extrude-off-layer" => tr("it prints off its layer's height"),
        "extrude-outside-bed" => tr("it prints outside the bed"),
        "first-layer-height" => tr("the first layer is not at the profile's height"),
        "flow-far-over-limit" => tr("it extrudes far faster than the filament can melt"),
        "flow-over-limit" => tr("it extrudes faster than the filament's limit"),
        "gcode-not-utf8" | "zip-entry-corrupt" | "zip-entry-forged" | "zip-entry-too-big" | "zip-entry-unreadable" | "md5-mismatch" => {
            tr("the package is damaged")
        }
        "header-max-z" | "header-weight" | "layer-count-mismatch" | "weight-disagrees" | "weight-vs-extrusion" | "time-disagrees" => {
            tr("what the package says does not match its G-code")
        }
        "layer-z-not-increasing" => tr("a layer is not above the one before"),
        "no-end-block" | "no-start-block" | "no-layers" => tr("the G-code is incomplete"),
        "nozzle-temp-range" => tr("a nozzle temperature outside the printer's range"),
        "object-not-printed" => return Some(fill(tr("nothing of {} is printed"), &[&detail.strip_prefix("nothing is printed inside the box of ").unwrap_or(detail)])),
        "objects-collide" => tr("objects print through each other"),
        "setting-not-applied" => return Some(fill(tr("a setting nudl does not have: {}"), &[&detail.strip_prefix("the slicer did not apply ").unwrap_or(detail)])),
        "support-floating" => tr("support printed over nothing"),
        "timelapse-layers" => tr("a layer has no timelapse frame (the printer would stop)"),
        "toolchange-unframed" => tr("a filament change is not closed"),
        "unknown-filament" => tr("a filament the printer does not know"),
        _ => return None,
    };
    Some(t.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finding_keeps_its_place_and_count() {
        let issue = |code: &'static str, m: &str| nudl_check::Issue { severity: nudl_check::Severity::Warning, code, message: m.to_owned() };
        assert_eq!(
            issue_text(&issue("support-floating", "plate 2: layer 29: 32.8 mm of support over nothing (near X1 Y2) (and 9 more)")),
            "plate 2: layer 29: support printed over nothing (and 9 more)"
        );
        assert_eq!(issue_text(&issue("object-not-printed", "nothing is printed inside the box of fine shelf")), "nothing of fine shelf is printed");
        // A code without a text: the check's message.
        assert_eq!(issue_text(&issue("something-new", "line 4: odd")), "line 4: odd");
    }
}
