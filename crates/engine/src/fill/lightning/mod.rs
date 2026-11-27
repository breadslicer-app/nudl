//! Lightning infill: a line-by-line port of Bambu Studio's
//! `Fill/Lightning/` (Generator, Layer, TreeNode, DistanceField; Cura's
//! algorithm) and `FillLightning::Filler`.
//!
//! The generator runs once per object, from the top layer down: each
//! layer's overhang (sparse infill not covered by the sparse infill above,
//! less what the walls hold) is sampled, every sample gets a branch to the
//! nearest wall or tree, and the trees are copied to the layer below,
//! pruned, straightened and realigned to its outline. Each layer prints its
//! trees clipped to its sparse infill.
//!
//! Kept from Bambu on purpose, as they shape the trees:
//! - it works in the object's coordinates (bounding box centre at 0, 0):
//!   the sample order hashes the coordinates, and the next quirk reads them;
//! - `lineSegmentPolygonsIntersection` passes the segments' end points as
//!   directions and keeps an intersection by the previous one's distance,
//!   so it seldom answers (see [`tree_node`]);
//! - the samples' sort comparator is not a strict weak order: sorted as
//!   MSVC's `std::stable_sort` merges ([`msvc_stable_sort`]);
//! - the distance field's rectangle test is against ±1 unit (only the
//!   circle at the new leaf removes samples).
//!
//! Different: Bambu picks the branch that runs on through a junction with
//! `rand()`, whose state is per thread (it depends on which worker filled
//! which layer before); here it is MSVC's `rand()` from seed 1 for each
//! region filled. Polygon start points and orders follow Clipper2, not
//! Bambu's Clipper.

pub(crate) mod distance_field;
pub(crate) mod edge_grid;
pub(crate) mod layer;
pub(crate) mod tree_node;

use nudl_geom::{ExPolygon, Join, Path, Paths, Point};
use rayon::prelude::*;

use edge_grid::Grid;
pub(crate) use tree_node::Layer;

use super::{FillCtx, Spec};

/// The pattern's name in the profiles.
pub(crate) const PATTERN: &str = "lightning";

/// `locator_cell_size`: 4 mm.
pub(crate) const LOCATOR_CELL_SIZE: i64 = 4_000_000;
/// libslic3r's `SCALED_EPSILON`.
pub(crate) const SCALED_EPSILON: i64 = 100;
/// The value `lineSegmentPolygonsIntersection`'s visitor starts from (an
/// uninitialised `Vec2d` in Bambu).
pub(crate) const INTERSECTION_START: (f64, f64) = (0.0, 0.0);
/// libslic3r's `SCALING_FACTOR` (Bambu divides by it).
const SCALING_FACTOR: f64 = 0.000_001;

/// Bambu's `BoundingBox`: `defined` only once it holds a point (or was
/// made from two corners with some width and height).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BBox {
    pub(crate) min: Point,
    pub(crate) max: Point,
    pub(crate) defined: bool,
}

impl BBox {
    pub(crate) const UNDEFINED: Self = Self {
        min: Point { x: 0, y: 0 },
        max: Point { x: 0, y: 0 },
        defined: false,
    };

    pub(crate) fn from_corners(min: Point, max: Point) -> Self {
        Self {
            min,
            max,
            defined: min.x < max.x && min.y < max.y,
        }
    }

    pub(crate) fn merge_point(&mut self, p: Point) {
        if self.defined {
            self.min = Point::new(self.min.x.min(p.x), self.min.y.min(p.y));
            self.max = Point::new(self.max.x.max(p.x), self.max.y.max(p.y));
        } else {
            *self = Self { min: p, max: p, defined: true };
        }
    }

    pub(crate) fn merge(&mut self, b: Self) {
        if b.defined {
            if self.defined {
                self.min = Point::new(self.min.x.min(b.min.x), self.min.y.min(b.min.y));
                self.max = Point::new(self.max.x.max(b.max.x), self.max.y.max(b.max.y));
            } else {
                *self = b;
            }
        }
    }

