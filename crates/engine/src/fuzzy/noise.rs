//! The libnoise modules Bambu's fuzzy skin uses (`FuzzySkin.cpp`
//! `get_noise_module`): Perlin, Billow, RidgedMulti and Voronoi, ported
//! line by line from libnoise 1.0.0 as Bambu builds it
//! (github.com/bambulab/libnoise, tag v1.0.0; Copyright (C) 2003, 2004
//! Jason Bevins, LGPL 2.1 or later, used here under its option to take the
//! GPL, and so the AGPL).
//!
//! C's `int` arithmetic is kept: products and sums wrap as MSVC's do, and a
//! right shift of a negative number keeps its sign.

#[path = "vector_table.rs"]
mod vector_table;
use vector_table::RANDOM_VECTORS;

/// `noisegen.cpp` with `NOISE_VERSION 2`.
const X_NOISE_GEN: i32 = 1619;
const Y_NOISE_GEN: i32 = 31337;
const Z_NOISE_GEN: i32 = 6971;
const SEED_NOISE_GEN: i32 = 1013;
const SHIFT_NOISE_GEN: i32 = 8;

/// `mathconsts.h`.
const SQRT_3: f64 = 1.732_050_807_568_877_2;

/// `noise::NoiseQuality`: Bambu leaves every module at libnoise's default,
/// `QUALITY_STD` (the cubic S-curve); `QUALITY_FAST` (linear) and
/// `QUALITY_BEST` (quintic) are not ported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quality {
    Std,
}

/// `interp.h` `LinearInterp`.
#[inline]
fn linear_interp(n0: f64, n1: f64, a: f64) -> f64 {
    ((1.0 - a) * n0) + (a * n1)
}

/// `interp.h` `SCurve3`.
#[inline]
fn s_curve3(a: f64) -> f64 {
    a * a * (3.0 - 2.0 * a)
}

/// C's `(int)x` of a value in range (toward zero).
#[inline]
#[allow(clippy::cast_possible_truncation)]
fn to_int(x: f64) -> i32 {
    x as i32
}

/// The integer corner below `x` as libnoise takes it: `x > 0 ? (int)x :
/// (int)x - 1` (so 0 goes to -1).
#[inline]
fn corner(x: f64) -> i32 {
    if x > 0.0 {
        to_int(x)
    } else {
        to_int(x).wrapping_sub(1)
    }
}

/// `noisegen.h` `MakeInt32Range`.
#[inline]
fn make_int32_range(n: f64) -> f64 {
    if n >= 1_073_741_824.0 {
        (2.0 * (n % 1_073_741_824.0)) - 1_073_741_824.0
    } else if n <= -1_073_741_824.0 {
        (2.0 * (n % 1_073_741_824.0)) + 1_073_741_824.0
    } else {
        n
    }
}

/// `noise::GradientNoise3D`.
fn gradient_noise_3d(fx: f64, fy: f64, fz: f64, ix: i32, iy: i32, iz: i32, seed: i32) -> f64 {
    let mut vector_index = X_NOISE_GEN
        .wrapping_mul(ix)
        .wrapping_add(Y_NOISE_GEN.wrapping_mul(iy))
        .wrapping_add(Z_NOISE_GEN.wrapping_mul(iz))
        .wrapping_add(SEED_NOISE_GEN.wrapping_mul(seed));
    vector_index ^= vector_index >> SHIFT_NOISE_GEN;
    vector_index &= 0xff;
    #[allow(clippy::cast_sign_loss)]
    let [xv, yv, zv] = RANDOM_VECTORS[vector_index as usize];
    let xv_point = fx - f64::from(ix);
    let yv_point = fy - f64::from(iy);
    let zv_point = fz - f64::from(iz);
    ((xv * xv_point) + (yv * yv_point) + (zv * zv_point)) * 2.12
}

