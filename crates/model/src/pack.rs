//! Packs objects into as few plates as they take: nudl's own arrange for
//! "Arrange all plates", where nothing stays where it was.
//!
//! Bambu's arrange ([`crate::arrange`]) sees each object as its convex hull
//! and turns it, at most, by quarter turns. Long, curved parts (feathers,
//! blades, letters) waste most of their hull, so this packer sees each object
//! as its real shadow from above, on a grid, at any angle about Z:
//!
//! - Each object's shadow is drawn on a grid of [`PackSettings::cell`] mm at
//!   every angle it may take. The drawing covers every cell a triangle
//!   touches, so an object never pokes out of its cells. To test a place, the
//!   object is grown by the gap plus a cell's diagonal: two objects whose
//!   cells keep that far apart keep the gap, whatever the grid. The gap kept
//!   is the one asked for, at most a cell's diagonal more.
//! - Objects go biggest first, each onto the first plate it fits on (first
//!   fit decreasing, as Bambu's arrange over plates), at the angle and place
//!   that keep the pile lowest, then leftmost (bottom-left fill): the small
//!   ones fall into the gaps the big ones leave.
//! - Several orders and weightings run in parallel; the result with the
//!   fewest plates wins, then the one whose last plate holds least. A
//!   variant stops as soon as it needs more plates than the best so far.
//! - Each plate's pile is then centred on it.
//!
//! The rows of a drawing are lists of intervals: a place is tested row by
//! row against the plate's own intervals, sliding right past each obstacle
//! (the leftmost free place of a row of the plate comes out of one pass).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;

mod squeeze;

/// How to pack.
#[derive(Clone, Debug)]
pub struct PackSettings {
    /// A plate's printable area, mm (every plate alike).
    pub plate: [f64; 2],
    /// The smallest distance kept between two objects, mm.
    pub gap: f64,
    /// The grid's cell, mm.
    pub cell: f64,
    /// The angles an object may take about Z: this many, evenly spread over
    /// a turn. 1 keeps each object as it is turned.
    pub turns: u32,
    /// The most plates the objects may take.
    pub max_plates: usize,
    /// What stands on every plate already (a prime tower), as polygons in
    /// the plate's own frame (its corner at 0, 0), mm.
    pub obstacles: Vec<Vec<[f64; 2]>>,
    /// No variant starts after this long (the first one always runs).
    pub time_limit: Duration,
    /// How long, at most, the last plate's objects are squeezed onto the
    /// others (when the plates could be fewer).
    pub squeeze_for: Duration,
}

impl Default for PackSettings {
    fn default() -> Self {
        Self {
            plate: [256.0, 256.0],
            gap: 2.0,
            cell: 0.5,
            turns: 72,
            max_plates: crate::plates::MAX_PLATES,
            obstacles: Vec::new(),
            time_limit: Duration::from_millis(1500),
            squeeze_for: Duration::from_millis(2500),
        }
    }
}

/// Where an object goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Packed {
    /// The plate, counted from 0 in the order they fill.
    pub plate: usize,
    /// The turn about Z to give the object, radians counter-clockwise.
    pub turn: f64,
    /// Where the centre of the turned object's footprint (its XY bounding
    /// box) goes, in the plate's own frame, mm.
    pub centre: [f64; 2],
}

/// What [`pack`] found.
#[derive(Clone, Debug)]
pub struct PackOutcome {
    /// Per object, where it goes; `None` when it fits on no plate.
    pub placed: Vec<Option<Packed>>,
    /// How many plates hold an object.
    pub plates: usize,
    /// The fewest plates the objects' areas allow (a lower bound).
    pub at_least: usize,
    /// How many variants ran.
    pub variants: usize,
    pub footprints: Duration,
    pub search: Duration,
}

/// One row of a drawing: half-open cell intervals `[a, b)`, sorted, apart.
type Row = Vec<(i32, i32)>;

/// An object's drawing at one angle.
#[derive(Debug)]
struct Shape {
    /// The turn, radians.
    turn: f64,
    /// Size in cells of the covered cells (the object lies within).
    w: i32,
    h: i32,
    /// The covered cells, row by row (`h` rows).
    rows: Vec<Row>,
    /// The covered cells grown by the gap: rows from `-grow`, `h + 2 grow`
    /// of them, intervals from `-grow` too.
    grown: Vec<Row>,
    grow: i32,
    /// How many cells it covers.
    area: i64,
    /// The turned footprint's bounding box size, mm.
    size: [f64; 2],
}

/// An object's drawings, one per angle.
#[derive(Debug)]
struct Footprint {
    shapes: Vec<Shape>,
    /// The cells covered at the angle that covers least.
    least: i64,
    /// The longest side over the angles, cells.
    long: i32,
}

