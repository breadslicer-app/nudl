//! Print order inside a layer: islands nearest-first, and inside an island
//! the walls in `wall_sequence` order (the A1 default inner walls, then the
//! outer wall), then gap fill, then infill, each group nearest-first.
//!
//! Every wall loop starts at the seam [`crate::seam`] placed for it.

use nudl_geom::Point;
use nudl_profile::WallSequence;

use crate::fill::FillGroup;
use crate::perimeters::IslandWalls;
use crate::seam::Seams;
use crate::toolpath::{ExtrusionPath, Role};

/// Takes items nearest-first from `pos`, flipping open paths when their far
/// end is closer, and appends them to `out`. Returns the end position.
fn nearest_first(
    mut items: Vec<ExtrusionPath>,
    mut pos: Point,
    out: &mut Vec<ExtrusionPath>,
) -> Point {
    while !items.is_empty() {
        let mut best = 0usize;
        let mut best_d = f64::MAX;
        let mut best_rev = false;
        for (i, it) in items.iter().enumerate() {
            let d = nudl_geom::dist(pos, it.first_point());
            if d < best_d {
                best = i;
                best_d = d;
                best_rev = false;
            }
            if !it.closed {
                let d = nudl_geom::dist(pos, it.points[it.points.len() - 1]);
                if d < best_d {
                    best = i;
                    best_d = d;
                    best_rev = true;
                }
            }
        }
        let mut it = items.swap_remove(best);
        if best_rev {
            it.points.reverse();
        }
        pos = it.last_point();
        out.push(it);
    }
    pos
}

/// Chains paths nearest-first from `pos` (Bambu's `chained_path_from`),
/// flipping open ones when their far end is nearer, into `out`. Returns the
/// end position.
pub(crate) fn chain_nearest(items: Vec<ExtrusionPath>, pos: Point, out: &mut Vec<ExtrusionPath>) -> Point {
    nearest_first(items, pos, out)
}

/// An island's wall loops nested as Bambu's classic perimeter generator
/// nests them (`PerimeterGenerator::process_classic`): each contour loop
/// holds the next contour loop inside it, the innermost contour holds the
/// hole loops around it, and each hole loop holds the next one towards its
/// hole.
struct Walls {
    /// Path (started at its seam unless "nearest") and whether it is an
    /// inner wall.
    loops: Vec<Option<(ExtrusionPath, bool)>>,
    /// Bambu's `elrSecondPerimeter`: the loop next to the outer wall.
    second: Vec<bool>,
    contour: Vec<bool>,
    children: Vec<Vec<usize>>,
    roots: Vec<usize>,
}

fn inside(poly: &[Point], p: Point) -> bool {
    let mut c = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (poly[i], poly[j]);
        if (a.y > p.y) != (b.y > p.y) {
            let x = a.x as f64 + (p.y - a.y) as f64 * (b.x - a.x) as f64 / (b.y - a.y) as f64;
            if (p.x as f64) < x {
                c = !c;
            }
        }
        j = i;
    }
    c
}

/// The first loop in `candidates` that contains `p`.
fn container(candidates: &[usize], polys: &[&[Point]], p: Point) -> Option<usize> {
    candidates.iter().copied().find(|&c| inside(polys[c], p))
}