/// `noise::GradientCoherentNoise3D`.
fn gradient_coherent_noise_3d(x: f64, y: f64, z: f64, seed: i32, quality: Quality) -> f64 {
    let x0 = corner(x);
    let x1 = x0.wrapping_add(1);
    let y0 = corner(y);
    let y1 = y0.wrapping_add(1);
    let z0 = corner(z);
    let z1 = z0.wrapping_add(1);
    let (xs, ys, zs) = match quality {
        Quality::Std => (s_curve3(x - f64::from(x0)), s_curve3(y - f64::from(y0)), s_curve3(z - f64::from(z0))),
    };
    let mut n0 = gradient_noise_3d(x, y, z, x0, y0, z0, seed);
    let mut n1 = gradient_noise_3d(x, y, z, x1, y0, z0, seed);
    let mut ix0 = linear_interp(n0, n1, xs);
    n0 = gradient_noise_3d(x, y, z, x0, y1, z0, seed);
    n1 = gradient_noise_3d(x, y, z, x1, y1, z0, seed);
    let mut ix1 = linear_interp(n0, n1, xs);
    let iy0 = linear_interp(ix0, ix1, ys);
    n0 = gradient_noise_3d(x, y, z, x0, y0, z1, seed);
    n1 = gradient_noise_3d(x, y, z, x1, y0, z1, seed);
    ix0 = linear_interp(n0, n1, xs);
    n0 = gradient_noise_3d(x, y, z, x0, y1, z1, seed);
    n1 = gradient_noise_3d(x, y, z, x1, y1, z1, seed);
    ix1 = linear_interp(n0, n1, xs);
    let iy1 = linear_interp(ix0, ix1, ys);
    linear_interp(iy0, iy1, zs)
}

/// `noise::IntValueNoise3D`.
fn int_value_noise_3d(x: i32, y: i32, z: i32, seed: i32) -> i32 {
    let mut n = X_NOISE_GEN
        .wrapping_mul(x)
        .wrapping_add(Y_NOISE_GEN.wrapping_mul(y))
        .wrapping_add(Z_NOISE_GEN.wrapping_mul(z))
        .wrapping_add(SEED_NOISE_GEN.wrapping_mul(seed))
        & 0x7fff_ffff;
    n ^= n >> 13;
    n.wrapping_mul(n.wrapping_mul(n).wrapping_mul(60493).wrapping_add(19_990_303)).wrapping_add(1_376_312_589)
        & 0x7fff_ffff
}

/// `noise::ValueNoise3D`.
fn value_noise_3d(x: i32, y: i32, z: i32, seed: i32) -> f64 {
    1.0 - (f64::from(int_value_noise_3d(x, y, z, seed)) / 1_073_741_824.0)
}

/// `module::Perlin` (and `module::Billow` with `billow`).
#[derive(Clone, Debug)]
pub(crate) struct Perlin {
    pub(crate) frequency: f64,
    pub(crate) lacunarity: f64,
    pub(crate) quality: Quality,
    pub(crate) octave_count: i32,
    pub(crate) persistence: f64,
    pub(crate) seed: i32,
}

impl Default for Perlin {
    /// `DEFAULT_PERLIN_*` (Billow's defaults are the same).
    fn default() -> Self {
        Self { frequency: 1.0, lacunarity: 2.0, quality: Quality::Std, octave_count: 6, persistence: 0.5, seed: 0 }
    }
}

impl Perlin {
    /// `Perlin::GetValue`.
    pub(crate) fn value(&self, x: f64, y: f64, z: f64) -> f64 {
        self.sum(x, y, z, |s| s)
    }

    /// `Billow::GetValue`: each octave folded (`2 |s| - 1`), plus 0.5.
    pub(crate) fn billow(&self, x: f64, y: f64, z: f64) -> f64 {
        self.sum(x, y, z, |s| 2.0 * s.abs() - 1.0) + 0.5
    }

    fn sum(&self, mut x: f64, mut y: f64, mut z: f64, signal_of: impl Fn(f64) -> f64) -> f64 {
        let mut value = 0.0;
        let mut cur_persistence = 1.0;
        x *= self.frequency;
        y *= self.frequency;
        z *= self.frequency;
        for cur_octave in 0..self.octave_count {
            let nx = make_int32_range(x);
            let ny = make_int32_range(y);
            let nz = make_int32_range(z);
            let seed = self.seed.wrapping_add(cur_octave);
            let signal = signal_of(gradient_coherent_noise_3d(nx, ny, nz, seed, self.quality));
            value += signal * cur_persistence;
            x *= self.lacunarity;
            y *= self.lacunarity;
            z *= self.lacunarity;
            cur_persistence *= self.persistence;
        }
        value
    }
}

