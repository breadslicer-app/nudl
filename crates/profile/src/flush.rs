//! How much to purge when the AMS swaps filaments: Bambu Studio's flush
//! volumes, from the two colours (`libslic3r/FlushVolCalc.cpp`,
//! `FlushVolPredictor.cpp`, and `get_min_flush_volumes` in `Plater.cpp`).
//!
//! Bambu first looks the pair up in its measured table
//! (`resources/flush/flush_data_standard.txt`, bundled here) when both
//! colours are within a CIEDE2000 distance of 5 of colours it measured; else
//! it estimates from the hue/saturation and luminance distance. To that it
//! adds the filament's minimum flush (what is left in the nozzle after the
//! long retraction when cutting) and caps the total at 900 mm³.

use std::sync::OnceLock;

use crate::RawConfig;

/// Bambu's cap on one flush, mm³ (`g_max_flush_volume`).
pub const MAX_FLUSH_VOLUME: i32 = 900;

const DATA: &str = include_str!("../../../profiles/flush/flush_data_standard.txt");

/// An sRGB colour.
pub type Rgb = [u8; 3];

/// Parses `#RRGGBB` (or `#RRGGBBAA`; a fully transparent colour counts as
/// white, as Bambu does).
#[must_use]
pub fn parse_colour(s: &str) -> Option<Rgb> {
    let h = s.trim().strip_prefix('#')?;
    if h.len() != 6 && h.len() != 8 {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    let rgb = [byte(0)?, byte(2)?, byte(4)?];
    if h.len() == 8 && byte(6)? == 0 {
        return Some([255, 255, 255]);
    }
    Some(rgb)
}

struct Table {
    colours: Vec<Rgb>,
    flush: std::collections::HashMap<(Rgb, Rgb), f32>,
}

fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| {
        let mut lines = DATA.lines();
        let _ = lines.next();
        let colours = lines
            .next()
            .unwrap_or("")
            .split_whitespace()
            .filter_map(parse_colour)
            .collect();
        let _ = lines.next();
        let mut flush = std::collections::HashMap::new();
        for l in lines {
            let mut it = l.split_whitespace();
            if let (Some(a), Some(b), Some(v)) = (it.next(), it.next(), it.next())
                && let (Some(a), Some(b), Ok(v)) = (parse_colour(a), parse_colour(b), v.parse::<f32>())
            {
                flush.insert((a, b), v);
            }
        }
        Table { colours, flush }
    })
}

fn lab(c: Rgb) -> [f64; 3] {
    let gamma = |x: f64| if x > 0.04045 { ((x + 0.055) / 1.055).powf(2.4) } else { x / 12.92 };
    let r = gamma(f64::from(c[0]) / 255.0) * 100.0;
    let g = gamma(f64::from(c[1]) / 255.0) * 100.0;
    let b = gamma(f64::from(c[2]) / 255.0) * 100.0;
    let x = 0.412_453 * r + 0.357_580 * g + 0.180_423 * b;
    let y = 0.212_671 * r + 0.715_160 * g + 0.072_169 * b;
    let z = 0.019_334 * r + 0.119_193 * g + 0.950_227 * b;
    let f = |t: f64| if t > 0.008_856 { t.cbrt() } else { 7.787 * t + 0.137_931 };
    let (xn, yn, zn) = (f(x / 95.0489), f(y / 100.0), f(z / 108.884));
    [116.0 * yn - 16.0, 500.0 * (xn - yn), 200.0 * (yn - zn)]
}

