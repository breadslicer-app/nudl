//! Bambu's variable layer height: an object's layer height profile, made
//! adaptive, smoothed or edited, and the object's layers from it
//! (`libslic3r/Slicing.cpp`, `libslic3r/SlicingAdaptive.cpp`, Bambu Studio
//! 02.07.01.62).
//!
//! A profile is Bambu's flat list `z0, h0, z1, h1, ...`: points in mm above
//! the object's bottom, the layer height between two points interpolated,
//! the last point at the object's top. Bambu keeps one per object
//! (`ModelObject::layer_height_profile`, `Metadata/layer_heights_profile.txt`
//! in a 3MF); an object without one prints with its layer ranges' profile
//! ([`layer_height_profile_from_ranges`]).

use nudl_profile::PrintConfig;
use sc_mesh_core::IndexedMesh;

use crate::layers::{LayerHeightRange, LayerSpec};

/// libslic3r's `EPSILON`.
const EPSILON: f64 = 1e-4;
/// `Slicing.cpp` `MIN_LAYER_HEIGHT`.
const MIN_LAYER_HEIGHT: f64 = 0.01;
/// `Slicing.cpp` `MIN_LAYER_HEIGHT_DEFAULT`.
const MIN_LAYER_HEIGHT_DEFAULT: f64 = 0.07;
/// `Slicing.cpp` `LAYER_HEIGHT_CHANGE_STEP` (BBS: no steeper change).
const LAYER_HEIGHT_CHANGE_STEP: f64 = 0.04;

/// libslic3r's `lerp`: `(1 - t) * a + t * b`.
fn lerp(a: f64, b: f64, t: f64) -> f64 {
    (1.0 - t) * a + t * b
}

/// libslic3r's `is_approx` with `EPSILON`.
fn is_approx(a: f64, b: f64) -> bool {
    (a - b).abs() < EPSILON
}

/// What of Bambu's `SlicingParameters` the profile uses, for one object.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlicingParams {
    pub layer_height: f64,
    /// The first layer's height (`initial_layer_print_height`).
    pub first_object_layer_height: f64,
    /// The variable layer height's limits (the nozzle's, widened to take
    /// `layer_height`).
    pub min_layer_height: f64,
    pub max_layer_height: f64,
    /// The object's height (`object_print_z_height`), mm.
    pub object_height: f64,
}

impl SlicingParams {
    /// Bambu's `SlicingParameters::create_from_config` for an object
    /// `object_height` mm tall printed with `cfg` (one nozzle; nudl prints
    /// no raft).
    #[must_use]
    pub fn new(cfg: &PrintConfig, object_height: f64) -> Self {
        // `min_layer_height_from_nozzle` / `max_layer_height_from_nozzle`.
        let min_from_nozzle = if cfg.min_layer_height == 0.0 { MIN_LAYER_HEIGHT_DEFAULT } else { MIN_LAYER_HEIGHT.max(cfg.min_layer_height) };
        let max_from_nozzle = min_from_nozzle.max(if cfg.max_layer_height == 0.0 { 0.75 * cfg.nozzle_diameter } else { cfg.max_layer_height });
        let first = if cfg.first_layer_height <= 0.0 { cfg.layer_height } else { cfg.first_layer_height };
        Self {
            layer_height: cfg.layer_height,
            first_object_layer_height: first,
            min_layer_height: MIN_LAYER_HEIGHT.max(min_from_nozzle).min(cfg.layer_height),
            max_layer_height: f64::MAX.min(max_from_nozzle).max(cfg.layer_height),
            object_height,
        }
    }

    /// `first_object_layer_height_fixed`: `!has_raft() ||
    /// first_object_layer_bridging`; nudl prints no raft.
    #[allow(clippy::unused_self)]
    fn first_object_layer_height_fixed(&self) -> bool {
        true
    }
}

