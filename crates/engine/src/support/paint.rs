//! Painted supports per layer: Bambu's `PrintObject::project_and_append_
//! custom_facets` (`PrintObject.cpp`), which projects the painted triangles
//! that face down onto the layers with `slice_mesh_slabs(..., out_bottom)`
//! (`TriangleMeshSlicer.cpp`).
//!
//! A downward-facing painted triangle (by the sign of its XY area, in
//! Bambu's 10 nm units, truncated) gives layer `k` the XY projection of its
//! part between the slicing planes `slice_z[k-1]` and `slice_z[k]`; the part
//! above the last plane is dropped. A horizontal one lying exactly on a
//! plane goes to the layer above, as Bambu's. Vertical painted enforcers
//! (zero XY area) give points instead (Bambu's `m_vertical_enforcer_points`,
//! the centroid), which the organic tree turns into small circles.
//!
//! Bambu chains the slab edges into loops; here each triangle's slab part is
//! a polygon and a layer's polygons are united, which is the same area.
//!
//! This is the internal API the support generators read: [`PaintLayers`].
//! Bambu's support volumes (enforcer/blocker modifier meshes) are not read
//! by nudl, so painting is the only source.

use nudl_geom::{Path, Paths, Point};
use nudl_paint::{SupportFacets, Vec3};
use rayon::prelude::*;

/// Painted enforcers and blockers sliced to the object's layers.
#[derive(Clone, Debug, Default)]
pub(crate) struct PaintLayers {
    /// Per layer (index = object layer), the enforced area (united). Empty
    /// when nothing is painted as enforcer; else as long as the layers.
    pub(crate) enforcers: Vec<Paths>,
    /// Per layer, the blocked area (united); empty when no blocker.
    pub(crate) blockers: Vec<Paths>,
    /// Vertical enforcer triangles: the first layer whose slicing plane is
    /// at or above the centroid, and the centroid in XY.
    pub(crate) vertical_enforcers: Vec<(usize, Point)>,
    /// The facet normal of each vertical enforcer, XY, scaled to units
    /// (Bambu's `scaled(to_2d(normal))`, the tree tips' `skin_direction`).
    pub(crate) vertical_normals: Vec<Point>,
}

impl PaintLayers {
    /// The enforced area on layer `l` (empty if none).
    pub(crate) fn enforcer(&self, l: usize) -> &[Path] {
        self.enforcers.get(l).map_or(&[], Vec::as_slice)
    }

    /// The blocked area on layer `l` (empty if none).
    pub(crate) fn blocker(&self, l: usize) -> &[Path] {
        self.blockers.get(l).map_or(&[], Vec::as_slice)
    }

    /// Bambu's `trim_tail_empty`: how many layers hold enforcers counting
    /// up to the last one that does (`enforcers.size()` in Bambu's checks).
    pub(crate) fn enforcer_layers(&self) -> usize {
        self.enforcers.iter().rposition(|p| !p.is_empty()).map_or(0, |i| i + 1)
    }

    /// Adds the support enforcer and blocker volumes' cuts per layer
    /// (Bambu's `slice_support_enforcers` / `slice_support_blockers`, which
    /// the painted areas are appended to).
    pub(crate) fn add_volumes(&mut self, enforcers: Vec<Paths>, blockers: Vec<Paths>) {
        fn merge(dst: &mut Vec<Paths>, add: Vec<Paths>) {
            if add.iter().all(Vec::is_empty) {
                return;
            }
            if dst.is_empty() {
                *dst = add;
                return;
            }
            dst.resize(dst.len().max(add.len()), Paths::new());
            dst.par_iter_mut().zip(add).for_each(|(d, a)| {
                if d.is_empty() {
                    *d = a;
                } else if !a.is_empty() {
                    d.extend(a);
                    *d = nudl_geom::union(d);
                }
            });
        }
        merge(&mut self.enforcers, enforcers);
        merge(&mut self.blockers, blockers);
    }
}

/// Bambu's face orientation for slab slicing, on XY scaled to its 10 nm
/// units and truncated (`cross2((b - a), (c - b))`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Facing {
    Up,
    Down,
    Vertical,
    Degenerate,
}

fn facing(t: &[Vec3; 3]) -> Facing {
    // `transform_mesh_vertices_for_slicing`: XY times 1e5 in float, then
    // `cast<coord_t>` (truncation).
    let s = (1.0f64 / 0.00001) as f32;
    let p = t.map(|v| ((v[0] * s) as i64, (v[1] * s) as i64));
    let (a, b, c) = (p[0], p[1], p[2]);
    let d = i128::from(b.0 - a.0) * i128::from(c.1 - b.1) - i128::from(b.1 - a.1) * i128::from(c.0 - b.0);
    if d > 0 {
        Facing::Up
    } else if d < 0 {
        Facing::Down
    } else if t[0] == t[1] || t[0] == t[2] || t[1] == t[2] {
        Facing::Degenerate
    } else {
        Facing::Vertical
    }
}