/// CIEDE2000 colour difference, as Bambu's `calc_color_distance`.
#[allow(clippy::many_single_char_names)]
fn delta_e(c1: Rgb, c2: Rgb) -> f64 {
    use std::f64::consts::PI;
    let [l1, a1, b1] = lab(c1);
    let [l2, a2, b2] = lab(c2);
    let p25 = 25f64.powi(7);
    let c_mean = (a1.hypot(b1) + a2.hypot(b2)) / 2.0;
    let g = 0.5 * (1.0 - (c_mean.powi(7) / (c_mean.powi(7) + p25)).sqrt());
    let (pa1, pa2) = ((1.0 + g) * a1, (1.0 + g) * a2);
    let (pc1, pc2) = (pa1.hypot(b1), pa2.hypot(b2));
    let hue = |a: f64, b: f64| {
        if a == 0.0 && b == 0.0 {
            0.0
        } else {
            let h = b.atan2(a);
            if h < 0.0 { h + 2.0 * PI } else { h }
        }
    };
    let (h1, h2) = (hue(pa1, b1), hue(pa2, b2));
    let dl = l2 - l1;
    let dc = pc2 - pc1;
    let dh = if pc1 * pc2 == 0.0 {
        0.0
    } else {
        let mut d = h2 - h1;
        if d < -PI {
            d += 2.0 * PI;
        } else if d > PI {
            d -= 2.0 * PI;
        }
        2.0 * (pc1 * pc2).sqrt() * (d / 2.0).sin()
    };
    let l_mean = (l1 + l2) / 2.0;
    let c_mean2 = (pc1 + pc2) / 2.0;
    let h_sum = h1 + h2;
    let h_mean = if pc1 * pc2 == 0.0 {
        h_sum
    } else if (h1 - h2).abs() <= PI {
        h_sum / 2.0
    } else if h_sum < 2.0 * PI {
        (h_sum + 2.0 * PI) / 2.0
    } else {
        (h_sum - 2.0 * PI) / 2.0
    };
    let deg = |d: f64| d.to_radians();
    let t = 1.0 - 0.17 * (h_mean - deg(30.0)).cos() + 0.24 * (2.0 * h_mean).cos() + 0.32 * (3.0 * h_mean + deg(6.0)).cos()
        - 0.2 * (4.0 * h_mean - deg(63.0)).cos();
    let dtheta = deg(30.0) * (-((h_mean - deg(275.0)) / deg(25.0)).powi(2)).exp();
    let rc = 2.0 * (c_mean2.powi(7) / (c_mean2.powi(7) + p25)).sqrt();
    let lm2 = (l_mean - 50.0).powi(2);
    let sl = 1.0 + 0.015 * lm2 / (20.0 + lm2).sqrt();
    let sc = 1.0 + 0.045 * c_mean2;
    let sh = 1.0 + 0.015 * c_mean2 * t;
    let rt = -(2.0 * dtheta).sin() * rc;
    ((dl / sl).powi(2) + (dc / sc).powi(2) + (dh / sh).powi(2) + rt * (dc / sc) * (dh / sh)).sqrt()
}

/// The measured flush from `from` to `to`, when both are close to colours
/// in Bambu's table.
fn predict(from: Rgb, to: Rgb) -> Option<f32> {
    let t = table();
    let near = |c: Rgb| t.colours.iter().copied().find(|&k| delta_e(k, c) <= 5.0);
    t.flush.get(&(near(from)?, near(to)?)).copied()
}

fn hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d.abs() < 0.001 {
        0.0
    } else if max == r {
        // C's fmod: the remainder keeps the dividend's sign, as Rust's `%`.
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max.abs() < 0.001 { 0.0 } else { d / max };
    (h, s, max)
}

/// Bambu's colour-distance estimate (`calc_flush_vol_rgb`), mm³, before the
/// minimum flush is added.
fn estimate(from: Rgb, to: Rgb) -> f32 {
    let f = |c: Rgb| [f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0];
    let (s, d) = (f(from), f(to));
    let (h1, s1, v1) = hsv(s[0], s[1], s[2]);
    let (h2, s2, v2) = hsv(d[0], d[1], d[2]);
    let (r1, r2) = (h1.to_radians(), h2.to_radians());
    let dx = r1.cos() * s1 * v1 - r2.cos() * s2 * v2;
    let dy = r1.sin() * s1 * v1 - r2.sin() * s2 * v2;
    let mut hs_dist = dx.hypot(dy).min(1.2);
    let lum = |c: [f32; 3]| c[0] * 0.3 + c[1] * 0.59 + c[2] * 0.11;
    let (from_l, to_l) = (lum(s), lum(d));
    let lumi_flush = if to_l >= from_l {
        (to_l - from_l).powf(0.7) * 560.0
    } else {
        hs_dist = hs_dist.min(0.67 * v2 + 0.33 * v1);
        (from_l - to_l) * 80.0
    };
    let hs_flush = 230.0 * hs_dist;
    let v = (hs_flush * hs_flush + lumi_flush * lumi_flush - 2.0 * hs_flush * lumi_flush * 120f32.to_radians().cos()).sqrt();
    v.max(60.0)
}