impl Walls {
    fn new(loops: Vec<(ExtrusionPath, bool)>, depths: &[usize], contour: Vec<bool>, polys: &[&[Point]]) -> Self {
        let n = loops.len();
        let max_depth = depths.iter().copied().max().unwrap_or(0);
        let mut contours: Vec<Vec<usize>> = vec![Vec::new(); max_depth + 1];
        let mut holes: Vec<Vec<usize>> = vec![Vec::new(); max_depth + 1];
        for i in 0..n {
            if contour[i] {
                contours[depths[i]].push(i);
            } else {
                holes[depths[i]].push(i);
            }
        }
        let mut children = vec![Vec::new(); n];
        // Holes: into the next hole loop out, else the deepest contour.
        for d in 0..=max_depth {
            let mut k = 0;
            while k < holes[d].len() {
                let h = holes[d][k];
                let p = polys[h][0];
                let parent = (d + 1..=max_depth)
                    .find_map(|t| container(&holes[t], polys, p))
                    .or_else(|| (0..=max_depth).rev().find_map(|t| container(&contours[t], polys, p)));
                if let Some(pa) = parent {
                    children[pa].push(h);
                    holes[d].remove(k);
                } else {
                    k += 1;
                }
            }
        }
        // Contours: into the contour loop around them.
        for d in (1..=max_depth).rev() {
            let mut k = 0;
            while k < contours[d].len() {
                let c = contours[d][k];
                let p = polys[c][0];
                let parent = (0..d).rev().find_map(|t| container(&contours[t], polys, p));
                if let Some(pa) = parent {
                    children[pa].push(c);
                    contours[d].remove(k);
                } else {
                    k += 1;
                }
            }
        }
        let mut roots: Vec<usize> = contours.into_iter().flatten().collect();
        roots.extend(holes.into_iter().flatten());
        Self {
            loops: loops.into_iter().map(Some).collect(),
            second: depths.iter().map(|&d| d == 1).collect(),
            contour,
            children,
            roots,
        }
    }

    fn first_points(&self) -> Vec<Point> {
        self.roots
            .iter()
            .filter_map(|&i| self.loops[i].as_ref().map(|l| l.0.first_point()))
            .collect()
    }

    /// Bambu's `traverse_loops`: a level nearest-first; a contour after the
    /// loops inside it, a hole loop before the loops around it.
    fn emit(&mut self, level: Vec<usize>, pos: &mut Point, seams: &Seams, li: usize, out: &mut Vec<(ExtrusionPath, usize)>) {
        let mut rest = level;
        while !rest.is_empty() {
            let mut best = 0usize;
            let mut best_d = f64::MAX;
            for (k, &i) in rest.iter().enumerate() {
                if let Some(l) = &self.loops[i] {
                    let d = nudl_geom::dist(*pos, l.0.first_point());
                    if d < best_d {
                        best = k;
                        best_d = d;
                    }
                }
            }
            let i = rest.swap_remove(best);
            let kids = std::mem::take(&mut self.children[i]);
            if self.contour[i] {
                self.emit(kids, pos, seams, li, out);
                self.emit_one(i, pos, seams, li, out);
            } else {
                self.emit_one(i, pos, seams, li, out);
                self.emit(kids, pos, seams, li, out);
            }
        }
    }

    fn emit_one(&mut self, i: usize, pos: &mut Point, seams: &Seams, li: usize, out: &mut Vec<(ExtrusionPath, usize)>) {
        let Some((mut path, inner)) = self.loops[i].take() else {
            return;
        };
        if seams.nearest() {
            path.points = seams.place_loop(li, &path.points, inner, *pos);
        }
        *pos = path.last_point();
        out.push((path, i));
    }

    /// The island's wall loops in print order: `traverse_loops` (inner walls
    /// first), then `wall_sequence` as `process_classic` applies it.
    /// `outer_first` is Bambu's "outer wall first": `outer wall/inner wall`,
    /// or the first layer under an outer-only brim.
    fn print_order(
        &mut self,
        pos: &mut Point,
        seams: &Seams,
        li: usize,
        sequence: WallSequence,
        outer_first: bool,
    ) -> Vec<ExtrusionPath> {
        let roots = std::mem::take(&mut self.roots);
        let start = *pos;
        let mut seq = Vec::new();
        self.emit(roots, pos, seams, li, &mut seq);
        if outer_first {
            seq.reverse();
        } else if sequence == WallSequence::InnerOuterInner && seq.len() > 1 {
            seq = self.inner_outer_inner(seq);
        } else {
            return seq.into_iter().map(|(p, _)| p).collect();
        }
        // Reordered: a "nearest" seam is placed from where the loop before
        // it now ends (Bambu places seams while writing the G-code).
        let mut out = Vec::with_capacity(seq.len());
        *pos = start;
        for (mut path, _) in seq {
            if seams.nearest() {
                path.points = seams.place_loop(li, &path.points, path.role == Role::InnerWall, *pos);
            }
            *pos = path.last_point();
            out.push(path);
        }
        out
    }

