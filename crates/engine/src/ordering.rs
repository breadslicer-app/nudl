//! Print order inside a layer: islands nearest-first, and inside an island
//! inner walls, then the outer wall, then gap fill, then infill (the A1
//! default "inner wall/outer wall/infill"), each group nearest-first.
//!
//! Seams are "aligned": every loop starts at its rear-most vertex, with a
//! preference for concave corners, which hides the seam and lines it up from
//! layer to layer without any state carried between layers (so layers stay
//! independent and parallel).
//
// TODO: seam options (nearest, random, back), scarf seams, wipe-on-loop hints,
// avoid-crossing-walls aware ordering.

use nudl_geom::{Path, Point, scaled};

use crate::perimeters::IslandWalls;
use crate::toolpath::{ExtrusionPath, Role};

/// How much a concave corner may sit in front of the rear-most vertex and
/// still win the seam, mm.
const CONCAVE_BONUS_MM: f64 = 0.5;
/// Corners turning less than this (sine of the angle) are not corners.
const MIN_CORNER_SIN: f64 = 0.34;

/// Index of the vertex where the loop's seam goes.
fn seam_index(path: &Path) -> usize {
    let n = path.len();
    if n < 3 {
        return 0;
    }
    let orient = nudl_geom::area(path).signum();
    let bonus = scaled(CONCAVE_BONUS_MM) as f64;
    let mut best = 0usize;
    let mut best_score = f64::MIN;
    for i in 0..n {
        let prev = path[(i + n - 1) % n];
        let cur = path[i];
        let next = path[(i + 1) % n];
        let (ax, ay) = ((cur.x - prev.x) as f64, (cur.y - prev.y) as f64);
        let (bx, by) = ((next.x - cur.x) as f64, (next.y - cur.y) as f64);
        let la = ax.hypot(ay);
        let lb = bx.hypot(by);
        let mut score = cur.y as f64;
        if la > 0.0 && lb > 0.0 {
            let sin = (ax * by - ay * bx) / (la * lb);
            if sin * orient < -MIN_CORNER_SIN {
                score += bonus;
            }
        }
        // Ties: the leftmost vertex, so the choice is deterministic.
        if score > best_score || (score == best_score && cur.x < path[best].x) {
            best_score = score;
            best = i;
        }
    }
    best
}

fn rotate_to_seam(mut path: Path) -> Path {
    let i = seam_index(&path);
    path.rotate_left(i);
    path
}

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

/// Orders one layer. `fills[i]` are the infill paths of `islands[i]`.
pub(crate) fn order_layer(
    islands: &[IslandWalls],
    fills: Vec<Vec<ExtrusionPath>>,
    height: f64,
    start: Point,
) -> Vec<ExtrusionPath> {
    struct Island {
        inner: Vec<ExtrusionPath>,
        outer: Vec<ExtrusionPath>,
        gap: Vec<ExtrusionPath>,
        fill: Vec<ExtrusionPath>,
    }
    let mut pending: Vec<Island> = islands
        .iter()
        .zip(fills)
        .map(|(walls, fill)| {
            let mut inner = Vec::new();
            let mut outer = Vec::new();
            for lp in &walls.loops {
                if lp.path.len() < 3 {
                    continue;
                }
                let path = ExtrusionPath {
                    role: if lp.depth == 0 {
                        Role::OuterWall
                    } else {
                        Role::InnerWall
                    },
                    points: rotate_to_seam(lp.path.clone()),
                    closed: true,
                    width: lp.width,
                    height,
                };
                if lp.depth == 0 {
                    outer.push(path);
                } else {
                    inner.push(path);
                }
            }
            Island {
                inner,
                outer,
                gap: walls.gap_fill.clone(),
                fill,
            }
        })
        .filter(|i| {
            !(i.inner.is_empty() && i.outer.is_empty() && i.gap.is_empty() && i.fill.is_empty())
        })
        .collect();

    let mut out = Vec::new();
    let mut pos = start;
    while !pending.is_empty() {
        // The island whose first printed item starts nearest.
        let mut best = 0usize;
        let mut best_d = f64::MAX;
        for (i, isl) in pending.iter().enumerate() {
            let group = if !isl.inner.is_empty() {
                &isl.inner
            } else if !isl.outer.is_empty() {
                &isl.outer
            } else if !isl.gap.is_empty() {
                &isl.gap
            } else {
                &isl.fill
            };
            for p in group {
                let d = nudl_geom::dist(pos, p.first_point());
                if d < best_d {
                    best_d = d;
                    best = i;
                }
            }
        }
        let isl = pending.swap_remove(best);
        pos = nearest_first(isl.inner, pos, &mut out);
        pos = nearest_first(isl.outer, pos, &mut out);
        // Bambu prints an island's gap fill right after its walls.
        pos = nearest_first(isl.gap, pos, &mut out);
        pos = nearest_first(isl.fill, pos, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nudl_geom::point_mm;

    #[test]
    fn seam_goes_to_the_rear_of_a_square() {
        let sq = vec![
            point_mm(0.0, 0.0),
            point_mm(10.0, 0.0),
            point_mm(10.0, 10.0),
            point_mm(0.0, 10.0),
        ];
        let p = rotate_to_seam(sq);
        assert_eq!(p[0], point_mm(0.0, 10.0));
    }
}
