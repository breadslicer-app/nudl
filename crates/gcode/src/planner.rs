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
    /// The classic jerk in force for this move, mm/s.
    pub jerk: f64,
    /// The move as commanded (dX, dY, dZ, dE; feed; acceleration), for
    /// [`plan_bambu`].
    pub d4: [f64; 4],
    pub cmd_feed: f64,
    pub cmd_accel: f64,
    /// An arc (`G2`/`G3`): its centre's offset from the start (I, J), mm,
    /// and whether it turns counter-clockwise. `len` is then its length.
    pub arc: Option<(f64, f64, bool)>,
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
    /// Travel moves' (no extrusion) acceleration limit: the extruding one
    /// on legacy Marlin, `machine_max_acceleration_travel` on Klipper.
    pub max_accel_travel: f64,
    pub jerk_xy: f64,
    /// Time moves as Bambu's estimator ([`plan_bambu`]) with these limits;
    /// `None`: nudl's own planner ([`plan`]), which the A1 and A1 mini keep.
    pub bambu: Option<AxisLimits>,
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
                jerk: self.jerk_xy,
                d4: [dx, dy, dz, de],
                cmd_feed: feed,
                cmd_accel: accel,
                arc: None,
            };
        }
        let mut f = feed;
        if xy > 1e-9 {
            f = f.min(self.max_speed_xy * len / xy);
        }
        let mut a = accel.min(if de == 0.0 { self.max_accel_travel } else { self.max_accel_xy });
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
            jerk: self.jerk_xy,
            d4: [dx, dy, dz, de],
            cmd_feed: feed,
            cmd_accel: accel,
            arc: None,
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
/// Times (s) of `blocks` with the machine's planner: Bambu's estimator
/// when `limits.bambu` says so, else nudl's own ([`plan`]).
pub(crate) fn plan_blocks(blocks: &[Block], limits: &Limits, times: &mut Vec<f64>, scratch: &mut Vec<f64>) {
    let Some(ax) = &limits.bambu else {
        plan(blocks, times, scratch);
        return;
    };
    let moves: Vec<Move4> = blocks
        .iter()
        .map(|b| {
            let mut d = b.d4;
            let xyz = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            // An arc is timed along its length, in its chord's direction.
            if xyz > 1e-9 && (b.len - xyz).abs() > 1e-9 {
                let k = b.len / xyz;
                for v in &mut d[..3] {
                    *v *= k;
                }
            }
            let arc = b.arc.and_then(|(i, j, ccw)| {
                let r = i.hypot(j);
                let len_xy = (b.len * b.len - b.d4[2] * b.d4[2]).max(0.0).sqrt();
                if r < 1e-9 || xyz < 1e-9 {
                    return None;
                }
                // The chord from the start: its direction is the move's, its
                // length 2r sin(theta / 2).
                let chord = 2.0 * r * (len_xy / (2.0 * r)).min(std::f64::consts::PI).sin().abs();
                let xy = b.d4[0].hypot(b.d4[1]).max(1e-12);
                let (ex, ey) = (b.d4[0] / xy * chord, b.d4[1] / xy * chord);
                let tangent = |cx: f64, cy: f64| {
                    let n = cx.hypot(cy).max(1e-12);
                    let (ux, uy) = (cx / n, cy / n);
                    if ccw { [uy, -ux] } else { [-uy, ux] }
                };
                Some(ArcGeo {
                    len: len_xy,
                    radius: r,
                    start: tangent(i, j),
                    end: tangent(i - ex, j - ey),
                })
            });
            Move4 {
                d,
                feed: b.cmd_feed,
                accel: b.cmd_accel,
                jerk_xy: b.jerk,
                arc,
            }
        })
        .collect();
    plan_bambu(&moves, ax, times);
}

