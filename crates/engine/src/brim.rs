//! Brim and skirt, ported from Bambu Studio's `Brim.cpp`
//! (`outer_inner_brim_area`, `configBrimWidthByVolumeGroups`,
//! `makeBrimInfill`) and `Print::_make_skirt`.
//!
//! The brim is a band around the first layer's islands (and around holes for
//! the inner kinds), filled with loops from both of its edges towards the
//! middle and printed from the outside in. Bambu's default, `auto_brim`,
//! sizes it from how tall and slender the part is. The skirt is loops around
//! the convex hull of everything on the first layers.
//!
//! Per object (Bambu's volume groups are whole objects here); single
//! extruder: per-instance shifts, the wipe tower and per-extruder printable
//! areas are not needed yet.

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, Paths, Point, scaled};
use nudl_profile::PrintConfig;

use crate::toolpath::{ExtrusionPath, Role};

/// libslic3r's `RESOLUTION` (0.0125 mm), the arc tolerance and the
/// Douglas-Peucker tolerance Bambu uses for the brim.
const RESOLUTION_MM: f64 = 0.0125;

/// The brim's line spacing, mm: Bambu's `brim_flow()` (first layer line
/// width at the first layer height).
#[must_use]
pub(crate) fn brim_spacing(cfg: &PrintConfig) -> f64 {
    let w = cfg.first_layer_line_width;
    let h = cfg.first_layer_height;
    w - h * (1.0 - std::f64::consts::FRAC_PI_4)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrimKind {
    None,
    Auto,
    Outer,
    Inner,
    OuterAndInner,
    Ears,
}

impl BrimKind {
    fn of(cfg: &PrintConfig) -> Self {
        match cfg.brim_type.as_str() {
            "no_brim" => Self::None,
            "outer_only" => Self::Outer,
            "inner_only" => Self::Inner,
            "outer_and_inner" => Self::OuterAndInner,
            "brim_ears" => Self::Ears,
            _ => Self::Auto,
        }
    }
    /// Bambu's `PrintObject::has_brim` (no raft in nudl).
    fn has_brim(self, width: f64) -> bool {
        match self {
            Self::None => false,
            Self::Auto | Self::Ears => true,
            _ => width > 0.0,
        }
    }
    fn outer(self) -> bool {
        matches!(self, Self::Outer | Self::OuterAndInner | Self::Auto | Self::Ears)
    }
    fn inner(self) -> bool {
        matches!(self, Self::Inner | Self::OuterAndInner | Self::Ears)
    }
}

/// Bambu's adhesion factor by material (`getadhesionCoeff`).
fn adhesion(filament_type: &str) -> f64 {
    match filament_type {
        "PETG" | "PCTG" => 2.0,
        "TPU" | "TPU-AMS" => 0.5,
        _ => 1.0,
    }
}

/// Area, centroid and second moments `(about x, about y)` of a shape, mm.
type AreaProps = (f64, (f64, f64), (f64, f64));

/// Area, centroid and second moments (about the origin) of one ring, mm.
/// The ring is taken counter-clockwise, as Bambu's `compSecondMoment` does.
fn ring_props(ring: &Path) -> Option<AreaProps> {
    if ring.len() < 3 {
        return None;
    }
    let pts: Vec<(f64, f64)> = ring
        .iter()
        .map(|p| (nudl_geom::unscaled(p.x), nudl_geom::unscaled(p.y)))
        .collect();
    let mut a2 = 0.0;
    let (mut cx, mut cy) = (0.0, 0.0);
    let (mut sx, mut sy) = (0.0, 0.0);
    let n = pts.len();
    for i in 0..n {
        let (x1, y1) = pts[(i + n - 1) % n];
        let (x2, y2) = pts[i];
        let c = x1 * y2 - x2 * y1;
        a2 += c;
        cx += (x1 + x2) * c;
        cy += (y1 + y2) * c;
        sx += (y1 * y1 + y1 * y2 + y2 * y2) * c / 12.0;
        sy += (x1 * x1 + x1 * x2 + x2 * x2) * c / 12.0;
    }
    if a2 < 0.0 {
        // Clockwise: Bambu makes it counter-clockwise first.
        a2 = -a2;
        cx = -cx;
        cy = -cy;
        sx = -sx;
        sy = -sy;
    }
    let area = a2 / 2.0;
    if area <= 0.0 {
        return None;
    }
    Some((area, (cx / (3.0 * a2), cy / (3.0 * a2)), (sx, sy)))
}

/// Bambu's second moments of area of a set of polygons with holes, about
/// their joint centroid, mm⁴: `(Ixx, Iyy)`.
fn second_moments(polys: &[ExPolygon]) -> Option<(f64, f64)> {
    // (area, centroid, moments about the polygon's own centroid)
    let mut props: Vec<AreaProps> = Vec::new();
    for p in polys {
        let Some((ca, cc, cs)) = ring_props(&p.contour) else { continue };
        // Bambu adds hole areas as they come (clockwise, so negative) and
        // their moments with a minus sign, about the origin.
        let mut area = ca;
        let mut cent = (cc.0 * ca, cc.1 * ca);
        let mut sm = cs;
        for h in &p.holes {
            if let Some((ha, hc, hs)) = ring_props(h) {
                area -= ha;
                cent.0 -= hc.0 * ha;
                cent.1 -= hc.1 * ha;
                sm.0 -= hs.0;
                sm.1 -= hs.1;
            }
        }
        if area <= 0.0 {
            continue;
        }
        let c = (cent.0 / area, cent.1 / area);
        let sm = (sm.0 - c.1 * c.1 * area, sm.1 - c.0 * c.0 * area);
        props.push((area, c, sm));
    }
    if props.is_empty() {
        return None;
    }
    let total: f64 = props.iter().map(|p| p.0).sum();
    let gx = props.iter().map(|p| p.1.0 * p.0).sum::<f64>() / total;
    let gy = props.iter().map(|p| p.1.1 * p.0).sum::<f64>() / total;
    let mut ixx = 0.0;
    let mut iyy = 0.0;
    for (a, c, sm) in props {
        ixx += sm.0 + a * (c.1 - gy) * (c.1 - gy);
        iyy += sm.1 + a * (c.0 - gx) * (c.0 - gx);
    }
    Some((ixx, iyy))
}

/// Bambu's auto brim width for one group of volumes, mm, before rounding to
/// whole loops (`configBrimWidthByVolumeGroups`).
#[must_use]
pub(crate) fn auto_brim_width(first_layer: &[ExPolygon], height: f64, max_speed: f64, filament_type: &str) -> f64 {
    let (ixx, iyy) = second_moments(first_layer).unwrap_or((-1e30, -1e30));
    let paths: Paths = first_layer.iter().map(|p| p.contour.clone()).collect();
    let (lo, hi) = nudl_geom::bounds_of(&paths);
    if lo.x > hi.x {
        return 0.0;
    }
    let bx = nudl_geom::unscaled(hi.x - lo.x);
    let by = nudl_geom::unscaled(hi.y - lo.y);
    let thermal_length = bx.hypot(by);
    let height_to_area = (height / ixx * by).max(height / iyy * bx) * height / 1920.0;
    let mut w = adhesion(filament_type) * (height_to_area * max_speed).clamp(0.0, 18.0).min(1.5 * thermal_length);
    // Small brims are left out, large ones capped.
    if w < 5.0 && w < 1.5 * thermal_length {
        w = 0.0;
    }
    w.min(18.0)
}

/// Rounds a brim width down to whole pairs of loops, as Bambu does.
fn whole_loops(width: f64, spacing: f64) -> f64 {
    // The epsilon keeps a width that is already whole (rounded once
    // before, then scaled to integers) from losing a pair to rounding.
    (width / spacing / 2.0 + 1e-3).floor() * spacing * 2.0
}

fn reversed(paths: &Paths) -> Paths {
    paths
        .iter()
        .map(|p| {
            let mut q = p.clone();
            q.reverse();
            q
        })
        .collect()
}

/// The first layer's brim.
#[derive(Clone, Debug, Default)]
pub(crate) struct Brim {
    /// The loops, in print order (outside in), each a closed path.
    pub(crate) loops: Paths,
    /// The area the brim covers, which the skirt goes around.
    pub(crate) area: ExPolygons,
}

/// One object's first layer, for the brim: Bambu's volume group.
#[derive(Clone, Debug, Default)]
pub(crate) struct BrimObject {
    /// The object's first layer islands without the elephant foot
    /// compensation (Bambu's `lslices` of layer 0).
    pub(crate) islands: ExPolygons,
    /// The object's height, mm (its volumes' bounding box).
    pub(crate) height: f64,
    /// Its own brim settings (Bambu's `brim_type`, `brim_width` and
    /// `brim_object_gap` are per object); `None`: the plate's.
    pub(crate) own: Option<BrimOwn>,
}

/// An object's brim settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BrimOwn {
    kind: BrimKind,
    width: f64,
    gap: f64,
}

