//! One plate from objects to its package: Bambu's checks, slicing (each
//! filament's meshes apart), the prime tower, export and `nudl check`.
//! Shared by the app (`apps/gui/src/slicer.rs` includes this file with
//! `#[path]`, as it does `volumes.rs`) and `nudl slice --plate` /
//! `--all-plates`, so a plate gives the same package from either.
//!
//! The objects are in bed space: a plate's objects moved from where the
//! plate lies onto plate 1 ([`on_plate_one`]).

use std::sync::Arc;
use std::time::Instant;

use nudl_gcode::WriterOptions;
use nudl_model::{Object, WorldMesh};
use nudl_profile::{BedType, PrintConfig, RawConfig};
use rayon::prelude::*;

use super::volumes;

/// Several filaments (two or more slots): what each slot prints with and
/// which faces of each object it prints.
#[derive(Clone, Debug)]
pub(crate) struct MultiJob {
    /// Each slot's merged configuration (machine, process, that filament).
    pub(crate) slot_raws: Vec<RawConfig>,
    pub(crate) flush: Vec<f64>,
    /// Per object (parallel to the plate's objects): `(first face, slot)`
    /// runs.
    pub(crate) runs: Vec<Vec<(usize, usize)>>,
    /// Filament changes by height, `(z, slot)`, applied when the plate
    /// prints with one filament (see `nudl_gcode::multi::split_by_height`).
    pub(crate) height_changes: Vec<(f64, usize)>,
}

/// A plate to slice.
pub(crate) struct PlateInput<'a> {
    /// The plate's objects, in bed space.
    pub(crate) objects: &'a [Object],
    /// Their meshes in bed space, parallel to `objects`.
    pub(crate) meshes: &'a [Arc<WorldMesh>],
    pub(crate) raw: &'a RawConfig,
    pub(crate) bed: BedType,
    pub(crate) multi: Option<&'a MultiJob>,
    /// Stops the slice early (its result no longer wanted).
    pub(crate) cancel: nudl_engine::Cancel<'a>,
}

/// Why a plate was not sliced.
#[derive(Debug)]
pub(crate) enum Stop {
    /// The configuration does not make a print configuration.
    Config(String),
    /// Bambu Studio refuses it too (`nudl_profile::validate`).
    Refused(nudl_profile::Refusal),
    /// The engine or the writer failed.
    Failed(String),
    /// Nothing to print.
    Empty,
    /// Stopped early: [`PlateInput::cancel`] asked for it.
    Cancelled,
}

/// A plate sliced, ready to export.
pub(crate) struct Sliced {
    pub(crate) cfg: PrintConfig,
    /// The configuration, saying what was printed in place of what nudl
    /// lacks (`nudl_engine::record_substitutions`).
    pub(crate) raw: RawConfig,
    pub(crate) print: nudl_engine::SlicedPrint,
    /// The filament plan, with several filaments.
    pub(crate) plan: Option<nudl_gcode::multi::ToolPlan>,
    /// The prime tower the writer prints, and its last layer.
    pub(crate) tower: Option<(nudl_gcode::tower::Tower, usize)>,
    /// What Bambu Studio warns about before slicing.
    pub(crate) warnings: Vec<nudl_profile::PrintWarning>,
    /// Settings nudl does not apply, printed otherwise.
    pub(crate) substitutions: Vec<nudl_profile::Substitution>,
    /// Painted support enforcers, or enforcer volumes, with supports off.
    pub(crate) paint_supports_off: bool,
    pub(crate) volume_supports_off: bool,
    /// Supports on and manual but nothing painted to enforce.
    pub(crate) manual_unpainted: bool,
    pub(crate) merge_ms: f64,
    pub(crate) slice_ms: f64,
}

/// `objects` (on their plate, `offset` from plate 1) moved onto plate 1,
/// with their bed-space meshes: what slicing a plate takes. Their places are
/// rounded to the nanometre (the engine's unit), so a plate gives the same
/// G-code wherever it lies (`424 - 296` is not always `128` in floating
/// point). Meshes whose place does not change are kept.
pub(crate) fn on_plate_one(objects: &[Object], meshes: &[Arc<WorldMesh>], offset: [f64; 2]) -> (Vec<Object>, Vec<Arc<WorldMesh>>) {
    let nm = |v: f64| (v * 1e6).round() / 1e6;
    objects
        .par_iter()
        .zip(meshes)
        .map(|(o, w)| {
            let at = [nm(o.placement.position[0] - offset[0]), nm(o.placement.position[1] - offset[1])];
            if offset == [0.0, 0.0] && at == o.placement.position {
                return (o.clone(), w.clone());
            }
            let mut o = o.clone();
            o.placement.position = at;
            let w = Arc::new(o.world_mesh());
            (o, w)
        })
        .unzip()
}

