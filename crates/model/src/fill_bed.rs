//! Bambu Studio's "Fill bed with copies" (`slic3r/GUI/Jobs/FillBedJob.cpp`
//! and `Plater::get_empty_cells`, v02.07.01.62), for one rectangular bed.
//!
//! The selected object is the template; its copies already on the plate
//! are Bambu's instances of that object. How many new copies to try is
//! Bambu's estimate, `(bed area - fixed area) / template area`, where the
//! template's area is its footprint grown by half the arrange gap and the
//! fixed area is the other objects' (not grown) plus one grown template per
//! instance. Then, as Bambu:
//!
//! - When a grid of cells of the template's bounding box plus the gap holds
//!   more than [`GRID_MIN_CAPACITY`] cells, the instances stay where they
//!   are and the copies take the free cells in Bambu's order (column by
//!   column from the front left, the grid centred on the bed); a cell is
//!   free when it overlaps no object's bounding box.
//! - Otherwise everything goes through the arrange ([`crate::arrange`]):
//!   the other objects stay, the instances and the copies are arranged,
//!   without the final centring (Bambu turns `do_final_align` off here);
//!   the copies that find no room are dropped.

use nudl_geom::{Join, Path, Point, scaled};

use crate::arrange::ArrangeParams;

/// Bambu's `FILL_BED_GRID_PATH_MIN_CAPACITY`: a grid of more cells than
/// this takes the grid path, a smaller one the arrange.
pub const GRID_MIN_CAPACITY: i64 = 50;

/// What filling the bed does.
#[derive(Clone, Debug, PartialEq)]
pub enum FillPlan {
    /// New copies whose footprint's bounding box is centred on each of
    /// these points (mm); the objects already there do not move.
    Grid(Vec<[f64; 2]>),
    /// Add this many copies, then arrange the template's instances and the
    /// copies around the other objects (no final centring) and drop the
    /// copies left without room.
    Nest(usize),
}

fn bbox(pts: &[[f64; 2]]) -> ([f64; 2], [f64; 2]) {
    let mut lo = [f64::MAX; 2];
    let mut hi = [f64::MIN; 2];
    for p in pts {
        lo = [lo[0].min(p[0]), lo[1].min(p[1])];
        hi = [hi[0].max(p[0]), hi[1].max(p[1])];
    }
    (lo, hi)
}

fn area_mm2(path: &Path) -> f64 {
    let s = scaled(1.0) as f64;
    nudl_geom::area(path).abs() / (s * s)
}

fn to_path(poly: &[[f64; 2]]) -> Path {
    poly.iter().map(|p| Point::new(scaled(p[0]), scaled(p[1]))).collect()
}

/// Bambu's estimate of how many copies to try: `(bed - fixed) / template`,
/// truncated (`int needed_items`).
fn needed_items(template: &[[f64; 2]], instances: usize, others: &[Vec<[f64; 2]>], bed: ([f64; 2], [f64; 2]), r: f64) -> usize {
    let tpl = to_path(template);
    // `offset_ex(poly, min_obj_distance / 2)`: libslic3r's default miter join.
    let grown = nudl_geom::offset(&vec![tpl.clone()], r * scaled(1.0) as f64, Join::Miter);
    let poly_area = grown.first().map_or_else(|| area_mm2(&tpl), area_mm2);
    if poly_area <= 0.0 {
        return 0;
    }
    let unsel: f64 = others.iter().filter(|o| o.len() >= 3).map(|o| area_mm2(&to_path(o))).sum();
    let fixed = unsel + instances as f64 * poly_area;
    let bed_area = (bed.1[0] - bed.0[0]) * (bed.1[1] - bed.0[1]);
    let n = ((bed_area - fixed) / poly_area).trunc();
    if n > 0.0 { n as usize } else { 0 }
}

/// Bambu's `Plater::get_empty_cells`: the centres of a grid of `step` cells
/// over `area`, centred, column by column.
fn grid_cells(step: [f64; 2], area: ([f64; 2], [f64; 2])) -> Vec<[f64; 2]> {
    let (w, h) = (area.1[0] - area.0[0], area.1[1] - area.0[1]);
    if step[0] <= 0.0 || step[1] <= 0.0 || w < step[0] || h < step[1] {
        return Vec::new();
    }
    let cols = (w / step[0]).floor() as usize;
    let rows = (h / step[1]).floor() as usize;
    let start_x = area.0[0] + (w - cols as f64 * step[0]) / 2.0 + step[0] / 2.0;
    let start_y = area.0[1] + (h - rows as f64 * step[1]) / 2.0 + step[1] / 2.0;
    let mut cells = Vec::with_capacity(cols * rows);
    for i in 0..cols {
        let x = start_x + i as f64 * step[0];
        for j in 0..rows {
            // Bambu keeps them as floats.
            cells.push([f64::from(x as f32), f64::from((start_y + j as f64 * step[1]) as f32)]);
        }
    }
    cells
}