    /// `inflated` (keeps `defined` as it is).
    pub(crate) fn inflated(self, d: i64) -> Self {
        Self {
            min: Point::new(self.min.x - d, self.min.y - d),
            max: Point::new(self.max.x + d, self.max.y + d),
            defined: self.defined,
        }
    }
}

/// `get_extents(const Polygons&)`: a polygon's box counts only when it has
/// width and height.
pub(crate) fn extents(polys: &Paths) -> BBox {
    let mut bb = BBox::UNDEFINED;
    for p in polys {
        if p.is_empty() {
            continue;
        }
        let (lo, hi) = nudl_geom::bounds_of(std::slice::from_ref(p));
        bb.merge(BBox::from_corners(lo, hi));
    }
    bb
}

/// C's `lrint` (ties to even), as Bambu's `Point(Vec2d)`.
pub(crate) fn lrint(v: f64) -> i64 {
    v.round_ties_even() as i64
}

/// `(a - b).cast<double>().norm()`.
pub(crate) fn norm(a: Point, b: Point) -> f64 {
    let (dx, dy) = ((a.x - b.x) as f64, (a.y - b.y) as f64);
    (dx * dx + dy * dy).sqrt()
}

/// Eigen's `normalized()`: a zero vector stays zero.
pub(crate) fn normalized(x: f64, y: f64) -> (f64, f64) {
    let z = x * x + y * y;
    if z > 0.0 {
        let s = z.sqrt();
        (x / s, y / s)
    } else {
        (x, y)
    }
}

/// `line_alg::distance_to_squared(Line{a, b}, p, &nearest)`: the squared
/// distance from `p` to the segment and the nearest point (truncated).
pub(crate) fn dist2_to_segment(a: Point, b: Point, p: Point) -> (f64, Point) {
    let (vx, vy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let (ax, ay) = ((p.x - a.x) as f64, (p.y - a.y) as f64);
    let l2 = vx * vx + vy * vy;
    if l2 == 0.0 {
        return (ax * ax + ay * ay, a);
    }
    let t = (ax * vx + ay * vy) / l2;
    if t <= 0.0 {
        return (ax * ax + ay * ay, a);
    }
    if t >= 1.0 {
        let (bx, by) = ((p.x - b.x) as f64, (p.y - b.y) as f64);
        return (bx * bx + by * by, b);
    }
    let nearest = Point::new((a.x as f64 + t * vx) as i64, (a.y as f64 + t * vy) as i64);
    let (dx, dy) = (t * vx - ax, t * vy - ay);
    (dx * dx + dy * dy, nearest)
}

/// libslic3r's `PointHash`, as the `size_t` it returns.
pub(crate) fn point_hash(p: Point) -> u64 {
    (89i64 * 31).wrapping_add(p.x).wrapping_mul(31).wrapping_add(p.y) as u64
}

/// MSVC's `rand()` (`RAND_MAX` 0x7fff), seeded with 1.
#[derive(Clone, Debug)]
pub(crate) struct MsvcRand(u32);

impl MsvcRand {
    pub(crate) fn new() -> Self {
        Self(1)
    }

    pub(crate) fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(214_013).wrapping_add(2_531_011);
        (self.0 >> 16) & 0x7fff
    }
}

