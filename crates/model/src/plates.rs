/*
 * SPDX-FileCopyrightText: 2026 SynrgStudio
 * SPDX-License-Identifier: AGPL-3.0-only
 */

//! Several build plates in one project (Bambu's `PartPlateList`).
//!
//! The layout is Breadslicer's (`crates/render/src/plates.rs`): plate 1 is
//! the printer's bed where it always stood, the others go to its right in
//! rows of [`PLATES_PER_ROW`], each row behind the last, [`PLATE_GAP_MM`]
//! apart. Plates never move when one is added, unlike Bambu's grid, whose
//! column count follows the plate count.
//!
//! There is no assignment: an object belongs to the plate whose cell (its
//! bed and half the gap around it) holds the centre of its footprint, as
//! Bambu rebuilds plate membership from positions. Moving an object onto
//! another plate is moving it there.
//!
//! Bambu's 3MF projects lay plates out on its own grid
//! (`PartPlateList::compute_origin`: `ceil(sqrt(n))` columns, a fifth of the
//! bed between plates, rows towards -Y); [`BambuGrid`] converts both ways so
//! a project opens with its objects on the right plates in either program.
//! The plates' names and settings are `Metadata/model_settings.config`'s
//! `<plate>` blocks ([`read_plates`], [`plates_config`]).

use std::path::Path;

use quick_xml::events::Event;

/// How many plates a row holds before the next row starts behind it.
pub const PLATES_PER_ROW: usize = 4;
/// The room between two plates, mm.
pub const PLATE_GAP_MM: f64 = 40.0;
/// The most plates a project has: Bambu's `MAX_PLATE_COUNT`, so every
/// Bambu project opens whole.
pub const MAX_PLATES: usize = 36;

/// Where the plates of a printer lie.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlateLayout {
    /// The printable area's bounding box: plate 1, mm.
    pub bed_min: [f64; 2],
    pub bed_max: [f64; 2],
}

impl PlateLayout {
    #[must_use]
    pub fn new(bed_min: [f64; 2], bed_max: [f64; 2]) -> Self {
        Self { bed_min, bed_max }
    }

    /// The bed's width and depth, mm.
    #[must_use]
    pub fn size(&self) -> [f64; 2] {
        [self.bed_max[0] - self.bed_min[0], self.bed_max[1] - self.bed_min[1]]
    }

    /// From one plate to the next, along X and along Y.
    #[must_use]
    pub fn pitch(&self) -> [f64; 2] {
        let s = self.size();
        [s[0] + PLATE_GAP_MM, s[1] + PLATE_GAP_MM]
    }

    /// How far plate `index` (0-based) stands from plate 1.
    #[must_use]
    pub fn offset(&self, index: usize) -> [f64; 2] {
        let p = self.pitch();
        let (col, row) = (index % PLATES_PER_ROW, index / PLATES_PER_ROW);
        [col as f64 * p[0], row as f64 * p[1]]
    }

    /// Plate `index`'s bed: `(min, max)`.
    #[must_use]
    pub fn rect(&self, index: usize) -> ([f64; 2], [f64; 2]) {
        let o = self.offset(index);
        (
            [self.bed_min[0] + o[0], self.bed_min[1] + o[1]],
            [self.bed_max[0] + o[0], self.bed_max[1] + o[1]],
        )
    }

    /// The centre of plate `index`'s bed.
    #[must_use]
    pub fn centre(&self, index: usize) -> [f64; 2] {
        let (lo, hi) = self.rect(index);
        [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]
    }

    /// The plate of `count` whose cell (its bed and half the gap around it)
    /// holds `p`; `None` past every plate.
    #[must_use]
    pub fn cell_at(&self, count: usize, p: [f64; 2]) -> Option<usize> {
        let c = self.centre(0);
        let pitch = self.pitch();
        let col = ((p[0] - c[0]) / pitch[0]).round();
        let row = ((p[1] - c[1]) / pitch[1]).round();
        if !(0.0..PLATES_PER_ROW as f64).contains(&col) || row < 0.0 || !row.is_finite() {
            return None;
        }
        let index = row as usize * PLATES_PER_ROW + col as usize;
        (index < count).then_some(index)
    }