/// Packs `meshes` (each object's mesh as it stands on the bed, world
/// coordinates) into as few plates as they take. `None` when `cancel` is
/// set. `done` counts the variants finished (for a progress bar out of
/// [`variant_count`]).
#[must_use]
pub fn pack(meshes: &[&IndexedMesh], settings: &PackSettings, cancel: &AtomicBool, done: &AtomicUsize) -> Option<PackOutcome> {
    let started = Instant::now();
    let cell = settings.cell.max(0.05);
    let turns = settings.turns.max(1);
    let angles: Vec<f64> = (0..turns).map(|k| std::f64::consts::TAU * f64::from(k) / f64::from(turns)).collect();
    // Grown so that cells this far apart keep the gap (see the module doc).
    let reach = (settings.gap.max(0.0) + std::f64::consts::SQRT_2 * cell) / cell;
    // Copies share their drawings.
    let keys: Vec<u64> = meshes.par_iter().map(|m| shape_key(m)).collect();
    let mut firsts: HashMap<u64, usize> = HashMap::new();
    let from: Vec<usize> = keys.iter().enumerate().map(|(i, k)| *firsts.entry(*k).or_insert(i)).collect();
    let drawn: Vec<Option<Arc<Footprint>>> = (0..meshes.len())
        .into_par_iter()
        .map(|i| (from[i] == i).then(|| Arc::new(footprint(meshes[i], &angles, cell, reach))))
        .collect();
    let footprints: Vec<Arc<Footprint>> =
        (0..meshes.len()).map(|i| drawn[from[i]].clone().expect("the first copy is drawn")).collect();
    let footprinted = Instant::now();
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let grid = [(settings.plate[0] / cell).floor() as i32, (settings.plate[1] / cell).floor() as i32];
    let empty = Plate::new(grid, &settings.obstacles, cell);
    let room = i64::from(grid[0]) * i64::from(grid[1]) - empty.area;
    let total: i64 = footprints.iter().filter(|f| fits_empty(f, &empty)).map(|f| f.least).sum();
    let room = room.max(1);
    let at_least = usize::try_from((total + room - 1) / room).unwrap_or(1).max(1);

    let variants = variants(&footprints, turns as usize);
    // The first variant alone: often it is as good as it gets.
    let first = run(&footprints, &variants[0], &empty, settings.max_plates, usize::MAX, cancel)?;
    done.fetch_add(1, Ordering::Relaxed);
    let mut best = (0, first);
    let mut ran = 1;
    if best.1.plates > at_least {
        let bound = AtomicUsize::new(best.1.plates);
        let deadline = started + settings.time_limit;
        let rest: Vec<Option<(usize, Layout)>> = variants[1..]
            .par_iter()
            .enumerate()
            .map(|(k, v)| {
                if Instant::now() >= deadline || cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let got = run(&footprints, v, &empty, settings.max_plates, bound.load(Ordering::Relaxed), cancel);
                done.fetch_add(1, Ordering::Relaxed);
                let got = got?;
                bound.fetch_min(got.plates, Ordering::Relaxed);
                Some((k + 1, got))
            })
            .collect();
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        for (k, layout) in rest.into_iter().flatten() {
            ran += 1;
            if layout.better_than(&best.1) {
                best = (k, layout);
            }
        }
    }
    let mut layout = best.1;
    if layout.plates > at_least {
        empty_last(&footprints, &mut layout, &empty, at_least, Instant::now() + settings.squeeze_for, cancel);
    }
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let placed = layout.finish(&footprints, cell, &empty);
    Some(PackOutcome {
        placed,
        plates: layout.plates,
        at_least,
        variants: ran,
        footprints: footprinted - started,
        search: footprinted.elapsed(),
    })
}

/// How many variants [`pack`] may run for `count` objects turning to
/// `turns` angles.
#[must_use]
pub fn variant_count(count: usize, turns: u32) -> usize {
    let aligned = if turns >= 4 && turns.is_multiple_of(2) { turns as usize / 2 * ALIGNED.len() } else { 0 };
    if count <= 1 { 1 } else { ORDERS * FREE.len() + aligned }
}

/// Orders tried: by area, by length, then shuffled a little.
const ORDERS: usize = 6;
/// How much an object's height counts against where it starts (bottom-left
/// fill weights the top of the pile, its middle or its bottom).
const WEIGHTS: [f64; 3] = [1.0, 0.5, 0.0];
/// What the aligned variants aim at (each over every angle of a half turn).
const ALIGNED: [Aim; 7] = [Aim::Near, Aim::Extent, Aim::Middle, Aim::Low(1.0), Aim::Left(1.0), Aim::Corner, Aim::Compact];
/// What the variants with every angle free aim at, each over the orders.
const FREE: [Aim; 6] = [Aim::Low(1.0), Aim::Near, Aim::Extent, Aim::Middle, Aim::Low(0.5), Aim::Low(0.0)];

/// One way to pack: the order objects go in and the weight of their height.
#[derive(Clone, Debug)]
struct Variant {
    order: Vec<usize>,
    aim: Aim,
    /// The big objects all at this angle (an index into the angles) or
    /// half a turn from it: long parts side by side, head to tail. The
    /// small ones still take any angle.
    align: Option<usize>,
}

/// An object over this share of a plate is big (aligned variants turn it
/// alike).
const BIG: f64 = 0.03;

fn variants(fps: &[Arc<Footprint>], turns: usize) -> Vec<Variant> {
    let n = fps.len();
    let mut by_area: Vec<usize> = (0..n).collect();
    by_area.sort_by_key(|&i| (std::cmp::Reverse(fps[i].least), i));
    let mut by_long: Vec<usize> = (0..n).collect();
    by_long.sort_by_key(|&i| (std::cmp::Reverse(fps[i].long), std::cmp::Reverse(fps[i].least), i));
    let mut orders = vec![by_area.clone(), by_long];
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    while orders.len() < ORDERS && n > 1 {
        // Swaps of neighbours in the area order, more for each order.
        let mut o = by_area.clone();
        let swaps = orders.len() * n / 3 + 1;
        for _ in 0..swaps {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let k = (seed % (n as u64 - 1)) as usize;
            o.swap(k, k + 1);
        }
        orders.push(o);
    }
    let mut out = vec![Variant { order: by_area.clone(), aim: Aim::Low(WEIGHTS[0]), align: None }];
    // The big objects turned alike, at every angle of a half turn: what
    // packs long parts best, and cheap (two angles each). Then the other
    // orders and weights, every angle free; the likeliest first, when time
    // runs out.
    let half = if turns >= 4 && turns.is_multiple_of(2) { turns / 2 } else { 0 };
    for aim in ALIGNED {
        for k in 0..half {
            out.push(Variant { order: by_area.clone(), aim, align: Some(k) });
        }
    }
    for aim in FREE {
        for order in &orders {
            if aim != Aim::Low(WEIGHTS[0]) || order != &by_area {
                out.push(Variant { order: order.clone(), aim, align: None });
            }
        }
    }
    if n <= 1 {
        out.truncate(1);
    }
    out
}

/// Whether an object fits on an empty plate at some angle.
fn fits_empty(fp: &Footprint, empty: &Plate) -> bool {
    fp.shapes.iter().any(|s| s.w <= empty.grid[0] && s.h <= empty.grid[1] && !s.rows.is_empty())
}

/// A key shared by copies: the mesh's shape about its footprint's centre.
fn shape_key(mesh: &IndexedMesh) -> u64 {
    let (lo, hi) = xy_bounds(mesh);
    let c = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
    let mut h = std::collections::hash_map::DefaultHasher::new();
    mesh.faces().len().hash(&mut h);
    mesh.vertices().len().hash(&mut h);
    for v in mesh.vertices() {
        let a = v.as_array();
        ((f64::from(a[0]) - c[0]) * 1e4).round().to_bits().hash(&mut h);
        ((f64::from(a[1]) - c[1]) * 1e4).round().to_bits().hash(&mut h);
    }
    h.finish()
}

