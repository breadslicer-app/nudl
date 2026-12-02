//! Several filaments on one plate: each filament's objects (or parts) are
//! sliced on their own, then their layers are laid together here, in the
//! order Bambu Studio prints them (`GCode/ToolOrdering.cpp`).
//!
//! Per layer, the filaments in use print one after the other, in the order
//! Bambu's `reorder_filaments_for_minimum_flush_volume` picks
//! (`ToolOrderUtils.cpp`, `solve_extruder_order_with_forcast`): every order
//! of this layer is tried together with every order of the next one, from
//! the filament the layer below ended with, and the order of the cheapest
//! pair wins (fewer changes break a tie). Two filaments on every layer thus
//! alternate 1,2 / 2,1 / 1,2..., one change per layer, as Bambu does.

use nudl_engine::{LayerToolpaths, SlicedPrint};

/// Applies a project's filament changes by height (Bambu's `ToolChange`
/// items, `CustomGCode::custom_tool_changes`): when the plate prints with a
/// single filament (`prints` has one entry, Bambu's `MultiAsSingle`), each
/// layer from a change's `z` up prints with that change's slot (0-based),
/// as `ToolOrdering::collect_extruders` overrides the extruder of every
/// layer with `print_z >= z`. With several filaments already, the changes
/// do not apply (Bambu ignores them too) and `prints` is returned as is.
#[must_use]
pub fn split_by_height(mut prints: Vec<(usize, SlicedPrint)>, changes: &[(f64, usize)]) -> Vec<(usize, SlicedPrint)> {
    const EPSILON: f64 = 1e-4;
    if prints.len() != 1 || changes.is_empty() {
        return prints;
    }
    let (base, mut print) = prints.remove(0);
    let layers = std::mem::take(&mut print.layers);
    let slot_of = |z: f64| {
        changes
            .iter()
            .take_while(|(cz, _)| *cz < z + EPSILON)
            .last()
            .map_or(base, |&(_, s)| s)
    };
    let mut slots: Vec<usize> = layers.iter().map(|l| slot_of(l.print_z)).collect();
    let mut used = slots.clone();
    used.sort_unstable();
    used.dedup();
    if used.len() == 1 {
        let mut p = print;
        p.layers = layers;
        return vec![(used[0], p)];
    }
    // One print per slot on the same layer grid: a layer belongs to its
    // slot's print and is empty in the others.
    let mut per_slot: Vec<(usize, SlicedPrint)> = used
        .iter()
        .map(|&s| {
            let mut p = print.clone();
            p.layers = Vec::with_capacity(layers.len());
            (s, p)
        })
        .collect();
    for (layer, slot) in layers.into_iter().zip(slots.drain(..)) {
        for (s, p) in &mut per_slot {
            if *s != slot {
                p.layers.push(LayerToolpaths {
                    index: layer.index,
                    print_z: layer.print_z,
                    height: layer.height,
                    ..LayerToolpaths::default()
                });
            }
        }
        if let Some((_, p)) = per_slot.iter_mut().find(|(s, _)| *s == slot) {
            p.layers.push(layer);
        }
    }
    per_slot
}

/// The filament runs of a merged print: which filament prints which paths.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolPlan {
    /// Per layer, in print order: `(first path index, filament)`. A filament
    /// prints from its index up to the next run's (or the layer's end).
    pub runs: Vec<Vec<(usize, usize)>>,
    /// The filament loaded at the start (the first layer's first).
    pub first_filament: usize,
    /// Number of filament slots.
    pub slots: usize,
}

impl ToolPlan {
    /// Number of filament changes.
    #[must_use]
    pub fn change_count(&self) -> usize {
        let mut cur = self.first_filament;
        let mut n = 0;
        for layer in &self.runs {
            for &(_, f) in layer {
                if f != cur {
                    n += 1;
                    cur = f;
                }
            }
        }
        n
    }

    /// The last layer with a filament change, if any.
    #[must_use]
    pub fn last_change_layer(&self) -> Option<usize> {
        let mut cur = self.first_filament;
        let mut last = None;
        for (li, layer) in self.runs.iter().enumerate() {
            for &(_, f) in layer {
                if f != cur {
                    last = Some(li);
                    cur = f;
                }
            }
        }
        last
    }