    /// The plate of `count` whose bed holds `p` (not the gap between).
    #[must_use]
    pub fn plate_at(&self, count: usize, p: [f64; 2]) -> Option<usize> {
        let i = self.cell_at(count, p)?;
        let (lo, hi) = self.rect(i);
        (p[0] >= lo[0] && p[0] <= hi[0] && p[1] >= lo[1] && p[1] <= hi[1]).then_some(i)
    }

    /// The plate an object with these bed-space bounds belongs to: the cell
    /// of its footprint's centre.
    #[must_use]
    pub fn plate_of(&self, count: usize, min: [f64; 3], max: [f64; 3]) -> Option<usize> {
        self.cell_at(count, [(min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0])
    }

    /// Whether bounds lie on plate `index` and no higher than `top`: what
    /// is printed. A tolerance of 0.01 mm, as the app's edge test.
    #[must_use]
    pub fn holds(&self, index: usize, min: [f64; 3], max: [f64; 3], top: f64) -> bool {
        let (lo, hi) = self.rect(index);
        let tol = 0.01;
        min[0] >= lo[0] - tol && min[1] >= lo[1] - tol && max[0] <= hi[0] + tol && max[1] <= hi[1] + tol && max[2] <= top + tol
    }

    /// How far along X a point `p` (an object's footprint centre) must go
    /// to stand on no plate however many plates come: past the rows' last
    /// column when it is on a cell, 0 when it is off them.
    #[must_use]
    pub fn park_shift(&self, p: [f64; 2]) -> f64 {
        if self.cell_at(MAX_PLATES, p).is_none() {
            return 0.0;
        }
        let edge = self.centre(0)[0] + (PLATES_PER_ROW as f64 - 0.5) * self.pitch()[0];
        edge + self.size()[0] / 2.0 - p[0]
    }

    /// What `count` plates cover together: `(min, max)`.
    #[must_use]
    pub fn extent(&self, count: usize) -> ([f64; 2], [f64; 2]) {
        let count = count.max(1);
        let (lo, _) = self.rect(0);
        let cols = count.min(PLATES_PER_ROW);
        let (_, hi_last_col) = self.rect(cols - 1);
        let (_, hi_last_row) = self.rect(count - 1);
        (lo, [hi_last_col[0], hi_last_row[1]])
    }
}

/// Bambu Studio's plate grid (`PartPlateList`), for its project files.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BambuGrid {
    /// The printable area of the project's printer, `(min, max)`.
    pub bed_min: [f64; 2],
    pub bed_max: [f64; 2],
    /// How many plates the project has: the grid's columns follow it.
    pub count: usize,
}

/// Bambu's `LOGICAL_PART_PLATE_GAP`: a fifth of the bed between plates.
const BAMBU_GAP: f64 = 1.0 / 5.0;

impl BambuGrid {
    /// `PartPlateList::compute_colum_count`.
    #[must_use]
    pub fn columns(count: usize) -> usize {
        let value = (count.max(1) as f64).sqrt();
        let rounded = value.round();
        (if value > rounded { rounded + 1.0 } else { rounded }) as usize
    }

    fn stride(&self) -> [f64; 2] {
        [
            (self.bed_max[0] - self.bed_min[0]) * (1.0 + BAMBU_GAP),
            (self.bed_max[1] - self.bed_min[1]) * (1.0 + BAMBU_GAP),
        ]
    }

    /// `compute_origin`: how far plate `index` stands from plate 1.
    #[must_use]
    pub fn offset(&self, index: usize) -> [f64; 2] {
        let cols = Self::columns(self.count);
        let s = self.stride();
        let (col, row) = (index % cols, index / cols);
        [col as f64 * s[0], -(row as f64) * s[1]]
    }

    fn centre(&self, index: usize) -> [f64; 2] {
        let o = self.offset(index);
        [(self.bed_min[0] + self.bed_max[0]) / 2.0 + o[0], (self.bed_min[1] + self.bed_max[1]) / 2.0 + o[1]]
    }