/// Bambu's `layer_height_profile_from_ranges`: the fixed first layer, each
/// range's height over its span (trimmed by the one before), `layer_height`
/// in between and up to the object's top.
#[must_use]
pub fn layer_height_profile_from_ranges(params: &SlicingParams, ranges: &[LayerHeightRange]) -> Vec<f64> {
    // 1) Trim the ranges one by the other; the first layer when fixed.
    let mut sorted: Vec<LayerHeightRange> = ranges.to_vec();
    // `t_layer_config_ranges` is a map keyed by (low, high).
    sorted.sort_by(|a, b| a.min_z.total_cmp(&b.min_z).then(a.max_z.total_cmp(&b.max_z)));
    let mut non_overlapping: Vec<(f64, f64, f64)> = Vec::with_capacity(sorted.len() + 1);
    if params.first_object_layer_height_fixed() {
        non_overlapping.push((0.0, params.first_object_layer_height, params.first_object_layer_height));
    }
    for r in &sorted {
        let mut lo = r.min_z;
        let hi = r.max_z.min(params.object_height);
        if let Some(last) = non_overlapping.last() {
            lo = lo.max(last.1);
        }
        if lo + EPSILON < hi {
            non_overlapping.push((lo, hi, r.height));
        }
    }
    // 2) The profile, `layer_height` where no range says.
    let mut profile: Vec<f64> = Vec::new();
    let last_z = |p: &Vec<f64>| if p.is_empty() { 0.0 } else { p[p.len() - 2] };
    let lh_append = |p: &mut Vec<f64>, z: f64, h: f64| {
        if !p.is_empty() {
            let last_z_matches = is_approx(p[p.len() - 2], z);
            let last_h_matches = is_approx(p[p.len() - 1], h);
            if last_h_matches {
                if last_z_matches {
                    // Drop a duplicate.
                    return;
                }
                if p.len() >= 4 && is_approx(p[p.len() - 3], h) {
                    // Third repetition of the same height: move the last z.
                    let n = p.len();
                    p[n - 2] = z;
                    return;
                }
            }
        }
        p.push(z);
        p.push(h);
    };
    for &(lo, hi, height) in &non_overlapping {
        let z = last_z(&profile);
        if lo > z + EPSILON {
            lh_append(&mut profile, z, params.layer_height);
            lh_append(&mut profile, lo, params.layer_height);
        }
        lh_append(&mut profile, lo, height);
        lh_append(&mut profile, hi, height);
    }
    let z = last_z(&profile);
    if z < params.object_height {
        lh_append(&mut profile, z, params.layer_height);
        lh_append(&mut profile, params.object_height, params.layer_height);
    }
    profile
}

/// `SlicingAdaptive::FaceZ`: a face's Z span and the cosine and sine of its
/// normal towards Z.
#[derive(Clone, Copy, Debug)]
struct FaceZ {
    z_span: (f32, f32),
    n_cos: f32,
    n_sin: f32,
}

/// `SlicingAdaptive.cpp` `layer_height_from_slope` (Vojtech's formula
/// clamped to the roughness at 90 degrees).
fn layer_height_from_slope(face: &FaceZ, max_surface_deviation: f32) -> f32 {
    let by_slope = if f64::from(face.n_cos) > 1e-5 {
        (1.44 * f64::from(max_surface_deviation) * f64::from((face.n_sin / face.n_cos).sqrt())) as f32
    } else {
        f32::MAX
    };
    (max_surface_deviation / 0.184).min(by_slope)
}

/// Eigen's `normalized`: divided by its norm, left as is when that is 0.
fn normalized(v: [f32; 3]) -> [f32; 3] {
    let sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if sq > 0.0 {
        let norm = sq.sqrt();
        v.map(|x| x / norm)
    } else {
        v
    }
}

