//! Surface classification: which part of each layer's infill region is a top
//! surface, a bottom surface, a bridge, internal solid or sparse.
//!
//! Follows Bambu Studio's `PrintObject::prepare_infill` step by step:
//!
//! 1. `detect_surfaces_type`: per layer, the part of the outline the layer
//!    above does not cover is top, the part the layer below does not carry is
//!    bottom (a bridge above layer 0), each opened by a tenth of the outer
//!    wall width; the rest is internal. Clipped to the infill region.
//! 2. `discover_vertical_shells` ("ensure vertical shell thickness"): the top
//!    and bottom surfaces of the shell layers above and below are projected
//!    onto the layer, and so is every place where one of those layers has no
//!    infill region (it has walls or nothing there): on a slope this puts
//!    solid infill under and over the walls of the neighbours, so the shell
//!    keeps its thickness. The result is regularized (thin bits dropped,
//!    narrow gaps closed) as Bambu does.
//! 3. `process_external_surfaces`: bridges, bottoms and tops grow into the
//!    solid around them by the wall thickness times √2 and into sparse by one
//!    wall spacing, in waves that stay inside those regions; each bridge gets
//!    the direction that leaves the fewest line ends over air (libslic3r's
//!    `detect_bridging_direction`). Sparse pieces under
//!    `minimum_sparse_infill_area` turn solid.
//! 4. `bridge_over_infill` ([`crate::internal_bridges`]): solid laid over
//!    sparse infill becomes an internal bridge anchored on the sparse lines.
//! 5. Bambu's `group_fills`: internal solid narrower than 6 mm is filled
//!    concentric, and when it sits over sparse infill it is a "Floating
//!    vertical shell".
//!
//! Every per-layer step reads only immutable data of its neighbours, so
//! layers run in parallel.

use nudl_geom::{ExPolygon, ExPolygons, Join, Paths, Point, SCALE, scaled};
use nudl_profile::PrintConfig;
use rayon::prelude::*;

use crate::fill::lightning::Lightning;
use crate::perimeters::{LayerWidths, spacing};

/// libslic3r's `SCALED_EPSILON` (1e-4 mm).
pub(crate) const SCALED_EPSILON: f64 = 100.0;
/// libslic3r's `EPSILON`, mm.
const EPSILON_MM: f64 = 1e-4;
/// Bambu's `NARROW_INFILL_AREA_THRESHOLD`, mm: internal solid that vanishes
/// when shrunk by this is "narrow".
const NARROW_INFILL_AREA_THRESHOLD: f64 = 3.0;

/// A bridge region and the direction its lines run in.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BridgeSurface {
    pub(crate) area: Paths,
    /// Direction of the bridge lines, degrees.
    pub(crate) angle_deg: f64,
    /// Over sparse infill (round threads of the nozzle's diameter) rather
    /// than over air at the bottom of the object.
    pub(crate) internal: bool,
}

/// The infill region of one layer split by kind.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LayerSurfaces {
    pub(crate) top: Paths,
    /// Bottom surface resting on the bed (layer 0).
    pub(crate) bottom: Paths,
    pub(crate) bridges: Vec<BridgeSurface>,
    /// Internal solid filled with lines.
    pub(crate) solid: Paths,
    /// Internal solid narrower than 6 mm: concentric.
    pub(crate) narrow_solid: Paths,
    /// Narrow internal solid over sparse infill: concentric, "Floating
    /// vertical shell".
    pub(crate) floating: Paths,
    pub(crate) sparse: Paths,
    /// The zonal infill's pre-roof zones inside `sparse` (empty for every
    /// other pattern): solid 1 layer above (T-1) and 2 layers above (T-2).
    pub(crate) preroof_t1: Paths,
    pub(crate) preroof_t2: Paths,
}

/// What [`classify`] needs to know about each layer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LayerInfo {
    pub(crate) print_z: f64,
    pub(crate) height: f64,
    /// The fill patterns' origin and the object's extended half size
    /// (units), to redraw the sparse infill bridges anchor on.
    pub(crate) fill_origin: (Point, i64),
}

pub(crate) fn opening(p: &Paths, d: f64) -> Paths {
    if p.is_empty() || d <= 0.0 {
        return p.clone();
    }
    nudl_geom::offset(&nudl_geom::offset(p, -d, Join::Miter), d, Join::Miter)
}

pub(crate) fn closing(p: &Paths, d: f64) -> Paths {
    if p.is_empty() || d <= 0.0 {
        return p.clone();
    }
    nudl_geom::offset(&nudl_geom::offset(p, d, Join::Miter), -d, Join::Miter)
}

fn grow(p: &Paths, d: f64) -> Paths {
    if p.is_empty() {
        return Paths::new();
    }
    nudl_geom::offset(p, d, Join::Miter)
}

/// Step 1 output for one layer.
#[derive(Default)]
struct Detected {
    /// Top and bottom parts of the outline (slices level).
    top_slice: Paths,
    bottom_slice: Paths,
    /// Clipped to the infill region.
    top: Paths,
    bottom: Paths,
    internal: Paths,
}

/// `own` is the region's part of layer `i` (the layer's outline when it
/// has one region); the layers next to it count whole (Bambu's `lslices`).
fn detect(outlines: &[Paths], own: &Paths, fills: &[Paths], i: usize, outer_width: f64) -> Detected {
    let n = outlines.len();
    let outline = own;
    let off = scaled(outer_width) as f64 / 10.0;
    let mut top_slice = if i + 1 < n {
        opening(&nudl_geom::difference(outline, &outlines[i + 1]), off)
    } else {
        outline.clone()
    };
    let bottom_slice = if i > 0 {
        opening(&nudl_geom::difference(outline, &outlines[i - 1]), off)
    } else {
        outline.clone()
    };
    if !top_slice.is_empty() && !bottom_slice.is_empty() {
        top_slice = nudl_geom::difference(&top_slice, &bottom_slice);
    }
    let fill = &fills[i];
    let top = nudl_geom::intersection(fill, &top_slice);
    let bottom = nudl_geom::intersection(fill, &bottom_slice);
    let mut external = top_slice.clone();
    external.extend(bottom_slice.iter().cloned());
    let internal = if external.is_empty() {
        fill.clone()
    } else {
        nudl_geom::difference(fill, &external)
    };
    Detected {
        top_slice,
        bottom_slice,
        top,
        bottom,
        internal,
    }
}

