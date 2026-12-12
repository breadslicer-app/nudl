//! The FDM slicing engine.
//!
//! [`slice`] takes a mesh already placed on the bed and the typed print
//! configuration, and returns per-layer toolpaths ([`SlicedPrint`]) for the
//! G-code writer. The stages follow libslic3r's order:
//!
//! 1. `layers`: the layer heights (first layer, then uniform).
//! 2. `slicing`: mesh to polygons per layer (the vendored `sc-sl1cer`).
//! 3. `perimeters`: classic walls by inward offsets, and the region left for
//!    infill.
//! 4. `surfaces`: top, bottom, bridge, internal solid and sparse regions,
//!    following Bambu's `prepare_infill` (vertical shells, expansion of
//!    external surfaces, bridge directions, `internal_bridges` over sparse
//!    infill, narrow solid as concentric / floating vertical shell).
//! 5. `infill`: solid (monotonic lines), bridges, concentric and sparse fill.
//! 6. `ordering`: print order inside each layer, to keep travel short; then
//!    `overhang` splits walls by how far they hang past the layer below.
//! 7. `support`: Bambu's supports (organic tree by default), printed first
//!    on each layer.
//! 8. `brim`: Bambu's skirt and brim (auto brim by default) on the first
//!    layers: skirt, support, brim, then the object.
//!
//! Every stage is parallel over layers where the data allows it.

mod brim;
mod concentric;
mod elephant_foot;
mod fill;
mod fuzzy;
mod gap_fill;
mod infill;
mod ironing;
mod internal_bridges;
pub mod layer_profile;
mod layers;
mod medial_axis;
mod mmu_segmentation;
mod ordering;
mod overhang;
mod perimeters;
mod regions;
mod seam;
mod support;
mod surfaces;
pub mod toolpath;
mod volumes;

#[cfg(test)]
mod tests;

pub use fill::{
    SPARSE_PATTERNS, Substitution, effective_solid_pattern, effective_sparse_pattern, not_applied, record_substitutions, substitutions,
};
pub use nudl_paint::SupportFacets;
pub use layers::LayerHeightRange;
pub use toolpath::{ExtrusionPath, LayerToolpaths, PartMark, Role, SlicedPrint};
pub use volumes::{Modifier, VolumeShape, Volumes};

/// Why painted supports would not print, as Bambu warns (`Print::validate`:
/// "Support enforcers are used but support is not enabled"): painted
/// enforcers with supports off. `None` when the painting applies or there
/// is none.
#[must_use]
pub fn support_paint_note(cfg: &PrintConfig, paint: &SupportFacets) -> Option<SupportPaintNote> {
    if paint.enforcers.is_empty() {
        return None;
    }
    let s = &cfg.support;
    let on = s.enable || (!s.kind.starts_with("tree") && s.enforce_layers > 0);
    (!on).then_some(SupportPaintNote::SupportsOff)
}

/// [`support_paint_note`] for support enforcer volumes (Bambu warns the
/// same for them).
#[must_use]
pub fn support_volume_note(cfg: &PrintConfig, volumes: &Volumes) -> Option<SupportPaintNote> {
    if volumes.enforcers.is_empty() {
        return None;
    }
    let s = &cfg.support;
    let on = s.enable || (!s.kind.starts_with("tree") && s.enforce_layers > 0);
    (!on).then_some(SupportPaintNote::SupportsOff)
}

/// What [`support_paint_note`] reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupportPaintNote {
    /// The model has painted enforcers but supports are off
    /// (`enable_support` = 0): nothing is printed under them.
    SupportsOff,
}

impl std::fmt::Display for SupportPaintNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SupportsOff => f.write_str(
                "the model has painted support enforcers but supports are off (enable_support = 0): they are not printed",
            ),
        }
    }
}

use std::time::{Duration, Instant};

use nudl_geom::{Paths, Point};
use nudl_profile::PrintConfig;
use perimeters::LayerWidths;
use rayon::prelude::*;
use sc_mesh_core::IndexedMesh;

/// Why slicing failed.
#[derive(Debug)]
pub enum SliceError {
    /// The mesh could not be sliced (not closed, or broken topology).
    Mesh(sc_sl1cer::error::SliceError),
    /// Nothing to print: the mesh is empty or below the bed.
    Empty,
    /// Stopped early: [`Cancel`] asked for it.
    Cancelled,
    /// Some of [`slice_groups`]'s groups print nothing while others do:
    /// their indices (never dropped silently).
    EmptyGroups(Vec<usize>),
}

/// Stops a slice early when its result is no longer wanted: checked
/// between the stages and per layer in the walls and the infill, so a
/// slice stops within one layer's work or one stage. A stage cut short
/// leaves nothing usable: once set, the flag must stay set and the slice
/// ends in [`SliceError::Cancelled`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Cancel<'a>(Option<&'a std::sync::atomic::AtomicBool>);

impl<'a> Cancel<'a> {
    /// Never stops.
    pub const NEVER: Cancel<'static> = Cancel(None);

    /// Stops once `flag` is set.
    #[must_use]
    pub const fn on(flag: &'a std::sync::atomic::AtomicBool) -> Self {
        Self(Some(flag))
    }

    /// Whether the slice should stop.
    #[must_use]
    pub fn asked(self) -> bool {
        self.0.is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// `Err(Cancelled)` when the slice should stop.
    ///
    /// # Errors
    ///
    /// [`SliceError::Cancelled`].
    pub fn check(self) -> Result<(), SliceError> {
        if self.asked() { Err(SliceError::Cancelled) } else { Ok(()) }
    }
}

impl std::fmt::Display for SliceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mesh(e) => write!(f, "the mesh cannot be sliced: {e}"),
            Self::Empty => write!(f, "nothing to print"),
            Self::Cancelled => write!(f, "stopped: no longer wanted"),
            Self::EmptyGroups(g) => write!(f, "{} group(s) of objects print nothing", g.len()),
        }
    }
}

impl std::error::Error for SliceError {}

/// One object on the plate, for what Bambu decides per object: the auto
/// brim's width and the area the A1 levels before printing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlateObject {
    /// Its footprint on the bed (the XY convex hull of its mesh), mm.
    pub footprint: Vec<[f64; 2]>,
    /// Its bounding box on the bed, mm: `(min, max)`.
    pub bounds: ([f64; 3], [f64; 3]),
}

/// Slices `mesh` (bed coordinates, mm, resting on Z = 0) into toolpaths, as
/// one object.
///
/// # Errors
///
/// See [`SliceError`].
pub fn slice(mesh: &IndexedMesh, cfg: &PrintConfig) -> Result<SlicedPrint, SliceError> {
    slice_plate(mesh, &[], cfg)
}

/// Slices `mesh`, the plate's objects merged, knowing which `objects` it
/// holds (empty: the whole mesh is one object). Each first-layer island
/// belongs to the object whose footprint covers most of it.
///
/// # Errors
///
/// See [`SliceError`].
pub fn slice_plate(mesh: &IndexedMesh, objects: &[PlateObject], cfg: &PrintConfig) -> Result<SlicedPrint, SliceError> {
    slice_plate_painted(mesh, objects, &SupportFacets::default(), cfg)
}

/// [`slice_plate`] with painted supports: `paint` holds the enforcer and
/// blocker triangles in the same bed space as `mesh` (see
/// `nudl_model::support_facets_by_slot`). Bambu's rules apply (see
/// [`support_paint_note`] for when the painting cannot take effect).
///
/// # Errors
///
/// See [`SliceError`].
pub fn slice_plate_painted(
    mesh: &IndexedMesh,
    objects: &[PlateObject],
    paint: &SupportFacets,
    cfg: &PrintConfig,
) -> Result<SlicedPrint, SliceError> {
    slice_plate_volumes(mesh, objects, paint, &Volumes::default(), cfg)
}

