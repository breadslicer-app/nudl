//! Layer heights and the slicing of the mesh into polygons per layer.

use nudl_geom::{ExPolygons, Path, Paths, Point, scaled};
use nudl_profile::PrintConfig;
use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;

use crate::SliceError;

/// One layer's place in Z, mm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LayerSpec {
    pub(crate) bottom: f64,
    pub(crate) top: f64,
    /// Where the mesh is cut: the middle of the layer.
    pub(crate) slice_z: f64,
}

impl LayerSpec {
    pub(crate) fn height(&self) -> f64 {
        self.top - self.bottom
    }
}

/// First layer at `first_layer_height`, then `layer_height`, while the middle
/// of the next layer is still inside the mesh (`max_z`).
pub(crate) fn plan(max_z: f64, cfg: &PrintConfig) -> Vec<LayerSpec> {
    let mut out = Vec::new();
    if max_z.is_nan() || max_z <= 0.0 || cfg.layer_height <= 0.0 || cfg.first_layer_height <= 0.0 {
        return out;
    }
    let mut bottom = 0.0;
    let mut h = cfg.first_layer_height;
    // Integer layer counting avoids drift: top = first + k * layer_height.
    let mut k = 0u32;
    // Where the last layer is, Bambu decides with its own running sum
    // (`generate_object_layers`: `print_z += height`), whose drift adds a
    // layer when the object's height is a multiple of the layer height
    // (23 mm at 0.4 mm: 22.7999.. + 0.2 < 23).
    let mut bambu_z = 0.0f64;
    loop {
        let slice_z = bottom + h / 2.0;
        let past = if k > 0 { bambu_z + h / 2.0 } else { slice_z };
        if past >= max_z {
            break;
        }
        bambu_z = if k == 0 { cfg.first_layer_height } else { bambu_z + h };
        let top = if k == 0 {
            cfg.first_layer_height
        } else {
            cfg.first_layer_height + f64::from(k) * cfg.layer_height
        };
        out.push(LayerSpec {
            bottom,
            top,
            slice_z,
        });
        bottom = top;
        h = cfg.layer_height;
        k += 1;
    }
    out
}

/// One of an object's layer ranges that sets its own layer height (Bambu's
/// `layer_config_ranges` with `layer_height`): `min_z..max_z` mm above the
/// bed, printed `height` mm thick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerHeightRange {
    pub min_z: f64,
    pub max_z: f64,
    pub height: f64,
}

/// libslic3r's `EPSILON`.
const EPSILON: f64 = 1e-4;

/// Bambu's `layer_height_profile_from_ranges`: `(z, height)` points, the
/// fixed first layer, each range's height over its span (trimmed by the
/// one before), `layer_height` in between and up to `max_z`.
fn profile_from_ranges(max_z: f64, cfg: &PrintConfig, ranges: &[LayerHeightRange]) -> Vec<(f64, f64)> {
    let first = cfg.first_layer_height;
    let mut sorted: Vec<LayerHeightRange> = ranges.to_vec();
    // `t_layer_config_ranges` is a map keyed by (low, high).
    sorted.sort_by(|a, b| a.min_z.total_cmp(&b.min_z).then(a.max_z.total_cmp(&b.max_z)));
    let mut non_overlapping: Vec<(f64, f64, f64)> = vec![(0.0, first, first)];
    for r in &sorted {
        let hi = r.max_z.min(max_z);
        let lo = r.min_z.max(non_overlapping.last().map_or(0.0, |l| l.1));
        if lo + EPSILON < hi {
            non_overlapping.push((lo, hi, r.height));
        }
    }
    let approx = |a: f64, b: f64| (a - b).abs() < EPSILON;
    let mut profile: Vec<(f64, f64)> = Vec::new();
    let append = |profile: &mut Vec<(f64, f64)>, z: f64, h: f64| {
        if let Some(&(last_z, last_h)) = profile.last()
            && approx(last_h, h)
        {
            if approx(last_z, z) {
                return;
            }
            if profile.len() >= 2 && approx(profile[profile.len() - 2].1, h) {
                // A third point of the same height moves the last one.
                if let Some(l) = profile.last_mut() {
                    l.0 = z;
                }
                return;
            }
        }
        profile.push((z, h));
    };
    for &(lo, hi, h) in &non_overlapping {
        let z = profile.last().map_or(0.0, |p| p.0);
        if lo > z + EPSILON {
            append(&mut profile, z, cfg.layer_height);
            append(&mut profile, lo, cfg.layer_height);
        }
        append(&mut profile, lo, h);
        append(&mut profile, hi, h);
    }
    let z = profile.last().map_or(0.0, |p| p.0);
    if z < max_z {
        append(&mut profile, z, cfg.layer_height);
        append(&mut profile, max_z, cfg.layer_height);
    }
    profile
}