/// The layers whose top surfaces (above, `i+1..top_end`) and bottom
/// surfaces (below, `bottom_start..i`) are projected onto layer `i`, as
/// Bambu's loops count them (shell layers, or the shell thickness).
fn shell_range(i: usize, n: usize, info: &[LayerInfo], cfg: &PrintConfig) -> (usize, usize) {
    let mut top_end = i + 1;
    if cfg.top_shell_layers > 0 {
        let top_layers = cfg.top_shell_layers as usize;
        let z = info[i].print_z;
        while top_end < n
            && (top_end < i + top_layers
                || info[top_end].print_z - z < cfg.top_shell_thickness - EPSILON_MM)
        {
            top_end += 1;
        }
    }
    let mut bottom_start = i;
    if cfg.bottom_shell_layers > 0 {
        let bottom_layers = cfg.bottom_shell_layers as usize;
        let bz = info[i].print_z - info[i].height;
        while bottom_start > 0 {
            let j = bottom_start - 1;
            let jb = info[j].print_z - info[j].height;
            if !(j + bottom_layers > i || bz - jb < cfg.bottom_shell_thickness - EPSILON_MM) {
                break;
            }
            bottom_start = j;
        }
    }
    (bottom_start, top_end)
}

/// Intersections of the fill regions over ranges of layers, in O(1)
/// booleans per query: within blocks as long as the longest range, every
/// layer keeps the intersection from its block's start (prefix) and to its
/// block's end (suffix); a range spans at most 2 blocks.
struct RangeIntersect<'a> {
    fills: &'a [Paths],
    block: usize,
    prefix: Vec<Paths>,
    suffix: Vec<Paths>,
}

fn both(a: &Paths, b: &Paths) -> Paths {
    if a.is_empty() || b.is_empty() {
        Paths::new()
    } else {
        nudl_geom::intersection(a, b)
    }
}

impl<'a> RangeIntersect<'a> {
    fn new(fills: &'a [Paths], block: usize) -> Self {
        let n = fills.len();
        let block = block.max(1);
        let blocks: Vec<(Vec<Paths>, Vec<Paths>)> = (0..n.div_ceil(block))
            .into_par_iter()
            .map(|b| {
                let (lo, hi) = (b * block, ((b + 1) * block).min(n));
                let mut pre: Vec<Paths> = Vec::with_capacity(hi - lo);
                for k in lo..hi {
                    let next = if k == lo {
                        fills[k].clone()
                    } else {
                        both(&pre[k - lo - 1], &fills[k])
                    };
                    pre.push(next);
                }
                let mut suf = vec![Paths::new(); hi - lo];
                for k in (lo..hi).rev() {
                    suf[k - lo] = if k + 1 == hi {
                        fills[k].clone()
                    } else {
                        both(&suf[k - lo + 1], &fills[k])
                    };
                }
                (pre, suf)
            })
            .collect();
        let mut prefix = Vec::with_capacity(n);
        let mut suffix = Vec::with_capacity(n);
        for (p, s) in blocks {
            prefix.extend(p);
            suffix.extend(s);
        }
        Self {
            fills,
            block,
            prefix,
            suffix,
        }
    }

    /// Intersection of `fills[lo..hi]` (a non-empty range).
    fn query(&self, lo: usize, hi: usize) -> Paths {
        let last = hi - 1;
        let block_end = |k: usize| ((k / self.block + 1) * self.block).min(self.fills.len()) - 1;
        if lo / self.block != last / self.block {
            return both(&self.suffix[lo], &self.prefix[last]);
        }
        if lo.is_multiple_of(self.block) {
            return self.prefix[last].clone();
        }
        if last == block_end(lo) {
            return self.suffix[lo].clone();
        }
        let mut acc = self.fills[lo].clone();
        for f in &self.fills[lo + 1..hi] {
            acc = both(&acc, f);
            if acc.is_empty() {
                break;
            }
        }
        acc
    }
}

