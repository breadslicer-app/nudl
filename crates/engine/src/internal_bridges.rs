//! Internal bridges: Bambu Studio's `PrintObject::bridge_over_infill` (the
//! PrusaSlicer 2.6 algorithm).
//!
//! Internal solid infill laid straight over sparse infill has nothing solid
//! under it. Where that happens it is printed as a bridge of round threads
//! (nozzle-wide, "thick" bridges) laid across the sparse lines below:
//!
//! 1. Candidates: internal solid over the part of the layer below that is
//!    sparse (shrunk by 3 lines, minus what lower solids support), kept when
//!    the unsupported part is more than a few lines wide.
//! 2. The bridge direction is perpendicular to the sparse lines it meets
//!    most along its boundary (`determine_bridging_angle`).
//! 3. Every bridge line is extended at both ends to the next sparse line (or
//!    the wall) so it is anchored (`construct_anchored_polygon`), and the
//!    bridge region is rebuilt from the extended lines, regularized and
//!    clipped to the layer's internal region minus its top surface.
//! 4. The layer below gets a solid rim along its walls under the bridge's
//!    edge, so the bridge's ends rest on something.

use std::collections::BTreeMap;
use std::f64::consts::PI;

use nudl_geom::{Join, Path, Paths, Point, scaled};
use nudl_profile::PrintConfig;
use rayon::prelude::*;

use crate::fill::lightning::Lightning;
use crate::perimeters::{LayerWidths, spacing};
use crate::surfaces::{BridgeSurface, LayerInfo, LayerSurfaces, SCALED_EPSILON, closing, opening};

/// libslic3r's `BRIDGE_EXTRA_SPACING`, mm.
const BRIDGE_EXTRA_SPACING: f64 = 0.05;

type Line = (Point, Point);

fn grow(p: &Paths, d: f64) -> Paths {
    if p.is_empty() {
        return Paths::new();
    }
    nudl_geom::offset(p, d, Join::Miter)
}

fn area_of(p: &[Path]) -> f64 {
    p.iter().map(nudl_geom::area).sum()
}

/// Everything of a layer that is not sparse infill.
pub(crate) fn non_sparse(l: &LayerSurfaces) -> Paths {
    let mut out = l.top.clone();
    out.extend(l.bottom.iter().cloned());
    out.extend(l.solid.iter().cloned());
    out.extend(l.narrow_solid.iter().cloned());
    out.extend(l.floating.iter().cloned());
    for b in &l.bridges {
        out.extend(b.area.iter().cloned());
    }
    out
}

/// A piece of internal solid worth bridging.
struct Candidate {
    worth: Paths,
    /// For a stable processing order (Bambu sorts by bounding box).
    min: Point,
}

fn candidates(
    i: usize,
    layers: &[LayerSurfaces],
    fills: &[Paths],
    info: &[LayerInfo],
    widths: &[LayerWidths],
    cfg: &PrintConfig,
) -> Vec<Candidate> {
    let layer = &layers[i];
    if i == 0 || layer.solid.is_empty() || fills[i - 1].is_empty() {
        return Vec::new();
    }
    let sp = scaled(spacing(widths[i].solid, info[i].height)) as f64;
    let lower = &layers[i - 1];
    // Only solid over the lower layer's sparse infill can need a bridge
    // (the unsupported area below lies inside that sparse infill).
    if cfg.sparse_infill_density < 0.9999 {
        if lower.sparse.is_empty() {
            return Vec::new();
        }
        let (slo, shi) = nudl_geom::bounds_of(&layer.solid);
        let (plo, phi) = nudl_geom::bounds_of(&lower.sparse);
        if slo.x > phi.x || plo.x > shi.x || slo.y > phi.y || plo.y > shi.y {
            return Vec::new();
        }
        if nudl_geom::intersection(&layer.solid, &lower.sparse).is_empty() {
            return Vec::new();
        }
    }
    let mut lower_solids = non_sparse(lower);
    if cfg.sparse_infill_density >= 0.9999 {
        lower_solids.extend(lower.sparse.iter().cloned());
    }
    // Opening, then grown further for what lower solids carry.
    let lower_solids = grow(
        &nudl_geom::offset(&lower_solids, -sp, Join::Miter),
        4.0 * sp,
    );
    let unsupported = nudl_geom::offset(
        &closing(&fills[i - 1], SCALED_EPSILON),
        -3.0 * sp,
        Join::Miter,
    );
    let unsupported = nudl_geom::difference(&unsupported, &lower_solids);
    if unsupported.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for s in nudl_geom::union_ex(&layer.solid) {
        let sp_paths = s.to_paths();
        let unsup = nudl_geom::intersection(&sp_paths, &unsupported);
        if unsup.is_empty() {
            continue;
        }
        let a_unsup = area_of(&unsup);
        let partially = a_unsup < s.area() - 1.0;
        if partially && a_unsup <= 9.0 * sp * sp {
            continue;
        }
        let mut worth = nudl_geom::intersection(&sp_paths, &grow(&unsup, 4.0 * sp));
        let rest = nudl_geom::difference_ex(&sp_paths, &grow(&worth, sp));
        for p in rest {
            let a = p.area();
            if a < sp * scaled(12.0) as f64 && a > sp * sp {
                worth.extend(p.to_paths());
            }
        }
        let worth = nudl_geom::intersection(
            &closing(&nudl_geom::union(&worth), SCALED_EPSILON),
            &sp_paths,
        );
        if worth.is_empty() {
            continue;
        }
        let (min, _) = nudl_geom::bounds_of(&worth);
        out.push(Candidate { worth, min });
    }
    out.sort_by(|a, b| a.min.x.cmp(&b.min.x).then(a.min.y.cmp(&b.min.y)));
    out
}