/// Whether the layer ranges leave the object's layers as without them
/// (Bambu's `check_object_layers_fixed` over [`profile_from_ranges`]): the
/// first layer, then `layer_height` all the way. When not, Bambu takes the
/// object as one of variable layer heights (`has_variable_layer_heights`).
pub(crate) fn ranges_keep_layers_fixed(max_z: f64, cfg: &PrintConfig, ranges: &[LayerHeightRange]) -> bool {
    let p = profile_from_ranges(max_z, cfg, ranges);
    let approx = |a: f64, b: f64| (a - b).abs() < EPSILON;
    if p.len() != 2 && p.len() != 4 {
        return false;
    }
    let fixed_1 = approx(p[0].1, p[1].1);
    let fixed_2 = p.len() == 2 || (p[1].0 == p[2].0 && approx(p[2].1, p[3].1));
    if !fixed_1 || !fixed_2 {
        return false;
    }
    let first = cfg.first_layer_height;
    if p[1].0 < 0.5 * first + EPSILON || !approx(p[1].1, first) {
        return false;
    }
    let z_max = p[p.len() - 1].0;
    let z_2nd = first + 0.5 * cfg.layer_height;
    if z_2nd > z_max {
        return true;
    }
    z_2nd >= p[p.len() - 2].0 + EPSILON && approx(p[p.len() - 1].1, cfg.layer_height)
}

/// The layers of an object with layer ranges of their own height: Bambu's
/// `generate_object_layers` over [`profile_from_ranges`] (a running sum of
/// heights, each read where the layer starts, interpolated between profile
/// points).
pub(crate) fn plan_ranges(max_z: f64, cfg: &PrintConfig, ranges: &[LayerHeightRange]) -> Vec<LayerSpec> {
    let mut out = Vec::new();
    if max_z.is_nan() || max_z <= 0.0 || cfg.layer_height <= 0.0 || cfg.first_layer_height <= 0.0 {
        return out;
    }
    let profile = profile_from_ranges(max_z, cfg, ranges);
    // `SlicingParameters::min_layer_height`: the nozzle's, never above the
    // layer height.
    let min_h = (if cfg.min_layer_height <= 0.0 { 0.07 } else { cfg.min_layer_height.max(0.01) }).min(cfg.layer_height);
    let first = cfg.first_layer_height;
    out.push(LayerSpec { bottom: 0.0, top: first, slice_z: first / 2.0 });
    let mut print_z = first;
    let mut idx = 0usize;
    let mut slice_z = print_z + 0.5 * min_h;
    while slice_z < max_z {
        let mut height = min_h;
        if idx < profile.len() {
            let mut next = idx + 1;
            while next < profile.len() && slice_z >= profile[next].0 {
                idx = next;
                next += 1;
            }
            let (z1, h1) = profile[idx];
            height = h1;
            if next < profile.len() {
                let (z2, h2) = profile[next];
                height = h1 + (h2 - h1) * (slice_z - z1) / (z2 - z1);
            }
        }
        slice_z = print_z + 0.5 * height;
        if slice_z >= max_z || height <= 0.0 {
            break;
        }
        out.push(LayerSpec { bottom: print_z, top: print_z + height, slice_z });
        print_z += height;
        slice_z = print_z + 0.5 * min_h;
    }
    out
}