/// The junction into each block is limited by that block's jerk.
pub(crate) fn plan(blocks: &[Block], times: &mut Vec<f64>, scratch: &mut Vec<f64>) {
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
            (c.jerk / du).min(cap)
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
            max_accel_travel: 12_000.0,
            jerk_xy: 9.0,
            bambu: None,
        }
    }

    #[test]
    fn long_straight_move_is_cruise_plus_ramps() {
        let b = lim().block(100.0, 0.0, 0.0, 0.0, 100.0, 1000.0);
        let (mut t, mut s) = (Vec::new(), Vec::new());
        plan(&[b], &mut t, &mut s);
        // 5 mm to accelerate, 5 to stop, 90 at 100 mm/s: 0.1 + 0.1 + 0.9.
        assert!((t[0] - 1.1).abs() < 1e-9, "{}", t[0]);
    }

    #[test]
    fn short_move_never_reaches_cruise() {
        let b = lim().block(1.0, 0.0, 0.0, 0.0, 100.0, 1000.0);
        let (mut t, mut s) = (Vec::new(), Vec::new());
        plan(&[b], &mut t, &mut s);
        // Triangle: 2 * sqrt(L / a).
        assert!((t[0] - 2.0 * (1.0f64 / 1000.0).sqrt()).abs() < 1e-9);
    }

    #[test]
    fn collinear_moves_flow_through_the_junction() {
        let l = lim();
        let a = l.block(50.0, 0.0, 0.0, 0.0, 100.0, 1000.0);
        let (mut t, mut s) = (Vec::new(), Vec::new());
        plan(&[a, a], &mut t, &mut s);
        assert!((t[0] + t[1] - 1.1).abs() < 1e-9);
        // A right angle forces a slow corner: slower than straight.
        let b = l.block(0.0, 50.0, 0.0, 0.0, 100.0, 1000.0);
        plan(&[a, b], &mut t, &mut s);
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

/// Per-axis machine limits (X, Y, Z, E) for [`plan_bambu`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AxisLimits {
    pub max_feed: [f64; 4],
    pub max_accel: [f64; 4],
    /// Jerk of Z and E (X and Y come with each move: `M205` changes them).
    pub jerk_ze: [f64; 2],
    /// `machine_max_acceleration_extruding` / `_travel` / `_retracting`.
    pub max_extruding: f64,
    pub max_travel: f64,
    pub retract: f64,
}

/// One move for [`plan_bambu`], as commanded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Move4 {
    /// dX, dY, dZ, dE, mm.
    pub d: [f64; 4],
    /// Commanded feed, mm/s.
    pub feed: f64,
    /// Acceleration in force (`M204`), mm/s².
    pub accel: f64,
    /// Jerk of X and Y in force (`M205 X`), mm/s.
    pub jerk_xy: f64,
    /// An arc: Bambu times it as one block (`process_G2_G3`).
    pub arc: Option<ArcGeo>,
}

/// An arc move's geometry for [`plan_bambu`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ArcGeo {
    /// Length in XY, mm.
    pub len: f64,
    pub radius: f64,
    /// Unit tangents at the start and the end.
    pub start: [f64; 2],
    pub end: [f64; 2],
}

#[derive(Clone, Copy, Debug, Default)]
struct TimeBlock {
    distance: f64,
    accel: f64,
    entry: f64,
    cruise: f64,
    exit: f64,
    max_entry: f64,
    safe: f64,
    nominal_length: bool,
}

fn max_allowable_speed(accel: f64, target: f64, distance: f64) -> f64 {
    (target * target - 2.0 * accel * distance).max(0.0).sqrt()
}

