//! How many lines (beads) a wall of a given thickness gets, and how wide:
//! Bambu's (Cura's) beading strategies, as `BeadingStrategyFactory` chains
//! them: `Limited(OuterWallInset?(Widening(Redistribute(Distributed))))`.
//!
//! Each C++ decorator overrides some methods and inherits the others from
//! the `BeadingStrategy` base class, which computes them from the base
//! fields (copied from the innermost strategy). The functions below keep
//! that dispatch exactly: e.g. `getNonlinearThicknesses` of the outermost
//! (Limited) strategy is the base one, so it is always empty.

/// Width of the 0-width marker beads that trace the inner contour.
pub(super) const WALL_CONTOUR_MARKED_WIDTH: i64 = 0;

/// One beading: the line widths and the distances of their centrelines from
/// the outline, from the outer wall inwards (and back out to the far side).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Beading {
    pub(super) total_thickness: i64,
    pub(super) bead_widths: Vec<i64>,
    pub(super) toolpath_locations: Vec<i64>,
    pub(super) left_over: i64,
}

/// The chain of strategies, with every parameter of every link.
#[derive(Clone, Debug)]
pub(super) struct BeadingStrategy {
    // Base fields (copied from the Distributed strategy into every link).
    optimal_width: i64,
    wall_split_middle_threshold: f64,
    wall_add_middle_threshold: f64,
    default_transition_length: i64,
    transitioning_angle: f64,
    // Distributed.
    one_over_distribution_radius_squared: f32,
    // Redistribute.
    optimal_width_outer: i64,
    minimum_variable_line_ratio: f64,
    // Widening (print_thin_walls).
    widening: bool,
    min_input_width: i64,
    min_output_width: i64,
    // OuterWallInset (only when the outer wall offset is not 0).
    outer_wall_offset: i64,
    // Limited.
    max_bead_count: i64,
}

