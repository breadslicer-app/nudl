//! Fill patterns, ported from Bambu Studio's `Fill/` (02.07.01.62): which
//! generator fills a region, with Bambu's angles, reference point, spacing
//! and connection rules.
//!
//! Every pattern is anchored at the object's centre (Bambu's
//! `Fill::_infill_direction` uses the object's bounding box centre), so the
//! lines stack from layer to layer and do not move with the object on the
//! bed. A region's fill is one [`FillGroup`], as Bambu makes one extrusion
//! collection per region: groups are chained nearest-first, then the paths
//! inside a group, unless the pattern's order matters (monotonic,
//! concentric).

pub(crate) mod gyroid;
pub(crate) mod lightning;
pub(crate) mod rectilinear;
pub(crate) mod zonal;

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, Paths, Point, scaled};

use crate::toolpath::{ExtrusionPath, Role};
use rectilinear::{LinesParams, Sweep};

/// The fill of one region, printed together.
#[derive(Clone, Debug, Default)]
pub(crate) struct FillGroup {
    pub(crate) paths: Vec<ExtrusionPath>,
    /// Print in this order (Bambu's `no_sort`): monotonic and concentric
    /// fills.
    pub(crate) keep_order: bool,
}

/// What the patterns need about the object and the layer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FillCtx<'a> {
    /// The object's bounding box centre, units: the pattern's origin.
    pub(crate) refpt: Point,
    /// Half the side of a square that covers the object turned any way
    /// (Bambu's `extended_object_bounding_box`), units.
    pub(crate) half_extent: i64,
    /// The layer's print Z, mm (cubic, 2D lattice and gyroid move with it).
    pub(crate) z: f64,
    /// Layer index.
    pub(crate) layer: usize,
    /// The lightning trees of this layer and object (lightning only).
    pub(crate) lightning: Option<lightning::LightningRef<'a>>,
}

/// The sparse patterns nudl fills as Bambu does.
pub const SPARSE_PATTERNS: &[&str] = &[
    "grid",
    "zig-zag",
    "zigzag",
    "alignedrectilinear",
    "line",
    "triangles",
    "tri-hexagon",
    "cubic",
    "2dlattice",
    "gyroid",
    "honeycomb",
    "concentric",
    "monotonic",
    lightning::PATTERN,
    // nudl's own (no Bambu oracle): kagome core + pre-roof, `zonal.rs`.
    zonal::PATTERN,
];

/// The pattern actually used for `requested` sparse infill: itself when
/// nudl has it, else `grid`.
#[must_use]
pub fn effective_sparse_pattern(requested: &str) -> &str {
    if SPARSE_PATTERNS.contains(&requested) { requested } else { "grid" }
}

/// The pattern actually used for a solid surface: Bambu's solid patterns
/// nudl has, else monotonic.
#[must_use]
pub fn effective_solid_pattern(requested: &str) -> &str {
    match requested {
        "monotonic" | "monotonicline" | "zig-zag" | "alignedrectilinear" | "concentric" => requested,
        _ => "monotonic",
    }
}

/// A fill pattern nudl does not have, and the one it prints instead (the
/// same type as the settings of [`nudl_profile::unsupported`]).
pub use nudl_profile::Substitution;

/// The patterns of `cfg` that nudl replaces, never silently: callers warn
/// and record what was used ([`record_substitutions`]).
#[must_use]
pub fn substitutions(cfg: &nudl_profile::PrintConfig) -> Vec<Substitution> {
    let p = &cfg.patterns;
    let mut out = Vec::new();
    let mut check = |key: &'static str, requested: &str, used: &'static str| {
        if requested != used {
            out.push(Substitution {
                key,
                requested: requested.to_owned(),
                used,
                object: None,
            });
        }
    };
    if cfg.sparse_infill_density > 0.0 {
        check("sparse_infill_pattern", &cfg.sparse_infill_pattern, crate::infill::static_pattern(effective_sparse_pattern(&cfg.sparse_infill_pattern)));
    }
    for (key, v) in [
        ("top_surface_pattern", &p.top),
        ("bottom_surface_pattern", &p.bottom),
        ("internal_solid_infill_pattern", &p.internal_solid),
    ] {
        check(key, v, crate::infill::static_pattern(effective_solid_pattern(v)));
    }
    // Bambu's own trees (slim, strong, hybrid): the honeycomb support base
    // is not ported.
    if cfg.support.enable
        && matches!(crate::support::generator(cfg), crate::support::Generator::Tree(_))
        && cfg.support.base_pattern == "honeycomb"
    {
        check("support_base_pattern", "honeycomb", "rectilinear");
    }
    out
}

