//! G-code by layer (issue #48): which layer each of a plate's marks lands on,
//! Bambu's `ToolOrdering::assign_custom_gcodes`
//! (`libslic3r/GCode/ToolOrdering.cpp`), and what `GCode::process_layer`
//! writes for it (`ProcessLayer::emit_custom_gcode_per_print_z`,
//! `libslic3r/GCode.cpp`).

use nudl_model::custom_gcode::{Info, Item, Kind, Mode};

/// Bambu's `EPSILON`.
const EPSILON: f64 = 1e-4;

/// The mark each layer carries (an index into `info.items`), for layers
/// whose tops are `layer_z` (rising) and whose filaments (0-based) are
/// `printing[layer]`; `filaments` is the number of slots, `mode` the
/// print's ([`Mode::of_print`]).
///
/// As Bambu: filament changes (`ToolChange`) are not marks here (they
/// change the layers' filament, `custom_tool_changes`); an item goes to the
/// layer whose top is nearest, the upper one on a tie, the first layer
/// when below it and none when above the last top; walked from the last
/// item to the first, so of two on one layer the earlier one stays. A
/// colour change counts only where it will be seen: in a one-filament
/// print, or when its filament prints at or above that layer, and not when
/// the marks were made for another kind of print.
#[must_use]
pub fn assign(info: &Info, layer_z: &[f64], printing: &[Vec<usize>], filaments: usize, mode: Mode) -> Vec<Option<usize>> {
    let n = layer_z.len();
    let mut out = vec![None; n];
    if info.items.is_empty() || n == 0 {
        return out;
    }
    let ignore_tool_and_color_changes = (mode == Mode::MultiExtruder) != (info.mode == Mode::MultiExtruder);
    // Which filaments print at or above each layer.
    let mut above = vec![vec![false; filaments.max(1)]; n];
    let mut acc = vec![false; filaments.max(1)];
    for li in (0..n).rev() {
        for &f in printing.get(li).map_or(&[][..], Vec::as_slice) {
            if let Some(a) = acc.get_mut(f) {
                *a = true;
            }
        }
        above[li].clone_from(&acc);
    }
    let apply = |layer: usize, item: &Item| -> bool {
        match item.kind {
            Kind::ToolChange => false,
            Kind::ColorChange => {
                !ignore_tool_and_color_changes
                    && (mode == Mode::SingleExtruder
                        || (item.extruder >= 1
                            && item.extruder <= filaments
                            && above[layer].get(item.extruder - 1).copied().unwrap_or(false)))
            }
            _ => true,
        }
    };
    for (k, item) in info.items.iter().enumerate().rev() {
        if item.kind == Kind::ToolChange {
            continue;
        }
        let z = item.print_z;
        // `std::upper_bound`: the first layer whose top is above `z`.
        let upper = layer_z.partition_point(|&lz| lz <= z);
        let layer = if upper == 0 {
            0
        } else if upper == n {
            let lower = n - 1;
            // Above the top layer: never reached.
            if z > layer_z[lower] + EPSILON {
                continue;
            }
            lower
        } else {
            let lower = upper - 1;
            if (z - layer_z[lower]).abs() < (z - layer_z[upper]).abs() { lower } else { upper }
        };
        if apply(layer, item) {
            out[layer] = Some(k);
        }
    }
    out
}

/// What Bambu writes at the start of the layer for `item`
/// (`emit_custom_gcode_per_print_z`): the processor's tag, then the
/// machine's pause G-code (`pause`, rendered), the machine's template
/// (`template`, rendered) or the item's own text. Bambu 02.07 compiled out
/// its colour change code (`M600`), so a colour change writes its tag and
/// text as custom G-code does.
#[must_use]
pub fn emit(item: &Item, pause: &str, template: &str) -> String {
    let mut gcode = String::new();
    if item.kind == Kind::PausePrint {
        gcode.push_str("; PAUSE_PRINTING\n");
        gcode.push_str(pause);
        gcode.push('\n');
    } else {
        gcode.push_str("; CUSTOM_GCODE\n");
        if item.kind == Kind::Template {
            gcode.push_str(template);
        } else {
            gcode.push_str(&item.extra);
        }
    }
    gcode.push('\n');
    gcode
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(z: f64, kind: Kind, extruder: usize) -> Item {
        Item { print_z: z, kind, extruder, ..Item::default() }
    }

    fn layers() -> Vec<f64> {
        (1..=50).map(|i| f64::from(i) * 0.25).collect()
    }

    #[test]
    fn nearest_layer_and_ends() {
        let z = layers();
        let printing = vec![vec![0]; z.len()];
        let info = Info {
            mode: Mode::SingleExtruder,
            items: vec![
                item(5.0, Kind::PausePrint, 1),
                // Between 6.75 and 7.0, nearer 7.0.
                item(6.9, Kind::Custom, 1),
                // A tie goes up.
                item(8.125, Kind::Custom, 1),
                item(0.05, Kind::Custom, 1),
                item(12.5, Kind::Custom, 1),
                item(12.6, Kind::Custom, 1),
            ],
        };
        let at = assign(&info, &z, &printing, 1, Mode::SingleExtruder);
        let on = |k: usize| at.iter().position(|a| *a == Some(k));
        assert_eq!(on(0), Some(19));
        assert_eq!(on(1), Some(27));
        assert_eq!(on(2), Some(32));
        assert_eq!(on(3), Some(0));
        assert_eq!(on(4), Some(49));
        assert_eq!(on(5), None);
    }

    #[test]
    fn earlier_item_wins_a_layer() {
        let z = layers();
        let printing = vec![vec![0]; z.len()];
        let info = Info { mode: Mode::SingleExtruder, items: vec![item(5.0, Kind::PausePrint, 1), item(5.0, Kind::Custom, 1)] };
        let at = assign(&info, &z, &printing, 1, Mode::SingleExtruder);
        assert_eq!(at[19], Some(0));
    }

    #[test]
    fn colour_changes_only_where_seen() {
        let z = layers();
        // Filament 2 prints only below 4 mm.
        let printing: Vec<Vec<usize>> = z.iter().map(|&h| if h < 4.0 { vec![0, 1] } else { vec![0] }).collect();
        let info = Info {
            mode: Mode::MultiExtruder,
            items: vec![item(2.0, Kind::ColorChange, 2), item(6.0, Kind::ColorChange, 2), item(7.0, Kind::ToolChange, 2)],
        };
        let at = assign(&info, &z, &printing, 2, Mode::MultiExtruder);
        assert_eq!(at[7], Some(0));
        assert_eq!(at[23], None);
        assert!(at.iter().all(|a| *a != Some(2)));
        // Marks made for one kind of print, read by another.
        let at = assign(&info, &z, &printing, 2, Mode::MultiAsSingle);
        assert!(at.iter().all(Option::is_none));
    }

    #[test]
    fn emits_as_bambu() {
        let pause = item(5.0, Kind::PausePrint, 1);
        assert_eq!(emit(&pause, "M400 U1", ""), "; PAUSE_PRINTING\nM400 U1\n\n");
        let custom = Item { extra: "M117 hi\nG4 S2".into(), ..item(9.0, Kind::Custom, 1) };
        assert_eq!(emit(&custom, "M400 U1", ""), "; CUSTOM_GCODE\nM117 hi\nG4 S2\n");
        assert_eq!(emit(&item(7.0, Kind::ColorChange, 1), "M400 U1", ""), "; CUSTOM_GCODE\n\n");
        assert_eq!(emit(&item(7.0, Kind::Template, 1), "", "G28"), "; CUSTOM_GCODE\nG28\n");
    }
}
