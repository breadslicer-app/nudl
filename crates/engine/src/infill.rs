//! Infill: which pattern fills each kind of surface, as Bambu Studio's
//! `Layer::make_fills` decides it (the patterns are in [`crate::fill`]).
//!
//! - bottom, top and internal solid: `bottom_surface_pattern` (monotonic),
//!   `top_surface_pattern` (monotonic line, with its gap fill) and
//!   `internal_solid_infill_pattern` (zig-zag), turned 90° every layer;
//! - bridges: zig-zag in the direction the surface stage picked;
//! - narrow internal solid and the floating vertical shell: concentric;
//! - sparse: `sparse_infill_pattern`, laid out with the object's layer
//!   height and anchored at the object's centre.
//!
//! The old serpentine chainer ([`rectilinear`]) still fills the support.

use std::borrow::Cow;

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, Paths, Point, scaled};
use nudl_profile::PrintConfig;

use crate::perimeters::{IslandWalls, LayerWidths, spacing};

// Kept next to its only caller rather than in lib.rs.
#[path = "infill_connect.rs"]
pub(crate) mod infill_connect;
use crate::fill::{FillCtx, FillGroup, Spec};
use crate::surfaces::LayerSurfaces;
use crate::toolpath::Role;

/// Gap between bridge threads, mm (libslic3r's BRIDGE_EXTRA_SPACING).
const BRIDGE_EXTRA_SPACING: f64 = 0.05;

/// One clipped line of a line set.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Segment {
    /// Start (low `t`) and end (high `t`).
    a: Point,
    b: Point,
    /// Index of the line in the set.
    k: i64,
    t0: f64,
    t1: f64,
}

/// Lines at `angle_deg`, `step` units apart (anchored at the origin), clipped
/// to `region`. Pieces shorter than `min_len` units are dropped.
fn hatch(region: &Paths, angle_deg: f64, step: f64, min_len: f64) -> Vec<Segment> {
    let (sin, cos) = angle_deg.to_radians().sin_cos();
    let (dx, dy) = (cos, sin);
    let (nx, ny) = (-sin, cos);
    let mut smin = f64::MAX;
    let mut smax = f64::MIN;
    let mut tmin = f64::MAX;
    let mut tmax = f64::MIN;
    for p in region.iter().flatten() {
        let (x, y) = (p.x as f64, p.y as f64);
        let s = x * nx + y * ny;
        let t = x * dx + y * dy;
        smin = smin.min(s);
        smax = smax.max(s);
        tmin = tmin.min(t);
        tmax = tmax.max(t);
    }
    if smin > smax {
        return Vec::new();
    }
    let k0 = (smin / step).ceil() as i64;
    let k1 = (smax / step).floor() as i64;
    if k1 < k0 {
        return Vec::new();
    }
    let (t_lo, t_hi) = (tmin - 1000.0, tmax + 1000.0);
    let mut lines = Paths::with_capacity((k1 - k0 + 1) as usize);
    for k in k0..=k1 {
        let s = k as f64 * step;
        let p = |t: f64| Point::new((s * nx + t * dx).round() as i64, (s * ny + t * dy).round() as i64);
        lines.push(vec![p(t_lo), p(t_hi)]);
    }
    let clipped = nudl_geom::clip_polylines(&lines, region);
    let mut out = Vec::with_capacity(clipped.len());
    for piece in clipped {
        if piece.len() < 2 {
            continue;
        }
        let (p, q) = (piece[0], piece[piece.len() - 1]);
        let tp = p.x as f64 * dx + p.y as f64 * dy;
        let tq = q.x as f64 * dx + q.y as f64 * dy;
        if (tq - tp).abs() < min_len {
            continue;
        }
        let mid_s = ((p.x + q.x) as f64 * nx + (p.y + q.y) as f64 * ny) / 2.0;
        let k = (mid_s / step).round() as i64;
        let (a, b, t0, t1) = if tp <= tq { (p, q, tp, tq) } else { (q, p, tq, tp) };
        out.push(Segment { a, b, k, t0, t1 });
    }
    out
}