/// Everything of `raw` nudl prints other than asked on `plate`: the
/// settings of [`nudl_profile::unsupported::UNSUPPORTED`], then the fill
/// patterns it lacks ([`substitutions`]). Callers warn, [`record_substitutions`]
/// and pass them to the G-code writer.
#[must_use]
pub fn not_applied(cfg: &nudl_profile::PrintConfig, raw: &nudl_profile::RawConfig, plate: &nudl_profile::Plate) -> Vec<Substitution> {
    let mut out = nudl_profile::unsupported::not_applied(raw, plate);
    out.extend(substitutions(cfg));
    out
}

/// Writes the patterns and settings nudl prints with into `raw`, so the
/// package's settings say what was actually used.
pub fn record_substitutions(raw: &mut nudl_profile::RawConfig, subs: &[Substitution]) {
    nudl_profile::unsupported::record(raw, subs);
}

/// How one kind of surface is filled.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Spec<'a> {
    pub(crate) pattern: &'a str,
    pub(crate) role: Role,
    /// Line width and flow height, mm.
    pub(crate) width: f64,
    pub(crate) height: f64,
    /// Flow spacing the pattern is laid out with, mm.
    pub(crate) spacing: f64,
    /// 0..=1.
    pub(crate) density: f64,
    /// Line direction, degrees, without Bambu's layer alternation.
    pub(crate) angle_deg: f64,
    /// Bambu's `_layer_angle`: turn 90° on odd layers.
    pub(crate) alternate: bool,
    /// A round bridge thread: width = height = diameter, tied to the
    /// spacing (`Flow::with_spacing` of a bridge flow).
    pub(crate) round: bool,
    /// Width follows an evened-out spacing (solid fills).
    pub(crate) adjust_width: bool,
    /// Anchors along the boundary, mm (Bambu's `anchor_length[_max]`).
    pub(crate) anchor: f64,
    pub(crate) anchor_max: f64,
    pub(crate) multiline: usize,
    pub(crate) lattice: (f64, f64),
    /// Speed limit of the paths, mm/s (0: none; the zonal pre-roof).
    pub(crate) speed_cap: f64,
}

fn path(role: Role, points: Path, width: f64, height: f64) -> ExtrusionPath {
    ExtrusionPath {
        role,
        points,
        closed: false,
        width,
        height,
        speed_cap: 0.0,
    }
}