fn xy_bounds(mesh: &IndexedMesh) -> ([f64; 2], [f64; 2]) {
    let mut lo = [f64::MAX; 2];
    let mut hi = [f64::MIN; 2];
    for v in mesh.vertices() {
        let a = v.as_array();
        for k in 0..2 {
            lo[k] = lo[k].min(f64::from(a[k]));
            hi[k] = hi[k].max(f64::from(a[k]));
        }
    }
    (lo, hi)
}

/// `mesh`'s drawings at `angles`, grown by `reach` cells for testing.
fn footprint(mesh: &IndexedMesh, angles: &[f64], cell: f64, reach: f64) -> Footprint {
    let (lo, hi) = xy_bounds(mesh);
    let c = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
    let pts: Vec<[f64; 2]> = mesh.vertices().iter().map(|v| [f64::from(v.as_array()[0]) - c[0], f64::from(v.as_array()[1]) - c[1]]).collect();
    // Only faces with area from above draw (walls add nothing).
    let tris: Vec<[usize; 3]> = mesh
        .faces()
        .iter()
        .map(|f| f.vertices.map(usize::from))
        .filter(|t| {
            let (a, b, c) = (pts[t[0]], pts[t[1]], pts[t[2]]);
            ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() > 1e-12
        })
        .collect();
    let shapes: Vec<Shape> = angles.par_iter().map(|&a| draw(&pts, &tris, a, cell, reach, None)).collect();
    let least = shapes.iter().map(|s| s.area).min().unwrap_or(0);
    let long = shapes.iter().map(|s| s.w.max(s.h)).max().unwrap_or(0);
    Footprint { shapes, least, long }
}

/// The shadow of `tris` turned by `turn`, on the grid: every cell a triangle
/// touches. The grid starts at `origin` (turned frame, mm), else at the
/// shadow's corner.
fn draw(pts: &[[f64; 2]], tris: &[[usize; 3]], turn: f64, cell: f64, reach: f64, origin: Option<[f64; 2]>) -> Shape {
    let (s, c) = turn.sin_cos();
    let q: Vec<[f64; 2]> = pts.iter().map(|p| [c * p[0] - s * p[1], s * p[0] + c * p[1]]).collect();
    // The box of every point: its middle is where the object's footprint
    // centre (its placement) goes.
    let mut lo = [f64::MAX; 2];
    let mut hi = [f64::MIN; 2];
    for p in &q {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    if tris.is_empty() {
        return Shape { turn, w: 0, h: 0, rows: Vec::new(), grown: Vec::new(), grow: 0, area: 0, size: [0.0; 2] };
    }
    let size = [hi[0] - lo[0], hi[1] - lo[1]];
    if let Some(o) = origin {
        lo = o;
    }
    let w = ((hi[0] - lo[0]) / cell).floor() as i32 + 1;
    let h = ((hi[1] - lo[1]) / cell).floor() as i32 + 1;
    let words = (w as usize).div_ceil(64);
    let mut bits = vec![0u64; words * h as usize];
    let at = |p: [f64; 2]| [(p[0] - lo[0]) / cell, (p[1] - lo[1]) / cell];
    for t in tris {
        let v = [at(q[t[0]]), at(q[t[1]]), at(q[t[2]])];
        let y0 = v.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
        let y1 = v.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
        let (r0, r1) = ((y0.floor() as i32).max(0), (y1.floor() as i32).min(h - 1));
        for r in r0..=r1 {
            // The triangle within the strip [r, r + 1]: its x-range.
            let (sy0, sy1) = (f64::from(r), f64::from(r + 1));
            let (mut xl, mut xr) = (f64::MAX, f64::MIN);
            for e in 0..3 {
                let (a, b) = (v[e], v[(e + 1) % 3]);
                let (ya, yb) = (a[1].min(b[1]), a[1].max(b[1]));
                if yb < sy0 || ya > sy1 {
                    continue;
                }
                if (b[1] - a[1]).abs() < 1e-12 {
                    xl = xl.min(a[0].min(b[0]));
                    xr = xr.max(a[0].max(b[0]));
                    continue;
                }
                for y in [ya.max(sy0), yb.min(sy1)] {
                    let x = a[0] + (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]);
                    xl = xl.min(x);
                    xr = xr.max(x);
                }
            }
            if xl > xr {
                continue;
            }
            let (c0, c1) = ((xl.floor() as i32).max(0), (xr.floor() as i32).min(w - 1));
            let row = &mut bits[r as usize * words..(r as usize + 1) * words];
            set_bits(row, c0, c1);
        }
    }
    let rows: Vec<Row> = (0..h as usize).map(|r| intervals(&bits[r * words..(r + 1) * words], w)).collect();
    let area: i64 = rows.iter().flatten().map(|&(a, b)| i64::from(b - a)).sum();
    let grow = reach.floor() as i32;
    let grown = grown_rows(&rows, reach, grow);
    Shape { turn, w, h, rows, grown, grow, area, size }
}

/// Sets bits `c0..=c1` of a row.
fn set_bits(row: &mut [u64], c0: i32, c1: i32) {
    if c1 < c0 {
        return;
    }
    let (c0, c1) = (c0 as usize, c1 as usize);
    let (w0, w1) = (c0 / 64, c1 / 64);
    for (k, word) in row.iter_mut().enumerate().take(w1 + 1).skip(w0) {
        let from = if k == w0 { c0 % 64 } else { 0 };
        let to = if k == w1 { c1 % 64 } else { 63 };
        let mask = if to - from == 63 { u64::MAX } else { ((1u64 << (to - from + 1)) - 1) << from };
        *word |= mask;
    }
}

/// The runs of set bits of a row `w` wide.
fn intervals(row: &[u64], w: i32) -> Row {
    let mut out = Vec::new();
    let mut x = 0;
    while x < w {
        let set = |x: i32| row[x as usize / 64] >> (x as usize % 64) & 1 == 1;
        if !set(x) {
            // Skip a whole empty word at once.
            if x % 64 == 0 && row[x as usize / 64] == 0 {
                x += 64;
            } else {
                x += 1;
            }
            continue;
        }
        let a = x;
        while x < w && set(x) {
            x += 1;
        }
        out.push((a, x));
    }
    out
}