/// `SlicingAdaptive::prepare`: the faces of `mesh` (the object in bed
/// space, as its first instance places it), sorted by their Z span.
fn prepare(mesh: &IndexedMesh) -> Vec<FaceZ> {
    let v = mesh.vertices();
    let mut faces: Vec<FaceZ> = mesh
        .faces()
        .iter()
        .map(|f| {
            let [a, b, c] = f.vertices.map(|i| v[usize::from(i)]);
            // `TriangleMesh.hpp` `face_normal_normalized`: (b - a) x (c - b),
            // normalized twice (`face_normal` already normalizes), in floats.
            let (ux, uy, uz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
            let (wx, wy, wz) = (c[0] - b[0], c[1] - b[1], c[2] - b[2]);
            let n = normalized(normalized([uy * wz - uz * wy, uz * wx - ux * wz, ux * wy - uy * wx]));
            let [nx, ny, nz] = n;
            FaceZ {
                z_span: (a[2].min(b[2]).min(c[2]), a[2].max(b[2]).max(c[2])),
                n_cos: nz.abs(),
                n_sin: (nx * nx + ny * ny).sqrt(),
            }
        })
        .collect();
    // `std::sort` by the (min, max) pair.
    faces.sort_by(|p, q| p.z_span.0.total_cmp(&q.z_span.0).then(p.z_span.1.total_cmp(&q.z_span.1)));
    faces
}

/// `SlicingAdaptive::next_layer_height`: the height of the layer from
/// `print_z` up; `current_facet` is where the next call starts.
fn next_layer_height(faces: &[FaceZ], params: &SlicingParams, print_z: f32, quality_factor: f32, current_facet: &mut usize) -> f32 {
    let mut height = params.max_layer_height as f32;
    // Vojtech's formula for the triangle area error metric.
    let (delta_min, delta_mid, delta_max) = (params.min_layer_height, params.layer_height, params.max_layer_height);
    let max_surface_deviation = if quality_factor < 0.5 {
        lerp(delta_min, delta_mid, 2.0 * f64::from(quality_factor))
    } else {
        lerp(delta_max, delta_mid, 2.0 * (1.0 - f64::from(quality_factor)))
    } as f32;
    let pz = f64::from(print_z);
    // Every face crossing the layer's bottom.
    let mut ordered_id = *current_facet;
    let mut first_hit = false;
    while ordered_id < faces.len() {
        let zspan = faces[ordered_id].z_span;
        if zspan.0 >= print_z {
            break;
        }
        if zspan.1 > print_z {
            if !first_hit {
                first_hit = true;
                *current_facet = ordered_id;
            }
            // Skip touching faces, which could give small cusp values.
            if f64::from(zspan.1) < pz + EPSILON {
                ordered_id += 1;
                continue;
            }
            height = height.min(layer_height_from_slope(&faces[ordered_id], max_surface_deviation));
        }
        ordered_id += 1;
    }
    // The printer's lower limit.
    height = height.max(params.min_layer_height as f32);
    // Sloped faces starting inside the layer.
    if height > params.min_layer_height as f32 {
        while ordered_id < faces.len() {
            let zspan = faces[ordered_id].z_span;
            if zspan.0 >= print_z + height {
                break;
            }
            if f64::from(zspan.1) < pz + EPSILON {
                ordered_id += 1;
                continue;
            }
            let reduced_height = layer_height_from_slope(&faces[ordered_id], max_surface_deviation);
            let z_diff = zspan.0 - print_z;
            if reduced_height < z_diff {
                // The layer ends just under this face.
                height = z_diff;
            } else if reduced_height < height {
                height = reduced_height;
            }
            ordered_id += 1;
        }
        height = height.max(params.min_layer_height as f32);
    }
    height
}

/// Bambu's `layer_height_profile_adaptive` (the variable layer height
/// tool's "Adaptive"): each layer as thick as the faces it crosses allow for
/// `quality_factor` (0 finest .. 1 fastest; the tool starts at 0.5),
/// changing by at most 0.04 mm from one layer to the next. `mesh` is the
/// object's printed parts in bed space.
#[must_use]
pub fn layer_height_profile_adaptive(params: &SlicingParams, mesh: &IndexedMesh, quality_factor: f32) -> Vec<f64> {
    let faces = prepare(mesh);
    let mut profile: Vec<f64> = vec![0.0, params.first_object_layer_height];
    if params.first_object_layer_height_fixed() {
        profile.push(params.first_object_layer_height);
        profile.push(params.first_object_layer_height);
    }
    let mut print_z = params.first_object_layer_height;
    let mut current_facet = 0usize;
    while print_z + EPSILON < params.object_height {
        let mut height = params.max_layer_height as f32;
        let cusp_height = next_layer_height(&faces, params, print_z as f32, quality_factor, &mut current_facet);
        height = cusp_height.min(height);
        // BBS: no steeper change than `LAYER_HEIGHT_CHANGE_STEP`.
        let back = profile[profile.len() - 1];
        let h = f64::from(height);
        if back < h && h - back > LAYER_HEIGHT_CHANGE_STEP {
            height = (back + LAYER_HEIGHT_CHANGE_STEP) as f32;
        } else if back > h && back - h > LAYER_HEIGHT_CHANGE_STEP {
            height = (back - LAYER_HEIGHT_CHANGE_STEP) as f32;
        }
        profile.push(print_z);
        profile.push(f64::from(height));
        print_z += f64::from(height);
    }
    let z_gap = params.object_height - profile[profile.len() - 2];
    if z_gap > 0.0 {
        profile.push(params.object_height);
        profile.push(z_gap.clamp(params.min_layer_height, params.max_layer_height));
    }
    profile
}

/// `gauss_kernel` of `smooth_height_profile` (from OpenCV's AKAZE).
fn gauss_kernel(radius: u32) -> Vec<f64> {
    let size = 2 * radius + 1;
    let sigma = 0.3 * f64::from(radius - 1) + 0.8;
    let two_sq_sigma = 2.0 * sigma * sigma;
    let inv_root_two_pi_sq_sigma = 1.0 / (std::f64::consts::PI * two_sq_sigma).sqrt();
    (0..size)
        .map(|i| {
            let x = f64::from(i) - f64::from(radius);
            inv_root_two_pi_sq_sigma * (-x * x / two_sq_sigma).exp()
        })
        .collect()
}

/// One pass of `smooth_height_profile`'s `gauss_blur`.
#[allow(clippy::cast_possible_wrap, clippy::cast_sign_loss, clippy::cast_possible_truncation)]
fn gauss_blur(profile: &[f64], params: &SlicingParams, radius: u32, keep_min: bool) -> Vec<f64> {
    // Leave the first layer as it is.
    let skip_count: usize = if params.first_object_layer_height_fixed() { 4 } else { 0 };
    // Not enough data to smooth.
    if (profile.len() as i64) - (skip_count as i64) < 6 {
        return profile.to_vec();
    }
    let radius = radius.max(1);
    let kernel = gauss_kernel(radius);
    let two_radius = 2 * radius as i64;
    let size = profile.len();
    let mut ret: Vec<f64> = Vec::with_capacity(size);
    ret.extend_from_slice(&profile[..skip_count]);
    // A gaussian blur biased towards `min_layer_height`.
    let delta_h = params.max_layer_height - params.min_layer_height;
    let inv_delta_h = if delta_h != 0.0 { 1.0 / delta_h } else { 1.0 };
    let max_dz_band = f64::from(radius) * params.layer_height;
    let mut i = skip_count;
    while i < size {
        let zi = profile[i];
        let hi = profile[i + 1];
        ret.push(zi);
        let mut height = 0.0;
        let begin = (i as i64 - two_radius).max(skip_count as i64);
        let end = (i as i64 + two_radius).min(size as i64 - 2);
        let mut weight_total = 0.0;
        let mut j = begin;
        while j <= end {
            let kernel_id = (i64::from(radius) + (j - i as i64) / 2) as usize;
            let ju = j as usize;
            let dz = (zi - profile[ju]).abs();
            if dz * params.layer_height <= max_dz_band {
                let dh = (params.max_layer_height - profile[ju + 1]).abs();
                let weight = kernel[kernel_id] * (dh * inv_delta_h).sqrt();
                height += weight * profile[ju + 1];
                weight_total += weight;
            }
            j += 2;
        }
        height = (if weight_total == 0.0 { hi } else { height / weight_total }).clamp(params.min_layer_height, params.max_layer_height);
        if keep_min {
            height = height.min(hi);
        }
        ret.push(height);
        i += 2;
    }
    ret
}

/// Bambu's `HeightProfileSmoothingParams` defaults (the tool's "Smooth"):
/// radius 5, "keep min" off.
pub const SMOOTH_RADIUS: u32 = 5;

/// Bambu's `smooth_height_profile`: six passes of a gaussian blur of
/// `radius` points (1..10 in the tool) biased towards the thinner layers;
/// `keep_min` never makes a layer thicker. The first layer is kept.
#[must_use]
pub fn smooth_height_profile(profile: &[f64], params: &SlicingParams, radius: u32, keep_min: bool) -> Vec<f64> {
    let mut ret = profile.to_vec();
    for _ in 0..6 {
        ret = gauss_blur(&ret, params, radius, keep_min);
    }
    ret
}

/// Bambu's `LayerHeightEditActionType`: what a stroke of the variable layer
/// height tool does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerHeightEditAction {
    Increase,
    Decrease,
    /// Back towards `layer_height`.
    Reduce,
    Smooth,
}