/// Step 2: Bambu's `discover_vertical_shells` for layer `i`, with `holes`
/// (the fill regions of the shell layers intersected) given. Returns the
/// new internal solid and what stays internal (sparse).
#[allow(clippy::too_many_arguments)]
fn vertical_shells(
    i: usize,
    range: (usize, usize),
    holes: Paths,
    det: &[Detected],
    caches: &[(Paths, Paths)],
    outlines: &[Paths],
    info: &[LayerInfo],
    widths: &[LayerWidths],
) -> (Paths, Paths) {
    let n = det.len();
    let internal = &det[i].internal;
    if internal.is_empty() {
        return (Paths::new(), Paths::new());
    }
    let solid_spacing = scaled(spacing(widths[i].solid, info[i].height)) as f64;
    let (bottom_start, top_end) = range;
    let mut shell = Paths::new();
    for cache in &caches[i + 1..top_end] {
        shell.extend(cache.0.iter().cloned());
    }
    if top_end == i + 1 && top_end < n {
        // No layer projected (a single top layer): anchor over the walls.
        let ext_spacing = scaled(spacing(widths[i].outer, info[i].height)) as f64;
        shell.extend(nudl_geom::intersection(
            &grow(&caches[i].0, ext_spacing),
            &outlines[top_end],
        ));
    }
    for cache in &caches[bottom_start..i] {
        shell.extend(cache.1.iter().cloned());
    }
    if bottom_start == i && i > 0 {
        let ext_spacing = scaled(spacing(widths[i].outer, info[i].height)) as f64;
        shell.extend(nudl_geom::intersection(
            &grow(&caches[i].1, ext_spacing),
            &outlines[i - 1],
        ));
    }

    let mut shell = if shell.is_empty() {
        Paths::new()
    } else {
        nudl_geom::intersection(&nudl_geom::union(&shell), internal)
    };
    let not_holes = if holes.is_empty() {
        internal.clone()
    } else {
        nudl_geom::difference(internal, &holes)
    };
    shell.extend(not_holes);
    if shell.is_empty() {
        return (Paths::new(), internal.clone());
    }

    // Regularize: drop parts narrower than ~0.65 lines, close gaps narrower
    // than ~1.2 lines, and keep a tiny overlap with the neighbours.
    let m = solid_spacing * 1.05;
    let r_thin = 0.5 * 0.65 * m;
    let r_gap = 0.5 * 1.2 * m;
    let r_overlap = 0.2 * m;
    let opened = nudl_geom::offset2_ex(
        &nudl_geom::union_ex(&shell),
        -r_thin,
        r_thin + r_gap,
        Join::Miter,
    );
    let mut regular = nudl_geom::offset_ex(&opened, -(r_gap - r_overlap), Join::Miter);

    // Drop scattered drops on smooth slopes: tiny pieces (or small pieces
    // buried inside the object) that do not cover a whole internal polygon.
    // Both computed only when a small piece needs them.
    let object_volume: std::cell::OnceCell<Paths> = std::cell::OnceCell::new();
    let internal_volume: std::cell::OnceCell<ExPolygons> = std::cell::OnceCell::new();
    let small = m * scaled(1.5) as f64;
    let medium = m * scaled(8.0) as f64;
    regular.retain(|p| {
        let a = p.area();
        if a >= medium {
            return true;
        }
        let buried = || {
            let ov = object_volume.get_or_init(|| {
                if i > 0 && i + 1 < n {
                    nudl_geom::intersection(&outlines[i - 1], &outlines[i + 1])
                } else {
                    Paths::new()
                }
            });
            !ov.is_empty() && nudl_geom::difference(&p.to_paths(), ov).is_empty()
        };
        let droppable = a < small || buried();
        if !droppable {
            return true;
        }
        // Keep it when it covers a whole internal polygon (the polygon count
        // drops); only the internal polygons it touches can change.
        let iv =
            internal_volume.get_or_init(|| nudl_geom::union_ex(&closing(internal, SCALED_EPSILON)));
        let grown = grow(&p.to_paths(), m);
        let (glo, ghi) = nudl_geom::bounds_of(&grown);
        let near: Paths = iv
            .iter()
            .filter(|q| {
                let (lo, hi) = q.bounds();
                !(lo.x > ghi.x || glo.x > hi.x || lo.y > ghi.y || glo.y > hi.y)
            })
            .flat_map(ExPolygon::to_paths)
            .collect();
        if near.is_empty() {
            return false;
        }
        let left = nudl_geom::difference(&near, &grown);
        left.len() < near.len()
    });
    if regular.is_empty() {
        return (Paths::new(), internal.clone());
    }
    let regular = nudl_geom::to_paths(&regular);
    (
        nudl_geom::intersection(internal, &regular),
        nudl_geom::difference(internal, &regular),
    )
}

/// One expansion zone: the region a surface may grow into, and how far.
struct Zone {
    region: ExPolygons,
    distance: f64,
}

/// Bambu's wave expansion (`propagate_waves`): grows `src` into the zone,
/// never leaving it, so it cannot jump across a wall. Done in one step: grow
/// by the full distance inside the zone, and keep only the pieces connected
/// to `src` (what the waves would reach). Returns the part of the zone
/// reached.
fn propagate(src: &Paths, zone: &Paths, distance: f64) -> Paths {
    if src.is_empty() || zone.is_empty() || distance <= 0.0 {
        return Paths::new();
    }
    let mut allowed = zone.clone();
    allowed.extend(src.iter().cloned());
    let grown = nudl_geom::intersection_ex(&grow(src, distance), &allowed);
    // A piece connected to `src` contains some of its vertices.
    let seeds: Vec<Point> = src.iter().filter_map(|r| r.first().copied()).collect();
    let connected: Paths = grown
        .into_iter()
        .filter(|piece| {
            let (lo, hi) = piece.bounds();
            seeds.iter().any(|&p| {
                p.x >= lo.x
                    && p.x <= hi.x
                    && p.y >= lo.y
                    && p.y <= hi.y
                    && nudl_geom::contains(piece, p)
            }) || src.iter().flatten().any(|&p| {
                p.x >= lo.x
                    && p.x <= hi.x
                    && p.y >= lo.y
                    && p.y <= hi.y
                    && nudl_geom::contains(piece, p)
            })
        })
        .flat_map(|p| p.to_paths())
        .collect();
    if connected.is_empty() {
        return Paths::new();
    }
    nudl_geom::intersection(&connected, zone)
}

/// Expands every polygon of `src` into the zones, merges each with what it
/// reached, closes the result and removes it from the zones.
fn expand_merge(src: &Paths, zones: &mut [Zone], closing_radius: f64) -> Paths {
    if src.is_empty() {
        return Paths::new();
    }
    let mut all = src.clone();
    for z in zones.iter() {
        let zp = near(&z.region, src, z.distance);
        all.extend(propagate(src, &zp, z.distance));
    }
    let merged = closing(&nudl_geom::union(&all), closing_radius);
    for z in zones.iter_mut() {
        subtract_near(&mut z.region, &merged);
    }
    merged
}