/// Bambu's adaptive layer heights (`layer_height_profile_adaptive` with the
/// variable layer height tool's default quality 0.5, `SlicingAdaptive`):
/// each layer as thick as the steepest-to-flattest face it crosses allows
/// (`1.44 * deviation * sqrt(sin / cos)` of the face normal, the deviation
/// being the layer height), between the machine's minimum and maximum, and
/// changing by at most 0.04 mm from one layer to the next.
pub(crate) fn plan_adaptive(mesh: &IndexedMesh, max_z: f64, cfg: &PrintConfig) -> Vec<LayerSpec> {
    if max_z.is_nan() || max_z <= 0.0 || cfg.first_layer_height <= 0.0 {
        return Vec::new();
    }
    // (z min, z max, |n.z|, |n.xy|) of every face, by z span.
    let v = mesh.vertices();
    let mut faces: Vec<(f32, f32, f32, f32)> = mesh
        .faces()
        .iter()
        .map(|f| {
            let [a, b, c] = f.vertices.map(|i| v[usize::from(i)]);
            let (ux, uy, uz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
            let (wx, wy, wz) = (c[0] - a[0], c[1] - a[1], c[2] - a[2]);
            let (nx, ny, nz) = (uy * wz - uz * wy, uz * wx - ux * wz, ux * wy - uy * wx);
            let len = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-12);
            let (nx, ny, nz) = (nx / len, ny / len, nz / len);
            (a[2].min(b[2]).min(c[2]), a[2].max(b[2]).max(c[2]), nz.abs(), (nx * nx + ny * ny).sqrt())
        })
        .collect();
    faces.sort_by(|p, q| p.0.total_cmp(&q.0).then(p.1.total_cmp(&q.1)));
    let (min_h, max_h) = (cfg.min_layer_height as f32, cfg.max_layer_height as f32);
    let deviation = cfg.layer_height as f32;
    let from_slope = |f: &(f32, f32, f32, f32)| {
        let by_slope = if f.2 > 1e-5 { 1.44 * deviation * (f.3 / f.2).sqrt() } else { f32::MAX };
        (deviation / 0.184).min(by_slope)
    };
    const EPS: f32 = 1e-4;
    let mut current = 0usize;
    let mut next_height = |print_z: f32| -> f32 {
        let mut height = max_h;
        let mut id = current;
        let mut first_hit = false;
        while id < faces.len() {
            let f = &faces[id];
            if f.0 >= print_z {
                break;
            }
            if f.1 > print_z {
                if !first_hit {
                    first_hit = true;
                    current = id;
                }
                if f.1 >= print_z + EPS {
                    height = height.min(from_slope(f));
                }
            }
            id += 1;
        }
        height = height.max(min_h);
        if height > min_h {
            while id < faces.len() {
                let f = &faces[id];
                if f.0 >= print_z + height {
                    break;
                }
                id += 1;
                if f.1 < print_z + EPS {
                    continue;
                }
                let reduced = from_slope(f);
                let z_diff = f.0 - print_z;
                if reduced < z_diff {
                    height = z_diff;
                } else if reduced < height {
                    height = reduced;
                }
            }
            height = height.max(min_h);
        }
        height
    };
    let mut out = vec![LayerSpec { bottom: 0.0, top: cfg.first_layer_height, slice_z: cfg.first_layer_height / 2.0 }];
    let mut print_z = cfg.first_layer_height;
    let mut last_h = cfg.first_layer_height;
    while print_z + 1e-6 < max_z {
        let mut h = f64::from(next_height(print_z as f32)).min(cfg.max_layer_height);
        // Not steeper than 0.04 mm from one layer to the next.
        if h > last_h + 0.04 {
            h = last_h + 0.04;
        } else if h < last_h - 0.04 {
            h = last_h - 0.04;
        }
        let slice_z = print_z + h / 2.0;
        if slice_z >= max_z {
            break;
        }
        out.push(LayerSpec { bottom: print_z, top: print_z + h, slice_z });
        print_z += h;
        last_h = h;
    }
    out
}

