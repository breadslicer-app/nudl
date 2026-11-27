//! Arrange, ported from Bambu Studio's `libslic3r/Arrange.cpp` (v02.07.01.62)
//! and the no-fit-polygon placer it drives (`libnest2d`'s `_NofitPolyPlacer`
//! with first-fit selection), for one rectangular bed.
//!
//! Every object is its footprint's convex hull, grown by half the gap. Items
//! go biggest first. For each, the places its reference point may take are
//! the bed's inner-fit rectangle minus the no-fit polygons of what is
//! already placed (the Minkowski sum of each placed hull and the item's hull
//! turned half a turn); the placer walks the boundary of that region from a
//! stride of its corners with a 1-D local search and keeps the position
//! Bambu's objective scores lowest (`AutoArranger::objfunc`: distance to the
//! pile's corner, pile density and alignment with same-sized neighbours for
//! big items, closeness to the big items for small ones). At the end the
//! pile is centred on the bed (`Alignment::CENTER`).
//!
//! Not ported: rotations (off by default in Bambu), sequential printing,
//! filament compatibility between plates, extra plates (an object that does
//! not fit is reported, not moved to a new plate).

use nudl_geom::{Path, Paths, Point, difference_ex, scaled, unscaled};
use rayon::prelude::*;

/// One object to arrange.
#[derive(Clone, Debug)]
pub struct ArrangeItem {
    /// Convex hull of the footprint on the bed, mm.
    pub footprint: Vec<[f64; 2]>,
    /// Stays where it is; the others keep clear of it.
    pub fixed: bool,
}

/// The bed and the gap.
#[derive(Clone, Copy, Debug)]
pub struct ArrangeParams {
    pub bed_min: [f64; 2],
    pub bed_max: [f64; 2],
    /// Gap between objects, mm (Bambu inflates each object by half of it).
    pub spacing: f64,
    /// Margin kept from the bed's edge, mm.
    pub edge: f64,
}

/// Where an item ended up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placed {
    /// Moved by this offset, mm.
    Moved([f64; 2]),
    /// A fixed item: left as it is.
    Fixed,
    /// No room on the bed.
    NoRoom,
}

/// Bambu's `BIG_ITEM_TRESHOLD`: an item over 2% of the bed counts as big.
const BIG_ITEM: f64 = 0.02;
/// libnest2d's placer accuracy as Bambu configures it.
const ACCURACY: f64 = 0.65;

#[derive(Clone, Copy, Debug)]
struct Bb {
    min: [f64; 2],
    max: [f64; 2],
}

impl Bb {
    fn of(pts: &[[f64; 2]]) -> Self {
        let mut b = Bb {
            min: [f64::MAX; 2],
            max: [f64::MIN; 2],
        };
        for p in pts {
            b.min = [b.min[0].min(p[0]), b.min[1].min(p[1])];
            b.max = [b.max[0].max(p[0]), b.max[1].max(p[1])];
        }
        b
    }
    fn union(self, o: Bb) -> Bb {
        Bb {
            min: [self.min[0].min(o.min[0]), self.min[1].min(o.min[1])],
            max: [self.max[0].max(o.max[0]), self.max[1].max(o.max[1])],
        }
    }
    fn shift(self, d: [f64; 2]) -> Bb {
        Bb {
            min: [self.min[0] + d[0], self.min[1] + d[1]],
            max: [self.max[0] + d[0], self.max[1] + d[1]],
        }
    }
    fn center(self) -> [f64; 2] {
        [(self.min[0] + self.max[0]) / 2.0, (self.min[1] + self.max[1]) / 2.0]
    }
    fn width(self) -> f64 {
        self.max[0] - self.min[0]
    }
    fn height(self) -> f64 {
        self.max[1] - self.min[1]
    }
    fn area(self) -> f64 {
        self.width() * self.height()
    }
    fn intersects(self, o: Bb) -> bool {
        self.min[0] <= o.max[0] && o.min[0] <= self.max[0] && self.min[1] <= o.max[1] && o.min[1] <= self.max[1]
    }
}

fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn polygon_area(p: &[[f64; 2]]) -> f64 {
    let n = p.len();
    let mut s = 0.0;
    for i in 0..n {
        let (a, b) = (p[i], p[(i + 1) % n]);
        s += a[0] * b[1] - b[0] * a[1];
    }
    (s / 2.0).abs()
}

