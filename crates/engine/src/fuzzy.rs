//! Fuzzy skin: wall loops jittered sideways for a textured surface. A port
//! of Bambu Studio's `FuzzySkin.cpp` (`fuzzy_polyline`, `should_fuzzify`)
//! with its classic uniform noise. Bambu draws the noise from an unseeded
//! generator; here it is seeded from the layer and the loop, so the same
//! model always slices the same.

use nudl_geom::{Path, Point, scaled};
use nudl_profile::FuzzySkinConfig;

use crate::perimeters::arachne::ArachneWall;
use crate::perimeters::{IslandWalls, WallLoop};

/// splitmix64, for reproducible noise.
struct Rng(u64);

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
    if is_contour { contours } else { holes }
}

/// `fuzzy_polyline` on a closed loop: new points every 3/4 to 5/4 of
/// `point_distance` along it, each moved sideways by up to `thickness`.
fn fuzzy_loop(poly: &Path, cfg: &FuzzySkinConfig, rng: &mut Rng) -> Path {
    let n = poly.len();
    if n < 3 {
        return poly.clone();
    }
    let thickness = scaled(cfg.thickness) as f64;
    let point_distance = scaled(cfg.point_distance) as f64;
    let min_dist = point_distance * 3.0 / 4.0;
    let range = point_distance / 2.0;
    let mut left_over = rng.next() * (min_dist / 2.0);
    let mut out = Vec::with_capacity(n * 2);
    let mut p0 = poly[n - 1];
    for &p1 in poly {
        let (dx, dy) = ((p1.x - p0.x) as f64, (p1.y - p0.y) as f64);
        let size = dx.hypot(dy);
        let mut d = left_over;
        while d < size {
            let t = d / size;
            let (ax, ay) = (p0.x as f64 + dx * t, p0.y as f64 + dy * t);
            let r = (rng.next() * 2.0 - 1.0) * thickness;
            // perp(v) = (-y, x), normalised.
            let (px, py) = (-dy / size, dx / size);
            out.push(Point::new((ax + px * r) as i64, (ay + py * r) as i64));
            d += min_dist + rng.next() * range;
        }
        left_over = d - size;
        p0 = p1;
    }
    if out.len() < 3 {
        return poly.clone();
    }
    out
}

/// `fuzzy_extrusion_line` in its default displacement mode: an Arachne
/// wall resampled like a loop, each new point keeping the bead width of the
/// segment's end. A closed wall ends where it starts.
fn fuzzy_wall(w: &ArachneWall, cfg: &FuzzySkinConfig, rng: &mut Rng) -> ArachneWall {
    let mut pts = w.points.clone();
    let mut sps = w.spacings.clone();
    if pts.len() < 2 || sps.len() != pts.len() {
        return w.clone();
    }
    if w.closed {
        pts.push(pts[0]);
        sps.push(sps[0]);
    }
    let thickness = scaled(cfg.thickness) as f64;
    let point_distance = scaled(cfg.point_distance) as f64;
    let min_dist = point_distance * 3.0 / 4.0;
    let range = point_distance / 2.0;
    let mut left_over = rng.next() * (min_dist / 2.0);
    let (mut out_p, mut out_s) = (Vec::with_capacity(pts.len() * 2), Vec::with_capacity(pts.len() * 2));
    let mut p0 = pts[0];
    for (j, &p1) in pts.iter().enumerate() {
        if p0 == p1 {
            out_p.push(p1);
            out_s.push(sps[j]);
            continue;
        }
        let (dx, dy) = ((p1.x - p0.x) as f64, (p1.y - p0.y) as f64);
        let size = dx.hypot(dy);
        let mut d = left_over;
        while d < size {
            let t = d / size;
            let (ax, ay) = (p0.x as f64 + dx * t, p0.y as f64 + dy * t);
            let r = (rng.next() * 2.0 - 1.0) * thickness;
            let (px, py) = (-dy / size, dx / size);
            out_p.push(Point::new((ax + px * r) as i64, (ay + py * r) as i64));
            out_s.push(sps[j]);
            d += min_dist + rng.next() * range;
        }
        left_over = d - size;
        p0 = p1;
    }
    if out_p.len() < 3 {
        return w.clone();
    }
    if w.closed {
        // The start moves onto the end, which is then dropped: closed walls
        // do not repeat their first point.
        let (lp, ls) = (out_p.pop().unwrap_or(out_p[0]), out_s.pop().unwrap_or(out_s[0]));
        out_p[0] = lp;
        out_s[0] = ls;
    }
    ArachneWall { points: out_p, spacings: out_s, closed: w.closed, inset: w.inset }
}

/// Fuzzes the wall loops of layer `layer` that Bambu would.
pub(crate) fn apply(islands: &mut [IslandWalls], layer: usize, cfg: &FuzzySkinConfig) {
    for (ii, isl) in islands.iter_mut().enumerate() {
        if !isl.arachne.is_empty() {
            for (wi, w) in isl.arachne.iter_mut().enumerate() {
                // An open Arachne line is neither contour nor hole: Bambu's
                // `is_contour()` is false for it.
                let is_contour = w.closed && nudl_geom::area(&w.points) > 0.0;
                if !should_fuzzify(cfg, layer, w.inset, is_contour) {
                    continue;
                }
                let seed = (layer as u64) << 32 ^ (ii as u64) << 16 ^ wi as u64 ^ 0xA7AC;
                *w = fuzzy_wall(w, cfg, &mut Rng(seed));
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
            if !should_fuzzify(cfg, layer, *depth, is_contour) {
                continue;
            }
            let seed = (layer as u64) << 32 ^ (ii as u64) << 16 ^ li as u64 ^ 0x5EED;
            let mut rng = Rng(seed);
            *path = fuzzy_loop(path, cfg, &mut rng);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn cfg(kind: &str) -> FuzzySkinConfig {
        FuzzySkinConfig { kind: kind.to_owned(), thickness: 0.3, point_distance: 0.8, first_layer: false }
    }

    #[test]
    fn outer_loops_get_points_within_the_thickness() {
        let sq: Path = vec![point_mm(0.0, 0.0), point_mm(10.0, 0.0), point_mm(10.0, 10.0), point_mm(0.0, 10.0)];
        let f = fuzzy_loop(&sq, &cfg("external"), &mut Rng(1));
        // ~40 mm / 0.8 mm.
        assert!(f.len() > 35 && f.len() < 70, "{}", f.len());
        for p in &f {
            let (x, y) = (nudl_geom::unscaled(p.x), nudl_geom::unscaled(p.y));
            let edge = x.abs().min((x - 10.0).abs()).min(y.abs()).min((y - 10.0).abs());
            assert!(edge <= 0.3 + 1e-6, "{x},{y}");
        }
        // Same seed, same skin.
        assert_eq!(f, fuzzy_loop(&sq, &cfg("external"), &mut Rng(1)));
    }

    #[test]
    fn arachne_walls_keep_their_widths_and_close() {
        let sq: Path = vec![point_mm(0.0, 0.0), point_mm(10.0, 0.0), point_mm(10.0, 10.0), point_mm(0.0, 10.0)];
        let w = ArachneWall { points: sq, spacings: vec![400_000, 450_000, 400_000, 380_000], closed: true, inset: 0 };
        let f = fuzzy_wall(&w, &cfg("external"), &mut Rng(7));
        assert_eq!(f.points.len(), f.spacings.len());
        assert!(f.points.len() > 35);
        assert!(f.spacings.iter().all(|s| [400_000, 450_000, 380_000].contains(s)));
        assert!(f.closed && f.points[0] != f.points[f.points.len() - 1]);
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
}
