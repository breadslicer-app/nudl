//! A port of Bambu Studio's `Fill/FillGyroid.cpp`: the gyroid surface cut at
//! the layer's height, as waves on a grid anchored at the object's centre.

use std::f64::consts::{FRAC_PI_2, PI};

use nudl_geom::{Path, Point};

/// `FillGyroid::PatternTolerance`, mm.
const PATTERN_TOLERANCE: f64 = 0.2;
/// `FillGyroid::DensityAdjust`: the gyroid's line density per unit spacing.
pub(crate) const DENSITY_ADJUST: f64 = 2.44;
/// `FillGyroid::CorrectionAngle`, degrees.
pub(crate) const CORRECTION_ANGLE_DEG: f64 = -45.0;
const EPSILON: f64 = 1e-4;

fn f(x: f64, z_sin: f64, z_cos: f64, vertical: bool, flip: bool) -> f64 {
    if vertical {
        let phase = (if z_cos < 0.0 { PI } else { 0.0 }) + PI;
        let a = (x + phase).sin();
        let b = -z_cos;
        let res = z_sin * (x + phase + if flip { PI } else { 0.0 }).cos();
        let r = (a * a + b * b).sqrt();
        (a / r).asin() + (res / r).asin() + PI
    } else {
        let phase = if z_sin < 0.0 { PI } else { 0.0 };
        let a = (x + phase).cos();
        let b = -z_sin;
        let res = z_cos * (x + phase + if flip { 0.0 } else { PI }).sin();
        let r = (a * a + b * b).sqrt();
        (a / r).asin() + (res / r).asin() + 0.5 * PI
    }
}

#[allow(clippy::too_many_arguments)]
fn make_wave(one_period: &[(f64, f64)], width: f64, height: f64, offset: f64, scale: f64, z_cos: f64, z_sin: f64, vertical: bool, flip: bool) -> Path {
    let mut points: Vec<(f64, f64)> = one_period.to_vec();
    let period = points[points.len() - 1].0;
    if width != period {
        points.pop();
        let n = points.len();
        loop {
            let (x, y) = points[points.len() - n];
            points.push((x + period, y));
            if points[points.len() - 1].0 >= width - EPSILON {
                break;
            }
        }
        points.push((width, f(width, z_sin, z_cos, vertical, flip)));
    }
    points
        .into_iter()
        .map(|(x, y)| {
            let y = (y + offset).clamp(0.0, height);
            let (x, y) = if vertical { (y, x) } else { (x, y) };
            Point::new((x * scale) as i64, (y * scale) as i64)
        })
        .collect()
}

fn make_one_period(width: f64, z_cos: f64, z_sin: f64, vertical: bool, flip: bool, tolerance: f64) -> Vec<(f64, f64)> {
    let mut points = Vec::new();
    let dx = FRAC_PI_2;
    let limit = (2.0 * PI).min(width);
    let mut x = 0.0;
    while x < limit - EPSILON {
        points.push((x, f(x, z_sin, z_cos, vertical, flip)));
        x += dx;
    }
    points.push((limit, f(limit, z_sin, z_cos, vertical, flip)));
    loop {
        let size = points.len();
        for i in 1..size {
            let (lp, rp) = (points[i - 1], points[i]);
            let x = lp.0 + (rp.0 - lp.0) / 2.0;
            let y = f(x, z_sin, z_cos, vertical, flip);
            let (ax, ay) = (x - lp.0, y - lp.1);
            let (bx, by) = (x - rp.0, y - rp.1);
            if (ax * by - ay * bx).abs() > tolerance * tolerance {
                points.push((x, y));
            }
        }
        if size == points.len() {
            break;
        }
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    points
}

/// `make_gyroid_waves`: the waves of layer `z` (units) over a box of
/// `width` x `height` (in units of the line distance).
pub(crate) fn waves(grid_z: f64, density_adjusted: f64, line_spacing_mm: f64, mut width: f64, mut height: f64) -> Vec<Path> {
    let scale = line_spacing_mm * nudl_geom::SCALE / density_adjusted;
    let tolerance = (line_spacing_mm / 2.0).min(PATTERN_TOLERANCE) / (scale / nudl_geom::SCALE);
    let z = grid_z / scale;
    let (z_sin, z_cos) = z.sin_cos();
    let vertical = z_sin.abs() <= z_cos.abs();
    let mut lower = 0.0;
    let mut upper = height;
    let mut flip = true;
    if vertical {
        flip = false;
        lower = -PI;
        upper = width - FRAC_PI_2;
        std::mem::swap(&mut width, &mut height);
    }
    let odd = make_one_period(width, z_cos, z_sin, vertical, flip, tolerance);
    flip = !flip;
    let even = make_one_period(width, z_cos, z_sin, vertical, flip, tolerance);
    let mut out = Vec::new();
    let mut y0 = lower;
    while y0 < upper + EPSILON {
        out.push(make_wave(&odd, width, height, y0, scale, z_cos, z_sin, vertical, flip));
        y0 += PI;
        if y0 < upper + EPSILON {
            out.push(make_wave(&even, width, height, y0, scale, z_cos, z_sin, vertical, flip));
        }
        y0 += PI;
    }
    out
}
