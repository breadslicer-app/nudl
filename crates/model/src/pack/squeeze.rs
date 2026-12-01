//! Emptying the last plate: each of its objects is squeezed onto another
//! plate, the objects there moving aside to make room.
//!
//! The greedy packing places each object once and never moves it again, so
//! it often leaves a plate's room in gaps none of the objects left fits.
//! Here the object goes in anyway, where it overlaps least, and the objects
//! that overlap then move, one at a time, to the place near theirs (and an
//! angle or two either way) where they overlap least, until none overlaps:
//! the overlap is counted in cells, the plate keeping how many objects
//! cover each cell and, per row, the running sum of that, so a place is
//! scored in one pass over the object's rows. When no move helps, the
//! object overlapping most jumps to the least crowded place on the whole
//! plate. Bounded by a deadline; a plate that does not come clear keeps its
//! objects as they were.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rayon::prelude::*;

use super::{Footprint, Plate, Shape};

/// One object on a plate being squeezed: which object, its angle and its
/// corner (cells).
pub(super) type Spot = (usize, usize, [i32; 2]);

/// How far an object moves in one step, cells (searched every `STEP`, then
/// to the cell around the best).
const REACH: i32 = 40;
const STEP: i32 = 4;
/// How many angles either way an object may turn in one step.
const TURN: usize = 2;
/// A whole-plate search: positions every `WIDE` cells.
const WIDE: i32 = 8;

/// A plate's cover counts.
struct Counts {
    grid: [i32; 2],
    /// Objects covering each cell, row by row.
    count: Vec<u16>,
    /// Per row, the running sum of `count` (`grid[0] + 1` per row).
    sums: Vec<u32>,
}

impl Counts {
    fn new(base: &Plate) -> Self {
        let [w, h] = base.grid;
        let mut c = Counts { grid: base.grid, count: vec![0; (w * h).max(0) as usize], sums: vec![0; ((w + 1) * h).max(0) as usize] };
        // What stands on every plate (a prime tower) counts as covered.
        for (y, row) in base.rows.iter().enumerate() {
            for &(a, b) in row {
                for x in a.max(0)..b.min(w) {
                    c.count[y * w as usize + x as usize] += 1;
                }
            }
            c.resum(y as i32);
        }
        c
    }

    fn resum(&mut self, y: i32) {
        let w = self.grid[0] as usize;
        let (row, sums) = (&self.count[y as usize * w..(y as usize + 1) * w], &mut self.sums[y as usize * (w + 1)..(y as usize + 1) * (w + 1)]);
        let mut s = 0;
        sums[0] = 0;
        for (k, &c) in row.iter().enumerate() {
            s += u32::from(c);
            sums[k + 1] = s;
        }
    }

    /// Adds (`up`) or takes away `shape`'s covered cells at `at`.
    fn put(&mut self, shape: &Shape, at: [i32; 2], up: bool) {
        let w = self.grid[0];
        for (r, row) in shape.rows.iter().enumerate() {
            let y = at[1] + r as i32;
            if y < 0 || y >= self.grid[1] || row.is_empty() {
                continue;
            }
            for &(a, b) in row {
                for x in (a + at[0]).max(0)..(b + at[0]).min(w) {
                    let c = &mut self.count[(y * w + x) as usize];
                    *c = if up { *c + 1 } else { c.saturating_sub(1) };
                }
            }
            self.resum(y);
        }
    }

    /// How many covered cells `shape`, grown, at `at` reaches (each counted
    /// once per object covering it).
    fn overlap(&self, shape: &Shape, at: [i32; 2]) -> u64 {
        let w = self.grid[0];
        let mut total = 0u64;
        for (r, row) in shape.grown.iter().enumerate() {
            let y = at[1] - shape.grow + r as i32;
            if y < 0 || y >= self.grid[1] {
                continue;
            }
            let sums = &self.sums[(y * (w + 1)) as usize..((y + 1) * (w + 1)) as usize];
            for &(a, b) in row {
                let (a, b) = ((a + at[0]).clamp(0, w), (b + at[0]).clamp(0, w));
                total += u64::from(sums[b as usize] - sums[a as usize]);
            }
        }
        total
    }

    /// Whether `shape` at `at` lies on the plate.
    fn holds(&self, shape: &Shape, at: [i32; 2]) -> bool {
        at[0] >= 0 && at[1] >= 0 && at[0] + shape.w <= self.grid[0] && at[1] + shape.h <= self.grid[1]
    }