fn inside(region: &[ExPolygon], p: Point) -> bool {
    region.iter().any(|poly| nudl_geom::contains(poly, p))
}

fn link_ok(region: &[ExPolygon], from: Point, to: Point, max_link: f64) -> bool {
    if nudl_geom::dist(from, to) > max_link {
        return false;
    }
    [0.25, 0.5, 0.75].iter().all(|&f| {
        let p = Point::new(
            from.x + ((to.x - from.x) as f64 * f).round() as i64,
            from.y + ((to.y - from.y) as f64 * f).round() as i64,
        );
        inside(region, p)
    })
}

/// Chains a line set into serpentine polylines, sweeping monotonically from
/// the lowest line index up.
fn chain(mut segs: Vec<Segment>, region: &[ExPolygon], max_link: f64) -> Vec<Path> {
    segs.sort_by(|x, y| x.k.cmp(&y.k).then(x.t0.total_cmp(&y.t0)));
    let n = segs.len();
    // Start index of each line `k` in the sorted list.
    let mut starts: Vec<(i64, usize)> = Vec::new();
    for (i, s) in segs.iter().enumerate() {
        if starts.last().is_none_or(|&(k, _)| k != s.k) {
            starts.push((s.k, i));
        }
    }
    let line_range = |k: i64| -> std::ops::Range<usize> {
        match starts.binary_search_by(|&(kk, _)| kk.cmp(&k)) {
            Ok(pos) => {
                let lo = starts[pos].1;
                let hi = starts.get(pos + 1).map_or(n, |&(_, i)| i);
                lo..hi
            }
            Err(_) => 0..0,
        }
    };
    let mut used = vec![false; n];
    let mut out = Vec::new();
    for first in 0..n {
        if used[first] {
            continue;
        }
        used[first] = true;
        let mut cur = first;
        let mut path: Path = vec![segs[cur].a, segs[cur].b];
        loop {
            let end = path[path.len() - 1];
            let c = segs[cur];
            let mut best: Option<(usize, bool, f64)> = None;
            for j in line_range(c.k + 1) {
                if used[j] {
                    continue;
                }
                let s = segs[j];
                if s.t1 < c.t0 || s.t0 > c.t1 {
                    continue;
                }
                let da = nudl_geom::dist(end, s.a);
                let db = nudl_geom::dist(end, s.b);
                let (from_a, d) = if da <= db { (true, da) } else { (false, db) };
                if best.is_none_or(|(_, _, bd)| d < bd) {
                    best = Some((j, from_a, d));
                }
            }
            let Some((j, from_a, _)) = best else {
                break;
            };
            used[j] = true;
            let s = segs[j];
            let (p, q) = if from_a { (s.a, s.b) } else { (s.b, s.a) };
            if link_ok(region, end, p, max_link) {
                path.push(p);
                path.push(q);
            } else {
                out.push(std::mem::replace(&mut path, vec![p, q]));
            }
            cur = j;
        }
        out.push(path);
    }
    out
}

/// Rectilinear lines over `region` at `angle_deg`, `step` units apart,
/// chained into zig-zags where the link between 2 lines stays inside the
/// region and is shorter than `max_link` units (the support's fills).
pub(crate) fn rectilinear(region: &[ExPolygon], angle_deg: f64, step: f64, max_link: f64) -> Vec<Path> {
    if region.is_empty() || step <= 0.0 {
        return Vec::new();
    }
    let paths = nudl_geom::to_paths(region);
    let segs = hatch(&paths, angle_deg, step, 0.0);
    chain(segs, region, max_link)
}

/// `connect_infill` with mm arguments: joins `lines` along `boundary`.
pub(crate) fn connect(lines: &[Path], boundary: &Paths, spacing: f64, anchor: f64, anchor_max: f64) -> Vec<Path> {
    infill_connect::connect_infill(lines, boundary, scaled(spacing) as f64, scaled(anchor) as f64, scaled(anchor_max) as f64)
}