/// MSVC's `std::stable_sort`: insertion sort of 32-element chunks, merged
/// pairwise through a buffer, each half on its own and then the halves.
/// Reproduced because Bambu's comparator is not a strict weak order (and
/// Rust's sort may panic on one).
pub(crate) fn msvc_stable_sort<T: Copy>(v: &mut [T], less: impl Fn(&T, &T) -> bool) {
    const ISORT_MAX: usize = 32;
    fn insertion<T: Copy>(v: &mut [T], less: &impl Fn(&T, &T) -> bool) {
        for mid in 1..v.len() {
            let val = v[mid];
            if less(&val, &v[0]) {
                v.copy_within(0..mid, 1);
                v[0] = val;
            } else {
                let mut hole = mid;
                while less(&val, &v[hole - 1]) {
                    v[hole] = v[hole - 1];
                    hole -= 1;
                }
                v[hole] = val;
            }
        }
    }
    fn merge<T: Copy>(a: &[T], b: &[T], out: &mut Vec<T>, less: &impl Fn(&T, &T) -> bool) {
        let (mut i, mut j) = (0, 0);
        while i < a.len() && j < b.len() {
            if less(&b[j], &a[i]) {
                out.push(b[j]);
                j += 1;
            } else {
                out.push(a[i]);
                i += 1;
            }
        }
        out.extend_from_slice(&a[i..]);
        out.extend_from_slice(&b[j..]);
    }
    fn chunked_merge<T: Copy>(src: &[T], chunk: usize, less: &impl Fn(&T, &T) -> bool) -> Vec<T> {
        let mut out = Vec::with_capacity(src.len());
        let mut first = 0;
        let mut count = src.len();
        while chunk < count {
            count -= chunk;
            let c2 = chunk.min(count);
            count -= c2;
            merge(&src[first..first + chunk], &src[first + chunk..first + chunk + c2], &mut out, less);
            first += chunk + c2;
        }
        out.extend_from_slice(&src[first..]);
        out
    }
    fn buffered<T: Copy>(v: &mut [T], less: &impl Fn(&T, &T) -> bool) {
        for c in v.chunks_mut(ISORT_MAX) {
            insertion(c, less);
        }
        let mut chunk = ISORT_MAX;
        while chunk < v.len() {
            let tmp = chunked_merge(v, chunk, less);
            chunk *= 2;
            if v.len() <= chunk {
                v.copy_from_slice(&tmp);
                break;
            }
            let back = chunked_merge(&tmp, chunk, less);
            v.copy_from_slice(&back);
            chunk *= 2;
        }
    }
    let n = v.len();
    if n <= ISORT_MAX {
        insertion(v, &less);
        return;
    }
    let half = n / 2;
    buffered(&mut v[..half], &less);
    buffered(&mut v[half..], &less);
    inplace_merge(v, half, &less);
}

/// MSVC's `_Buffered_inplace_merge_unchecked` with a buffer that holds
/// either half: skip the left run already in place, trim the right tail
/// already in place, then merge through a copy of the shorter side.
fn inplace_merge<T: Copy>(v: &mut [T], mid: usize, less: &impl Fn(&T, &T) -> bool) {
    let (mut first, mut last) = (0usize, v.len());
    if mid == last {
        return;
    }
    loop {
        if first == mid {
            return;
        }
        if less(&v[mid], &v[first]) {
            break;
        }
        first += 1;
    }
    let highest = mid - 1;
    loop {
        last -= 1;
        if mid == last {
            // `_Rotate_one_right(first, mid, last + 1)`.
            v[first..=last].rotate_right(1);
            return;
        }
        if less(&v[last], &v[highest]) {
            break;
        }
    }
    last += 1;
    let (count1, count2) = (mid - first, last - mid);
    if count1 == 1 {
        // `_Rotate_one_left(first, mid, last)`.
        v[first..last].rotate_left(1);
        return;
    }
    if count1 <= count2 {
        // `_Inplace_merge_buffer_left`.
        let left: Vec<T> = v[first..mid].to_vec();
        let (mut lf, left_last) = (0usize, left.len() - 1);
        let (mut out, mut m) = (first, mid);
        v[out] = v[m];
        out += 1;
        m += 1;
        loop {
            if less(&v[m], &left[lf]) {
                v[out] = v[m];
                out += 1;
                m += 1;
                if m == last {
                    v[out..out + left.len() - lf].copy_from_slice(&left[lf..]);
                    return;
                }
            } else {
                v[out] = left[lf];
                out += 1;
                lf += 1;
                if lf == left_last {
                    let rest = last - m;
                    v.copy_within(m..last, out);
                    v[out + rest] = left[left_last];
                    return;
                }
            }
        }
    } else {
        // `_Inplace_merge_buffer_right`.
        let right: Vec<T> = v[mid..last].to_vec();
        let mut end = last;
        let mut m = mid;
        end -= 1;
        m -= 1;
        v[end] = v[m];
        let mut rl = right.len() - 1;
        if m == first {
            // Only reached with count1 == 1, handled above.
            return;
        }
        m -= 1;
        loop {
            if less(&right[rl], &v[m]) {
                end -= 1;
                v[end] = v[m];
                if first == m {
                    end -= 1;
                    v[end] = right[rl];
                    v[end - rl..end].copy_from_slice(&right[..rl]);
                    return;
                }
                m -= 1;
            } else {
                end -= 1;
                v[end] = right[rl];
                rl -= 1;
                if rl == 0 {
                    end -= 1;
                    v[end] = v[m];
                    v.copy_within(first..m, end - (m - first));
                    v[first] = right[0];
                    return;
                }
            }
        }
    }
}