/// The name a plate's package gives its objects: its object's, or the first
/// one's with how many more.
pub(crate) fn plate_name(objects: &[Object]) -> String {
    match objects {
        [] => String::new(),
        [o] => o.name.clone(),
        [o, rest @ ..] => format!("{} +{}", o.name, rest.len()),
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// The meshes to slice, per slot: one merged mesh with one filament.
fn by_slot(input: &PlateInput<'_>) -> Vec<(usize, sc_mesh_core::IndexedMesh)> {
    let Some(m) = input.multi else {
        return vec![(0, nudl_model::merge(input.meshes.iter().map(|w| &w.mesh)))];
    };
    let per: Vec<Vec<(usize, sc_mesh_core::IndexedMesh)>> = input
        .meshes
        .par_iter()
        .zip(&m.runs)
        .map(|(w, runs)| nudl_model::split_by_slot(&w.mesh, runs))
        .collect();
    let mut slots: Vec<usize> = per.iter().flatten().map(|(s, _)| *s).collect();
    slots.sort_unstable();
    slots.dedup();
    slots
        .into_iter()
        .map(|s| (s, nudl_model::merge(per.iter().flatten().filter(|(k, _)| *k == s).map(|(_, m)| m))))
        .collect()
}

/// Bambu's checks, then the plate sliced (each filament's meshes apart and
/// merged in Bambu's order), and the prime tower it needs.
///
/// # Errors
///
/// See [`Stop`].
// The app runs the steps itself ([`slice_objects`], [`assemble`]), keeping
// them for mark edits.
#[allow(dead_code)]
pub(crate) fn slice(input: &PlateInput<'_>) -> Result<Sliced, Stop> {
    assemble(slice_objects(input)?, input.multi)
}

/// A plate's objects sliced: Bambu's object steps (`posSlice` to
/// `posSupportMaterial`), each filament's print before the filament plan.
/// What a G-code-by-layer edit never redoes (`Print::apply` invalidates
/// only `psWipeTower` and `psGCodeExport` for it).
#[derive(Clone)]
pub(crate) struct Objects {
    pub(crate) cfg: PrintConfig,
    pub(crate) raw: RawConfig,
    /// Each filament slot's print.
    pub(crate) prints: Vec<(usize, nudl_engine::SlicedPrint)>,
    pub(crate) warnings: Vec<nudl_profile::PrintWarning>,
    pub(crate) substitutions: Vec<nudl_profile::Substitution>,
    pub(crate) paint_supports_off: bool,
    pub(crate) volume_supports_off: bool,
    pub(crate) manual_unpainted: bool,
    pub(crate) merge_ms: f64,
    pub(crate) slice_ms: f64,
}

/// Bambu's `psWipeTower` on sliced objects: the filament changes by
/// height (`multi.height_changes`), the filament plan and the prime tower;
/// with one filament, the print itself.
///
/// # Errors
///
/// `Stop::Empty` when nothing prints.
pub(crate) fn assemble(objects: Objects, multi: Option<&MultiJob>) -> Result<Sliced, Stop> {
    let t = Instant::now();
    let Objects { cfg, mut raw, prints, warnings, substitutions, paint_supports_off, volume_supports_off, manual_unpainted, merge_ms, slice_ms } = objects;
    if let Some(m) = multi {
        let mut used: Vec<usize> = m.runs.iter().flat_map(|r| r.iter().map(|x| x.1)).collect();
        used.sort_unstable();
        used.dedup();
        no_tower_for_height_changes(&mut raw, &m.height_changes, used.len());
    }
    let (print, plan) = match multi {
        Some(m) => {
            let sliced = nudl_gcode::multi::split_by_height(prints, &m.height_changes);
            let (p, plan) = nudl_gcode::multi::merge(sliced, &m.flush, m.slot_raws.len());
            (p, Some(plan))
        }
        None => (prints.into_iter().next().map(|(_, p)| p).unwrap_or_default(), None),
    };
    if print.layers.is_empty() {
        return Err(Stop::Empty);
    }
    let tower = match (multi, &plan) {
        (Some(m), Some(plan)) => tower_of(&raw, m, plan, &print),
        _ => None,
    };
    Ok(Sliced {
        cfg,
        raw,
        print,
        plan,
        tower,
        warnings,
        substitutions,
        paint_supports_off,
        volume_supports_off,
        manual_unpainted,
        merge_ms,
        slice_ms: slice_ms + ms(t),
    })
}

/// [`slice`] up to the filament plan: the objects' slices ([`Objects`]).
///
/// # Errors
///
/// As [`slice`].
pub(crate) fn slice_objects(input: &PlateInput<'_>) -> Result<Objects, Stop> {
    let mut raw = input.raw.clone();
    let mut cfg = PrintConfig::from_raw(&raw, input.bed).map_err(|e| Stop::Config(e.to_string()))?;
    // Objects with settings of their own slice apart (#60).
    let own: Vec<ObjectKey> = input
        .objects
        .iter()
        .map(|o| ObjectKey {
            settings: nudl_profile::effective_overrides(&raw, input.bed, &o.settings),
            ranges: nudl_model::volumes::range_heights(&o.layer_ranges),
            profile: o.layer_height_profile.to_vec(),
        })
        .collect();
    // What objects ask that nudl prints otherwise and that slices with the
    // plate all the same (an object's `raft_layers`): told, naming them.
    let mut told: Vec<nudl_profile::Substitution> = Vec::new();
    for o in input.objects {
        for s in nudl_profile::object_not_applied(&raw, input.bed, &o.settings, &o.name) {
            if !told.contains(&s) {
                told.push(s);
            }
        }
    }
    if own.iter().any(|k| !k.settings.is_empty() || !k.ranges.is_empty() || !k.profile.is_empty()) {
        return slice_grouped(input, raw, cfg, &own, told);
    }
    let t = Instant::now();
    let parts = by_slot(input);
    let merge_ms = ms(t);
    // Bambu's checks before slicing: refuse what it refuses, tell what it
    // warns about.
    let facts = nudl_profile::Plate {
        objects: input.objects.len(),
        filaments: parts.len(),
        multi_material_object: input.objects.iter().any(|o| o.slots().len() > 1 || o.has_volumes()),
        brim_ear_points: input.objects.iter().any(|o| o.brim_ears),
    };
    let warnings = nudl_profile::validate(&raw, input.bed, &facts).map_err(Stop::Refused)?;
    // Settings and patterns nudl lacks are printed otherwise: said, and
    // recorded in the package.
    let mut substitutions = nudl_engine::not_applied(&cfg, &raw, &facts);
    if !substitutions.is_empty() {
        nudl_engine::record_substitutions(&mut raw, &substitutions);
        if let Ok(c) = PrintConfig::from_raw(&raw, input.bed) {
            cfg = c;
        }
    }
    substitutions.extend(told);
    let t = Instant::now();
    // Every object, for what the engine decides per object (the auto
    // brim); one object needs nothing.
    let plate: Vec<nudl_engine::PlateObject> = if input.meshes.len() > 1 {
        input
            .meshes
            .par_iter()
            .map(|w| nudl_engine::PlateObject {
                footprint: nudl_model::footprint_of(&w.mesh).hull,
                bounds: (w.min, w.max),
            })
            .collect()
    } else {
        Vec::new()
    };
    // Painted supports per slot (one filament: everything is slot 0).
    const ONE_SLOT: &[(usize, usize)] = &[(0, 0)];
    let paint = nudl_model::support_facets_by_slot(input.meshes.iter().zip(input.objects).enumerate().map(|(i, (w, o))| {
        let runs = input.multi.and_then(|m| m.runs.get(i)).map_or(ONE_SLOT, Vec::as_slice);
        (&w.mesh, &*o.support_paint, &*o.fuzzy_paint, runs)
    }));
    let paint_supports_off = paint.iter().any(|(_, f)| nudl_engine::support_paint_note(&cfg, f).is_some());
    // Modifiers, negative and support volumes, as `nudl slice` takes them:
    // with one filament all of them; with several, each slot's.
    let bed_volumes: Vec<(usize, Vec<nudl_model::BedVolume>)> = input.objects.par_iter().map(|o| (o.slot(), o.bed_volumes())).collect();
    let slot_volumes: Vec<nudl_engine::Volumes> = if input.multi.is_some() {
        volumes::slot_volumes(&bed_volumes, parts.iter().map(|(s, _)| *s), &raw, input.bed)
    } else {
        vec![volumes::engine_volumes(bed_volumes.iter().flat_map(|(_, v)| v.iter()), &raw, input.bed, true)]
    };
    let volume_supports_off = slot_volumes.iter().any(|v| nudl_engine::support_volume_note(&cfg, v).is_some());
    let manual_unpainted = raw.bool_or("enable_support", false)
        && raw.str("support_type").is_some_and(|t| t.ends_with("(manual)"))
        && paint.iter().all(|(_, f)| f.enforcers.is_empty())
        && slot_volumes.iter().all(|v| v.enforcers.is_empty());
    let no_paint = nudl_engine::SupportFacets::default();
    let sliced: Vec<(usize, nudl_engine::SlicedPrint)> = parts
        .par_iter()
        .zip(&slot_volumes)
        .map(|((slot, mesh), volumes)| {
            let painted = paint.iter().find(|(s, _)| s == slot).map_or(&no_paint, |(_, f)| f);
            nudl_engine::slice_plate_until(mesh, &plate, painted, volumes, &cfg, input.cancel).map(|p| (*slot, p))
        })
        .collect::<Result<_, _>>()
        .map_err(|e| match e {
            nudl_engine::SliceError::Cancelled => Stop::Cancelled,
            e => Stop::Failed(e.to_string()),
        })?;
    Ok(Objects {
        cfg,
        raw,
        prints: sliced,
        warnings,
        substitutions,
        paint_supports_off,
        volume_supports_off,
        manual_unpainted,
        merge_ms,
        slice_ms: ms(t),
    })
}

/// What makes an object slice apart: its own object options, its layer
/// ranges of their own height (mm above its bottom) and its variable layer
/// height profile (Bambu's `z, h` pairs from its bottom).
#[derive(Clone, Debug, PartialEq)]
struct ObjectKey {
    settings: Vec<(String, String)>,
    ranges: Vec<(f64, f64, f64)>,
    profile: Vec<f64>,
}

/// Objects that slice with one configuration: the plate's with their own
/// options over it.
struct Group {
    raw: RawConfig,
    cfg: PrintConfig,
    members: Vec<usize>,
    ranges: Vec<nudl_engine::LayerHeightRange>,
    profile: Vec<f64>,
}

/// [`slice`] of a plate whose objects have settings of their own, as Bambu
/// slices each object with its `PrintObjectConfig`: objects with the same
/// own settings slice together (those with none as the plate always did),
/// each group with its configuration (Bambu's checks and the settings nudl
/// lacks told for each), laid together by Z (`nudl_engine::slice_groups`).
/// The writer, the skirt and the package keep the plate's configuration.
fn slice_grouped(
    input: &PlateInput<'_>,
    mut raw: RawConfig,
    mut cfg: PrintConfig,
    own: &[ObjectKey],
    told: Vec<nudl_profile::Substitution>,
) -> Result<Objects, Stop> {
    const ONE_SLOT: &[(usize, usize)] = &[(0, 0)];
    let t = Instant::now();
    let runs = |i: usize| input.multi.and_then(|m| m.runs.get(i)).map_or(ONE_SLOT, Vec::as_slice);
    let mut slots: Vec<usize> = if input.multi.is_some() {
        (0..input.objects.len()).flat_map(|i| runs(i).iter().map(|r| r.1)).collect()
    } else {
        vec![0]
    };
    slots.sort_unstable();
    slots.dedup();
    let facts = nudl_profile::Plate {
        objects: input.objects.len(),
        filaments: slots.len(),
        multi_material_object: input.objects.iter().any(|o| o.slots().len() > 1 || o.has_volumes()),
        brim_ear_points: input.objects.iter().any(|o| o.brim_ears),
    };
    let mut warnings = nudl_profile::validate(&raw, input.bed, &facts).map_err(Stop::Refused)?;
    let mut substitutions = nudl_engine::not_applied(&cfg, &raw, &facts);
    if !substitutions.is_empty() {
        nudl_engine::record_substitutions(&mut raw, &substitutions);
        if let Ok(c) = PrintConfig::from_raw(&raw, input.bed) {
            cfg = c;
        }
    }
    // Objects with the same own settings, in the order they come.
    let mut keyed: Vec<(&ObjectKey, Vec<usize>)> = Vec::new();
    for (i, k) in own.iter().enumerate() {
        match keyed.iter_mut().find(|(g, _)| *g == k) {
            Some((_, m)) => m.push(i),
            None => keyed.push((k, vec![i])),
        }
    }
    let mut groups: Vec<Group> = Vec::with_capacity(keyed.len());
    for (key, members) in keyed {
        let mut graw = raw.clone();
        graw.apply_object_settings(&key.settings);
        // Its own layer heights first, so a refusal names its objects.
        let names = members.iter().map(|&i| input.objects[i].name.as_str()).collect::<Vec<_>>().join(", ");
        let own_height = key.settings.iter().find(|(k, _)| k == "layer_height").map(|(_, v)| v.trim().parse::<f64>().unwrap_or(f64::NAN));
        let range_heights: Vec<f64> = key.ranges.iter().map(|r| r.2).collect();
        for w in nudl_profile::validate_object_layers(&graw, &names, own_height, &range_heights).map_err(Stop::Refused)? {
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
        for w in nudl_profile::validate(&graw, input.bed, &facts).map_err(Stop::Refused)? {
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
        let mut gcfg = PrintConfig::from_raw(&graw, input.bed).map_err(|e| Stop::Config(e.to_string()))?;
        let subs = nudl_engine::not_applied(&gcfg, &graw, &facts);
        if !subs.is_empty() {
            nudl_engine::record_substitutions(&mut graw, &subs);
            gcfg = PrintConfig::from_raw(&graw, input.bed).map_err(|e| Stop::Config(e.to_string()))?;
            // What the group's own settings hit, naming its objects.
            let names = members.iter().map(|&i| input.objects[i].name.as_str()).collect::<Vec<_>>().join(", ");
            for s in subs {
                if !substitutions.iter().any(|p| p.key == s.key && p.requested == s.requested) {
                    substitutions.push(nudl_profile::Substitution { object: Some(names.clone()), ..s });
                }
            }
        }
        let bottom = input.meshes[members[0]].min[2];
        let ranges = key
            .ranges
            .iter()
            .map(|&(lo, hi, height)| nudl_engine::LayerHeightRange { min_z: bottom + lo, max_z: bottom + hi, height })
            .collect::<Vec<_>>();
        // Bambu judges each object's own configuration: its own settings
        // all applied, also those nudl leaves out of the group (an organic
        // style with supports off, a raft nudl prints as none).
        let refused = |i: usize| {
            let mut own = raw.clone();
            own.apply_object_settings(&nudl_profile::object_overrides(&input.objects[i].settings));
            let has_raft = own.f64_or("raft_layers", 0.0) > 0.0;
            PrintConfig::from_raw(&own, input.bed)
                .is_ok_and(|c| nudl_engine::organic_tree_on_variable_layers(&c, has_raft, &ranges, &key.profile, input.meshes[i].max[2]))
        };
        if let Some(&i) = members.iter().find(|&&i| refused(i)) {
            return Err(Stop::Refused(nudl_profile::Refusal::OrganicVariableLayers { object: input.objects[i].name.clone() }));
        }
        groups.push(Group { raw: graw, cfg: gcfg, members, ranges, profile: key.profile.clone() });
    }
    // Bambu's `Print::validate`: a prime tower (on, several filaments)
    // needs every object on the same layers (the same first layer and layer
    // height, and with layer ranges or a profile the same layers as the
    // tallest object as far as both go); it refuses otherwise.
    if input.multi.is_some_and(|m| m.slot_raws.len() > 1) && raw.bool_or("enable_prime_tower", false) {
        // Each object with its group's configuration, ranges and profile,
        // in the plate's order (Bambu's `m_objects`).
        let mut layering: Vec<(usize, nudl_engine::layer_profile::ObjectLayering<'_>)> = groups
            .iter()
            .flat_map(|g| {
                g.members.iter().map(move |&i| {
                    (i, nudl_engine::layer_profile::ObjectLayering { cfg: &g.cfg, height: input.meshes[i].max[2], profile: &g.profile, ranges: &g.ranges })
                })
            })
            .collect();
        layering.sort_by_key(|(i, _)| *i);
        let objects: Vec<_> = layering.iter().map(|(_, o)| *o).collect();
        if let Some(k) = nudl_engine::layer_profile::tower_layering_differs(&objects) {
            let name = input.objects[layering[k].0].name.clone();
            return Err(Stop::Refused(nudl_profile::Refusal::TowerLayerHeights { object: name }));
        }
    }
    // Per slot, each group's meshes, objects, paint and volumes.
    struct Part {
        mesh: sc_mesh_core::IndexedMesh,
        objects: Vec<nudl_engine::PlateObject>,
        paint: nudl_engine::SupportFacets,
        volumes: nudl_engine::Volumes,
    }
    let plate_object = |i: usize| {
        let w = &input.meshes[i];
        nudl_engine::PlateObject { footprint: nudl_model::footprint_of(&w.mesh).hull, bounds: (w.min, w.max) }
    };
    let bed_volumes: Vec<Vec<nudl_model::BedVolume>> = input.objects.par_iter().map(Object::bed_volumes).collect();
    let per_slot: Vec<Vec<Option<Part>>> = slots
        .iter()
        .map(|&slot| {
            groups
                .par_iter()
                .map(|g| {
                    let meshes: Vec<sc_mesh_core::IndexedMesh> = g
                        .members
                        .iter()
                        .flat_map(|&i| {
                            if input.multi.is_some() {
                                nudl_model::split_by_slot(&input.meshes[i].mesh, runs(i)).into_iter().filter(|(s, _)| *s == slot).map(|(_, m)| m).collect()
                            } else {
                                vec![input.meshes[i].mesh.clone()]
                            }
                        })
                        .collect();
                    if meshes.iter().all(|m| m.faces().is_empty()) {
                        return None;
                    }
                    let mesh = nudl_model::merge(meshes.iter());
                    let paint = nudl_model::support_facets_by_slot(g.members.iter().map(|&i| (&input.meshes[i].mesh, &*input.objects[i].support_paint, &*input.objects[i].fuzzy_paint, runs(i))))
                        .into_iter()
                        .find(|(s, _)| *s == slot)
                        .map(|(_, f)| f)
                        .unwrap_or_default();
                    // Modifiers and negative volumes act on every slot's
                    // parts; an object's support volumes on its own slot's.
                    let mut volumes = volumes::engine_volumes(g.members.iter().flat_map(|&i| bed_volumes[i].iter()), &g.raw, input.bed, false);
                    let own = volumes::engine_volumes(
                        g.members.iter().filter(|&&i| input.multi.is_none() || input.objects[i].slot() == slot).flat_map(|&i| bed_volumes[i].iter()),
                        &g.raw,
                        input.bed,
                        true,
                    );
                    volumes.enforcers = own.enforcers;
                    volumes.blockers = own.blockers;
                    let objects = if g.members.len() > 1 { g.members.iter().map(|&i| plate_object(i)).collect() } else { vec![plate_object(g.members[0])] };
                    Some(Part { mesh, objects, paint, volumes })
                })
                .collect()
        })
        .collect();
    let merge_ms = ms(t);
    let paint_supports_off = per_slot.iter().any(|parts| {
        parts.iter().zip(&groups).any(|(p, g)| p.as_ref().is_some_and(|p| nudl_engine::support_paint_note(&g.cfg, &p.paint).is_some()))
    });
    let volume_supports_off = per_slot.iter().any(|parts| {
        parts.iter().zip(&groups).any(|(p, g)| p.as_ref().is_some_and(|p| nudl_engine::support_volume_note(&g.cfg, &p.volumes).is_some()))
    });
    let manual_unpainted = groups.iter().enumerate().any(|(k, g)| {
        g.raw.bool_or("enable_support", false)
            && g.raw.str("support_type").is_some_and(|t| t.ends_with("(manual)"))
            && per_slot.iter().all(|parts| parts[k].as_ref().is_none_or(|p| p.paint.enforcers.is_empty() && p.volumes.enforcers.is_empty()))
    });
    let t = Instant::now();
    let sliced: Vec<(usize, nudl_engine::SlicedPrint)> = slots
        .par_iter()
        .zip(&per_slot)
        .filter_map(|(&slot, parts)| {
            let inputs: Vec<nudl_engine::ObjectGroup<'_>> = parts
                .iter()
                .zip(&groups)
                .filter_map(|(p, g)| {
                    p.as_ref().map(|p| nudl_engine::ObjectGroup {
                        mesh: &p.mesh,
                        objects: &p.objects,
                        paint: &p.paint,
                        volumes: &p.volumes,
                        cfg: &g.cfg,
                        layer_ranges: &g.ranges,
                        layer_profile: &g.profile,
                    })
                })
                .collect();
            // The groups this slot slices, by their index in `groups`.
            let which: Vec<usize> = parts.iter().enumerate().filter(|(_, p)| p.is_some()).map(|(k, _)| k).collect();
            if inputs.is_empty() {
                return None;
            }
            Some(match nudl_engine::slice_groups(&inputs, &cfg, input.cancel) {
                Err(nudl_engine::SliceError::Empty) => Err(nudl_engine::SliceError::EmptyGroups(which)),
                Err(nudl_engine::SliceError::EmptyGroups(e)) => {
                    Err(nudl_engine::SliceError::EmptyGroups(e.into_iter().filter_map(|k| which.get(k).copied()).collect()))
                }
                r => r.map(|mut p| {
                    // Each part named by its group in `groups` (the slot
                    // sliced only some), and a slot of one group marked
                    // too, so the filaments' layers merge by their own
                    // heights (`nudl_gcode::multi::merge`).
                    for l in &mut p.layers {
                        if l.height_marks.is_empty() && !l.paths.is_empty() {
                            l.height_marks.push(nudl_engine::PartMark { first: 0, height: l.height, group: 0 });
                        }
                        for m in &mut l.height_marks {
                            m.group = which.get(m.group).copied().unwrap_or(m.group);
                        }
                    }
                    (slot, p)
                }),
            })
        })
        .collect::<Result<_, _>>()
        .map_err(|e| match e {
            nudl_engine::SliceError::Cancelled => Stop::Cancelled,
            // An object that prints nothing is never left out quietly (a
            // plate where nothing prints at all is `Empty`).
            nudl_engine::SliceError::EmptyGroups(e) if e.len() == groups.len() && slots.len() == 1 => Stop::Empty,
            nudl_engine::SliceError::EmptyGroups(e) => Stop::Refused(nudl_profile::Refusal::ObjectsPrintNothing {
                objects: e
                    .iter()
                    .flat_map(|&k| groups[k].members.iter().map(|&i| input.objects[i].name.clone()))
                    .collect::<Vec<_>>()
                    .join(", "),
            }),
            e => Stop::Failed(e.to_string()),
        })?;
    let mut sliced = sliced;
    if sliced.len() > 1 {
        trim_skirts(&mut sliced, cfg.skirt_height as usize);
    }
    for s in told {
        if !substitutions.iter().any(|p| p.key == s.key && p.object == s.object) {
            substitutions.push(s);
        }
    }
    Ok(Objects {
        cfg,
        raw,
        prints: sliced,
        warnings,
        substitutions,
        paint_supports_off,
        volume_supports_off,
        manual_unpainted,
        merge_ms,
        slice_ms: ms(t),
    })
}

/// Each filament's slice put its skirt on its own first `skirt_height`
/// layers; with objects at their own heights those are not the plate's.
/// Bambu prints the skirt on the plate's first `skirt_height` layers
/// (`skirt_done.size() < skirt_height`): skirt paths above the plate's
/// `skirt_height`-th layer go, the per-path lists and part marks with them.
fn trim_skirts(prints: &mut [(usize, nudl_engine::SlicedPrint)], skirt_height: usize) {
    let mut zs: Vec<f64> = prints.iter().flat_map(|(_, p)| p.layers.iter().map(|l| l.print_z)).collect();
    zs.sort_by(f64::total_cmp);
    zs.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    let Some(&last) = skirt_height.checked_sub(1).and_then(|k| zs.get(k)) else { return };
    for (_, p) in prints.iter_mut() {
        for l in p.layers.iter_mut().filter(|l| l.print_z > last + 1e-4) {
            let gone: Vec<bool> = l.paths.iter().map(|q| q.role == nudl_engine::Role::Skirt).collect();
            if !gone.contains(&true) {
                continue;
            }
            let keep = |v: &mut Vec<f64>| {
                if !v.is_empty() {
                    *v = v.iter().zip(&gone).filter(|(_, g)| !**g).map(|(x, _)| *x).collect();
                }
            };
            keep(&mut l.speed_caps);
            keep(&mut l.overhang_degrees);
            for m in &mut l.height_marks {
                m.first -= gone[..m.first.min(gone.len())].iter().filter(|g| **g).count();
            }
            let mut it = gone.iter();
            l.paths.retain(|_| !*it.next().unwrap_or(&false));
        }
    }
}

/// How many filaments the objects print with (Bambu's
/// `object_extruders().size()`): what makes a print `MultiAsSingle`.
pub(crate) fn object_filaments(objects: &[Object]) -> usize {
    let mut slots: Vec<usize> = objects.iter().flat_map(|o| o.filaments.iter().map(|r| r.1)).collect();
    slots.sort_unstable();
    slots.dedup();
    slots.len()
}

/// The plate's G-code and package, as plate `plate` of its project.
/// `writer` gives the timelapse, the end lift and the G-code by layer; the
/// object labels and the settings not applied come from the plate.
///
/// # Errors
///
/// When the writer or the package fails.
pub(crate) fn export(
    input: &PlateInput<'_>,
    sliced: &Sliced,
    writer: &WriterOptions,
    name: &str,
    plate: nudl_gcode::Plate<'_>,
) -> Result<nudl_gcode::export::Exported, String> {
    // Every object, named, with its footprint: what the package lists.
    let objects: Vec<nudl_gcode::ObjectLabel> = input
        .objects
        .par_iter()
        .zip(input.meshes)
        .map(|(o, w)| nudl_gcode::ObjectLabel { name: o.name.clone(), hull: nudl_model::footprint_of(&w.mesh).hull })
        .collect();
    let options = WriterOptions {
        // Klipper's object label for a plate of one object (one filament).
        objects: match (objects.as_slice(), input.multi) {
            ([one], None) => vec![one.clone()],
            _ => Vec::new(),
        },
        not_applied: sliced.substitutions.clone(),
        ..writer.clone()
    };
    let multi = match (input.multi, &sliced.plan) {
        (Some(m), Some(plan)) => Some(nudl_gcode::MultiFilament {
            plan,
            slots: &m.slot_raws,
            flush: &m.flush,
        }),
        _ => None,
    };
    // The pictures are drawn from the meshes, each face in its slot's colour.
    let solids: Vec<nudl_gcode::thumbnail::Solid<'_>> = input
        .meshes
        .iter()
        .enumerate()
        .map(|(i, w)| nudl_gcode::thumbnail::Solid {
            mesh: &w.mesh,
            runs: input.multi.and_then(|m| m.runs.get(i)).map_or(&[][..], Vec::as_slice),
        })
        .collect();
    let plate = nudl_gcode::Plate { objects: &objects, solids: &solids, ..plate };
    nudl_gcode::export_plate(&sliced.print, &sliced.cfg, &sliced.raw, &options, name, multi.as_ref(), plate).map_err(|e| e.to_string())
}

/// What goes to the printer: Bambu Lab's printers take the `.gcode.3mf`,
/// others a plain `.gcode`, as Bambu Studio exports for them.
pub(crate) fn output_bytes(raw: &RawConfig, exported: nudl_gcode::export::Exported) -> Vec<u8> {
    if nudl_profile::is_bambu_machine(raw) { exported.package } else { exported.gcode.gcode }
}

/// `nudl check` on an output: whether it may print, and its first error
/// (or warning), when there is one.
pub(crate) fn check(bytes: &[u8]) -> (bool, Option<nudl_check::Issue>) {
    match nudl_check::check_bytes(bytes) {
        Ok(report) => {
            let mut issues = report.issues.clone();
            issues.sort_by_key(|i| std::cmp::Reverse(i.severity));
            let first = issues.into_iter().find(|i| i.severity >= nudl_check::Severity::Warning);
            (report.passes(), first)
        }
        Err(e) => (false, Some(nudl_check::Issue { severity: nudl_check::Severity::Error, code: "unreadable", message: e.to_string() })),
    }
}

/// Bambu's `DynamicPrintConfig::normalize_fdm_2` for the prime tower (run by
/// `Print::apply`): a print of one filament has none (`enable_prime_tower`
/// off), unless a smooth timelapse or wrapping detection needs it.
///
/// Deviation (#48, asked for by the user): the filaments counted are the
/// ones the objects print with (`object_filaments`), not those a filament
/// change by height switches to. Bambu counts those too (`extruders(true)`)
/// and builds a tower for such a print; the A1's filament change block
/// (`M620`/`T`/`M621`) already purges into the chute. Only a print with
/// filament changes by height is touched, so any other keeps its settings.
pub(crate) fn no_tower_for_height_changes(raw: &mut RawConfig, height_changes: &[(f64, usize)], object_filaments: usize) {
    let smooth_timelapse = raw.str("timelapse_type").is_some_and(|t| t == "1" || t.eq_ignore_ascii_case("smooth"));
    let wrapping = raw.bool_or("enable_wrapping_detection", false);
    if !height_changes.is_empty() && object_filaments <= 1 && !smooth_timelapse && !wrapping && raw.bool_or("enable_prime_tower", true) {
        raw.set_text("enable_prime_tower", "0");
    }
}

/// The prime tower the writer will print, and its last layer.
fn tower_of(
    raw: &RawConfig,
    m: &MultiJob,
    plan: &nudl_gcode::multi::ToolPlan,
    print: &nudl_engine::SlicedPrint,
) -> Option<(nudl_gcode::tower::Tower, usize)> {
    let mut cur = plan.first_filament;
    let changes: Vec<usize> = plan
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
    let prime = m
        .slot_raws
        .iter()
        .map(|r| r.f64_or("filament_prime_volume", 30.0))
        .fold(0.0, f64::max);
    let t = nudl_gcode::tower::Tower::plan(raw, &changes, &heights, prime)?;
    let top = t.top_layer;
    Some((t, top))
}
