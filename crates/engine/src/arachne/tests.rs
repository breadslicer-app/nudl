use nudl_geom::{ExPolygon, point_mm};
use nudl_profile::{BedType, PrintConfig, RawConfig};

use super::*;
use crate::perimeters::{LayerWidths, Neighbours};

fn cfg() -> PrintConfig {
    let mut raw: RawConfig = nudl_profile::bundled::a1_standard_pla().expect("bundled").merged();
    raw.set("wall_generator", serde_json::Value::String("arachne".into()));
    PrintConfig::from_raw(&raw, BedType::CoolPlate).expect("bundled profile")
}

fn poly(pts: &[(f64, f64)]) -> ExPolygon {
    ExPolygon {
        contour: pts.iter().map(|&(x, y)| point_mm(x, y)).collect(),
        holes: Vec::new(),
    }
}

fn walls_of(island: &ExPolygon) -> IslandWalls {
    let cfg = cfg();
    let w = LayerWidths::for_layer(&cfg, false);
    let upper = vec![island.contour.clone()];
    let lower = upper.clone();
    let nb = Neighbours {
        upper: Some(&upper),
        lower: Some(&lower),
    };
    island_walls(island, 0.2, &w, &cfg, nb, false).expect("arachne builds")
}

#[test]
fn a_rectangle_gets_two_closed_walls_and_infill() {
    let w = walls_of(&poly(&[(0.0, 0.0), (20.0, 0.0), (20.0, 10.0), (0.0, 10.0)]));
    let closed: Vec<&ArachneWall> = w.arachne.iter().filter(|a| a.closed).collect();
    assert_eq!(closed.len(), 2, "{:?}", w.arachne.iter().map(|a| (a.inset, a.closed)).collect::<Vec<_>>());
    // Inner wall first (inner/outer order).
    assert_eq!(w.arachne[0].inset, 1);
    assert_eq!(w.arachne[w.arachne.len() - 1].inset, 0);
    assert!(!w.fill_base.is_empty());
    // The outer wall's centreline sits half an outer width inside, as classic.
    let outer = &w.arachne[w.arachne.len() - 1];
    let min_x = outer.points.iter().map(|p| p.x).min().unwrap();
    assert!((min_x - 210_000).abs() < 2_000, "{min_x}");
}

#[test]
fn a_thin_strip_is_one_odd_line() {
    let w = walls_of(&poly(&[(0.0, 0.0), (20.0, 0.0), (20.0, 0.3), (0.0, 0.3)]));
    assert!(w.fill_base.is_empty());
    let odd: Vec<&ArachneWall> = w.arachne.iter().filter(|a| !a.closed).collect();
    assert_eq!(odd.len(), 1, "{:?}", w.arachne.iter().map(|a| (a.inset, a.closed, a.points.len())).collect::<Vec<_>>());
    // Widened to the minimum bead width (85% of the nozzle).
    assert!(odd[0].spacings.iter().all(|&s| s >= 330_000), "{:?}", odd[0].spacings);
}

#[test]
fn a_wedge_gets_variable_width_lines() {
    let w = walls_of(&poly(&[(-0.1, 0.0), (0.1, 0.0), (1.5, 40.0), (-1.5, 40.0)]));
    let widths: Vec<i64> = w.arachne.iter().flat_map(|a| a.spacings.iter().copied()).collect();
    let (lo, hi) = (*widths.iter().min().unwrap(), *widths.iter().max().unwrap());
    assert!(hi - lo > 100_000, "{lo}..{hi}");
    let paths = wall_paths(&w.arachne, 0.2, &|p, _| p.clone());
    assert!(paths.len() > w.arachne.len());
    let total: usize = paths.iter().map(|p| p.points.len()).sum();
    assert!(total > 10);
}

#[test]
fn split_by_width_keeps_constant_runs_together() {
    let pts = [P::new(0, 0), P::new(1_000_000, 0), P::new(2_000_000, 0), P::new(3_000_000, 0)];
    let sps = [400_000, 400_000, 400_000, 500_000];
    let out = split_by_width(&pts, &sps, 0.2);
    // One path for the first two segments, then the 0.1 mm change cut in
    // two steps of at most 0.05 mm.
    assert_eq!(out.len(), 3, "{out:?}");
    assert_eq!(out[0].0.len(), 3);
}

/// Deterministic pseudo-random numbers (xorshift).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % 1_000_000) as f64 / 1_000_000.0
    }
}

fn star(rng: &mut Rng, cx: f64, cy: f64, r0: f64, r1: f64, n: usize, ccw: bool) -> Vec<nudl_geom::Point> {
    let mut pts: Vec<nudl_geom::Point> = (0..n)
        .map(|i| {
            let a = std::f64::consts::TAU * i as f64 / n as f64;
            let r = r0 + (r1 - r0) * rng.next();
            point_mm(cx + r * a.cos(), cy + r * a.sin())
        })
        .collect();
    if !ccw {
        pts.reverse();
    }
    pts
}

#[test]
fn random_islands_never_panic_and_get_walls() {
    let cfg = cfg();
    let w = LayerWidths::for_layer(&cfg, false);
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    for case in 0..60 {
        let n = 5 + (rng.next() * 60.0) as usize;
        let r1 = 0.6 + rng.next() * 12.0;
        let r0 = r1 * (0.05 + 0.8 * rng.next());
        let mut island = ExPolygon {
            contour: star(&mut rng, 100.0, 100.0, r0, r1, n, true),
            holes: Vec::new(),
        };
        if case % 3 == 0 && r0 > 2.0 {
            island.holes.push(star(&mut rng, 100.0, 100.0, r0 * 0.2, r0 * 0.6, 7, false));
        }
        let paths = vec![island.contour.clone()];
        let nb = Neighbours {
            upper: Some(&paths),
            lower: Some(&paths),
        };
        // Must terminate without panicking; most shapes get walls.
        if let Some(walls) = island_walls(&island, 0.2, &w, &cfg, nb, false) {
            for a in &walls.arachne {
                assert_eq!(a.points.len(), a.spacings.len());
                assert!(a.spacings.iter().all(|&s| (0..3_000_000).contains(&s)), "case {case}: {:?}", a.spacings);
            }
            let _ = wall_paths(&walls.arachne, 0.2, &|p, _| p.clone());
        }
    }
}