/// How far a branch reaches, what the walls hold, how much is pruned and
/// straightened per layer (units).
#[derive(Clone, Copy, Debug)]
struct Params {
    supporting_radius: i64,
    wall_supporting_radius: i64,
    prune_length: i64,
    straightening_max_distance: i64,
}

impl Params {
    /// The 45° overhang, prune and straightening angles over the object's
    /// layer height.
    fn new(supporting_radius: i64, layer_height: f64) -> Self {
        let thickness = layer_height / SCALING_FACTOR;
        let along = (thickness * (std::f64::consts::PI / 4.0).tan()) as i64;
        Self {
            supporting_radius,
            wall_supporting_radius: along,
            prune_length: along,
            straightening_max_distance: along,
        }
    }
}

/// `FillLightning::Generator`: the trees of every layer of one object.
#[derive(Clone, Debug, Default)]
pub(crate) struct Generator {
    layers: Vec<Layer>,
}

impl Generator {
    /// `Generator(const PrintObject&)`: `outlines[i]` is layer i's sparse
    /// infill (object coordinates), `density_percent` the sparse density.
    pub(crate) fn for_infill(outlines: &[Paths], line_width: f64, density_percent: f64, layer_height: f64) -> Self {
        let width = (line_width / SCALING_FACTOR) as f32 as i64;
        let radius = ((width * 100) as f64 / density_percent) as i64;
        let params = Params::new(radius, layer_height);
        let overhangs = initial_internal_overhangs(outlines, params.wall_supporting_radius);
        let mut g = Self::default();
        g.generate_trees(outlines, &overhangs, &params);
        g
    }

    /// `Generator(PrintObject*, contours, overhangs, ..., density)`: Bambu's
    /// tree support's lightning base, with the overhangs given.
    pub(crate) fn for_support(contours: &[Paths], overhangs: &[Paths], line_width: f64, density: f32, layer_height: f64) -> Self {
        let width = (line_width / SCALING_FACTOR) as f32;
        let density = density.max(0.15);
        let radius = (width as i64 as f32 / density) as i64;
        let params = Params::new(radius, layer_height);
        let mut g = Self::default();
        g.generate_trees(contours, overhangs, &params);
        g
    }

    /// `getTreesForLayer`.
    pub(crate) fn layer(&self, i: usize) -> Option<&Layer> {
        self.layers.get(i)
    }