    /// The plate whose cell holds `p` (Bambu's world), as its arrange
    /// assigns plates from positions.
    #[must_use]
    pub fn plate_at(&self, p: [f64; 2]) -> Option<usize> {
        let cols = Self::columns(self.count);
        let c = self.centre(0);
        let s = self.stride();
        let col = ((p[0] - c[0]) / s[0]).round();
        let row = (-(p[1] - c[1]) / s[1]).round();
        if col < 0.0 || col >= cols as f64 || row < 0.0 || !row.is_finite() {
            return None;
        }
        let index = row as usize * cols + col as usize;
        (index < self.count).then_some(index)
    }

    /// How far along X a point `p` must go to stand on none of the grid's
    /// plates (0: it is off them): past its last column.
    #[must_use]
    pub fn park_shift(&self, p: [f64; 2]) -> f64 {
        if self.plate_at(p).is_none() {
            return 0.0;
        }
        let edge = self.centre(0)[0] + (Self::columns(self.count) as f64 - 0.5) * self.stride()[0];
        edge + (self.bed_max[0] - self.bed_min[0]) / 2.0 - p[0]
    }

    /// How to move an object of plate `index` from this grid to `layout`'s
    /// plate `index`: it keeps its place from the plate's centre (a bed of
    /// another size keeps the objects centred, as the app does on a printer
    /// change).
    #[must_use]
    pub fn to_layout(&self, layout: &PlateLayout, index: usize) -> [f64; 2] {
        let from = self.centre(index);
        let to = layout.centre(index);
        [to[0] - from[0], to[1] - from[1]]
    }
}

/// One plate of a project.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlateInfo {
    /// Its name (Bambu's `plater_name`); empty shows "Plate N".
    pub name: String,
    /// Bambu's lock: arrange leaves the plate alone.
    pub locked: bool,
    /// The plate's own settings as the file has them (`curr_bed_type`,
    /// `print_sequence`, `spiral_mode`, ...): kept and written back, not
    /// applied yet (issue #74).
    pub settings: Vec<(String, String)>,
    /// Its G-code by layer: pauses, filament changes, custom G-code
    /// (`Metadata/custom_gcode_per_layer.xml`, issue #48).
    pub custom_gcodes: crate::custom_gcode::Info,
}

/// Plate metadata that is not a setting of the plate: written by the
/// writer from what it knows.
const NOT_PLATE_SETTINGS: &[&str] = &[
    "plater_id",
    "plater_name",
    "locked",
    "gcode_file",
    "thumbnail_file",
    "thumbnail_no_light_file",
    "top_file",
    "pick_file",
    "pattern_bbox_file",
    "pattern_file",
    "object_id",
    "instance_id",
    "identify_id",
];

/// A `<plate>` block: its 1-based `plater_id`, the plate, and the instances
/// it lists (`model_instance`: object id, instance id).
pub type PlateBlock = (usize, PlateInfo, Vec<(String, usize)>);