/// [`slice_plate_painted`] with Bambu's non-printing volumes (see
/// [`Volumes`]): modifiers split the layers into print regions with their
/// own settings, negative volumes are cut out of `mesh`, and support
/// enforcer and blocker volumes join the painted supports. `mesh` holds the
/// printed parts only.
///
/// # Errors
///
/// See [`SliceError`].
pub fn slice_plate_volumes(
    mesh: &IndexedMesh,
    objects: &[PlateObject],
    paint: &SupportFacets,
    volumes: &Volumes,
    cfg: &PrintConfig,
) -> Result<SlicedPrint, SliceError> {
    slice_plate_until(mesh, objects, paint, volumes, cfg, Cancel::NEVER)
}

/// [`slice_plate_volumes`] that stops early when `cancel` asks.
///
/// # Errors
///
/// See [`SliceError`].
pub fn slice_plate_until(
    mesh: &IndexedMesh,
    objects: &[PlateObject],
    paint: &SupportFacets,
    volumes: &Volumes,
    cfg: &PrintConfig,
    cancel: Cancel<'_>,
) -> Result<SlicedPrint, SliceError> {
    let group = ObjectGroup {
        mesh,
        objects,
        paint,
        volumes,
        cfg,
        layer_ranges: &[],
        layer_profile: &[],
    };
    slice_groups(std::slice::from_ref(&group), cfg, cancel)
}

/// Objects of a plate that slice with one configuration (Bambu slices each
/// object with its own `PrintObjectConfig`; objects with the same one slice
/// together here, as the merged plate always did).
#[derive(Clone, Copy, Debug)]
pub struct ObjectGroup<'a> {
    /// The group's printed parts merged, in bed space.
    pub mesh: &'a IndexedMesh,
    /// Its objects (empty: the whole mesh is one object).
    pub objects: &'a [PlateObject],
    pub paint: &'a SupportFacets,
    pub volumes: &'a Volumes,
    /// Its configuration: the plate's with the objects' own settings over it.
    pub cfg: &'a PrintConfig,
    /// Layer ranges with a height of their own (bed Z), which change the
    /// group's layers (Bambu's `layer_height_profile_from_ranges`).
    pub layer_ranges: &'a [LayerHeightRange],
    /// The objects' own layer height profile (Bambu's
    /// `ModelObject::layer_height_profile`, `z, h` pairs from their bottom;
    /// empty: none), used when it fits them, else `layer_ranges`
    /// ([`layer_profile::update_layer_height_profile`]).
    pub layer_profile: &'a [f64],
}