/// Keeps the part of polygon `poly` (3D) with `z >= lo` (`keep_above`) or
/// `z <= hi`.
fn clip_z(poly: &[[f64; 3]], z: f64, keep_above: bool) -> Vec<[f64; 3]> {
    let inside = |p: &[f64; 3]| if keep_above { p[2] >= z } else { p[2] <= z };
    let mut out = Vec::with_capacity(poly.len() + 2);
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        let (ia, ib) = (inside(&a), inside(&b));
        if ia {
            out.push(a);
        }
        if ia != ib {
            let t = (z - a[2]) / (b[2] - a[2]);
            out.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]), z]);
        }
    }
    out
}

/// The XY projection of each slab part of the down-facing triangles: per
/// layer, the rings (counter-clockwise).
fn project_down(tris: &[[Vec3; 3]], zs: &[f64]) -> Vec<Paths> {
    let n = zs.len();
    let mut per_layer: Vec<Paths> = vec![Paths::new(); n];
    if n == 0 {
        return per_layer;
    }
    let pieces: Vec<Vec<(usize, Path)>> = tris
        .par_iter()
        .with_min_len(256)
        .map(|t| {
            let mut out = Vec::new();
            if facing(t) != Facing::Down {
                return out;
            }
            // Bambu slices in float: the planes and the vertices' z.
            let zf: Vec<f32> = t.iter().map(|v| v[2]).collect();
            let min_z = zf[0].min(zf[1]).min(zf[2]);
            let max_z = zf[0].max(zf[1]).max(zf[2]);
            let zs32 = |k: usize| zs[k] as f32;
            // First plane >= min_z, first plane > max_z.
            let min_layer = (0..n).find(|&k| zs32(k) >= min_z).unwrap_or(n);
            let max_layer = (min_layer..n).find(|&k| zs32(k) > max_z).unwrap_or(n);
            let ring = |poly: &[[f64; 3]]| -> Path {
                // Down-facing = clockwise in XY: reverse to counter-clockwise.
                poly.iter().rev().map(|p| nudl_geom::point_mm(p[0], p[1])).collect()
            };
            let tri: Vec<[f64; 3]> = t.iter().map(|v| v.map(f64::from)).collect();
            if min_z == max_z {
                // Horizontal: on a plane it goes to the layer above.
                let k = if min_layer < n && zs32(min_layer) == min_z { min_layer + 1 } else { min_layer };
                if k < n {
                    out.push((k, ring(&tri)));
                }
                return out;
            }
            if min_layer == max_layer {
                if min_layer < n {
                    out.push((min_layer, ring(&tri)));
                }
                return out;
            }
            // Slab k: between plane k-1 and plane k; the part above the last
            // plane crossing the triangle goes to the next plane, if any.
            let last = if max_layer < n { max_layer } else { max_layer - 1 };
            for k in min_layer..=last {
                let mut poly = tri.clone();
                if k > min_layer {
                    poly = clip_z(&poly, zs[k - 1], true);
                }
                if k < max_layer {
                    poly = clip_z(&poly, zs[k], false);
                }
                if poly.len() >= 3 {
                    out.push((k, ring(&poly)));
                }
            }
            out
        })
        .collect();
    for list in pieces {
        for (k, ring) in list {
            if ring.len() >= 3 {
                per_layer[k].push(ring);
            }
        }
    }
    per_layer
        .into_par_iter()
        .map(|rings| if rings.is_empty() { rings } else { nudl_geom::union(&rings) })
        .collect()
}

