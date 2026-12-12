//! Arachne: variable-width walls (`wall_generator = arachne`), ported from
//! Bambu Studio 02.07.01.62 (`libslic3r/Arachne`, itself from CuraEngine,
//! AGPLv3) and `PerimeterGenerator::process_arachne`.
//!
//! - `voronoi`: the segment Voronoi diagram (boostvoronoi, the Rust port of
//!   the Boost.Polygon sweep Bambu uses) with Bambu's repair by rotation.
//! - `skeletal`: `SkeletalTrapezoidation` (the medial-axis graph, bead
//!   counts, transitions, junctions).
//! - `beading`: the beading strategy chain.
//! - `wall_toolpaths`: `WallToolPaths` (outline preparation and clean-up).
//! - this module: `process_arachne` (one wall on top, the wall order, the
//!   infill region) and the split of variable-width lines into paths of one
//!   width each (`thick_polyline_to_multi_path`), which the G-code writer
//!   prints with a `; LINE_WIDTH` per change, as Bambu does.
//!
//! An island whose Voronoi diagram cannot be built falls back to classic
//! walls (`None` from [`island_walls`]).

mod beading;
pub(crate) mod geom;
mod lines;
mod skeletal;
pub(crate) mod voronoi;
mod wall_toolpaths;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, scaled};
use nudl_profile::{PrintConfig, WallSequence};

use crate::perimeters::{INSET_OVERLAP_TOLERANCE, IslandWalls, LayerWidths, Neighbours, WallLoop, spacing};
use crate::toolpath::{ExtrusionPath, Role};
use geom::P;
use lines::ExtrusionLine;
use wall_toolpaths::WallParams;

/// One Arachne wall line, in print order.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ArachneWall {
    /// Centreline, nm. A closed wall does not repeat its first point.
    pub(crate) points: Path,
    /// Line spacing at each point, nm (Arachne's bead widths; the extruded
    /// width is the spacing plus the rounded sides, see [`flow_width`]).
    pub(crate) spacings: Vec<i64>,
    pub(crate) closed: bool,
    /// 0 is the outer wall.
    pub(crate) inset: usize,
}

