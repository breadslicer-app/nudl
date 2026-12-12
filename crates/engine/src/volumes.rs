//! Bambu's modifier parts, negative volumes and support volumes, and the
//! print regions modifiers make.
//!
//! A port of the region machinery of libslic3r (Bambu Studio 02.07.01.62):
//!
//! - `generate_print_object_regions` (`PrintApply.cpp`): the printed parts
//!   are region 0 (the plate's configuration); each modifier, in file order,
//!   chains over every earlier region whose extents its bounding box meets
//!   and gets a region of its own when its settings change that region's
//!   configuration (`region_config_from_model_volume`: only region options,
//!   `nudl_profile::REGION_KEYS`). Regions with equal configurations are
//!   one region.
//! - `slices_to_regions` (`PrintObjectSlice.cpp`): on each layer a modifier
//!   takes what it covers of its parent region (intersection) and the
//!   parent keeps the rest; pieces of one region are merged with a closing
//!   by `EPSILON`.
//! - `Layer::make_perimeters` (`Layer.cpp`): regions whose wall settings
//!   are compatible (`has_compatible_layer_regions`) get their walls
//!   together, on their slices merged, with the first one's settings; the
//!   area inside the walls goes back to each region. A region whose walls
//!   differ (a wall-count modifier) gets walls of its own, along its
//!   boundary with the others too, as in Bambu.
//!
//! Negative volumes are cut out of the layers before anything else, and
//! support enforcer and blocker volumes are sliced into the painted
//! supports' per-layer areas (`PrintObject::slice_support_volumes`).
//!
//! An object's own settings and its layer ranges are modifiers shaped as a
//! prism over the object's footprint ([`VolumeShape::Prism`]).

use std::collections::HashMap;

use nudl_geom::{ExPolygons, Join, Paths};
use nudl_profile::{BedType, PrintConfig, RawConfig};
use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;

use crate::SliceError;
use crate::layers::LayerSpec;
use crate::perimeters::{IslandWalls, LayerWidths, Neighbours};

/// Where a [`Modifier`] is.
#[derive(Clone, Debug)]
pub enum VolumeShape {
    /// A closed mesh in bed space (mm), like the plate's mesh.
    Mesh(IndexedMesh),
    /// Everything inside `footprint` (bed space, mm, counter-clockwise) on
    /// the layers whose slicing plane is in `min_z..max_z`: an object's own
    /// settings or one of its layer ranges.
    Prism { footprint: Vec<[f64; 2]>, min_z: f64, max_z: f64 },
}

/// A modifier: Bambu settings (option, text value) where it overlaps the
/// printed parts.
#[derive(Clone, Debug)]
pub struct Modifier {
    pub shape: VolumeShape,
    pub settings: Vec<(String, String)>,
}

/// A plate's non-printing volumes, for [`crate::slice_plate_volumes`].
#[derive(Clone, Debug, Default)]
pub struct Volumes {
    /// The raw configuration the plate's `PrintConfig` was made from and
    /// its bed: each region's configuration is this with its modifiers'
    /// settings laid over. Modifiers are ignored without it.
    pub base: Option<(RawConfig, BedType)>,
    /// In Bambu's order (an object's own settings, its layer ranges, then
    /// its volumes in file order).
    pub modifiers: Vec<Modifier>,
    /// Cut out of the printed parts.
    pub negatives: Vec<IndexedMesh>,
    /// Support enforcer and blocker volumes.
    pub enforcers: Vec<IndexedMesh>,
    pub blockers: Vec<IndexedMesh>,
}

impl Volumes {
    /// Whether there is nothing to apply.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.modifiers.is_empty() && self.negatives.is_empty() && self.enforcers.is_empty() && self.blockers.is_empty()
    }
}

/// An axis-aligned box, mm.
#[derive(Clone, Copy, Debug)]
struct Box3 {
    lo: [f64; 3],
    hi: [f64; 3],
}

impl Box3 {
    fn of_mesh(mesh: &IndexedMesh) -> Option<Self> {
        let v = mesh.vertices();
        if v.is_empty() {
            return None;
        }
        let mut b = Self {
            lo: [f64::MAX; 3],
            hi: [f64::MIN; 3],
        };
        for p in v {
            for k in 0..3 {
                b.lo[k] = b.lo[k].min(f64::from(p[k]));
                b.hi[k] = b.hi[k].max(f64::from(p[k]));
            }
        }
        Some(b)
    }