/// Bambu's `adjust_layer_height_profile`: the profile changed around `z`
/// over `band_width` mm by `layer_thickness_delta` as `action` says (the
/// tool's mouse strokes; a cosine weight across the band). Nothing happens
/// at a `z` outside the variable part of the object.
#[allow(clippy::too_many_lines)]
pub fn adjust_layer_height_profile(
    params: &SlicingParams,
    layer_height_profile: &mut Vec<f64>,
    z: f64,
    mut layer_thickness_delta: f64,
    band_width: f64,
    action: LayerHeightEditAction,
) {
    use LayerHeightEditAction as A;
    // The first layer, when fixed, is not variable.
    let z_span_variable = (
        if params.first_object_layer_height_fixed() { params.first_object_layer_height } else { 0.0 },
        params.object_height,
    );
    if z < z_span_variable.0 || z > z_span_variable.1 || layer_height_profile.len() < 4 {
        return;
    }
    let lhp = &*layer_height_profile;
    // 1) The current layer thickness at z.
    let mut current_layer_height = params.layer_height;
    let mut i = 0;
    while i < lhp.len() {
        if i + 2 == lhp.len() {
            current_layer_height = lhp[i + 1];
            break;
        } else if lhp[i + 2] > z {
            let (z1, h1, z2, h2) = (lhp[i], lhp[i + 1], lhp[i + 2], lhp[i + 3]);
            current_layer_height = lerp(h1, h2, (z - z1) / (z2 - z1));
            break;
        }
        i += 2;
    }
    // 2) Can the delta be applied?
    match action {
        A::Increase | A::Decrease => {
            if action == A::Decrease {
                layer_thickness_delta = -layer_thickness_delta;
            }
            if layer_thickness_delta > 0.0 {
                if current_layer_height >= params.max_layer_height - EPSILON {
                    return;
                }
                layer_thickness_delta = layer_thickness_delta.min(params.max_layer_height - current_layer_height);
            } else {
                if current_layer_height <= params.min_layer_height + EPSILON {
                    return;
                }
                layer_thickness_delta = layer_thickness_delta.max(params.min_layer_height - current_layer_height);
            }
        }
        A::Reduce | A::Smooth => {
            layer_thickness_delta = layer_thickness_delta.abs().min((params.layer_height - current_layer_height).abs());
            if layer_thickness_delta < EPSILON {
                return;
            }
        }
    }
    // 3) Densify the profile inside z +- band_width / 2.
    let lo = z_span_variable.0.max(z - 0.5 * band_width);
    // The upper side is not limited, so the top point can change.
    let hi = z + 0.5 * band_width;
    let z_step = 0.1;
    let mut idx = 0usize;
    while idx < lhp.len() && lhp[idx] < lo {
        idx += 2;
    }
    idx = idx.saturating_sub(2);
    let mut profile_new: Vec<f64> = Vec::with_capacity(lhp.len());
    profile_new.extend_from_slice(&lhp[..idx + 2]);
    let mut zz = lo;
    let mut i_resampled_start = profile_new.len();
    while zz < hi {
        let next = idx + 2;
        let z1 = lhp[idx];
        let h1 = lhp[idx + 1];
        let mut height = h1;
        if next < lhp.len() {
            let z2 = lhp[next];
            let h2 = lhp[next + 1];
            height = lerp(h1, h2, (zz - z1) / (z2 - z1));
        }
        // Adjust the height by the delta.
        let weight = if (zz - z).abs() < 0.5 * band_width {
            0.5 + 0.5 * (2.0 * std::f64::consts::PI * (zz - z) / band_width).cos()
        } else {
            0.0
        };
        match action {
            A::Increase | A::Decrease => height += weight * layer_thickness_delta,
            A::Reduce => {
                let delta = height - params.layer_height;
                let step = weight * layer_thickness_delta;
                height += if delta.abs() > step {
                    if delta > 0.0 { -step } else { step }
                } else {
                    -delta
                };
            }
            // Done in the next step, not while resampling.
            A::Smooth => {}
        }
        height = height.clamp(params.min_layer_height, params.max_layer_height);
        #[allow(clippy::float_cmp)]
        if zz == z_span_variable.1 {
            // The last point of the profile.
            if profile_new[profile_new.len() - 2] + EPSILON > zz {
                profile_new.pop();
                profile_new.pop();
            }
            profile_new.push(zz);
            profile_new.push(height);
            idx = lhp.len();
            break;
        }
        // No too short segment.
        if profile_new[profile_new.len() - 2] + EPSILON < zz {
            profile_new.push(zz);
            profile_new.push(height);
        }
        // zz kept to the object's height, so the next pass sets the top.
        zz = (zz + z_step).min(z_span_variable.1);
        idx = next;
        while idx < lhp.len() && lhp[idx] < zz {
            idx += 2;
        }
        idx -= 2;
    }
    idx += 2;
    let mut i_resampled_end = profile_new.len();
    if idx < lhp.len() {
        profile_new.extend_from_slice(&lhp[idx..]);
    } else if profile_new[profile_new.len() - 2] + 0.5 * EPSILON < z_span_variable.1 {
        profile_new.extend_from_slice(&lhp[lhp.len() - 2..]);
    }
    *layer_height_profile = profile_new;
    if action == A::Smooth {
        let lhp = layer_height_profile;
        if i_resampled_start == 0 {
            i_resampled_start += 1;
        }
        if i_resampled_end == lhp.len() {
            i_resampled_end -= 2;
        }
        for _ in 0..6 {
            let profile_new = lhp.clone();
            let mut i = i_resampled_start;
            while i < i_resampled_end {
                let zz = profile_new[i];
                let t = if (zz - z).abs() < 0.5 * band_width {
                    0.25 + 0.25 * (2.0 * std::f64::consts::PI * (zz - z) / band_width).cos()
                } else {
                    0.0
                };
                lhp[i + 1] = if i == 0 {
                    (1.0 - t) * profile_new[i + 1] + t * profile_new[i + 3]
                } else if i + 1 == profile_new.len() {
                    (1.0 - t) * profile_new[i + 1] + t * profile_new[i - 1]
                } else {
                    (1.0 - t) * profile_new[i + 1] + 0.5 * t * (profile_new[i - 1] + profile_new[i + 3])
                };
                i += 2;
            }
        }
    }
}