/// The plates a 3MF lists, from its `Metadata/model_settings.config`, in
/// plate order. Empty when it lists none.
#[must_use]
pub fn parse_plates(text: &str) -> Vec<PlateBlock> {
    let attr = |e: &quick_xml::events::BytesStart<'_>, key: &[u8]| {
        e.attributes()
            .flatten()
            .find(|a| a.key.as_ref() == key)
            .map(|a| quick_xml::escape::unescape(&String::from_utf8_lossy(&a.value)).map_or_else(|_| String::from_utf8_lossy(&a.value).into_owned(), std::borrow::Cow::into_owned))
    };
    let mut out = Vec::new();
    let mut reader = quick_xml::Reader::from_str(text);
    let mut plate: Option<PlateBlock> = None;
    let mut instance: Option<(Option<String>, usize)> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                b"plate" => plate = Some((0, PlateInfo::default(), Vec::new())),
                b"model_instance" if plate.is_some() => instance = Some((None, 0)),
                _ => {}
            },
            Ok(Event::Empty(e)) if e.name().as_ref() == b"metadata" => {
                let (Some(key), Some(value)) = (attr(&e, b"key"), attr(&e, b"value")) else { continue };
                let Some((id, info, _)) = plate.as_mut() else { continue };
                if let Some(inst) = instance.as_mut() {
                    match key.as_str() {
                        "object_id" => inst.0 = Some(value),
                        "instance_id" => inst.1 = value.trim().parse().unwrap_or(0),
                        _ => {}
                    }
                    continue;
                }
                match key.as_str() {
                    "plater_id" => *id = value.trim().parse().unwrap_or(0),
                    "plater_name" => info.name = value,
                    "locked" => info.locked = value.trim() == "true" || value.trim() == "1",
                    k if NOT_PLATE_SETTINGS.contains(&k) => {}
                    _ => info.settings.push((key, value)),
                }
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                b"model_instance" => {
                    if let (Some((Some(object), inst)), Some((_, _, list))) = (instance.take(), plate.as_mut()) {
                        list.push((object, inst));
                    }
                }
                b"plate" => {
                    if let Some(p) = plate.take()
                        && p.0 > 0
                    {
                        out.push(p);
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out.sort_by_key(|p| p.0);
    out
}

/// What a project file says about its plates.
#[derive(Clone, Debug, Default)]
pub struct FilePlates {
    pub plates: Vec<PlateInfo>,
    /// The plate of each build item, in build order, as the file lists it
    /// (`None`: on no plate's list).
    pub listed: Vec<Option<usize>>,
    /// The project printer's printable area, when its settings say:
    /// `(min, max)`.
    pub bed: Option<([f64; 2], [f64; 2])>,
    /// Where nudl had the objects it parked off the plates, by build item
    /// (nudl's own projects, [`BED_FILE`]): `(item, position)`.
    pub parked: Vec<(usize, [f64; 2])>,
}

/// The plates of the 3MF at `path`; `None` when it has no plate list.
#[must_use]
pub fn read_plates(path: &Path) -> Option<FilePlates> {
    let file = std::fs::File::open(path).ok()?;
    let mut zip = zip::ZipArchive::new(file).ok()?;
    let mut budget = nudl_zip::Budget::default();
    let mut read = |name: &str| {
        let max = if name.ends_with(".model") { nudl_zip::MAX_PART } else { nudl_zip::MAX_TEXT };
        nudl_zip::text(&mut zip, name, max, &mut budget).ok()
    };
    let config = read("Metadata/model_settings.config")?;
    let parsed = parse_plates(&config);
    if parsed.is_empty() {
        return None;
    }
    let model = read("3D/3dmodel.model").unwrap_or_default();
    let build = build_items(&model);
    // Bambu's projects say their printer's bed; nudl's say the bed their
    // plates were laid out on.
    let nudl = read(BED_FILE);
    let bed = read("Metadata/project_settings.config")
        .and_then(|s| printable_area(&s))
        .or_else(|| nudl.as_deref().and_then(printable_area));
    let parked = nudl.as_deref().map(parked_of).unwrap_or_default();
    let count = parsed.last().map_or(0, |p| p.0).min(MAX_PLATES);
    let mut plates = vec![PlateInfo::default(); count];
    let mut listed = vec![None; build.len()];
    for (id, info, instances) in parsed {
        let Some(slot) = id.checked_sub(1).filter(|&i| i < count) else { continue };
        for (object, inst) in &instances {
            // The `inst`-th build item of that object.
            if let Some(k) = build
                .iter()
                .enumerate()
                .filter(|(_, b)| *b == object)
                .nth(*inst)
                .map(|(k, _)| k)
            {
                listed[k] = Some(slot);
            }
        }
        plates[slot] = info;
    }
    Some(FilePlates { plates, listed, bed, parked })
}

/// The build items' object ids, in build order.
fn build_items(model: &str) -> Vec<String> {
    let mut reader = quick_xml::Reader::from_str(model);
    let mut build = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == b"item" => {
                if let Some(a) = e.attributes().flatten().find(|a| a.key.as_ref() == b"objectid") {
                    build.push(String::from_utf8_lossy(&a.value).into_owned());
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    build
}

/// The file in which nudl's projects say the bed their plates are laid out
/// on (`printable_area`, as Bambu's settings have it): Bambu Studio skips
/// files it does not know.
pub const BED_FILE: &str = "Metadata/nudl_plates.json";

/// [`BED_FILE`]'s text for `layout`, and where the objects parked off the
/// plates stand in nudl, `(build item, position)` (the file has them
/// outside Bambu's grid: `SavePlates::file_shift`).
#[must_use]
pub fn bed_file(layout: &PlateLayout, parked: &[(usize, [f64; 2])]) -> String {
    let (lo, hi) = (layout.bed_min, layout.bed_max);
    let p = |x: f64, y: f64| format!("{x}x{y}");
    let mut v = serde_json::json!({ "printable_area": [p(lo[0], lo[1]), p(hi[0], lo[1]), p(hi[0], hi[1]), p(lo[0], hi[1])] });
    if !parked.is_empty() {
        v["parked"] = parked.iter().map(|(k, at)| serde_json::json!([k, at[0], at[1]])).collect();
    }
    v.to_string()
}

/// [`BED_FILE`]'s parked objects.
fn parked_of(text: &str) -> Vec<(usize, [f64; 2])> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else { return Vec::new() };
    let Some(list) = v.get("parked").and_then(serde_json::Value::as_array) else { return Vec::new() };
    list.iter()
        .filter_map(|e| {
            let e = e.as_array()?;
            let k = usize::try_from(e.first()?.as_u64()?).ok()?;
            Some((k, [e.get(1)?.as_f64()?, e.get(2)?.as_f64()?]))
        })
        .collect()
}

/// `printable_area` of a `project_settings.config`: its bounding box.
fn printable_area(settings: &str) -> Option<([f64; 2], [f64; 2])> {
    let v: serde_json::Value = serde_json::from_str(settings).ok()?;
    let points: Vec<[f64; 2]> = match v.get("printable_area")? {
        serde_json::Value::Array(a) => a.iter().filter_map(|p| point(p.as_str()?)).collect(),
        serde_json::Value::String(s) => s.split(',').filter_map(point).collect(),
        _ => return None,
    };
    if points.len() < 3 {
        return None;
    }
    let mut lo = [f64::MAX; 2];
    let mut hi = [f64::MIN; 2];
    for p in points {
        lo = [lo[0].min(p[0]), lo[1].min(p[1])];
        hi = [hi[0].max(p[0]), hi[1].max(p[1])];
    }
    (hi[0] > lo[0] && hi[1] > lo[1]).then_some((lo, hi))
}

fn point(s: &str) -> Option<[f64; 2]> {
    let (x, y) = s.trim().split_once('x')?;
    Some([x.trim().parse().ok()?, y.trim().parse().ok()?])
}

/// The `<plate>` blocks of `model_settings.config` for `plates`, each
/// listing the build items on it: `object_ids[k]` is the object id of build
/// item `k`, `plate_of[k]` its plate.
#[must_use]
pub fn plates_config(plates: &[PlateInfo], object_ids: &[String], plate_of: &[Option<usize>]) -> String {
    use std::fmt::Write as _;
    let esc = |s: &str| quick_xml::escape::escape(s).into_owned();
    let mut out = String::new();
    for (i, p) in plates.iter().enumerate() {
        let n = i + 1;
        out.push_str("  <plate>\n");
        let _ = writeln!(out, r#"    <metadata key="plater_id" value="{n}"/>"#);
        let _ = writeln!(out, r#"    <metadata key="plater_name" value="{}"/>"#, esc(&p.name));
        let _ = writeln!(out, r#"    <metadata key="locked" value="{}"/>"#, p.locked);
        for (k, v) in &p.settings {
            let _ = writeln!(out, r#"    <metadata key="{}" value="{}"/>"#, esc(k), esc(v));
        }
        // Instance numbers count the build items of the same object.
        for (k, id) in object_ids.iter().enumerate() {
            if plate_of.get(k).copied().flatten() != Some(i) {
                continue;
            }
            let inst = object_ids[..k].iter().filter(|o| *o == id).count();
            out.push_str("    <model_instance>\n");
            let _ = writeln!(out, r#"      <metadata key="object_id" value="{}"/>"#, esc(id));
            let _ = writeln!(out, r#"      <metadata key="instance_id" value="{inst}"/>"#);
            let _ = writeln!(out, r#"      <metadata key="identify_id" value="{}"/>"#, 100 + k);
            out.push_str("    </model_instance>\n");
        }
        out.push_str("  </plate>\n");
    }
    out
}

/// A project opened with its plates.
#[derive(Debug)]
pub struct Project {
    pub objects: Vec<crate::Object>,
    /// At least one.
    pub plates: Vec<PlateInfo>,
    /// What the loader tells about what it left out (English).
    pub notes: Vec<String>,
    /// The objects stand where the file has them, each on its plate (a
    /// project of several plates); else they are centred together on plate
    /// 1, for the caller to arrange.
    pub placed: bool,
}

/// Opens a model as a project on `layout`'s plates. A 3MF of several plates
/// (Bambu's, MakerWorld's, nudl's) keeps them: each object goes onto its
/// plate where it stood on it, by position on Bambu's grid as Bambu itself
/// rebuilds membership, else by the plate that lists it. Anything else is
/// one plate, its objects centred on it as [`crate::load_objects_noted`]
/// does.
///
/// # Errors
///
/// As [`crate::load_objects_noted`].
pub fn load_project(path: &Path, layout: &PlateLayout) -> Result<Project, crate::LoadError> {
    load_project_placing(path, layout, false)
}

/// [`load_project`] for a project that must come back exactly as it was
/// written (the app's backup, issue #87): one plate's objects too stand
/// where the file has them, not centred together, as long as the file
/// lists its plates (nudl's own 3MF does).
///
/// # Errors
///
/// As [`crate::load_objects_noted`].
pub fn load_project_as_saved(path: &Path, layout: &PlateLayout) -> Result<Project, crate::LoadError> {
    load_project_placing(path, layout, true)
}

fn load_project_placing(path: &Path, layout: &PlateLayout, as_saved: bool) -> Result<Project, crate::LoadError> {
    let mut project = load_project_objects(path, layout, as_saved)?;
    // Each plate's G-code by layer, by its 1-based id as Bambu numbers them.
    if crate::is_project_file(path) && !crate::bread::is_bread_file(path) {
        let codes = crate::filaments::read_3mf_colours(path).codes;
        for (id, info) in codes {
            if let Some(p) = id.checked_sub(1).and_then(|i| project.plates.get_mut(i)) {
                p.custom_gcodes = info;
            }
        }
    }
    Ok(project)
}

fn load_project_objects(path: &Path, layout: &PlateLayout, as_saved: bool) -> Result<Project, crate::LoadError> {
    if crate::bread::is_bread_file(path) {
        // A `.bread` nudl saved with its places keeps its plates.
        let loaded = crate::bread::load_bread(path, layout.centre(0))?;
        let plates = if loaded.placed { loaded.plates } else { vec![PlateInfo::default()] };
        return Ok(Project { objects: loaded.objects, plates, notes: loaded.notes, placed: loaded.placed });
    }
    let file = if crate::is_project_file(path) { read_plates(path) } else { None };
    let file = match file {
        Some(f) if as_saved || f.plates.len() > 1 || !f.parked.is_empty() => f,
        // One plate with nothing to say of it: nudl wrote its objects where
        // they stood.
        None if as_saved && crate::is_project_file(path) => {
            let (objects, _) = crate::object::load_mesh_objects(path, None)?;
            return Ok(Project { objects, plates: vec![PlateInfo::default()], notes: Vec::new(), placed: true });
        }
        other => {
            let c = layout.centre(0);
            let (objects, notes) = crate::load_objects_noted(path, c)?;
            let plates = vec![other.and_then(|f| f.plates.into_iter().next()).unwrap_or_default()];
            return Ok(Project { objects, plates, notes, placed: false });
        }
    };
    let (mut objects, items) = crate::object::load_mesh_objects(path, None)?;
    let (bed_min, bed_max) = file.bed.unwrap_or((layout.bed_min, layout.bed_max));
    let grid = BambuGrid { bed_min, bed_max, count: file.plates.len() };
    for (o, &item) in objects.iter_mut().zip(&items) {
        // On no plate's list: off the plates (Bambu lists every object that
        // is on one), where nudl had it when the file says.
        if file.listed.get(item).is_some_and(Option::is_none) {
            if let Some((_, at)) = file.parked.iter().find(|(k, _)| *k == item) {
                o.placement.position = *at;
                continue;
            }
            let d = grid.to_layout(layout, 0);
            o.placement.position[0] += d[0];
            o.placement.position[1] += d[1];
            let (lo, hi) = o.world_bounds();
            o.placement.position[0] += layout.park_shift([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]);
            continue;
        }
        let (lo, hi) = o.world_bounds();
        let at = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0];
        let plate = grid.plate_at(at).or_else(|| file.listed.get(item).copied().flatten()).unwrap_or(0);
        let d = grid.to_layout(layout, plate);
        o.placement.position[0] += d[0];
        o.placement.position[1] += d[1];
    }
    Ok(Project { objects, plates: file.plates, notes: Vec::new(), placed: true })
}

/// The plates to save with a project ([`crate::write_project_plates`]).
#[derive(Clone, Copy, Debug)]
pub struct SavePlates<'a> {
    pub layout: PlateLayout,
    pub plates: &'a [PlateInfo],
    /// Each object's plate (`None`: on none).
    pub plate_of: &'a [Option<usize>],
    /// The machine's `machine_pause_gcode` and `template_custom_gcode`,
    /// which Bambu writes beside each pause and template mark
    /// ([`crate::custom_gcode::write`]).
    pub machine_gcodes: (&'a str, &'a str),
}

impl SavePlates<'_> {
    /// How to move an object of plate `plate` onto Bambu's grid for the
    /// file. One on no plate (its footprint's centre at `centre`) keeps its
    /// place from plate 1, unless one of Bambu's plates is there (Bambu's
    /// rows go to -Y, nudl's to +Y): then it goes past the grid's last
    /// column, where Bambu has no plate.
    pub(crate) fn file_shift(&self, plate: Option<usize>, centre: [f64; 2]) -> [f64; 2] {
        let grid = BambuGrid { bed_min: self.layout.bed_min, bed_max: self.layout.bed_max, count: self.plates.len().max(1) };
        let d = grid.to_layout(&self.layout, plate.unwrap_or(0));
        let shift = [-d[0], -d[1]];
        if plate.is_some() {
            return shift;
        }
        [shift[0] + grid.park_shift([centre[0] + shift[0], centre[1] + shift[1]]), shift[1]]
    }

    /// Whether the file needs the plate list: several plates, a named one
    /// or one with settings, or an object off the plates.
    pub(crate) fn listed(&self) -> bool {
        self.plates.len() > 1
            || self.plates.iter().any(|p| !p.name.is_empty() || !p.settings.is_empty() || p.locked)
            || self.plate_of.iter().any(Option::is_none)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a1() -> PlateLayout {
        PlateLayout::new([0.0, 0.0], [256.0, 256.0])
    }

    #[test]
    fn plates_go_in_rows_of_four_from_the_bed() {
        let l = a1();
        assert_eq!(l.offset(0), [0.0, 0.0]);
        assert_eq!(l.offset(1), [296.0, 0.0]);
        assert_eq!(l.offset(3), [888.0, 0.0]);
        assert_eq!(l.offset(4), [0.0, 296.0]);
        assert_eq!(l.offset(9), [296.0, 592.0]);
        assert_eq!(l.rect(1), ([296.0, 0.0], [552.0, 256.0]));
        assert_eq!(l.extent(1), ([0.0, 0.0], [256.0, 256.0]));
        assert_eq!(l.extent(6), ([0.0, 0.0], [1144.0, 552.0]));
    }

    #[test]
    fn an_object_belongs_to_the_plate_under_its_centre() {
        let l = a1();
        assert_eq!(l.cell_at(3, [128.0, 128.0]), Some(0));
        assert_eq!(l.cell_at(3, [300.0, 10.0]), Some(1));
        // In the gap, the nearer plate's cell.
        assert_eq!(l.cell_at(3, [270.0, 128.0]), Some(0));
        assert_eq!(l.cell_at(3, [280.0, 128.0]), Some(1));
        assert_eq!(l.plate_at(3, [280.0, 128.0]), None);
        // Past the plates there are.
        assert_eq!(l.cell_at(3, [128.0 + 3.0 * 296.0, 128.0]), None);
        assert_eq!(l.cell_at(3, [-200.0, 128.0]), None);
        assert_eq!(l.cell_at(3, [128.0, -200.0]), None);
        assert_eq!(l.plate_of(3, [290.0, 0.0, 0.0], [330.0, 20.0, 9.0]), Some(1));
        assert!(l.holds(1, [300.0, 1.0, 0.0], [330.0, 20.0, 9.0], 250.0));
        assert!(!l.holds(1, [290.0, 1.0, 0.0], [330.0, 20.0, 9.0], 250.0), "over the edge");
        assert!(!l.holds(1, [300.0, 1.0, 0.0], [330.0, 20.0, 260.0], 250.0), "too tall");
    }

    #[test]
    fn bambus_grid_follows_the_plate_count() {
        assert_eq!(BambuGrid::columns(1), 1);
        assert_eq!(BambuGrid::columns(2), 2);
        assert_eq!(BambuGrid::columns(4), 2);
        assert_eq!(BambuGrid::columns(5), 3);
        assert_eq!(BambuGrid::columns(9), 3);
        assert_eq!(BambuGrid::columns(10), 4);
        let g = BambuGrid { bed_min: [0.0, 0.0], bed_max: [256.0, 256.0], count: 5 };
        assert_eq!(g.offset(2), [2.0 * 307.2, 0.0]);
        let o = g.offset(4);
        assert!((o[0] - 307.2).abs() < 1e-9 && (o[1] + 307.2).abs() < 1e-9, "{o:?}");
        // hex_shelf.3mf's plates: plate 4 of 5 is at row 1, column 0.
        assert_eq!(g.plate_at([128.17, -174.0]), Some(3));
        assert_eq!(g.plate_at([742.36, 127.8]), Some(2));
        assert_eq!(g.plate_at([435.4, 132.8]), Some(1));
        // To nudl: plate 3 of Bambu's grid onto nudl's plate 3, kept from
        // the centre.
        let d = g.to_layout(&a1(), 3);
        assert!((d[0] - 888.0).abs() < 1e-9 && (d[1] - 307.2).abs() < 1e-9, "{d:?}");
    }

    #[test]
    fn plate_blocks_round_trip() {
        let plates = vec![
            PlateInfo { name: "Side & top".into(), locked: false, settings: vec![("curr_bed_type".into(), "Cool Plate".into())], ..PlateInfo::default() },
            PlateInfo::default(),
        ];
        let ids = vec!["2".to_owned(), "4".to_owned(), "2".to_owned()];
        let body = plates_config(&plates, &ids, &[Some(1), Some(0), Some(1)]);
        let parsed = parse_plates(&format!("<config>\n{body}</config>\n"));
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, 1);
        assert_eq!(parsed[0].1, plates[0]);
        assert_eq!(parsed[0].2, vec![("4".to_owned(), 0)]);
        assert_eq!(parsed[1].2, vec![("2".to_owned(), 0), ("2".to_owned(), 1)]);
    }

    #[test]
    fn the_printable_area_comes_from_the_settings() {
        let s = r#"{"printable_area": ["0x0", "180x0", "180x180", "0x180"]}"#;
        assert_eq!(printable_area(s), Some(([0.0, 0.0], [180.0, 180.0])));
        assert_eq!(printable_area("{}"), None);
    }
}
