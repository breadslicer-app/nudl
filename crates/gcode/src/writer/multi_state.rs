//! The writer's side of a multi-filament print: where the filament changes
//! and the prime tower go in the layer's ops.
//!
//! Like Bambu, a layer with a change prints the tower's walls just before
//! its first change; each change is framed as Bambu's `CP TOOLCHANGE`
//! block (the change G-code, then the new filament's prime on the tower); a
//! tower layer without a change gets its walls and sparse fill at the end.

use nudl_bambu::template::Vars;
use nudl_engine::{LayerToolpaths, Role, SlicedPrint};
use nudl_geom::Point;
use nudl_profile::RawConfig;

use super::{GcodeError, LayerBuilder, MachineTimes, MultiFilament, Op, PrintStats, estimate_text};
use crate::multi::ToolPlan;
use crate::planner::Limits;
use crate::toolchange::Changer;
use crate::tower::{Block, Tower};

pub(super) struct MultiState<'a> {
    pub(super) plan: &'a ToolPlan,
    pub(super) changer: Changer,
    pub(super) tower: Option<Tower>,
    /// The slot loaded.
    pub(super) current: usize,
    /// Changes so far.
    pub(super) changes: usize,
    densities: Vec<f64>,
    e_per_mm3: Vec<f64>,
    names: Vec<String>,
    /// Layer and next run index being written.
    layer: usize,
    run: usize,
    /// Changes so far on this layer.
    k: usize,
}

/// Adds `e` mm to slot `tool`'s total.
pub(super) fn add_e(stats: &mut PrintStats, tool: usize, e: f64) {
    if stats.filament_lengths_mm.len() <= tool {
        stats.filament_lengths_mm.resize(tool + 1, 0.0);
    }
    stats.filament_lengths_mm[tool] += e;
}

fn pt((x, y): (f64, f64)) -> Point {
    nudl_geom::point_mm(x, y)
}

impl<'a> MultiState<'a> {
    pub(super) fn new(m: &MultiFilament<'a>, raw: &RawConfig, print: &SlicedPrint) -> Option<Self> {
        let changer = Changer::new(raw, m.slots, m.flush)?;
        // Changes per layer, for the tower's plan.
        let mut cur = m.plan.first_filament;
        let changes: Vec<usize> = m
            .plan
            .runs
            .iter()
            .map(|layer| {
                let mut n = 0;
                for &(_, f) in layer {
                    if f != cur {
                        n += 1;
                        cur = f;
                    }
                }
                n
            })
            .collect();
        let heights: Vec<f64> = print.layers.iter().map(|l| l.height).collect();
        let tower = Tower::plan(raw, &changes, &heights, changer.max_prime_volume());
        let slot = |i: usize| m.slots.get(i).or(m.slots.first());
        let densities = (0..m.plan.slots.max(m.slots.len()))
            .map(|i| slot(i).map_or(1.24, |s| s.f64_or("filament_density", 1.24)))
            .collect();
        let e_per_mm3 = (0..m.plan.slots.max(m.slots.len()))
            .map(|i| {
                slot(i).map_or(1.0 / 2.405, |s| {
                    let d = s.f64_or("filament_diameter", 1.75);
                    s.f64_or("filament_flow_ratio", 1.0) / (std::f64::consts::PI / 4.0 * d * d)
                })
            })
            .collect();
        let names = (0..m.plan.slots.max(m.slots.len()))
            .map(|i| slot(i).and_then(|s| s.str("filament_type")).unwrap_or("PLA").to_owned())
            .collect();
        Some(Self {
            plan: m.plan,
            changer,
            tower,
            current: m.plan.first_filament,
            changes: 0,
            densities,
            e_per_mm3,
            names,
            layer: usize::MAX,
            run: 0,
            k: 0,
        })
    }

    pub(super) fn density(&self, i: usize) -> f64 {
        self.densities.get(i).copied().unwrap_or(1.24)
    }