/// What Bambu's `PrintObject::update_layer_height_profile` slices an object
/// with: its own profile when it fits the object (an even list ending at
/// its top within 1 µm, every height within the nozzle's limits, the first
/// layer's height first), else its layer ranges' profile. The flag says the
/// own profile was dropped for a height outside the limits (Bambu tells
/// "The variable layer height profile has been reset...").
#[must_use]
pub fn update_layer_height_profile(params: &SlicingParams, own: &[f64], ranges: &[LayerHeightRange]) -> (Vec<f64>, bool) {
    let mut profile = own.to_vec();
    let mut nozzle_range_reset = false;
    // Must be of even length; the last entry at the object's top.
    if !profile.is_empty() && (profile.len() & 1 != 0 || (profile[profile.len() - 2] - params.object_height).abs() > 1e-3) {
        profile.clear();
    }
    // Every height within the nozzle's range.
    if profile.iter().skip(1).step_by(2).any(|&h| h < params.min_layer_height - EPSILON || h > params.max_layer_height + EPSILON) {
        nozzle_range_reset = true;
        profile.clear();
    }
    // No raft: the first layer must be the first layer's height.
    #[allow(clippy::float_cmp)]
    let not_match = !profile.is_empty() && profile[1] != params.first_object_layer_height;
    if profile.is_empty() || not_match {
        profile = layer_height_profile_from_ranges(params, ranges);
    }
    (profile, nozzle_range_reset)
}