/// [`connect`] with a longer clip at the line ends (in spacings): lines
/// that meet the boundary at a shallow angle do not block the arcs next to
/// them (the zonal core, whose 3 families always have one such line).
pub(crate) fn connect_clipped(lines: &[Path], boundary: &Paths, spacing: f64, anchor: f64, anchor_max: f64, clip: f64) -> Vec<Path> {
    infill_connect::connect_infill_clipped(lines, boundary, scaled(spacing) as f64, scaled(anchor) as f64, scaled(anchor_max) as f64, clip)
}

/// `plain` (a kind's region inside the island) with the walls' `overlap`
/// added where it meets the walls: Bambu's fill surfaces reach into the
/// inner wall by `infill_wall_overlap` / `top_bottom_infill_wall_overlap`,
/// and the kinds still partition the area (the ring along the walls goes to
/// the kind next to it). `ring` is the island's band between its fill base
/// and the base grown by `overlap`.
pub(crate) fn with_overlap(plain: &ExPolygons, ring: &Paths, overlap: f64) -> ExPolygons {
    if overlap <= 0.0 || ring.is_empty() {
        return plain.clone();
    }
    let plain_paths = nudl_geom::to_paths(plain);
    let grown = nudl_geom::offset(&plain_paths, scaled(overlap) as f64, Join::Miter);
    let mut parts = nudl_geom::intersection(&grown, ring);
    if parts.is_empty() {
        return plain.clone();
    }
    parts.extend(plain_paths);
    nudl_geom::union_ex(&parts)
}

/// Infill of every island of one layer, in island order: one group per
/// filled region (Bambu's `Layer::make_fills`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn make_fills(
    layer_index: usize,
    height: f64,
    islands: &[IslandWalls],
    surfaces: &LayerSurfaces,
    widths: &LayerWidths,
    cfg: &PrintConfig,
    print_z: f64,
    origins: &[(Point, i64)],
    lightning: Option<&crate::fill::lightning::Lightning>,
) -> Vec<Vec<FillGroup>> {
    let region = RegionFill { surfaces, widths, cfg, lightning };
    make_region_fills(layer_index, height, islands, &[region], print_z, origins)
}

/// One print region's surfaces on a layer, for [`make_region_fills`].
#[derive(Clone, Copy)]
pub(crate) struct RegionFill<'a> {
    pub(crate) surfaces: &'a LayerSurfaces,
    pub(crate) widths: &'a LayerWidths,
    pub(crate) cfg: &'a PrintConfig,
    /// The region's lightning trees (lightning infill only).
    pub(crate) lightning: Option<&'a crate::fill::lightning::Lightning>,
}

/// One kind of surface of one region and how it is filled.
struct Kind<'a> {
    region: usize,
    area: Cow<'a, Paths>,
    overlap: f64,
    spec: Spec<'static>,
}

/// Whether two fills are laid out the same (Bambu's `SurfaceFillParams`
/// equality, which `group_fills` merges surfaces of several regions by);
/// the speed is not part of it.
fn same_fill(a: &Spec<'_>, b: &Spec<'_>) -> bool {
    a.pattern == b.pattern
        && a.role == b.role
        && a.width == b.width
        && a.height == b.height
        && a.spacing == b.spacing
        && a.density == b.density
        && a.angle_deg == b.angle_deg
        && a.alternate == b.alternate
        && a.round == b.round
        && a.adjust_width == b.adjust_width
        && a.anchor == b.anchor
        && a.anchor_max == b.anchor_max
        && a.multiline == b.multiline
        && a.lattice == b.lattice
}