/// The sparse infill lines of a layer, drawn by the infill stage's own
/// pattern generator (Bambu's `generate_sparse_infill_polylines_for_anchoring`),
/// clipped to `clip`: what a bridge above can anchor on.
/// With the zonal pattern, `zones` are the layer's pre-roof zones: the lines
/// are the real ones, T-1's included, so the bridge runs across them.
#[allow(clippy::too_many_arguments)]
fn sparse_lines(
    region: &Paths,
    zones: Option<&(Paths, Paths)>,
    clip: &Paths,
    w: &LayerWidths,
    layer_index: usize,
    info: &LayerInfo,
    cfg: &PrintConfig,
    lightning: Option<&Lightning>,
) -> Vec<Line> {
    if region.is_empty() || clip.is_empty() || cfg.sparse_infill_density <= 0.0 {
        return Vec::new();
    }
    let spec = crate::infill::sparse_spec(info.height, w, cfg);
    let ctx = crate::fill::FillCtx {
        refpt: info.fill_origin.0,
        half_extent: info.fill_origin.1,
        z: info.print_z,
        layer: layer_index,
        lightning: None,
    };
    let gap = crate::gap_fill::GapParams {
        perimeter_width: w.sparse,
        perimeter_spacing: spec.spacing,
        height: info.height,
        resolution: cfg.resolution,
        filter_length: 0.0,
    };
    let kinds = match zones {
        Some((t1, t2)) => crate::infill::zonal_kinds(region, t1, t2, &spec, layer_index, cfg),
        None => vec![(region.clone(), spec)],
    };
    let mut lines = Paths::new();
    for (r, spec) in &kinds {
        let area = nudl_geom::union_ex(r);
        if zones.is_some() {
            // The zonal lines as they are printed, without the chaining
            // along the walls (the walls are anchors already).
            for ex in &area {
                lines.extend(crate::fill::zonal::lines(ex, spec, &ctx).0);
            }
            continue;
        }
        if let Some(l) = lightning {
            // Every object's trees, each clipped to the area.
            for trees in l.all(layer_index) {
                let ctx = crate::fill::FillCtx {
                    refpt: trees.centre,
                    lightning: Some(trees),
                    ..ctx
                };
                lines.extend(
                    crate::fill::fill(&area, &area, spec, &ctx, &gap)
                        .into_iter()
                        .flat_map(|g| g.paths.into_iter().map(|p| p.points)),
                );
            }
            continue;
        }
        lines.extend(
            crate::fill::fill(&area, &area, spec, &ctx, &gap)
                .into_iter()
                .flat_map(|g| g.paths.into_iter().map(|p| p.points)),
        );
    }
    let clipped = nudl_geom::clip_polylines(&lines, clip);
    let mut out = Vec::new();
    for pl in clipped {
        for w in pl.windows(2) {
            out.push((w[0], w[1]));
        }
    }
    out
}