/// Bambu's `generate_object_layers` (`precise_z_height` off, as nudl
/// prints it): a running sum of heights, each read at the middle of a
/// thinnest layer from where the layer starts, interpolated between the
/// profile's points; the fixed first layer first.
#[must_use]
pub(crate) fn generate_object_layers(params: &SlicingParams, profile: &[f64]) -> Vec<LayerSpec> {
    let mut out = Vec::new();
    let mut print_z = 0.0;
    if params.first_object_layer_height_fixed() {
        print_z = params.first_object_layer_height;
        out.push(LayerSpec { bottom: 0.0, top: print_z, slice_z: print_z / 2.0 });
    }
    let mut idx = 0usize;
    let mut slice_z = print_z + 0.5 * params.min_layer_height;
    while slice_z < params.object_height {
        let mut height = params.min_layer_height;
        if idx < profile.len() {
            let mut next = idx + 2;
            while next < profile.len() && slice_z >= profile[next] {
                idx = next;
                next += 2;
            }
            let (z1, h1) = (profile[idx], profile[idx + 1]);
            height = h1;
            if next < profile.len() {
                let (z2, h2) = (profile[next], profile[next + 1]);
                height = lerp(h1, h2, (slice_z - z1) / (z2 - z1));
            }
        }
        slice_z = print_z + 0.5 * height;
        if slice_z >= params.object_height || height <= 0.0 {
            break;
        }
        out.push(LayerSpec { bottom: print_z, top: print_z + height, slice_z });
        print_z += height;
        slice_z = print_z + 0.5 * params.min_layer_height;
    }
    out
}