/// Fills `regions` (already pulled in to the line ends' boundary as Bambu's
/// fill surfaces are: the walls' overlap included) with `spec`. `plain`
/// is the same area without the wall overlap (Bambu's
/// `no_overlap_expolygons`, used by monotonic line). Returns one group per
/// region and the patterns the regions were filled with.
pub(crate) fn fill(regions: &ExPolygons, plain: &ExPolygons, spec: &Spec<'_>, ctx: &FillCtx<'_>, gap: &crate::gap_fill::GapParams) -> Vec<FillGroup> {
    let layer_turn = if spec.alternate && ctx.layer % 2 == 1 { 90.0 } else { 0.0 };
    let mut out = Vec::new();
    match spec.pattern {
        "monotonic" | "zig-zag" | "zigzag" | "alignedrectilinear" => {
            let turn = if spec.pattern == "alignedrectilinear" { 0.0 } else { layer_turn };
            let p = LinesParams {
                angle: (spec.angle_deg + turn + 90.0).to_radians(),
                refpt: ctx.refpt,
                spacing: spec.spacing,
                overlap: 0.0,
                density: spec.density,
                dont_adjust: false,
                monotonic: spec.pattern == "monotonic",
                dont_connect: spec.anchor_max < 0.05,
                link_max_length: 0.0,
                consistent: (spec.pattern == "zigzag").then_some(ctx.half_extent),
            };
            for ex in regions {
                let mut lines = Vec::new();
                let used = rectilinear::fill_by_lines(ex, &p, &mut lines);
                let (width, height) = width_for(spec, used.unwrap_or(spec.spacing));
                out.push(FillGroup {
                    paths: lines.into_iter().map(|l| path(spec.role, l, width, height)).collect(),
                    keep_order: spec.pattern == "monotonic",
                });
            }
        }
        "monotonicline" => {
            let p = LinesParams {
                angle: (spec.angle_deg + layer_turn + 90.0).to_radians(),
                refpt: ctx.refpt,
                spacing: spec.spacing,
                overlap: 0.0,
                density: spec.density,
                dont_adjust: true,
                monotonic: true,
                dont_connect: true,
                link_max_length: 0.0,
                consistent: None,
            };
            for ex in plain {
                let mut lines = Vec::new();
                rectilinear::fill_by_lines(ex, &p, &mut lines);
                let (width, height) = (spec.width, spec.height);
                let mut paths: Vec<ExtrusionPath> = lines.into_iter().map(|l| path(spec.role, l, width, height)).collect();
                if spec.density >= 1.0 {
                    // Bambu sorts the gaps nearest-first (`chain_points`)
                    // and prints them after the lines.
                    let gaps = monotonic_gap_fill(ex, &paths, spec.spacing, gap);
                    let from = paths.last().map_or(ctx.refpt, ExtrusionPath::last_point);
                    crate::ordering::chain_nearest(gaps, from, &mut paths);
                }
                out.push(FillGroup { paths, keep_order: true });
            }
        }
        "concentric" => {
            // The concentric generator works on the material region (to the
            // walls plus the overlap), not on the line centres.
            for ex in regions {
                let paths = if spec.density < 0.9999 {
                    sparse_concentric(ex, spec)
                } else {
                    crate::concentric::concentric(&vec![ex.clone()], spec.role, spec.width, spec.height, spec.spacing, gap.resolution)
                };
                out.push(FillGroup { paths, keep_order: true });
            }
        }
        "line" => {
            let angle = (spec.angle_deg + layer_turn + 90.0).to_radians();
            for ex in regions {
                let lines = fill_line(ex, angle, ctx.refpt, spec);
                out.push(FillGroup {
                    paths: lines.into_iter().map(|l| path(spec.role, l, spec.width, spec.height)).collect(),
                    keep_order: false,
                });
            }
        }
        "honeycomb" => {
            let angle = (spec.angle_deg + layer_turn + 90.0).to_radians();
            for ex in regions {
                let lines = fill_honeycomb(ex, angle, spec, ctx);
                out.push(FillGroup {
                    paths: lines.into_iter().map(|l| path(spec.role, l, spec.width, spec.height)).collect(),
                    keep_order: false,
                });
            }
        }
        zonal::PATTERN | zonal::T1_PATTERN | zonal::T2_PATTERN => {
            for ex in regions {
                let lines = zonal::fill_region(ex, spec, ctx);
                let mut paths: Vec<ExtrusionPath> = lines.into_iter().map(|l| path(spec.role, l, spec.width, spec.height)).collect();
                for p in &mut paths {
                    p.speed_cap = spec.speed_cap;
                }
                // Several pieces keep the order `zonal` chose for them.
                let keep_order = paths.len() > 1;
                out.push(FillGroup { paths, keep_order });
            }
        }
        lightning::PATTERN => {
            // Bambu lets the G-code export order the lightning lines.
            for ex in regions {
                let lines = lightning::fill_region(ex, spec, ctx);
                out.push(FillGroup {
                    paths: lines.into_iter().map(|l| path(spec.role, l, spec.width, spec.height)).collect(),
                    keep_order: false,
                });
            }
        }
        "gyroid" => {
            for ex in regions {
                let lines = fill_gyroid(ex, spec, ctx);
                out.push(FillGroup {
                    paths: lines.into_iter().map(|l| path(spec.role, l, spec.width, spec.height)).collect(),
                    keep_order: false,
                });
            }
        }
        other => {
            // grid and its relatives (and, never silently, any pattern nudl
            // lacks: callers report `effective_sparse_pattern`).
            let base = (spec.angle_deg + 90.0).to_radians();
            let pi = std::f64::consts::PI;
            let ml = spec.multiline.max(1) as f64;
            let sweeps: Vec<Sweep> = match other {
                "triangles" => vec![
                    Sweep { angle: 0.0, shift: 0.0 },
                    Sweep { angle: pi / 3.0, shift: 0.0 },
                    Sweep { angle: 2.0 * pi / 3.0, shift: 0.0 },
                ],
                "tri-hexagon" => vec![
                    Sweep { angle: 0.0, shift: 0.0 },
                    Sweep { angle: pi / 3.0, shift: 0.0 },
                    Sweep {
                        angle: 2.0 * pi / 3.0,
                        shift: 1.5 * spec.spacing * ml / spec.density,
                    },
                ],
                "cubic" => {
                    let dx = 0.5f64.sqrt() * ctx.z;
                    vec![
                        Sweep { angle: 0.0, shift: dx },
                        Sweep { angle: pi / 3.0, shift: -dx },
                        Sweep { angle: 2.0 * pi / 3.0, shift: dx },
                    ]
                }
                "2dlattice" => {
                    let a1 = spec.lattice.0.clamp(-85.0, 85.0).to_radians();
                    // Bambu clamps the second angle but uses the raw one.
                    let a2 = spec.lattice.1.to_radians();
                    vec![
                        Sweep { angle: pi / 2.0, shift: a1.tan() * ctx.z },
                        Sweep { angle: pi / 2.0, shift: a2.tan() * ctx.z },
                    ]
                }
                _ => vec![Sweep { angle: 0.0, shift: 0.0 }, Sweep { angle: pi / 2.0, shift: 0.0 }],
            };
            for ex in regions {
                let (lines, boundary) =
                    rectilinear::multilines(ex, base, ctx.refpt, spec.spacing, 0.0, spec.density, spec.multiline, &sweeps);
                let mut connected = if spec.anchor_max < 0.05 || lines.len() <= 1 {
                    chain_polylines(lines)
                } else {
                    crate::infill::connect(&lines, &boundary, spec.spacing, spec.anchor, spec.anchor_max)
                };
                let reverse = matches!(other, "2dlattice") || !matches!(other, "triangles" | "tri-hexagon" | "cubic");
                if reverse && ctx.layer % 2 == 1 {
                    for l in &mut connected {
                        l.reverse();
                    }
                }
                out.push(FillGroup {
                    paths: connected.into_iter().map(|l| path(spec.role, l, spec.width, spec.height)).collect(),
                    keep_order: false,
                });
            }
        }
    }
    out.retain(|g| !g.paths.is_empty());
    out
}