/// Cuts `mesh` at every layer's `slice_z` and returns the layer outlines as
/// polygons with holes, simplified by `cfg.resolution`. Layer 0 is shrunk by
/// the elephant-foot compensation; its outline before that comes second
/// (Bambu keeps it as the first layer's `lslices`, which the brim uses).
/// `negative`, when given, is cut out of each layer first (Bambu's negative
/// volumes, `slices_to_regions`, before the compensation).
pub(crate) fn slice_layers(
    mesh: &IndexedMesh,
    specs: &[LayerSpec],
    cfg: &PrintConfig,
    negative: Option<&[Paths]>,
) -> Result<(Vec<ExPolygons>, ExPolygons), SliceError> {
    let cut = cut_layers(mesh, specs, cfg.resolution)?;
    let efc = scaled(cfg.elephant_foot_compensation) as f64;
    let mut first_uncompensated = ExPolygons::new();
    let layers: Vec<(ExPolygons, Option<ExPolygons>)> = cut
        .into_par_iter()
        .enumerate()
        .map(|(i, paths)| {
            let mut polys = close_slices(nudl_geom::union_ex(&paths), cfg.slice_closing_radius);
            if let Some(neg) = negative.and_then(|n| n.get(i)).filter(|n| !n.is_empty()) {
                polys = nudl_geom::difference_ex(&nudl_geom::to_paths(&polys), neg);
            }
            if i == 0 && efc > 0.0 {
                // Bambu's width-aware compensation: the outer wall line plus
                // its spacing is the narrowest part it pulls in.
                let w = cfg.first_layer_line_width;
                let min_width = w + crate::perimeters::spacing(w, specs[0].height());
                let shrunk = crate::elephant_foot::compensate(&polys, min_width, cfg.elephant_foot_compensation);
                return (shrunk, Some(polys));
            }
            (polys, None)
        })
        .collect();
    let layers = layers
        .into_iter()
        .enumerate()
        .map(|(i, (polys, raw))| {
            if i == 0 {
                first_uncompensated = raw.unwrap_or_else(|| polys.clone());
            }
            polys
        })
        .collect();
    Ok((layers, first_uncompensated))
}

/// Bambu's `make_expolygons`: a layer's united cut closed by
/// `slice_closing_radius` (mm), so slivers and gaps narrower than twice it
/// merge (a sliver beside a wall is not an island of its own).
pub(crate) fn close_slices(polys: ExPolygons, radius: f64) -> ExPolygons {
    let r = scaled(radius) as f64;
    if r <= 0.0 || polys.is_empty() {
        return polys;
    }
    nudl_geom::offset2_ex(&polys, r, -r, nudl_geom::Join::Miter)
}

