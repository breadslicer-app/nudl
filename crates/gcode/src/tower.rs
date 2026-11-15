//! The prime tower of a multi-filament print (Bambu's `GCode/WipeTower.cpp`,
//! `plan_tower_new` / `tool_change_new` / `finish_layer_new`, simplified).
//!
//! On the A1 the colour change itself is purged into the chute by the
//! change G-code; the tower only takes the new filament's prime volume
//! (`filament_prime_volume`, 30 mm³ for PLA) after each change, so the first
//! lines of the new colour on the part are clean. Like Bambu:
//!
//! - the tower is square: its side is `sqrt(depth x prime_tower_width x
//!   gap)` rounded up to a line width, where depth is what the busiest layer
//!   needs at full width (`plan_tower_new`);
//! - each change wipes its prime volume as back-and-forth lines across the
//!   tower, `prime_tower_infill_gap` (150%) apart; on the first layer they
//!   are solid and fill the whole tower;
//! - the tower goes up to the last layer with a change; a layer without a
//!   change still gets its walls and a sparse fill, so the next one has
//!   something to stand on.
//!
//! Not ported: Bambu's rib walls (the tower is a plain rectangle), its
//! per-category blocks (one block for all filaments), interface layers and
//! skip points.

use std::fmt::Write as _;

use nudl_profile::RawConfig;

/// Bambu's `Width_To_Nozzle_Ratio`: tower lines are 1.25 nozzles wide.
const WIDTH_TO_NOZZLE: f64 = 1.25;

/// G-code of a stretch of tower, with what it extrudes and where it ends.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub text: String,
    /// Filament length extruded, mm.
    pub e_mm: f64,
    /// Where the nozzle ends, mm.
    pub end: (f64, f64),
    /// Moves' time, s.
    pub time_s: f64,
}

/// The tower of one print.
#[derive(Clone, Debug, PartialEq)]
pub struct Tower {
    /// Lower-left corner of the outer wall's centre line, mm.
    pub x0: f64,
    pub y0: f64,
    /// Side lengths of the wall's centre line, mm.
    pub width: f64,
    pub depth: f64,
    /// Line width, mm.
    pub line_width: f64,
    /// Spacing factor of the purge lines above the first layer.
    gap: f64,
    /// Last layer printed (the last layer with a change).
    pub top_layer: usize,
    /// Changes per layer.
    changes: Vec<usize>,
    /// Brim around the first layer, mm.
    pub brim_width: f64,
    /// Purge lines' speed, mm/s.
    speed: f64,
    first_layer_speed: f64,
    accel: f64,
}

/// Volume of `len` mm of a line `w` x `h` (Slic3r's flow), mm³.
fn line_volume(len: f64, w: f64, h: f64) -> f64 {
    len * h * (w - h * (1.0 - std::f64::consts::FRAC_PI_4))
}

fn align_ceil(v: f64, step: f64) -> f64 {
    (v / step - 1e-9).ceil() * step
}

impl Tower {
    /// Plans the tower: `changes[li]` is the number of filament changes on
    /// layer `li` and `heights[li]` its thickness; `prime_volume` the volume
    /// each change wipes (the largest of the filaments'). `None` when there
    /// is no change or the tower is off.
    #[must_use]
    pub fn plan(raw: &RawConfig, changes: &[usize], heights: &[f64], prime_volume: f64) -> Option<Tower> {
        if !raw.bool_or("enable_prime_tower", true) {
            return None;
        }
        let top_layer = changes.iter().rposition(|&c| c > 0)?;
        let nozzle = raw.f64_or("nozzle_diameter", 0.4);
        let pw = nozzle * WIDTH_TO_NOZZLE;
        let max_width = raw.f64_or("prime_tower_width", 35.0);
        // "150%": 1.5 (Bambu's default when the profile lacks it).
        let gap = raw.f64_or_percent_of("prime_tower_infill_gap", 1.0, 1.5).max(1.0);
        let depth_at = |width: f64| -> f64 {
            let inner = width - 2.0 * pw;
            changes
                .iter()
                .zip(heights)
                .map(|(&c, &h)| {
                    let len = prime_volume / line_volume(1.0, pw, h.max(0.05));
                    c as f64 * (len / inner).ceil() * pw
                })
                .fold(0.0, f64::max)
        };
        let first = depth_at(max_width) + pw;
        let width = align_ceil((first * max_width * gap).sqrt(), pw).max(4.0 * pw);
        let depth = depth_at(width) * gap + pw;
        let brim_width = raw.f64_or("prime_tower_brim_width", 3.0).max(0.0);
        // Bambu puts the tower's outline (with its brim) at wipe_tower_x/y.
        let x0 = raw.f64_or("wipe_tower_x", 15.0) + 2.0;
        let y0 = raw.f64_or("wipe_tower_y", 220.0) + 2.0;
        Some(Tower {
            x0,
            y0,
            width,
            depth,
            line_width: pw,
            gap,
            top_layer,
            changes: changes.to_vec(),
            brim_width,
            speed: raw.f64_or("prime_tower_max_speed", 90.0).min(raw.f64_or("sparse_infill_speed", 90.0)),
            first_layer_speed: raw.f64_or("initial_layer_infill_speed", 50.0),
            accel: 500.0,
        })
    }

