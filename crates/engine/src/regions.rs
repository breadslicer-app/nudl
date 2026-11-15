//! Per-layer regions the G-code writer needs for its travel decisions.
//!
//! - Internal regions: libslic3r's `detect_surfaces_type` region slices of
//!   type internal, that is the outline minus its top part (not covered by
//!   the layer above) and its bottom part (not resting on the layer below),
//!   each opened by a tenth of the outer wall width so slivers don't count.
//!   Bambu skips the retraction of a travel that stays inside them.
//! - Overhang regions: Bambu's `PrintObject::detect_overhangs_for_lift`:
//!   the outline minus the layer below grown by 30% of the line width,
//!   opened by 10% of the line width. Travels over them lift in a spiral.

use nudl_geom::{Join, Paths, difference, offset, scaled, to_paths, union_ex};

/// Opening (shrink then grow) of closed paths.
fn opening(paths: &Paths, d: f64) -> Paths {
    if paths.is_empty() {
        return Paths::new();
    }
    offset(&offset(paths, -d, Join::Miter), d, Join::Miter)
}

/// Internal region of layer `i` of `outlines`.
pub(crate) fn internal(outlines: &[Paths], i: usize, outer_wall_width: f64) -> Paths {
    if i == 0 || i + 1 >= outlines.len() {
        return Paths::new();
    }
    let o = scaled(outer_wall_width) as f64 / 10.0;
    let here = &outlines[i];
    let mut exposed = opening(&difference(here, &outlines[i + 1]), o);
    exposed.extend(opening(&difference(here, &outlines[i - 1]), o));
    if exposed.is_empty() {
        return here.clone();
    }
    to_paths(&nudl_geom::difference_ex(here, &exposed))
}

/// Overhang region of layer `i` of `outlines`.
pub(crate) fn overhangs(outlines: &[Paths], i: usize, line_width: f64) -> Paths {
    if i == 0 {
        return Paths::new();
    }
    let w = scaled(line_width) as f64;
    let below = offset(&outlines[i - 1], 0.3 * w, Join::Miter);
    let over = difference(&outlines[i], &below);
    if over.is_empty() {
        return Paths::new();
    }
    to_paths(&union_ex(&opening(&over, 0.1 * w)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::{SCALE, point_mm};

    fn square(x0: f64, y0: f64, s: f64) -> Paths {
        vec![vec![
            point_mm(x0, y0),
            point_mm(x0 + s, y0),
            point_mm(x0 + s, y0 + s),
            point_mm(x0, y0 + s),
        ]]
    }

    fn area_mm2(p: &Paths) -> f64 {
        p.iter().map(nudl_geom::area).sum::<f64>() / (SCALE * SCALE)
    }

    #[test]
    fn middle_of_a_column_is_internal_and_its_ends_are_not() {
        let layers = vec![square(0.0, 0.0, 10.0); 3];
        assert!(internal(&layers, 0, 0.42).is_empty());
        assert!(internal(&layers, 2, 0.42).is_empty());
        assert!((area_mm2(&internal(&layers, 1, 0.42)) - 100.0).abs() < 1e-6);
    }

    #[test]
    fn a_ledge_is_not_internal_and_overhangs() {
        // Layer 1 sticks out 5 mm past layer 0 and layer 2.
        let layers = vec![square(0.0, 0.0, 10.0), square(0.0, 0.0, 15.0), square(0.0, 0.0, 10.0)];
        let inner = internal(&layers, 1, 0.42);
        assert!((area_mm2(&inner) - 100.0).abs() < 1e-3, "{}", area_mm2(&inner));
        let over = overhangs(&layers, 1, 0.42);
        assert!(area_mm2(&over) > 100.0, "{}", area_mm2(&over));
        assert!(overhangs(&layers, 2, 0.42).is_empty());
    }
}