/// Flush from `from` to `to`, mm³ (Bambu's `FlushVolCalculator::calc_flush_vol`
/// with the standard nozzle dataset): the measured or estimated purge plus
/// `min_flush`, capped at [`MAX_FLUSH_VOLUME`].
#[must_use]
pub fn flush_volume(from: Rgb, to: Rgb, min_flush: i32) -> i32 {
    // `calc_flush_vol_rgb` returns an int: the table value or the estimate,
    // truncated.
    let base = predict(from, to).unwrap_or_else(|| estimate(from, to)) as i32;
    (base + min_flush).min(MAX_FLUSH_VOLUME)
}

/// What is left to flush however alike the colours are, mm³, per filament
/// (Bambu's `get_min_flush_volumes`): the nozzle's volume minus what the long
/// retraction when cutting pulls back. `filaments` are the merged configs of
/// each slot (machine, process and that filament).
#[must_use]
pub fn min_flush_volume(slot: &RawConfig) -> i32 {
    let nozzle_volume = slot.f64_or("nozzle_volume", 0.0) as i32;
    let level = slot.f64_or("enable_long_retraction_when_cut", 0.0) as i32;
    let machine_on = slot.f64_or("long_retractions_when_cut", 0.0) as i32 == 1;
    let machine_len = slot.f64_or("retraction_distances_when_cut", 18.0);
    let mut retract = if level != 0 && machine_on { machine_len as i32 } else { 0 };
    let filament_on = slot.f64_or("filament_long_retractions_when_cut", 0.0) as i32;
    if filament_on == 0 {
        retract = 0;
    } else if filament_on == 1 && level == 2 {
        retract = slot
            .f64("filament_retraction_distances_when_cut")
            .map_or(machine_len as i32, |v| v as i32);
    }
    let area = std::f64::consts::PI * 1.75 * 1.75 / 4.0;
    (f64::from(nozzle_volume) - area * f64::from(retract)) as i32
}

/// The flush matrix of `colours` (row = from, column = to), mm³, as Bambu
/// writes `flush_volumes_matrix`; `min_flush[i]` is [`min_flush_volume`] of
/// filament `i`.
#[must_use]
pub fn flush_matrix(colours: &[Rgb], min_flush: &[i32]) -> Vec<f64> {
    let n = colours.len();
    let mut m = vec![0.0; n * n];
    for i in 0..n {
        for j in 0..n {
            if i != j {
                let min = min_flush.get(i).copied().unwrap_or(0);
                m[i * n + j] = f64::from(flush_volume(colours[i], colours[j], min));
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_and_red_match_bambu() {
        // Bambu Studio 02.07.01.62's CLI with two PLA Basic on the A1:
        // flush_volumes_matrix = [0, 252, 570, 0].
        let w = parse_colour("#FFFFFF").unwrap();
        let r = parse_colour("#E02020").unwrap();
        assert_eq!(flush_volume(w, r, 48), 252);
        assert_eq!(flush_volume(r, w, 48), 570);
    }

    #[test]
    fn a1_min_flush_is_nozzle_minus_cut_retraction() {
        let set = crate::bundled::a1_standard_pla().unwrap();
        assert_eq!(min_flush_volume(&set.merged()), 48);
    }

    #[test]
    fn measured_pairs_come_from_the_table() {
        // Black to yellow is measured: 450 mm³.
        let b = parse_colour("#000000").unwrap();
        let y = parse_colour("#F4EE2A").unwrap();
        assert_eq!(flush_volume(b, y, 0), 450);
    }
}
