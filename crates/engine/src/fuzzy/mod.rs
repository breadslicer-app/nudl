//! Fuzzy skin: wall loops jittered for a textured surface. A port of Bambu
//! Studio's `FuzzySkin.cpp` (`get_noise_module`, `fuzzy_polyline`,
//! `fuzzy_extrusion_line`, `should_fuzzify`, `apply_fuzzy_skin`) with its
//! noise (`noise.rs`, libnoise) and `LineSegmentation` (`segmentation.rs`):
//! a wall crossing areas of other settings (fuzzy skin painted with the
//! brush, a modifier) is cut there and each piece fuzzed by its own.
//!
//! Bambu draws the classic noise and the point spacing from an unseeded
//! generator; here they come from a generator seeded from the layer and the
//! loop, so the same model always slices the same. Points are moved as
//! nudl did before the port (one rounding of the moved point, where Bambu
//! truncates the step along the line and the shift apart: under 1 nm).

mod noise;
mod segmentation;

use nudl_geom::{scaled, ExPolygon, ExPolygons, Path, Point};
use nudl_profile::FuzzySkinConfig;

use crate::perimeters::arachne::ArachneWall;
use crate::perimeters::{IslandWalls, WallLoop};
use noise::{Perlin, RidgedMulti, Voronoi};

/// splitmix64, for reproducible noise.
pub(crate) struct Rng(u64);

impl Rng {
    /// A value in [0, 1).
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// `get_noise_module`'s modules.
enum Noise {
    /// `UniformNoise`: classic, `random_value() * 2 - 1`.
    Uniform,
    Perlin(Perlin),
    Billow(Perlin),
    /// Boxed: its spectral weights make it far the biggest.
    Ridged(Box<RidgedMulti>),
    Voronoi(Voronoi),
}

impl Noise {
    /// `get_noise_module`. Octaves are kept in Bambu's option range (1-10):
    /// libnoise throws past its own.
    fn of(cfg: &FuzzySkinConfig) -> Self {
        let scale = cfg.scale.max(0.01);
        let octaves = cfg.octaves.clamp(1, 10);
        match cfg.noise_type.as_str() {
            "perlin" => Self::Perlin(Perlin {
                frequency: 1.0 / scale,
                octave_count: octaves,
                persistence: cfg.persistence,
                ..Perlin::default()
            }),
            "billow" => Self::Billow(Perlin {
                frequency: 1.0 / scale,
                octave_count: octaves,
                persistence: cfg.persistence,
                ..Perlin::default()
            }),
            "ridgedmulti" => Self::Ridged(Box::new(RidgedMulti::new(1.0 / scale, octaves))),
            "voronoi" => Self::Voronoi(Voronoi { frequency: 1.0 / scale, displacement: 1.0, ..Voronoi::default() }),
            _ => Self::Uniform,
        }
    }