/// `hull` grown by `r` with round corners, as a convex hull.
fn inflate(hull: &[[f64; 2]], r: f64) -> Vec<[f64; 2]> {
    if r <= 0.0 || hull.is_empty() {
        return hull.to_vec();
    }
    let mut pts = Vec::with_capacity(hull.len() * 12);
    let steps = 16;
    for p in hull {
        for k in 0..steps {
            let a = std::f64::consts::TAU * f64::from(k) / f64::from(steps);
            // Outside the true offset by at most r·(1/cos(π/16) − 1) < 2%.
            let rr = r / (std::f64::consts::PI / f64::from(steps)).cos();
            pts.push([p[0] + rr * a.cos(), p[1] + rr * a.sin()]);
        }
    }
    crate::hull::hull_2d(pts)
}

/// The Minkowski sum `a ⊕ (−b)`: the positions of `b`'s reference point
/// (its origin) at which `b` overlaps `a`. Both convex, counter-clockwise.
///
/// The sum's corners are found by merging the two polygons' edges by angle
/// (libnest2d's `nfpConvexOnly`), O(n + m) instead of the hull of all n·m
/// differences; the hull is still taken, of those corners and their
/// neighbours in the merge, so the polygon is the one the full hull gives
/// (the same points, the same first corner).
fn nfp(a: &[[f64; 2]], b: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let (n, m) = (a.len(), b.len());
    if n < 3 || m < 3 {
        return nfp_all(a, b);
    }
    // −b, as the sum's second polygon; both start at their lowest corner.
    let c: Vec<[f64; 2]> = b.iter().map(|q| [-q[0], -q[1]]).collect();
    let lowest = |p: &[[f64; 2]]| {
        (0..p.len())
            .min_by(|&i, &j| p[i][1].total_cmp(&p[j][1]).then(p[i][0].total_cmp(&p[j][0])))
            .unwrap_or(0)
    };
    let (ia, ic) = (lowest(a), lowest(&c));
    let edge = |p: &[[f64; 2]], k: usize| {
        let (u, v) = (p[k % p.len()], p[(k + 1) % p.len()]);
        [v[0] - u[0], v[1] - u[1]]
    };
    const W: usize = 2;
    let mut pts = Vec::with_capacity((n + m) * (4 * W + 2));
    let mut push = |i: usize, j: usize| {
        let (p, q) = (a[i % n], b[j % m]);
        pts.push([p[0] - q[0], p[1] - q[1]]);
    };
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        let (ai, cj) = (ia + i, ic + j);
        // The corner and its neighbours along both polygons (`+ n`, `+ m`
        // keep the indices positive).
        for d in 0..=2 * W {
            push(ai + n + d - W, cj);
            push(ai, cj + m + d - W);
        }
        let (ea, ec) = (edge(a, ai), edge(&c, cj));
        let cross = ea[0] * ec[1] - ea[1] * ec[0];
        if j >= m || (i < n && cross > 0.0) {
            i += 1;
        } else if i >= n || cross < 0.0 {
            j += 1;
        } else {
            i += 1;
            j += 1;
        }
    }
    crate::hull::hull_2d(pts)
}

/// [`nfp`] as the hull of every difference.
fn nfp_all(a: &[[f64; 2]], b: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut pts = Vec::with_capacity(a.len() * b.len());
    for p in a {
        for q in b {
            pts.push([p[0] - q[0], p[1] - q[1]]);
        }
    }
    crate::hull::hull_2d(pts)
}

fn to_path(poly: &[[f64; 2]]) -> Path {
    poly.iter().map(|p| Point::new(scaled(p[0]), scaled(p[1]))).collect()
}

fn from_path(path: &Path) -> Vec<[f64; 2]> {
    path.iter().map(|p| [unscaled(p.x), unscaled(p.y)]).collect()
}

struct PlacedItem {
    bb: Bb,
    area: f64,
    shape: Vec<[f64; 2]>,
}

/// The state the objective reads (Bambu's `before_packing`).
struct Pile<'a> {
    placed: &'a [PlacedItem],
    pile: Option<Bb>,
    bigs: Option<Bb>,
    bin: Bb,
    bin_area: f64,
    norm: f64,
    origin: [f64; 2],
    remaining: usize,
    count: usize,
}