/// Bambu's `FillConcentric` at a sparse density: loops `spacing / density`
/// apart from half a line inside the region, outside in, each opened next
/// to where the previous one ended and cut short by 15% of the nozzle.
fn sparse_concentric(region: &ExPolygon, spec: &Spec<'_>) -> Vec<ExtrusionPath> {
    let min = scaled(spec.spacing) as f64;
    let distance = min / spec.density.max(1e-3);
    let mut last = nudl_geom::offset_ex(std::slice::from_ref(region), -0.5 * min, Join::Miter);
    let mut loops: Vec<Path> = Vec::new();
    while !last.is_empty() {
        loops.extend(nudl_geom::to_paths(&last));
        last = nudl_geom::offset2_ex(&last, -(distance + min / 2.0), min / 2.0, Join::Miter);
    }
    let clip = scaled(0.15 * spec.width.max(spec.spacing)) as f64;
    let mut out = Vec::new();
    let mut pos: Option<Point> = None;
    for ring in loops.into_iter().filter(|r| r.len() >= 3) {
        let start = pos.map_or(0, |p| {
            (0..ring.len())
                .min_by(|&a, &b| nudl_geom::dist(ring[a], p).total_cmp(&nudl_geom::dist(ring[b], p)))
                .unwrap_or(0)
        });
        let mut pl: Path = ring[start..].iter().chain(ring[..=start].iter()).copied().collect();
        clip_end(&mut pl, clip);
        if pl.len() >= 2 {
            pos = Some(pl[pl.len() - 1]);
            out.push(path(spec.role, pl, spec.width, spec.height));
        }
    }
    out
}

