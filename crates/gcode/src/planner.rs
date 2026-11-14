//! Print time estimate: a firmware-like motion planner over a chain of moves.
//!
//! Each move gets a trapezoidal speed profile (accelerate, cruise, decelerate)
//! with its own acceleration. Junction speeds between moves follow the
//! classic-jerk rule (the velocity change at a corner is at most the jerk), and
//! a backward and a forward pass make every junction reachable within the
//! accelerations, as Marlin's planner does. The chain starts and ends at rest.

/// One move as the planner sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Block {
    /// Length, mm (XYZ distance, or |E| for an extruder-only move).
    pub len: f64,
    /// Target speed, mm/s, already limited by the machine.
    pub feed: f64,
    /// Acceleration, mm/s².
    pub accel: f64,
    /// Unit XY direction; zero for moves without XY motion.
    pub dir: [f64; 2],
}

/// Machine limits used to clamp moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Limits {
    pub max_speed_xy: f64,
    pub max_speed_z: f64,
    pub max_speed_e: f64,
    pub max_accel_xy: f64,
    pub max_accel_z: f64,
    pub accel_retract: f64,
    pub jerk_xy: f64,
}

impl Limits {
    /// A block for a move of `dx, dy, dz` (mm) with extruder move `de`, at
    /// `feed` mm/s and `accel` mm/s².
    pub(crate) fn block(&self, dx: f64, dy: f64, dz: f64, de: f64, feed: f64, accel: f64) -> Block {
        let xy = dx.hypot(dy);
        let len = (xy * xy + dz * dz).sqrt();
        if len < 1e-9 {
            // Extruder only (retract / unretract).
            return Block {
                len: de.abs(),
                feed: feed.min(self.max_speed_e),
                accel: self.accel_retract,
                dir: [0.0, 0.0],
            };
        }
        let mut f = feed;
        if xy > 1e-9 {
            f = f.min(self.max_speed_xy * len / xy);
        }
        let mut a = accel.min(self.max_accel_xy);
        if dz.abs() > 1e-9 {
            f = f.min(self.max_speed_z * len / dz.abs());
            a = a.min(self.max_accel_z * len / dz.abs());
        }
        let dir = if xy > 1e-9 { [dx / xy, dy / xy] } else { [0.0, 0.0] };
        Block {
            len,
            feed: f.max(1e-3),
            accel: a.max(1.0),
            dir,
        }
    }
}

/// Time of one block from `v0` to `v1` (mm/s).
fn trapezoid(b: &Block, v0: f64, v1: f64) -> f64 {
    let a = b.accel;
    let vc = b.feed;
    let d_acc = (vc * vc - v0 * v0) / (2.0 * a);
    let d_dec = (vc * vc - v1 * v1) / (2.0 * a);
    if d_acc + d_dec <= b.len {
        (vc - v0) / a + (vc - v1) / a + (b.len - d_acc - d_dec) / vc
    } else {
        let vp = ((2.0 * a * b.len + v0 * v0 + v1 * v1) / 2.0).sqrt().max(v0.max(v1));
        (vp - v0) / a + (vp - v1) / a
    }
}

/// Times (s) of each block of a chain that starts and ends at rest.
/// `scratch` is reused between calls to avoid allocations.
pub(crate) fn plan(blocks: &[Block], jerk: f64, times: &mut Vec<f64>, scratch: &mut Vec<f64>) {
    times.clear();
    let n = blocks.len();
    if n == 0 {
        return;
    }
    // v[i]: speed at the start of block i; v[n]: end of chain.
    scratch.clear();
    scratch.resize(n + 1, 0.0);
    let v = scratch;
    for i in 1..n {
        let (p, c) = (&blocks[i - 1], &blocks[i]);
        let cap = p.feed.min(c.feed);
        let du = (p.dir[0] - c.dir[0]).hypot(p.dir[1] - c.dir[1]);
        let both_xy = p.dir != [0.0, 0.0] && c.dir != [0.0, 0.0];
        v[i] = if !both_xy {
            0.0
        } else if du < 1e-9 {
            cap
        } else {
            (jerk / du).min(cap)
        };
    }
    v[0] = 0.0;
    v[n] = 0.0;
    for i in (0..n).rev() {
        let b = &blocks[i];
        let reach = (v[i + 1] * v[i + 1] + 2.0 * b.accel * b.len).sqrt();
        if v[i] > reach {
            v[i] = reach;
        }
    }
    for i in 0..n {
        let b = &blocks[i];
        let reach = (v[i] * v[i] + 2.0 * b.accel * b.len).sqrt();
        if v[i + 1] > reach {
            v[i + 1] = reach;
        }
    }
    times.extend((0..n).map(|i| trapezoid(&blocks[i], v[i], v[i + 1])));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lim() -> Limits {
        Limits {
            max_speed_xy: 500.0,
            max_speed_z: 30.0,
            max_speed_e: 30.0,
            max_accel_xy: 12_000.0,
            max_accel_z: 1_500.0,
            accel_retract: 5_000.0,
            jerk_xy: 9.0,
        }
    }

    #[test]
    fn long_straight_move_is_cruise_plus_ramps() {
        let b = lim().block(100.0, 0.0, 0.0, 0.0, 100.0, 1000.0);
        let (mut t, mut s) = (Vec::new(), Vec::new());
        plan(&[b], 9.0, &mut t, &mut s);
        // 5 mm to accelerate, 5 to stop, 90 at 100 mm/s: 0.1 + 0.1 + 0.9.
        assert!((t[0] - 1.1).abs() < 1e-9, "{}", t[0]);
    }

    #[test]
    fn short_move_never_reaches_cruise() {
        let b = lim().block(1.0, 0.0, 0.0, 0.0, 100.0, 1000.0);
        let (mut t, mut s) = (Vec::new(), Vec::new());
        plan(&[b], 9.0, &mut t, &mut s);
        // Triangle: 2 * sqrt(L / a).
        assert!((t[0] - 2.0 * (1.0f64 / 1000.0).sqrt()).abs() < 1e-9);
    }

    #[test]
    fn collinear_moves_flow_through_the_junction() {
        let l = lim();
        let a = l.block(50.0, 0.0, 0.0, 0.0, 100.0, 1000.0);
        let (mut t, mut s) = (Vec::new(), Vec::new());
        plan(&[a, a], 9.0, &mut t, &mut s);
        assert!((t[0] + t[1] - 1.1).abs() < 1e-9);
        // A right angle forces a slow corner: slower than straight.
        let b = l.block(0.0, 50.0, 0.0, 0.0, 100.0, 1000.0);
        plan(&[a, b], 9.0, &mut t, &mut s);
        assert!(t[0] + t[1] > 1.1 + 0.05);
    }

    #[test]
    fn travel_is_capped_by_machine_speed() {
        let b = lim().block(300.0, 0.0, 0.0, 0.0, 700.0, 10_000.0);
        assert!((b.feed - 500.0).abs() < 1e-9);
        let r = lim().block(0.0, 0.0, 0.0, -0.8, 30.0, 10_000.0);
        assert!((r.len - 0.8).abs() < 1e-12 && (r.accel - 5000.0).abs() < 1e-9);
    }
}
