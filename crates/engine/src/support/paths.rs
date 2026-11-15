//! Support toolpaths: Bambu's `generate_support_toolpaths`,
//! `tree_supports_generate_paths` and `fill_expolygons_with_sheath_generate_paths`.
//!
//! - first layer: a wall around each island and dense lines inside (90%,
//!   at `support_angle` + 90°), with the first layer's line width;
//! - organic tree branches: one wall (two on thick branches), each loop
//!   ending in a short anchor hooked inwards;
//! - normal supports: lines at the base pattern spacing;
//! - roof and floor: interface lines, turned 90° every layer.

use nudl_geom::{ExPolygon, ExPolygons, Join, Path, Point, scaled};
use nudl_profile::PrintConfig;

use super::{Layer, SupportLayer};
use crate::toolpath::{ExtrusionPath, Role};

/// Slic3r's spacing of a line `w` wide and `h` high.
fn spacing(w: f64, h: f64) -> f64 {
    w - h * (1.0 - std::f64::consts::FRAC_PI_4)
}

/// libslic3r's `closing_ex(polygons, eps, eps + d)`: grow by `eps`, shrink
/// by `eps + d`.
fn closing(polys: &[Path], shrink: f64) -> ExPolygons {
    let eps = 10.0;
    let grown = nudl_geom::offset(&polys.to_vec(), eps, Join::Miter);
    nudl_geom::union_ex(&nudl_geom::offset(&grown, -(eps + shrink), Join::Miter))
}

fn path(role: Role, points: Path, closed: bool, width: f64, height: f64) -> ExtrusionPath {
    ExtrusionPath { role, points, closed, width, height, speed_cap: 0.0 }
}

/// The rings of `poly` as open loops (back to their start), the end clipped
/// by `clip` units (`draw_perimeters`).
fn loops(poly: &ExPolygon, clip: f64) -> Vec<Path> {
    std::iter::once(&poly.contour)
        .chain(poly.holes.iter())
        .filter(|r| r.len() >= 3)
        .map(|ring| {
            let mut pl = ring.clone();
            pl.push(ring[0]);
            clip_end(&mut pl, clip);
            pl
        })
        .filter(|pl| pl.len() >= 2)
        .collect()
}

/// Shortens a polyline by `len` units at its end.
fn clip_end(pl: &mut Path, mut len: f64) {
    while pl.len() >= 2 && len > 0.0 {
        let n = pl.len();
        let (a, b) = (pl[n - 2], pl[n - 1]);
        let d = nudl_geom::dist(a, b);
        if d <= len {
            pl.pop();
            len -= d;
        } else {
            let t = (d - len) / d;
            pl[n - 1] = Point::new(a.x + ((b.x - a.x) as f64 * t).round() as i64, a.y + ((b.y - a.y) as f64 * t).round() as i64);
            break;
        }
    }
}

/// Organic branch walls with their anchors (`tree_supports_generate_paths`).
fn tree_walls(base: &nudl_geom::Paths, width: f64, height: f64, double_wall_area: f64, out: &mut Vec<ExtrusionPath>) {
    let w = scaled(width) as f64;
    let sp = scaled(spacing(width, height)) as f64;
    let clip = sp * 0.15;
    let anchor_len = sp * 6.0;
    for mut ex in closing(base, 0.5 * w) {
        let area = ex.area();
        let mut inner = vec![ex.clone()];
        if double_wall_area > 0.0 && area > double_wall_area {
            let level2 = nudl_geom::offset2_ex(&[ex.clone()], -1.5 * w, 0.5 * w, Join::Miter);
            if let Some(first) = level2.first().cloned() {
                for l in loops(&ex, clip) {
                    out.push(path(Role::Support, l, false, width, height));
                }
                inner = level2;
                ex = first;
            }
        }
        let _ = &ex;
        for region in &inner {
            let shrunk = nudl_geom::offset_ex(std::slice::from_ref(region), -w, Join::Miter);
            let can_anchor = !nudl_geom::offset_ex(std::slice::from_ref(region), -2.0 * w, Join::Miter).is_empty();
            for mut pl in loops(region, clip) {
                if can_anchor {
                    let seam = pl[pl.len() - 1];
                    if let Some((at, ring, idx, d)) = nearest_on(&shrunk, seam)
                        && d < 3.0 * w
                    {
                        let len = nudl_geom::length(&pl, false);
                        let mut remaining = (anchor_len - d).min(len / 12.0);
                        pl.push(at);
                        // Continue along the inner ring from there.
                        let n = ring.len();
                        let mut from = at;
                        let mut k = (idx + 1) % n;
                        for _ in 0..n {
                            if remaining <= 0.0 {
                                break;
                            }
                            let to = ring[k];
                            let seg = nudl_geom::dist(from, to);
                            if seg >= remaining {
                                let t = remaining / seg;
                                pl.push(Point::new(from.x + ((to.x - from.x) as f64 * t).round() as i64, from.y + ((to.y - from.y) as f64 * t).round() as i64));
                                break;
                            }
                            pl.push(to);
                            remaining -= seg;
                            from = to;
                            k = (k + 1) % n;
                        }
                    }
                }
                out.push(path(Role::Support, pl, false, width, height));
            }
        }
    }
}