impl TimeBlock {
    /// Bambu's `calculate_trapezoid` and `time`.
    fn time(&self) -> f64 {
        let a = self.accel;
        let est = |v0: f64, v1: f64, acc: f64| if acc == 0.0 { 0.0 } else { (v1 * v1 - v0 * v0) / (2.0 * acc) };
        let mut cruise_v = self.cruise;
        let mut acc_d = est(self.entry, self.cruise, a).max(0.0);
        let dec_d = est(self.cruise, self.exit, -a).max(0.0);
        let mut cruise_d = self.distance - acc_d - dec_d;
        if cruise_d < 0.0 {
            let inter = if a == 0.0 {
                0.0
            } else {
                (2.0 * a * self.distance - self.entry * self.entry + self.exit * self.exit) / (4.0 * a)
            };
            acc_d = inter.clamp(0.0, self.distance);
            cruise_d = 0.0;
            cruise_v = (self.entry * self.entry + 2.0 * a * acc_d).max(0.0).sqrt();
        }
        let speed = |v0: f64, d: f64, acc: f64| (v0 * v0 + 2.0 * acc * d).max(0.0).sqrt();
        let acc_t = if a != 0.0 { (speed(self.entry, acc_d, a) - self.entry) / a } else { 0.0 };
        let cruise_t = if cruise_v != 0.0 { cruise_d / cruise_v } else { 0.0 };
        let dec_dist = self.distance - (acc_d + cruise_d);
        let dec_t = if a != 0.0 { (speed(cruise_v, dec_dist, -a) - cruise_v) / -a } else { 0.0 };
        acc_t + cruise_t + dec_t
    }
}