/// The Arachne walls of one island, with the region left for infill, or
/// `None` when Arachne cannot handle it.
pub(crate) fn island_walls(
    island: &ExPolygon,
    height: f64,
    widths: &LayerWidths,
    cfg: &PrintConfig,
    nb: Neighbours<'_>,
    first_layer: bool,
) -> Option<IslandWalls> {
    let a = &cfg.arachne;
    let nozzle = cfg.nozzle_diameter;
    let params = WallParams {
        min_bead_width: scaled(a.min_bead_width * 0.01 * nozzle),
        min_feature_size: scaled(a.min_feature_size * 0.01 * nozzle),
        wall_transition_length: scaled(a.wall_transition_length * 0.01 * nozzle),
        wall_transition_angle: a.wall_transition_angle,
        wall_transition_filter_deviation: scaled(a.wall_transition_filter_deviation * 0.01 * nozzle),
        wall_distribution_count: a.wall_distribution_count,
    };
    let ext_width = scaled(widths.outer);
    let ext_spacing = scaled(spacing(widths.outer, height));
    let perimeter_width = scaled(widths.inner);
    let perimeter_spacing = scaled(spacing(widths.inner, height));
    let ext_spacing2 = scaled(0.5 * (spacing(widths.outer, height) + spacing(widths.inner, height)));
    let solid_infill_spacing = scaled(spacing(widths.solid, height));
    let loop_number = cfg.wall_loops as i64 - 1;
    // Bambu simplifies less with arc fitting on, so arcs still fit, but not
    // with fuzzy skin set to anything but `none` (`disabled_fuzzy` too).
    let resolution = scaled(cfg.resolution) as f64;
    let fine = cfg.arachne.arc_fitting && cfg.fuzzy_skin.kind == "none";
    let simplify_resolution = if fine { 0.2 * resolution } else { resolution };

    let simplified = simplify_ex(std::slice::from_ref(island), simplify_resolution);
    let last = nudl_geom::offset_ex(
        &simplified,
        -(ext_width as f64 / 2.0 - ext_spacing as f64 / 2.0),
        Join::Miter,
    );
    let last_p = nudl_geom::to_paths(&last);

    let mut total: Vec<Vec<ExtrusionLine>> = Vec::new();
    let infill_contour: ExPolygons;
    if loop_number >= 0 {
        let one_wall_first_layer = a.only_one_wall_first_layer && first_layer;
        let by_top_most = cfg.only_one_wall_top && nb.upper.is_none();
        let by_top = cfg.only_one_wall_top && nb.upper.is_some();
        let is_one_wall = loop_number == 0 || one_wall_first_layer || by_top_most;
        let mut separate = !is_one_wall && by_top;
        let mut first_perimeters = Vec::new();
        let mut infill_by_one: ExPolygons = Vec::new();
        let mut top: ExPolygons = Vec::new();
        if separate {
            let one = wall_toolpaths::generate(&last_p, ext_spacing, perimeter_spacing, 1, 0, height, &params)?;
            first_perimeters = one.toolpaths;
            infill_by_one = nudl_geom::union_ex(&one.inner_contour);
            let by_one = nudl_geom::to_paths(&infill_by_one);
            let upper = nb.upper.cloned().unwrap_or_default();
            top = nudl_geom::difference_ex(&by_one, &upper);
            let lower = nb.lower.cloned().unwrap_or_default();
            let top_p = nudl_geom::to_paths(&top);
            let bottom = nudl_geom::difference_ex(&top_p, &lower);
            top = nudl_geom::difference_ex(&top_p, &nudl_geom::to_paths(&bottom));
            separate = should_enable_top_one_wall(&last, &mut top, ext_spacing, perimeter_width, cfg);
        }
        if separate {
            total = first_perimeters;
            let mut contour = infill_by_one.clone();
            if loop_number > 0 {
                let rest = nudl_geom::difference_ex(&nudl_geom::to_paths(&infill_by_one), &nudl_geom::to_paths(&top));
                let new = wall_toolpaths::generate(
                    &nudl_geom::to_paths(&rest),
                    perimeter_spacing,
                    perimeter_spacing,
                    loop_number as usize,
                    0,
                    height,
                    &params,
                )?;
                for mut inset in new.toolpaths {
                    if inset.is_empty() {
                        continue;
                    }
                    for l in &mut inset {
                        l.inset_idx += 1;
                    }
                    total.push(inset);
                }
                let mut both = nudl_geom::to_paths(&nudl_geom::union_ex(&new.inner_contour));
                both.extend(nudl_geom::to_paths(&top));
                let joined = nudl_geom::to_paths(&nudl_geom::union_ex(&both));
                contour = nudl_geom::intersection_ex(&joined, &nudl_geom::to_paths(&infill_by_one));
            }
            infill_contour = contour;
        } else {
            let n = if is_one_wall { 1 } else { (loop_number + 1) as usize };
            let w = wall_toolpaths::generate(&last_p, ext_spacing, perimeter_spacing, n, 0, height, &params)?;
            total = w.toolpaths;
            infill_contour = nudl_geom::union_ex(&w.inner_contour);
        }
    } else {
        infill_contour = last.clone();
    }

    // `wall_sequence`: inner-outer-inner walls go outer first (then the
    // reorder below), except on the first layer.
    let outer_first = match cfg.wall_sequence {
        WallSequence::OuterInner => true,
        WallSequence::InnerOuterInner => !first_layer,
        WallSequence::InnerOuter => false,
    };
    let all: Vec<ExtrusionLine> = if outer_first {
        total.iter().flatten().cloned().collect()
    } else {
        total.iter().rev().flatten().cloned().collect()
    };
    let mut ordered = order_walls(all, outer_first);
    if cfg.wall_sequence == WallSequence::InnerOuterInner {
        inner_outer_inner(&mut ordered);
    }
    let arachne: Vec<ArachneWall> = ordered
        .into_iter()
        .filter(|l| l.junctions.len() >= 2)
        .map(|l| to_wall(&l))
        .collect();

    // `add_infill_contour_for_arachne`.
    let sp = if total.len() == 1 { ext_spacing2 } else { perimeter_spacing };
    let mut contour = infill_contour;
    if nudl_geom::offset_ex(&contour, -(sp as f64) / 2.0, Join::Miter).is_empty() {
        contour.clear();
    }
    let min = solid_infill_spacing as f64 * (1.0 - INSET_OVERLAP_TOLERANCE);
    let simplified = nudl_geom::union_ex(&nudl_geom::to_paths(&simplify_ex(&contour, resolution)));
    let fill_base = if cfg.wall_loops == 0 {
        vec![island.clone()]
    } else {
        nudl_geom::offset2_ex(&simplified, -min / 2.0, min / 2.0, Join::Miter)
    };

    // The closed walls, for the seam placer (it reads `loops`).
    let loops = arachne
        .iter()
        .filter(|w: &&ArachneWall| w.closed && w.points.len() >= 3)
        .map(|w| WallLoop {
            path: w.points.clone(),
            depth: w.inset,
            width: flow_width(w.spacings.iter().copied().max().unwrap_or(0), height),
        })
        .collect();
    Some(IslandWalls {
        outline: island.clone(),
        loops,
        fill_base,
        gap_fill: Vec::new(),
        arachne,
        overhang_degrees: true,
    })
}