    fn of_shape(shape: &VolumeShape) -> Option<Self> {
        match shape {
            VolumeShape::Mesh(m) => Self::of_mesh(m),
            VolumeShape::Prism { footprint, min_z, max_z } => {
                if footprint.len() < 3 || min_z >= max_z {
                    return None;
                }
                let mut b = Self {
                    lo: [f64::MAX, f64::MAX, *min_z],
                    hi: [f64::MIN, f64::MIN, *max_z],
                };
                for p in footprint {
                    for (k, &v) in p.iter().enumerate() {
                        b.lo[k] = b.lo[k].min(v);
                        b.hi[k] = b.hi[k].max(v);
                    }
                }
                Some(b)
            }
        }
    }

    fn extend(&mut self, o: &Self) {
        for k in 0..3 {
            self.lo[k] = self.lo[k].min(o.lo[k]);
            self.hi[k] = self.hi[k].max(o.hi[k]);
        }
    }

    fn intersects(&self, o: &Self) -> bool {
        (0..3).all(|k| self.lo[k] <= o.hi[k] && o.lo[k] <= self.hi[k])
    }
}

/// One entry of Bambu's `volume_regions`.
#[derive(Clone, Debug)]
struct VolumeRegion {
    /// `None`: the printed parts.
    modifier: Option<usize>,
    /// Index of the parent entry (modifiers only).
    parent: usize,
    region: usize,
    bbox: Box3,
    /// The modifiers applied, in order, to make `region`'s configuration.
    chain: Vec<usize>,
}

/// The plate's print regions: configurations and how volumes map to them.
pub(crate) struct Regions {
    /// Region 0 is the plate's own configuration.
    pub(crate) configs: Vec<PrintConfig>,
    volume_regions: Vec<VolumeRegion>,
}

impl Regions {
    /// Bambu's `generate_print_object_regions` for one plate whose printed
    /// parts are `mesh`. `None` when no modifier changes anything (one
    /// region: the plain path).
    pub(crate) fn generate(mesh: &IndexedMesh, volumes: &Volumes, cfg: &PrintConfig) -> Option<Self> {
        let (raw, bed) = volumes.base.as_ref()?;
        if volumes.modifiers.is_empty() {
            return None;
        }
        let part_box = Box3::of_mesh(mesh)?;
        let mut configs = vec![cfg.clone()];
        let mut cache: HashMap<Vec<usize>, Option<PrintConfig>> = HashMap::new();
        cache.insert(Vec::new(), Some(cfg.clone()));
        let mut config_of = |chain: &[usize]| -> Option<PrintConfig> {
            cache
                .entry(chain.to_vec())
                .or_insert_with(|| {
                    let mut r = raw.clone();
                    for &m in chain {
                        r.apply_region_settings(&volumes.modifiers[m].settings);
                    }
                    PrintConfig::from_raw(&r, *bed).ok()
                })
                .clone()
        };
        let mut vr = vec![VolumeRegion {
            modifier: None,
            parent: 0,
            region: 0,
            bbox: part_box,
            chain: Vec::new(),
        }];
        for (m, modifier) in volumes.modifiers.iter().enumerate() {
            let Some(bbox) = Box3::of_shape(&modifier.shape) else { continue };
            let mut added = false;
            let mut parent_part: Option<usize> = None;
            for parent in (0..vr.len()).rev() {
                // `find_modifier_volume_extents`: the parent's box and its
                // parents' up to the printed parts.
                let mut extents = vr[parent].bbox;
                let mut up = parent;
                while vr[up].modifier.is_some() {
                    up = vr[up].parent;
                    extents.extend(&vr[up].bbox);
                }
                if !extents.intersects(&bbox) {
                    continue;
                }
                let mut chain = vr[parent].chain.clone();
                chain.push(m);
                let Some(config) = config_of(&chain) else { continue };
                if config != configs[vr[parent].region] {
                    let region = configs.iter().position(|c| *c == config).unwrap_or_else(|| {
                        configs.push(config);
                        configs.len() - 1
                    });
                    added = true;
                    vr.push(VolumeRegion {
                        modifier: Some(m),
                        parent,
                        region,
                        bbox,
                        chain,
                    });
                } else if parent_part.is_none() && vr[parent].modifier.is_none() {
                    parent_part = Some(parent);
                }
            }
            if !added && let Some(parent) = parent_part {
                // Changes nothing, but cuts its parent as Bambu's does.
                vr.push(VolumeRegion {
                    modifier: Some(m),
                    parent,
                    region: vr[parent].region,
                    bbox,
                    chain: vr[parent].chain.clone(),
                });
            }
        }
        (configs.len() > 1).then_some(Self {
            configs,
            volume_regions: vr,
        })
    }