    /// `GetValue(x, y, z)`, mm (object coordinates).
    fn value(&self, x: f64, y: f64, z: f64, rng: &mut Rng) -> f64 {
        match self {
            Self::Uniform => rng.next() * 2.0 - 1.0,
            Self::Perlin(m) => m.value(x, y, z),
            Self::Billow(m) => m.billow(x, y, z),
            Self::Ridged(m) => m.value(x, y, z),
            Self::Voronoi(m) => m.value(x, y, z),
        }
    }
}

/// Where a wall is: the layer's slicing height (mm) and its object's
/// centre, the origin of Bambu's object coordinates (the noise's x and y).
#[derive(Clone, Copy, Debug)]
pub(crate) struct At {
    pub(crate) slice_z: f64,
    pub(crate) origin: Point,
}

impl At {
    fn mm(&self, x: f64, y: f64) -> (f64, f64) {
        #[allow(clippy::cast_precision_loss)]
        ((x - self.origin.x as f64) * 1e-6, (y - self.origin.y as f64) * 1e-6)
    }
}

/// `should_fuzzify`: which loops of which layers.
fn should_fuzzify(cfg: &FuzzySkinConfig, layer: usize, depth: usize, is_contour: bool) -> bool {
    let kind = cfg.kind.as_str();
    if kind == "none" || kind == "disabled_fuzzy" || kind.is_empty() {
        return false;
    }
    if !cfg.first_layer && layer == 0 {
        return false;
    }
    let contours = depth == 0 || kind == "allwalls";
    let holes = contours && (kind == "all" || kind == "allwalls");
    if is_contour {
        contours
    } else {
        holes
    }
}

/// `fuzzy_polyline`: new points every 3/4 to 5/4 of `point_distance` along
/// `poly`, each moved sideways by the noise times `thickness`. A closed
/// loop also runs from its last point to its first.
fn fuzzy_polyline(poly: &mut Path, closed: bool, at: At, cfg: &FuzzySkinConfig, rng: &mut Rng) {
    let n = poly.len();
    if n < 2 {
        return;
    }
    let thickness = scaled(cfg.thickness) as f64;
    let point_distance = scaled(cfg.point_distance) as f64;
    let min_dist = point_distance * 3.0 / 4.0;
    let range = point_distance / 2.0;
    let mut left_over = rng.next() * (min_dist / 2.0);
    let noise = Noise::of(cfg);
    let mut out = Vec::with_capacity(n * 2);
    let mut p0 = if closed { poly[n - 1] } else { poly[0] };
    for &p1 in &poly[usize::from(!closed)..] {
        let (dx, dy) = ((p1.x - p0.x) as f64, (p1.y - p0.y) as f64);
        let size = dx.hypot(dy);
        let mut d = left_over;
        while d < size {
            let t = d / size;
            let (ax, ay) = (p0.x as f64 + dx * t, p0.y as f64 + dy * t);
            let (mx, my) = at.mm(ax, ay);
            let r = noise.value(mx, my, at.slice_z, rng) * thickness;
            // perp(v) = (-y, x), normalised.
            let (px, py) = (-dy / size, dx / size);
            out.push(Point::new((ax + px * r) as i64, (ay + py * r) as i64));
            d += min_dist + rng.next() * range;
        }
        left_over = d - size;
        p0 = p1;
    }
    // Fewer than 3 points: the input stays. Bambu pads the result with
    // copies of the last point but one (its index decrement is dead code),
    // which makes a loop with a repeated point; nudl keeps the tiny loop as
    // it was (and so its classic output from before the port).
    if out.len() >= 3 {
        *poly = out;
    }
}

/// `fuzzy_extrusion_line`: an Arachne line (points with bead widths; a
/// closed one repeats its first point at the end) resampled as a loop, in
/// `fuzzy_skin_mode`: displacement moves the points, extrusion changes the
/// width, combined does both.
fn fuzzy_extrusion_line(pts: &mut Path, ws: &mut Vec<i64>, at: At, cfg: &FuzzySkinConfig, rng: &mut Rng) {
    if pts.len() < 2 || ws.len() != pts.len() {
        return;
    }
    let thickness = scaled(cfg.thickness) as f64;
    let point_distance = scaled(cfg.point_distance) as f64;
    let min_dist = point_distance * 3.0 / 4.0;
    let range = point_distance / 2.0;
    // The narrowest line extrusion and combined make, 0.01 mm.
    let min_extrusion_width = scaled(0.01) as f64;
    let mut left_over = rng.next() * (min_dist / 2.0);
    let noise = Noise::of(cfg);
    let mode = cfg.mode.as_str();
    let (mut out_p, mut out_w) = (Vec::with_capacity(pts.len() * 2), Vec::with_capacity(pts.len() * 2));
    let mut p0 = pts[0];
    for (j, &p1) in pts.iter().enumerate() {
        if p0 == p1 {
            out_p.push(p1);
            out_w.push(ws[j]);
            continue;
        }
        let w1 = ws[j] as f64;
        let (dx, dy) = ((p1.x - p0.x) as f64, (p1.y - p0.y) as f64);
        let size = dx.hypot(dy);
        let mut d = left_over;
        while d < size {
            let t = d / size;
            let (ax, ay) = (p0.x as f64 + dx * t, p0.y as f64 + dy * t);
            let (mx, my) = at.mm(ax, ay);
            let r = noise.value(mx, my, at.slice_z, rng) * thickness;
            let (px, py) = (-dy / size, dx / size);
            match mode {
                "extrusion" => {
                    out_p.push(Point::new(ax as i64, ay as i64));
                    out_w.push((w1 + r + min_extrusion_width).max(min_extrusion_width) as i64);
                }
                "combined" => {
                    let rad = (w1 + r + min_extrusion_width).max(min_extrusion_width);
                    let shift = (rad - w1) / 2.0;
                    out_p.push(Point::new((ax + px * shift) as i64, (ay + py * shift) as i64));
                    out_w.push(rad as i64);
                }
                _ => {
                    out_p.push(Point::new((ax + px * r) as i64, (ay + py * r) as i64));
                    out_w.push(ws[j]);
                }
            }
            d += min_dist + rng.next() * range;
        }
        left_over = d - size;
        p0 = p1;
    }
    // Fewer than 3 points: the input stays (see `fuzzy_polyline`).
    if out_p.len() < 3 {
        return;
    }
    let n = pts.len();
    if pts[n - 1] == pts[0] {
        let (lp, lw) = (out_p[out_p.len() - 1], out_w[out_w.len() - 1]);
        out_p[0] = lp;
        out_w[0] = lw;
    }
    *pts = out_p;
    *ws = out_w;
}

/// Bambu's `PerimeterRegion`: another region's area on this layer, whose
/// fuzzy skin settings differ from the walls' own.
#[derive(Clone, Debug)]
pub(crate) struct PerimeterRegion {
    pub(crate) expolygons: ExPolygons,
    pub(crate) cfg: FuzzySkinConfig,
}

/// `PerimeterRegion::merge_compatible_perimeter_regions`: neighbours in the
/// list with the same settings become one.
pub(crate) fn merge_compatible(regions: Vec<PerimeterRegion>) -> Vec<PerimeterRegion> {
    if regions.len() <= 1 {
        return regions;
    }
    let mut out: Vec<PerimeterRegion> = Vec::new();
    let mut count = 0;
    for r in regions {
        match out.last_mut() {
            Some(last) if last.cfg == r.cfg => {
                last.expolygons.extend(r.expolygons);
                count += 1;
            }
            _ => {
                if count > 0 {
                    union_last(&mut out);
                }
                count = 0;
                out.push(r);
            }
        }
    }
    if count > 0 {
        union_last(&mut out);
    }
    out
}

fn union_last(out: &mut [PerimeterRegion]) {
    if let Some(last) = out.last_mut() {
        last.expolygons = nudl_geom::union_ex(&nudl_geom::to_paths(&last.expolygons));
    }
}

/// The settings of each piece of a wall: `[(piece range, settings)]`.
fn region_cfg<'a>(base: &'a FuzzySkinConfig, regions: &'a [PerimeterRegion], clip_idx: usize) -> &'a FuzzySkinConfig {
    if clip_idx == 0 {
        base
    } else {
        &regions[clip_idx - 1].cfg
    }
}

fn clips(regions: &[PerimeterRegion]) -> Vec<&[ExPolygon]> {
    regions.iter().map(|r| r.expolygons.as_slice()).collect()
}

/// `apply_fuzzy_skin` on a classic loop (a closed polygon).
fn apply_on_loop(
    poly: &mut Path,
    base: &FuzzySkinConfig,
    regions: &[PerimeterRegion],
    (layer, depth, is_contour): (usize, usize, bool),
    at: At,
    rng: &mut Rng,
) {
    if poly.len() < 3 {
        return;
    }
    let whole = |poly: &mut Path, cfg: &FuzzySkinConfig, rng: &mut Rng| {
        if should_fuzzify(cfg, layer, depth, is_contour) {
            fuzzy_polyline(poly, true, at, cfg, rng);
        }
    };
    if regions.is_empty() {
        whole(poly, base, rng);
        return;
    }
    // `polygon_segmentation`: the loop as a polyline back to its start.
    let mut subject = poly.clone();
    subject.push(poly[0]);
    let ranges = segmentation::subject_segmentation(&subject, &clips(regions));
    if ranges.len() <= 1 {
        let cfg = ranges.first().map_or(base, |r| region_cfg(base, regions, r.clip_idx));
        whole(poly, cfg, rng);
        return;
    }
    let mut out: Path = Vec::with_capacity(poly.len() * 2);
    for r in &ranges {
        let cfg = region_cfg(base, regions, r.clip_idx);
        let mut piece = segmentation::polyline_segment(r, &subject);
        if should_fuzzify(cfg, layer, depth, is_contour) {
            fuzzy_polyline(&mut piece, false, at, cfg, rng);
        }
        if piece.is_empty() {
            continue;
        }
        if out.last() == piece.first() {
            out.pop();
        }
        out.extend(piece);
    }
    if out.len() > 1 && out.first() == out.last() {
        out.pop();
    }
    *poly = out;
}

/// `apply_fuzzy_skin` on an Arachne line.
fn apply_on_wall(
    w: &mut ArachneWall,
    base: &FuzzySkinConfig,
    regions: &[PerimeterRegion],
    (layer, is_contour): (usize, bool),
    at: At,
    rng: &mut Rng,
) {
    if w.points.len() < 2 || w.spacings.len() != w.points.len() {
        return;
    }
    // Bambu's closed `ExtrusionLine` repeats its first junction at the end.
    let (mut pts, mut ws) = (w.points.clone(), w.spacings.clone());
    if w.closed {
        pts.push(pts[0]);
        ws.push(ws[0]);
    }
    // Bambu fuzzes a closed line as Arachne made it (contours clockwise,
    // holes counter-clockwise) and turns it round afterwards; nudl's walls
    // are already turned (`arachne::to_wall`). Coherent noise is a function
    // of the position, so walk the way Bambu does: the samples then land on
    // the same points and move to the same side. Classic noise is random in
    // both slicers, so its walk is left as it was (same G-code as before).
    let turned = w.closed && (coherent(base) || regions.iter().any(|r| coherent(&r.cfg)));
    if turned {
        pts.reverse();
        ws.reverse();
    }
    let depth = w.inset;
    if regions.is_empty() {
        if !should_fuzzify(base, layer, depth, is_contour) {
            return;
        }
        fuzzy_extrusion_line(&mut pts, &mut ws, at, base, rng);
    } else {
        let ranges = segmentation::subject_segmentation(&pts, &clips(regions));
        let pieces: Vec<(usize, Path, Vec<i64>)> = if ranges.len() <= 1 {
            vec![(ranges.first().map_or(0, |r| r.clip_idx), pts.clone(), ws.clone())]
        } else {
            ranges
                .iter()
                .map(|r| {
                    let (p, s) = segmentation::extrusion_segment(r, &pts, &ws);
                    (r.clip_idx, p, s)
                })
                .collect()
        };
        let (mut out_p, mut out_w): (Path, Vec<i64>) = (Vec::new(), Vec::new());
        for (clip_idx, mut p, mut s) in pieces {
            let cfg = region_cfg(base, regions, clip_idx);
            if should_fuzzify(cfg, layer, depth, is_contour) {
                fuzzy_extrusion_line(&mut p, &mut s, at, cfg, rng);
            }
            if p.is_empty() {
                continue;
            }
            if out_p.last() == p.first() {
                out_p.pop();
                out_w.pop();
            }
            out_p.extend(p);
            out_w.extend(s);
        }
        pts = out_p;
        ws = out_w;
    }
    if turned {
        pts.reverse();
        ws.reverse();
    }
    if w.closed && pts.len() > 1 && pts.first() == pts.last() {
        // nudl's closed walls do not repeat their first point.
        pts.pop();
        ws.pop();
    }
    if pts.len() >= 2 {
        w.points = pts;
        w.spacings = ws;
    }
}

/// Whether `cfg`'s noise depends on the position only (not classic).
fn coherent(cfg: &FuzzySkinConfig) -> bool {
    matches!(cfg.noise_type.as_str(), "perlin" | "billow" | "ridgedmulti" | "voronoi")
}

/// Fuzzes the wall loops of layer `layer` that Bambu would: `base` are the
/// walls' own settings, `regions` the areas of other settings on the layer
/// (empty: none), `origin_of` the object centre of an island.
pub(crate) fn apply(
    islands: &mut [IslandWalls],
    layer: usize,
    slice_z: f64,
    base: &FuzzySkinConfig,
    regions: &[PerimeterRegion],
    origin_of: &dyn Fn(&IslandWalls) -> Point,
) {
    // Bambu decides it per region's walls: here per island, from the
    // regions that reach it.
    for isl in islands.iter_mut() {
        let reach: Vec<PerimeterRegion> = regions.iter().filter(|r| touches(&r.expolygons, &isl.outline)).cloned().collect();
        isl.overhang_degrees = allows_overhang_slowdown(base, &reach);
    }
    if !base.is_on() && regions.iter().all(|r| !r.cfg.is_on()) {
        return;
    }
    for (ii, isl) in islands.iter_mut().enumerate() {
        let at = At { slice_z, origin: origin_of(isl) };
        if !isl.arachne.is_empty() {
            for (wi, w) in isl.arachne.iter_mut().enumerate() {
                // Bambu passes `!is_closed || is_contour`: an open line is
                // fuzzed as a contour.
                let is_contour = !w.closed || nudl_geom::area(&w.points) > 0.0;
                let seed = (layer as u64) << 32 ^ (ii as u64) << 16 ^ wi as u64 ^ 0xA7AC;
                apply_on_wall(w, base, regions, (layer, is_contour), at, &mut Rng(seed));
            }
            // The seam placer reads the closed walls through `loops`.
            let closed = isl.arachne.iter().filter(|w| w.closed && w.points.len() >= 3);
            for (lp, w) in isl.loops.iter_mut().zip(closed) {
                lp.path = w.points.clone();
            }
            continue;
        }
        for (li, lp) in isl.loops.iter_mut().enumerate() {
            let WallLoop { path, depth, .. } = lp;
            let is_contour = nudl_geom::area(path) > 0.0;
            let seed = (layer as u64) << 32 ^ (ii as u64) << 16 ^ li as u64 ^ 0x5EED;
            apply_on_loop(path, base, regions, (layer, *depth, is_contour), at, &mut Rng(seed));
        }
    }
}

/// Whether `area` overlaps `island`.
fn touches(area: &ExPolygons, island: &ExPolygon) -> bool {
    let (lo, hi) = nudl_geom::bounds_of(std::slice::from_ref(&island.contour));
    let (alo, ahi) = nudl_geom::bounds_of(&nudl_geom::to_paths(area));
    if alo.x > hi.x || ahi.x < lo.x || alo.y > hi.y || ahi.y < lo.y {
        return false;
    }
    !nudl_geom::intersection(&nudl_geom::to_paths(area), &island.to_paths()).is_empty()
}

/// The settings of a region's painted fuzzy skin (Bambu's
/// `FuzzySkinPaintedRegion`): the region's own with `fuzzy_skin = all`,
/// unless the region has `disabled_fuzzy`.
pub(crate) fn painted_cfg(cfg: &FuzzySkinConfig) -> FuzzySkinConfig {
    let mut out = cfg.clone();
    if out.kind != "disabled_fuzzy" {
        "all".clone_into(&mut out.kind);
    }
    out
}

/// The painted fuzzy skin band of each layer (Bambu's
/// `fuzzy_skin_segmentation_by_painting`), from the layers' outlines
/// `slices`, their slicing heights and the painted triangles. Empty when
/// nothing is painted or no region's painted settings differ from its own
/// (`configs`), as Bambu then has no painted region.
pub(crate) fn painted_bands(
    slices: &[ExPolygons],
    slice_z: &[f64],
    facets: &[[nudl_paint::Vec3; 3]],
    configs: &[&nudl_profile::PrintConfig],
) -> Vec<ExPolygons> {
    if facets.is_empty() || configs.iter().all(|c| painted_cfg(&c.fuzzy_skin) == c.fuzzy_skin) {
        return Vec::new();
    }
    // The widest outer wall of the object's regions (not the first layer's).
    let max_width = configs
        .iter()
        .map(|c| crate::perimeters::LayerWidths::for_layer(c, false).outer)
        .fold(0.0f64, f64::max);
    crate::mmu_segmentation::fuzzy_skin_segmentation(slices, slice_z, facets, max_width)
}

/// Bambu's `apply_fuzzy_skin_segmentation` on one layer's group of regions
/// whose walls are made together, and the base region `Layer::make_perimeters`
/// then picks: `members` are the regions' slices and fuzzy skin settings in
/// region order, `band` the layer's painted fuzzy skin. Each region gives
/// its slices inside the band to its painted region (which comes after
/// every region) and keeps the rest, opened by 5 µm. The first region left
/// with slices sets the walls' own settings (returned); the others whose
/// settings differ are the `PerimeterRegions`.
pub(crate) fn painted_regions(
    members: &[(&ExPolygons, &FuzzySkinConfig)],
    band: &ExPolygons,
) -> (FuzzySkinConfig, Vec<PerimeterRegion>) {
    let (blo, bhi) = nudl_geom::bounds_of(&nudl_geom::to_paths(band));
    let band_paths = nudl_geom::to_paths(band);
    let mut parents: Vec<(ExPolygons, FuzzySkinConfig)> = Vec::new();
    let mut children: Vec<(ExPolygons, FuzzySkinConfig)> = Vec::new();
    for &(slices, cfg) in members {
        let painted = painted_cfg(cfg);
        let own = nudl_geom::to_paths(slices);
        let (lo, hi) = nudl_geom::bounds_of(&own);
        let overlap = hi.x >= blo.x && lo.x <= bhi.x && hi.y >= blo.y && lo.y <= bhi.y;
        // Not trimmed by itself: a region already painted-like keeps all.
        if !overlap || painted == *cfg {
            parents.push((slices.clone(), cfg.clone()));
            continue;
        }
        let stolen = nudl_geom::intersection_ex(&own, &band_paths);
        if !stolen.is_empty() {
            match children.iter_mut().find(|(_, c)| *c == painted) {
                Some((e, _)) => *e = nudl_geom::union_ex(&nudl_geom::to_paths(&[std::mem::take(e), stolen].concat())),
                None => children.push((stolen, painted)),
            }
        }
        let mut rest = nudl_geom::difference_ex(&own, &band_paths);
        if !rest.is_empty() {
            let d = scaled(5.0 * 1e-4) as f64;
            rest = nudl_geom::offset2_ex(&rest, -d, d, nudl_geom::Join::Miter);
        }
        if !rest.is_empty() {
            parents.push((rest, cfg.clone()));
        }
    }
    let mut all = parents.into_iter().chain(children);
    let Some((_, base)) = all.next() else {
        return (members[0].1.clone(), Vec::new());
    };
    let regions = all
        .filter(|(_, c)| *c != base)
        .map(|(expolygons, cfg)| PerimeterRegion { expolygons, cfg })
        .collect();
    (base, merge_compatible(regions))
}

/// Bambu's `fuzzy_skin_allows_overhang_slowdown`: overhang speeds only
/// when fuzzy skin is off for the walls and nothing on the layer differs.
pub(crate) fn allows_overhang_slowdown(base: &FuzzySkinConfig, regions: &[PerimeterRegion]) -> bool {
    base.kind == "disabled_fuzzy" || (matches!(base.kind.as_str(), "none" | "") && regions.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn cfg(kind: &str) -> FuzzySkinConfig {
        FuzzySkinConfig {
            kind: kind.to_owned(),
            thickness: 0.3,
            point_distance: 0.8,
            first_layer: false,
            noise_type: "classic".into(),
            scale: 1.0,
            octaves: 4,
            persistence: 0.5,
            mode: "displacement".into(),
        }
    }

    const AT: At = At { slice_z: 0.3, origin: Point { x: 0, y: 0 } };

    fn square() -> Path {
        vec![point_mm(0.0, 0.0), point_mm(10.0, 0.0), point_mm(10.0, 10.0), point_mm(0.0, 10.0)]
    }

    fn edge_distance(p: &Point) -> f64 {
        let (x, y) = (nudl_geom::unscaled(p.x), nudl_geom::unscaled(p.y));
        x.abs().min((x - 10.0).abs()).min(y.abs()).min((y - 10.0).abs())
    }

    #[test]
    fn outer_loops_get_points_within_the_thickness() {
        let mut f = square();
        fuzzy_polyline(&mut f, true, AT, &cfg("external"), &mut Rng(1));
        // ~40 mm / 0.8 mm.
        assert!(f.len() > 35 && f.len() < 70, "{}", f.len());
        assert!(f.iter().all(|p| edge_distance(p) <= 0.3 + 1e-6));
        // Same seed, same skin.
        let mut g = square();
        fuzzy_polyline(&mut g, true, AT, &cfg("external"), &mut Rng(1));
        assert_eq!(f, g);
    }

    #[test]
    fn coherent_noise_types_stay_within_the_thickness_and_repeat() {
        for noise in ["perlin", "billow", "ridgedmulti", "voronoi"] {
            let mut c = cfg("external");
            c.noise_type = noise.into();
            let mut f = square();
            fuzzy_polyline(&mut f, true, AT, &c, &mut Rng(1));
            // Billow and ridged reach past 1 (Bambu does not clamp them).
            let limit = if matches!(noise, "billow" | "ridgedmulti") { 0.3 * 2.0 } else { 0.3 * 1.5 };
            assert!(f.iter().all(|p| edge_distance(p) <= limit), "{noise}");
            // The noise is a function of the place: a different spacing
            // seed moves points along the wall, not their offset's field.
            let mut g = square();
            fuzzy_polyline(&mut g, true, AT, &c, &mut Rng(1));
            assert_eq!(f, g, "{noise}");
        }
    }

    #[test]
    fn arachne_walls_keep_their_widths_and_close() {
        let mut w = ArachneWall {
            points: square(),
            spacings: vec![400_000, 450_000, 400_000, 380_000],
            closed: true,
            inset: 0,
        };
        apply_on_wall(&mut w, &cfg("external"), &[], (3, true), AT, &mut Rng(7));
        assert_eq!(w.points.len(), w.spacings.len());
        assert!(w.points.len() > 35);
        assert!(w.spacings.iter().all(|s| [400_000, 450_000, 380_000].contains(s)));
        assert!(w.closed && w.points[0] != w.points[w.points.len() - 1]);
    }

    #[test]
    fn extrusion_mode_keeps_the_line_and_varies_the_width() {
        let mut c = cfg("external");
        c.mode = "extrusion".into();
        let mut w = ArachneWall { points: square(), spacings: vec![420_000; 4], closed: true, inset: 0 };
        apply_on_wall(&mut w, &c, &[], (3, true), AT, &mut Rng(7));
        assert!(w.points.iter().all(|p| edge_distance(p) < 1e-5));
        assert!(w.spacings.iter().any(|&s| s != 420_000));
        assert!(w.spacings.iter().all(|&s| (110_000..=730_000).contains(&s)), "{:?}", w.spacings);
        c.mode = "combined".into();
        let mut w2 = ArachneWall { points: square(), spacings: vec![420_000; 4], closed: true, inset: 0 };
        apply_on_wall(&mut w2, &c, &[], (3, true), AT, &mut Rng(7));
        assert!(w2.points.iter().any(|p| edge_distance(p) > 1e-3));
    }

    #[test]
    fn a_painted_area_fuzzes_only_its_part_of_the_loop() {
        // Fuzzy skin off, a painted area over the left side.
        let painted = PerimeterRegion {
            expolygons: vec![ExPolygon {
                contour: vec![point_mm(-1.0, -1.0), point_mm(3.0, -1.0), point_mm(3.0, 11.0), point_mm(-1.0, 11.0)],
                holes: Vec::new(),
            }],
            cfg: cfg("all"),
        };
        let mut f = square();
        apply_on_loop(&mut f, &cfg("none"), std::slice::from_ref(&painted), (3, 0, true), AT, &mut Rng(3));
        // The right side is untouched: its corners are still there.
        assert!(f.contains(&point_mm(10.0, 0.0)) && f.contains(&point_mm(10.0, 10.0)));
        // The left side got many new points, off the line.
        let left = f.iter().filter(|p| nudl_geom::unscaled(p.x) < 2.9).count();
        assert!(left > 10, "{f:?}");
        assert!(f.iter().any(|p| nudl_geom::unscaled(p.x) < 0.0));
        assert!(!allows_overhang_slowdown(&cfg("none"), &[painted]));
        assert!(allows_overhang_slowdown(&cfg("none"), &[]));
    }

    #[test]
    fn which_loops() {
        let c = cfg("external");
        assert!(should_fuzzify(&c, 3, 0, true));
        assert!(!should_fuzzify(&c, 3, 0, false));
        assert!(!should_fuzzify(&c, 0, 0, true));
        assert!(!should_fuzzify(&c, 3, 1, true));
        assert!(should_fuzzify(&cfg("all"), 3, 0, false));
        assert!(should_fuzzify(&cfg("allwalls"), 3, 2, false));
        assert!(!should_fuzzify(&cfg("none"), 3, 0, true));
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> ExPolygons {
        vec![ExPolygon {
            contour: vec![point_mm(x0, y0), point_mm(x1, y0), point_mm(x1, y1), point_mm(x0, y1)],
            holes: Vec::new(),
        }]
    }

    #[test]
    fn a_painted_band_is_a_region_of_its_own_with_fuzzy_skin_all() {
        let slices = rect(0.0, 0.0, 10.0, 10.0);
        let band = rect(9.5, 0.0, 10.0, 10.0);
        let none = cfg("none");
        let (base, regions) = painted_regions(&[(&slices, &none)], &band);
        assert_eq!(base.kind, "none");
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].cfg.kind, "all");
        let area = nudl_geom::total_area(&regions[0].expolygons) / 1e12;
        assert!((area - 5.0).abs() < 1e-6, "{area}");
        // Painted all round: the painted settings are the walls' own.
        let (base, regions) = painted_regions(&[(&slices, &none)], &rect(-1.0, -1.0, 11.0, 11.0));
        assert_eq!((base.kind.as_str(), regions.len()), ("all", 0));
        // `disabled_fuzzy` ignores painting, `all` has nothing to add.
        for kind in ["disabled_fuzzy", "all"] {
            let own = cfg(kind);
            let (base, regions) = painted_regions(&[(&slices, &own)], &band);
            assert_eq!((base.kind.as_str(), regions.len()), (kind, 0));
        }
        // `external` paints as `all`, keeping its other settings.
        let mut ext = cfg("external");
        ext.noise_type = "perlin".into();
        let (base, regions) = painted_regions(&[(&slices, &ext)], &band);
        assert_eq!(base.kind, "external");
        assert_eq!((regions[0].cfg.kind.as_str(), regions[0].cfg.noise_type.as_str()), ("all", "perlin"));
    }

    #[test]
    fn only_the_island_a_painted_band_reaches_loses_its_overhang_degrees() {
        let island = |x0: f64| IslandWalls {
            outline: rect(x0, 0.0, x0 + 10.0, 10.0).remove(0),
            loops: Vec::new(),
            fill_base: ExPolygons::new(),
            gap_fill: Vec::new(),
            arachne: Vec::new(),
            overhang_degrees: true,
        };
        // Two objects on a layer, the band on the first one's +x side.
        let mut islands = vec![island(0.0), island(20.0)];
        let slices: ExPolygons = islands.iter().map(|i| i.outline.clone()).collect();
        let none = cfg("none");
        let (base, regions) = painted_regions(&[(&slices, &none)], &rect(9.5, 0.0, 10.0, 10.0));
        apply(&mut islands, 1, 1.0, &base, &regions, &|_| Point::new(0, 0));
        assert_eq!(islands.iter().map(|i| i.overhang_degrees).collect::<Vec<_>>(), [false, true]);
        // Fuzzy skin on the whole plate reaches both.
        let (base, regions) = (cfg("external"), Vec::new());
        apply(&mut islands, 1, 1.0, &base, &regions, &|_| Point::new(0, 0));
        assert!(islands.iter().all(|i| !i.overhang_degrees));
    }
}