/// The parts of `lines` inside `clip`.
fn clip_lines(lines: &[Line], clip: &Paths) -> Vec<Line> {
    let paths: Paths = lines.iter().map(|&(a, b)| vec![a, b]).collect();
    let mut out = Vec::new();
    for pl in nudl_geom::clip_polylines(&paths, clip) {
        for w in pl.windows(2) {
            out.push((w[0], w[1]));
        }
    }
    out
}

/// Every edge of `paths` (closed rings).
fn ring_edges(paths: &Paths) -> Vec<Line> {
    let mut out = Vec::new();
    for r in paths {
        let n = r.len();
        for k in 0..n {
            out.push((r[k], r[(k + 1) % n]));
        }
    }
    out
}

fn point_line_dist2(p: Point, l: Line) -> f64 {
    let (ax, ay) = (l.0.x as f64, l.0.y as f64);
    let (bx, by) = (l.1.x as f64, l.1.y as f64);
    let (px, py) = (p.x as f64, p.y as f64);
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (qx, qy) = (ax + t * dx, ay + t * dy);
    (px - qx) * (px - qx) + (py - qy) * (py - qy)
}

/// Bambu's `determine_bridging_angle` (radians): sample the bridge's
/// boundary every 2 mm, take the nearest anchor line at each sample, and
/// pick the direction perpendicular to the most common anchor orientation
/// (a ±18° sliding window).
fn bridging_angle(area: &Paths, anchors: &[Line]) -> f64 {
    if anchors.is_empty() {
        return 0.001;
    }
    let two = scaled(2.0) as f64;
    let mut counted: BTreeMap<i64, (f64, usize)> = BTreeMap::new();
    for ring in area {
        let n = ring.len();
        if n < 2 {
            continue;
        }
        let mut acc = 0.0;
        for k in 0..n - 1 {
            let (s, e) = (ring[k], ring[k + 1]);
            let (vx, vy) = ((e.x - s.x) as f64, (e.y - s.y) as f64);
            let d = vx.hypot(vy);
            acc += d;
            if acc <= two || d <= 0.0 {
                continue;
            }
            acc = 0.0;
            let count = (d / two).ceil() as usize;
            let step = d / count as f64;
            for c in 0..count {
                let t = c as f64 * step / d;
                let p = Point::new(s.x + (vx * t).round() as i64, s.y + (vy * t).round() as i64);
                let mut best = (f64::MAX, anchors[0]);
                for &l in anchors {
                    let d2 = point_line_dist2(p, l);
                    if d2 < best.0 {
                        best = (d2, l);
                    }
                }
                let l = best.1;
                let mut angle = ((l.1.y - l.0.y) as f64).atan2((l.1.x - l.0.x) as f64);
                if angle < 0.0 {
                    angle += 2.0 * PI;
                }
                if angle > PI {
                    angle -= PI;
                }
                angle += 0.5 * PI;
                let key = (angle * 1000.0).round() as i64;
                let e = counted.entry(key).or_insert((angle, 0));
                e.1 += 1;
            }
        }
    }
    if counted.is_empty() {
        return 0.001;
    }
    let dirs: Vec<(f64, usize)> = counted.values().copied().collect();
    let mut best = (0.0, 0usize);
    for &(a, _) in &dirs {
        let (lo, hi) = (a - PI * 0.1, a + PI * 0.1);
        let mut score = 0usize;
        let mut acc = 0.0;
        for &(b, c) in &dirs {
            if b >= lo && b <= hi {
                acc += b * c as f64;
                score += c;
            }
        }
        // The window wraps around the 0.5π..1.5π span.
        if lo < 0.5 * PI {
            for &(b, c) in &dirs {
                if b >= 1.5 * PI - (0.5 * PI - lo) {
                    acc += b * c as f64;
                    score += c;
                }
            }
        }
        if score > best.1 {
            best = (acc / score as f64, score);
        }
    }
    if best.0 == 0.0 { 0.001 } else { best.0 }
}

fn rotate(p: Point, cos: f64, sin: f64) -> Point {
    let (x, y) = (p.x as f64, p.y as f64);
    Point::new(
        (cos * x - sin * y).round() as i64,
        (cos * y + sin * x).round() as i64,
    )
}