impl BrimOwn {
    pub(crate) fn of(cfg: &PrintConfig) -> Self {
        Self {
            kind: BrimKind::of(cfg),
            width: cfg.brim_width,
            gap: cfg.brim_object_gap,
        }
    }
}

/// Bambu's `outer_inner_brim_area` + `makeBrimInfill` for the plate.
///
/// Each object gets its own brim width (the auto brim is sized from that
/// object's first layer and height, `configBrimWidthByVolumeGroups`), every
/// object's islands keep the others' brims away, and a piece of brim must
/// touch an object or another object's brim. `support_islands` is what the
/// support prints on the first layer.
#[must_use]
pub(crate) fn make_brim(objects: &[BrimObject], support_islands: &ExPolygons, cfg: &PrintConfig) -> Brim {
    let plate = BrimOwn::of(cfg);
    let own = |o: &BrimObject| o.own.unwrap_or(plate);
    // Brim ears are circles at the points the user placed
    // (`make_brim_ears`); with none, Bambu prints no brim at all, nor does
    // nudl (`PrintWarning::BrimEarsNonePlaced` says so). A 3MF that has
    // points prints an outer brim instead: callers set `brim_type` to
    // `outer_only` (`nudl_profile::unsupported`, #56).
    let prints = |o: &BrimObject| {
        let w = own(o);
        w.kind.has_brim(w.width) && w.kind != BrimKind::Ears && !o.islands.is_empty()
    };
    if !objects.iter().any(prints) {
        return Brim::default();
    }
    let spacing_mm = brim_spacing(cfg);
    let spacing = scaled(spacing_mm) as f64;
    let tol = scaled(RESOLUTION_MM) as f64;

    let mut areas: Vec<Paths> = Vec::with_capacity(objects.len());
    let mut no_brim: Paths = Paths::new();
    for object in objects.iter().filter(|o| prints(o)) {
        let BrimOwn { kind, width: brim_width_mm, gap } = own(object);
        let brim_offset = scaled(gap) as f64;
        let first_layer = &object.islands;
        let mut width_mm = whole_loops(brim_width_mm, spacing_mm);
        if kind == BrimKind::Auto {
            let raw = auto_brim_width(first_layer, object.height, cfg.max_print_speed, &cfg.filament_type);
            width_mm = whole_loops(raw, spacing_mm);
        }
        let brim_width = scaled(width_mm) as f64;
        // The object's holes: an island inside one keeps its brim inside it.
        let holes_area: Paths = first_layer.iter().flat_map(|p| reversed(&p.holes)).collect();
        let mut brim_area: Paths = Paths::new();
        for ex in first_layer {
            let mut w = brim_width;
            if kind == BrimKind::Auto {
                let (lo, hi) = ex.bounds();
                w = w.min(((hi.x - lo.x).max(hi.y - lo.y)) as f64);
            }
            let w = whole_loops(w, spacing);
            let holes_rev = reversed(&ex.holes);
            if kind.outer() {
                let contour = vec![ex.contour.clone()];
                let inner = nudl_geom::offset_round(&contour, brim_offset, tol);
                let outer = nudl_geom::offset_round(&inner, w, tol);
                let ring = nudl_geom::difference(&outer, &inner);
                let in_hole = holes_area
                    .iter()
                    .find(|h| nudl_geom::difference(&contour, &vec![(*h).clone()]).is_empty());
                match in_hole {
                    Some(h) => brim_area.extend(nudl_geom::intersection(&ring, &vec![h.clone()])),
                    None => brim_area.extend(ring),
                }
            }
            if kind.inner() && !holes_rev.is_empty() {
                let outer = nudl_geom::offset(&holes_rev, -brim_offset, Join::Miter);
                let inner = nudl_geom::offset(&holes_rev, -brim_width - brim_offset, Join::Miter);
                brim_area.extend(nudl_geom::difference(&outer, &inner));
            }
            if !kind.inner() && !holes_rev.is_empty() {
                // Keep the brim away from holes.
                let shrunk = nudl_geom::offset(&holes_rev, -(scaled(5.0) as f64), Join::Miter);
                no_brim.extend(nudl_geom::difference(&holes_rev, &shrunk));
            }
            if !kind.outer() {
                let grown = nudl_geom::offset(&vec![ex.contour.clone()], spacing, Join::Miter);
                no_brim.extend(nudl_geom::difference(&grown, &holes_rev));
            }
        }
        areas.push(brim_area);
    }
    // Every object's islands keep every brim away (by its own gap).
    let gap = own(&objects[0]).gap;
    let islands = if objects.iter().all(|o| own(o).gap == gap) {
        let all_islands: Vec<ExPolygon> = objects.iter().flat_map(|o| o.islands.iter().cloned()).collect();
        nudl_geom::offset_round(&nudl_geom::to_paths(&all_islands), scaled(gap) as f64, tol)
    } else {
        objects
            .iter()
            .flat_map(|o| nudl_geom::offset_round(&nudl_geom::to_paths(&o.islands), scaled(own(o).gap) as f64, tol))
            .collect()
    };
    no_brim.extend(islands.iter().cloned());
    no_brim.extend(nudl_geom::to_paths(support_islands));
    let no_brim = nudl_geom::to_paths(&nudl_geom::offset2_ex(
        &nudl_geom::union_ex(&no_brim),
        spacing,
        -spacing,
        Join::Miter,
    ));
    // Not outside the bed (a 30 mm ring around it).
    let mut forbidden = no_brim;
    if cfg.bed_shape.len() >= 3 {
        let bed: Path = cfg.bed_shape.iter().map(|&(x, y)| nudl_geom::point_mm(x, y)).collect();
        let bed = vec![bed];
        let ring = nudl_geom::difference(&nudl_geom::offset_round(&bed, scaled(30.0) as f64, tol), &bed);
        forbidden.extend(ring);
    }
    let pieces: Vec<ExPolygons> = areas.iter().map(|a| nudl_geom::difference_ex(a, &forbidden)).collect();
    // A piece of brim must touch an object, or another object's brim.
    let mut kept: Paths = Paths::new();
    for (k, own) in pieces.iter().enumerate() {
        let others: Paths = pieces
            .iter()
            .enumerate()
            .filter(|&(j, _)| j != k)
            .flat_map(|(_, p)| nudl_geom::to_paths(p))
            .collect();
        for p in own {
            let grown = nudl_geom::offset_round(&p.to_paths(), spacing * 2.0, tol);
            if !nudl_geom::intersection(&grown, &islands).is_empty()
                || (!others.is_empty() && !nudl_geom::intersection(&grown, &others).is_empty())
            {
                kept.extend(p.to_paths());
            }
        }
    }
    // Brims of objects side by side may overlap: one area, filled once.
    let area = nudl_geom::union_ex(&kept);
    let loops = brim_loops(&area, spacing, tol);
    Brim { loops, area }
}