    /// `generateTrees` / `generateTreesforSupport`, from the top layer down.
    fn generate_trees(&mut self, outlines: &[Paths], overhangs: &[Paths], p: &Params) {
        let n = outlines.len();
        if n == 0 {
            return;
        }
        self.layers = vec![Layer::default(); n];
        let top = n - 1;
        let mut locator = Grid::new(extents(&outlines[top]).inflated(SCALED_EPSILON));
        locator.create(&outlines[top], LOCATOR_CELL_SIZE);
        for id in (0..n).rev() {
            let bbox = extents(&outlines[id]);
            let layer = &mut self.layers[id];
            let to_reconnect = layer.roots.clone();
            layer.generate_new_trees(&overhangs[id], &outlines[id], &bbox, &locator, p.supporting_radius, p.wall_supporting_radius);
            layer.reconnect_roots(&to_reconnect, &outlines[id], &bbox, &locator, p.supporting_radius, p.wall_supporting_radius);
            if id == 0 {
                return;
            }
            let below = &outlines[id - 1];
            let mut below_bbox = extents(below).inflated(SCALED_EPSILON);
            let lb = locator.bbox();
            if lb.defined {
                below_bbox.merge(lb);
            }
            if !layer.roots.is_empty() {
                below_bbox.merge(layer.roots_extents().inflated(SCALED_EPSILON));
            }
            locator.set_bbox(below_bbox);
            locator.create(below, LOCATOR_CELL_SIZE);
            let (lower, upper) = self.layers.split_at_mut(id);
            let (lower, current) = (&mut lower[id - 1], &upper[0]);
            for &tree in &current.roots {
                lower.propagate_from(current, tree, below, &locator, p.prune_length, p.straightening_max_distance, LOCATOR_CELL_SIZE / 2);
            }
        }
    }
}

/// `generateInitialInternalOverhangs`: what of each layer's infill the
/// infill above does not cover, less what the walls hold.
fn initial_internal_overhangs(outlines: &[Paths], wall_supporting_radius: i64) -> Vec<Paths> {
    let n = outlines.len();
    (0..n)
        .into_par_iter()
        .map(|i| {
            let shrunk = nudl_geom::offset(&outlines[i], -(wall_supporting_radius as f32) as f64, Join::Miter);
            match outlines.get(i + 1) {
                Some(above) if !above.is_empty() => nudl_geom::difference(&shrunk, above),
                _ => nudl_geom::union(&shrunk),
            }
        })
        .collect()
}

/// One object's lightning trees and where its coordinates start.
#[derive(Clone, Debug)]
pub(crate) struct ObjectTrees {
    /// The object's bounding box centre (bed units): its fill origin.
    refpt: Point,
    generator: Generator,
}

/// The lightning trees of a plate, one generator per object (Bambu's
/// `PrintObject::m_lightning_generator`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Lightning {
    objects: Vec<ObjectTrees>,
}

/// A layer's trees and its object's centre, for the filler.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LightningRef<'a> {
    pub(crate) layer: &'a Layer,
    pub(crate) centre: Point,
}