/// The rings of `mesh` cut at every layer's `slice_z`, simplified by
/// `resolution` (mm), with the winding non-zero union expects: what
/// [`slice_layers`] unites into outlines, and how modifiers and other
/// volumes are sliced (Bambu slices every volume the same way).
pub(crate) fn cut_layers(mesh: &IndexedMesh, specs: &[LayerSpec], resolution: f64) -> Result<Vec<Paths>, SliceError> {
    // A plane exactly on a flat face is ambiguous. sl1cer counts a face there
    // as if the plane were just above it (an up-facing face is left out, a
    // down-facing one kept); libslic3r keeps both. Where a plane sits on a
    // flat face, also cut just below it and unite the 2 cuts.
    let flat = flat_face_heights(mesh);
    let mut zs: Vec<f64> = Vec::with_capacity(specs.len() + 8);
    // For each layer, the indices of its cuts in `zs`.
    let mut cuts: Vec<(usize, Option<usize>)> = Vec::with_capacity(specs.len());
    for s in specs {
        let on_face = flat.iter().any(|&z| (z - s.slice_z).abs() < COPLANAR_TOLERANCE);
        let below = on_face.then(|| {
            zs.push(s.slice_z - COPLANAR_NUDGE);
            zs.len() - 1
        });
        zs.push(s.slice_z);
        cuts.push((zs.len() - 1, below));
    }
    let mut owned = mesh.clone();
    let stack = sc_sl1cer::slice_mesh_at_heights(&mut owned, &zs).map_err(SliceError::Mesh)?;
    let cut_layers = stack.layers();
    let eps = scaled(resolution) as f64;
    Ok(cuts
        .par_iter()
        .map(|&(at, below)| {
            let mut paths = Paths::new();
            for layer in std::iter::once(at).chain(below).map(|k| &cut_layers[k]) {
                for poly in layer.polygons() {
                    push_ring(&mut paths, poly.outer().vertices(), true);
                    for hole in poly.holes() {
                        push_ring(&mut paths, hole.vertices(), false);
                    }
                }
            }
            let paths = nudl_geom::simplify(&paths, eps, true);
            paths.into_iter().filter(|p| p.len() >= 3).collect()
        })
        .collect())
}

/// How close (mm) a slice plane must be to a flat face to count as on it.
const COPLANAR_TOLERANCE: f64 = 1e-5;
/// How far below a flat face the extra cut goes, mm.
const COPLANAR_NUDGE: f64 = 1e-4;

/// Heights of the faces lying flat (all 3 corners at one Z), deduplicated.
fn flat_face_heights(mesh: &IndexedMesh) -> Vec<f64> {
    let v = mesh.vertices();
    let mut zs: Vec<f64> = mesh
        .faces()
        .iter()
        .filter_map(|f| {
            let [a, b, c] = f.vertices.map(|i| v[usize::from(i)][2]);
            (a == b && b == c).then_some(f64::from(a))
        })
        .collect();
    zs.sort_by(f64::total_cmp);
    zs.dedup();
    zs
}

/// Appends a ring with the winding non-zero union expects: outer rings
/// counter-clockwise, holes clockwise.
fn push_ring(out: &mut Paths, ring: &[sc_sl1cer::geom2d::Point2D], outer: bool) {
    if ring.len() < 3 {
        return;
    }
    let mut path: Path = ring.iter().map(|p| Point::new(scaled(p.x), scaled(p.y))).collect();
    let ccw = nudl_geom::area(&path) > 0.0;
    if ccw != outer {
        path.reverse();
    }
    out.push(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn benchy_height_gives_240_layers() {
        let set = nudl_profile::bundled::a1_standard_pla().unwrap();
        let cfg = PrintConfig::from_raw(&set.merged(), nudl_profile::BedType::TexturedPei).unwrap();
        let specs = plan(48.0, &cfg);
        assert_eq!(specs.len(), 240);
        assert!((specs[239].top - 48.0).abs() < 1e-9);
        assert!((specs[0].slice_z - 0.1).abs() < 1e-9);
    }

    /// Bambu's slice closing: a sliver 0.05 mm off a wall joins it (it
    /// would be a sharp tail for the tree supports); 0.2 mm apart stays.
    #[test]
    fn closing_merges_slivers_next_to_a_wall() {
        let rect = |x0: f64, x1: f64| {
            let p = |x: f64, y: f64| nudl_geom::point_mm(x, y);
            vec![p(x0, 0.0), p(x1, 0.0), p(x1, 5.0), p(x0, 5.0)]
        };
        let near = nudl_geom::union_ex(&vec![rect(0.0, 10.0), rect(10.05, 10.6)]);
        assert_eq!(close_slices(near, 0.049).len(), 1);
        let far = nudl_geom::union_ex(&vec![rect(0.0, 10.0), rect(10.2, 10.8)]);
        assert_eq!(close_slices(far, 0.049).len(), 2);
    }
}