/// `ExPolygon::simplify_p`: Douglas-Peucker on every ring.
fn simplify_ex(polys: &[ExPolygon], tol: f64) -> ExPolygons {
    polys
        .iter()
        .filter_map(|p| {
            let contour = nudl_geom::douglas_peucker_closed(&p.contour, tol);
            if contour.len() < 3 {
                return None;
            }
            let holes = p
                .holes
                .iter()
                .map(|h| nudl_geom::douglas_peucker_closed(h, tol))
                .filter(|h| h.len() >= 3)
                .collect();
            Some(ExPolygon { contour, holes })
        })
        .collect()
}

/// `PerimeterGenerator::should_enable_top_one_wall`.
fn should_enable_top_one_wall(
    original: &ExPolygons,
    top: &mut ExPolygons,
    ext_spacing: i64,
    perimeter_width: i64,
    cfg: &PrintConfig,
) -> bool {
    let min_width = cfg.top_area_threshold * (ext_spacing as f64 / 2.0).max(perimeter_width as f64 / 2.0);
    let shrunk = nudl_geom::offset_ex(top, -min_width, Join::Miter);
    let shrunk_area = nudl_geom::total_area(&shrunk);
    let original_area = nudl_geom::total_area(original);
    if shrunk_area / (original_area + 1e-4) < 0.1 || original_area < 1e12 {
        top.clear();
    } else {
        *top = nudl_geom::offset_ex(&shrunk, min_width + perimeter_width as f64, Join::Miter);
    }
    !top.is_empty()
}

fn to_wall(l: &ExtrusionLine) -> ArachneWall {
    let mut js = l.junctions.clone();
    if l.is_closed {
        // Bambu turns contours counter-clockwise and holes clockwise; Arachne
        // emits both the other way round.
        js.reverse();
        if js.len() > 1 && js[0].p == js[js.len() - 1].p {
            js.pop();
        }
    }
    ArachneWall {
        points: js.iter().map(|j| j.p.to_clipper()).collect(),
        spacings: js.iter().map(|j| j.w).collect(),
        closed: l.is_closed,
        inset: l.inset_idx,
    }
}