/// The kinds of surface of one region, in fill order.
fn region_kinds<'a>(layer_index: usize, height: f64, region: usize, r: &RegionFill<'a>) -> Vec<Kind<'a>> {
    let (surfaces, widths, cfg) = (r.surfaces, r.widths, r.cfg);
    let pat = &cfg.patterns;
    let tb_overlap = cfg.top_bottom_infill_wall_overlap * widths.inner;
    let in_overlap = cfg.infill_wall_overlap * widths.inner;
    // Solid fills: no anchor limit (Bambu: anchor 1000 mm).
    let solid = |pattern: &'static str, role: Role, width: f64, density: f64| Spec {
        pattern,
        role,
        width,
        height,
        spacing: spacing(width, height),
        density,
        angle_deg: cfg.solid_infill_direction_deg,
        alternate: true,
        round: false,
        adjust_width: true,
        anchor: 1000.0,
        anchor_max: 1000.0,
        multiline: 1,
        lattice: (0.0, 0.0),
        speed_cap: 0.0,
    };
    let kind = |area: Cow<'a, Paths>, overlap: f64, spec: Spec<'static>| Kind { region, area, overlap, spec };
    // (region, overlap, spec)
    let mut kinds: Vec<Kind<'a>> = vec![kind(
        Cow::Borrowed(&surfaces.bottom),
        tb_overlap,
        solid(static_pattern(crate::fill::effective_solid_pattern(&pat.bottom)), Role::BottomSurface, widths.bottom, pat.bottom_density),
    )];
    let bridge_pattern = if pat.top == "monotonic" { "monotonic" } else { "zig-zag" };
    for b in &surfaces.bridges {
        // A manual `bridge_angle` / `internal_bridge_angle` (0: automatic)
        // replaces the detected direction (Bambu's `surface.bridge_angle`).
        let manual = if b.internal { pat.internal_bridge_angle } else { pat.bridge_angle };
        let angle_deg = if manual == 0.0 { b.angle_deg } else { manual };
        // Bambu: internal bridges are always thick, round threads of the
        // nozzle's diameter laid a little apart (width = height = diameter);
        // external ones are normal solid lines unless `thick_bridges`.
        let spec = if b.internal || cfg.thick_bridges {
            let d = cfg.nozzle_diameter * cfg.bridge_flow.max(0.0).sqrt();
            Spec {
                role: Role::Bridge,
                width: d,
                height: d,
                spacing: d + BRIDGE_EXTRA_SPACING,
                angle_deg,
                alternate: false,
                round: true,
                adjust_width: false,
                ..solid(bridge_pattern, Role::Bridge, widths.solid, 1.0)
            }
        } else {
            Spec {
                angle_deg,
                alternate: false,
                ..solid(bridge_pattern, Role::Bridge, widths.solid, 1.0)
            }
        };
        kinds.push(kind(Cow::Borrowed(&b.area), if b.internal { in_overlap } else { tb_overlap }, spec));
    }
    kinds.push(kind(
        Cow::Borrowed(&surfaces.solid),
        in_overlap,
        solid(static_pattern(crate::fill::effective_solid_pattern(&pat.internal_solid)), Role::SolidInfill, widths.solid, 1.0),
    ));
    kinds.push(kind(Cow::Borrowed(&surfaces.narrow_solid), in_overlap, solid("concentric", Role::SolidInfill, widths.solid, 1.0)));
    kinds.push(kind(Cow::Borrowed(&surfaces.floating), in_overlap, solid("concentric", Role::FloatingVerticalShell, widths.solid, 1.0)));
    kinds.push(kind(
        Cow::Borrowed(&surfaces.top),
        tb_overlap,
        solid(static_pattern(crate::fill::effective_solid_pattern(&pat.top)), Role::TopSurface, widths.top, pat.top_density),
    ));
    let sparse = sparse_spec(height, widths, cfg);
    let zonal = if sparse.pattern == crate::fill::zonal::PATTERN && cfg.sparse_infill_density > 0.0 {
        zonal_kinds(&surfaces.sparse, &surfaces.preroof_t1, &surfaces.preroof_t2, &sparse, layer_index, cfg)
    } else {
        Vec::new()
    };
    if !zonal.is_empty() {
        for (area, spec) in zonal {
            kinds.push(kind(Cow::Owned(area), in_overlap, spec));
        }
    } else if cfg.sparse_infill_density > 0.0 && !surfaces.sparse.is_empty() {
        kinds.push(kind(Cow::Borrowed(&surfaces.sparse), in_overlap, sparse));
    }
    kinds
}