    /// `process_classic`'s `InnerOuterInner`: each second wall waits for the
    /// next outer wall and prints right after it. Second walls with no outer
    /// wall after them are dropped, as Bambu drops them.
    fn inner_outer_inner(&self, seq: Vec<(ExtrusionPath, usize)>) -> Vec<(ExtrusionPath, usize)> {
        let mut out = Vec::with_capacity(seq.len());
        let mut second = Vec::new();
        for (path, i) in seq {
            if self.second[i] {
                second.push((path, i));
            } else {
                let outer = path.role == Role::OuterWall;
                out.push((path, i));
                if outer {
                    out.append(&mut second);
                }
            }
        }
        out
    }
}

/// Chains fill groups as Bambu's G-code export chains an island's fill
/// collections: the group that starts nearest first, then the paths inside
/// it nearest-first, unless their order matters (monotonic, concentric).
pub(crate) fn chain_groups(groups: Vec<FillGroup>, pos: Point, out: &mut Vec<ExtrusionPath>) -> Point {
    let mut tags = Vec::new();
    chain_groups_tagged(groups.into_iter().map(|g| (g, ())).collect(), pos, out, &mut tags)
}

/// [`chain_groups`] with a tag per group, repeated per path into `tags`
/// (parallel to the paths appended to `out`).
pub(crate) fn chain_groups_tagged<T: Copy>(mut groups: Vec<(FillGroup, T)>, mut pos: Point, out: &mut Vec<ExtrusionPath>, tags: &mut Vec<T>) -> Point {
    while !groups.is_empty() {
        let mut best = 0usize;
        let mut best_d = f64::MAX;
        for (i, (g, _)) in groups.iter().enumerate() {
            let d = if g.keep_order {
                nudl_geom::dist(pos, g.paths[0].first_point())
            } else {
                g.paths
                    .iter()
                    .flat_map(|p| [p.first_point(), p.points[p.points.len() - 1]])
                    .map(|q| nudl_geom::dist(pos, q))
                    .fold(f64::MAX, f64::min)
            };
            if d < best_d {
                best_d = d;
                best = i;
            }
        }
        let (g, tag) = groups.swap_remove(best);
        let n = g.paths.len();
        if g.keep_order {
            for p in g.paths {
                pos = p.last_point();
                out.push(p);
            }
        } else {
            pos = nearest_first(g.paths, pos, out);
        }
        tags.extend(std::iter::repeat_n(tag, n));
    }
    pos
}

/// How layer `li`'s classic walls are ordered: `sequence` is
/// `wall_sequence`, `outer_first` forces outer walls first (Bambu does it on
/// the first layer under an outer-only brim).
#[derive(Clone, Copy, Debug)]
pub(crate) struct WallOrder {
    pub(crate) sequence: WallSequence,
    pub(crate) outer_first: bool,
}

impl WallOrder {
    /// `process_classic`'s rule for layer `li`.
    pub(crate) fn for_layer(cfg: &nudl_profile::PrintConfig, li: usize) -> Self {
        Self {
            sequence: cfg.wall_sequence,
            outer_first: cfg.wall_sequence == WallSequence::OuterInner
                || (li == 0 && cfg.brim_type == "outer_only" && cfg.brim_width > 0.0),
        }
    }
}