    /// The place among `angles` and positions around `near` (all over the
    /// plate when `None`) where `fp` overlaps least, and that overlap.
    fn least(&self, fp: &Footprint, angles: &[usize], near: Option<[i32; 2]>) -> Option<(usize, [i32; 2], u64)> {
        angles
            .par_iter()
            .filter_map(|&a| {
                let s = &fp.shapes[a];
                if s.rows.is_empty() || s.w > self.grid[0] || s.h > self.grid[1] {
                    return None;
                }
                let (x1, y1) = (self.grid[0] - s.w, self.grid[1] - s.h);
                let (lo, hi, step) = match near {
                    Some(c) => ([(c[0] - REACH).max(0), (c[1] - REACH).max(0)], [(c[0] + REACH).min(x1), (c[1] + REACH).min(y1)], STEP),
                    None => ([0, 0], [x1, y1], WIDE),
                };
                let mut mine: Option<([i32; 2], u64)> = None;
                let try_at = |at: [i32; 2], mine: &mut Option<([i32; 2], u64)>| {
                    let o = self.overlap(s, at);
                    if mine.is_none_or(|m| o < m.1) {
                        *mine = Some((at, o));
                    }
                };
                if let Some(c) = near {
                    try_at([c[0].clamp(0, x1), c[1].clamp(0, y1)], &mut mine);
                }
                let mut y = lo[1];
                while y <= hi[1] {
                    let mut x = lo[0];
                    while x <= hi[0] {
                        try_at([x, y], &mut mine);
                        x += step;
                    }
                    y += step;
                }
                // To the cell around the best.
                let (c, _) = mine?;
                for dy in -step..=step {
                    for dx in -step..=step {
                        let at = [(c[0] + dx).clamp(0, x1), (c[1] + dy).clamp(0, y1)];
                        try_at(at, &mut mine);
                    }
                }
                mine.map(|(at, o)| (a, at, o))
            })
            .min_by_key(|&(a, at, o)| (o, a, at[1], at[0]))
    }
}

/// The objects `on` a plate (`base`: what stands on every plate) with
/// `extra` squeezed in among them, all clear of each other; `None` when
/// they do not come clear within `moves` moves (a count, so the outcome is
/// the same on any machine; `deadline` is only a safety cap).
pub(super) fn squeeze_in(fps: &[Arc<Footprint>], base: &Plate, on: &[Spot], extra: usize, moves: usize, deadline: Instant, cancel: &AtomicBool) -> Option<Vec<Spot>> {
    if moves == 0 {
        return None;
    }
    let turns = fps[extra].shapes.len();
    let every: Vec<usize> = (0..turns).collect();
    let mut counts = Counts::new(base);
    let mut spots: Vec<Spot> = on.to_vec();
    for &(i, a, at) in &spots {
        counts.put(&fps[i].shapes[a], at, true);
    }
    // In where it overlaps least.
    let (a, at, _) = counts.least(&fps[extra], &every, None)?;
    counts.put(&fps[extra].shapes[a], at, true);
    spots.push((extra, a, at));

    let own = |spots: &[Spot], counts: &Counts, k: usize| {
        let (i, a, at) = spots[k];
        let s = &fps[i].shapes[a];
        // Its own cells count once in what its grown shape reaches.
        counts.overlap(s, at).saturating_sub(s.area as u64)
    };
    let mut seed = 0x2545_f491_4f6c_dd1d_u64 ^ (extra as u64);
    let mut stuck = 0;
    let mut last: Option<usize> = None;
    for step in 0..=moves {
        if Instant::now() >= deadline || cancel.load(Ordering::Relaxed) {
            return None;
        }
        let over: Vec<u64> = (0..spots.len()).map(|k| own(&spots, &counts, k)).collect();
        if over.iter().all(|&o| o == 0) {
            return Some(spots);
        }
        if step == moves {
            break;
        }
        // The object overlapping most (not the one just moved, unless it
        // is the only one).
        let k = (0..spots.len())
            .filter(|&k| over[k] > 0 && (Some(k) != last || over.iter().filter(|&&o| o > 0).count() == 1))
            .max_by_key(|&k| (over[k], k))?;
        let (i, a, at) = spots[k];
        let fp = &fps[i];
        counts.put(&fp.shapes[a], at, false);
        let near: Vec<usize> = if turns > 1 { (0..=2 * TURN).map(|d| (a + turns + d - TURN) % turns).collect() } else { vec![a] };
        let jump = stuck >= 3;
        let moved = if jump {
            // A jump: anywhere on the plate, any angle; or, now and then,
            // a random place. It always lands: that is how a crowd that
            // no single step helps comes apart.
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            if seed.is_multiple_of(3) {
                let s = &fp.shapes[a];
                let at = [((seed >> 8) % (counts.grid[0] - s.w + 1).max(1) as u64) as i32, ((seed >> 32) % (counts.grid[1] - s.h + 1).max(1) as u64) as i32];
                Some((a, at, counts.overlap(s, at)))
            } else {
                counts.least(fp, &every, None)
            }
        } else {
            counts.least(fp, &near, Some(at))
        };
        let before = counts.overlap(&fp.shapes[a], at);
        match moved {
            Some((na, nat, no)) if jump || no < before || (no == before && nat != at) => {
                counts.put(&fp.shapes[na], nat, true);
                spots[k] = (i, na, nat);
                stuck = if jump || no < before { 0 } else { stuck + 1 };
            }
            _ => {
                counts.put(&fp.shapes[a], at, true);
                stuck += 1;
            }
        }
        last = Some(k);
        debug_assert!(counts.holds(&fps[spots[k].0].shapes[spots[k].1], spots[k].2));

    }
    None
}