    /// Bambu's `slices_to_regions`: each layer's `slices` (the printed
    /// parts) split into regions, `out[layer][region]`. `modifier_slices[m]`
    /// are modifier `m`'s cuts per layer.
    pub(crate) fn split(&self, slices: &[ExPolygons], modifier_slices: &[Vec<Paths>]) -> Vec<Vec<ExPolygons>> {
        let n_regions = self.configs.len();
        let vr = &self.volume_regions;
        slices
            .par_iter()
            .enumerate()
            .map(|(i, layer)| {
                let mut temp: Vec<ExPolygons> = vr
                    .iter()
                    .map(|r| match r.modifier {
                        None => layer.clone(),
                        Some(m) => match modifier_slices[m].get(i) {
                            Some(p) if !p.is_empty() && !layer.is_empty() => nudl_geom::union_ex(p),
                            _ => ExPolygons::new(),
                        },
                    })
                    .collect();
                for idx in 0..vr.len() {
                    if temp[idx].is_empty() || vr[idx].modifier.is_none() {
                        continue;
                    }
                    let next_same = idx + 1 < vr.len() && vr[idx + 1].modifier == vr[idx].modifier;
                    let source = nudl_geom::to_paths(&std::mem::take(&mut temp[idx]));
                    let parent = vr[idx].parent;
                    if !temp[parent].is_empty() {
                        let p = nudl_geom::to_paths(&temp[parent]);
                        temp[idx] = nudl_geom::intersection_ex(&p, &source);
                        temp[parent] = nudl_geom::difference_ex(&p, &source);
                    }
                    if next_same {
                        temp[idx + 1] = nudl_geom::union_ex(&source);
                    }
                }
                // Merge the pieces of each region.
                let mut out: Vec<ExPolygons> = vec![ExPolygons::new(); n_regions];
                let mut merged = vec![false; n_regions];
                for (r, piece) in vr.iter().zip(temp) {
                    if piece.is_empty() {
                        continue;
                    }
                    let dst = &mut out[r.region];
                    if dst.is_empty() {
                        *dst = piece;
                    } else {
                        dst.extend(piece);
                        merged[r.region] = true;
                    }
                }
                for (dst, m) in out.iter_mut().zip(merged) {
                    if m {
                        let eps = crate::surfaces::SCALED_EPSILON;
                        *dst = nudl_geom::union_ex(&crate::surfaces::closing(&nudl_geom::to_paths(dst), eps));
                    }
                }
                out
            })
            .collect()
    }

    /// Whether a modifier that makes a region of its own reaches the box
    /// `bounds` (mm: `(min, max)`).
    pub(crate) fn reaches(&self, bounds: ([f64; 3], [f64; 3])) -> bool {
        let b = Box3 {
            lo: bounds.0,
            hi: bounds.1,
        };
        self.volume_regions.iter().any(|r| r.modifier.is_some() && r.region != 0 && r.bbox.intersects(&b))
    }

    /// Whether modifier `m` takes part in any region (only those are sliced).
    pub(crate) fn modifier_used(&self, m: usize) -> bool {
        self.volume_regions.iter().any(|r| r.modifier == Some(m))
    }
}

/// Modifier `m`'s cuts on every layer (empty where it is not), closed by
/// `closing` mm as Bambu slices model volumes.
pub(crate) fn slice_modifier(m: &Modifier, specs: &[LayerSpec], resolution: f64, closing: f64) -> Result<Vec<Paths>, SliceError> {
    match &m.shape {
        VolumeShape::Mesh(mesh) => slice_volume(mesh, specs, resolution, closing),
        VolumeShape::Prism { footprint, min_z, max_z } => {
            let ring: nudl_geom::Path = footprint.iter().map(|p| nudl_geom::point_mm(p[0], p[1])).collect();
            // Grown a little so the parts' outlines along it are not cut
            // into slivers.
            let ring = nudl_geom::offset(&vec![ring], nudl_geom::scaled(1.0) as f64, Join::Miter);
            Ok(specs
                .iter()
                .map(|s| if *min_z <= s.slice_z && s.slice_z < *max_z { ring.clone() } else { Paths::new() })
                .collect())
        }
    }
}