/// The print order of an island's walls (`process_arachne`): a nearest-first
/// walk that respects `WallToolPaths::getRegionOrder` (inner walls before
/// the wall outside them, or after it with `outer_first`; odd lines after
/// their enclosing walls). `all` is innermost inset first, or outermost
/// with `outer_first`.
fn order_walls(all: Vec<ExtrusionLine>, outer_first: bool) -> Vec<ExtrusionLine> {
    let n = all.len();
    if n == 0 {
        return all;
    }
    let constraints = region_order(&all, outer_first);
    let mut blocked = vec![0usize; n];
    let mut blocking: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (before, after) in constraints {
        blocked[after] += 1;
        blocking[before].push(after);
    }
    let mut processed = vec![false; n];
    let mut order = Vec::with_capacity(n);
    let mut current = all[0].junctions.first().map_or(P::default(), |j| j.p);
    while order.len() < n {
        let mut available: Vec<usize> = (0..n).filter(|&c| !processed[c] && blocked[c] == 0).collect();
        if available.is_empty() {
            // A cycle in the constraints: take the first left.
            available = (0..n).filter(|&c| !processed[c]).take(1).collect();
        }
        available.sort_by_key(|&c| all[c].is_closed);
        let mut best = available[0];
        let mut best_d = f64::MAX;
        let mut is_best_closed = false;
        for &c in &available {
            let path = &all[c];
            let Some(first) = path.junctions.first() else {
                if best_d == f64::MAX {
                    best = c;
                    is_best_closed = path.is_closed;
                }
                continue;
            };
            let d = ((current - first.p).sq() as f64).sqrt();
            if d < best_d && (path.is_closed || best_d != f64::MAX || !is_best_closed) {
                best = c;
                best_d = d;
                is_best_closed = path.is_closed;
            }
        }
        processed[best] = true;
        for &u in &blocking[best] {
            blocked[u] = blocked[u].saturating_sub(1);
        }
        let p = &all[best];
        if let (Some(f), Some(l)) = (p.junctions.first(), p.junctions.last()) {
            current = if p.is_closed { f.p } else { l.p };
        }
        order.push(best);
    }
    let mut slots: Vec<Option<ExtrusionLine>> = all.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

/// `process_arachne`'s `InnerOuterInner` reorder: from each outer wall on,
/// the first outer wall, the first inset 1 after it and the first inset 2
/// after that become inset 2, outer, inset 1 (only with 3 walls or more).
fn inner_outer_inner(order: &mut [ExtrusionLine]) {
    if order.len() <= 2 {
        return;
    }
    let n = order.len() as i64;
    let mut position = 0i64;
    while position < n {
        let (mut outer, mut first, mut second) = (-1i64, -1i64, -1i64);
        let mut i = position;
        while i < n {
            match order[i as usize].inset_idx {
                0 if outer == -1 => outer = i,
                1 if first == -1 && i > outer && outer != -1 => first = i,
                // Bambu tests `i > first` even before `first` is found.
                2 if second == -1 && i > first && outer != -1 => second = i,
                _ => {}
            }
            if outer > -1 && first > -1 && second > -1 {
                break;
            }
            i += 1;
        }
        if outer > -1 && first > -1 && second > -1 {
            let (o, f, s) = (outer as usize, first as usize, second as usize);
            // [s] <- [f], [f] <- [o], [o] <- old [s].
            order.swap(s, f);
            order.swap(f, o);
        } else {
            break;
        }
        position = i + 1;
    }
}

/// `WallToolPaths::getRegionOrder`: pairs (before, after) of adjacent lines.
fn region_order(lines: &[ExtrusionLine], outer_to_inner: bool) -> HashSet<(usize, usize)> {
    let mut out = HashSet::new();
    let max_w = lines.iter().flat_map(|l| l.junctions.iter().map(|j| j.w)).max().unwrap_or(0);
    if max_w == 0 {
        return out;
    }
    let diagonal_extension = 1.9f32;
    let radius = (max_w as f32 * diagonal_extension) as i64;
    let key = |p: P| (p.x.div_euclid(radius), p.y.div_euclid(radius));
    let mut grid: HashMap<(i64, i64), Vec<(usize, usize)>> = HashMap::new();
    for (li, l) in lines.iter().enumerate() {
        for (ji, j) in l.junctions.iter().enumerate() {
            grid.entry(key(j.p)).or_default().push((li, ji));
        }
    }
    for (li, l) in lines.iter().enumerate() {
        for jh in &l.junctions {
            let (cx, cy) = key(jh.p);
            for gx in cx - 1..=cx + 1 {
                for gy in cy - 1..=cy + 1 {
                    let Some(items) = grid.get(&(gx, gy)) else { continue };
                    for &(ni, nj) in items {
                        if ni == li {
                            continue;
                        }
                        let nl = &lines[ni];
                        let jn = nl.junctions[nj];
                        if (jh.p - jn.p).sq() > radius * radius {
                            continue;
                        }
                        let (hi, ni_idx) = (l.inset_idx, nl.inset_idx);
                        if ni_idx == hi || ni_idx > hi + 1 || hi > ni_idx + 1 {
                            continue;
                        }
                        let reach = ((jh.w + jn.w) / 2) as f32 * diagonal_extension;
                        if !geom::shorter_then(jh.p - jn.p, reach as i64) {
                            continue;
                        }
                        if l.is_odd || nl.is_odd {
                            if l.is_odd && !nl.is_odd && ni_idx < hi {
                                out.insert((ni, li));
                            }
                            if nl.is_odd && !l.is_odd && hi < ni_idx {
                                out.insert((li, ni));
                            }
                        } else if (ni_idx < hi) == outer_to_inner {
                            out.insert((ni, li));
                        } else {
                            out.insert((li, ni));
                        }
                    }
                }
            }
        }
    }
    out
}

/// Extruded width (mm) of a line of `spacing_nm` at `height` (mm): Slic3r's
/// `rounded_rectangle_extrusion_width_from_spacing`.
pub(crate) fn flow_width(spacing_nm: i64, height: f64) -> f64 {
    spacing_nm as f64 / nudl_geom::SCALE + height * (1.0 - std::f64::consts::FRAC_PI_4)
}

/// The walls of one island as paths of one width each, in print order.
/// `seam(points, inner)` returns a closed wall started at its seam (with the
/// seam point inserted when it is not a vertex); a closed wall of one width
/// stays one closed path.
pub(crate) fn wall_paths(walls: &[ArachneWall], height: f64, seam: &dyn Fn(&Path, bool) -> Path) -> Vec<ExtrusionPath> {
    let mut out = Vec::new();
    for w in walls {
        let role = if w.inset == 0 { Role::OuterWall } else { Role::InnerWall };
        let mut pts: Vec<P> = w.points.iter().map(|p| P::from_clipper(*p)).collect();
        let mut sps = w.spacings.clone();
        if w.closed {
            if pts.len() < 3 {
                continue;
            }
            let placed = seam(&w.points, w.inset > 0);
            sps = placed.iter().map(|p| spacing_at(&pts, &w.spacings, P::from_clipper(*p))).collect();
            pts = placed.iter().map(|p| P::from_clipper(*p)).collect();
            if sps.iter().all(|x| (x - sps[0]).abs() <= 100) {
                let width = flow_width(*sps.iter().max().unwrap_or(&0), height);
                out.push(ExtrusionPath {
                    role,
                    points: pts.iter().map(|p| p.to_clipper()).collect(),
                    closed: true,
                    width,
                    height,
                    speed_cap: 0.0,
                });
                continue;
            }
            pts.push(pts[0]);
            sps.push(sps[0]);
        }
        for (points, width) in split_by_width(&pts, &sps, height) {
            out.push(ExtrusionPath {
                role,
                points,
                closed: false,
                width,
                height,
                speed_cap: 0.0,
            });
        }
    }
    out
}

/// The spacing of a closed ring at `p`: its vertex's, or interpolated on
/// the nearest segment (a seam point inserted between vertices).
fn spacing_at(ring: &[P], sps: &[i64], p: P) -> i64 {
    let n = ring.len();
    let mut best = (f64::MAX, sps[0]);
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        if a == p {
            return sps[i];
        }
        let (d, c) = geom::dist_segment_sq(a, b, p);
        if d < best.0 {
            let ab = ((b - a).sq() as f64).sqrt();
            let t = if ab > 0.0 { (((c - a).sq() as f64).sqrt() / ab).clamp(0.0, 1.0) } else { 0.0 };
            let (sa, sb) = (sps[i] as f64, sps[(i + 1) % n] as f64);
            best = (d, (sa + t * (sb - sa)).round() as i64);
        }
    }
    best.1
}