/// Slices a plate whose objects are in `groups`, each with its own
/// configuration, as Bambu does with per-object settings: each group's
/// layers on their own heights, laid together by Z
/// (`collect_layers_to_print`: layers within 0.1 µm print as one), then the
/// plate's skirt and brim with `cfg`, the plate's configuration (each
/// object's brim as its group's settings say). One group is exactly
/// [`slice_plate_until`].
///
/// # Errors
///
/// See [`SliceError`]; [`SliceError::Empty`] when no group prints anything.
pub fn slice_groups(groups: &[ObjectGroup<'_>], cfg: &PrintConfig, cancel: Cancel<'_>) -> Result<SlicedPrint, SliceError> {
    slice_groups_by(groups, cfg, cancel, groups_at_once(rayon::current_num_threads()))
}

/// How many groups slice at once on `threads` threads: a quarter of them
/// (each group spreads its layers over every thread), at least two. All at
/// once held every group's layers together (twenty supported Benchies: 1.8
/// GB on 16 threads, 1.6 GB sliced as one); four at a time peak at 1.4 GB
/// in 30 s instead of 25.
fn groups_at_once(threads: usize) -> usize {
    (threads / 4).max(2)
}

/// [`slice_groups`], `at_once` groups at a time.
fn slice_groups_by(groups: &[ObjectGroup<'_>], cfg: &PrintConfig, cancel: Cancel<'_>, at_once: usize) -> Result<SlicedPrint, SliceError> {
    if let [g] = groups {
        let body = slice_body(g, &[], cancel)?;
        return finish(vec![body], cfg, cancel);
    }
    // Each group's support keeps away from the other groups' objects (as
    // the plate sliced as one kept it away from every object).
    let mut bodies: Vec<Result<Body, SliceError>> = Vec::with_capacity(groups.len());
    for start in (0..groups.len()).step_by(at_once.max(1)) {
        let end = (start + at_once).min(groups.len());
        let chunk: Vec<Result<Body, SliceError>> = (start..end)
            .into_par_iter()
            .map(|k| {
                let others: Vec<&IndexedMesh> = groups.iter().enumerate().filter(|&(j, _)| j != k).map(|(_, o)| o.mesh).collect();
                slice_body(&groups[k], &others, cancel)
            })
            .collect();
        bodies.extend(chunk);
    }
    let mut kept = Vec::with_capacity(bodies.len());
    let mut empty = Vec::new();
    for (k, b) in bodies.into_iter().enumerate() {
        match b {
            Ok(b) => kept.push(b),
            Err(SliceError::Empty) => empty.push(k),
            Err(e) => return Err(e),
        }
    }
    if kept.is_empty() {
        return Err(SliceError::Empty);
    }
    if !empty.is_empty() {
        return Err(SliceError::EmptyGroups(empty));
    }
    finish(kept, cfg, cancel)
}

/// Bambu's refusal of organic supports on variable layer heights
/// (`Print::validate`): an object with support material
/// (`PrintObject::has_support_material`: `enable_support`, enforced layers
/// or a raft, `has_raft`), a tree with `support_style` `tree_organic`, and
/// custom layering (`has_custom_layering`: layer ranges, bed Z, or its own
/// layer height `profile`) that changes its heights up to its top `top`
/// (bed Z). `cfg` is the object's own configuration, as Bambu's
/// `PrintObject` has it. The default style turns hybrid there instead.
#[must_use]
pub fn organic_tree_on_variable_layers(cfg: &PrintConfig, has_raft: bool, ranges: &[LayerHeightRange], profile: &[f64], top: f64) -> bool {
    let s = &cfg.support;
    (s.enable || s.enforce_layers > 0 || has_raft)
        && s.kind.starts_with("tree")
        && s.style == "tree_organic"
        && (!ranges.is_empty() || !profile.is_empty())
        && !layers::layers_fixed(top, cfg, profile, ranges)
}

/// One group sliced up to its own layers' toolpaths (support included),
/// before the plate's skirt and brim.
struct Body {
    layers: Vec<LayerToolpaths>,
    /// What the skirt may go around, with each layer's top Z: the first
    /// layer's outline before the elephant foot compensation, then the
    /// slices of the next layers, as high as any group's skirt can reach
    /// (`skirt_height` layers of at most a nozzle each).
    skirt_outlines: Vec<(f64, nudl_geom::ExPolygons)>,
    /// The top of its `skirt_height`-th layer (Bambu's per-object skirt Z).
    skirt_z: f64,
    /// The first layer's slices (after the compensation).
    first_slices: nudl_geom::ExPolygons,
    /// Its objects' first layers, for the brim, with the group's brim
    /// settings.
    brim: Vec<brim::BrimObject>,
    /// Its objects' XY bounding boxes, mm.
    object_boxes: Vec<((f64, f64), (f64, f64))>,
    timings: Vec<(&'static str, Duration)>,
}

fn slice_body(group: &ObjectGroup<'_>, others: &[&IndexedMesh], cancel: Cancel<'_>) -> Result<Body, SliceError> {
    let ObjectGroup {
        mesh,
        objects,
        paint,
        volumes,
        cfg,
        layer_ranges,
        layer_profile,
    } = *group;
    let mut timings = Vec::new();
    let mut clock = Instant::now();
    // Each stage's time; the slice stops there when asked.
    let mut lap = |name: &'static str, timings: &mut Vec<(&'static str, Duration)>| -> Result<(), SliceError> {
        timings.push((name, clock.elapsed()));
        clock = Instant::now();
        cancel.check()
    };

    let max_z = mesh
        .vertices()
        .iter()
        .map(|v| f64::from(v[2]))
        .fold(f64::NEG_INFINITY, f64::max);
    // A layer height profile spans the whole object (Bambu's
    // `object_print_z_height`), which one filament's part of it may not
    // reach.
    let object_top = objects.iter().map(|o| o.bounds.1[2]).fold(max_z, f64::max);
    let profile = layers::object_profile(object_top, cfg, layer_profile, layer_ranges);
    let specs = if let Some(profile) = &profile {
        layers::plan_profile(object_top, cfg, profile)
    } else if cfg.adaptive_layers {
        layers::plan_adaptive(mesh, max_z, cfg)
    } else {
        layers::plan(max_z, cfg)
    };
    if specs.is_empty() {
        return Err(SliceError::Empty);
    }
    // Layer ranges or a profile that change the heights make the object one
    // of variable layer heights for Bambu (`has_variable_layer_heights`),
    // whose default tree is then the hybrid one: the organic tree works with
    // one height (its branches started in mid-air past a 0.06 mm range).
    let variable;
    let cfg = if profile.is_some() && !cfg.adaptive_layer_height && !layers::layers_fixed(object_top, cfg, layer_profile, layer_ranges) {
        variable = PrintConfig { adaptive_layer_height: true, ..cfg.clone() };
        &variable
    } else {
        cfg
    };
    let regions = volumes::Regions::generate(mesh, volumes, cfg);
    // The fill patterns' and the fuzzy skin noise's origin: each object's
    // bounding box centre (Bambu's object coordinates).
    let fill_objects = fill_origins(mesh, objects);
    let origin_of = |isl: &perimeters::IslandWalls| island_origin(isl, &fill_objects);
    // Seam visibility only needs the mesh: it runs beside slicing and the
    // walls.
    let seam_setup = seam::SeamPosition::parse(&cfg.seam_position);
    let (visibility, front) = rayon::join(
        || seam::Visibility::for_setup(mesh, seam_setup),
        || -> Result<_, SliceError> {
            let t = Instant::now();
            let negative = if volumes.negatives.is_empty() {
                None
            } else {
                Some(volumes::slice_volumes(&volumes.negatives, &specs, cfg.resolution, cfg.slice_closing_radius)?)
            };
            let (mut slices, first_uncompensated) = layers::slice_layers(mesh, &specs, cfg, negative.as_deref())?;
            cancel.check()?;
            let mut specs = specs.clone();
            // Layers above the last one with anything in it are not printed.
            while slices.last().is_some_and(Vec::is_empty) {
                slices.pop();
                specs.pop();
            }
            if slices.is_empty() {
                return Err(SliceError::Empty);
            }
            // The print regions of each layer (`slices_to_regions`).
            let split = match &regions {
                Some(r) => {
                    let cuts = volumes
                        .modifiers
                        .par_iter()
                        .enumerate()
                        .map(|(m, v)| if r.modifier_used(m) { volumes::slice_modifier(v, &specs, cfg.resolution, cfg.slice_closing_radius) } else { Ok(Vec::new()) })
                        .collect::<Result<Vec<_>, _>>()?;
                    r.split(&slices, &cuts)
                }
                None => Vec::new(),
            };
            // The painted fuzzy skin of each layer (Bambu segments it right
            // after slicing, before the walls).
            let fuzzy_bands = {
                let configs: Vec<&PrintConfig> = match &regions {
                    Some(r) => r.configs.iter().collect(),
                    None => vec![cfg],
                };
                let slice_z: Vec<f64> = specs.iter().map(|s| s.slice_z).collect();
                fuzzy::painted_bands(&slices, &slice_z, &paint.fuzzy, &configs)
            };
            let band = |i: usize| fuzzy_bands.get(i).filter(|b| !b.is_empty());
            let t_slice = t.elapsed();
            let widths: Vec<LayerWidths> = (0..specs.len())
                .map(|i| LayerWidths::for_layer(cfg, i == 0))
                .collect();
            let outlines: Vec<Paths> = slices.par_iter().map(|s| nudl_geom::to_paths(s)).collect();
            let nb = |i: usize| perimeters::Neighbours {
                upper: outlines.get(i + 1),
                lower: if i > 0 { outlines.get(i - 1) } else { None },
            };
            let (walls, region_walls) = match &regions {
                None => {
                    let walls: Vec<Vec<perimeters::IslandWalls>> = (0..slices.len())
                        .into_par_iter()
                        .map(|i| if cancel.asked() { Vec::new() } else { perimeters::make_walls(&slices[i], specs[i].height(), &widths[i], cfg, nb(i)) })
                        .collect();
                    (walls, None)
                }
                Some(r) => {
                    // Per layer: its islands, and each island's region with each region's infill area.
                    // ...and whether its walls may slow down by overhang degree.
                    type LayerRegionWalls = (Vec<perimeters::IslandWalls>, ((Vec<usize>, Vec<Paths>), bool));
                    let rw: Vec<LayerRegionWalls> = (0..slices.len())
                        .into_par_iter()
                        .map(|i| {
                            if cancel.asked() {
                                return (Vec::new(), ((Vec::new(), Vec::new()), true));
                            }
                            let w: Vec<LayerWidths> = r.configs.iter().map(|c| LayerWidths::for_layer(c, i == 0)).collect();
                            let at = volumes::WallsAt { layer: i, slice_z: specs[i].slice_z, origin_of: &origin_of };
                            let mut out = volumes::make_walls(at, &split[i], specs[i].height(), &w, &r.configs, nb(i), band(i));
                            // Gap fill of a slower region.
                            for (isl, &reg) in out.islands.iter_mut().zip(&out.island_region) {
                                let cap = volumes::speed_cap(cfg, &r.configs[reg], Role::GapFill, i == 0);
                                if cap > 0.0 {
                                    for p in &mut isl.gap_fill {
                                        p.speed_cap = cap;
                                    }
                                }
                            }
                            (out.islands, ((out.island_region, out.fills), out.overhang_degrees))
                        })
                        .collect();
                    let (walls, info): (Vec<_>, Vec<_>) = rw.into_iter().unzip();
                    let (info, degrees): (Vec<_>, Vec<_>) = info.into_iter().unzip();
                    (walls, Some((info, degrees)))
                }
            };
            let t_walls = t.elapsed() - t_slice;
            Ok((slices, first_uncompensated, specs, widths, outlines, walls, region_walls, split, fuzzy_bands, (t_slice, t_walls)))
        },
    );
    let (slices, first_uncompensated, specs, widths, outlines, mut walls, region_walls, split, fuzzy_bands, (t_slice, t_walls)) =
        front?;
    cancel.check()?;
    // Fuzzy skin moves the wall loops before anything follows them (Bambu
    // fuzzes the loop polygons in the perimeter generator; per region, in
    // `volumes::make_walls`).
    let (region_walls, overhang_degrees) =
        if let Some((info, degrees)) = region_walls {
            (Some(info), degrees)
        } else {
            let degrees: Vec<bool> = walls
                .par_iter_mut()
                .enumerate()
                .map(|(i, islands)| {
                    // Painted fuzzy skin: the painted region's area, or all
                    // of it when the layer is painted all round.
                    let (base, regions) = match fuzzy_bands.get(i).filter(|b| !b.is_empty()) {
                        Some(band) => fuzzy::painted_regions(&[(&slices[i], &cfg.fuzzy_skin)], band),
                        None => (cfg.fuzzy_skin.clone(), Vec::new()),
                    };
                    fuzzy::apply(islands, i, specs[i].slice_z, &base, &regions, &origin_of);
                    fuzzy::allows_overhang_slowdown(&base, &regions)
                })
                .collect();
            (None, degrees)
        };
    lap("front", &mut timings)?;
    let total = timings.pop().map_or(Duration::ZERO, |t| t.1);
    timings.push(("slice", t_slice));
    timings.push(("perimeters", t_walls));
    // What the seam visibility added beside them.
    timings.push(("seam visibility", total.saturating_sub(t_slice + t_walls)));

    let seam_inputs: Vec<seam::LayerInput<'_>> = walls
        .iter()
        .enumerate()
        .map(|(i, islands)| seam::LayerInput {
            loops: islands
                .iter()
                .flat_map(|isl| isl.loops.iter())
                .filter(|l| (seam_setup == seam::SeamPosition::Random || l.depth == 0) && l.path.len() >= 3)
                .map(|l| &l.path)
                .collect(),
            slice_z: specs[i].slice_z,
            height: specs[i].height(),
            flow_width: widths[i].outer,
        })
        .collect();
    let seams = seam::place(visibility.as_ref(), &seam_inputs, &outlines, seam_setup, cfg.nozzle_diameter, cfg.seam_away_from_overhangs);
    drop(seam_inputs);
    lap("seams", &mut timings)?;

    // The fill patterns' origin: each object's bounding box centre (Bambu's
    // `Fill::_infill_direction`), `fill_objects` above.
    let fills: Vec<Paths> = walls
        .par_iter()
        .map(|islands| islands.iter().flat_map(|i| nudl_geom::to_paths(&i.fill_base)).collect())
        .collect();
    let info: Vec<surfaces::LayerInfo> = specs
        .iter()
        .map(|s| surfaces::LayerInfo {
            print_z: s.top,
            height: s.height(),
            fill_origin: fill_objects[0],
        })
        .collect();
    // Per print region (one, the plate's, without modifiers).
    let region_widths: Vec<Vec<LayerWidths>> = match &regions {
        Some(r) => r.configs.iter().map(|c| (0..specs.len()).map(|i| LayerWidths::for_layer(c, i == 0)).collect()).collect(),
        None => Vec::new(),
    };
    let (surfaces, lightning): (Vec<Vec<surfaces::LayerSurfaces>>, Vec<Option<fill::lightning::Lightning>>) = match (&regions, &region_walls) {
        (Some(r), Some(rw)) => {
            let own: Vec<Vec<Paths>> =
                (0..r.configs.len()).map(|k| split.par_iter().map(|l| nudl_geom::to_paths(&l[k])).collect()).collect();
            let fills_r: Vec<Vec<Paths>> = (0..r.configs.len()).map(|k| rw.iter().map(|(_, f)| f[k].clone()).collect()).collect();
            let inputs: Vec<surfaces::RegionLayers<'_>> = (0..r.configs.len())
                .map(|k| surfaces::RegionLayers {
                    own: &own[k],
                    fills: &fills_r[k],
                    widths: &region_widths[k],
                    cfg: &r.configs[k],
                })
                .collect();
            // The objects modifiers reach (Bambu's regions are per object).
            let multi: Option<Paths> = (objects.len() > 1).then(|| {
                let reached: Paths = objects
                    .iter()
                    .filter(|o| r.reaches(o.bounds))
                    .map(|o| o.footprint.iter().map(|p| nudl_geom::point_mm(p[0], p[1])).collect())
                    .collect();
                if reached.is_empty() { reached } else { nudl_geom::offset(&reached, nudl_geom::scaled(1.0) as f64, nudl_geom::Join::Miter) }
            });
            surfaces::classify_regions(&outlines, &inputs, &info, multi.as_ref(), &fill_objects).into_iter().unzip()
        }
        _ => {
            let (s, l) = surfaces::classify(&outlines, &fills, &info, &widths, cfg, &fill_objects);
            (vec![s], vec![l])
        }
    };
    lap("surfaces", &mut timings)?;

    let support_heights: Vec<support::Layer> = specs
        .iter()
        .map(|s| support::Layer {
            print_z: s.top,
            height: s.height(),
        })
        .collect();
    let slice_z: Vec<f64> = specs.iter().map(|s| s.slice_z).collect();
    let mut painted = support::paint::project(paint, &slice_z);
    if !volumes.enforcers.is_empty() || !volumes.blockers.is_empty() {
        let (enforcers, blockers) = rayon::join(
            || volumes::slice_volumes(&volumes.enforcers, &specs, cfg.resolution, 0.0),
            || volumes::slice_volumes(&volumes.blockers, &specs, cfg.resolution, 0.0),
        );
        painted.add_volumes(enforcers?, blockers?);
    }
    if paint.has_supports() || !volumes.enforcers.is_empty() || !volumes.blockers.is_empty() {
        lap("support paint", &mut timings)?;
    }
    // Bambu's own trees (slim, strong, hybrid) print on layers of their own.
    let tree = matches!(support::generator(cfg), support::Generator::Tree(_));
    let bridges: Vec<Vec<(nudl_geom::ExPolygons, f64)>> = if tree {
        (0..specs.len())
            .map(|i| {
                surfaces
                    .iter()
                    .flat_map(|r| r[i].bridges.iter())
                    .filter(|b| !b.internal)
                    .map(|b| (nudl_geom::union_ex(&b.area), b.angle_deg))
                    .collect()
            })
            .collect()
    } else {
        Vec::new()
    };
    let support_for = |collide: &[nudl_geom::ExPolygons]| {
        let support = support::generate(&slices, collide, &support_heights, &painted, cfg);
        let tree_layers = if tree {
            let ((x0, y0), (x1, y1)) = mesh_xy_bounds(mesh).unwrap_or(((0.0, 0.0), (0.0, 0.0)));
            let bbox = (nudl_geom::point_mm(x0, y0), nudl_geom::point_mm(x1, y1));
            support::generate_tree_layers(&slices, collide, &support_heights, bbox, bridges.clone(), &painted, cfg)
        } else {
            Vec::new()
        };
        (support, tree_layers)
    };
    let (mut support, mut tree_layers) = support_for(&slices);
    // The support keeps away from the other groups' objects it can reach:
    // those whose box comes within its reach (the XY distance, the
    // expansion, the first layer's 2 mm and a branch) of where this
    // support is. Made again with them, it may reach further: at most
    // three rounds.
    if !others.is_empty() && support::enabled(cfg, &painted) {
        let reach = nudl_geom::scaled(cfg.support.object_xy_distance + cfg.support.expansion.max(0.0) + 2.0 + cfg.support.tree_branch_diameter.max(cfg.support.line_width));
        let other_boxes: Vec<Option<(Point, Point)>> =
            others.iter().map(|m| mesh_xy_bounds(m).map(|((x0, y0), (x1, y1))| (nudl_geom::point_mm(x0, y0), nudl_geom::point_mm(x1, y1)))).collect();
        let mut cuts: Vec<Option<Vec<Paths>>> = vec![None; others.len()];
        for _ in 0..3 {
            let Some((lo, hi)) = support_bounds(&support, &tree_layers) else { break };
            let near: Vec<usize> = (0..others.len())
                .filter(|&j| cuts[j].is_none())
                .filter(|&j| other_boxes[j].is_some_and(|(a, b)| a.x <= hi.x + reach && b.x >= lo.x - reach && a.y <= hi.y + reach && b.y >= lo.y - reach))
                .collect();
            if near.is_empty() {
                break;
            }
            let new_cuts = near
                .par_iter()
                .map(|&j| volumes::slice_volume(others[j], &specs, cfg.resolution, cfg.slice_closing_radius))
                .collect::<Result<Vec<_>, _>>()?;
            for (j, c) in near.into_iter().zip(new_cuts) {
                cuts[j] = Some(c);
            }
            let collide: Vec<nudl_geom::ExPolygons> = slices
                .par_iter()
                .enumerate()
                .map(|(i, own)| {
                    let mut all = nudl_geom::to_paths(own);
                    for c in cuts.iter().flatten() {
                        all.extend(c.get(i).into_iter().flatten().cloned());
                    }
                    nudl_geom::union_ex(&all)
                })
                .collect();
            (support, tree_layers) = support_for(&collide);
        }
    }
    lap("support", &mut timings)?;

    let last_layer = specs.len() - 1;
    let infill: Vec<Vec<Vec<fill::FillGroup>>> = (0..specs.len())
        .into_par_iter()
        .map(|i| {
            if cancel.asked() {
                return Vec::new();
            }
            let mut fills = match &regions {
                Some(r) => {
                    let inputs: Vec<infill::RegionFill<'_>> = (0..r.configs.len())
                        .map(|k| infill::RegionFill {
                            surfaces: &surfaces[k][i],
                            widths: &region_widths[k][i],
                            cfg: &r.configs[k],
                            lightning: lightning[k].as_ref(),
                        })
                        .collect();
                    infill::make_region_fills(i, specs[i].height(), &walls[i], &inputs, specs[i].top, &fill_objects)
                }
                None => infill::make_fills(i, specs[i].height(), &walls[i], &surfaces[0][i], &widths[i], cfg, specs[i].top, &fill_objects, lightning[0].as_ref()),
            };
            // Ironing goes with the island it lies on, after its infill
            // (`order_layer` keeps it last).
            let ironing = ironing::make(
                &ironing::LayerIroning {
                    layer: i,
                    origin: fill_objects[0].0,
                    last: i == last_layer,
                    outline: &slices[i],
                    upper: slices.get(i + 1),
                    solid: Paths::new(),
                },
                cfg,
            );
            for group in ironing {
                let k = walls[i]
                    .iter()
                    .position(|isl| nudl_geom::contains(&isl.outline, group.paths[0].points[0]))
                    .unwrap_or(0);
                if let Some(f) = fills.get_mut(k) {
                    f.push(group);
                }
            }
            fills
        })
        .collect();
    lap("infill", &mut timings)?;

    let mut layers: Vec<LayerToolpaths> = walls
        .par_iter()
        .zip(infill)
        .enumerate()
        .map(|(i, (islands, fills))| {
            // Wall speed limits of the islands of slower regions.
            let caps: Vec<(f64, f64)> = match (&regions, &region_walls) {
                (Some(r), Some(rw)) => rw[i]
                    .0
                    .iter()
                    .map(|&k| {
                        let c = &r.configs[k];
                        (volumes::speed_cap(cfg, c, Role::OuterWall, i == 0), volumes::speed_cap(cfg, c, Role::InnerWall, i == 0))
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let ordered = ordering::order_layer(
                islands,
                fills,
                specs[i].height(),
                Point::new(0, 0),
                &seams,
                i,
                ordering::WallOrder::for_layer(cfg, i),
                &caps,
            );
            let (mut paths, mut speed_caps, mut overhang_degrees) = if i == 0 {
                (ordered, Vec::new(), Vec::new())
            } else {
                overhang::split_walls(ordered, &outlines[i], &outlines[i - 1], cfg, overhang_degrees[i])
            };
            // Paths with their own limit (the zonal pre-roof).
            if paths.iter().any(|p| p.speed_cap > 0.0) {
                speed_caps.resize(paths.len(), 0.0);
                for (c, p) in speed_caps.iter_mut().zip(&paths) {
                    if p.speed_cap > 0.0 {
                        *c = if *c > 0.0 { c.min(p.speed_cap) } else { p.speed_cap };
                    }
                }
            }
            // The support prints first (Bambu: support, then the islands),
            // chained as `GCode::extrude_support` does.
            let (mut chained, support_degrees) = support::layer_paths(&support, i, support_heights[i], cfg, &fill_objects);
            let mut support_islands = nudl_geom::ExPolygons::new();
            if !chained.is_empty() {
                let n = chained.len();
                pad_front(&mut speed_caps, n);
                if support_degrees.iter().any(|&d| d > 0.0) {
                    // The support's cooling areas: per-path degrees.
                    overhang_degrees.resize(paths.len(), 0.0);
                    overhang_degrees.splice(0..0, support_degrees);
                } else {
                    pad_front(&mut overhang_degrees, n);
                }
                chained.append(&mut paths);
                paths = chained;
                support_islands = support[i].islands();
            }
            LayerToolpaths {
                index: i,
                print_z: specs[i].top,
                height: specs[i].height(),
                paths,
                height_marks: Vec::new(),
                internal_regions: regions::internal(&outlines, i, cfg.outer_wall_line_width),
                overhang_regions: regions::overhangs(&outlines, i, cfg.outer_wall_line_width),
                speed_caps,
                overhang_degrees,
                support_islands,
            }
        })
        .collect();
    if !tree_layers.is_empty() {
        merge_tree_layers(&mut layers, tree_layers);
    }
    lap("ordering", &mut timings)?;

    let skirt_layers = (cfg.skirt_height as usize).min(layers.len()).min(slices.len());
    let skirt_z = skirt_layers.checked_sub(1).map_or(0.0, |k| specs[k].top);
    // Up to the highest any group's skirt can reach: its own first layers
    // and, on a plate of groups, the layers up to a coarser group's.
    let reach = (cfg.skirt_height as f64 * cfg.nozzle_diameter).max(skirt_z) + 1e-6;
    let skirt_outlines: Vec<(f64, nudl_geom::ExPolygons)> = slices
        .iter()
        .zip(&specs)
        .enumerate()
        .take_while(|(i, (_, spec))| *i < skirt_layers || spec.top <= reach)
        .map(|(i, (s, spec))| (spec.top, if i == 0 { first_uncompensated.clone() } else { s.clone() }))
        .collect();
    let mut brim = brim_objects(&first_uncompensated, objects, max_z);
    let own = brim::BrimOwn::of(cfg);
    for b in &mut brim {
        b.own = Some(own);
    }
    let object_boxes: Vec<((f64, f64), (f64, f64))> = if objects.is_empty() {
        mesh_xy_bounds(mesh).into_iter().collect()
    } else {
        objects.iter().map(|o| ((o.bounds.0[0], o.bounds.0[1]), (o.bounds.1[0], o.bounds.1[1]))).collect()
    };
    Ok(Body {
        layers,
        skirt_outlines,
        skirt_z,
        first_slices: slices.into_iter().next().unwrap_or_default(),
        brim,
        object_boxes,
        timings,
    })
}

/// The plate's skirt and brim over the groups' layers laid together
/// ([`merge_by_z`]), and the plate's bounds.
fn finish(mut bodies: Vec<Body>, cfg: &PrintConfig, cancel: Cancel<'_>) -> Result<SlicedPrint, SliceError> {
    let clock = Instant::now();
    let (mut layers, mut timings) = if let [b] = bodies.as_mut_slice() {
        (std::mem::take(&mut b.layers), std::mem::take(&mut b.timings))
    } else {
        let mut timings: Vec<(&'static str, Duration)> = Vec::new();
        for b in &mut bodies {
            for (name, d) in std::mem::take(&mut b.timings) {
                match timings.iter_mut().find(|(n, _)| *n == name) {
                    Some((_, t)) => *t += d,
                    None => timings.push((name, d)),
                }
            }
        }
        separate_supports(&mut bodies);
        let layers = merge_by_z(bodies.iter_mut().map(|b| std::mem::take(&mut b.layers)).collect());
        timings.push(("merge", clock.elapsed()));
        (layers, timings)
    };
    let clock = Instant::now();
    let objects: Vec<brim::BrimObject> = bodies.iter_mut().flat_map(|b| std::mem::take(&mut b.brim)).collect();
    // Bambu's `_make_skirt`: every object's layers up to the highest
    // object's `skirt_height`-th layer (one group: its first layers).
    let skirt_z = bodies.iter().map(|b| b.skirt_z).fold(0.0, f64::max) + 1e-6;
    let outline_points: Vec<Point> = bodies
        .iter()
        .flat_map(|b| b.skirt_outlines.iter())
        .filter(|(z, _)| *z <= skirt_z)
        .flat_map(|(_, s)| s.iter().flat_map(|p| p.contour.iter().copied()))
        .collect();
    let support_upto = (bodies.len() > 1).then_some(skirt_z);
    let mut hull = add_skirt_and_brim(&mut layers, outline_points, support_upto, &objects, cfg);
    timings.push(("brim", clock.elapsed()));
    cancel.check()?;

    // Bambu's `first_layer_projection`: every object's bounding box and the
    // first layer's convex hull (islands, support, brim, skirt).
    for b in &bodies {
        hull.extend(b.first_slices.iter().flat_map(|p| p.contour.iter().copied()));
    }
    if let Some(l) = layers.first() {
        hull.extend(l.support_islands.iter().flat_map(|p| p.contour.iter().copied()));
    }
    let mut leveling_bounds = points_bounds(&hull);
    let first_layer_bounds = layers
        .first()
        .map_or(((0.0, 0.0), (0.0, 0.0)), |l| xy_bounds(&l.paths));
    for &(lo, hi) in bodies.iter().flat_map(|b| b.object_boxes.iter()) {
        let (flo, fhi) = &mut leveling_bounds;
        *flo = (flo.0.min(lo.0), flo.1.min(lo.1));
        *fhi = (fhi.0.max(hi.0), fhi.1.max(hi.1));
    }
    let all = layers.iter().map(|l| xy_bounds(&l.paths)).fold(
        ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN)),
        |(lo, hi), (a, b)| ((lo.0.min(a.0), lo.1.min(a.1)), (hi.0.max(b.0), hi.1.max(b.1))),
    );
    let top = layers.last().map_or(0.0, |l| l.print_z);
    Ok(SlicedPrint {
        layers,
        first_layer_bounds,
        leveling_bounds,
        bounds: ((all.0.0, all.0.1, 0.0), (all.1.0, all.1.1, top)),
        timings,
    })
}

/// Each group's support keeps out of the supports of the groups before it
/// where their layers overlap in height (sliced apart, two groups' supports
/// may fill the same place: their first layers' pads spread 2 mm, side by
/// side; Bambu, slicing each object alone, refuses such a plate with its
/// conflict check). The earlier group keeps its support; the later one's
/// support paths are cut back from it by half their width, and pieces
/// shorter than two widths go. Plates sliced as one never get here.
fn separate_supports(bodies: &mut [Body]) {
    for k in 1..bodies.len() {
        let (before, rest) = bodies.split_at_mut(k);
        // (bottom, top, area, its box) of every support the groups before
        // print.
        let taken: Vec<(f64, f64, &nudl_geom::ExPolygons, (Point, Point))> = before
            .iter()
            .flat_map(|b| b.layers.iter())
            .filter(|l| !l.support_islands.is_empty())
            .map(|l| (l.print_z - l.height, l.print_z, &l.support_islands, points_box(l.support_islands.iter().flat_map(|p| p.contour.iter()))))
            .collect();
        if taken.is_empty() {
            continue;
        }
        rest[0].layers.par_iter_mut().for_each(|l| {
            if !l.paths.iter().any(|p| p.role.is_support()) {
                return;
            }
            let (lo, hi) = (l.print_z - l.height, l.print_z);
            // Only what can touch this layer's support (its box, grown by
            // a millimetre).
            let (mut blo, mut bhi) = points_box(l.paths.iter().filter(|p| p.role.is_support()).flat_map(|p| p.points.iter()));
            let mm = nudl_geom::scaled(1.0);
            (blo, bhi) = (Point::new(blo.x - mm, blo.y - mm), Point::new(bhi.x + mm, bhi.y + mm));
            let near: Paths = taken
                .iter()
                .filter(|(a, b, _, (tlo, thi))| b.min(hi) - a.max(lo) > 1e-4 && tlo.x <= bhi.x && thi.x >= blo.x && tlo.y <= bhi.y && thi.y >= blo.y)
                .flat_map(|(_, _, i, _)| nudl_geom::to_paths(i))
                .collect();
            if near.is_empty() {
                return;
            }
            let near = nudl_geom::union(&near);
            let mut paths = Vec::with_capacity(l.paths.len());
            let mut caps = Vec::new();
            let mut degrees = Vec::new();
            // The other supports grown by half of each width met.
            let mut grown: Vec<(u64, Paths)> = Vec::new();
            for (pi, p) in std::mem::take(&mut l.paths).into_iter().enumerate() {
                let cap = l.speed_caps.get(pi).copied();
                let degree = l.overhang_degrees.get(pi).copied();
                let pieces = if p.role.is_support() {
                    let key = p.width.to_bits();
                    if !grown.iter().any(|(k, _)| *k == key) {
                        let half = nudl_geom::scaled(p.width / 2.0 + 0.05) as f64;
                        grown.push((key, nudl_geom::offset(&near, half, nudl_geom::Join::Miter)));
                    }
                    let clip = &grown.iter().find(|(k, _)| *k == key).map_or(&near, |(_, g)| g);
                    let mut line = p.points.clone();
                    if p.closed {
                        line.push(p.points[0]);
                    }
                    let kept = nudl_geom::difference_polylines(&vec![line.clone()], clip);
                    let reversed: Vec<Point> = line.iter().rev().copied().collect();
                    if kept.len() == 1 && (kept[0] == line || kept[0] == reversed) {
                        vec![p]
                    } else {
                        let min = 2.0 * p.width;
                        kept.into_iter()
                            .map(|pts| ExtrusionPath { points: pts, closed: false, ..p.clone() })
                            .filter(|q| q.points.len() >= 2 && q.length_mm() >= min)
                            .collect()
                    }
                } else {
                    vec![p]
                };
                for q in pieces {
                    if let Some(c) = cap {
                        caps.push(c);
                    }
                    if let Some(d) = degree {
                        degrees.push(d);
                    }
                    paths.push(q);
                }
            }
            l.paths = paths;
            if !l.speed_caps.is_empty() {
                l.speed_caps = caps;
            }
            if !l.overhang_degrees.is_empty() {
                l.overhang_degrees = degrees;
            }
            let islands = nudl_geom::to_paths(&l.support_islands);
            l.support_islands = nudl_geom::difference_ex(&islands, &near);
        });
    }
}

/// Bambu's `collect_layers_to_print` for several objects: every group's
/// layers sorted by `print_z`, those within libslic3r's `EPSILON` printed as
/// one layer at their mean Z. In a shared layer the groups print one after
/// the other, each starting nearest to where the one before ended.
fn merge_by_z(groups: Vec<Vec<LayerToolpaths>>) -> Vec<LayerToolpaths> {
    const EPSILON: f64 = 1e-4;
    let mut order: Vec<(f64, usize, usize)> = groups
        .iter()
        .enumerate()
        .flat_map(|(g, ls)| ls.iter().enumerate().map(move |(i, l)| (l.print_z, g, i)))
        .collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut groups: Vec<Vec<Option<LayerToolpaths>>> = groups.into_iter().map(|ls| ls.into_iter().map(Some).collect()).collect();
    let mut out: Vec<LayerToolpaths> = Vec::new();
    let mut at = Point::new(0, 0);
    let mut i = 0;
    while i < order.len() {
        let zmax = order[i].0 + EPSILON;
        let mut j = i + 1;
        while j < order.len() && order[j].0 <= zmax {
            j += 1;
        }
        let print_z = 0.5 * (order[i].0 + order[j - 1].0);
        let mut parts: Vec<(usize, LayerToolpaths)> = order[i..j].iter().filter_map(|&(_, g, k)| groups[g][k].take().map(|l| (g, l))).collect();
        // Bambu's layer height marker: the step from the layer below.
        let below = out.last().map_or(0.0, |l: &LayerToolpaths| l.print_z);
        let mut merged = LayerToolpaths {
            index: out.len(),
            print_z,
            height: print_z - below,
            ..LayerToolpaths::default()
        };
        while !parts.is_empty() {
            // The part whose first path starts nearest.
            let next = (0..parts.len())
                .min_by_key(|&k| {
                    parts[k].1.paths.first().map_or(i128::MAX, |p| {
                        let q = p.first_point();
                        let (dx, dy) = (i128::from(q.x - at.x), i128::from(q.y - at.y));
                        dx * dx + dy * dy
                    })
                })
                .unwrap_or(0);
            let (group, l) = parts.remove(next);
            if let Some(p) = l.paths.last() {
                at = p.last_point();
            }
            let n = merged.paths.len();
            if !l.paths.is_empty() {
                merged.height_marks.push(PartMark { first: n, height: l.height, group });
            }
            if !l.speed_caps.is_empty() || !merged.speed_caps.is_empty() {
                merged.speed_caps.resize(n, 0.0);
                merged.speed_caps.extend(l.speed_caps.iter().copied());
                merged.speed_caps.resize(n + l.paths.len(), 0.0);
            }
            if !l.overhang_degrees.is_empty() || !merged.overhang_degrees.is_empty() {
                merged.overhang_degrees.resize(n, 0.0);
                merged.overhang_degrees.extend(l.overhang_degrees.iter().copied());
                merged.overhang_degrees.resize(n + l.paths.len(), 0.0);
            }
            merged.paths.extend(l.paths);
            merged.internal_regions.extend(l.internal_regions);
            merged.overhang_regions.extend(l.overhang_regions);
            merged.support_islands.extend(l.support_islands);
        }
        out.push(merged);
        i = j;
    }
    out
}

/// The first layer's islands per object, with each object's height, for the
/// brim (Bambu's volume groups, one per object here).
fn brim_objects(first: &nudl_geom::ExPolygons, objects: &[PlateObject], max_z: f64) -> Vec<brim::BrimObject> {
    if objects.len() <= 1 {
        let height = objects.first().map_or(max_z, |o| o.bounds.1[2] - o.bounds.0[2]);
        return vec![brim::BrimObject {
            islands: first.clone(),
            height,
            own: None,
        }];
    }
    let footprints: Vec<Paths> = objects
        .iter()
        .map(|o| vec![o.footprint.iter().map(|p| nudl_geom::point_mm(p[0], p[1])).collect()])
        .collect();
    let mut groups: Vec<brim::BrimObject> = objects
        .iter()
        .map(|o| brim::BrimObject {
            islands: Vec::new(),
            height: o.bounds.1[2] - o.bounds.0[2],
            own: None,
        })
        .collect();
    for island in first {
        let paths = island.to_paths();
        let overlap = |k: usize| -> f64 {
            nudl_geom::intersection(&paths, &footprints[k]).iter().map(|p| nudl_geom::area(p).abs()).sum()
        };
        let (cx, cy) = {
            let (lo, hi) = island.bounds();
            (nudl_geom::unscaled(lo.x + hi.x) / 2.0, nudl_geom::unscaled(lo.y + hi.y) / 2.0)
        };
        let centre_dist = |k: usize| -> f64 {
            let (lo, hi) = objects[k].bounds;
            ((lo[0] + hi[0]) / 2.0 - cx).hypot((lo[1] + hi[1]) / 2.0 - cy)
        };
        let areas: Vec<f64> = (0..objects.len()).map(overlap).collect();
        let best = if areas.iter().any(|&a| a > 0.0) {
            (0..objects.len()).fold(0, |b, k| if areas[k] > areas[b] { k } else { b })
        } else {
            (0..objects.len()).fold(0, |b, k| if centre_dist(k) < centre_dist(b) { k } else { b })
        };
        groups[best].islands.push(island.clone());
    }
    groups
}

/// The box of `points`, units (empty: an inverted box).
fn points_box<'a>(points: impl Iterator<Item = &'a Point>) -> (Point, Point) {
    let mut lo = Point::new(i64::MAX, i64::MAX);
    let mut hi = Point::new(i64::MIN, i64::MIN);
    for p in points {
        lo = Point::new(lo.x.min(p.x), lo.y.min(p.y));
        hi = Point::new(hi.x.max(p.x), hi.y.max(p.y));
    }
    (lo, hi)
}

/// Where a group's support is, in units: the box of every support area and
/// tree layer (`None` when it has none).
fn support_bounds(support: &[support::SupportLayer], tree: &[support::PrintLayer]) -> Option<(Point, Point)> {
    let mut lo = Point::new(i64::MAX, i64::MAX);
    let mut hi = Point::new(i64::MIN, i64::MIN);
    let points = support
        .iter()
        .flat_map(|l| l.base.iter().chain(&l.roof).chain(&l.floor))
        .flatten()
        .chain(tree.iter().flat_map(|t| t.islands.iter().flat_map(|p| p.contour.iter())));
    for p in points {
        lo = Point::new(lo.x.min(p.x), lo.y.min(p.y));
        hi = Point::new(hi.x.max(p.x), hi.y.max(p.y));
    }
    (lo.x <= hi.x).then_some((lo, hi))
}

/// The mesh's XY bounds, mm (`None` when it has no vertex).
fn mesh_xy_bounds(mesh: &IndexedMesh) -> Option<((f64, f64), (f64, f64))> {
    let v = mesh.vertices();
    if v.is_empty() {
        return None;
    }
    let mut lo = (f64::MAX, f64::MAX);
    let mut hi = (f64::MIN, f64::MIN);
    for p in v {
        let (x, y) = (f64::from(p[0]), f64::from(p[1]));
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    Some((lo, hi))
}

/// Bounds of `points`, mm: `(min, max)`.
fn points_bounds(points: &[Point]) -> ((f64, f64), (f64, f64)) {
    let mut lo = (f64::MAX, f64::MAX);
    let mut hi = (f64::MIN, f64::MIN);
    for p in points {
        let (x, y) = (nudl_geom::unscaled(p.x), nudl_geom::unscaled(p.y));
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    (lo, hi)
}

/// Puts Bambu's skirt and brim at the start of the first layers: skirt, then
/// brim, then the object (Bambu's `GCode::process_layer` order). Returns the
/// points they add to the first layer's convex hull: the brim's area and the
/// skirt's outer edge. `outline_points` are the objects' outlines on the
/// skirt's layers (the first one before the elephant foot compensation).
fn add_skirt_and_brim(
    layers: &mut [LayerToolpaths],
    outline_points: Vec<Point>,
    support_upto: Option<f64>,
    objects: &[brim::BrimObject],
    cfg: &PrintConfig,
) -> Vec<Point> {
    let mut hull = Vec::new();
    if layers.is_empty() {
        return hull;
    }
    let support_islands = layers[0].support_islands.clone();
    let brim = brim::make_brim(objects, &support_islands, cfg);
    hull.extend(brim.area.iter().flat_map(|p| p.contour.iter().copied()));
    // The skirt goes around everything printed up to its height, and the
    // brim (Bambu's first layer convex hull, which only exists with a brim).
    let skirt_layers = (cfg.skirt_height as usize).min(layers.len());
    let mut skirt = Paths::new();
    if cfg.skirt_loops > 0 && skirt_layers > 0 {
        let mut points = outline_points;
        // The support printed on those layers (on a plate of groups, up to
        // the skirt's Z, as Bambu's).
        let upto = support_upto.map_or(skirt_layers, |z| layers.iter().take_while(|l| l.print_z <= z).count());
        for l in layers.iter().take(upto) {
            points.extend(l.paths.iter().filter(|p| p.role.is_support()).flat_map(|p| p.points.iter().copied()));
        }
        if !brim.loops.is_empty() {
            points.extend(brim.area.iter().flat_map(|p| p.contour.iter().copied()));
            points.extend(support_islands.iter().flat_map(|p| p.contour.iter().copied()));
        }
        skirt = brim::make_skirt(&points, cfg);
        // Bambu's `m_skirt_convex_hull`: the skirt's outer edge.
        let half = nudl_geom::scaled(0.5 * brim::brim_spacing(cfg)) as f64;
        hull.extend(nudl_geom::offset(&skirt, half, nudl_geom::Join::Round).into_iter().flatten());
    }
    for (i, layer) in layers.iter_mut().enumerate().take(skirt_layers.max(1)) {
        let mut head = if i < skirt_layers {
            brim::skirt_paths(&skirt, layer.height, cfg)
        } else {
            Vec::new()
        };
        if i == 0 {
            // Skirt, the support, then the brim.
            let k = layer.paths.iter().take_while(|p| p.role.is_support()).count();
            let brim_paths = brim::brim_paths(&brim, cfg);
            if !brim_paths.is_empty() {
                let rest = layer.paths.split_off(k);
                insert_zeros(&mut layer.speed_caps, k, brim_paths.len());
                insert_zeros(&mut layer.overhang_degrees, k, brim_paths.len());
                for m in layer.height_marks.iter_mut().filter(|m| m.first >= k) {
                    m.first += brim_paths.len();
                }
                layer.paths.extend(brim_paths.iter().cloned());
                layer.paths.extend(rest);
            }
        }
        if head.is_empty() {
            continue;
        }
        let n = head.len();
        pad_front(&mut layer.speed_caps, n);
        pad_front(&mut layer.overhang_degrees, n);
        for m in &mut layer.height_marks {
            m.first += n;
        }
        head.append(&mut layer.paths);
        layer.paths = head;
    }
    hull
}

/// `n` zeros in front of a per-path list (kept empty when empty).
/// Puts the tree support's own layers in: a layer at an object layer's
/// `print_z` prints first on it, the others are layers of their own,
/// support only (Bambu's `collect_layers_to_print` pairs them by Z).
fn merge_tree_layers(layers: &mut Vec<LayerToolpaths>, tree: Vec<support::PrintLayer>) {
    const EPSILON: f64 = 1e-4;
    let mut extra: Vec<LayerToolpaths> = Vec::new();
    for t in tree {
        let mut paths = Vec::new();
        let mut degrees = Vec::new();
        let groups = t.groups.into_iter().zip(t.cooling.into_iter().map(|c| if c { 10.0 } else { 0.0 })).collect();
        ordering::chain_groups_tagged(groups, Point::new(0, 0), &mut paths, &mut degrees);
        if paths.is_empty() {
            continue;
        }
        // Bambu's overhang degree 10 on supports in its cooldown areas.
        let cooled = degrees.iter().any(|&d| d > 0.0);
        if let Some(l) = layers.iter_mut().find(|l| (l.print_z - t.print_z).abs() < EPSILON) {
            let n = paths.len();
            pad_front(&mut l.speed_caps, n);
            if cooled {
                let rest = l.paths.len();
                l.overhang_degrees.resize(rest, 0.0);
                degrees.append(&mut l.overhang_degrees);
                l.overhang_degrees = degrees;
            } else {
                pad_front(&mut l.overhang_degrees, n);
            }
            paths.append(&mut l.paths);
            l.paths = paths;
            if !t.islands.is_empty() {
                let mut all = nudl_geom::to_paths(&l.support_islands);
                all.extend(nudl_geom::to_paths(&t.islands));
                l.support_islands = nudl_geom::union_ex(&all);
            }
        } else {
            let index = layers.iter().rposition(|l| l.print_z < t.print_z).map_or(0, |k| layers[k].index);
            extra.push(LayerToolpaths {
                index,
                print_z: t.print_z,
                height: t.height,
                height_marks: Vec::new(),
                paths,
                internal_regions: Paths::new(),
                overhang_regions: Paths::new(),
                speed_caps: Vec::new(),
                overhang_degrees: if cooled { degrees } else { Vec::new() },
                support_islands: t.islands,
            });
        }
    }
    if !extra.is_empty() {
        layers.extend(extra);
        layers.sort_by(|a, b| a.print_z.total_cmp(&b.print_z));
    }
}

fn pad_front(v: &mut Vec<f64>, n: usize) {
    if !v.is_empty() {
        v.splice(0..0, std::iter::repeat_n(0.0, n));
    }
}

/// `n` zeros at index `at` of a per-path list (kept empty when empty).
fn insert_zeros(v: &mut Vec<f64>, at: usize, n: usize) {
    if v.len() > at {
        v.splice(at..at, std::iter::repeat_n(0.0, n));
    }
}

/// Bounds of every point of `paths`, mm: `(min, max)`.
fn xy_bounds(paths: &[ExtrusionPath]) -> ((f64, f64), (f64, f64)) {
    let mut lo = (f64::MAX, f64::MAX);
    let mut hi = (f64::MIN, f64::MIN);
    for p in paths.iter().flat_map(|p| p.points.iter()) {
        let (x, y) = (nudl_geom::unscaled(p.x), nudl_geom::unscaled(p.y));
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    (lo, hi)
}

/// Each object's bounding box centre and the half side of a square that
/// covers it turned any way (units), the whole mesh first: where the fill
/// patterns are anchored.
fn fill_origins(mesh: &IndexedMesh, objects: &[PlateObject]) -> Vec<(Point, i64)> {
    let origin = |lo: (f64, f64), hi: (f64, f64)| {
        let c = nudl_geom::point_mm(f64::midpoint(lo.0, hi.0), f64::midpoint(lo.1, hi.1));
        let half = (hi.0 - lo.0).max(hi.1 - lo.1) / 2.0 * std::f64::consts::SQRT_2;
        (c, nudl_geom::scaled(half))
    };
    let mut lo = (f64::MAX, f64::MAX);
    let mut hi = (f64::MIN, f64::MIN);
    for v in mesh.vertices() {
        lo = (lo.0.min(f64::from(v[0])), lo.1.min(f64::from(v[1])));
        hi = (hi.0.max(f64::from(v[0])), hi.1.max(f64::from(v[1])));
    }
    let mut out = vec![origin(lo, hi)];
    out.extend(objects.iter().map(|o| origin((o.bounds.0[0], o.bounds.0[1]), (o.bounds.1[0], o.bounds.1[1]))));
    out
}

/// The centre of the object an island belongs to (`origins` as
/// [`fill_origins`] gives them): the first whose box holds the island's
/// first outline point, else the whole plate's. Bambu's object coordinates
/// have their origin there.
fn island_origin(isl: &perimeters::IslandWalls, origins: &[(Point, i64)]) -> Point {
    let Some(&at) = isl.outline.contour.first() else {
        return origins[0].0;
    };
    origins
        .iter()
        .skip(1)
        .find(|(c, h)| (at.x - c.x).abs() <= *h && (at.y - c.y).abs() <= *h)
        .unwrap_or(&origins[0])
        .0
}

/// Slic3r's extruded volume per millimetre of a line of `width` x `height`
/// (mm): a rectangle with semicircular sides, mm³/mm.
#[must_use]
pub fn mm3_per_mm(width: f64, height: f64) -> f64 {
    height * (width - height * (1.0 - std::f64::consts::FRAC_PI_4))
}