impl BeadingStrategy {
    /// `BeadingStrategyFactory::makeStrategy`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        preferred_bead_width_outer: i64,
        preferred_bead_width_inner: i64,
        preferred_transition_length: i64,
        transitioning_angle: f64,
        print_thin_walls: bool,
        min_bead_width: i64,
        min_feature_size: i64,
        wall_split_middle_threshold: f64,
        wall_add_middle_threshold: f64,
        max_bead_count: i64,
        outer_wall_offset: i64,
        inward_distributed_center_wall_count: i32,
    ) -> Self {
        let r = inward_distributed_center_wall_count;
        let one_over = if r >= 2 {
            1.0f32 / (r - 1) as f32 * 1.0f32 / (r - 1) as f32
        } else {
            1.0
        };
        Self {
            optimal_width: preferred_bead_width_inner,
            wall_split_middle_threshold,
            wall_add_middle_threshold,
            default_transition_length: preferred_transition_length,
            transitioning_angle,
            one_over_distribution_radius_squared: one_over,
            optimal_width_outer: preferred_bead_width_outer,
            minimum_variable_line_ratio: 0.5,
            widening: print_thin_walls,
            min_input_width: min_feature_size,
            min_output_width: min_bead_width,
            outer_wall_offset,
            max_bead_count,
        }
    }

    pub(super) fn transitioning_angle(&self) -> f64 {
        self.transitioning_angle
    }

    // ---- Base class methods, for a link whose own thickness functions are
    // given (the dynamic dispatch of the C++ base class).

    fn base_transition_thickness(&self, lower: i64, optimal: impl Fn(i64) -> i64) -> i64 {
        let lower_ideal = optimal(lower);
        let higher_ideal = optimal(lower + 1);
        let threshold = if lower % 2 == 1 {
            self.wall_split_middle_threshold
        } else {
            self.wall_add_middle_threshold
        };
        (lower_ideal as f64 + threshold * (higher_ideal - lower_ideal) as f64) as i64
    }

    fn base_transitioning_length(&self, lower: i64) -> i64 {
        if lower == 0 {
            10_000
        } else {
            self.default_transition_length
        }
    }

    fn base_anchor_pos(lower_optimum: i64, transition_point: i64, upper_optimum: i64) -> f32 {
        1.0 - (transition_point - lower_optimum) as f32 / (upper_optimum - lower_optimum) as f32
    }

    // ---- Distributed.

    fn dist_optimal_thickness(&self, n: i64) -> i64 {
        self.optimal_width * n
    }

    fn dist_transition_thickness(&self, lower: i64) -> i64 {
        self.base_transition_thickness(lower, |n| self.dist_optimal_thickness(n))
    }

    fn dist_anchor_pos(&self, lower: i64) -> f32 {
        Self::base_anchor_pos(
            self.dist_optimal_thickness(lower),
            self.dist_transition_thickness(lower),
            self.dist_optimal_thickness(lower + 1),
        )
    }

    fn dist_optimal_bead_count(&self, thickness: i64) -> i64 {
        let naive = thickness / self.optimal_width;
        let remainder = thickness - naive * self.optimal_width;
        let t = if naive % 2 == 1 {
            self.wall_split_middle_threshold
        } else {
            self.wall_add_middle_threshold
        };
        let minimum_line_width = (self.optimal_width as f64 * t) as i64;
        naive + i64::from(remainder >= minimum_line_width)
    }

    fn dist_compute(&self, thickness: i64, bead_count: i64) -> Beading {
        let mut ret = Beading {
            total_thickness: thickness,
            ..Beading::default()
        };
        if bead_count > 2 {
            let to_be_divided = thickness - bead_count * self.optimal_width;
            let middle = (bead_count - 1) as f32 / 2.0;
            let weight = |i: i64| -> f32 {
                let dev = i as f32 - middle;
                (1.0 - self.one_over_distribution_radius_squared * dev * dev).max(0.0)
            };
            let weights: Vec<f32> = (0..bead_count).map(weight).collect();
            let total: f32 = weights.iter().sum();
            let mut accumulated = 0i64;
            for i in 0..bead_count {
                let fraction = weights[i as usize] / total;
                let splitup = (to_be_divided as f32 * fraction) as i64;
                let width = if i == bead_count - 1 {
                    thickness - accumulated
                } else {
                    self.optimal_width + splitup
                };
                if i == 0 {
                    ret.toolpath_locations.push(width / 2);
                } else {
                    let prev = *ret.toolpath_locations.last().unwrap_or(&0);
                    let prev_w = *ret.bead_widths.last().unwrap_or(&0);
                    ret.toolpath_locations.push(prev + (prev_w + width) / 2);
                }
                ret.bead_widths.push(width);
                accumulated += width;
            }
            ret.left_over = 0;
        } else if bead_count == 2 {
            let outer = thickness / 2;
            ret.bead_widths = vec![outer, outer];
            ret.toolpath_locations = vec![outer / 2, thickness - outer / 2];
            ret.left_over = 0;
        } else if bead_count == 1 {
            ret.bead_widths = vec![thickness];
            ret.toolpath_locations = vec![thickness / 2];
            ret.left_over = 0;
        } else {
            ret.left_over = thickness;
        }
        ret
    }

    // ---- Redistribute.

    fn red_optimal_thickness(&self, n: i64) -> i64 {
        let inner = (n - 2).max(0);
        let outer = n - inner;
        self.dist_optimal_thickness(inner) + self.optimal_width_outer * outer
    }

    fn red_transition_thickness(&self, lower: i64) -> i64 {
        match lower {
            0 => (self.minimum_variable_line_ratio * self.optimal_width_outer as f64) as i64,
            1 => ((1.0 + self.wall_split_middle_threshold) * self.optimal_width_outer as f64) as i64,
            _ => self.dist_transition_thickness(lower - 2) + 2 * self.optimal_width_outer,
        }
    }

    fn red_optimal_bead_count(&self, thickness: i64) -> i64 {
        let w = self.optimal_width_outer as f64;
        if (thickness as f64) < self.minimum_variable_line_ratio * w {
            return 0;
        }
        if thickness <= 2 * self.optimal_width_outer {
            return if thickness as f64 > (1.0 + self.wall_split_middle_threshold) * w {
                2
            } else {
                1
            };
        }
        self.dist_optimal_bead_count(thickness - 2 * self.optimal_width_outer) + 2
    }

    fn red_compute(&self, thickness: i64, bead_count: i64) -> Beading {
        let mut ret = Beading::default();
        if bead_count == 0
            || (thickness as f64) < self.minimum_variable_line_ratio * self.optimal_width_outer as f64
        {
            ret.left_over = thickness;
            ret.total_thickness = thickness;
            return ret;
        }
        let inner_count = bead_count - 2;
        let inner_thickness = thickness - 2 * self.optimal_width_outer;
        if inner_count > 0 && inner_thickness > 0 {
            ret = self.dist_compute(inner_thickness, inner_count);
            for l in &mut ret.toolpath_locations {
                *l += self.optimal_width_outer;
            }
        }
        let outer = if bead_count > 2 {
            (thickness / 2).min(self.optimal_width_outer)
        } else {
            thickness / bead_count
        };
        ret.bead_widths.insert(0, outer);
        ret.toolpath_locations.insert(0, outer / 2);
        if bead_count > 1 {
            ret.bead_widths.push(outer);
            ret.toolpath_locations.push(thickness - outer / 2);
        }
        ret.total_thickness = thickness;
        ret.left_over = thickness - ret.bead_widths.iter().sum::<i64>();
        ret
    }

    // ---- Widening (or Redistribute when thin walls are off).

    fn wid_optimal_thickness(&self, n: i64) -> i64 {
        self.red_optimal_thickness(n)
    }

    fn wid_transition_thickness(&self, lower: i64) -> i64 {
        if self.widening && lower == 0 {
            self.min_input_width
        } else {
            self.red_transition_thickness(lower)
        }
    }

    fn wid_optimal_bead_count(&self, thickness: i64) -> i64 {
        if !self.widening {
            return self.red_optimal_bead_count(thickness);
        }
        if thickness < self.min_input_width {
            return 0;
        }
        let ret = self.red_optimal_bead_count(thickness);
        if ret < 1 { 1 } else { ret }
    }

    fn wid_compute(&self, thickness: i64, bead_count: i64) -> Beading {
        if self.widening && thickness < self.optimal_width {
            let mut ret = Beading {
                total_thickness: thickness,
                ..Beading::default()
            };
            if thickness >= self.min_input_width {
                ret.bead_widths.push(thickness.max(self.min_output_width));
                ret.toolpath_locations.push(thickness / 2);
            } else {
                ret.left_over = thickness;
            }
            return ret;
        }
        self.red_compute(thickness, bead_count)
    }

    // ---- OuterWallInset (or the link below when there is no offset).

    fn ins_optimal_thickness(&self, n: i64) -> i64 {
        self.wid_optimal_thickness(n)
    }

    fn ins_transition_thickness(&self, lower: i64) -> i64 {
        self.wid_transition_thickness(lower)
    }

    fn ins_optimal_bead_count(&self, thickness: i64) -> i64 {
        self.wid_optimal_bead_count(thickness)
    }

    fn ins_anchor_pos(&self, lower: i64) -> f32 {
        if self.outer_wall_offset == 0 {
            // Widening and Redistribute pass it down to Distributed.
            self.dist_anchor_pos(lower)
        } else {
            // OuterWallInset inherits the base method, over its own
            // (forwarded) thickness functions.
            Self::base_anchor_pos(
                self.ins_optimal_thickness(lower),
                self.ins_transition_thickness(lower),
                self.ins_optimal_thickness(lower + 1),
            )
        }
    }

    fn ins_compute(&self, thickness: i64, bead_count: i64) -> Beading {
        let mut ret = self.wid_compute(thickness, bead_count);
        if self.outer_wall_offset == 0 {
            return ret;
        }
        let count = ret.bead_widths.iter().filter(|w| **w > 0).count();
        if count < 2 {
            return ret;
        }
        ret.toolpath_locations[0] = (ret.toolpath_locations[0] + self.outer_wall_offset).min(thickness / 2);
        ret
    }

    // ---- Limited: the strategy the skeletal trapezoidation uses.

    pub(super) fn transition_thickness(&self, lower: i64) -> i64 {
        if lower < self.max_bead_count {
            return self.ins_transition_thickness(lower);
        }
        if lower == self.max_bead_count {
            return self.ins_optimal_thickness(lower + 1) - 10_000;
        }
        900_000_000
    }

    pub(super) fn optimal_bead_count(&self, thickness: i64) -> i64 {
        let parent = self.ins_optimal_bead_count(thickness);
        if parent <= self.max_bead_count {
            parent
        } else if parent == self.max_bead_count + 1 {
            if thickness < self.ins_optimal_thickness(self.max_bead_count + 1) - 10_000 {
                self.max_bead_count
            } else {
                self.max_bead_count + 1
            }
        } else {
            self.max_bead_count + 1
        }
    }

    pub(super) fn transitioning_length(&self, lower: i64) -> i64 {
        self.base_transitioning_length(lower)
    }

    pub(super) fn transition_anchor_pos(&self, lower: i64) -> f32 {
        self.ins_anchor_pos(lower)
    }

    pub(super) fn compute(&self, thickness: i64, bead_count: i64) -> Beading {
        let max = self.max_bead_count;
        if bead_count <= max {
            let mut ret = self.ins_compute(thickness, bead_count);
            let n = ret.toolpath_locations.len() as i64;
            if n % 2 == 0 && n == max && max >= 2 {
                let h = (max / 2 - 1) as usize;
                let loc = ret.toolpath_locations[h];
                let w = ret.bead_widths[h];
                ret.toolpath_locations.insert(h + 1, loc + w / 2);
                ret.bead_widths.insert(h + 1, WALL_CONTOUR_MARKED_WIDTH);
            }
            return ret;
        }
        let optimal = self.ins_optimal_thickness(max);
        let mut ret = self.ins_compute(optimal, max);
        let n = ret.toolpath_locations.len();
        ret.left_over += thickness - ret.total_thickness;
        ret.total_thickness = thickness;
        if n % 2 == 1 {
            ret.toolpath_locations[n / 2] = thickness / 2;
            ret.bead_widths[n / 2] = thickness - optimal;
        }
        for i in 0..n.div_ceil(2) {
            ret.toolpath_locations[n - 1 - i] = thickness - ret.toolpath_locations[i];
        }
        if max < 2 {
            return ret;
        }
        let h = (max / 2 - 1) as usize;
        let loc = ret.toolpath_locations[h];
        let w = ret.bead_widths[h];
        ret.toolpath_locations.insert(h + 1, loc + w / 2);
        ret.bead_widths.insert(h + 1, WALL_CONTOUR_MARKED_WIDTH);
        let opposite = n - h;
        if opposite < ret.toolpath_locations.len() {
            let loc = ret.toolpath_locations[opposite];
            let w = ret.bead_widths[opposite];
            ret.toolpath_locations.insert(opposite, loc - w / 2);
            ret.bead_widths.insert(opposite, WALL_CONTOUR_MARKED_WIDTH);
        }
        ret
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strat(walls: i64) -> BeadingStrategy {
        // The A1's 0.4 mm nozzle, 0.2 mm layers: spacings 0.377 / 0.407 mm.
        BeadingStrategy::new(
            377_080,
            407_080,
            400_000,
            10f64.to_radians(),
            true,
            340_000,
            100_000,
            0.5,
            0.75,
            2 * walls,
            0,
            1,
        )
    }

    #[test]
    fn a_thick_wall_gets_its_wall_count_and_a_contour_marker() {
        let s = strat(2);
        let n = s.optimal_bead_count(5_000_000);
        assert_eq!(n, 5);
        let b = s.compute(5_000_000, n);
        // 2 beads each side, the 0-width markers next to the innermost ones.
        assert_eq!(b.bead_widths.iter().filter(|w| **w == 0).count(), 2);
        assert_eq!(b.total_thickness, 5_000_000);
    }

    #[test]
    fn a_thin_wall_gets_one_widened_line() {
        let s = strat(2);
        assert_eq!(s.optimal_bead_count(200_000), 1);
        let b = s.compute(200_000, 1);
        assert_eq!(b.bead_widths, vec![340_000]);
        assert_eq!(s.optimal_bead_count(50_000), 0);
    }
}