/// The nearest point on any ring of `polys` to `p`: (point, ring, index of
/// the segment's start, distance).
fn nearest_on(polys: &ExPolygons, p: Point) -> Option<(Point, Path, usize, f64)> {
    let mut best: Option<(Point, &Path, usize, f64)> = None;
    for poly in polys {
        for ring in std::iter::once(&poly.contour).chain(poly.holes.iter()) {
            let n = ring.len();
            for i in 0..n {
                let (a, b) = (ring[i], ring[(i + 1) % n]);
                let (dx, dy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
                let l2 = dx * dx + dy * dy;
                let t = if l2 > 0.0 { (((p.x - a.x) as f64 * dx + (p.y - a.y) as f64 * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
                let q = Point::new(a.x + (dx * t).round() as i64, a.y + (dy * t).round() as i64);
                let d = nudl_geom::dist(p, q);
                if best.as_ref().is_none_or(|b| d < b.3) {
                    best = Some((q, ring, i, d));
                }
            }
        }
    }
    best.map(|(q, ring, i, d)| (q, ring.clone(), i, d))
}

/// Lines filling `polys` at `angle_deg`, `step` units apart.
fn lines(polys: &[ExPolygon], angle_deg: f64, step: f64, role: Role, width: f64, height: f64, out: &mut Vec<ExtrusionPath>) {
    let max_link = step * 3.0;
    for pl in crate::infill::rectilinear(polys, angle_deg, step, max_link) {
        if pl.len() >= 2 {
            out.push(path(role, pl, false, width, height));
        }
    }
}

/// The support's extrusions on layer `index`.
pub(crate) fn toolpaths(s: &SupportLayer, index: usize, layer: Layer, cfg: &PrintConfig, tree: bool) -> Vec<ExtrusionPath> {
    let sup = &cfg.support;
    let mut out = Vec::new();
    let h = layer.height;
    let w = sup.line_width;
    let sp = spacing(w, h);
    // Interface: Bambu's interface flow is the support line width.
    let iface_density = (sp / (sup.interface_spacing + sp)).min(1.0);
    let iface_step = scaled(sp / iface_density) as f64;
    let iface_angle = if index.is_multiple_of(2) { sup.angle } else { sup.angle + 90.0 };
    if !s.roof.is_empty() {
        lines(&closing(&s.roof, 0.0), iface_angle, iface_step, Role::SupportInterface, w, h, &mut out);
    }
    if !s.floor.is_empty() {
        lines(&closing(&s.floor, 0.0), iface_angle, iface_step, Role::SupportInterface, w, h, &mut out);
    }
    if s.base.is_empty() {
        return out;
    }
    if index == 0 {
        // The pad on the bed: a wall and 90% lines, first layer width.
        let fw = cfg.first_layer_line_width;
        let fsp = spacing(fw, h);
        let fsp_u = scaled(fsp) as f64;
        let step = fsp_u / 0.9;
        for ex in closing(&s.base, 0.5 * scaled(fw) as f64) {
            for l in loops(&ex, fsp_u * 0.15) {
                out.push(path(Role::Support, l, false, fw, h));
            }
            let inner = nudl_geom::offset_ex(&[ex], -0.4 * fsp_u, Join::Miter);
            lines(&inner, sup.angle + 90.0, step, Role::Support, fw, h, &mut out);
        }
        return out;
    }
    if tree {
        let double_wall = if layer.print_z > 100.0 {
            0.1
        } else {
            // `tree_support_wall_count` -1: double walls on branches wider
            // than the filament's impact strength (PLA 13.8 mm) suggests.
            let d = scaled(13.8) as f64;
            if sup.tree_wall_count == -1 {
                0.25 * d * d * std::f64::consts::PI
            } else if sup.tree_wall_count > 1 {
                0.1
            } else {
                f64::MAX
            }
        };
        tree_walls(&s.base, w, h, double_wall, &mut out);
    } else {
        let step = scaled(sup.base_pattern_spacing + sp) as f64;
        let angle = if index.is_multiple_of(2) { sup.angle } else { sup.angle + 90.0 };
        let base = closing(&s.base, 0.0);
        lines(&base, angle, step, Role::Support, w, h, &mut out);
    }
    out
}