/// Slices the painted supports to the layers whose slicing planes are
/// `slice_z` (ascending).
pub(crate) fn project(facets: &SupportFacets, slice_z: &[f64]) -> PaintLayers {
    if facets.is_empty() {
        return PaintLayers::default();
    }
    let keep = |v: Vec<Paths>| if v.iter().all(Vec::is_empty) { Vec::new() } else { v };
    let (enforcers, blockers) = rayon::join(
        || keep(project_down(&facets.enforcers, slice_z)),
        || keep(project_down(&facets.blockers, slice_z)),
    );
    let vertical: Vec<&[Vec3; 3]> = facets.enforcers.iter().filter(|t| facing(t) == Facing::Vertical).collect();
    let vertical_normals = vertical
        .iter()
        .map(|t| {
            // `(fb - fa).cross(fc - fa).normalized()` in float.
            let (a, b, c) = (t[0], t[1], t[2]);
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if len == 0.0 {
                return Point::new(0, 0);
            }
            Point::new((f64::from(n[0] / len) * nudl_geom::SCALE) as i64, (f64::from(n[1] / len) * nudl_geom::SCALE) as i64)
        })
        .collect();
    let vertical_enforcers = vertical
        .iter()
        .map(|t| {
            // Bambu: `(fa + fb + fc) / 3` in float, `lower_bound` on the
            // float slicing planes.
            let c = [0, 1, 2].map(|i| (t[0][i] + t[1][i] + t[2][i]) / 3.0);
            let k = slice_z.partition_point(|&z| (z as f32) < c[2]);
            (k, nudl_geom::point_mm(f64::from(c[0]), f64::from(c[1])))
        })
        .collect();
    PaintLayers {
        enforcers,
        blockers,
        vertical_enforcers,
        vertical_normals,
    }
}

/// A circle of `radius` (scaled) around `c` with Bambu's tree circle
/// resolution (`make_circle(r, SUPPORT_TREE_CIRCLE_RESOLUTION = 25)`).
pub(crate) fn circle(c: Point, radius: f64) -> Path {
    const STEPS: usize = 25;
    (0..STEPS)
        .map(|i| {
            let a = std::f64::consts::TAU * i as f64 / STEPS as f64;
            Point::new(c.x + (radius * a.cos()).round() as i64, c.y + (radius * a.sin()).round() as i64)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(p: &Paths) -> f64 {
        p.iter().map(nudl_geom::area).sum::<f64>() / (nudl_geom::SCALE * nudl_geom::SCALE)
    }

    #[test]
    fn a_painted_bottom_lands_on_the_layer_above_it() {
        // A 10 x 10 mm downward face at z = 5 (two triangles, clockwise
        // seen from above), layers sliced at 0.1, 0.3, ... 9.9.
        let z = 5.0f32;
        let tris = vec![
            [[0.0, 0.0, z], [0.0, 10.0, z], [10.0, 10.0, z]],
            [[0.0, 0.0, z], [10.0, 10.0, z], [10.0, 0.0, z]],
        ];
        let zs: Vec<f64> = (0..50).map(|i| 0.1 + 0.2 * i as f64).collect();
        let p = project(&SupportFacets { enforcers: tris, blockers: Vec::new(), fuzzy: Vec::new() }, &zs);
        assert!(p.blockers.is_empty());
        // 5.0 lies between planes 4.9 (24) and 5.1 (25).
        for (k, layer) in p.enforcers.iter().enumerate() {
            if k == 25 {
                assert!((area(layer) - 100.0).abs() < 1e-6, "{}", area(layer));
            } else {
                assert!(layer.is_empty(), "layer {k}");
            }
        }
        assert_eq!(p.enforcer_layers(), 26);
    }

    #[test]
    fn a_slanted_face_spreads_over_its_slabs_and_up_faces_are_ignored() {
        // A face going down from z 1 (y = 0) to z 2 (y = 10), facing down,
        // and its mirror facing up.
        let down = [[0.0f32, 0.0, 1.0], [0.0, 10.0, 2.0], [10.0, 0.0, 1.0]];
        let up = [down[0], down[2], down[1]];
        let zs: Vec<f64> = (0..20).map(|i| 0.1 + 0.2 * i as f64).collect();
        let p = project(&SupportFacets { enforcers: vec![down, up], blockers: Vec::new(), fuzzy: Vec::new() }, &zs);
        let total: f64 = p.enforcers.iter().map(area).sum();
        assert!((total - 50.0).abs() < 1e-3, "{total}");
        // Planes 1.1 .. 1.9 cut it: layers 5..=10 hold pieces.
        let used: Vec<usize> = (0..20).filter(|&k| !p.enforcers[k].is_empty()).collect();
        assert_eq!(used, vec![5, 6, 7, 8, 9, 10]);
        assert!(p.vertical_enforcers.is_empty());
    }

    #[test]
    fn vertical_enforcers_become_points() {
        let wall = [[0.0f32, 0.0, 1.0], [10.0, 0.0, 1.0], [0.0, 0.0, 4.0]];
        let zs: Vec<f64> = (0..20).map(|i| 0.1 + 0.2 * i as f64).collect();
        let p = project(&SupportFacets { enforcers: vec![wall], blockers: Vec::new(), fuzzy: Vec::new() }, &zs);
        assert!(p.enforcers.is_empty());
        assert_eq!(p.vertical_enforcers.len(), 1);
    }
}