/// Y of the crossings of the vertical line `x` with `edges`, sorted.
fn crossings(x: f64, edges: &[Line]) -> Vec<f64> {
    let mut ys = Vec::new();
    for &(a, b) in edges {
        let (ax, bx) = (a.x as f64, b.x as f64);
        if (ax <= x && bx > x) || (bx <= x && ax > x) {
            let t = (x - ax) / (bx - ax);
            ys.push(a.y as f64 + t * (b.y - a.y) as f64);
        }
    }
    ys.sort_by(f64::total_cmp);
    ys
}

/// Bambu's `construct_anchored_polygon`: fill `area` with lines along
/// `angle`, extend each line to the nearest anchor beyond each end, and
/// rebuild the region the extended lines cover.
fn anchored_area(
    area: &Paths,
    anchors: &[Line],
    line_spacing: f64,
    width: f64,
    angle: f64,
) -> Paths {
    let aligning = -angle + 0.5 * PI;
    let (sin, cos) = aligning.sin_cos();
    let r_area: Paths = area
        .iter()
        .map(|r| r.iter().map(|&p| rotate(p, cos, sin)).collect())
        .collect();
    let r_anchors: Vec<Line> = anchors
        .iter()
        .map(|&(a, b)| (rotate(a, cos, sin), rotate(b, cos, sin)))
        .collect();
    let (lo, hi) = nudl_geom::bounds_of(&r_area);
    if lo.x > hi.x {
        return Paths::new();
    }
    let area_edges = ring_edges(&r_area);
    let n = (((hi.x - lo.x) as f64 + line_spacing - 1.0) / line_spacing).floor() as usize;
    let half = line_spacing / 2.0;
    let mut strips = Paths::new();
    for k in 0..n.max(1) {
        let x = lo.x as f64 + k as f64 * line_spacing;
        let ys = crossings(x, &area_edges);
        let anchor_ys = crossings(x, &r_anchors);
        let mut sections: Vec<(f64, f64)> =
            ys.as_chunks::<2>().0.iter().map(|c| (c[0], c[1])).collect();
        for s in &mut sections {
            if let Some(&below) = anchor_ys.iter().rev().find(|&&y| y < s.0) {
                s.0 = below - width;
            }
            if let Some(&above) = anchor_ys.iter().find(|&&y| y > s.1) {
                s.1 = above + width;
            }
        }
        // Merge overlapping sections.
        sections.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for s in sections {
            match merged.last_mut() {
                Some(m) if s.0 <= m.1 => m.1 = m.1.max(s.1),
                _ => merged.push(s),
            }
        }
        for (a, b) in merged {
            if b <= a {
                continue;
            }
            let (x0, x1) = ((x - half).round() as i64, (x + half).round() as i64);
            let (y0, y1) = (a.round() as i64, b.round() as i64);
            strips.push(vec![
                Point::new(x0, y0),
                Point::new(x1, y0),
                Point::new(x1, y1),
                Point::new(x0, y1),
            ]);
        }
    }
    let merged = nudl_geom::union(&nudl_geom::offset(&strips, SCALED_EPSILON, Join::Miter));
    let (sin_b, cos_b) = (-aligning).sin_cos();
    merged
        .iter()
        .map(|r| r.iter().map(|&p| rotate(p, cos_b, sin_b)).collect())
        .collect()
}

/// One internal bridge found on a layer.
struct Found {
    area: Paths,
    angle: f64,
}