impl Pile<'_> {
    fn is_big(&self, area: f64) -> bool {
        area / self.bin_area > BIG_ITEM
    }

    /// Bambu's `AutoArranger<Box>::get_objfn` for an item of inflated area
    /// `area` whose inflated bounding box would be `ibb`.
    fn score(&self, area: f64, ibb: Bb) -> f64 {
        let n = |v: f64| v / self.norm;
        let fullbb = self.pile.map_or(ibb, |p| p.union(ibb));
        let no_bigs = !self.placed.iter().any(|p| self.is_big(p.area));
        let big = self.is_big(area) || no_bigs;
        let mut score = if big && self.remaining > 0 {
            // BIG_ITEM, starting point TOP_RIGHT.
            let d = n(dist(ibb.max, self.origin));
            let index_big = self.is_big(area);
            let mut alignment = 1.0;
            let mut any = false;
            for p in self.placed {
                if index_big && !self.is_big(p.area) {
                    continue;
                }
                if !p.bb.intersects(ibb) {
                    continue;
                }
                any = true;
                if (1.0 - p.area / area).abs() < 1e-6 {
                    let bb = p.bb.union(ibb);
                    let a = 1.0 - (area + p.area) / bb.area();
                    if a < alignment {
                        alignment = a;
                    }
                }
            }
            let density = (n(fullbb.width()) * n(fullbb.height())).sqrt();
            let r = self.remaining as f64 / self.count.max(1) as f64;
            let weight = (0.6 * area / ibb.area()).max(0.3);
            if any {
                (1.0 - 0.2 - weight) * d + (1.0 - r) * 0.2 * density + weight * alignment
            } else {
                0.5 * d + 0.5 * density
            }
        } else if big {
            // LAST_BIG_ITEM.
            match self.pile {
                Some(p) => 0.5 * n(dist(ibb.center(), p.center())),
                None => 0.5 * n(dist(ibb.center(), self.origin)),
            }
        } else {
            // SMALL_ITEM.
            let bigbb = self.bigs.unwrap_or(fullbb);
            0.8 * n(dist(ibb.center(), bigbb.center())) + 0.2 * n(dist(ibb.center(), self.origin))
        };
        // Placer::overfit: the pile may not grow past the bed.
        let miss = (fullbb.width() - self.bin.width()).max(0.0) + (fullbb.height() - self.bin.height()).max(0.0);
        score += (miss * 1000.0).powi(2);
        score
    }
}

/// libnest2d's `EdgeCache::stride`: how many corners apart the starting
/// points of the local search are.
fn stride(n: usize) -> usize {
    let nf = n as f64;
    ((nf / nf.powf(ACCURACY.powf(1.0 / 3.0))).round() as usize).max(1)
}

/// A closed ring parameterised by arc length.
struct Ring {
    pts: Vec<[f64; 2]>,
    cum: Vec<f64>,
    total: f64,
}

impl Ring {
    fn new(pts: Vec<[f64; 2]>) -> Self {
        let mut cum = Vec::with_capacity(pts.len() + 1);
        let mut total = 0.0;
        cum.push(0.0);
        for i in 0..pts.len() {
            total += dist(pts[i], pts[(i + 1) % pts.len()]);
            cum.push(total);
        }
        Self { pts, cum, total }
    }

    fn at(&self, t: f64) -> [f64; 2] {
        if self.total <= 0.0 {
            return self.pts[0];
        }
        let s = t.clamp(0.0, 1.0) * self.total;
        let i = match self.cum.binary_search_by(|c| c.total_cmp(&s)) {
            Ok(i) => i.min(self.pts.len() - 1),
            Err(i) => i.saturating_sub(1).min(self.pts.len() - 1),
        };
        let a = self.pts[i];
        let b = self.pts[(i + 1) % self.pts.len()];
        let len = self.cum[i + 1] - self.cum[i];
        let f = if len > 0.0 { (s - self.cum[i]) / len } else { 0.0 };
        [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]
    }
}

/// Arranges `items` on the bed. Fixed items stay; the others get the offset
/// that moves them to their place.
#[must_use]
pub fn arrange(items: &[ArrangeItem], params: &ArrangeParams) -> Vec<Placed> {
    arrange_with(items, params, true)
}