/// A volume's cuts on every layer, united and closed by `closing` mm
/// (Bambu's `slice_closing_radius` for model volumes, 0 for support
/// enforcers and blockers).
pub(crate) fn slice_volume(mesh: &IndexedMesh, specs: &[LayerSpec], resolution: f64, closing: f64) -> Result<Vec<Paths>, SliceError> {
    let Some(b) = Box3::of_mesh(mesh) else { return Ok(vec![Paths::new(); specs.len()]) };
    let cut = crate::layers::cut_layers(mesh, specs, resolution)?;
    Ok(cut
        .into_par_iter()
        .zip(specs.par_iter())
        .map(|(p, s)| {
            if p.is_empty() || s.slice_z < b.lo[2] || s.slice_z > b.hi[2] {
                Paths::new()
            } else if closing > 0.0 {
                nudl_geom::to_paths(&crate::layers::close_slices(nudl_geom::union_ex(&p), closing))
            } else {
                nudl_geom::union(&p)
            }
        })
        .collect())
}

/// Several volumes' cuts on every layer, united (Bambu's
/// `slice_support_volumes`); empty when there are none.
pub(crate) fn slice_volumes(meshes: &[IndexedMesh], specs: &[LayerSpec], resolution: f64, closing: f64) -> Result<Vec<Paths>, SliceError> {
    let mut out: Vec<Paths> = Vec::new();
    for mesh in meshes {
        let cuts = slice_volume(mesh, specs, resolution, closing)?;
        if out.is_empty() {
            out = cuts;
            continue;
        }
        out.par_iter_mut().zip(cuts).for_each(|(o, c)| {
            if o.is_empty() {
                *o = c;
            } else if !c.is_empty() {
                o.extend(c);
                *o = nudl_geom::union(o);
            }
        });
    }
    Ok(out)
}

/// Bambu's `Layer::has_compatible_layer_regions`: regions whose walls are
/// made together (the options nudl has).
fn compatible_walls(a: &PrintConfig, b: &PrintConfig) -> bool {
    a.wall_loops == b.wall_loops
        && a.wall_sequence == b.wall_sequence
        && a.inner_wall.speed == b.inner_wall.speed
        && a.outer_wall.speed == b.outer_wall.speed
        && a.gap_infill.speed == b.gap_infill.speed
        && a.detect_overhang_wall == b.detect_overhang_wall
        && a.filter_out_gap_fill == b.filter_out_gap_fill
        && a.inner_wall_line_width == b.inner_wall_line_width
        && a.outer_wall_line_width == b.outer_wall_line_width
        && a.infill_wall_overlap == b.infill_wall_overlap
}

/// One layer's walls over its regions.
pub(crate) struct RegionWalls {
    pub(crate) islands: Vec<IslandWalls>,
    /// The region whose settings made each island's walls.
    pub(crate) island_region: Vec<usize>,
    /// The infill area of each region, as non-zero paths.
    pub(crate) fills: Vec<Paths>,
    /// Bambu's `fuzzy_skin_allows_overhang_slowdown` for the layer's walls.
    pub(crate) overhang_degrees: bool,
}

/// Which layer [`make_walls`] works on, for the fuzzy skin: its index,
/// slicing height (mm) and each island's object centre.
#[derive(Clone, Copy)]
pub(crate) struct WallsAt<'a> {
    pub(crate) layer: usize,
    pub(crate) slice_z: f64,
    pub(crate) origin_of: &'a (dyn Fn(&IslandWalls) -> nudl_geom::Point + Sync),
}