/// The lightning trees of a region (Bambu builds them inside
/// `bridge_over_infill`): from its sparse infill as it is before the
/// bridges, less the sparse infill within 3 mm of every bridge candidate
/// over lightning infill (taken as solid there, so the trees reach under the
/// bridge's anchors), with the walls' overlap as Bambu's fill surfaces.
fn lightning_trees(
    layers: &[LayerSurfaces],
    cands: &[Vec<Candidate>],
    fills: &[Paths],
    widths: &[LayerWidths],
    objects: &[(Point, i64)],
    cfg: &PrintConfig,
) -> Lightning {
    let three = scaled(3.0) as f64;
    let areas: Vec<Paths> = (0..layers.len())
        .into_par_iter()
        .map(|i| {
            let l = &layers[i];
            let mut sparse = l.sparse.clone();
            if i > 0 && cands.get(i).is_some_and(|c| !c.is_empty()) && !layers[i - 1].sparse.is_empty() && !sparse.is_empty() {
                let mut grown = Paths::new();
                for c in &cands[i] {
                    grown.extend(grow(&c.worth, three));
                }
                let mut solid = l.solid.clone();
                solid.extend(nudl_geom::intersection(&sparse, &grown));
                // `union_safety_offset_ex`.
                let solid = nudl_geom::union(&nudl_geom::offset(&solid, 10.0, Join::Miter));
                sparse = nudl_geom::difference(&sparse, &solid);
            }
            let base = &fills[i];
            if sparse.is_empty() || base.is_empty() {
                return Paths::new();
            }
            let overlap = cfg.infill_wall_overlap * widths[i].inner;
            let plain = nudl_geom::intersection_ex(&sparse, base);
            let ring = nudl_geom::difference(&nudl_geom::offset(base, scaled(overlap) as f64, Join::Miter), base);
            nudl_geom::to_paths(&crate::infill::with_overlap(&plain, &ring, overlap))
        })
        .collect();
    Lightning::build(&areas, objects, cfg)
}