/// Plans filling the bed with copies of `group[0]` (the selected object's
/// footprint, a convex hull in bed space); `group` is every instance of it
/// on the plate, `others` the footprints of the other objects on the bed
/// (and the prime tower). `params` are the arrange's.
#[must_use]
pub fn plan_fill_bed(group: &[Vec<[f64; 2]>], others: &[Vec<[f64; 2]>], params: &ArrangeParams) -> FillPlan {
    let Some(template) = group.first().filter(|t| t.len() >= 3) else {
        return FillPlan::Nest(0);
    };
    // Bambu's inflation with a set distance: `min_obj_distance / 2`.
    let r = (params.spacing / 2.0).max(0.0);
    let bed = (
        [params.bed_min[0] + params.edge, params.bed_min[1] + params.edge],
        [params.bed_max[0] - params.edge, params.bed_max[1] - params.edge],
    );
    let needed = needed_items(template, group.len(), others, (params.bed_min, params.bed_max), r);
    let (lo, hi) = bbox(template);
    // `get_extents(tmpl.poly).size() + 2 * inflation`, in floats as Bambu.
    let step = [
        f64::from((hi[0] - lo[0]) as f32 + 2.0 * r as f32),
        f64::from((hi[1] - lo[1]) as f32 + 2.0 * r as f32),
    ];
    let (bw, bh) = (bed.1[0] - bed.0[0], bed.1[1] - bed.0[1]);
    let cells_x = if step[0] > 0.0 { (bw / step[0]).floor() as i64 } else { 0 };
    let cells_y = if step[1] > 0.0 { (bh / step[1]).floor() as i64 } else { 0 };
    if cells_x * cells_y <= GRID_MIN_CAPACITY {
        return FillPlan::Nest(needed);
    }
    let occupied: Vec<([f64; 2], [f64; 2])> =
        others.iter().chain(group).filter(|o| !o.is_empty()).map(|o| bbox(o)).collect();
    let (hx, hy) = (step[0] / 2.0, step[1] / 2.0);
    const EPS: f64 = 1e-4;
    let free = grid_cells(step, bed).into_iter().filter(|c| {
        let (clo, chi) = ([c[0] - hx, c[1] - hy], [c[0] + hx, c[1] + hy]);
        !occupied.iter().any(|(lo, hi)| {
            let ix = chi[0].min(hi[0]) - clo[0].max(lo[0]);
            let iy = chi[1].min(hi[1]) - clo[1].max(lo[1]);
            ix > EPS && iy > EPS
        })
    });
    FillPlan::Grid(free.take(needed).collect())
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

    #[test]
    fn small_cubes_take_the_grid() {
        // 20 mm cubes: cells of 26 mm, 9 x 9 = 81 > 50.
        let plan = plan_fill_bed(&[square([128.0, 128.0], 10.0)], &[], &a1());
        let FillPlan::Grid(cells) = plan else { panic!("{plan:?}") };
        // 81 cells, the one under the template taken: 80; Bambu's estimate
        // (65536 - 676) / 676 = 95 does not limit it.
        assert_eq!(cells.len(), 80);
        // Column by column from the front left, the grid centred: pad 11.
        assert!((cells[0][0] - 24.0).abs() < 1e-3 && (cells[0][1] - 24.0).abs() < 1e-3, "{:?}", cells[0]);
        assert!((cells[1][1] - 50.0).abs() < 1e-3 && (cells[1][0] - 24.0).abs() < 1e-3);
        // No cell over the template.
        assert!(!cells.iter().any(|c| (c[0] - 128.0).abs() < 13.0 && (c[1] - 128.0).abs() < 13.0));
    }

    #[test]
    fn big_parts_go_through_the_arrange() {
        // 60 x 30: cells of 66 x 36 → 3 x 7 = 21, not over 50.
        let tpl = vec![[98.0, 113.0], [158.0, 113.0], [158.0, 143.0], [98.0, 143.0]];
        let plan = plan_fill_bed(&[tpl], &[], &a1());
        // (65536 - 66*36) / (66*36) = 26.6 → 26.
        assert_eq!(plan, FillPlan::Nest(26));
    }

    #[test]
    fn others_take_room() {
        let others = vec![square([30.0, 30.0], 25.0)];
        let FillPlan::Grid(cells) = plan_fill_bed(&[square([128.0, 128.0], 10.0)], &others, &a1()) else {
            panic!()
        };
        for c in &cells {
            assert!(!(c[0] - 13.0 < 55.0 && c[1] - 13.0 < 55.0), "{c:?} overlaps the other object");
        }
    }
}