/// Bambu's `tryExPolygonOffset` + `union_pt_chained_outside_in`: loops from
/// every edge of the brim area towards its middle, outside in.
fn brim_loops(area: &ExPolygons, spacing: f64, tol: f64) -> Paths {
    let dp = |polys: &ExPolygons| -> ExPolygons {
        polys
            .iter()
            .map(|p| ExPolygon {
                contour: nudl_geom::douglas_peucker_closed(&p.contour, tol),
                holes: p.holes.iter().map(|h| nudl_geom::douglas_peucker_closed(h, tol)).collect(),
            })
            .collect()
    };
    let mut loops = Paths::new();
    let mut islands = nudl_geom::offset_round_ex(&dp(area), -0.5 * spacing, tol);
    while !islands.is_empty() {
        islands = dp(&islands);
        loops.extend(nudl_geom::to_paths(&islands));
        islands = nudl_geom::offset_round_ex(&islands, -1.3 * spacing, tol);
        islands = dp(&islands);
        islands = nudl_geom::offset_round_ex(&islands, 0.3 * spacing, tol);
    }
    nudl_geom::union_outside_in(&loops)
        .into_iter()
        .filter(|l| l.len() >= 3)
        .collect()
}

/// The brim's extrusions on the first layer.
#[must_use]
pub(crate) fn brim_paths(brim: &Brim, cfg: &PrintConfig) -> Vec<ExtrusionPath> {
    brim.loops
        .iter()
        .map(|l| ExtrusionPath {
            role: Role::Brim,
            points: l.clone(),
            closed: true,
            width: cfg.first_layer_line_width,
            height: cfg.first_layer_height,
            speed_cap: 0.0,
        })
        .collect()
}