/// Bounding boxes `a` and `b` (as (min, max)) overlap once `a` grows by `d`.
/// How hard bridging `area` at `angle` (radians) is: the sum of the squared
/// lengths of lines `step` units apart across it (long spans sag most).
fn span_cost(area: &Paths, angle: f64, step: f64) -> f64 {
    if area.is_empty() || step <= 0.0 {
        return 0.0;
    }
    let (sin, cos) = angle.sin_cos();
    let (nx, ny) = (-sin, cos);
    let (dx, dy) = (cos, sin);
    let (mut smin, mut smax, mut tmin, mut tmax) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in area.iter().flatten() {
        let (x, y) = (p.x as f64, p.y as f64);
        smin = smin.min(x * nx + y * ny);
        smax = smax.max(x * nx + y * ny);
        tmin = tmin.min(x * dx + y * dy);
        tmax = tmax.max(x * dx + y * dy);
    }
    let mut lines = Paths::new();
    let mut s = (smin / step).ceil() * step;
    while s <= smax {
        let p = |t: f64| Point::new((s * nx + t * dx).round() as i64, (s * ny + t * dy).round() as i64);
        lines.push(vec![p(tmin - 1000.0), p(tmax + 1000.0)]);
        s += step;
    }
    nudl_geom::clip_polylines(&lines, area)
        .iter()
        .map(|l| {
            let len = nudl_geom::length(l, false) / SCALE;
            len * len
        })
        .sum()
}

fn boxes_touch(a: (Point, Point), b: (Point, Point), d: f64) -> bool {
    let d = d.ceil() as i64;
    !(a.0.x - d > b.1.x || b.0.x > a.1.x + d || a.0.y - d > b.1.y || b.0.y > a.1.y + d)
}

/// The pieces of `zone` within `d` of `src`'s bounding box: the only ones a
/// wave from `src` can reach.
fn near(zone: &ExPolygons, src: &Paths, d: f64) -> Paths {
    let sb = nudl_geom::bounds_of(src);
    zone.iter()
        .filter(|p| boxes_touch(sb, p.bounds(), d))
        .flat_map(ExPolygon::to_paths)
        .collect()
}

/// Removes `cut` from the pieces of `zone` it can touch.
fn subtract_near(zone: &mut ExPolygons, cut: &Paths) {
    if zone.is_empty() || cut.is_empty() {
        return;
    }
    let cb = nudl_geom::bounds_of(cut);
    let (hit, keep): (ExPolygons, ExPolygons) = std::mem::take(zone)
        .into_iter()
        .partition(|p| boxes_touch(cb, p.bounds(), 0.0));
    *zone = keep;
    if !hit.is_empty() {
        zone.extend(nudl_geom::difference_ex(&nudl_geom::to_paths(&hit), cut));
    }
}