    /// Filaments used anywhere, ascending.
    #[must_use]
    pub fn used(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.runs.iter().flatten().map(|&(_, f)| f).collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

/// Next lexicographic permutation (C++'s `std::next_permutation`); false
/// (and `v` sorted) after the last.
fn next_permutation(v: &mut [usize]) -> bool {
    let n = v.len();
    if n < 2 {
        return false;
    }
    let mut i = n - 1;
    while i > 0 && v[i - 1] >= v[i] {
        i -= 1;
    }
    if i == 0 {
        v.reverse();
        return false;
    }
    let mut j = n - 1;
    while v[j] <= v[i - 1] {
        j -= 1;
    }
    v.swap(i - 1, j);
    v[i..].reverse();
    true
}

/// Bambu's `solve_extruder_order_with_forcast`: the order of `curr` that,
/// with the best order of `next` after it, flushes least from `start`.
fn order(curr: &[usize], next: &[usize], start: Option<usize>, flush: &[f64], n: usize) -> Vec<usize> {
    let w = |a: usize, b: usize| flush.get(a * n + b).copied().unwrap_or(0.0);
    let mut cur: Vec<usize> = curr.to_vec();
    cur.sort_unstable();
    if cur.len() <= 1 {
        return cur;
    }
    let changes = |a: &[usize], b: &[usize]| {
        let mut prev = start;
        let mut c = 0;
        for &f in a.iter().chain(b) {
            if prev.is_some_and(|p| p != f) {
                c += 1;
            }
            prev = Some(f);
        }
        c
    };
    let mut best_cost = f64::MAX;
    let mut best_change = usize::MAX;
    let mut best = cur.clone();
    let mut nxt: Vec<usize> = next.to_vec();
    loop {
        let mut prev1 = start;
        let mut cost = 0.0;
        for &f in &cur {
            if let Some(p) = prev1 {
                cost += w(p, f);
            }
            prev1 = Some(f);
        }
        if cost <= best_cost {
            nxt.sort_unstable();
            loop {
                let mut prev2 = prev1;
                let mut total = cost;
                for &f in &nxt {
                    if let Some(p) = prev2 {
                        total += w(p, f);
                    }
                    prev2 = Some(f);
                }
                let ch = changes(&cur, &nxt);
                if total < best_cost || (total == best_cost && ch < best_change) {
                    best_cost = total;
                    best_change = ch;
                    best.clone_from(&cur);
                }
                if !next_permutation(&mut nxt) {
                    break;
                }
            }
        }
        if !next_permutation(&mut cur) {
            break;
        }
    }
    best
}

/// Lays the per-filament prints together. `prints` are `(filament, print)`
/// with the same layer heights (one profile); `flush` is the `slots x slots`
/// flush matrix used to pick the order. Layers are matched by height.
#[must_use]
pub fn merge(prints: Vec<(usize, SlicedPrint)>, flush: &[f64], slots: usize) -> (SlicedPrint, ToolPlan) {
    let mut prints: Vec<(usize, SlicedPrint)> = prints.into_iter().filter(|(_, p)| !p.layers.is_empty()).collect();
    prints.sort_by_key(|(f, _)| *f);
    if prints.len() == 1 {
        let (f, p) = prints.pop().unwrap_or_default();
        let runs = p.layers.iter().map(|l| if l.paths.is_empty() { Vec::new() } else { vec![(0, f)] }).collect();
        return (
            p,
            ToolPlan {
                runs,
                first_filament: f,
                slots,
            },
        );
    }
    // All layer tops, merged (equal within a micron).
    let mut zs: Vec<f64> = prints.iter().flat_map(|(_, p)| p.layers.iter().map(|l| l.print_z)).collect();
    zs.sort_by(f64::total_cmp);
    zs.dedup_by(|a, b| (*a - *b).abs() < 1e-6);

    // The filaments of each layer, for the look-ahead of the ordering.
    let mut layer_filaments: Vec<Vec<usize>> = vec![Vec::new(); zs.len()];
    for (f, p) in &prints {
        for l in p.layers.iter().filter(|l| !l.paths.is_empty()) {
            if let Some(i) = zs.iter().position(|z| (z - l.print_z).abs() < 1e-6) {
                layer_filaments[i].push(*f);
            }
        }
    }
    let next_layer: Vec<Vec<usize>> = (0..zs.len())
        .map(|i| layer_filaments.get(i + 1).cloned().unwrap_or_default())
        .collect();
    let mut cursors = vec![0usize; prints.len()];
    let mut layers = Vec::with_capacity(zs.len());
    let mut runs = Vec::with_capacity(zs.len());
    let mut last: Option<usize> = None;
    let mut first_filament = None;
    for (li, &z) in zs.iter().enumerate() {
        // This layer of each print that has one at z.
        let mut here: Vec<(usize, &LayerToolpaths)> = Vec::new();
        for (pi, (f, p)) in prints.iter().enumerate() {
            if let Some(l) = p.layers.get(cursors[pi])
                && (l.print_z - z).abs() < 1e-6
            {
                cursors[pi] += 1;
                if !l.paths.is_empty() {
                    here.push((*f, l));
                }
            }
        }
        let height = here.first().map_or(0.0, |(_, l)| l.height);
        let filaments: Vec<usize> = here.iter().map(|(f, _)| *f).collect();
        // Bambu leaves the first layer in slot order
        // (`reorder_first_layer` is off), then optimises from there.
        let seq = if last.is_none() {
            let mut v = filaments.clone();
            v.sort_unstable();
            v
        } else {
            order(&filaments, &next_layer[li], last, flush, slots)
        };
        // Objects at their own layer heights: the step from the layer
        // below, each part's own height marked (`LayerToolpaths::height_marks`).
        let marked = here.iter().any(|(_, l)| !l.height_marks.is_empty());
        let height = if marked { z - layers.last().map_or(0.0, |l: &LayerToolpaths| l.print_z) } else { height };
        let mut merged = LayerToolpaths {
            index: li,
            print_z: z,
            height,
            ..LayerToolpaths::default()
        };
        let mut layer_runs = Vec::new();
        for f in &seq {
            let Some((_, l)) = here.iter().find(|(g, _)| g == f) else { continue };
            layer_runs.push((merged.paths.len(), *f));
            let n = merged.paths.len();
            merged.height_marks.extend(l.height_marks.iter().map(|m| nudl_engine::PartMark { first: m.first + n, ..*m }));
            // Speed caps are parallel to the paths: pad before appending.
            if !l.speed_caps.is_empty() || !merged.speed_caps.is_empty() {
                merged.speed_caps.resize(merged.paths.len(), 0.0);
                merged.speed_caps.extend(l.speed_caps.iter().copied());
                merged.speed_caps.resize(merged.paths.len() + l.paths.len(), 0.0);
            }
            // Overhang degrees too (they decide the overhang fan).
            if !l.overhang_degrees.is_empty() || !merged.overhang_degrees.is_empty() {
                merged.overhang_degrees.resize(merged.paths.len(), 0.0);
                merged.overhang_degrees.extend(l.overhang_degrees.iter().copied());
                merged.overhang_degrees.resize(merged.paths.len() + l.paths.len(), 0.0);
            }
            merged.paths.extend(l.paths.iter().cloned());
            merged.internal_regions.extend(l.internal_regions.iter().cloned());
            merged.overhang_regions.extend(l.overhang_regions.iter().cloned());
            merged.support_islands.extend(l.support_islands.iter().cloned());
        }
        if let Some(&(_, f)) = layer_runs.last() {
            last = Some(f);
            first_filament.get_or_insert(layer_runs[0].1);
        }
        layers.push(merged);
        runs.push(layer_runs);
    }
    let bounds = prints.iter().map(|(_, p)| p.bounds).fold(
        ((f64::MAX, f64::MAX, f64::MAX), (f64::MIN, f64::MIN, f64::MIN)),
        |(lo, hi), (a, b)| {
            (
                (lo.0.min(a.0), lo.1.min(a.1), lo.2.min(a.2)),
                (hi.0.max(b.0), hi.1.max(b.1), hi.2.max(b.2)),
            )
        },
    );
    let first_layer_bounds = prints
        .iter()
        .filter(|(_, p)| p.layers.first().is_some_and(|l| l.print_z <= zs[0] + 1e-6))
        .map(|(_, p)| p.first_layer_bounds)
        .fold(((f64::MAX, f64::MAX), (f64::MIN, f64::MIN)), |(lo, hi), (a, b)| {
            ((lo.0.min(a.0), lo.1.min(a.1)), (hi.0.max(b.0), hi.1.max(b.1)))
        });
    let leveling_bounds = prints
        .iter()
        .map(|(_, p)| p.leveling_bounds)
        .filter(|b| b.1.0 > b.0.0)
        .fold(((f64::MAX, f64::MAX), (f64::MIN, f64::MIN)), |(lo, hi), (a, b)| {
            ((lo.0.min(a.0), lo.1.min(a.1)), (hi.0.max(b.0), hi.1.max(b.1)))
        });
    let leveling_bounds = if leveling_bounds.1.0 > leveling_bounds.0.0 {
        leveling_bounds
    } else {
        ((0.0, 0.0), (0.0, 0.0))
    };
    let mut timings = Vec::new();
    for (_, p) in &prints {
        for &(name, d) in &p.timings {
            match timings.iter_mut().find(|(n, _)| *n == name) {
                Some((_, t)) => *t += d,
                None => timings.push((name, d)),
            }
        }
    }
    (
        SlicedPrint {
            layers,
            first_layer_bounds,
            leveling_bounds,
            bounds,
            timings,
        },
        ToolPlan {
            runs,
            first_filament: first_filament.unwrap_or(0),
            slots,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_filaments_alternate_one_change_per_layer() {
        let flush = [0.0, 252.0, 570.0, 0.0];
        assert_eq!(order(&[0, 1], &[0, 1], None, &flush, 2), [0, 1]);
        assert_eq!(order(&[0, 1], &[0, 1], Some(1), &flush, 2), [1, 0]);
        assert_eq!(order(&[0, 1], &[0, 1], Some(0), &flush, 2), [0, 1]);
    }

    #[test]
    fn four_filaments_follow_bambus_sequence() {
        // Bambu 02.07.01.62, four cubes in white, red, blue and green on
        // every layer: 1 2 3 4 | 3 2 1 | 4 3 2 | 3 4 1 | 4 3 2 ... (its
        // filament_sequence.json), from this flush matrix.
        let flush = [
            0.0, 252.0, 251.0, 191.0, 570.0, 0.0, 331.0, 376.0, 568.0, 250.0, 0.0, 308.0, 492.0, 234.0, 234.0, 0.0,
        ];
        let all = [0, 1, 2, 3];
        let mut last = Some(3);
        let mut seq = vec![1, 2, 3, 4];
        for _ in 0..4 {
            let o = order(&all, &all, last, &flush, 4);
            last = o.last().copied();
            seq.extend(o.into_iter().map(|f| f + 1));
        }
        seq.dedup();
        assert_eq!(&seq[..16], [1, 2, 3, 4, 3, 2, 1, 4, 3, 2, 3, 4, 1, 4, 3, 2]);
    }

    #[test]
    fn height_changes_split_a_one_filament_plate() {
        let layer = |i: usize| LayerToolpaths {
            index: i,
            print_z: 0.2 * (i + 1) as f64,
            height: 0.2,
            paths: vec![nudl_engine::ExtrusionPath {
                role: nudl_engine::Role::OuterWall,
                points: vec![nudl_geom::Point::new(0, 0), nudl_geom::Point::new(1_000_000, 0)],
                closed: false,
                width: 0.42,
                height: 0.2,
                speed_cap: 0.0,
            }],
            ..LayerToolpaths::default()
        };
        let print = SlicedPrint {
            layers: (0..10).map(layer).collect(),
            ..SlicedPrint::default()
        };
        // From 1.0 mm (the 5th layer) slot 1, from 1.6 mm slot 0 again.
        let out = split_by_height(vec![(0, print.clone())], &[(1.0, 1), (1.6, 0)]);
        assert_eq!(out.len(), 2);
        let has = |slot: usize| -> Vec<bool> {
            out.iter().find(|(s, _)| *s == slot).unwrap().1.layers.iter().map(|l| !l.paths.is_empty()).collect()
        };
        assert_eq!(has(1), [false, false, false, false, true, true, true, false, false, false]);
        assert_eq!(has(0), [true, true, true, true, false, false, false, true, true, true]);
        // Two filaments already: untouched.
        let two = split_by_height(vec![(0, print.clone()), (1, print)], &[(1.0, 1)]);
        assert_eq!(two.len(), 2);
    }
}