/// Shortens an open polyline by `len` units at its end.
fn clip_end(pl: &mut Path, mut len: f64) {
    while pl.len() >= 2 && len > 0.0 {
        let n = pl.len();
        let (a, b) = (pl[n - 2], pl[n - 1]);
        let d = nudl_geom::dist(a, b);
        if d > len {
            let t = (d - len) / d;
            pl[n - 1] = Point::new(a.x + ((b.x - a.x) as f64 * t) as i64, a.y + ((b.y - a.y) as f64 * t) as i64);
            return;
        }
        len -= d;
        pl.pop();
    }
}

/// The line width and height for the spacing a solid fill ended up with.
fn width_for(spec: &Spec<'_>, used: f64) -> (f64, f64) {
    if spec.round {
        let gap = spec.spacing - spec.width;
        let d = used - gap;
        (d, d)
    } else if spec.adjust_width {
        (spec.width + used - spec.spacing, spec.height)
    } else {
        (spec.width, spec.height)
    }
}

/// `FillMonotonicLineWGapFill`'s gap fill: what the lines leave of the
/// region, too narrow for a line, filled along its medial axis.
fn monotonic_gap_fill(region: &ExPolygon, lines: &[ExtrusionPath], spacing: f64, gap: &crate::gap_fill::GapParams) -> Vec<ExtrusionPath> {
    // `polygons_covered_by_spacing(10)`.
    let half = scaled(spacing / 2.0) as f64 + 10.0;
    let centres: Paths = lines.iter().map(|p| p.points.clone()).collect();
    let covered: Paths = nudl_geom::offset_polylines(&centres, half, Join::Square);
    let unextruded = nudl_geom::difference_ex(&nudl_geom::to_paths(std::slice::from_ref(region)), &covered);
    if unextruded.is_empty() {
        return Vec::new();
    }
    let params = crate::gap_fill::GapParams {
        perimeter_width: spacing,
        perimeter_spacing: spacing,
        ..*gap
    };
    crate::gap_fill::make_gap_fill(&unextruded, &params).0
}

/// libslic3r's `chain_polylines`: greedy, from the first polyline, taking
/// the nearest end next and flipping when needed.
pub(crate) fn chain_polylines(mut lines: Vec<Path>) -> Vec<Path> {
    if lines.len() <= 1 {
        return lines;
    }
    let mut out = Vec::with_capacity(lines.len());
    let first = lines.swap_remove(0);
    let mut pos = first[first.len() - 1];
    out.push(first);
    while !lines.is_empty() {
        let mut best = (0usize, false, f64::MAX);
        for (i, l) in lines.iter().enumerate() {
            let d0 = nudl_geom::dist(pos, l[0]);
            let d1 = nudl_geom::dist(pos, l[l.len() - 1]);
            if d0 < best.2 {
                best = (i, false, d0);
            }
            if d1 < best.2 {
                best = (i, true, d1);
            }
        }
        let mut l = lines.swap_remove(best.0);
        if best.1 {
            l.reverse();
        }
        pos = l[l.len() - 1];
        out.push(l);
    }
    out
}

fn rotate(p: Point, angle: f64) -> Point {
    let (s, c) = angle.sin_cos();
    let (x, y) = (p.x as f64, p.y as f64);
    Point::new((x * c - y * s).round() as i64, (x * s + y * c).round() as i64)
}