/// `RIDGED_MAX_OCTAVE`.
const RIDGED_MAX_OCTAVE: usize = 30;

/// `module::RidgedMulti`.
#[derive(Clone, Debug)]
pub(crate) struct RidgedMulti {
    pub(crate) frequency: f64,
    lacunarity: f64,
    pub(crate) quality: Quality,
    pub(crate) octave_count: i32,
    pub(crate) seed: i32,
    spectral_weights: [f64; RIDGED_MAX_OCTAVE],
}

impl Default for RidgedMulti {
    /// The constructor: `DEFAULT_RIDGED_*`, then `CalcSpectralWeights`.
    fn default() -> Self {
        let mut m = Self {
            frequency: 1.0,
            lacunarity: 2.0,
            quality: Quality::Std,
            octave_count: 6,
            seed: 0,
            spectral_weights: [0.0; RIDGED_MAX_OCTAVE],
        };
        m.calc_spectral_weights();
        m
    }
}

impl RidgedMulti {
    /// The constructor, then `SetFrequency` and `SetOctaveCount`.
    pub(crate) fn new(frequency: f64, octave_count: i32) -> Self {
        Self { frequency, octave_count, ..Self::default() }
    }

    /// `CalcSpectralWeights` (h = 1).
    fn calc_spectral_weights(&mut self) {
        let h = 1.0;
        let mut frequency = 1.0_f64;
        for w in &mut self.spectral_weights {
            *w = frequency.powf(-h);
            frequency *= self.lacunarity;
        }
    }

    /// `RidgedMulti::GetValue`.
    pub(crate) fn value(&self, mut x: f64, mut y: f64, mut z: f64) -> f64 {
        x *= self.frequency;
        y *= self.frequency;
        z *= self.frequency;
        let mut value = 0.0;
        let mut weight = 1.0;
        let offset = 1.0;
        let gain = 2.0;
        for cur_octave in 0..self.octave_count {
            let nx = make_int32_range(x);
            let ny = make_int32_range(y);
            let nz = make_int32_range(z);
            let seed = self.seed.wrapping_add(cur_octave) & 0x7fff_ffff;
            let mut signal = gradient_coherent_noise_3d(nx, ny, nz, seed, self.quality);
            signal = signal.abs();
            signal = offset - signal;
            signal *= signal;
            signal *= weight;
            weight = signal * gain;
            weight = weight.clamp(0.0, 1.0);
            #[allow(clippy::cast_sign_loss)]
            let w = self.spectral_weights[cur_octave as usize];
            value += signal * w;
            x *= self.lacunarity;
            y *= self.lacunarity;
            z *= self.lacunarity;
        }
        (value * 1.25) - 1.0
    }
}

/// `module::Voronoi`.
#[derive(Clone, Debug)]
pub(crate) struct Voronoi {
    pub(crate) displacement: f64,
    pub(crate) enable_distance: bool,
    pub(crate) frequency: f64,
    pub(crate) seed: i32,
}

impl Default for Voronoi {
    /// `DEFAULT_VORONOI_*`, distance off.
    fn default() -> Self {
        Self { displacement: 1.0, enable_distance: false, frequency: 1.0, seed: 0 }
    }
}