/// Turns internal solid over sparse infill into anchored internal bridges.
/// With lightning infill it also grows the region's lightning trees
/// (`objects`: the fill origins), which the bridges anchor on.
pub(crate) fn bridge_over_infill(
    mut layers: Vec<LayerSurfaces>,
    fills: &[Paths],
    info: &[LayerInfo],
    widths: &[LayerWidths],
    cfg: &PrintConfig,
    objects: &[(Point, i64)],
) -> (Vec<LayerSurfaces>, Option<Lightning>) {
    let n = layers.len();
    let lightning_on = cfg.sparse_infill_density > 0.0
        && crate::fill::effective_sparse_pattern(&cfg.sparse_infill_pattern) == crate::fill::lightning::PATTERN;
    if n < 2 || cfg.sparse_infill_density <= 0.0 {
        let light = lightning_on.then(|| lightning_trees(&layers, &[], fills, widths, objects, cfg));
        return (layers, light);
    }
    let cands: Vec<Vec<Candidate>> = (0..n)
        .into_par_iter()
        .map(|i| candidates(i, &layers, fills, info, widths, cfg))
        .collect();
    let light = lightning_on.then(|| lightning_trees(&layers, &cands, fills, widths, objects, cfg));
    if cands.iter().all(Vec::is_empty) {
        return (layers, light);
    }

    let zonal = crate::fill::effective_sparse_pattern(&cfg.sparse_infill_pattern) == crate::fill::zonal::PATTERN;
    // Thick bridging flow: round threads of the nozzle's diameter.
    let d = cfg.nozzle_diameter * cfg.bridge_flow.max(0.0).sqrt();
    let bspacing = scaled(d + BRIDGE_EXTRA_SPACING) as f64;
    let bwidth = scaled(d) as f64;
    let target_h = d * 0.9;

    // Layers are independent except that a bridge removes the deep infill
    // area for a bridge right above it; each layer's work reads only the
    // finished results of the layers below it within `target_h`, so the
    // layers are processed in order but each one's candidates in parallel
    // with nothing else.
    // The search on one layer, given the bridges already found within a
    // thick bridge's height below it.
    let search = |i: usize, filled_below: &Paths| -> Vec<Found> {
        let z = info[i].print_z;
        // Sparse infill deep enough under this layer for a thick bridge.
        let mut sparse_acc = Paths::new();
        let mut solid_acc = Paths::new();
        let bottom_z = z - target_h - 1e-4;
        let mut j = i as isize - 1;
        while j >= 0 {
            let ju = j as usize;
            if info[ju].print_z < bottom_z && ju < i - 1 {
                break;
            }
            sparse_acc.extend(layers[ju].sparse.iter().cloned());
            solid_acc.extend(non_sparse(&layers[ju]));
            j -= 1;
        }
        let mut deep = nudl_geom::difference(
            &closing(&nudl_geom::union(&sparse_acc), SCALED_EPSILON),
            &closing(&nudl_geom::union(&solid_acc), SCALED_EPSILON),
        );
        if !filled_below.is_empty() {
            deep = nudl_geom::difference(&deep, filled_below);
        }
        let deep = grow(&deep, 1.5 * bspacing);
        if deep.is_empty() {
            return Vec::new();
        }

        let layer = &layers[i];
        let mut internal = layer.sparse.clone();
        internal.extend(layer.solid.iter().cloned());
        let mut expansion_area =
            nudl_geom::intersection(&closing(&internal, SCALED_EPSILON), &deep);
        let total_fill = closing(&fills[i], SCALED_EPSILON);
        let top_area = layer.top.clone();
        let anchor_clip = nudl_geom::offset(&expansion_area, -bspacing, Join::Miter);
        let zones = zonal.then(|| crate::surfaces::preroof_zones(&layers, i - 1));
        let anchors = sparse_lines(&layers[i - 1].sparse, zones.as_ref(), &anchor_clip, &widths[i - 1], i - 1, &info[i - 1], cfg, light.as_ref());
        let internal_unsupported = nudl_geom::offset(&deep, -4.5 * bspacing, Join::Miter);
        let boundary = ring_edges(&grow(&total_fill, 1.3 * bspacing));

        let mut out: Vec<Found> = Vec::new();
        for c in &cands[i] {
            let mut to_bridge = nudl_geom::intersection(&grow(&c.worth, bspacing), &deep);
            let pieces = nudl_geom::union_ex(&to_bridge);
            to_bridge = pieces
                .into_iter()
                .filter(|p| {
                    !nudl_geom::intersection(&p.to_paths(), &internal_unsupported).is_empty()
                })
                .flat_map(|p| p.to_paths())
                .collect();
            if to_bridge.is_empty() {
                continue;
            }
            let mut limiting = to_bridge.clone();
            limiting.extend(expansion_area.iter().cloned());
            let limiting = nudl_geom::union(&limiting);

            let mut angle = if anchors.is_empty() {
                bridging_angle(&to_bridge, &boundary)
            } else {
                bridging_angle(&to_bridge, &anchors)
            };
            let mut all_anchors = boundary.clone();
            all_anchors.extend(ring_edges(&limiting));
            all_anchors.extend(anchors.iter().copied());
            // Over lightning infill only what is within 10 mm anchors.
            if light.is_some() && !nudl_geom::intersection(&to_bridge, &layer.sparse).is_empty() {
                all_anchors = clip_lines(&all_anchors, &grow(&to_bridge, scaled(10.0) as f64));
            }
            // A neighbour already bridged next to this one: same direction.
            let near = grow(&to_bridge, 3.0 * bspacing);
            if let Some(other) = out
                .iter()
                .find(|o| !nudl_geom::intersection(&o.area, &near).is_empty())
            {
                angle = other.angle;
            }
            let mut area = anchored_area(&to_bridge, &all_anchors, bspacing, bwidth, angle);
            area = closing(&opening(&area, bspacing), bspacing);
            area = nudl_geom::intersection(&area, &limiting);
            area = nudl_geom::intersection(&area, &total_fill);
            if !top_area.is_empty() {
                area = nudl_geom::difference(&area, &top_area);
            }
            area = closing(&opening(&area, bspacing), bspacing);
            if area.is_empty() {
                continue;
            }
            expansion_area = nudl_geom::difference(&expansion_area, &area);
            // Bridges of one layer never overlap: the first one keeps its area.
            for o in &out {
                if area.is_empty() {
                    break;
                }
                area = nudl_geom::difference(&area, &o.area);
            }
            if area.is_empty() {
                continue;
            }
            out.push(Found { area, angle });
        }
        out
    };
    // Layers only depend on the candidate layers right below them, so runs
    // of consecutive candidate layers are searched in order and the runs in
    // parallel.
    let mut chains: Vec<Vec<usize>> = Vec::new();
    for i in (0..n).filter(|&i| !cands[i].is_empty()) {
        match chains.last_mut() {
            Some(c)
                if c.last()
                    .is_some_and(|&k| info[k].print_z >= info[i].print_z - target_h - 1e-4) =>
            {
                c.push(i)
            }
            _ => chains.push(vec![i]),
        }
    }
    let results: Vec<Vec<(usize, Vec<Found>)>> = chains
        .par_iter()
        .map(|chain| {
            let mut done: Vec<(usize, Vec<Found>)> = Vec::with_capacity(chain.len());
            for &i in chain {
                let z = info[i].print_z;
                let mut filled = Paths::new();
                for (k, fk) in &done {
                    if info[*k].print_z >= z - target_h - 1e-4 {
                        for f in fk {
                            filled.extend(f.area.iter().cloned());
                        }
                    }
                }
                let out = search(i, &filled);
                done.push((i, out));
            }
            done
        })
        .collect();
    let mut found: Vec<Vec<Found>> = (0..n).map(|_| Vec::new()).collect();
    for chain in results {
        for (i, f) in chain {
            found[i] = f;
        }
    }

    // Apply: cut the bridges out of the layer's sparse and solid, and give
    // the layer below a solid rim along its walls under the bridges' edges.
    let rims: Vec<Paths> = (0..n)
        .into_par_iter()
        .map(|i| {
            if i + 1 >= n || found[i + 1].is_empty() {
                return Paths::new();
            }
            let sp = scaled(spacing(widths[i].solid, info[i].height)) as f64;
            let mut edge = Paths::new();
            for f in &found[i + 1] {
                edge.extend(nudl_geom::difference(
                    &f.area,
                    &nudl_geom::offset(&f.area, -sp, Join::Miter),
                ));
            }
            let fill = nudl_geom::union(&fills[i]);
            let near = nudl_geom::difference(&fill, &nudl_geom::offset(&fill, -sp, Join::Miter));
            nudl_geom::intersection(&edge, &near)
        })
        .collect();
    layers
        .par_iter_mut()
        .zip(found.into_par_iter().zip(rims))
        .for_each(|(layer, (bridges, rim))| {
            let mut cut = Paths::new();
            for b in &bridges {
                cut.extend(b.area.iter().cloned());
            }
            if !rim.is_empty() {
                layer.sparse = nudl_geom::difference(&layer.sparse, &rim);
                layer.solid.extend(rim);
                layer.solid = nudl_geom::union(&layer.solid);
            }
            if !cut.is_empty() {
                layer.sparse = nudl_geom::difference(&layer.sparse, &cut);
                layer.solid = nudl_geom::difference(&layer.solid, &cut);
                for b in bridges {
                    layer.bridges.push(BridgeSurface {
                        area: b.area,
                        angle_deg: b.angle.to_degrees(),
                        internal: true,
                    });
                }
            }
        });
    (layers, light)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    #[test]
    fn bridge_runs_across_the_sparse_lines_below() {
        // Anchors along x (0°): the bridge goes along y (90°).
        let anchors: Vec<Line> = (0..10)
            .map(|k| {
                (
                    point_mm(-5.0, k as f64 * 2.0),
                    point_mm(25.0, k as f64 * 2.0),
                )
            })
            .collect();
        let area = vec![vec![
            point_mm(0.0, 3.0),
            point_mm(20.0, 3.0),
            point_mm(20.0, 13.0),
            point_mm(0.0, 13.0),
        ]];
        let a = bridging_angle(&area, &anchors).to_degrees();
        assert!((a - 90.0).abs() < 1.0, "angle {a}");
    }

    #[test]
    fn anchored_area_reaches_the_next_anchor() {
        // Square 2..8 in y, anchors at y = 0 and y = 10: the bridge lines
        // run along y and stretch to the anchors (plus a line width).
        let area = vec![vec![
            point_mm(0.0, 2.0),
            point_mm(6.0, 2.0),
            point_mm(6.0, 8.0),
            point_mm(0.0, 8.0),
        ]];
        let anchors: Vec<Line> = vec![
            (point_mm(-10.0, 0.0), point_mm(20.0, 0.0)),
            (point_mm(-10.0, 10.0), point_mm(20.0, 10.0)),
        ];
        let out = anchored_area(
            &area,
            &anchors,
            scaled(0.45) as f64,
            scaled(0.4) as f64,
            0.5 * PI,
        );
        let (lo, hi) = nudl_geom::bounds_of(&out);
        assert!(
            nudl_geom::unscaled(lo.y) < -0.3,
            "{}",
            nudl_geom::unscaled(lo.y)
        );
        assert!(
            nudl_geom::unscaled(hi.y) > 10.3,
            "{}",
            nudl_geom::unscaled(hi.y)
        );
    }
}