/// `FillLine::_fill_surface_single`: straight lines that lean a little every
/// other line, ends pushed out by 30% of a line, joined where the next line
/// is the neighbour.
fn fill_line(region: &ExPolygon, angle: f64, refpt: Point, spec: &Spec<'_>) -> Vec<Path> {
    let shrunk = nudl_geom::offset_ex(std::slice::from_ref(region), -(scaled(0.5 * spec.spacing) as f64), Join::Miter);
    let mut out = Vec::new();
    for ex in &shrunk {
        let rot = |path: &Path| path.iter().map(|&p| rotate(p, -angle)).collect::<Path>();
        let r = ExPolygon {
            contour: rot(&ex.contour),
            holes: ex.holes.iter().map(rot).collect(),
        };
        let min_spacing = scaled(spec.spacing);
        let line_spacing = (min_spacing as f64 / spec.density) as i64;
        if line_spacing <= 0 {
            continue;
        }
        let diagonal = line_spacing * 2;
        let osc = line_spacing - min_spacing;
        let (mut lo, mut hi) = nudl_geom::bounds_of(std::slice::from_ref(&r.contour));
        let rref = rotate(refpt, -angle);
        let align = |c: i64, b: i64| {
            let c = c - b;
            b + if c < 0 { ((c - line_spacing + 1) / line_spacing) * line_spacing } else { (c / line_spacing) * line_spacing }
        };
        let a = Point::new(align(lo.x, rref.x), align(lo.y, rref.y));
        lo = Point::new(lo.x.min(a.x), lo.y.min(a.y));
        hi = Point::new(hi.x.max(a.x), hi.y.max(a.y));
        let mut src = Paths::new();
        let mut x = lo.x;
        let mut i = 0usize;
        while x <= hi.x + 100 {
            let o = if i & 1 == 1 { osc } else { 0 };
            src.push(vec![Point::new(x - o, lo.y), Point::new(x + o, hi.y)]);
            x += line_spacing;
            i += 1;
        }
        let clip = nudl_geom::offset(&nudl_geom::to_paths(std::slice::from_ref(&r)), scaled(0.02) as f64, Join::Miter);
        let mut lines = nudl_geom::clip_polylines(&src, &clip);
        let extra = (min_spacing as f64 * 0.3 + 0.5).floor() as i64;
        for l in &mut lines {
            if l.len() < 2 {
                continue;
            }
            let last = l.len() - 1;
            if l[0].y > l[last].y {
                l[last].y -= extra;
                l[0].y += extra;
            } else {
                l[0].y -= extra;
                l[last].y += extra;
            }
        }
        lines.retain(|l| l.len() >= 2);
        if spec.anchor_max < 0.05 || lines.is_empty() {
            continue;
        }
        let off = nudl_geom::offset_ex(std::slice::from_ref(&r), min_spacing as f64 / 2.0, Join::Miter);
        let inside = |p: Point| off.iter().any(|e| nudl_geom::contains(e, p));
        let first_new = out.len();
        for l in chain_polylines(lines) {
            if out.len() > first_new {
                let prev: &mut Path = out.last_mut().expect("polyline");
                let (a, b) = (prev[prev.len() - 1], l[0]);
                let (dx, dy) = ((a.x - b.x).abs(), (a.y - b.y).abs());
                let tol = 1000;
                let can = dx >= line_spacing - osc - tol && dx <= line_spacing + osc + tol && dy <= diagonal;
                let along = [0.25, 0.5, 0.75].iter().all(|&f| {
                    inside(Point::new(a.x + ((b.x - a.x) as f64 * f) as i64, a.y + ((b.y - a.y) as f64 * f) as i64))
                });
                if can && along {
                    prev.extend_from_slice(&l);
                    continue;
                }
            }
            out.push(l);
        }
        for l in &mut out[first_new..] {
            for p in l.iter_mut() {
                *p = rotate(*p, angle);
            }
        }
    }
    out
}