    fn e_per_mm3(&self, i: usize) -> f64 {
        self.e_per_mm3.get(i).copied().unwrap_or(1.0 / 2.405)
    }

    /// Appends a tower block written for slot `tool`, starting at `start`.
    fn push_block(b: &mut LayerBuilder<'_, '_, '_>, block: &Block, start: (f64, f64), z: f64, first: bool) {
        b.travel_to(pt(start), z, first, Role::SolidInfill);
        b.deretract();
        b.ops.push(Op::Raw(block.text.clone()));
        b.ops.push(Op::CustomTime(block.time_s));
        b.ops.push(Op::ExtraE(block.e_mm));
        b.pos = pt(block.end);
        b.pos_known = true;
        b.feature = None;
        b.width = f64::NAN;
        b.accel = 500.0;
        b.wipe_path.clear();
    }

    /// Before path `pi` of layer `li`: the changes the plan puts there.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn before_path(
        &mut self,
        b: &mut LayerBuilder<'_, '_, '_>,
        vars: &mut Vars,
        li: usize,
        pi: usize,
        layer: &LayerToolpaths,
        top: f64,
        limits: &Limits,
        tower_done: &mut bool,
    ) -> Result<(), GcodeError> {
        if li != self.layer {
            self.layer = li;
            self.run = 0;
            self.k = 0;
        }
        let Some(runs) = self.plan.runs.get(li) else { return Ok(()) };
        while self.run < runs.len() && runs[self.run].0 <= pi {
            let to = runs[self.run].1;
            self.run += 1;
            if to == self.current {
                continue;
            }
            let first = li == 0;
            let z = layer.print_z;
            if let Some(t) = &self.tower
                && !*tower_done
            {
                let block = t.walls(li, layer.height, self.e_per_mm3(self.current), false);
                Self::push_block(b, &block, t.walls_start(li), z, first);
                *tower_done = true;
            }
            self.change(b, vars, li, layer, top, limits, to)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn change(
        &mut self,
        b: &mut LayerBuilder<'_, '_, '_>,
        vars: &mut Vars,
        li: usize,
        layer: &LayerToolpaths,
        top: f64,
        limits: &Limits,
        to: usize,
    ) -> Result<(), GcodeError> {
        let from = self.current;
        let z = layer.print_z;
        let prime = self.changer.prime_volume(to);
        let (start, center) = match &self.tower {
            Some(t) => (
                t.purge_start(li, self.k, layer.height, prime),
                (t.x0 + t.width / 2.0, t.y0 + t.depth / 2.0),
            ),
            None => (super::mm(b.pos), super::mm(b.pos)),
        };
        b.retract();
        let lifted = b.z.max(z);
        let change = self
            .changer
            .render(vars, from, to, li, z, top.max(z), lifted, start, center)
            .map_err(|error| GcodeError::Template {
                which: "change_filament_gcode",
                error,
            })?;
        self.changes += 1;
        let mut text = String::with_capacity(change.text.len() + 512);
        text.push_str("; FEATURE: Prime tower\n; LINE_WIDTH: 0.500000\n;--------------------\n; CP TOOLCHANGE START\n");
        text.push_str(&format!(
            "; toolchange #{}\n; material : {} -> {}\n;--------------------\nM220 B\nM220 S100\n; WIPE_TOWER_START\n; filament end gcode \n\n",
            self.changes,
            self.names.get(from).map_or("PLA", String::as_str),
            self.names.get(to).map_or("PLA", String::as_str),
        ));
        text.push_str(&change.text);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        // Back to the layer, at the tower's purge, and the new filament's
        // own retraction undone.
        let deretract = self.changer.retract_toolchange(to);
        text.push_str(&format!(
            "G1 X{:.3} Y{:.3} F42000\nG1 Z{}\n\n; filament start gcode\n\nG1 E{} F1800\n",
            start.0,
            start.1,
            g3(z),
            g3(deretract)
        ));
        let mut purge_block = None;
        if let Some(t) = &self.tower {
            text.push_str(&format!("; CP_TOOLCHANGE_WIPE CT{from} FL{to}\n"));
            let p = t.purge(li, self.k, layer.height, prime, self.e_per_mm3(to));
            text.push_str(&p.text);
            purge_block = Some(p);
        }
        text.push_str("; WIPE_TOWER_END\nM220 R\nG1 F42000\nG4 S0\nG92 E0\n; CP TOOLCHANGE END\n;------------------\n\n");
        let (hx, hy) = super::mm(b.pos);
        // Its load and unload are `change_time_s`, below (no fixed times).
        let move_time = estimate_text(&change.text, limits, 9000.0, [hx, hy, lifted], &MachineTimes::default());
        let purge_time = purge_block.as_ref().map_or(0.0, |p| p.time_s);
        // Bambu's estimate: the moves and the load/unload time, not the
        // heating waits. Its filament count: the flush (the first nozzle
        // volume of it still the old filament's) and the tower.
        let area = std::f64::consts::PI / 4.0 * 1.75 * 1.75;
        let flush_vol = change.flush_mm * area;
        let old_part = flush_vol.min(self.changer.nozzle_volume) / area;
        b.ops.push(Op::Raw(text));
        b.ops.push(Op::CustomTime(move_time + purge_time + self.changer.change_time_s));
        b.ops.push(Op::ExtraE(old_part));
        b.ops.push(Op::Tool(to));
        b.ops.push(Op::ExtraE(change.flush_mm - old_part + purge_block.as_ref().map_or(0.0, |p| p.e_mm)));
        b.pos = pt(purge_block.as_ref().map_or(start, |p| p.end));
        b.pos_known = true;
        b.z = z;
        b.retracted = false;
        b.feature = None;
        b.width = f64::NAN;
        b.accel = 500.0;
        b.wipe_path.clear();
        self.current = to;
        self.k += 1;
        Ok(())
    }

    /// Rewrites the header's filament totals as Bambu's per-filament lists
    /// (`13220.16,6240.21`) for the slots used.
    pub(super) fn header_lists(&self, h: &mut String, stats: &PrintStats, cfg: &nudl_profile::PrintConfig) {
        let used = self.plan.used();
        let list = |f: &dyn Fn(usize) -> String| used.iter().map(|&i| f(i)).collect::<Vec<_>>().join(",");
        let len = |i: usize| stats.filament_lengths_mm.get(i).copied().unwrap_or(0.0);
        let lines = [
            ("; total filament length [mm] : ", list(&|i| format!("{:.2}", len(i)))),
            (
                "; total filament volume [cm^3] : ",
                list(&|i| format!("{:.2}", len(i) * cfg.filament_area())),
            ),
            (
                "; total filament weight [g] : ",
                list(&|i| format!("{:.2}", stats.filament_weights_g.get(i).copied().unwrap_or(0.0))),
            ),
            ("; filament_density: ", list(&|i| format!("{}", self.density(i)))),
            ("; filament_diameter: ", list(&|_| format!("{}", cfg.filament_diameter))),
            ("; filament: ", list(&|i| (i + 1).to_string())),
        ];
        for (prefix, value) in lines {
            if let Some(start) = h.find(prefix) {
                let end = h[start..].find('\n').map_or(h.len(), |e| start + e);
                h.replace_range(start..end, &format!("{prefix}{value}"));
            }
        }
    }

    /// At the end of a tower layer without a change: its walls and sparse
    /// fill.
    pub(super) fn tower_only(&mut self, b: &mut LayerBuilder<'_, '_, '_>, li: usize, layer: &LayerToolpaths) {
        let Some(t) = &self.tower else { return };
        if li > t.top_layer {
            return;
        }
        let block = t.walls(li, layer.height, self.e_per_mm3(self.current), true);
        Self::push_block(b, &block, t.walls_start(li), layer.print_z, li == 0);
    }
}

fn g3(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_owned()
}