/// libslic3r's `detect_bridging_direction`: the direction (radians) for the
/// bridge lines that leaves the least length of `floating` edges across the
/// lines' ends; with no floating edge, the bridge's narrow axis.
fn bridging_direction(floating: &[(Point, Point)], area: &Paths) -> f64 {
    if floating.is_empty() {
        return principal_narrow_axis(area);
    }
    let mut dirs: Vec<(i64, (f64, f64))> = Vec::new();
    for &(a, b) in floating {
        let (dx, dy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
        let len = dx.hypot(dy);
        if len <= 0.0 {
            continue;
        }
        // The edge's normal.
        let nrm = (-dy / len, dx / len);
        let q = (nrm.1.atan2(nrm.0) * 1000.0).ceil() as i64;
        if !dirs.iter().any(|(k, _)| *k == q) {
            dirs.push((q, nrm));
        }
    }
    let mut best = (1.0_f64, 1.0_f64);
    let mut best_cost = f64::MAX;
    for &(_, d) in &dirs {
        let cost: f64 = floating
            .iter()
            .map(|&(a, b)| (((b.x - a.x) as f64) * d.0 + ((b.y - a.y) as f64) * d.1).abs())
            .sum();
        if cost < best_cost {
            best_cost = cost;
            // Perpendicular to the cost direction is the bridge direction.
            best = (d.1, -d.0);
        }
    }
    best.1.atan2(best.0)
}

/// The direction of the smaller principal component of `area` (radians): a
/// bridge anchored all around spans its narrow side.
fn principal_narrow_axis(area: &Paths) -> f64 {
    // Moments over the polygon area (signed, so holes subtract).
    let (mut a, mut cx, mut cy) = (0.0, 0.0, 0.0);
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for path in area {
        let n = path.len();
        for k in 0..n {
            let p = path[k];
            let q = path[(k + 1) % n];
            let (x0, y0) = (p.x as f64 / SCALE, p.y as f64 / SCALE);
            let (x1, y1) = (q.x as f64 / SCALE, q.y as f64 / SCALE);
            let c = x0 * y1 - x1 * y0;
            a += c;
            cx += (x0 + x1) * c;
            cy += (y0 + y1) * c;
            sxx += (x0 * x0 + x0 * x1 + x1 * x1) * c;
            syy += (y0 * y0 + y0 * y1 + y1 * y1) * c;
            sxy += (x0 * y1 + 2.0 * x0 * y0 + 2.0 * x1 * y1 + x1 * y0) * c;
        }
    }
    if a.abs() < 1e-12 {
        return 0.0;
    }
    let area2 = a / 2.0;
    let (mx, my) = (cx / (6.0 * area2), cy / (6.0 * area2));
    let ixx = sxx / 12.0 - area2 * mx * mx;
    let iyy = syy / 12.0 - area2 * my * my;
    let ixy = sxy / 24.0 - area2 * mx * my;
    // Major axis angle; the bridge runs across it (along the minor one).
    let major = 0.5 * (2.0 * ixy).atan2(ixx - iyy);
    major + std::f64::consts::FRAC_PI_2
}

/// Boundary edges of `bridge` that are not within `anchors` (grown by a
/// hair): the edges over air. Long edges are split so partly anchored ones
/// count only their floating part.
fn floating_edges(bridge: &ExPolygon, anchors: &[ExPolygon]) -> Vec<(Point, Point)> {
    let piece = scaled(0.5) as f64;
    let mut out = Vec::new();
    for ring in std::iter::once(&bridge.contour).chain(bridge.holes.iter()) {
        let n = ring.len();
        for k in 0..n {
            let a = ring[k];
            let b = ring[(k + 1) % n];
            let len = nudl_geom::dist(a, b);
            let parts = ((len / piece).ceil() as usize).max(1);
            for s in 0..parts {
                let t0 = s as f64 / parts as f64;
                let t1 = (s + 1) as f64 / parts as f64;
                let lerp = |t: f64| {
                    Point::new(
                        a.x + ((b.x - a.x) as f64 * t).round() as i64,
                        a.y + ((b.y - a.y) as f64 * t).round() as i64,
                    )
                };
                let (p, q) = (lerp(t0), lerp(t1));
                let mid = lerp((t0 + t1) / 2.0);
                if !anchors.iter().any(|an| nudl_geom::contains(an, mid)) {
                    out.push((p, q));
                }
            }
        }
    }
    out
}

/// Step 3: Bambu's `process_external_surfaces` for one layer.
fn external_surfaces(
    i: usize,
    det: &Detected,
    solid: Paths,
    sparse: Paths,
    w: &LayerWidths,
    height: f64,
    cfg: &PrintConfig,
) -> LayerSurfaces {
    let ext_spacing = scaled(spacing(w.outer, height)) as f64;
    let inner_spacing = scaled(spacing(w.inner, height)) as f64;
    let solid_spacing = scaled(spacing(w.solid, height)) as f64;
    let (shell_width, expansion_min) = if cfg.wall_loops > 0 {
        (
            0.5 * scaled(w.outer) as f64
                + ext_spacing
                + inner_spacing * f64::from(cfg.wall_loops - 1),
            inner_spacing,
        )
    } else {
        (SCALED_EPSILON, SCALED_EPSILON)
    };
    let expansion_top = shell_width * std::f64::consts::SQRT_2;
    let closing_radius = 0.55 * 0.65 * 1.05 * solid_spacing;

    let mut zones = vec![
        Zone {
            region: nudl_geom::union_ex(&solid),
            distance: expansion_top,
        },
        Zone {
            region: nudl_geom::union_ex(&sparse),
            distance: expansion_min,
        },
        Zone {
            region: nudl_geom::union_ex(&det.top),
            distance: expansion_top,
        },
    ];

    // Bridges (bottoms above layer 0), each with its own direction.
    let mut bridges = Vec::new();
    if i > 0 && !det.bottom.is_empty() {
        let pieces = nudl_geom::union_ex(&det.bottom);
        // Each bridge with its expansion into the zones and its direction.
        struct Piece {
            grown: Paths,
            expansion: Paths,
            bounds: (Point, Point),
            angle: f64,
        }
        let mut found: Vec<Piece> = Vec::with_capacity(pieces.len());
        for piece in &pieces {
            let src = piece.to_paths();
            let mut grown = src.clone();
            let mut expansion = Paths::new();
            let mut anchors: ExPolygons = Vec::new();
            let sb = nudl_geom::bounds_of(&src);
            for z in &zones {
                let zp = near(&z.region, &src, z.distance);
                let reached = propagate(&src, &zp, z.distance);
                if reached.is_empty() {
                    continue;
                }
                // Whole zone pieces the bridge reached anchor it.
                for zpiece in &z.region {
                    if boxes_touch(sb, zpiece.bounds(), z.distance)
                        && !nudl_geom::intersection(&zpiece.to_paths(), &reached).is_empty()
                    {
                        anchors.push(zpiece.clone());
                    }
                }
                expansion.extend(reached.iter().cloned());
                grown.extend(reached);
            }
            let anchors_grown = nudl_geom::offset_ex(&anchors, SCALED_EPSILON, Join::Miter);
            let edges = floating_edges(piece, &anchors_grown);
            let angle = bridging_direction(&edges, &src);
            let bounds = nudl_geom::bounds_of(&grown);
            found.push(Piece {
                grown,
                expansion,
                bounds,
                angle,
            });
        }
        // Bambu's `merge_bridges`: bridges whose anchors overlap become one
        // surface with the direction of the first of them (the lowest id).
        let mut group: Vec<usize> = (0..found.len()).collect();
        fn root(group: &mut [usize], mut i: usize) -> usize {
            while group[i] != i {
                group[i] = group[group[i]];
                i = group[i];
            }
            i
        }
        for a in 0..found.len() {
            for b in a + 1..found.len() {
                let (pa, pb) = (&found[a], &found[b]);
                if pa.expansion.is_empty()
                    || pb.expansion.is_empty()
                    || !boxes_touch(pa.bounds, pb.bounds, 0.0)
                    || nudl_geom::intersection(&pa.expansion, &pb.expansion).is_empty()
                {
                    continue;
                }
                let (ra, rb) = (root(&mut group, a), root(&mut group, b));
                if ra < rb {
                    group[rb] = ra;
                } else {
                    group[ra] = rb;
                }
            }
        }
        let mut taken = Paths::new();
        for head in 0..found.len() {
            if root(&mut group, head) != head {
                continue;
            }
            let mut acc = Paths::new();
            let mut members = Vec::new();
            for (k, f) in found.iter().enumerate().skip(head) {
                if root(&mut group, k) == head {
                    acc.extend(f.grown.iter().cloned());
                    members.push(k);
                }
            }
            // Bambu keeps the first bridge's direction (`//FIXME try to be
            // smart and pick the best bridging angle for all?`): of the
            // members' directions, take the one with the shortest spans
            // over the bridged area.
            let angle = if members.len() < 2 {
                found[head].angle
            } else {
                let spans = nudl_geom::to_paths(&pieces.iter().enumerate().filter(|(k, _)| members.contains(k)).map(|(_, p)| p.clone()).collect::<Vec<_>>());
                let mut best = (found[head].angle, f64::MAX);
                for &k in &members {
                    let cost = span_cost(&spans, found[k].angle, solid_spacing);
                    if cost < best.1 - 1e-9 {
                        best = (found[k].angle, cost);
                    }
                }
                best.0
            };
            let mut area = closing(&nudl_geom::union(&acc), closing_radius);
            if !taken.is_empty() {
                area = nudl_geom::difference(&area, &taken);
            }
            if area.is_empty() {
                continue;
            }
            taken.extend(area.iter().cloned());
            bridges.push(BridgeSurface {
                area,
                angle_deg: angle.to_degrees(),
                internal: false,
            });
        }
        for z in &mut zones {
            subtract_near(&mut z.region, &taken);
        }
    }

    // What is left of the top zone is the top surface; it no longer is a
    // zone for the bottoms and tops to grow into.
    let top_src = nudl_geom::to_paths(&zones.pop().map(|z| z.region).unwrap_or_default());
    zones[0].distance = expansion_top;
    let bottom = if i == 0 {
        expand_merge(&det.bottom, &mut zones, closing_radius)
    } else {
        Paths::new()
    };
    let top = expand_merge(&top_src, &mut zones, closing_radius);

    let [solid_zone, sparse_zone] = <[Zone; 2]>::try_from(zones).unwrap_or_else(|_| {
        [
            Zone {
                region: Vec::new(),
                distance: 0.0,
            },
            Zone {
                region: Vec::new(),
                distance: 0.0,
            },
        ]
    });
    let mut solid = nudl_geom::to_paths(&solid_zone.region);
    let mut sparse = Paths::new();
    let min_area = cfg.minimum_sparse_infill_area * SCALE * SCALE;
    for piece in sparse_zone.region {
        if cfg.sparse_infill_density >= 0.9999 || piece.area() <= min_area {
            solid.extend(piece.to_paths());
        } else if cfg.sparse_infill_density > 0.0 {
            sparse.extend(piece.to_paths());
        }
    }
    LayerSurfaces {
        top,
        bottom,
        bridges,
        solid: nudl_geom::union(&solid),
        narrow_solid: Paths::new(),
        floating: Paths::new(),
        sparse,
        preroof_t1: Paths::new(),
        preroof_t2: Paths::new(),
    }
}

/// Step 5: Bambu's narrow internal solid detection.
fn split_narrow(layer: &mut LayerSurfaces, lower_sparse: &Paths, cfg: &PrintConfig) {
    if !cfg.detect_narrow_internal_solid_infill || layer.solid.is_empty() {
        return;
    }
    let shrink = scaled(NARROW_INFILL_AREA_THRESHOLD) as f64;
    let mut wide = Paths::new();
    let mut narrow = Paths::new();
    let mut floating = Paths::new();
    for piece in nudl_geom::union_ex(&layer.solid) {
        let pp = piece.to_paths();
        // A piece whose bounding box is narrower than 2 x 3 mm is narrow
        // without shrinking it.
        let (lo, hi) = piece.bounds();
        let boxed_narrow = ((hi.x - lo.x).min(hi.y - lo.y) as f64) < 2.0 * shrink;
        if !boxed_narrow && !nudl_geom::offset(&pp, -shrink, Join::Miter).is_empty() {
            wide.extend(pp);
            continue;
        }
        let over_sparse = cfg.detect_floating_vertical_shell
            && !lower_sparse.is_empty()
            && !nudl_geom::intersection(&grow(&pp, SCALED_EPSILON), lower_sparse).is_empty();
        if over_sparse {
            floating.extend(pp);
        } else {
            narrow.extend(pp);
        }
    }
    layer.solid = wide;
    layer.narrow_solid = narrow;
    layer.floating = floating;
}

/// Classifies every layer. `outlines[i]` is layer i's outline and `fills[i]`
/// its infill region (inside the walls), both as non-zero paths. With
/// lightning infill the trees come too (`objects`: the fill origins).
pub(crate) fn classify(
    outlines: &[Paths],
    fills: &[Paths],
    info: &[LayerInfo],
    widths: &[LayerWidths],
    cfg: &PrintConfig,
    objects: &[(Point, i64)],
) -> (Vec<LayerSurfaces>, Option<Lightning>) {
    let n = outlines.len();
    let det: Vec<Detected> = (0..n)
        .into_par_iter()
        .map(|i| detect(outlines, &outlines[i], fills, i, widths[i].outer))
        .collect();
    finish(outlines, fills, info, widths, cfg, det, None, objects)
}

/// One print region for [`classify_regions`]: its part of each layer
/// (`own`), its infill area (`fills`), line widths and settings.
pub(crate) struct RegionLayers<'a> {
    pub(crate) own: &'a [Paths],
    pub(crate) fills: &'a [Paths],
    pub(crate) widths: &'a [LayerWidths],
    pub(crate) cfg: &'a PrintConfig,
}