impl Lightning {
    /// Builds every object's trees from `areas[i]`, layer i's sparse
    /// infill as Bambu's fill surfaces have it (walls' overlap included,
    /// bed coordinates). `objects` are the fill origins (`[0]`: the plate).
    pub(crate) fn build(areas: &[Paths], objects: &[(Point, i64)], cfg: &nudl_profile::PrintConfig) -> Self {
        let n = areas.len();
        let owner = |p: Point| {
            objects
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, (c, h))| (p.x - c.x).abs() <= *h && (p.y - c.y).abs() <= *h)
                .map_or(0, |(k, _)| k)
        };
        // Per object, per layer: its polygons in its own coordinates.
        let split: Vec<Vec<(usize, Paths)>> = areas
            .par_iter()
            .map(|a| {
                let mut per: Vec<(usize, Paths)> = Vec::new();
                for ex in nudl_geom::union_ex(a) {
                    let Some(&first) = ex.contour.first() else { continue };
                    let k = owner(first);
                    let c = objects.get(k).map_or(Point::new(0, 0), |o| o.0);
                    let shift = |r: &Path| r.iter().map(|q| Point::new(q.x - c.x, q.y - c.y)).collect::<Path>();
                    let polys = std::iter::once(&ex.contour).chain(ex.holes.iter()).map(shift);
                    match per.iter_mut().find(|(o, _)| *o == k) {
                        Some((_, p)) => p.extend(polys),
                        None => per.push((k, polys.collect())),
                    }
                }
                per
            })
            .collect();
        let mut used: Vec<usize> = split.iter().flat_map(|l| l.iter().map(|(k, _)| *k)).collect();
        used.sort_unstable();
        used.dedup();
        let density = (cfg.sparse_infill_density * 100.0 * 1e9).round() / 1e9;
        let generated: Vec<ObjectTrees> = used
            .par_iter()
            .map(|&k| {
                let outlines: Vec<Paths> = (0..n)
                    .map(|i| split[i].iter().find(|(o, _)| *o == k).map(|(_, p)| p.clone()).unwrap_or_default())
                    .collect();
                ObjectTrees {
                    refpt: objects.get(k).map_or(Point::new(0, 0), |o| o.0),
                    generator: Generator::for_infill(&outlines, cfg.sparse_infill_line_width, density, cfg.layer_height),
                }
            })
            .collect();
        Self { objects: generated }
    }

    /// The trees of layer `layer` of the object filled from `refpt`.
    pub(crate) fn trees(&self, refpt: Point, layer: usize) -> Option<LightningRef<'_>> {
        let o = self.objects.iter().find(|o| o.refpt == refpt).or_else(|| self.objects.first())?;
        Some(LightningRef {
            layer: o.generator.layer(layer)?,
            centre: o.refpt,
        })
    }

    /// Every object's trees of `layer` (for the bridges' anchors).
    pub(crate) fn all(&self, layer: usize) -> impl Iterator<Item = LightningRef<'_>> {
        self.objects.iter().filter_map(move |o| {
            Some(LightningRef {
                layer: o.generator.layer(layer)?,
                centre: o.refpt,
            })
        })
    }
}

/// `multiline_fill`: each line repeated `multiline` times side by side.
fn multiline_fill(lines: &mut Paths, multiline: usize, spacing: f64) {
    if multiline <= 1 {
        return;
    }
    let center = (multiline as f32 - 1.0) / 2.0;
    let mut all = Paths::with_capacity(multiline * lines.len());
    for line in 0..multiline {
        let offset = (line as f32 - center) * spacing as f32;
        for pl in lines.iter() {
            let n = pl.len();
            if n < 2 {
                all.push(pl.clone());
                continue;
            }
            let mut pts = Path::with_capacity(n);
            for i in 0..n {
                let (a, b) = if i == 0 {
                    (pl[0], pl[1])
                } else if i == n - 1 {
                    (pl[n - 2], pl[n - 1])
                } else {
                    (pl[i - 1], pl[i + 1])
                };
                let (mut tx, mut ty) = ((b.x - a.x) as f32, (b.y - a.y) as f32);
                let mut len = tx.hypot(ty);
                if len == 0.0 {
                    len = 1.0;
                }
                tx /= len;
                ty /= len;
                let (nx, ny) = (-ty, tx);
                let p = pl[i];
                pts.push(Point::new(
                    (p.x as f64 + f64::from(nx * offset) / SCALING_FACTOR) as i64,
                    (p.y as f64 + f64::from(ny * offset) / SCALING_FACTOR) as i64,
                ));
            }
            all.push(pts);
        }
    }
    *lines = all;
}