/// Times (s) of a chain of moves as Bambu Studio's `GCodeProcessor` times
/// them (`process_G1`, `calculate_time`): the cruise feed capped per axis
/// and by the centripetal acceleration on gentle turns, accelerations
/// clamped per axis, classic jerk checked per axis at each junction with
/// safe start and stop speeds, then its forward pass, reverse pass and
/// trapezoids. Starts from rest; the last move ends at its safe speed.
// A line-by-line port: per-axis loops over parallel arrays, as Bambu's.
#[allow(clippy::needless_range_loop, clippy::too_many_lines)]
pub(crate) fn plan_bambu(moves: &[Move4], lim: &AxisLimits, times: &mut Vec<f64>) {
    times.clear();
    let mut blocks: Vec<TimeBlock> = Vec::with_capacity(moves.len());
    // Feedrate, safe feedrate, axis feedrates and direction of the last move.
    let mut prev: Option<(f64, f64, [f64; 4], [f64; 3])> = None;
    let mut index = Vec::with_capacity(moves.len());
    for m in moves {
        if let Some(arc) = m.arc {
            let d = m.d;
            let distance = arc.len.hypot(d[2]);
            if distance <= 0.0 {
                index.push(usize::MAX);
                continue;
            }
            let travel = d[3] == 0.0;
            let inv = 1.0 / distance;
            let print_acc = if lim.max_extruding > 0.0 { m.accel.min(lim.max_extruding) } else { m.accel };
            let mut feed = m.feed.min((print_acc * arc.radius).sqrt() / (arc.len * inv));
            // X and Y take the resultant speed; Bambu leaves E's from the
            // move before.
            let pe = prev.map_or(0.0, |p| p.2[3]);
            let mut axis = [feed * arc.len * inv, feed * arc.len * inv, feed * d[2] * inv, pe];
            let mut factor: f64 = 1.0;
            for a in 0..4 {
                if axis[a].abs() != 0.0 && lim.max_feed[a] != 0.0 {
                    factor = factor.min(lim.max_feed[a] / axis[a].abs());
                }
            }
            feed *= factor;
            if factor < 1.0 {
                for v in &mut axis {
                    *v *= factor;
                }
            }
            let accel = if travel {
                if lim.max_travel > 0.0 { m.accel.min(lim.max_travel) } else { m.accel }
            } else {
                print_acc
            };
            let mut acc_factor: f64 = 1.0;
            for (a, share) in [(0, arc.len * inv), (1, arc.len * inv), (2, d[2].abs() * inv)] {
                let axis_acc = accel * share;
                if axis_acc != 0.0 && lim.max_accel[a] != 0.0 && axis_acc > lim.max_accel[a] {
                    acc_factor = acc_factor.min(lim.max_accel[a] / axis_acc);
                }
            }
            let jerk = [m.jerk_xy, m.jerk_xy, lim.jerk_ze[0], lim.jerk_ze[1]];
            // Bambu does not reset the safe speed for an arc: the last move's.
            let mut safe = prev.map_or(feed, |p| p.1);
            for a in 0..4 {
                if axis[a].abs() > jerk[a] {
                    safe = safe.min(jerk[a]);
                }
            }
            let mut vmax = safe;
            if let Some((pfeed, psafe, _, pdir)) = prev
                && !blocks.is_empty()
                && pfeed > 0.0001
            {
                vmax = pfeed.min(feed);
                let n = (pdir[0] * pdir[0] + pdir[1] * pdir[1] + pdir[2] * pdir[2]).sqrt();
                let exit = if n > 0.0 { [pdir[0] / n, pdir[1] / n, pdir[2] / n] } else { [0.0; 3] };
                let enter = [arc.start[0], arc.start[1], 0.0];
                let mut k_min = 10000.0f64;
                let mut limited = false;
                for i in 0..3 {
                    let jv = (enter[i] - exit[i]).abs();
                    if jv > 0.0 {
                        limited = true;
                        k_min = k_min.min(jerk[i] / jv);
                    }
                }
                if limited {
                    vmax = k_min;
                }
                let threshold = vmax * 0.99;
                if psafe > threshold && safe > threshold {
                    vmax = safe;
                }
            }
            let allowable = max_allowable_speed(-accel, safe, distance);
            index.push(blocks.len());
            blocks.push(TimeBlock {
                distance,
                accel: accel * acc_factor,
                entry: vmax.min(allowable),
                cruise: feed,
                exit: safe,
                max_entry: vmax,
                safe,
                nominal_length: feed <= allowable,
            });
            prev = Some((feed, safe, axis, [arc.end[0], arc.end[1], 0.0]));
            continue;
        }
        let d = m.d;
        let xyz = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let extrude_only = xyz == 0.0 && d[3] != 0.0;
        let distance = if xyz > 0.0 { xyz } else { d[3].abs() };
        if distance <= 0.0 {
            index.push(usize::MAX);
            continue;
        }
        let travel = d[3] == 0.0;
        let inv = 1.0 / distance;
        let dir = if extrude_only { [0.0; 3] } else { [d[0] / xyz, d[1] / xyz, d[2] / xyz] };
        // The acceleration in force (as `set_acceleration` clamps it) for this
        // kind of move: travel, retraction or printing.
        let print_acc = if lim.max_extruding > 0.0 { m.accel.min(lim.max_extruding) } else { m.accel };
        let mut accel = if travel {
            if lim.max_travel > 0.0 { m.accel.min(lim.max_travel) } else { m.accel }
        } else if extrude_only {
            lim.retract
        } else {
            print_acc
        };
        let mut feed = m.feed;
        if let Some((_, _, _, pd)) = prev
            && (pd[0] != 0.0 || pd[1] != 0.0)
            && (dir[0] != 0.0 || dir[1] != 0.0)
            && !extrude_only
        {
            let n1 = pd[0].hypot(pd[1]);
            let n2 = dir[0].hypot(dir[1]);
            let (v1, v2) = ([pd[0] / n1, pd[1] / n1], [dir[0] / n2, dir[1] / n2]);
            let nd = (v2[0] - v1[0]).hypot(v2[1] - v1[1]);
            if nd < 0.5 && nd > 0.00001 {
                let angle = (v1[0] * v2[1] - v1[1] * v2[0]).atan2(v1[0] * v2[0] + v1[1] * v2[1]);
                let sin_half = ((1.0 - angle.cos()) * 0.5).sqrt();
                let r = d[0].hypot(d[1]) * 0.5 / sin_half;
                feed = feed.min((accel * r).sqrt());
            }
        }
        let mut axis = [0.0; 4];
        let mut factor: f64 = 1.0;
        for a in 0..4 {
            axis[a] = feed * d[a] * inv;
            let abs = axis[a].abs();
            if abs != 0.0 && lim.max_feed[a] != 0.0 {
                factor = factor.min(lim.max_feed[a] / abs);
            }
        }
        feed *= factor;
        if factor < 1.0 {
            for v in &mut axis {
                *v *= factor;
            }
        }
        for a in 0..4 {
            let share = d[a].abs() * inv;
            if share > 0.0 && accel * share > lim.max_accel[a] {
                accel = lim.max_accel[a] / share;
            }
        }
        let jerk = [m.jerk_xy, m.jerk_xy, lim.jerk_ze[0], lim.jerk_ze[1]];
        let mut safe = feed;
        for a in 0..4 {
            if axis[a].abs() > jerk[a] {
                safe = safe.min(jerk[a]);
            }
        }
        let mut vmax = safe;
        if let Some((pfeed, psafe, _, pdir)) = prev
            && !blocks.is_empty()
            && pfeed > 0.0001
        {
            // `process_G1`: the junction is limited per axis by the jerk over
            // the change of the unit directions, whatever the speeds.
            vmax = pfeed.min(feed);
            let n = (pdir[0] * pdir[0] + pdir[1] * pdir[1] + pdir[2] * pdir[2]).sqrt();
            let exit = if n > 0.0 { [pdir[0] / n, pdir[1] / n, pdir[2] / n] } else { [0.0; 3] };
            let mut k_min = 10000.0f64;
            let mut limited = false;
            for i in 0..3 {
                let jv = (dir[i] - exit[i]).abs();
                if jv > 0.0 {
                    limited = true;
                    k_min = k_min.min(jerk[i] / jv);
                }
            }
            if limited {
                vmax = k_min;
            }
            let threshold = vmax * 0.99;
            if psafe > threshold && safe > threshold {
                vmax = safe;
            }
        }
        let allowable = max_allowable_speed(-accel, safe, distance);
        index.push(blocks.len());
        blocks.push(TimeBlock {
            distance,
            accel,
            entry: vmax.min(allowable),
            cruise: feed,
            exit: safe,
            max_entry: vmax,
            safe,
            nominal_length: feed <= allowable,
        });
        prev = Some((feed, safe, axis, dir));
    }
    // Forward pass.
    for i in 0..blocks.len().saturating_sub(1) {
        let (p, c) = (blocks[i], blocks[i + 1]);
        if !p.nominal_length && p.entry < c.entry {
            blocks[i + 1].entry = c.entry.min(max_allowable_speed(-p.accel, p.entry, p.distance));
        }
    }
    // Reverse pass.
    for i in (1..blocks.len()).rev() {
        let next = blocks[i];
        let c = &mut blocks[i - 1];
        if c.entry != c.max_entry {
            c.entry = if !c.nominal_length && c.max_entry > next.entry {
                c.max_entry.min(max_allowable_speed(-c.accel, next.entry, c.distance))
            } else {
                c.max_entry
            };
        }
    }
    let n = blocks.len();
    for i in 0..n {
        blocks[i].exit = if i + 1 < n { blocks[i + 1].entry } else { blocks[i].safe };
    }
    times.extend(index.iter().map(|&i| if i == usize::MAX { 0.0 } else { blocks[i].time() }));
}

#[cfg(test)]
mod bambu_tests {
    use super::*;

    #[test]
    fn straight_line_from_rest() {
        let lim = AxisLimits {
            max_feed: [500.0, 500.0, 10.0, 60.0],
            max_accel: [500.0, 500.0, 100.0, 5000.0],
            jerk_ze: [0.4, 5.0],
            max_extruding: 500.0,
            max_travel: 500.0,
            retract: 1000.0,
        };
        let m = Move4 {
            d: [100.0, 0.0, 0.0, 0.0],
            feed: 100.0,
            accel: 500.0,
            jerk_xy: 8.0,
            arc: None,
        };
        let mut t = Vec::new();
        plan_bambu(&[m], &lim, &mut t);
        // Starts at the jerk (8 mm/s) and ends at it.
        let ramp = (100.0f64 * 100.0 - 64.0) / 1000.0;
        let want = 2.0 * (100.0 - 8.0) / 500.0 + (100.0 - 2.0 * ramp) / 100.0;
        assert!((t[0] - want).abs() < 1e-9, "{} vs {want}", t[0]);
    }
}