/// Bambu's `Layer::make_perimeters` for layer `at.layer`: `slices[r]` is
/// region `r`'s part of the layer, `widths[r]` its line widths. Regions
/// whose walls are made together but whose fuzzy skin differs are Bambu's
/// `PerimeterRegions`: the walls are fuzzed piece by piece. `fuzzy_band` is
/// the layer's painted fuzzy skin, whose painted regions join them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn make_walls(
    at: WallsAt<'_>,
    slices: &[ExPolygons],
    height: f64,
    widths: &[LayerWidths],
    configs: &[PrintConfig],
    nb: Neighbours<'_>,
    fuzzy_band: Option<&ExPolygons>,
) -> RegionWalls {
    let n = slices.len();
    let mut out = RegionWalls {
        islands: Vec::new(),
        island_region: Vec::new(),
        fills: vec![Paths::new(); n],
        overhang_degrees: true,
    };
    let mut done = vec![false; n];
    for r in 0..n {
        if done[r] || slices[r].is_empty() {
            continue;
        }
        done[r] = true;
        let mut group = vec![r];
        for (o, d) in done.iter_mut().enumerate().skip(r + 1) {
            if !*d && !slices[o].is_empty() && compatible_walls(&configs[r], &configs[o]) {
                *d = true;
                group.push(o);
            }
        }
        let cfg = &configs[r];
        let merged = if group.len() == 1 {
            slices[r].clone()
        } else {
            // Bambu: the regions' slices merged with `ClipperSafetyOffset`.
            let all: ExPolygons = group.iter().flat_map(|&g| slices[g].iter().cloned()).collect();
            nudl_geom::offset_ex(&all, 10.0, Join::Miter)
        };
        let mut islands = crate::perimeters::make_walls(&merged, height, &widths[r], cfg, nb);
        let (base, perimeter_regions) = match fuzzy_band {
            Some(band) => {
                let members: Vec<_> = group.iter().map(|&g| (&slices[g], &configs[g].fuzzy_skin)).collect();
                crate::fuzzy::painted_regions(&members, band)
            }
            None => (
                cfg.fuzzy_skin.clone(),
                crate::fuzzy::merge_compatible(
                    group[1..]
                        .iter()
                        .filter(|&&g| configs[g].fuzzy_skin != cfg.fuzzy_skin)
                        .map(|&g| crate::fuzzy::PerimeterRegion {
                            expolygons: slices[g].clone(),
                            cfg: configs[g].fuzzy_skin.clone(),
                        })
                        .collect(),
                ),
            ),
        };
        crate::fuzzy::apply(&mut islands, at.layer, at.slice_z, &base, &perimeter_regions, at.origin_of);
        // Bambu decides it per group; nudl's overhang split is per layer.
        out.overhang_degrees &= crate::fuzzy::allows_overhang_slowdown(&base, &perimeter_regions);
        let fill: Paths = islands.iter().flat_map(|isl| nudl_geom::to_paths(&isl.fill_base)).collect();
        if group.len() == 1 {
            out.fills[r] = fill;
        } else if !fill.is_empty() {
            for &g in &group {
                out.fills[g] = nudl_geom::intersection(&fill, &nudl_geom::to_paths(&slices[g]));
            }
        }
        out.island_region.extend(std::iter::repeat_n(r, islands.len()));
        out.islands.extend(islands);
    }
    out
}

/// Speed limit for `role` in a region whose configuration is `region`, on
/// a plate whose own is `base` (0: none). The G-code writer prints by the
/// plate's speeds; a region slower than that is capped to its own speed.
pub(crate) fn speed_cap(base: &PrintConfig, region: &PrintConfig, role: crate::Role, first_layer: bool) -> f64 {
    use crate::Role;
    if first_layer {
        return 0.0;
    }
    let speed = |c: &PrintConfig| match role {
        Role::OuterWall => c.outer_wall.speed,
        Role::InnerWall => c.inner_wall.speed,
        Role::GapFill => c.gap_infill.speed,
        Role::SparseInfill => c.sparse_infill.speed,
        Role::SolidInfill | Role::BottomSurface => c.solid_infill.speed,
        Role::TopSurface => c.top_surface.speed,
        Role::Bridge | Role::OverhangWall => c.bridge.speed,
        Role::FloatingVerticalShell => c.floating_vertical_shell.speed,
        Role::Ironing => c.ironing.speed,
        _ => 0.0,
    };
    let (b, r) = (speed(base), speed(region));
    if r > 0.0 && r < b - 1e-9 { r } else { 0.0 }
}