/// Bambu's `check_object_layers_fixed`: whether the profile is the first
/// layer then `layer_height` all the way (else the object has variable
/// layer heights).
#[must_use]
pub fn check_object_layers_fixed(params: &SlicingParams, p: &[f64]) -> bool {
    if p.len() != 4 && p.len() != 8 {
        return false;
    }
    let fixed_step1 = is_approx(p[1], p[3]);
    #[allow(clippy::float_cmp)]
    let fixed_step2 = p.len() == 4 || (p[2] == p[4] && is_approx(p[5], p[7]));
    if !fixed_step1 || !fixed_step2 {
        return false;
    }
    if p[2] < 0.5 * params.first_object_layer_height + EPSILON || !is_approx(p[3], params.first_object_layer_height) {
        return false;
    }
    let z_max = p[p.len() - 2];
    let z_2nd = params.first_object_layer_height + 0.5 * params.layer_height;
    if z_2nd > z_max {
        return true;
    }
    !(z_2nd < p[p.len() - 4] + EPSILON || !is_approx(p[p.len() - 1], params.layer_height))
}

/// One object for [`tower_layering_differs`]: its configuration, its height
/// (mm), its own profile and its layer ranges (from its bottom).
#[derive(Clone, Copy, Debug)]
pub struct ObjectLayering<'a> {
    pub cfg: &'a PrintConfig,
    pub height: f64,
    pub profile: &'a [f64],
    pub ranges: &'a [LayerHeightRange],
}

/// Bambu's `equal_layering` (`Slicing.hpp`) for what nudl has (no raft).
#[allow(clippy::float_cmp)]
fn equal_layering(a: &SlicingParams, b: &SlicingParams) -> bool {
    a.layer_height == b.layer_height
        && a.min_layer_height == b.min_layer_height
        && a.max_layer_height == b.max_layer_height
        && a.first_object_layer_height == b.first_object_layer_height
}

/// Bambu's prime tower check of the objects' layers (`Print::validate`,
/// several objects): the same first layer and layer height as the first
/// object, the same layering, and, when any object has custom layering
/// (`has_custom_layering`: layer ranges or a profile), the layers
/// `generate_object_layers` gives each one the same as the tallest's, within
/// half an `EPSILON`, as far as both go. The index of the first object that
/// differs, else `None`.
#[must_use]
pub fn tower_layering_differs(objects: &[ObjectLayering<'_>]) -> Option<usize> {
    if objects.len() <= 1 {
        return None;
    }
    let has_custom_layering = objects.iter().any(|o| !o.ranges.is_empty() || !o.profile.is_empty());
    let params: Vec<SlicingParams> = objects.iter().map(|o| SlicingParams::new(o.cfg, o.height)).collect();
    let profiles: Vec<Vec<f64>> = if has_custom_layering {
        objects.iter().zip(&params).map(|(o, p)| update_layer_height_profile(p, o.profile, o.ranges).0).collect()
    } else {
        Vec::new()
    };
    let p0 = &params[0];
    let mut tallest = 0;
    for (i, p) in params.iter().enumerate().skip(1) {
        // `first_print_layer_height` is the first object layer's (no raft).
        if (p.first_object_layer_height - p0.first_object_layer_height).abs() > EPSILON || (p.layer_height - p0.layer_height).abs() > EPSILON {
            return Some(i);
        }
        if !equal_layering(p, p0) {
            return Some(i);
        }
        if has_custom_layering {
            let (lh, lh_tallest) = (&profiles[i], &profiles[tallest]);
            if lh[lh.len() - 2] > lh_tallest[lh_tallest.len() - 2] {
                tallest = i;
            }
        }
    }
    if has_custom_layering {
        // The `[bottom, top]` series `generate_object_layers` returns.
        let series: Vec<Vec<f64>> = params
            .iter()
            .zip(&profiles)
            .map(|(p, prof)| generate_object_layers(p, prof).iter().flat_map(|l| [l.bottom, l.top]).collect())
            .collect();
        // Layers closer than `EPSILON` are merged later: a bit stricter.
        let eps = 0.5 * EPSILON;
        for (k, s) in series.iter().enumerate() {
            if k != tallest && s.iter().zip(&series[tallest]).any(|(a, b)| (a - b).abs() > eps) {
                return Some(k);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