impl Voronoi {
    /// `Voronoi::GetValue`.
    pub(crate) fn value(&self, mut x: f64, mut y: f64, mut z: f64) -> f64 {
        x *= self.frequency;
        y *= self.frequency;
        z *= self.frequency;
        let x_int = corner(x);
        let y_int = corner(y);
        let z_int = corner(z);
        let mut min_dist = 2_147_483_647.0;
        let (mut x_candidate, mut y_candidate, mut z_candidate) = (0.0, 0.0, 0.0);
        for z_cur in z_int - 2..=z_int + 2 {
            for y_cur in y_int - 2..=y_int + 2 {
                for x_cur in x_int - 2..=x_int + 2 {
                    let x_pos = f64::from(x_cur) + value_noise_3d(x_cur, y_cur, z_cur, self.seed);
                    let y_pos = f64::from(y_cur) + value_noise_3d(x_cur, y_cur, z_cur, self.seed.wrapping_add(1));
                    let z_pos = f64::from(z_cur) + value_noise_3d(x_cur, y_cur, z_cur, self.seed.wrapping_add(2));
                    let x_dist = x_pos - x;
                    let y_dist = y_pos - y;
                    let z_dist = z_pos - z;
                    let dist = x_dist * x_dist + y_dist * y_dist + z_dist * z_dist;
                    if dist < min_dist {
                        min_dist = dist;
                        x_candidate = x_pos;
                        y_candidate = y_pos;
                        z_candidate = z_pos;
                    }
                }
            }
        }
        let value = if self.enable_distance {
            let x_dist = x_candidate - x;
            let y_dist = y_candidate - y;
            let z_dist = z_candidate - z;
            (x_dist * x_dist + y_dist * y_dist + z_dist * z_dist).sqrt() * SQRT_3 - 1.0
        } else {
            0.0
        };
        value
            + (self.displacement
                * value_noise_3d(
                    to_int(x_candidate.floor()),
                    to_int(y_candidate.floor()),
                    to_int(z_candidate.floor()),
                    0,
                ))
    }
}

// libnoise's values as `%.17g` prints them: exact, if longer than needed.
#[allow(clippy::excessive_precision)]
#[cfg(test)]
mod tests {
    use super::*;

    // Reference values from libnoise 1.0.0 itself (Bambu's tag), compiled
    // with MSVC: `.local/fuzzy/noise_ref.cpp`, printed with `%.17g`.
    #[test]
    fn matches_libnoise() {
        let pts = [(0.0, 0.0, 0.0), (1.25, -3.5, 0.1), (12.345, 67.89, 0.3), (-101.7, 5.03, 12.9)];
        let perlin = Perlin { frequency: 1.0 / 1.5, octave_count: 4, persistence: 0.5, ..Perlin::default() };
        let ridged = RidgedMulti::new(1.0 / 1.5, 4);
        let voronoi = Voronoi { frequency: 1.0 / 1.5, ..Voronoi::default() };
        let got: Vec<[f64; 4]> = pts
            .iter()
            .map(|&(x, y, z)| {
                [perlin.value(x, y, z), perlin.billow(x, y, z), ridged.value(x, y, z), voronoi.value(x, y, z)]
            })
            .collect();
        for (g, want) in got.iter().zip(REFERENCE) {
            for k in 0..4 {
                assert!(g[k].to_bits() == want[k].to_bits(), "{g:?} vs {want:?}");
            }
        }
        // A sweep along a wall over many layers, summed in the same order.
        let mut sum = [0.0; 4];
        for i in 0..100_000 {
            let x = -50.0 + f64::from(i) * 0.001_234;
            let y = 17.5 - f64::from(i) * 0.0007;
            let z = 0.3 + f64::from(i % 300) * 0.2;
            sum[0] += perlin.value(x, y, z);
            sum[1] += perlin.billow(x, y, z);
            sum[2] += ridged.value(x, y, z);
            sum[3] += voronoi.value(x, y, z);
        }
        assert_eq!(
            sum,
            [225.116_018_648_601_48, -18_540.757_457_552_281, 4_847.224_778_193_929_5, 6_197.063_152_629_882_1]
        );
    }

    // Filled in from `.local/fuzzy/noise_ref.cpp`'s output.
    const REFERENCE: [[f64; 4]; 4] = [
        [0.0, -1.375, 1.343_75, 0.376_727_624_796_330_93],
        [-0.667_633_168_475_904_04, 0.566_092_448_944_247_59, -0.729_637_195_409_869_27, 0.019_830_084_405_839_443],
        [0.212_135_923_504_667_76, -0.950_728_152_990_664_38, 0.869_194_420_612_734_66, 0.500_903_501_175_343_99],
        [-1.146_372_439_497_167_5, 1.236_094_642_405_123_8, -0.852_582_245_265_183_89, 0.319_080_908_782_780_17],
    ];
}