/// Orders layer `li`. `fills[i]` are the infill groups of `islands[i]`;
/// `caps[i]`, when given, the outer and inner wall speed limits of
/// `islands[i]` (a modifier region slower than the plate). Beside the
/// paths, whether each may get overhang degrees (its island's
/// `overhang_degrees`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn order_layer(
    islands: &[IslandWalls],
    fills: Vec<Vec<FillGroup>>,
    height: f64,
    start: Point,
    seams: &Seams,
    li: usize,
    order: WallOrder,
    caps: &[(f64, f64)],
) -> (Vec<ExtrusionPath>, Vec<bool>) {
    struct Island {
        /// Arachne walls, already in Bambu's print order.
        arachne: Vec<ExtrusionPath>,
        degrees: bool,
        walls: Walls,
        gap: Vec<ExtrusionPath>,
        fill: Vec<FillGroup>,
    }
    let mut pending: Vec<Island> = islands
        .iter()
        .zip(fills)
        .enumerate()
        .map(|(k, (walls, fill))| {
            let (outer_cap, inner_cap) = caps.get(k).copied().unwrap_or((0.0, 0.0));
            // Arachne islands print their own walls (`loops` only mirrors
            // them for the seam placer).
            let mut arachne = if walls.arachne.is_empty() {
                Vec::new()
            } else {
                crate::perimeters::arachne::wall_paths(&walls.arachne, height, &|p, inner| {
                    if seams.nearest() { p.clone() } else { seams.place_loop(li, p, inner, start) }
                })
            };
            if outer_cap > 0.0 || inner_cap > 0.0 {
                for p in &mut arachne {
                    p.speed_cap = if p.role == Role::OuterWall { outer_cap } else { inner_cap };
                }
            }
            let kept: Vec<&crate::perimeters::WallLoop> = if walls.arachne.is_empty() {
                walls.loops.iter().filter(|lp| lp.path.len() >= 3).collect()
            } else {
                Vec::new()
            };
            let loops: Vec<(ExtrusionPath, bool)> = kept
                .iter()
                .map(|lp| {
                    let path = ExtrusionPath {
                        role: if lp.depth == 0 {
                            Role::OuterWall
                        } else {
                            Role::InnerWall
                        },
                        points: if seams.nearest() {
                            lp.path.clone()
                        } else {
                            seams.place_loop(li, &lp.path, lp.depth > 0, start)
                        },
                        closed: true,
                        width: lp.width,
                        height,
                        speed_cap: if lp.depth == 0 { outer_cap } else { inner_cap },
                    };
                    (path, lp.depth > 0)
                })
                .collect();
            let depths: Vec<usize> = kept.iter().map(|lp| lp.depth).collect();
            let contour: Vec<bool> = kept.iter().map(|lp| nudl_geom::area(&lp.path) > 0.0).collect();
            let polys: Vec<&[Point]> = kept.iter().map(|lp| lp.path.as_slice()).collect();
            Island {
                arachne,
                degrees: walls.overhang_degrees,
                walls: Walls::new(loops, &depths, contour, &polys),
                gap: walls.gap_fill.clone(),
                fill,
            }
        })
        .filter(|i| !(i.arachne.is_empty() && i.walls.roots.is_empty() && i.gap.is_empty() && i.fill.is_empty()))
        .collect();

    let mut out = Vec::new();
    let mut degrees = Vec::new();
    let mut pos = start;
    while !pending.is_empty() {
        // The island whose first printed item starts nearest.
        let mut best = 0usize;
        let mut best_d = f64::MAX;
        for (i, isl) in pending.iter().enumerate() {
            let firsts: Vec<Point> = if !isl.arachne.is_empty() {
                vec![isl.arachne[0].first_point()]
            } else if !isl.walls.roots.is_empty() {
                isl.walls.first_points()
            } else if !isl.gap.is_empty() {
                isl.gap.iter().map(ExtrusionPath::first_point).collect()
            } else {
                isl.fill.iter().flat_map(|g| g.paths.iter().map(ExtrusionPath::first_point)).collect()
            };
            for p in firsts {
                let d = nudl_geom::dist(pos, p);
                if d < best_d {
                    best_d = d;
                    best = i;
                }
            }
        }
        let mut isl = pending.swap_remove(best);
        for p in std::mem::take(&mut isl.arachne) {
            pos = p.last_point();
            out.push(p);
        }
        out.extend(isl.walls.print_order(&mut pos, seams, li, order.sequence, order.outer_first));
        // Bambu's gap fill is the region's `thin_fills`, added to its fills
        // one extrusion per collection: chained together with the infill.
        // Ironing comes after the infill.
        let (ironing, mut fill): (Vec<FillGroup>, Vec<FillGroup>) = isl
            .fill
            .into_iter()
            .filter(|g| !g.paths.is_empty())
            .partition(|g| g.paths[0].role == Role::Ironing);
        fill.extend(isl.gap.into_iter().map(|p| FillGroup {
            paths: vec![p],
            keep_order: false,
        }));
        pos = chain_groups(fill, pos, &mut out);
        pos = chain_groups(ironing, pos, &mut out);
        degrees.resize(out.len(), isl.degrees);
    }
    (out, degrees)
}