/// `thick_polyline_to_multi_path` (tolerance 0.05 mm, merge tolerance
/// `SCALED_EPSILON`): segments whose ends differ by more than the tolerance
/// are cut into steps; consecutive segments within the merge tolerance share
/// a path. Each segment's width is the larger of its ends'.
fn split_by_width(pts: &[P], sps: &[i64], height: f64) -> Vec<(Path, f64)> {
    const TOLERANCE: f64 = 50_000.0;
    const MERGE: f64 = 100.0;
    const EPS: f64 = 100.0;
    struct L {
        a: P,
        b: P,
        wa: f64,
        wb: f64,
    }
    let mut lines: Vec<L> = pts
        .windows(2)
        .zip(sps.windows(2))
        .map(|(p, w)| L {
            a: p[0],
            b: p[1],
            wa: w[0] as f64,
            wb: w[1] as f64,
        })
        .collect();
    let mut out: Vec<(Path, f64)> = Vec::new();
    let mut cur: Vec<P> = Vec::new();
    let mut cur_w = 0.0f64;
    let mut i = 0usize;
    while i < lines.len() {
        let l = &lines[i];
        let len = ((l.b - l.a).sq() as f64).sqrt();
        if len < EPS {
            if !cur.is_empty() {
                let k = cur.len() - 1;
                cur[k] = l.b;
            } else if i + 1 < lines.len() {
                let a = l.a;
                lines[i + 1].a = a;
            } else if let Some(last) = out.last_mut() {
                let k = last.0.len() - 1;
                last.0[k] = l.b.to_clipper();
            }
            i += 1;
            continue;
        }
        let delta = (l.wa - l.wb).abs();
        if delta > TOLERANCE {
            let segments = (delta / TOLERANCE).ceil() as usize;
            let seg_len = len / segments as f64;
            let (dx, dy) = ((l.b.x - l.a.x) as f64 / len, (l.b.y - l.a.y) as f64 / len);
            let (a, b, wa, wb) = (l.a, l.b, l.wa, l.wb);
            let mut pp = vec![a];
            let mut ww = vec![wa];
            for j in 1..segments {
                let t = j as f64 * seg_len;
                pp.push(P::new((a.x as f64 + dx * t) as i64, (a.y as f64 + dy * t) as i64));
                let w = wa + t * (wb - wa) / len;
                ww.push(w);
                ww.push(w);
            }
            pp.push(b);
            ww.push(wb);
            let new: Vec<L> = (0..segments)
                .map(|j| L {
                    a: pp[j],
                    b: pp[j + 1],
                    wa: ww[2 * j],
                    wb: ww[2 * j + 1],
                })
                .collect();
            lines.splice(i..=i, new);
            continue;
        }
        let w = l.wa.max(l.wb);
        let width = w / nudl_geom::SCALE + height * (1.0 - std::f64::consts::FRAC_PI_4);
        if cur.is_empty() {
            cur.push(l.a);
            cur.push(l.b);
            cur_w = width;
        } else if ((cur_w - width).abs() * nudl_geom::SCALE) <= MERGE {
            cur.push(l.b);
        } else {
            out.push((cur.iter().map(|p| p.to_clipper()).collect(), cur_w));
            cur = Vec::new();
            continue;
        }
        i += 1;
    }
    if cur.len() >= 2 {
        out.push((cur.iter().map(|p| p.to_clipper()).collect(), cur_w));
    }
    out
}