/// `FillHoneycomb::_fill_surface_single`: zig-zag columns that pair into
/// hexagons, on a grid anchored at the object's centre, turned around the
/// first hexagon's centre.
fn fill_honeycomb(region: &ExPolygon, angle: f64, spec: &Spec<'_>, ctx: &FillCtx<'_>) -> Vec<Path> {
    let shrunk = nudl_geom::offset_ex(std::slice::from_ref(region), -(scaled(0.5 * spec.spacing) as f64), Join::Miter);
    let min_spacing = scaled(spec.spacing) * spec.multiline.max(1) as i64;
    let distance = (min_spacing as f64 / spec.density.max(1e-3)) as i64;
    if distance <= 0 {
        return Vec::new();
    }
    let s3 = 3f64.sqrt();
    let hex_side = (distance as f64 / (s3 / 2.0)) as i64;
    let hex_width = distance * 2;
    let pattern_height = hex_side * 2 + hex_side;
    let y_short = (distance as f64 * s3 / 3.0) as i64;
    let x_offset = min_spacing / 2;
    let y_offset = (x_offset as f64 * s3 / 3.0) as i64;
    let centre = Point::new(hex_width / 2, hex_side);
    let turn = |p: Point, a: f64| {
        let q = rotate(Point::new(p.x - centre.x, p.y - centre.y), a);
        Point::new(q.x + centre.x, q.y + centre.y)
    };
    let mut out = Vec::new();
    for ex in &shrunk {
        // Bambu's frame: the object's centre at the origin.
        let to_obj = |p: &Point| Point::new(p.x - ctx.refpt.x, p.y - ctx.refpt.y);
        let r = ExPolygon {
            contour: ex.contour.iter().map(to_obj).collect(),
            holes: ex.holes.iter().map(|h| h.iter().map(to_obj).collect()).collect(),
        };
        let (lo, hi) = nudl_geom::bounds_of(std::slice::from_ref(&r.contour));
        let corners = [lo, Point::new(hi.x, lo.y), hi, Point::new(lo.x, hi.y)].map(|p| turn(p, angle));
        let (mut lo, hi) = nudl_geom::bounds_of(&[corners.to_vec()]);
        let align = |c: i64, step: i64| if c < 0 { ((c - step + 1) / step) * step } else { (c / step) * step };
        lo = Point::new(lo.x.min(align(lo.x, hex_width)), lo.y.min(align(lo.y, pattern_height)));
        let mut columns: Vec<Path> = Vec::new();
        let mut x = lo.x;
        while x <= hi.x {
            let mut p: Path = Vec::new();
            let mut ax = [x + x_offset, x + distance - x_offset];
            for _ in 0..2 {
                p.reverse();
                let mut y = lo.y;
                while y <= hi.y {
                    p.push(Point::new(ax[1], y + y_offset));
                    p.push(Point::new(ax[0], y + y_short - y_offset));
                    p.push(Point::new(ax[0], y + y_short + hex_side + y_offset));
                    p.push(Point::new(ax[1], y + y_short + hex_side + y_short - y_offset));
                    p.push(Point::new(ax[1], y + y_short + hex_side + y_short + hex_side + y_offset));
                    y += y_short + hex_side + y_short + hex_side;
                }
                ax = [ax[0] + distance, ax[1] + distance];
                ax.swap(0, 1);
                x += distance;
            }
            columns.push(p.into_iter().map(|q| turn(q, -angle)).collect());
        }
        let clip = nudl_geom::to_paths(std::slice::from_ref(&r));
        let lines: Vec<Path> = nudl_geom::clip_polylines(&columns, &clip).into_iter().filter(|l| l.len() >= 2).collect();
        let connected = if spec.anchor_max < 0.05 || lines.len() <= 1 {
            chain_polylines(lines)
        } else {
            crate::infill::connect(&lines, &clip, spec.spacing, spec.anchor, spec.anchor_max)
        };
        out.extend(connected.into_iter().map(|l| l.into_iter().map(|p| Point::new(p.x + ctx.refpt.x, p.y + ctx.refpt.y)).collect::<Path>()));
    }
    out
}