/// The vertical shells' inputs shared by every region when there are
/// several (Bambu's `top_bottom_surfaces_all_regions`).
struct Shared<'a> {
    /// Per layer: every region's top and bottom surfaces, grown.
    caches: &'a [(Paths, Paths)],
    /// Per layer: every region's infill area and the layer's outline
    /// inside the thickest walls (`cache.holes`).
    holes: &'a [Paths],
    ranges: Option<&'a RangeIntersect<'a>>,
}

/// [`classify`] for a layer stack split into print regions (Bambu's
/// `PrintObject::prepare_infill` over `num_printing_regions() > 1`): each
/// region's top and bottom are what of it the whole layers above and below
/// do not cover, and the vertical shells see every region's surfaces.
/// `multi` is where the objects with several regions are (`None`: the whole
/// plate): Bambu decides per object, and an object with one region keeps
/// the one-region vertical shells.
pub(crate) fn classify_regions(
    outlines: &[Paths],
    regions: &[RegionLayers<'_>],
    info: &[LayerInfo],
    multi: Option<&Paths>,
    objects: &[(Point, i64)],
) -> Vec<(Vec<LayerSurfaces>, Option<Lightning>)> {
    let n = outlines.len();
    let dets: Vec<Vec<Detected>> = regions
        .iter()
        .map(|r| {
            (0..n)
                .into_par_iter()
                .map(|i| {
                    if r.own[i].is_empty() {
                        Detected::default()
                    } else {
                        detect(outlines, &r.own[i], r.fills, i, r.widths[i].outer)
                    }
                })
                .collect()
        })
        .collect();
    // `discover_vertical_shells`' cache over all regions.
    let caches: Vec<(Paths, Paths)> = (0..n)
        .into_par_iter()
        .map(|i| {
            let (mut top, mut bottom) = (Paths::new(), Paths::new());
            let (mut tops, mut bottoms) = (0, 0);
            for (r, det) in regions.iter().zip(&dets) {
                let e = 0.05 * scaled(spacing(r.widths[i].solid, info[i].height)) as f64;
                if !det[i].top_slice.is_empty() {
                    top.extend(grow(&det[i].top_slice, e));
                    tops += 1;
                }
                if !det[i].bottom_slice.is_empty() {
                    bottom.extend(grow(&det[i].bottom_slice, e));
                    bottoms += 1;
                }
            }
            // One region's offset is already united.
            let u = |p: Paths, n: usize| if n < 2 { p } else { nudl_geom::union(&p) };
            (u(top, tops), u(bottom, bottoms))
        })
        .collect();
    let holes: Vec<Paths> = (0..n)
        .into_par_iter()
        .map(|i| {
            let mut holes = Paths::new();
            let mut parts = 0;
            let mut perimeter_offset = 0.0f64;
            let mut min_spacing = f64::MAX;
            for r in regions {
                let w = &r.widths[i];
                if r.cfg.wall_loops > 0 {
                    let ext_w = scaled(w.outer) as f64;
                    let ext_sp = scaled(spacing(w.outer, info[i].height)) as f64;
                    let sp = scaled(spacing(w.inner, info[i].height)) as f64;
                    perimeter_offset = perimeter_offset.max(0.5 * (ext_w + ext_sp) + f64::from(r.cfg.wall_loops - 1) * sp);
                    min_spacing = min_spacing.min(ext_sp.min(sp));
                }
                if !r.fills[i].is_empty() {
                    holes.extend(r.fills[i].iter().cloned());
                    parts += 1;
                }
            }
            let outline = match multi {
                Some(m) if !outlines[i].is_empty() => &nudl_geom::intersection(&outlines[i], m),
                _ => &outlines[i],
            };
            if perimeter_offset > 0.0 && !outline.is_empty() {
                let grown = nudl_geom::offset(outline, 0.3 * min_spacing, Join::Miter);
                let shrunk = nudl_geom::offset(&grown, -perimeter_offset - 0.3 * min_spacing, Join::Miter);
                if !shrunk.is_empty() {
                    holes.extend(shrunk);
                    parts += 1;
                }
            }
            if parts < 2 { holes } else { nudl_geom::union(&holes) }
        })
        .collect();
    let longest = regions
        .iter()
        .flat_map(|r| (0..n).map(move |i| shell_range(i, n, info, r.cfg)))
        .map(|(lo, hi)| hi - lo)
        .max()
        .unwrap_or(1);
    let enabled = regions.iter().any(|r| r.cfg.ensure_vertical_shell_thickness == "enabled");
    let ranges = enabled.then(|| RangeIntersect::new(&holes, longest));
    regions
        .iter()
        .zip(dets)
        .map(|(r, det)| {
            let shared = Shared {
                caches: &caches,
                holes: &holes,
                ranges: ranges.as_ref(),
            };
            finish(outlines, r.fills, info, r.widths, r.cfg, det, Some(&shared), objects)
        })
        .collect()
}

/// Steps 2 to 5 of [`classify`] for one region, from its detected surfaces.
#[allow(clippy::too_many_arguments)]
fn finish(
    outlines: &[Paths],
    fills: &[Paths],
    info: &[LayerInfo],
    widths: &[LayerWidths],
    cfg: &PrintConfig,
    det: Vec<Detected>,
    shared: Option<&Shared<'_>>,
    objects: &[(Point, i64)],
) -> (Vec<LayerSurfaces>, Option<Lightning>) {
    let n = outlines.len();
    let shells: Vec<(Paths, Paths)> = if let Some(sh) = shared {
        if cfg.top_shell_layers == 0 && cfg.bottom_shell_layers == 0 {
            det.iter().map(|d| (Paths::new(), d.internal.clone())).collect()
        } else {
            let partial = cfg.ensure_vertical_shell_thickness != "enabled";
            (0..n)
                .into_par_iter()
                .map(|i| {
                    if det[i].internal.is_empty() {
                        return (Paths::new(), Paths::new());
                    }
                    let range = shell_range(i, n, info, cfg);
                    let h = match (partial, sh.ranges) {
                        (false, Some(r)) => r.query(range.0, range.1),
                        _ => sh.holes[i].clone(),
                    };
                    vertical_shells(i, range, h, &det, sh.caches, outlines, info, widths)
                })
                .collect()
        }
    } else if cfg.top_shell_layers == 0 && cfg.bottom_shell_layers == 0 {
        det.iter()
            .map(|d| (Paths::new(), d.internal.clone()))
            .collect()
    } else {
        let caches: Vec<(Paths, Paths)> = (0..n)
            .into_par_iter()
            .map(|i| {
                let e = 0.05 * scaled(spacing(widths[i].solid, info[i].height)) as f64;
                (grow(&det[i].top_slice, e), grow(&det[i].bottom_slice, e))
            })
            .collect();
        let ranges: Vec<(usize, usize)> = (0..n).map(|i| shell_range(i, n, info, cfg)).collect();
        let partial = cfg.ensure_vertical_shell_thickness != "enabled";
        let longest = ranges.iter().map(|(lo, hi)| hi - lo).max().unwrap_or(1);
        let holes = (!partial).then(|| RangeIntersect::new(fills, longest));
        (0..n)
            .into_par_iter()
            .map(|i| {
                if det[i].internal.is_empty() {
                    return (Paths::new(), Paths::new());
                }
                let (lo, hi) = ranges[i];
                let h = match &holes {
                    Some(r) => r.query(lo, hi),
                    None => fills[i].clone(),
                };
                vertical_shells(i, ranges[i], h, &det, &caches, outlines, info, widths)
            })
            .collect()
    };

    let layers: Vec<LayerSurfaces> = det
        .par_iter()
        .zip(shells)
        .enumerate()
        .map(|(i, (d, (solid, sparse)))| {
            if fills[i].is_empty() {
                return LayerSurfaces::default();
            }
            external_surfaces(i, d, solid, sparse, &widths[i], info[i].height, cfg)
        })
        .collect();

    let (mut layers, lightning) = crate::internal_bridges::bridge_over_infill(layers, fills, info, widths, cfg, objects);

    let lower_sparse: Vec<Paths> = (0..n)
        .map(|i| {
            if i == 0 {
                Paths::new()
            } else {
                layers[i - 1].sparse.clone()
            }
        })
        .collect();
    layers
        .par_iter_mut()
        .zip(lower_sparse.par_iter())
        .for_each(|(layer, below)| split_narrow(layer, below, cfg));
    if crate::fill::effective_sparse_pattern(&cfg.sparse_infill_pattern) == crate::fill::zonal::PATTERN && cfg.sparse_infill_density < 0.9999 {
        let solid: Vec<Paths> = layers.par_iter().map(crate::internal_bridges::non_sparse).collect();
        let none = Paths::new();
        let zones: Vec<(Paths, Paths)> = (0..n)
            .into_par_iter()
            .map(|i| crate::fill::zonal::zones(&layers[i].sparse, solid.get(i + 1).unwrap_or(&none), solid.get(i + 2).unwrap_or(&none)))
            .collect();
        for (layer, (t1, t2)) in layers.iter_mut().zip(zones) {
            layer.preroof_t1 = t1;
            layer.preroof_t2 = t2;
        }
    }
    (layers, lightning)
}

/// The zonal pre-roof zones of layer `i` (see [`crate::fill::zonal::zones`]).
pub(crate) fn preroof_zones(layers: &[LayerSurfaces], i: usize) -> (Paths, Paths) {
    let above = |k: usize| layers.get(i + k).map(crate::internal_bridges::non_sparse).unwrap_or_default();
    crate::fill::zonal::zones(&layers[i].sparse, &above(1), &above(2))
}

/// Total area of `p`, mm² (for tests and diagnostics).
#[cfg(test)]
pub(crate) fn area_mm2(p: &Paths) -> f64 {
    p.iter().map(nudl_geom::area).sum::<f64>() / (SCALE * SCALE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    #[test]
    fn a_bridge_between_two_anchors_spans_the_gap() {
        // A 20 x 4 mm bridge anchored on its short ends: the floating edges
        // are the long sides, so the lines run along x (0°) between anchors.
        let bridge = ExPolygon {
            contour: vec![
                point_mm(0.0, 0.0),
                point_mm(20.0, 0.0),
                point_mm(20.0, 4.0),
                point_mm(0.0, 4.0),
            ],
            holes: Vec::new(),
        };
        let left = nudl_geom::union_ex(&vec![vec![
            point_mm(-5.0, -1.0),
            point_mm(0.0, -1.0),
            point_mm(0.0, 5.0),
            point_mm(-5.0, 5.0),
        ]]);
        let right = nudl_geom::union_ex(&vec![vec![
            point_mm(20.0, -1.0),
            point_mm(25.0, -1.0),
            point_mm(25.0, 5.0),
            point_mm(20.0, 5.0),
        ]]);
        let mut anchors = left;
        anchors.extend(right);
        let anchors = nudl_geom::offset_ex(&anchors, SCALED_EPSILON, Join::Miter);
        let edges = floating_edges(&bridge, &anchors);
        let a = bridging_direction(&edges, &bridge.to_paths())
            .to_degrees()
            .rem_euclid(180.0);
        assert!(a < 1.0 || a > 179.0, "angle {a}");
    }

    #[test]
    fn an_unanchored_strip_bridges_its_narrow_side() {
        let area = vec![vec![
            point_mm(0.0, 0.0),
            point_mm(20.0, 0.0),
            point_mm(20.0, 4.0),
            point_mm(0.0, 4.0),
        ]];
        let a = principal_narrow_axis(&area).to_degrees().rem_euclid(180.0);
        assert!((a - 90.0).abs() < 1.0, "angle {a}");
        assert!((area_mm2(&area) - 80.0).abs() < 1e-6);
    }
}