/// [`arrange`], with or without the final centring of the pile on the bed
/// (Bambu's `do_final_align`; its fill bed turns it off).
#[must_use]
pub fn arrange_with(items: &[ArrangeItem], params: &ArrangeParams, final_align: bool) -> Vec<Placed> {
    let r = (params.spacing / 2.0).max(0.0);
    let bin = Bb {
        min: [params.bed_min[0] + params.edge, params.bed_min[1] + params.edge],
        max: [params.bed_max[0] - params.edge, params.bed_max[1] - params.edge],
    };
    let bin_area = bin.area().max(1.0);
    let norm = (2.0 * bin_area).sqrt();
    let mut out = vec![Placed::NoRoom; items.len()];

    let mut placed: Vec<PlacedItem> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        if it.fixed && !it.footprint.is_empty() {
            let shape = inflate(&it.footprint, r);
            placed.push(PlacedItem {
                bb: Bb::of(&shape),
                area: polygon_area(&shape),
                shape,
            });
            out[i] = Placed::Fixed;
        }
    }
    let any_fixed = !placed.is_empty();
    let fixed_count = placed.len();

    // First fit: biggest first.
    let mut order: Vec<usize> = (0..items.len())
        .filter(|&i| !items[i].fixed && items[i].footprint.len() >= 3)
        .collect();
    let inflated: Vec<Vec<[f64; 2]>> = items.iter().map(|it| inflate(&it.footprint, r)).collect();
    order.sort_by(|&a, &b| polygon_area(&inflated[b]).total_cmp(&polygon_area(&inflated[a])));
    let count = order.len();

    let mut moved: Vec<(usize, [f64; 2])> = Vec::new();
    for (k, &i) in order.iter().enumerate() {
        let hull = &items[i].footprint;
        let r0 = Bb::of(hull).center();
        let rel: Vec<[f64; 2]> = hull.iter().map(|p| [p[0] - r0[0], p[1] - r0[1]]).collect();
        let rel_inf: Vec<[f64; 2]> = inflated[i].iter().map(|p| [p[0] - r0[0], p[1] - r0[1]]).collect();
        let area = polygon_area(&rel_inf);
        let rb = Bb::of(&rel);
        let rbi = Bb::of(&rel_inf);
        // Inner fit: where the reference may go with the item on the bed.
        let ifr = Bb {
            min: [bin.min[0] - rb.min[0], bin.min[1] - rb.min[1]],
            max: [bin.max[0] - rb.max[0], bin.max[1] - rb.max[1]],
        };
        if ifr.min[0] > ifr.max[0] + 1e-9 || ifr.min[1] > ifr.max[1] + 1e-9 {
            continue;
        }
        let rect = vec![
            [ifr.min[0], ifr.min[1]],
            [ifr.max[0], ifr.min[1]],
            [ifr.max[0], ifr.max[1]],
            [ifr.min[0], ifr.max[1]],
        ];
        let nfps: Paths = placed.iter().map(|p| to_path(&nfp(&p.shape, &rel_inf))).collect();
        let feasible = if ifr.width() < 1e-6 || ifr.height() < 1e-6 {
            // A degenerate fit region: one line or point; test it directly.
            Vec::new()
        } else {
            difference_ex(&vec![to_path(&rect)], &nfps)
        };
        let mut rings: Vec<Ring> = Vec::new();
        for ex in &feasible {
            rings.push(Ring::new(from_path(&ex.contour)));
            for h in &ex.holes {
                rings.push(Ring::new(from_path(h)));
            }
        }
        if feasible.is_empty() && nfps.is_empty() {
            rings.push(Ring::new(rect.clone()));
        }
        if rings.is_empty() {
            continue;
        }

        let bigs = placed
            .iter()
            .filter(|p| p.area / bin_area > BIG_ITEM)
            .map(|p| p.bb)
            .reduce(Bb::union);
        let pile_bb = placed.iter().map(|p| p.bb).reduce(Bb::union);
        let pile = Pile {
            placed: &placed,
            pile: pile_bb,
            bigs,
            bin,
            bin_area,
            norm,
            origin: bin.max,
            remaining: count - k - 1,
            count,
        };
        let eval = |pos: [f64; 2]| pile.score(area, rbi.shift(pos));

        let mut best: Option<([f64; 2], f64)> = None;
        let mut consider = |pos: [f64; 2], s: f64| {
            if best.is_none_or(|b| s < b.1) {
                best = Some((pos, s));
            }
        };
        for ring in &rings {
            let n = ring.pts.len();
            if n == 0 {
                continue;
            }
            // The corners, then a local search from every stride-th corner;
            // each is computed on its own (in parallel) and they are taken
            // in this order, so the result does not depend on the threads.
            let corners: Vec<f64> = ring.pts.par_iter().with_min_len(64).map(|&p| eval(p)).collect();
            for (&p, &f) in ring.pts.iter().zip(&corners) {
                consider(p, f);
            }
            let starts: Vec<usize> = (0..n).step_by(stride(n)).collect();
            let found: Vec<([f64; 2], f64)> = starts
                .par_iter()
                .map(|&j| {
                    let mut t = ring.cum[j] / ring.total.max(1e-12);
                    let mut f = eval(ring.at(t));
                    let mut step = 1.0 / n as f64;
                    let mut iters = 0;
                    while step > 1e-5 && iters < 650 {
                        iters += 1;
                        let (tl, tr) = ((t - step).max(0.0), (t + step).min(1.0));
                        let (fl, fr) = (eval(ring.at(tl)), eval(ring.at(tr)));
                        if fl < f && fl <= fr {
                            (t, f) = (tl, fl);
                        } else if fr < f {
                            (t, f) = (tr, fr);
                        } else {
                            step /= 2.0;
                        }
                    }
                    (ring.at(t), f)
                })
                .collect();
            for (p, f) in found {
                consider(p, f);
            }
        }
        let Some((pos, _)) = best else { continue };
        let shape: Vec<[f64; 2]> = rel_inf.iter().map(|p| [p[0] + pos[0], p[1] + pos[1]]).collect();
        placed.push(PlacedItem {
            bb: Bb::of(&shape),
            area,
            shape,
        });
        let d = [pos[0] - r0[0], pos[1] - r0[1]];
        moved.push((i, d));
    }

    // Final align: the pile's middle on the bed's middle (libnest2d's
    // `finalAlign` with `Alignment::CENTER`). With fixed items in the way,
    // the shift is cut back to the longest part of it that stays clear.
    if !final_align {
        for (i, d) in moved {
            out[i] = Placed::Moved(d);
        }
        return out;
    }
    if !moved.is_empty() {
        let movable = &placed[fixed_count..];
        let bb = movable.iter().map(|p| p.bb).reduce(Bb::union).unwrap_or(bin);
        let target = bin.center();
        let full = [target[0] - bb.center()[0], target[1] - bb.center()[1]];
        let clear = |s: f64| -> bool {
            let d = [full[0] * s, full[1] * s];
            let moved_bb = bb.shift(d);
            if moved_bb.min[0] < bin.min[0] - r - 1e-6
                || moved_bb.min[1] < bin.min[1] - r - 1e-6
                || moved_bb.max[0] > bin.max[0] + r + 1e-6
                || moved_bb.max[1] > bin.max[1] + r + 1e-6
            {
                return false;
            }
            if !any_fixed {
                return true;
            }
            for m in movable {
                let shape: Path = to_path(&m.shape.iter().map(|p| [p[0] + d[0], p[1] + d[1]]).collect::<Vec<_>>());
                for f in &placed[..fixed_count] {
                    if !m.bb.shift(d).intersects(f.bb) {
                        continue;
                    }
                    let hit = nudl_geom::intersection(&vec![shape.clone()], &vec![to_path(&f.shape)]);
                    if hit.iter().map(|p| nudl_geom::area(p).abs()).sum::<f64>() > 1e6 {
                        return false;
                    }
                }
            }
            true
        };
        let s = if clear(1.0) {
            1.0
        } else {
            let (mut lo, mut hi) = (0.0, 1.0);
            for _ in 0..20 {
                let mid = (lo + hi) / 2.0;
                if clear(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lo
        };
        for (i, d) in moved {
            out[i] = Placed::Moved([d[0] + full[0] * s, d[1] + full[1] * s]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(c: [f64; 2], half: f64) -> Vec<[f64; 2]> {
        vec![
            [c[0] - half, c[1] - half],
            [c[0] + half, c[1] - half],
            [c[0] + half, c[1] + half],
            [c[0] - half, c[1] + half],
        ]
    }

    fn a1() -> ArrangeParams {
        ArrangeParams {
            bed_min: [0.0, 0.0],
            bed_max: [256.0, 256.0],
            spacing: 6.0,
            edge: 0.0,
        }
    }

    fn placed(items: &[ArrangeItem], res: &[Placed]) -> Vec<Vec<[f64; 2]>> {
        items
            .iter()
            .zip(res)
            .map(|(it, p)| match p {
                Placed::Moved(d) => it.footprint.iter().map(|q| [q[0] + d[0], q[1] + d[1]]).collect(),
                _ => it.footprint.clone(),
            })
            .collect()
    }

    fn gap(a: &[[f64; 2]], b: &[[f64; 2]]) -> f64 {
        let (ba, bb) = (Bb::of(a), Bb::of(b));
        let dx = (bb.min[0] - ba.max[0]).max(ba.min[0] - bb.max[0]);
        let dy = (bb.min[1] - ba.max[1]).max(ba.min[1] - bb.max[1]);
        dx.max(dy)
    }

    #[test]
    fn many_cubes_fit_apart_and_centred() {
        let items: Vec<ArrangeItem> = (0..12)
            .map(|_| ArrangeItem {
                footprint: square([128.0, 128.0], 20.0),
                fixed: false,
            })
            .collect();
        let res = arrange(&items, &a1());
        assert!(res.iter().all(|p| matches!(p, Placed::Moved(_))), "{res:?}");
        let shapes = placed(&items, &res);
        for (i, a) in shapes.iter().enumerate() {
            let b = Bb::of(a);
            assert!(b.min[0] >= -1e-6 && b.min[1] >= -1e-6 && b.max[0] <= 256.0 + 1e-6 && b.max[1] <= 256.0 + 1e-6);
            for c in &shapes[i + 1..] {
                assert!(gap(a, c) >= 6.0 - 0.05, "gap {}", gap(a, c));
            }
        }
        let all = shapes.iter().map(|s| Bb::of(s)).reduce(Bb::union).unwrap();
        let c = all.center();
        assert!((c[0] - 128.0).abs() < 1.0 && (c[1] - 128.0).abs() < 1.0, "{c:?}");
    }

    #[test]
    fn too_many_are_reported() {
        let items: Vec<ArrangeItem> = (0..30)
            .map(|_| ArrangeItem {
                footprint: square([128.0, 128.0], 30.0),
                fixed: false,
            })
            .collect();
        let res = arrange(&items, &a1());
        let fit = res.iter().filter(|p| matches!(p, Placed::Moved(_))).count();
        assert!((9..30).contains(&fit), "{fit}");
        assert!(res.contains(&Placed::NoRoom));
    }

    #[test]
    fn keeps_clear_of_fixed() {
        let mut items = vec![ArrangeItem {
            footprint: square([128.0, 128.0], 40.0),
            fixed: true,
        }];
        items.extend((0..3).map(|_| ArrangeItem {
            footprint: square([128.0, 128.0], 15.0),
            fixed: false,
        }));
        let res = arrange(&items, &a1());
        assert_eq!(res[0], Placed::Fixed);
        let shapes = placed(&items, &res);
        for s in &shapes[1..] {
            assert!(gap(&shapes[0], s) >= 6.0 - 0.05, "{}", gap(&shapes[0], s));
        }
    }

    #[test]
    fn nfp_by_edges_is_the_full_hull() {
        // Convex polygons of many corners, as a model's footprint grown by
        // the gap, at every relative size and offset.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        fn poly(rnd: &mut impl FnMut() -> f64, count: usize, r: f64) -> Vec<[f64; 2]> {
            let c = [rnd() * 200.0, rnd() * 200.0];
            let pts: Vec<[f64; 2]> = (0..count)
                .map(|_| {
                    let a = rnd() * std::f64::consts::TAU;
                    let rr = r * (0.6 + 0.4 * rnd());
                    [c[0] + rr * a.cos(), c[1] + rr * a.sin()]
                })
                .collect();
            let grow = 3.0 * rnd();
            inflate(&crate::hull::hull_2d(pts), grow)
        }
        for case in 0..200 {
            let (ra, rb) = (5.0 + 60.0 * rnd(), 5.0 + 60.0 * rnd());
            let a = poly(&mut rnd, 3 + case % 40, ra);
            let b = poly(&mut rnd, 3 + (case * 7) % 50, rb);
            assert_eq!(nfp(&a, &b), nfp_all(&a, &b), "case {case}");
            let sq = square([rnd() * 100.0, rnd() * 100.0], 10.0);
            assert_eq!(nfp(&a, &sq), nfp_all(&a, &sq), "square {case}");
        }
    }

    #[test]
    fn stride_matches_libnest2d() {
        assert_eq!(stride(1), 1);
        assert_eq!(stride(40), 2);
    }
}