/// [`make_fills`] over a layer's print regions (`regions[0]` is the
/// plate's own): each region's surfaces filled with its settings, and the
/// surfaces of several regions that fill alike filled together (Bambu's
/// `group_fills`). A region slower than the plate gets its speeds as path
/// limits.
pub(crate) fn make_region_fills(
    layer_index: usize,
    height: f64,
    islands: &[IslandWalls],
    regions: &[RegionFill<'_>],
    print_z: f64,
    origins: &[(Point, i64)],
) -> Vec<Vec<FillGroup>> {
    let mut kinds: Vec<Kind<'_>> = Vec::new();
    for (r, region) in regions.iter().enumerate() {
        let before = kinds.len();
        for mut k in region_kinds(layer_index, height, r, region) {
            if r > 0 {
                let cap = crate::volumes::speed_cap(regions[0].cfg, region.cfg, k.spec.role, layer_index == 0);
                if cap > 0.0 {
                    k.spec.speed_cap = if k.spec.speed_cap > 0.0 { k.spec.speed_cap.min(cap) } else { cap };
                }
                if k.area.is_empty() {
                    continue;
                }
                if let Some(e) = kinds[..before]
                    .iter_mut()
                    .find(|e| e.overlap == k.overlap && same_fill(&e.spec, &k.spec))
                {
                    let mut all = e.area.clone().into_owned();
                    all.extend(k.area.iter().cloned());
                    e.area = Cow::Owned(nudl_geom::union(&all));
                    continue;
                }
            }
            kinds.push(k);
        }
    }
    let gaps: Vec<crate::gap_fill::GapParams> = regions
        .iter()
        .map(|r| crate::gap_fill::GapParams {
            perimeter_width: r.widths.top,
            perimeter_spacing: spacing(r.widths.top, height),
            height,
            resolution: r.cfg.resolution,
            filter_length: r.cfg.filter_out_gap_fill,
        })
        .collect();

    islands
        .iter()
        .map(|island| {
            let mut out = Vec::new();
            if island.fill_base.is_empty() {
                return out;
            }
            let base = nudl_geom::to_paths(&island.fill_base);
            // The island's object: the first whose box holds it (the whole
            // plate's when none does).
            let at = island.fill_base[0].contour[0];
            let &(refpt, half_extent) = origins
                .iter()
                .skip(1)
                .find(|(c, h)| (at.x - c.x).abs() <= *h && (at.y - c.y).abs() <= *h)
                .unwrap_or(&origins[0]);
            let ctx = FillCtx {
                refpt,
                half_extent,
                z: print_z,
                layer: layer_index,
                lightning: None,
            };
            let mut rings: Vec<(f64, Paths)> = Vec::new();
            for Kind { region, area, overlap, spec } in &kinds {
                if area.is_empty() {
                    continue;
                }
                let plain = nudl_geom::intersection_ex(area, &base);
                if plain.is_empty() {
                    continue;
                }
                // Concentric fills work on the material region as it is.
                let s = if spec.pattern == "concentric" {
                    plain.clone()
                } else {
                    let ring = match rings.iter().find(|(o, _)| o == overlap) {
                        Some((_, r)) => r.clone(),
                        None => {
                            let grown = nudl_geom::offset(&base, scaled(*overlap) as f64, Join::Miter);
                            let r = nudl_geom::difference(&grown, &base);
                            rings.push((*overlap, r.clone()));
                            r
                        }
                    };
                    with_overlap(&plain, &ring, *overlap)
                };
                let ctx = if spec.pattern == crate::fill::lightning::PATTERN {
                    FillCtx {
                        lightning: regions[*region].lightning.and_then(|l| l.trees(refpt, layer_index)),
                        ..ctx
                    }
                } else {
                    ctx
                };
                let mut groups = crate::fill::fill(&s, &plain, spec, &ctx, &gaps[*region]);
                // `top_solid_infill_flow_ratio` / `bottom_solid_infill_flow_ratio`
                // scale the line's volume; the width carries it.
                let pat = &regions[*region].cfg.patterns;
                let ratio = match spec.role {
                    Role::TopSurface => pat.top_flow_ratio,
                    Role::BottomSurface => pat.bottom_flow_ratio,
                    _ => 1.0,
                };
                if (ratio - 1.0).abs() > 1e-9 {
                    for p in groups.iter_mut().flat_map(|g| g.paths.iter_mut()).filter(|p| p.role == spec.role) {
                        let c = p.height * (1.0 - std::f64::consts::FRAC_PI_4);
                        p.width = c + ratio * (p.width - c);
                    }
                }
                out.extend(groups);
            }
            out
        })
        .collect()
}

/// How sparse infill is filled on a layer of `height`.
pub(crate) fn sparse_spec(height: f64, widths: &LayerWidths, cfg: &PrintConfig) -> Spec<'static> {
    // Sparse infill is laid out with the object's layer height, so it stays
    // aligned over all layers (Bambu's `params.spacing`).
    let flow_spacing = spacing(widths.sparse, cfg.layer_height);
    let anchor_max = cfg.sparse_infill_anchor_max.resolve(flow_spacing);
    let anchor = cfg.sparse_infill_anchor.resolve(flow_spacing).min(anchor_max);
    Spec {
        pattern: static_pattern(crate::fill::effective_sparse_pattern(&cfg.sparse_infill_pattern)),
        role: Role::SparseInfill,
        width: widths.sparse,
        height,
        spacing: flow_spacing,
        density: cfg.sparse_infill_density.min(1.0),
        angle_deg: cfg.infill_direction_deg,
        alternate: true,
        round: false,
        adjust_width: false,
        anchor,
        anchor_max,
        multiline: cfg.patterns.multiline as usize,
        lattice: (cfg.patterns.lattice_angle_1, cfg.patterns.lattice_angle_2),
        speed_cap: 0.0,
    }
}