/// `FillGyroid::_fill_surface_single`.
fn fill_gyroid(region: &ExPolygon, spec: &Spec<'_>, ctx: &FillCtx<'_>) -> Vec<Path> {
    let angle = (spec.angle_deg + gyroid::CORRECTION_ANGLE_DEG).to_radians();
    let shrunk = nudl_geom::offset_ex(std::slice::from_ref(region), -(scaled(0.5 * spec.spacing) as f64), Join::Miter);
    let mut out = Vec::new();
    // Bambu works in the object's frame: centre at the origin.
    let to_obj = |p: Point| {
        let q = Point::new(p.x - ctx.refpt.x, p.y - ctx.refpt.y);
        if angle.abs() >= 1e-4 { rotate(q, -angle) } else { q }
    };
    let from_obj = |p: Point| {
        let q = if angle.abs() >= 1e-4 { rotate(p, angle) } else { p };
        Point::new(q.x + ctx.refpt.x, q.y + ctx.refpt.y)
    };
    for ex in &shrunk {
        let r = ExPolygon {
            contour: ex.contour.iter().map(|&p| to_obj(p)).collect(),
            holes: ex.holes.iter().map(|h| h.iter().map(|&p| to_obj(p)).collect()).collect(),
        };
        let (mut lo, hi) = nudl_geom::bounds_of(std::slice::from_ref(&r.contour));
        let density_adjusted = (spec.density * gyroid::DENSITY_ADJUST / spec.multiline.max(1) as f64).max(0.0);
        if density_adjusted <= 0.0 {
            continue;
        }
        let distance = (scaled(spec.spacing) as f64 / density_adjusted) as i64;
        if distance <= 0 {
            continue;
        }
        let cell = (2.0 * std::f64::consts::PI * distance as f64) as i64;
        let align = |c: i64| if c < 0 { ((c - cell + 1) / cell) * cell } else { (c / cell) * cell };
        lo = Point::new(lo.x.min(align(lo.x)), lo.y.min(align(lo.y)));
        let w = ((hi.x - lo.x) as f64 / distance as f64).ceil() + 1.0;
        let h = ((hi.y - lo.y) as f64 / distance as f64).ceil() + 1.0;
        let mut waves = gyroid::waves(scaled(ctx.z) as f64, density_adjusted, spec.spacing, w, h);
        for pl in &mut waves {
            for p in pl.iter_mut() {
                *p = Point::new(p.x + lo.x, p.y + lo.y);
            }
        }
        let clip = nudl_geom::to_paths(std::slice::from_ref(&r));
        let mut lines = nudl_geom::clip_polylines(&waves, &clip);
        let min_len = scaled(0.8 * spec.spacing) as f64;
        lines.retain(|l| l.len() >= 2 && nudl_geom::length(l, false) >= min_len);
        if lines.is_empty() {
            continue;
        }
        let connected = if spec.anchor_max < 0.05 {
            chain_polylines(lines)
        } else {
            crate::infill::connect(&lines, &clip, spec.spacing, spec.anchor, spec.anchor_max)
        };
        out.extend(connected.into_iter().map(|l| l.into_iter().map(from_obj).collect::<Path>()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn cfg(sets: &[(&str, &str)]) -> nudl_profile::PrintConfig {
        let mut raw = nudl_profile::bundled::a1_standard_pla().expect("bundled profile").merged();
        for (k, v) in sets {
            raw.set_text(k, v);
        }
        nudl_profile::PrintConfig::from_raw(&raw, nudl_profile::BedType::default()).expect("config")
    }

    #[test]
    fn missing_patterns_are_reported_and_recorded() {
        let c = cfg(&[("sparse_infill_pattern", "crosshatch")]);
        let subs = substitutions(&c);
        assert_eq!(subs.len(), 1);
        assert_eq!((subs[0].key, subs[0].used), ("sparse_infill_pattern", "grid"));
        assert!(substitutions(&cfg(&[("sparse_infill_pattern", "gyroid")])).is_empty());
        assert!(substitutions(&cfg(&[("sparse_infill_pattern", "lightning")])).is_empty());
        assert!(substitutions(&cfg(&[])).is_empty());
    }

    fn square(s: f64) -> ExPolygons {
        vec![ExPolygon {
            contour: vec![point_mm(0.0, 0.0), point_mm(s, 0.0), point_mm(s, s), point_mm(0.0, s)],
            holes: Vec::new(),
        }]
    }

    #[test]
    fn every_sparse_pattern_fills_a_square() {
        let ctx = FillCtx {
            refpt: point_mm(10.0, 10.0),
            half_extent: scaled(15.0),
            z: 3.0,
            layer: 15,
            lightning: None,
        };
        let gap = crate::gap_fill::GapParams {
            perimeter_width: 0.45,
            perimeter_spacing: 0.4,
            height: 0.2,
            resolution: 0.012,
            filter_length: 0.0,
        };
        for &pattern in SPARSE_PATTERNS {
            // Lightning needs its trees (`lightning`'s own tests).
            if pattern == lightning::PATTERN {
                continue;
            }
            let spec = Spec {
                pattern,
                role: Role::SparseInfill,
                width: 0.45,
                height: 0.2,
                spacing: 0.4,
                density: 0.15,
                angle_deg: 45.0,
                alternate: true,
                round: false,
                adjust_width: false,
                anchor: 0.4,
                anchor_max: 20.0,
                multiline: 1,
                lattice: (-45.0, 45.0),
                speed_cap: 0.0,
            };
            let groups = fill(&square(20.0), &square(20.0), &spec, &ctx, &gap);
            let len: f64 = groups.iter().flat_map(|g| g.paths.iter()).map(ExtrusionPath::length_mm).sum();
            // 15% of a 20 mm square at 0.4 mm spacing is about 150 mm of line.
            assert!((60.0..400.0).contains(&len), "{pattern}: {len} mm");
        }
    }
}