    /// Bounds with the brim, mm: `(min, max)`.
    #[must_use]
    pub fn bounds(&self) -> ((f64, f64), (f64, f64)) {
        let b = self.brim_width + self.line_width / 2.0;
        ((self.x0 - b, self.y0 - b), (self.x0 + self.width + b, self.y0 + self.depth + b))
    }

    fn e(&self, len: f64, h: f64, e_per_mm3: f64) -> f64 {
        line_volume(len, self.line_width, h) * e_per_mm3
    }

    /// Where [`Tower::walls`] starts, mm.
    #[must_use]
    pub fn walls_start(&self, li: usize) -> (f64, f64) {
        if li == 0 {
            let b = (self.brim_width / self.line_width).floor() * self.line_width;
            (self.x0 - b, self.y0 - b)
        } else {
            (self.x0, self.y0)
        }
    }

    /// The walls of layer `li` (with the brim on the first) and, on a layer
    /// without a change, a fill so the next layer has something to stand
    /// on: solid on the first layer, sparse above.
    #[must_use]
    pub fn walls(&self, li: usize, h: f64, e_per_mm3: f64, sparse: bool) -> Block {
        let mut w = Writer::new(self.accel);
        let first = li == 0;
        let f = if first { self.first_layer_speed } else { self.speed };
        w.text.push_str("; FEATURE: Prime tower\n; LINE_WIDTH: ");
        let _ = writeln!(w.text, "{:.6}", self.line_width);
        w.text.push_str("; WIPE_TOWER_START\n");
        let pw = self.line_width;
        let rect = |w: &mut Writer, inset: f64| {
            let (x0, y0) = (self.x0 + inset, self.y0 + inset);
            let (x1, y1) = (self.x0 + self.width - inset, self.y0 + self.depth - inset);
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            w.travel(x0, y0);
            for (x, y) in [(x1, y0), (x1, y1), (x0, y1), (x0, y0)] {
                let len = (x - w.x).hypot(y - w.y);
                w.extrude(x, y, self.e(len, h, e_per_mm3), f);
            }
        };
        if first {
            let loops = (self.brim_width / pw).floor() as usize;
            for k in (1..=loops).rev() {
                rect(&mut w, -(k as f64) * pw);
            }
        }
        rect(&mut w, 0.0);
        if sparse {
            // Solid on the first layer, sparse lines 4 widths apart above.
            let step = if first { pw } else { 4.0 * pw };
            let (x0, x1) = (self.x0 + pw, self.x0 + self.width - pw);
            let mut y = self.y0 + pw;
            let mut fwd = true;
            w.travel(x0, y);
            while y <= self.y0 + self.depth - pw + 1e-6 {
                let (xa, xb) = if fwd { (x0, x1) } else { (x1, x0) };
                if (w.x - xa).abs() > 1e-6 {
                    w.travel(xa, y);
                }
                w.extrude(xb, y, self.e(x1 - x0, h, e_per_mm3), f);
                y += step;
                fwd = !fwd;
            }
        }
        w.text.push_str("; WIPE_TOWER_END\n");
        w.finish()
    }

    /// Where the purge of change `k` of layer `li` starts, mm.
    #[must_use]
    pub fn purge_start(&self, li: usize, k: usize, h: f64, volume: f64) -> (f64, f64) {
        let (y, _) = self.purge_rows(li, k, h, volume);
        (self.x0 + self.line_width, y)
    }