/// The zonal infill's regions of a layer's `sparse` area and how each is
/// filled: the core (all but T-1), T-2's extra lines and T-1's lines.
pub(crate) fn zonal_kinds(sparse: &Paths, t1: &Paths, t2: &Paths, core: &Spec<'static>, layer: usize, cfg: &PrintConfig) -> Vec<(Paths, Spec<'static>)> {
    use crate::fill::zonal;
    if sparse.is_empty() {
        return Vec::new();
    }
    let core_region = if t1.is_empty() { sparse.clone() } else { nudl_geom::difference(sparse, t1) };
    let preroof = |pattern: &'static str, step: f64, speed: f64| Spec {
        pattern,
        density: (core.spacing / step).min(1.0),
        angle_deg: zonal::preroof_direction_deg(cfg.solid_infill_direction_deg, layer),
        alternate: false,
        multiline: 1,
        speed_cap: speed,
        ..*core
    };
    let mut out = vec![(core_region, *core)];
    if !t2.is_empty() {
        out.push((t2.clone(), preroof(zonal::T2_PATTERN, zonal::T2_SPACING, zonal::T2_SPEED)));
    }
    if !t1.is_empty() {
        out.push((t1.clone(), preroof(zonal::T1_PATTERN, zonal::T1_SPACING, zonal::T1_SPEED)));
    }
    out.retain(|(r, _)| !r.is_empty());
    out
}

/// The `&'static str` of a known pattern name.
pub(crate) fn static_pattern(p: &str) -> &'static str {
    crate::fill::SPARSE_PATTERNS
        .iter()
        .chain(["monotonicline"].iter())
        .find(|&&k| k == p)
        .copied()
        .unwrap_or("grid")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn square(s: f64) -> Paths {
        vec![vec![
            point_mm(0.0, 0.0),
            point_mm(s, 0.0),
            point_mm(s, s),
            point_mm(0.0, s),
        ]]
    }

    #[test]
    fn hatch_covers_a_square_with_the_expected_line_count() {
        let segs = hatch(&square(10.0), 0.0, scaled(1.0) as f64, 0.0);
        // Lines at y = 0, 1, ..., 10 (both edges touch the square).
        assert!((10..=11).contains(&segs.len()), "{}", segs.len());
    }

    #[test]
    fn chain_joins_a_convex_region_into_one_serpentine() {
        let region = nudl_geom::union_ex(&square(10.0));
        let segs = hatch(&square(10.0), 0.0, scaled(1.0) as f64, 0.0);
        let chains = chain(segs, &region, scaled(3.0) as f64);
        assert_eq!(chains.len(), 1);
    }
}