/// Bambu's `Print::_make_skirt`: `skirt_loops` loops around the convex hull of
/// everything printed up to the skirt's height (and the brim), outermost
/// first. `points` are those points; empty when there is no skirt.
#[must_use]
pub(crate) fn make_skirt(points: &[Point], cfg: &PrintConfig) -> Paths {
    if cfg.skirt_loops == 0 || cfg.skirt_height == 0 || points.len() < 3 {
        return Paths::new();
    }
    let hull = nudl_geom::convex_hull(points);
    if hull.len() < 3 {
        return Paths::new();
    }
    let spacing = brim_spacing(cfg);
    let mut distance = scaled(cfg.skirt_distance - spacing / 2.0) as f64;
    let mut loops = Paths::new();
    let hull = vec![hull];
    for _ in 0..cfg.skirt_loops {
        distance += scaled(spacing) as f64;
        let grown = nudl_geom::offset_round(&hull, distance, scaled(0.1) as f64);
        let Some(first) = grown.into_iter().next() else { break };
        loops.push(nudl_geom::douglas_peucker_closed(&first, scaled(0.05) as f64));
    }
    loops.reverse();
    loops
}

/// The skirt's extrusions on a layer `height` mm thick.
#[must_use]
pub(crate) fn skirt_paths(loops: &Paths, height: f64, cfg: &PrintConfig) -> Vec<ExtrusionPath> {
    loops
        .iter()
        .map(|l| ExtrusionPath {
            role: Role::Skirt,
            points: l.clone(),
            closed: true,
            width: cfg.first_layer_line_width,
            height,
            speed_cap: 0.0,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn circle(cx: f64, cy: f64, r: f64, n: usize) -> ExPolygon {
        let contour = (0..n)
            .map(|k| {
                let a = std::f64::consts::TAU * k as f64 / n as f64;
                point_mm(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        ExPolygon { contour, holes: vec![] }
    }

    #[test]
    fn a_tall_thin_pin_gets_an_auto_brim() {
        // A 6 mm pin, 60 mm tall, at the A1's 300 mm/s: Bambu's formula gives
        // more than 5 mm, capped by 1.5 times the footprint's diagonal.
        let pin = vec![circle(128.0, 128.0, 3.0, 96)];
        let w = auto_brim_width(&pin, 60.0, 300.0, "PLA");
        assert!(w > 5.0 && w <= 18.0, "{w}");
        // A squat block gets none.
        let block = vec![circle(128.0, 128.0, 20.0, 96)];
        assert_eq!(auto_brim_width(&block, 10.0, 300.0, "PLA"), 0.0);
    }

    #[test]
    fn a_tall_pin_beside_a_low_block_keeps_its_own_brim() {
        // Bambu sizes the auto brim per object: a pin next to a wide, low
        // block still gets one, and the block none.
        let c = {
            let set = nudl_profile::bundled::a1_standard_pla().unwrap();
            PrintConfig::from_raw(&set.merged(), nudl_profile::BedType::CoolPlate).unwrap()
        };
        let pin = BrimObject {
            islands: vec![circle(100.0, 128.0, 3.0, 96)],
            height: 60.0,
            own: None,
        };
        let block = BrimObject {
            islands: vec![circle(160.0, 128.0, 20.0, 96)],
            height: 4.0,
            own: None,
        };
        let brim = make_brim(&[pin, block], &ExPolygons::new(), &c);
        assert!(!brim.loops.is_empty());
        for p in &brim.area {
            let (lo, hi) = p.bounds();
            assert!(nudl_geom::unscaled(hi.x) < 125.0, "brim reaches the block: {lo:?} {hi:?}");
        }
    }

    #[test]
    fn second_moment_of_a_disc() {
        let disc = vec![circle(50.0, 50.0, 3.0, 2000)];
        let (ixx, iyy) = second_moments(&disc).unwrap();
        let want = std::f64::consts::PI * 3.0_f64.powi(4) / 4.0;
        assert!((ixx - want).abs() / want < 1e-3 && (iyy - want).abs() / want < 1e-3, "{ixx} {iyy} {want}");
    }
}