/// `FillLightning::Filler::_fill_surface_single` over `region` (the fill
/// surface, before Bambu's half-spacing shrink): the layer's trees clipped
/// to it, then connected along the boundary as the other patterns are.
pub(crate) fn fill_region(region: &ExPolygon, spec: &Spec<'_>, ctx: &FillCtx<'_>) -> Vec<Path> {
    let Some(l) = ctx.lightning else {
        return Vec::new();
    };
    let mut rng = MsvcRand::new();
    let half = nudl_geom::scaled(0.5 * spec.spacing) as f64;
    let shrunk = nudl_geom::offset_ex(std::slice::from_ref(region), -half, Join::Miter);
    let line_overlap = (0.5 * spec.spacing / SCALING_FACTOR) as i64;
    let c = l.centre;
    let mut out = Vec::new();
    for ex in &shrunk {
        let limit: Paths = std::iter::once(&ex.contour)
            .chain(ex.holes.iter())
            .map(|r| r.iter().map(|q| Point::new(q.x - c.x, q.y - c.y)).collect())
            .collect();
        let mut lines = l.layer.convert_to_lines(&limit, line_overlap, &mut rng);
        multiline_fill(&mut lines, spec.multiline, spec.spacing);
        let all: Paths = nudl_geom::clip_polylines(&lines, &limit).into_iter().filter(|p| p.len() >= 2).collect();
        if all.is_empty() {
            continue;
        }
        let connected = if spec.anchor_max < 0.05 || all.len() <= 1 {
            super::chain_polylines(all)
        } else {
            crate::infill::connect(&all, &limit, spec.spacing, spec.anchor, spec.anchor_max)
        };
        out.extend(connected.into_iter().map(|p| p.into_iter().map(|q| Point::new(q.x + c.x, q.y + c.y)).collect::<Path>()));
    }
    out
}

/// The tree support's lightning base on `area` (support layer `layer` of
/// `generator`, object coordinates): the trees clipped to it, lines under
/// 1 mm dropped, chained (Bambu's `TreeSupport::draw_circles`).
pub(crate) fn support_lines(generator: &Generator, layer: usize, area: &ExPolygon) -> Vec<Path> {
    let Some(trees) = generator.layer(layer) else {
        return Vec::new();
    };
    let mut rng = MsvcRand::new();
    let limit = area.to_paths();
    let one_mm = nudl_geom::scaled(1.0) as f64;
    let lines: Paths = trees
        .convert_to_lines(&limit, 0, &mut rng)
        .into_iter()
        .filter(|p| p.len() >= 2 && nudl_geom::length(p, false) >= one_mm)
        .collect();
    super::chain_polylines(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    fn square(x0: f64, y0: f64, s: f64) -> Path {
        vec![point_mm(x0, y0), point_mm(x0 + s, y0), point_mm(x0 + s, y0 + s), point_mm(x0, y0 + s)]
    }

    #[test]
    fn msvc_rand_starts_like_the_crt() {
        let mut r = MsvcRand::new();
        assert_eq!([r.next(), r.next(), r.next()], [41, 18467, 6334]);
    }

    #[test]
    fn stable_sort_matches_a_plain_sort_on_a_total_order() {
        let mut v: Vec<(u32, u32)> = (0..500u32).map(|i| ((i * 7919) % 97, i)).collect();
        let mut w = v.clone();
        msvc_stable_sort(&mut v, |a, b| a.0 < b.0);
        w.sort_by_key(|x| x.0);
        assert_eq!(v, w);
    }

    #[test]
    fn a_roof_over_a_box_grows_trees_down_to_the_walls() {
        // 20 layers of a 30 mm box: the top one has the whole roof to hold.
        let outlines: Vec<Paths> = (0..20).map(|_| vec![square(-15.0, -15.0, 30.0)]).collect();
        let g = Generator::for_infill(&outlines, 0.45, 15.0, 0.2);
        let top = g.layer(19).expect("top layer");
        let bottom = g.layer(0).expect("bottom layer");
        let mut rng = MsvcRand::new();
        let lines = top.convert_to_lines(&outlines[19], 0, &mut rng);
        let len: f64 = lines.iter().map(|l| nudl_geom::length(l, false)).sum::<f64>() / 1e6;
        // Every point within 3 mm of a branch: a few hundred mm of lines.
        assert!(len > 100.0, "{len} mm");
        // Pruned 0.2 mm a layer, the trees shrink towards the walls below.
        let low: f64 = bottom.convert_to_lines(&outlines[0], 0, &mut rng).iter().map(|l| nudl_geom::length(l, false)).sum::<f64>() / 1e6;
        assert!(low < len, "{low} vs {len}");
    }
}