/// `rows` grown by a disc of `reach` cells: rows from `-grow`.
fn grown_rows(rows: &[Row], reach: f64, grow: i32) -> Vec<Row> {
    let h = rows.len() as i32;
    let widths: Vec<i32> = (-grow..=grow).map(|d| (reach * reach - f64::from(d * d)).max(0.0).sqrt().floor() as i32).collect();
    (-grow..h + grow)
        .map(|y| {
            let mut all: Vec<(i32, i32)> = Vec::new();
            for d in -grow..=grow {
                let r = y + d;
                if r < 0 || r >= h {
                    continue;
                }
                let k = widths[(d + grow) as usize];
                all.extend(rows[r as usize].iter().map(|&(a, b)| (a - k, b + k)));
            }
            merge(all)
        })
        .collect()
}

/// Sorted, overlapping or touching intervals joined.
fn merge(mut all: Vec<(i32, i32)>) -> Row {
    all.sort_unstable();
    let mut out: Row = Vec::with_capacity(all.len());
    for (a, b) in all {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// A plate being filled: the covered cells of what is on it, row by row.
#[derive(Clone, Debug)]
struct Plate {
    grid: [i32; 2],
    rows: Vec<Row>,
    /// Cells covered.
    area: i64,
    /// The box around what was put on it (not its obstacles), cells.
    pile: Option<[i32; 4]>,
}

impl Plate {
    fn new(grid: [i32; 2], obstacles: &[Vec<[f64; 2]>], cell: f64) -> Self {
        let mut plate = Plate { grid, rows: vec![Vec::new(); grid[1].max(0) as usize], area: 0, pile: None };
        for poly in obstacles {
            if poly.len() < 3 {
                continue;
            }
            // A fan of triangles drawn as a shape at no turn, where it is.
            let pts: Vec<[f64; 2]> = poly.clone();
            let tris: Vec<[usize; 3]> = (1..pts.len() - 1).map(|k| [0, k, k + 1]).collect();
            let lo = pts.iter().fold([f64::MAX; 2], |m, p| [m[0].min(p[0]), m[1].min(p[1])]);
            let at = [(lo[0] / cell).floor() as i32, (lo[1] / cell).floor() as i32];
            let shape = draw(&pts, &tris, 0.0, cell, 0.0, Some([f64::from(at[0]) * cell, f64::from(at[1]) * cell]));
            plate.stamp(&shape, at);
        }
        plate.pile = None;
        plate
    }

    /// Puts `shape`'s covered cells with its corner at `at`.
    fn stamp(&mut self, shape: &Shape, at: [i32; 2]) {
        for (r, row) in shape.rows.iter().enumerate() {
            let y = at[1] + r as i32;
            if y < 0 || y >= self.grid[1] || row.is_empty() {
                continue;
            }
            let target = &mut self.rows[y as usize];
            let mut all = std::mem::take(target);
            all.extend(row.iter().map(|&(a, b)| ((a + at[0]).max(0), (b + at[0]).min(self.grid[0]))));
            *target = merge(all);
        }
        self.area += shape.area;
        let b = [at[0], at[1], at[0] + shape.w, at[1] + shape.h];
        self.pile = Some(self.pile.map_or(b, |p| [p[0].min(b[0]), p[1].min(b[1]), p[2].max(b[2]), p[3].max(b[3])]));
    }

    /// The leftmost `x` from `x0` where `shape`, grown, at row `y` clears
    /// what is on the plate; `None` past `x1`.
    fn leftmost(&self, shape: &Shape, y: i32, x0: i32, x1: i32) -> Option<i32> {
        let g = &shape.grown;
        let n = g.len();
        let mut x = x0;
        let mut clean = 0;
        let mut r = 0;
        // Rows in turn, round and round, until all of them clear at `x`.
        while clean < n {
            let py = y - shape.grow + r as i32;
            let mut bumped = false;
            if py >= 0 && py < self.grid[1] && !g[r].is_empty() {
                let occ = &self.rows[py as usize];
                if !occ.is_empty() {
                    for &(s0, s1) in &g[r] {
                        // The first interval of the plate ending past x + s0.
                        let k = occ.partition_point(|&(_, o1)| o1 <= x + s0);
                        if let Some(&(o0, o1)) = occ.get(k)
                            && o0 < x + s1
                        {
                            x = o1 - s0;
                            bumped = true;
                            break;
                        }
                    }
                }
            }
            if bumped {
                if x > x1 {
                    return None;
                }
                // The same row again at the new place (another of the
                // plate's intervals may be there), then every other one.
                clean = 0;
                continue;
            }
            clean += 1;
            r = (r + 1) % n;
        }
        Some(x)
    }

    /// The rightmost `x` up to `x1` where `shape`, grown, at row `y` clears
    /// what is on the plate; `None` before `x0`.
    fn rightmost(&self, shape: &Shape, y: i32, x0: i32, x1: i32) -> Option<i32> {
        let g = &shape.grown;
        let n = g.len();
        let mut x = x1;
        let mut clean = 0;
        let mut r = 0;
        while clean < n {
            let py = y - shape.grow + r as i32;
            let mut bumped = false;
            if py >= 0 && py < self.grid[1] && !g[r].is_empty() {
                let occ = &self.rows[py as usize];
                if !occ.is_empty() {
                    for &(s0, s1) in g[r].iter().rev() {
                        // The last interval of the plate starting before x + s1.
                        let k = occ.partition_point(|&(o0, _)| o0 < x + s1);
                        if k > 0
                            && let Some(&(o0, o1)) = occ.get(k - 1)
                            && o1 > x + s0
                        {
                            x = o0 - s1;
                            bumped = true;
                            break;
                        }
                    }
                }
            }
            if bumped {
                if x < x0 {
                    return None;
                }
                clean = 0;
                continue;
            }
            clean += 1;
            r = (r + 1) % n;
        }
        Some(x)
    }

    /// The place nearest `goal` (scaled to the plate, as Breadslicer's
    /// pull to the middle) where `shape` clears what is here: rows outward
    /// from the goal's, each row's nearest free place on either side.
    fn nearest(&self, shape: &Shape, goal: [i32; 2]) -> Option<([i32; 2], f64)> {
        let (x1, y1) = (self.grid[0] - shape.w, self.grid[1] - shape.h);
        if x1 < 0 || y1 < 0 {
            return None;
        }
        let (gw, gh) = (f64::from(self.grid[0]), f64::from(self.grid[1]));
        let dist = |at: [i32; 2]| (f64::from(at[0] - goal[0]) / gw).hypot(f64::from(at[1] - goal[1]) / gh);
        let gx = goal[0].clamp(0, x1);
        let gy = goal[1].clamp(0, y1);
        let mut best: Option<([i32; 2], f64)> = None;
        for k in 0..=2 * (y1 + 1) {
            // gy, gy + 1, gy - 1, gy + 2, ...
            let y = if k % 2 == 0 { gy + k / 2 } else { gy - (k + 1) / 2 };
            if !(0..=y1).contains(&y) {
                if k / 2 > y1 + 1 {
                    break;
                }
                continue;
            }
            let dy = (f64::from(y - goal[1]) / gh).abs();
            if best.is_some_and(|b| dy > b.1) {
                if k > 1 {
                    break;
                }
                continue;
            }
            for x in [self.leftmost(shape, y, gx, x1), self.rightmost(shape, y, 0, gx)].into_iter().flatten() {
                let d = dist([x, y]);
                if best.is_none_or(|b| d < b.1) {
                    best = Some(([x, y], d));
                }
            }
        }
        best
    }

    /// The best place for `fp` here at one of `angles`, as `aim` scores
    /// it: its angle, its corner and its score; `None` when it does not fit.
    fn best(&self, fp: &Footprint, aim: Aim, angles: &[usize]) -> Option<(usize, [i32; 2], f64)> {
        let best = std::sync::Mutex::new(f64::MAX);
        let found: Vec<Option<(usize, [i32; 2], f64)>> = angles
            .par_iter()
            .map(|&a| {
                let s = &fp.shapes[a];
                if s.rows.is_empty() || s.w > self.grid[0] || s.h > self.grid[1] {
                    return None;
                }
                let x1 = self.grid[0] - s.w;
                if aim == Aim::Near {
                    // The spot nearest the middle, scored by the pile.
                    let goal = [(self.grid[0] - s.w) / 2, (self.grid[1] - s.h) / 2];
                    let (at, d) = self.nearest(s, goal)?;
                    return Some((a, at, aim.score(self.pile, self.grid, at, [s.w, s.h]) + d * 1e-4));
                }
                if aim == Aim::Extent {
                    // The bottom-left spot of this angle, scored by the pile
                    // it makes.
                    for y in 0..=self.grid[1] - s.h {
                        if let Some(x) = self.leftmost(s, y, 0, x1) {
                            return Some((a, [x, y], aim.score(self.pile, self.grid, [x, y], [s.w, s.h])));
                        }
                    }
                    return None;
                }
                if let Aim::Low(weight) = aim {
                    // The lowest row with room is this angle's best: no
                    // need to look higher.
                    let lift = weight * f64::from(s.h);
                    for y in 0..=self.grid[1] - s.h {
                        // Nothing lower than the best so far can come of
                        // this angle any more.
                        if f64::from(y) + lift > *best.lock().expect("lock") {
                            return None;
                        }
                        if let Some(x) = self.leftmost(s, y, 0, x1) {
                            let score = f64::from(y) + lift;
                            let mut b = best.lock().expect("lock");
                            if score < *b {
                                *b = score;
                            }
                            // Ties: the leftmost, then the narrowest.
                            let tie = (f64::from(x) + weight * f64::from(s.w)) * 1e-6;
                            return Some((a, [x, y], score + tie));
                        }
                    }
                    return None;
                }
                // Every row's leftmost place (from the middle, pulled
                // there), scored.
                let from = if aim == Aim::Middle { ((self.grid[0] - s.w) / 2).max(0) } else { 0 };
                let mut mine: Option<([i32; 2], f64)> = None;
                for y in 0..=self.grid[1] - s.h {
                    let Some(x) = self.leftmost(s, y, from, x1).or_else(|| if from > 0 { self.leftmost(s, y, 0, x1) } else { None }) else { continue };
                    let score = aim.score(self.pile, self.grid, [x, y], [s.w, s.h]);
                    if mine.is_none_or(|m| score < m.1) {
                        mine = Some(([x, y], score));
                    }
                }
                mine.map(|(at, score)| (a, at, score))
            })
            .collect();
        found.into_iter().flatten().min_by(|p, q| p.2.total_cmp(&q.2).then(p.0.cmp(&q.0)))
    }
}

/// Where a placement aims: what its score (lowest wins) weighs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Aim {
    /// Low on the plate: its bottom plus this share of its height, then
    /// left (bottom-left fill).
    Low(f64),
    /// Left on the plate: its left side plus this share of its width, then
    /// low.
    Left(f64),
    /// Its middle towards the plate's corner.
    Corner,
    /// The smallest box around the pile with it.
    Compact,
    /// The bottom-left spot of each angle; the angle whose pile needs the
    /// smallest copy of the plate (Breadslicer's measure: piles grow in the
    /// plate's shape), then the smallest box.
    Extent,
    /// As [`Aim::Extent`], but each row's spot from the plate's middle, and
    /// close to the middle.
    Middle,
    /// The free spot nearest the plate's middle for each angle; the angle
    /// as [`Aim::Extent`] (Breadslicer's pull to the middle).
    Near,
}

impl Aim {
    /// The score of a place at `at` of a shape `size` cells, by a pile
    /// boxed by `pile`.
    fn score(self, pile: Option<[i32; 4]>, grid: [i32; 2], at: [i32; 2], size: [i32; 2]) -> f64 {
        let (x, y, w, h) = (f64::from(at[0]), f64::from(at[1]), f64::from(size[0]), f64::from(size[1]));
        let b = [at[0], at[1], at[0] + size[0], at[1] + size[1]];
        let u = pile.map_or(b, |p| [p[0].min(b[0]), p[1].min(b[1]), p[2].max(b[2]), p[3].max(b[3])]);
        let (gw, gh) = (f64::from(grid[0]), f64::from(grid[1]));
        // The smallest copy of the plate the pile fits (its scale, 0..1).
        let extent = (f64::from(u[2] - u[0]) / gw).max(f64::from(u[3] - u[1]) / gh);
        let boxed = f64::from(u[2] - u[0]) * f64::from(u[3] - u[1]) / (gw * gh);
        match self {
            Aim::Low(k) => y + k * h + (x + k * w) * 1e-6,
            Aim::Left(k) => x + k * w + (y + k * h) * 1e-6,
            Aim::Corner => x + y + (w + h) / 2.0,
            Aim::Compact => boxed + (x + y) * 1e-9,
            // Ties (inside the pile's box): the lowest top, then the
            // leftmost.
            Aim::Extent | Aim::Near => extent + boxed * 1e-3 + ((y + h) * gw + x) / (gw * gh) * 1e-6,
            Aim::Middle => {
                let d = ((x + w / 2.0 - gw / 2.0) / gw).hypot((y + h / 2.0 - gh / 2.0) / gh);
                extent + boxed * 1e-3 + d * 1e-4
            }
        }
    }
}

/// A packing: per object, its plate, angle and corner.
#[derive(Clone, Debug)]
struct Layout {
    spots: Vec<Option<(usize, usize, [i32; 2])>>,
    plates: usize,
    /// Cells covered on the last plate.
    last: i64,
}

impl Layout {
    fn better_than(&self, other: &Layout) -> bool {
        let placed = |l: &Layout| l.spots.iter().filter(|s| s.is_some()).count();
        (std::cmp::Reverse(placed(self)), self.plates, self.last) < (std::cmp::Reverse(placed(other)), other.plates, other.last)
    }

    /// Each object's place, each plate's pile centred on it (a whole
    /// number of cells, cut back to the longest part of the way that keeps
    /// clear of what stands on every plate, `empty`'s obstacles).
    fn finish(&self, fps: &[Arc<Footprint>], cell: f64, empty: &Plate) -> Vec<Option<Packed>> {
        let grid = empty.grid;
        let mut boxes: Vec<Option<([f64; 2], [f64; 2])>> = vec![None; self.plates];
        let corner = |i: usize, a: usize, at: [i32; 2]| {
            let s = &fps[i].shapes[a];
            let lo = [f64::from(at[0]) * cell, f64::from(at[1]) * cell];
            (lo, [lo[0] + s.size[0], lo[1] + s.size[1]])
        };
        for (i, spot) in self.spots.iter().enumerate() {
            let Some((p, a, at)) = *spot else { continue };
            let (lo, hi) = corner(i, a, at);
            let b = boxes[p].get_or_insert((lo, hi));
            *b = ([b.0[0].min(lo[0]), b.0[1].min(lo[1])], [b.1[0].max(hi[0]), b.1[1].max(hi[1])]);
        }
        let middle = [f64::from(grid[0]) * cell / 2.0, f64::from(grid[1]) * cell / 2.0];
        let shift: Vec<[f64; 2]> = boxes
            .iter()
            .enumerate()
            .map(|(p, b)| {
                let Some((lo, hi)) = *b else { return [0.0; 2] };
                let full = [middle[0] - (lo[0] + hi[0]) / 2.0, middle[1] - (lo[1] + hi[1]) / 2.0];
                // In whole cells, so the pile stays on the plate's cells.
                let cells = |s: f64| [(full[0] * s / cell).trunc() as i32, (full[1] * s / cell).trunc() as i32];
                let clear = |d: [i32; 2]| {
                    self.spots.iter().enumerate().all(|(i, spot)| match *spot {
                        Some((q, a, at)) if q == p => {
                            let s = &fps[i].shapes[a];
                            let at = [at[0] + d[0], at[1] + d[1]];
                            at[0] >= 0 && at[1] >= 0 && at[0] + s.w <= grid[0] && at[1] + s.h <= grid[1] && empty.leftmost(s, at[1], at[0], at[0]) == Some(at[0])
                        }
                        _ => true,
                    })
                };
                let d = if empty.area == 0 || clear(cells(1.0)) {
                    cells(1.0)
                } else {
                    let (mut lo, mut hi) = (0.0, 1.0);
                    for _ in 0..12 {
                        let mid = (lo + hi) / 2.0;
                        if clear(cells(mid)) {
                            lo = mid;
                        } else {
                            hi = mid;
                        }
                    }
                    cells(lo)
                };
                [f64::from(d[0]) * cell, f64::from(d[1]) * cell]
            })
            .collect();
        self.spots
            .iter()
            .enumerate()
            .map(|(i, spot)| {
                let (p, a, at) = (*spot)?;
                let (lo, hi) = corner(i, a, at);
                Some(Packed {
                    plate: p,
                    turn: fps[i].shapes[a].turn,
                    centre: [(lo[0] + hi[0]) / 2.0 + shift[p][0], (lo[1] + hi[1]) / 2.0 + shift[p][1]],
                })
            })
            .collect()
    }
}

/// Takes plates away from the end while every object of the last one can be
/// squeezed onto the others (the ones with most room first), the objects
/// there moving aside, and `at_least` allows fewer.
fn empty_last(fps: &[Arc<Footprint>], layout: &mut Layout, empty: &Plate, at_least: usize, deadline: Instant, cancel: &AtomicBool) {
    while layout.plates > at_least && layout.plates >= 2 && Instant::now() < deadline {
        let last = layout.plates - 1;
        let mut on: Vec<Vec<squeeze::Spot>> = vec![Vec::new(); layout.plates];
        for (i, spot) in layout.spots.iter().enumerate() {
            if let Some((p, a, at)) = *spot {
                on[p].push((i, a, at));
            }
        }
        let mut leaving: Vec<usize> = on[last].iter().map(|s| s.0).collect();
        leaving.sort_by_key(|&i| (std::cmp::Reverse(fps[i].least), i));
        let used = |spots: &[squeeze::Spot]| spots.iter().map(|&(i, a, _)| fps[i].shapes[a].area).sum::<i64>();
        let mut all_went = true;
        for x in leaving {
            let mut order: Vec<usize> = (0..last).collect();
            order.sort_by_key(|&q| (used(&on[q]), q));
            let went = order.into_iter().take(3).find_map(|q| {
                // Each try gets a share of what is left.
                let left = deadline.saturating_duration_since(Instant::now());
                let until = Instant::now() + left.min(Duration::from_millis(900));
                squeeze::squeeze_in(fps, empty, &on[q], x, until, cancel).map(|spots| (q, spots))
            });
            match went {
                Some((q, spots)) => on[q] = spots,
                None => {
                    all_went = false;
                    break;
                }
            }
        }
        if !all_went || cancel.load(Ordering::Relaxed) {
            return;
        }
        for (q, spots) in on.iter().enumerate().take(last) {
            for &(i, a, at) in spots {
                layout.spots[i] = Some((q, a, at));
            }
        }
        layout.plates = last;
        layout.last = used(&on[last - 1]);
    }
}

/// Packs in `variant`'s order, first fit over the plates. `None` when
/// cancelled or when it needs more than `bound` plates (another variant
/// did better).
fn run(fps: &[Arc<Footprint>], variant: &Variant, empty: &Plate, max_plates: usize, bound: usize, cancel: &AtomicBool) -> Option<Layout> {
    let mut plates: Vec<Plate> = Vec::new();
    let mut spots = vec![None; fps.len()];
    let every: Vec<usize> = (0..fps.first().map_or(0, |f| f.shapes.len())).collect();
    let big = BIG * f64::from(empty.grid[0]) * f64::from(empty.grid[1]);
    for &i in &variant.order {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let fp = &fps[i];
        if !fits_empty(fp, empty) {
            continue;
        }
        let pair;
        let angles: &[usize] = match variant.align {
            Some(k) if fp.least as f64 > big && every.len() >= 2 => {
                pair = [k, (k + every.len() / 2) % every.len()];
                &pair
            }
            _ => &every,
        };
        let mut put = None;
        for (p, plate) in plates.iter().enumerate() {
            // Not bigger than what is left of the plate.
            if fp.least > i64::from(plate.grid[0]) * i64::from(plate.grid[1]) - plate.area {
                continue;
            }
            if let Some((a, at, _)) = plate.best(fp, variant.aim, angles) {
                put = Some((p, a, at));
                break;
            }
        }
        if put.is_none() && plates.len() < max_plates {
            if plates.len() + 1 > bound {
                return None;
            }
            let plate = empty.clone();
            if let Some((a, at, _)) = plate.best(fp, variant.aim, angles) {
                plates.push(plate);
                put = Some((plates.len() - 1, a, at));
            }
        }
        if let Some((p, a, at)) = put {
            plates[p].stamp(&fp.shapes[a], at);
            spots[i] = Some((p, a, at));
        }
    }
    let last = plates.last().map_or(0, |p| p.area - empty.area);
    Some(Layout { spots, plates: plates.len(), last })
}

#[cfg(test)]
mod tests_support {
    use super::*;
    use sc_mesh_core::{IndexedTriangle, Vertex};

    /// A flat prism over `outline` (counter-clockwise), `z` high.
    pub(super) fn prism(outline: &[[f64; 2]], z: f32) -> IndexedMesh {
        let n = outline.len();
        let mut v = Vec::new();
        for &[x, y] in outline {
            v.push(Vertex::new([x as f32, y as f32, 0.0]));
        }
        for &[x, y] in outline {
            v.push(Vertex::new([x as f32, y as f32, z]));
        }
        let mut f = Vec::new();
        for k in 1..n - 1 {
            f.push(IndexedTriangle::from_raw_indices([0, (k + 1) as u32, k as u32]));
            f.push(IndexedTriangle::from_raw_indices([n as u32, (n + k) as u32, (n + k + 1) as u32]));
        }
        for k in 0..n {
            let (a, b) = (k as u32, ((k + 1) % n) as u32);
            f.push(IndexedTriangle::from_raw_indices([a, b, n as u32 + b]));
            f.push(IndexedTriangle::from_raw_indices([a, n as u32 + b, n as u32 + a]));
        }
        IndexedMesh::new(None, v, f)
    }

    /// An L: a long bar and a short one, its corner hollow (what a convex
    /// hull fills).
    pub(super) fn ell(long: f64, short: f64, t: f64) -> Vec<[f64; 2]> {
        vec![[0.0, 0.0], [long, 0.0], [long, t], [t, t], [t, short], [0.0, short]]
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::{ell, prism};
    use super::*;

    fn rect(w: f64, h: f64) -> Vec<[f64; 2]> {
        vec![[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]]
    }

    /// Each placed object's outline where it went (plate-local), turned.
    fn placed_outline(outline: &[[f64; 2]], p: &Packed) -> Vec<[f64; 2]> {
        let (s, c) = p.turn.sin_cos();
        let q: Vec<[f64; 2]> = outline.iter().map(|v| [c * v[0] - s * v[1], s * v[0] + c * v[1]]).collect();
        let lo = q.iter().fold([f64::MAX; 2], |m, v| [m[0].min(v[0]), m[1].min(v[1])]);
        let hi = q.iter().fold([f64::MIN; 2], |m, v| [m[0].max(v[0]), m[1].max(v[1])]);
        let mid = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
        q.iter().map(|v| [v[0] - mid[0] + p.centre[0], v[1] - mid[1] + p.centre[1]]).collect()
    }

    /// The distance between two polygons (0 when they overlap).
    fn distance(a: &[[f64; 2]], b: &[[f64; 2]]) -> f64 {
        let pa: nudl_geom::Path = a.iter().map(|p| nudl_geom::Point::new(nudl_geom::scaled(p[0]), nudl_geom::scaled(p[1]))).collect();
        let pb: nudl_geom::Path = b.iter().map(|p| nudl_geom::Point::new(nudl_geom::scaled(p[0]), nudl_geom::scaled(p[1]))).collect();
        let hit = nudl_geom::intersection(&vec![pa], &vec![pb]);
        if hit.iter().map(|p| nudl_geom::area(p).abs()).sum::<f64>() > 0.0 {
            return 0.0;
        }
        let seg = |p: [f64; 2], a: [f64; 2], b: [f64; 2]| {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy).max(1e-18)).clamp(0.0, 1.0);
            (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
        };
        let mut d = f64::MAX;
        for (x, y) in [(a, b), (b, a)] {
            for &p in x {
                for k in 0..y.len() {
                    d = d.min(seg(p, y[k], y[(k + 1) % y.len()]));
                }
            }
        }
        d
    }

    fn check(outlines: &[Vec<[f64; 2]>], out: &PackOutcome, settings: &PackSettings) {
        let shapes: Vec<Option<(usize, Vec<[f64; 2]>)>> =
            outlines.iter().zip(&out.placed).map(|(o, p)| p.map(|p| (p.plate, placed_outline(o, &p)))).collect();
        for (i, s) in shapes.iter().enumerate() {
            let Some((p, a)) = s else { continue };
            for v in a {
                assert!(v[0] >= -1e-6 && v[1] >= -1e-6 && v[0] <= settings.plate[0] + 1e-6 && v[1] <= settings.plate[1] + 1e-6, "{i} off its plate: {v:?}");
            }
            for (j, t) in shapes.iter().enumerate().skip(i + 1) {
                let Some((q, b)) = t else { continue };
                if p == q {
                    let d = distance(a, b);
                    assert!(d >= settings.gap - 1e-3, "{i} and {j} on plate {p}: {d:.3} mm apart");
                }
            }
        }
    }

    #[test]
    fn rectangles_fill_a_plate_and_keep_the_gap() {
        let outlines: Vec<Vec<[f64; 2]>> = (0..12).map(|k| rect(60.0 + f64::from(k % 3) * 5.0, 30.0)).collect();
        let meshes: Vec<IndexedMesh> = outlines.iter().map(|o| prism(o, 5.0)).collect();
        let refs: Vec<&IndexedMesh> = meshes.iter().collect();
        let settings = PackSettings { turns: 4, ..PackSettings::default() };
        let out = pack(&refs, &settings, &AtomicBool::new(false), &AtomicUsize::new(0)).expect("not cancelled");
        assert!(out.placed.iter().all(Option::is_some));
        assert_eq!(out.plates, 1, "{out:?}");
        check(&outlines, &out, &settings);
    }

    /// L-shaped parts nest corner in corner, which their hulls cannot: more
    /// go on a plate than the hulls' arrange puts there.
    #[test]
    fn hollow_shapes_nest_into_each_other() {
        let outline = ell(120.0, 120.0, 20.0);
        let outlines = vec![outline; 7];
        let meshes: Vec<IndexedMesh> = outlines.iter().map(|o| prism(o, 3.0)).collect();
        let refs: Vec<&IndexedMesh> = meshes.iter().collect();
        let settings = PackSettings::default();
        let out = pack(&refs, &settings, &AtomicBool::new(false), &AtomicUsize::new(0)).expect("not cancelled");
        check(&outlines, &out, &settings);
        assert!(out.placed.iter().all(Option::is_some));
        // Their hulls (triangles of 120 mm legs, about 7200 mm² grown) take
        // two plates with Bambu's arrange; the Ls nest onto one.
        assert_eq!(out.plates, 1);
        let hulls: Vec<crate::PlateItem> =
            outlines.iter().map(|o| crate::PlateItem { footprint: crate::hull::hull_2d(o.clone()), fixed: None }).collect();
        let row = |i: usize| crate::ArrangeParams { bed_min: [i as f64 * 300.0, 0.0], bed_max: [i as f64 * 300.0 + 256.0, 256.0], spacing: 2.0, edge: 0.0 };
        let plan = crate::PlatePlan { order: vec![0], new_from: 1, max_plates: 8 };
        let bambu = crate::arrange_plates(&hulls, row, &plan, true)
            .iter()
            .filter_map(|p| if let crate::OnPlate::Moved { plate, .. } = p { Some(plate + 1) } else { None })
            .max()
            .unwrap_or(0);
        assert!(out.plates < bambu, "packed on {} plate(s), the hulls on {bambu}", out.plates);
    }

    /// Eight Ls: the greedy packing leaves the last two on a plate of
    /// their own; squeezed in, the others moving aside, they all go on one,
    /// still the gap apart.
    #[test]
    fn the_last_plate_is_squeezed_onto_the_others() {
        let outlines = vec![ell(120.0, 120.0, 20.0); 8];
        let meshes: Vec<IndexedMesh> = outlines.iter().map(|o| prism(o, 3.0)).collect();
        let refs: Vec<&IndexedMesh> = meshes.iter().collect();
        let greedy = PackSettings { squeeze_for: Duration::ZERO, ..PackSettings::default() };
        let out = pack(&refs, &greedy, &AtomicBool::new(false), &AtomicUsize::new(0)).expect("not cancelled");
        assert_eq!(out.plates, 2, "the greedy packing alone");
        // A slow machine (or a debug build) gets the time it needs: the
        // squeeze ends as soon as the plate comes clear.
        let settings = PackSettings { squeeze_for: Duration::from_secs(30), ..PackSettings::default() };
        let out = pack(&refs, &settings, &AtomicBool::new(false), &AtomicUsize::new(0)).expect("not cancelled");
        assert_eq!(out.plates, 1);
        assert!(out.placed.iter().all(Option::is_some));
        check(&outlines, &out, &settings);
    }

    #[test]
    fn what_does_not_fit_spills_onto_more_plates_and_too_big_stays() {
        let mut outlines: Vec<Vec<[f64; 2]>> = (0..9).map(|_| rect(120.0, 120.0)).collect();
        outlines.push(rect(300.0, 300.0));
        let meshes: Vec<IndexedMesh> = outlines.iter().map(|o| prism(o, 2.0)).collect();
        let refs: Vec<&IndexedMesh> = meshes.iter().collect();
        let settings = PackSettings { turns: 8, ..PackSettings::default() };
        let out = pack(&refs, &settings, &AtomicBool::new(false), &AtomicUsize::new(0)).expect("not cancelled");
        check(&outlines, &out, &settings);
        // Four squares of 120 a plate (with a 2 mm gap): three plates.
        assert_eq!(out.plates, 3);
        assert!(out.at_least <= out.plates);
        assert!(out.placed[9].is_none(), "bigger than a plate");
        assert!(out.placed[..9].iter().all(Option::is_some));
    }

    #[test]
    fn obstacles_are_kept_clear_and_no_turns_keep_the_angle() {
        let outlines: Vec<Vec<[f64; 2]>> = (0..6).map(|_| rect(80.0, 20.0)).collect();
        let meshes: Vec<IndexedMesh> = outlines.iter().map(|o| prism(o, 2.0)).collect();
        let refs: Vec<&IndexedMesh> = meshes.iter().collect();
        let tower = vec![[100.0, 100.0], [150.0, 100.0], [150.0, 150.0], [100.0, 150.0]];
        let settings = PackSettings { turns: 1, obstacles: vec![tower.clone()], ..PackSettings::default() };
        let out = pack(&refs, &settings, &AtomicBool::new(false), &AtomicUsize::new(0)).expect("not cancelled");
        check(&outlines, &out, &settings);
        for (o, p) in outlines.iter().zip(&out.placed) {
            let p = p.expect("placed");
            assert_eq!(p.turn, 0.0);
            assert!(distance(&placed_outline(o, &p), &tower) >= settings.gap - 1e-3);
        }
    }

    #[test]
    fn grown_rows_reach_a_disc() {
        let rows = vec![vec![(5, 6)]];
        let g = grown_rows(&rows, 2.5, 2);
        assert_eq!(g.len(), 5);
        assert_eq!(g[2], vec![(3, 8)]);
        assert_eq!(g[0], vec![(4, 7)]);
        assert_eq!(merge(vec![(0, 2), (2, 4), (6, 7), (5, 6)]), vec![(0, 4), (5, 7)]);
        let mut row = vec![0u64; 2];
        set_bits(&mut row, 60, 70);
        assert_eq!(intervals(&row, 128), vec![(60, 71)]);
    }
}