    /// First row and row step of change `k` on layer `li`.
    fn purge_rows(&self, li: usize, k: usize, h: f64, volume: f64) -> (f64, f64) {
        let pw = self.line_width;
        let step = if li == 0 { pw } else { pw * self.gap };
        let rows = self.rows(li, h, volume);
        (self.y0 + pw + k as f64 * rows as f64 * step, step)
    }

    fn rows(&self, li: usize, h: f64, volume: f64) -> usize {
        let pw = self.line_width;
        let inner = self.width - 2.0 * pw;
        let rows = ((volume / line_volume(1.0, pw, h)) / inner).ceil().max(1.0);
        if li == 0 {
            // The first layer is solid: the rows of a gapped layer, closed
            // up (Bambu's `wipe_depth / m_perimeter_width`).
            ((rows * self.gap).floor() as usize).max(1)
        } else {
            rows as usize
        }
    }

    /// The purge lines of change `k` on layer `li`: `volume` mm³ of the new
    /// filament, back and forth across the tower.
    #[must_use]
    pub fn purge(&self, li: usize, k: usize, h: f64, volume: f64, e_per_mm3: f64) -> Block {
        let mut w = Writer::new(self.accel);
        let pw = self.line_width;
        let (mut y, step) = self.purge_rows(li, k, h, volume);
        let rows = self.rows(li, h, volume);
        let (x0, x1) = (self.x0 + pw, self.x0 + self.width - pw);
        let f = if li == 0 { self.first_layer_speed } else { self.speed };
        w.x = x0;
        w.y = y;
        let top = self.y0 + self.depth - pw + 1e-6;
        let mut fwd = true;
        for r in 0..rows {
            if y > top {
                break;
            }
            if r > 0 {
                w.extrude(w.x, y, self.e(step, h, e_per_mm3), f);
            }
            let xb = if fwd { x1 } else { x0 };
            w.extrude(xb, y, self.e(x1 - x0, h, e_per_mm3), f);
            y += step;
            fwd = !fwd;
        }
        w.finish()
    }
}

/// Writes tower moves, tracking the nozzle.
struct Writer {
    text: String,
    x: f64,
    y: f64,
    e: f64,
    len_time: f64,
    accel: f64,
}

impl Writer {
    fn new(accel: f64) -> Self {
        let mut text = String::new();
        let _ = writeln!(text, "M204 S{accel:.0}");
        Self {
            text,
            x: f64::NAN,
            y: f64::NAN,
            e: 0.0,
            len_time: 0.0,
            accel,
        }
    }

    fn travel(&mut self, x: f64, y: f64) {
        let _ = writeln!(self.text, "G1 X{x:.3} Y{y:.3} F42000");
        if self.x.is_finite() {
            self.len_time += (x - self.x).hypot(y - self.y) / 300.0;
        }
        self.x = x;
        self.y = y;
    }

    fn extrude(&mut self, x: f64, y: f64, e: f64, f: f64) {
        let _ = writeln!(self.text, "G1 X{x:.3} Y{y:.3} E{e:.5} F{:.0}", f * 60.0);
        let len = (x - self.x).hypot(y - self.y);
        // Short lines never reach full speed: a trapezoid with this accel.
        let accel_len = f * f / self.accel;
        self.len_time += if len >= accel_len { len / f + f / self.accel } else { 2.0 * (len / self.accel).sqrt() };
        self.x = x;
        self.y = y;
        self.e += e;
    }

    fn finish(self) -> Block {
        Block {
            text: self.text,
            e_mm: self.e,
            end: (self.x, self.y),
            time_s: self.len_time,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_change_per_layer_gives_bambus_17mm_tower() {
        // Bambu's two-cube plate on the A1: one change on each of 100
        // layers, 30 mm³ each: a 17 mm square tower.
        let set = nudl_profile::bundled::a1_standard_pla().unwrap();
        let raw = set.merged();
        let t = Tower::plan(&raw, &[1; 100], &[0.2; 100], 30.0).unwrap();
        assert!((t.width - 17.0).abs() < 1e-9, "{}", t.width);
        // 21 rows of 16 mm, 0.75 mm apart, as in Bambu's G-code.
        assert_eq!(t.rows(50, 0.2, 30.0), 21);
        // Bambu's lines of that change hold 13.34 mm of filament: 32.1 mm³.
        let b = t.purge(50, 0, 0.2, 30.0, 1.0);
        assert!((b.e_mm - 32.1).abs() < 0.2, "{}", b.e_mm);
    }
}
