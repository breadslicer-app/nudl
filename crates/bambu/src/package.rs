//! The `.gcode.3mf` package Bambu printers print from: a zip (OPC) with the
//! plate's G-code, its MD5, thumbnails and the metadata Bambu Studio writes.
//!
//! The layout mirrors Bambu Studio's (`bbs_3mf.cpp`, `_add_gcode_file_to_archive`
//! and friends): plate `n`'s files are `Metadata/plate_<n>.*` (its G-code, MD5,
//! `.json`, the lit 512 px thumbnail, the unlit one, the 128 px one) plus
//! `top_<n>.png` and `pick_<n>.png` (the bed from above; each object in the
//! colour of its `identify_id`, what the printer's object skipping reads),
//! and each plate has its `<plate>` block in `model_settings.config` (its
//! files, `filament_volume_maps`, a `<model_instance>` per object) and
//! `slice_info.config` (an `<object identify_id>` per object, the layers'
//! filaments). Objects are numbered from 101 across the package, as Bambu
//! numbers them (`label_object_enabled` stays false: nudl's G-code has no
//! object labels, `M624`/`M625`, so the printer cannot skip one).
//! [`write_gcode_3mf`] writes one plate (Bambu's "export plate n"),
//! [`merge_packages`] several (Bambu's "export all"), copying each plate's
//! entries as they are compressed but for its objects' numbers, renumbered
//! in every file that says them (the pick picture and `plate_<n>.json` too). One difference: Bambu also stores the full
//! mesh of every object (`3D/Objects/object_N.model`, 17 MB for a Benchy),
//! which only matters for reopening the project in the slicer. nudl writes an
//! empty but valid `3D/3dmodel.model` instead.
//!
//! **To verify on hardware:** that the A1 prints a package without the object
//! model (from the SD card and when sent over the network). If it refuses,
//! the fix is to add a minimal object (its bounding box) to the model.

use std::fmt::Write as _;
use std::io::{Seek, Write};

use md5::{Digest, Md5};
use nudl_profile::RawConfig;
use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, ZipWriter};

/// The Bambu Studio version the package says it was written by. The firmware
/// and Bambu Studio read it; this is the version whose output nudl mirrors.
pub const BAMBU_COMPAT_VERSION: &str = "02.07.01.62";

/// Why the package could not be written.
#[derive(Debug)]
pub enum PackageError {
    Zip(zip::result::ZipError),
    Io(std::io::Error),
}

impl std::fmt::Display for PackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Zip(e) => write!(f, "cannot write the .gcode.3mf: {e}"),
            Self::Io(e) => write!(f, "cannot write the .gcode.3mf: {e}"),
        }
    }
}

impl std::error::Error for PackageError {}

impl From<zip::result::ZipError> for PackageError {
    fn from(e: zip::result::ZipError) -> Self {
        Self::Zip(e)
    }
}

impl From<std::io::Error> for PackageError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// What `slice_info.config` and `plate_1.json` report about the plate.
#[derive(Clone, Debug, PartialEq)]
pub struct SliceInfo {
    /// Total estimated time, s.
    pub prediction_s: f64,
    pub weight_g: f64,
    pub filament_used_m: f64,
    /// Name shown for the object.
    pub object_name: String,
    /// Bounds of the first layer, mm: `[min x, min y, max x, max y]`.
    pub first_layer_bbox: [f64; 4],
    /// Area of the first layer, mm².
    pub first_layer_area: f64,
    pub layer_height: f64,
    /// Bambu's plate name ("Textured PEI Plate", "Cool Plate", ...).
    pub curr_bed_type: String,
    /// Multi-filament prints: what each used slot takes (empty with one
    /// filament: the totals above are its).
    pub filaments: Vec<FilamentUse>,
    /// Multi-filament prints: the slots of each run of layers, `(slots,
    /// first layer, last layer)`, as Bambu's `layer_filament_lists`.
    pub layer_filaments: Vec<(Vec<usize>, usize, usize)>,
    /// How many layers the plate prints (one filament: its one run of
    /// `layer_filament_lists`).
    pub layer_count: usize,
    /// The plate's objects, in order (their `identify_id` follows it).
    pub objects: Vec<ObjectInfo>,
}

/// One object of the plate, as the package lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectInfo {
    pub name: String,
    /// Its footprint's bounds on the bed, mm: `[min x, min y, max x, max y]`.
    pub bbox: [f64; 4],
    /// Its footprint's area, mm².
    pub area: f64,
}

/// The first object's `identify_id` in a package; the next ones follow.
pub const FIRST_IDENTIFY_ID: u32 = 101;

/// What one filament slot takes.
#[derive(Clone, Debug, PartialEq)]
pub struct FilamentUse {
    /// 0-based slot.
    pub slot: usize,
    pub used_m: f64,
    pub used_g: f64,
}

/// Entry `i` of a per-filament option (its first when shorter).
fn at<'a>(config: &'a RawConfig, key: &str, i: usize) -> Option<&'a str> {
    match config.get(key)? {
        serde_json::Value::Array(a) => a.get(i).or(a.first())?.as_str(),
        serde_json::Value::String(s) => Some(s),
        _ => None,
    }
}

/// Everything that goes into the package.
#[derive(Clone, Copy, Debug)]
pub struct PackageInput<'a> {
    /// 1-based plate number: the package's files are
    /// `Metadata/plate_<plate>.*`.
    pub plate: usize,
    /// The plate's name (`plater_name`; empty: "Plate n").
    pub plate_name: &'a str,
    pub gcode: &'a [u8],
    /// 512x512 PNG.
    pub thumbnail_png: &'a [u8],
    /// 512x512 PNG, unlit (`plate_no_light_<n>.png`); empty: the lit one.
    pub thumbnail_no_light_png: &'a [u8],
    /// 128x128 PNG.
    pub thumbnail_small_png: &'a [u8],
    /// 512x512 PNGs of the bed from above (`top_<n>.png`) and of its
    /// objects in their pick colours (`pick_<n>.png`); empty: none.
    pub top_png: &'a [u8],
    pub pick_png: &'a [u8],
    /// The merged print configuration, stored as `project_settings.config`.
    pub config: &'a RawConfig,
    pub info: &'a SliceInfo,
}

/// Uppercase hex MD5, as Bambu writes `plate_1.gcode.md5`.
#[must_use]
pub fn md5_upper_hex(data: &[u8]) -> String {
    let digest = Md5::digest(data);
    let mut s = String::with_capacity(32);
    for b in digest {
        let _ = write!(s, "{b:02X}");
    }
    s
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Bambu's short plate name used in `plate_1.json`.
fn bed_type_short(curr_bed_type: &str) -> &'static str {
    match curr_bed_type {
        "Cool Plate" => "cool_plate",
        "Engineering Plate" => "eng_plate",
        "High Temp Plate" => "hot_plate",
        "Supertack Plate" | "Cool Plate (SuperTack)" => "supertack_plate",
        "Textured Cool Plate" => "textured_cool_plate",
        _ => "textured_plate",
    }
}

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
 <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
 <Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>
 <Default Extension="png" ContentType="image/png"/>
 <Default Extension="gcode" ContentType="text/x.gcode"/>
</Types>"#;

/// The package's relationships: its cover is plate `n`'s thumbnail (the
/// first plate it holds, as Bambu's).
fn rels(n: usize) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/3D/3dmodel.model" Id="rel-1" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
 <Relationship Target="/Metadata/plate_{n}.png" Id="rel-2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail"/>
 <Relationship Target="/Metadata/plate_{n}.png" Id="rel-4" Type="http://schemas.bambulab.com/package/2021/cover-thumbnail-middle"/>
<Relationship Target="/Metadata/plate_{n}_small.png" Id="rel-5" Type="http://schemas.bambulab.com/package/2021/cover-thumbnail-small"/>
</Relationships>"#
    )
}

/// `model_settings.config.rels`: every plate G-code in the package.
fn model_settings_rels(plates: &[usize]) -> String {
    let mut s = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n",
    );
    for (k, n) in plates.iter().enumerate() {
        let _ = writeln!(
            s,
            r#" <Relationship Target="/Metadata/plate_{n}.gcode" Id="rel-{}" Type="http://schemas.bambulab.com/package/2021/gcode"/>"#,
            k + 1
        );
    }
    s.push_str("</Relationships>");
    s
}

fn model_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:BambuStudio="http://schemas.bambulab.com/package/2021" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06" requiredextensions="p">
 <metadata name="Application">BambuStudio-{BAMBU_COMPAT_VERSION}</metadata>
 <metadata name="BambuStudio:3mfVersion">1</metadata>
 <metadata name="Generator">nudl {}</metadata>
 <resources>
 </resources>
 <build>
 </build>
</model>
"#,
        env!("CARGO_PKG_VERSION")
    )
}

/// One plate of the project for `model_settings.config`.
#[derive(Clone, Copy)]
struct Listed<'a> {
    n: usize,
    name: &'a str,
    /// Its slice, when the package holds it, and whether its top and pick
    /// pictures are there.
    sliced: Option<(&'a SliceInfo, bool)>,
}

/// The `identify_id` of the first object of each plate in `infos` (in
/// package order), numbered on from [`FIRST_IDENTIFY_ID`] across them.
fn id_bases<'a>(infos: impl Iterator<Item = &'a SliceInfo>) -> Vec<u32> {
    let mut next = FIRST_IDENTIFY_ID;
    infos
        .map(|i| {
            let base = next;
            next += u32::try_from(i.objects.len()).unwrap_or(0);
            base
        })
        .collect()
}

/// `model_settings.config`: a `<plate>` block per plate of the project. A
/// plate the package does not hold is listed with no G-code, as Bambu lists
/// it.
fn model_settings_xml(plates: &[Listed<'_>]) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n");
    let bases = id_bases(plates.iter().filter_map(|p| p.sliced.map(|s| s.0)));
    let mut base = bases.iter();
    for p in plates {
        let (n, info) = (p.n, p.sliced);
        let name = xml_escape(p.name);
        let _ = write!(
            s,
            r#"  <plate>
    <metadata key="plater_id" value="{n}"/>
    <metadata key="plater_name" value="{name}"/>
    <metadata key="locked" value="false"/>
    <metadata key="filament_map_mode" value="Auto For Flush"/>
"#
        );
        match info {
            Some((info, pictures)) => {
                let maps = filament_maps(info);
                let volumes = vec!["0"; maps.split(' ').count()].join(" ");
                let _ = write!(
                    s,
                    r#"    <metadata key="filament_maps" value="{maps}"/>
    <metadata key="filament_volume_maps" value="{volumes}"/>
    <metadata key="gcode_file" value="Metadata/plate_{n}.gcode"/>
    <metadata key="thumbnail_file" value="Metadata/plate_{n}.png"/>
    <metadata key="thumbnail_no_light_file" value="Metadata/plate_no_light_{n}.png"/>
"#
                );
                if pictures {
                    let _ = write!(
                        s,
                        r#"    <metadata key="top_file" value="Metadata/top_{n}.png"/>
    <metadata key="pick_file" value="Metadata/pick_{n}.png"/>
"#
                    );
                }
                // No object is in the package's model (only the slice is):
                // Bambu Studio skips the instances it does not find.
                let first = base.next().copied().unwrap_or(FIRST_IDENTIFY_ID);
                for k in 0..info.objects.len() {
                    let id = first + u32::try_from(k).unwrap_or(0);
                    let _ = write!(
                        s,
                        r#"    <model_instance>
      <metadata key="object_id" value="{}"/>
      <metadata key="instance_id" value="0"/>
      <metadata key="identify_id" value="{id}"/>
    </model_instance>
"#,
                        id + 1 - FIRST_IDENTIFY_ID
                    );
                }
            }
            None => s.push_str("    <metadata key=\"gcode_file\" value=\"\"/>\n"),
        }
        s.push_str("  </plate>\n");
    }
    s.push_str("  <assemble>\n  </assemble>\n</config>\n");
    s
}

/// `filament_maps`: every filament on the one extruder ("1 1" for two).
fn filament_maps(info: &SliceInfo) -> String {
    let n = info.filaments.iter().map(|f| f.slot + 1).max().unwrap_or(1).max(1);
    vec!["1"; n].join(" ")
}

/// `slice_info.config`: a `<plate>` block per plate the package holds,
/// `(number, its slice)`; its objects numbered from `first_id`.
fn slice_info_xml(config: &RawConfig, plates: &[(usize, &SliceInfo)], first_id: u32) -> String {
    let mut s = String::with_capacity(2048 * plates.len().max(1));
    let _ = write!(
        s,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <header>
    <header_item key="X-BBL-Client-Type" value="slicer"/>
    <header_item key="X-BBL-Client-Version" value="{BAMBU_COMPAT_VERSION}"/>
  </header>
"#
    );
    let mut id = first_id;
    for &(n, info) in plates {
        slice_info_plate(&mut s, config, n, info, id);
        id += u32::try_from(info.objects.len()).unwrap_or(0);
    }
    s.push_str("</config>\n");
    s
}

/// One plate's `<plate>` block of `slice_info.config`, its objects
/// numbered from `first_id`.
fn slice_info_plate(s: &mut String, config: &RawConfig, plate: usize, info: &SliceInfo, first_id: u32) {
    let nozzle = config.f64_or("nozzle_diameter", 0.4);
    let ftype = config.str("filament_type").unwrap_or("PLA");
    let fid = config.str("filament_id").or_else(|| config.str("filament_ids")).unwrap_or("");
    let color = config
        .str("filament_colour")
        .or_else(|| config.str("default_filament_colour"))
        .filter(|c| !c.is_empty())
        .unwrap_or("#00AE42");
    let maps = filament_maps(info);
    let limits = vec!["0"; maps.split(' ').count()].join(" ");
    let line = |id: usize, fid: &str, ftype: &str, color: &str, used_m: f64, used_g: f64| {
        format!(
            "    <filament id=\"{id}\" tray_info_idx=\"{}\" type=\"{}\" color=\"{}\" used_m=\"{used_m:.2}\" used_g=\"{used_g:.2}\" group_id=\"0\" nozzle_diameter=\"{nozzle:.2}\" volume_type=\"Standard\" used_for_object=\"true\" used_for_support=\"false\"/>\n",
            xml_escape(fid),
            xml_escape(ftype),
            xml_escape(color)
        )
    };
    let filament_lines = if info.filaments.is_empty() {
        line(1, fid, ftype, color, info.filament_used_m, info.weight_g)
    } else {
        info.filaments
            .iter()
            .map(|f| {
                line(
                    f.slot + 1,
                    at(config, "filament_ids", f.slot).or_else(|| at(config, "filament_id", f.slot)).unwrap_or(""),
                    at(config, "filament_type", f.slot).unwrap_or("PLA"),
                    at(config, "filament_colour", f.slot).unwrap_or("#00AE42"),
                    f.used_m,
                    f.used_g,
                )
            })
            .collect()
    };
    let objects: String = info
        .objects
        .iter()
        .enumerate()
        .map(|(k, o)| {
            format!(
                "    <object identify_id=\"{}\" name=\"{}\" skipped=\"false\" />\n",
                first_id + u32::try_from(k).unwrap_or(0),
                xml_escape(&o.name)
            )
        })
        .collect();
    // One filament: all the layers are one run of its slot (Bambu writes it).
    let one_run;
    let runs: &[(Vec<usize>, usize, usize)] = if info.layer_filaments.is_empty() && info.layer_count > 0 {
        one_run = [(vec![info.filaments.first().map_or(0, |f| f.slot)], 0, info.layer_count - 1)];
        &one_run
    } else {
        &info.layer_filaments
    };
    let layer_lists = if runs.is_empty() {
        String::new()
    } else {
        let mut l = String::from("    <layer_filament_lists>\n");
        for (slots, a, b) in runs {
            let ids: Vec<String> = slots.iter().map(ToString::to_string).collect();
            let _ = writeln!(
                l,
                "      <layer_filament_list filament_list=\"{}\" layer_ranges=\"{a} {b}\" />",
                ids.join(" ")
            );
        }
        l.push_str("    </layer_filament_lists>\n");
        l
    };
    let _ = write!(
        s,
        r#"  <plate>
    <metadata key="index" value="{plate}"/>
    <metadata key="extruder_type" value="0"/>
    <metadata key="nozzle_volume_type" value="0"/>
    <metadata key="printer_model_id" value=""/>
    <metadata key="nozzle_diameters" value="{nozzle}"/>
    <metadata key="timelapse_type" value="0"/>
    <metadata key="prediction" value="{prediction}"/>
    <metadata key="weight" value="{weight:.2}"/>
    <metadata key="first_layer_time" value="0.000000"/>
    <metadata key="outside" value="false"/>
    <metadata key="support_used" value="false"/>
    <metadata key="label_object_enabled" value="false"/>
    <metadata key="enable_filament_dynamic_map" value="false"/>
    <metadata key="has_filament_switcher" value="false"/>
    <metadata key="filament_maps" value="{maps}"/>
    <metadata key="limit_filament_maps" value="{limits}"/>
{objects}{filament_lines}    <nozzle id="0" extruder_id="1" nozzle_diameter="{nozzle}" volume_type="Standard"/>
{layer_lists}  </plate>
"#,
        prediction = info.prediction_s.round() as i64,
        weight = info.weight_g,
    );
}

fn plate_json(config: &RawConfig, info: &SliceInfo) -> String {
    let color = config
        .str("filament_colour")
        .or_else(|| config.str("default_filament_colour"))
        .filter(|c| !c.is_empty())
        .unwrap_or("#00AE42");
    let (colors, ids): (Vec<String>, Vec<usize>) = if info.filaments.is_empty() {
        (vec![color.to_owned()], vec![0])
    } else {
        info.filaments
            .iter()
            .map(|f| (at(config, "filament_colour", f.slot).unwrap_or(color).to_owned(), f.slot))
            .unzip()
    };
    let b = info.first_layer_bbox;
    // Each object's box (one object, or none listed: the first layer's).
    let objects: Vec<serde_json::Value> = if info.objects.len() > 1 {
        info.objects
            .iter()
            .enumerate()
            .map(|(k, o)| {
                serde_json::json!({
                    "area": o.area,
                    "bbox": o.bbox,
                    "id": FIRST_IDENTIFY_ID + u32::try_from(k).unwrap_or(0),
                    "layer_height": info.layer_height,
                    "name": o.name,
                })
            })
            .collect()
    } else {
        vec![serde_json::json!({
            "area": info.first_layer_area,
            "bbox": b,
            "id": FIRST_IDENTIFY_ID,
            "layer_height": info.layer_height,
            "name": info.object_name,
        })]
    };
    let v = serde_json::json!({
        "bbox_all": b,
        "bbox_objects": objects,
        "bed_type": bed_type_short(&info.curr_bed_type),
        "filament_colors": colors,
        "filament_ids": ids,
        "first_extruder": 0,
        "first_layer_time": 0.0,
        "is_seq_print": false,
        "nozzle_diameter": config.f64_or("nozzle_diameter", 0.4),
        "version": 2,
    });
    v.to_string()
}

/// A project's model `Application` as Bambu Studio writes it: Bambu
/// Studio opens a 3MF as its own project (plates, settings) only when it
/// starts with `BambuStudio-`.
pub const BAMBU_APPLICATION: &str = "BambuStudio-02.07.01.62";

/// Bambu's 3MF format version (`BambuStudio:3mfVersion`, its namespace
/// [`BAMBU_NAMESPACE`]).
pub const BAMBU_3MF_VERSION: &str = "1";

/// The namespace of Bambu's model metadata (`BambuStudio:`).
pub const BAMBU_NAMESPACE: &str = "http://schemas.bambulab.com/package/2021";

/// `project_settings.config` for a project file Bambu Studio opens as its
/// own: the configuration `config` as Bambu types it, plate type
/// `curr_bed_type` (Bambu's name, e.g. "Textured PEI Plate").
#[must_use]
pub fn project_settings_config(config: &RawConfig, curr_bed_type: &str) -> Vec<u8> {
    project_settings(config, curr_bed_type)
}

/// The options Bambu Studio writes in `project_settings.config` that nudl's
/// profiles lack, with Bambu's values and types
/// (`scripts/make_project_defaults.py`).
const PROJECT_DEFAULTS: &str = include_str!("../data/project_defaults.json");

/// Values only nudl knows, and the Bambu value the package says instead so
/// Bambu Studio and Bambu Connect read it: `(option, nudl's, Bambu's)`. The
/// zonal infill's core is Bambu's tri-hexagon.
const NUDL_ONLY_VALUES: [(&str, &str, &str); 1] = [("sparse_infill_pattern", "zonal", "tri-hexagon")];

/// `project_settings.config` as Bambu Studio writes it: every option, typed
/// as Bambu types it (Bambu Connect does not import a package whose
/// settings lack options or have a list as plain text).
fn project_settings(config: &RawConfig, curr_bed_type: &str) -> Vec<u8> {
    use serde_json::Value;
    let mut obj = match serde_json::from_str::<Value>(PROJECT_DEFAULTS) {
        Ok(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    // Bambu's per-filament options are lists, one per slot.
    const LISTS: [&str; 1] = ["filament_settings_id"];
    // Bambu's single-point options (`ConfigOptionPoint`).
    const POINTS: [&str; 1] = ["best_object_pos"];
    for (k, v) in config.iter() {
        let v = match (obj.get(k), v) {
            // Typed as Bambu types it: a list option given as plain text.
            (Some(Value::Array(_)), Value::String(s)) => Value::Array(vec![Value::String(s.clone())]),
            (_, Value::String(s)) if LISTS.contains(&k.as_str()) => Value::Array(vec![Value::String(s.clone())]),
            // A point is `x,y` in Bambu's file, `XxY` in the profiles.
            (_, Value::String(s)) if POINTS.contains(&k.as_str()) && is_point(s) => Value::String(s.replacen('x', ",", 1)),
            (_, Value::String(s)) => match NUDL_ONLY_VALUES.iter().find(|(key, ours, _)| key == k && ours == s) {
                Some((_, _, bambu)) => Value::String((*bambu).to_owned()),
                None => v.clone(),
            },
            _ => v.clone(),
        };
        obj.insert(k.clone(), v);
    }
    if let Some(id) = config.str("filament_id").filter(|id| !id.is_empty())
        && !matches!(obj.get("filament_ids"), Some(Value::Array(a)) if a.len() > 1)
    {
        obj.insert("filament_ids".into(), Value::Array(vec![Value::String(id.to_owned())]));
    }
    // The legacy `wall_infill_order` stands for `wall_sequence`, as Bambu loads it.
    if config.get("wall_sequence").is_none()
        && let Some(seq) = config.str("wall_infill_order").and_then(nudl_profile::WallSequence::from_legacy_wall_infill_order)
    {
        let name = match seq {
            nudl_profile::WallSequence::InnerOuter => "inner wall/outer wall",
            nudl_profile::WallSequence::OuterInner => "outer wall/inner wall",
            nudl_profile::WallSequence::InnerOuterInner => "inner-outer-inner wall",
        };
        obj.insert("wall_sequence".into(), name.into());
    }
    // Printer, process and filament: what each inherits and changes. Empty
    // as for Bambu's own presets.
    for key in ["inherits_group", "different_settings_to_system"] {
        obj.entry(key)
            .or_insert_with(|| Value::Array(vec![Value::String(String::new()); 3]));
    }
    obj.insert("curr_bed_type".into(), curr_bed_type.into());
    obj.insert("from".into(), "project".into());
    obj.insert("name".into(), "project_settings".into());
    obj.insert("version".into(), BAMBU_COMPAT_VERSION.into());
    serde_json::to_vec_pretty(&Value::Object(obj)).unwrap_or_default()
}

/// `0.5x0.5`: a profile point.
fn is_point(s: &str) -> bool {
    s.split_once('x')
        .is_some_and(|(a, b)| a.trim().parse::<f64>().is_ok() && b.trim().parse::<f64>().is_ok())
}

/// How hard the package deflates: level 5 makes the G-code as small as
/// Bambu Studio's packages (3-plate oracle: 83 KB against Bambu's 86 KB and
/// level 1's 144 KB; smaller uploads to the printer) for about 3x level 1's
/// time (a few ms per MB of G-code).
const DEFLATE_LEVEL: i64 = 5;

/// Writes the package to `w`.
///
/// # Errors
///
/// I/O and zip errors.
pub fn write_gcode_3mf<W: Write + Seek>(w: W, input: &PackageInput<'_>) -> Result<W, PackageError> {
    // The G-code's MD5 and its deflated bytes, on threads of their own while
    // the rest is written.
    std::thread::scope(|scope| {
        let md5 = scope.spawn(|| md5_upper_hex(input.gcode));
        let gcode = scope.spawn(|| deflated_entry(input.gcode, DEFLATE_LEVEL));
        write_package(w, input, || joined(md5), || joined(gcode))
    })
}

/// A scoped thread's result (its panic goes on).
fn joined<T>(h: std::thread::ScopedJoinHandle<'_, T>) -> T {
    h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
}

fn write_package<W: Write + Seek>(
    w: W,
    input: &PackageInput<'_>,
    md5: impl FnOnce() -> String,
    gcode: impl FnOnce() -> Option<Vec<u8>>,
) -> Result<W, PackageError> {
    let mut zip = ZipWriter::new(w);
    let deflate = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(DEFLATE_LEVEL));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let n = input.plate.max(1);

    let put = |zip: &mut ZipWriter<W>, name: &str, data: &[u8], opts: SimpleFileOptions| -> Result<(), PackageError> {
        zip.start_file(name, opts)?;
        zip.write_all(data)?;
        Ok(())
    };
    put(&mut zip, "[Content_Types].xml", CONTENT_TYPES.as_bytes(), deflate)?;
    put(&mut zip, "_rels/.rels", rels(n).as_bytes(), deflate)?;
    put(&mut zip, "3D/3dmodel.model", model_xml().as_bytes(), deflate)?;
    // PNGs are already compressed.
    put(&mut zip, &format!("Metadata/plate_{n}.png"), input.thumbnail_png, stored)?;
    let no_light = if input.thumbnail_no_light_png.is_empty() { input.thumbnail_png } else { input.thumbnail_no_light_png };
    put(&mut zip, &format!("Metadata/plate_no_light_{n}.png"), no_light, stored)?;
    put(&mut zip, &format!("Metadata/plate_{n}_small.png"), input.thumbnail_small_png, stored)?;
    let pictures = !input.top_png.is_empty() && !input.pick_png.is_empty();
    if pictures {
        put(&mut zip, &format!("Metadata/top_{n}.png"), input.top_png, stored)?;
        put(&mut zip, &format!("Metadata/pick_{n}.png"), input.pick_png, stored)?;
    }
    put(&mut zip, &format!("Metadata/plate_{n}.json"), plate_json(input.config, input.info).as_bytes(), deflate)?;
    put(&mut zip, 
        "Metadata/project_settings.config",
        &project_settings(input.config, &input.info.curr_bed_type),
        deflate,
    )?;
    put(&mut zip, 
        "Metadata/model_settings.config",
        model_settings_xml(&[Listed { n, name: input.plate_name, sliced: Some((input.info, pictures)) }]).as_bytes(),
        deflate,
    )?;
    put(&mut zip, "Metadata/_rels/model_settings.config.rels", model_settings_rels(&[n]).as_bytes(), deflate)?;
    put(&mut zip, 
        "Metadata/slice_info.config",
        slice_info_xml(input.config, &[(n, input.info)], FIRST_IDENTIFY_ID).as_bytes(),
        deflate,
    )?;
    put(&mut zip, &format!("Metadata/plate_{n}.gcode.md5"), md5().as_bytes(), deflate)?;
    match gcode() {
        Some(entry) => {
            let mut one = zip::ZipArchive::new(std::io::Cursor::new(entry.as_slice()))?;
            zip.raw_copy_file_rename(one.by_index_raw(0)?, format!("Metadata/plate_{n}.gcode"))?;
        }
        None => put(&mut zip, &format!("Metadata/plate_{n}.gcode"), input.gcode, deflate.large_file(true))?,
    }
    Ok(zip.finish()?)
}

/// `data` as a zip of one entry, deflated at `level`: in chunks on several
/// threads when it is big (each chunk primed with the 32 KB before it and
/// sync-flushed, so the chunks make one deflate stream about as small as one
/// thread's), for [`ZipWriter::raw_copy_file`]. `None` for 2 GB or more.
fn deflated_entry(data: &[u8], level: i64) -> Option<Vec<u8>> {
    // Leaves a G-code of 4 GB or more to the zip crate's zip64.
    let size = u32::try_from(data.len()).ok().filter(|&s| s < u32::MAX / 2)?;
    const CHUNK: usize = 1 << 20;
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let chunk = data.len().div_ceil(threads).max(CHUNK);
    let count = data.len().div_ceil(chunk).max(1);
    let level = flate2::Compression::new(u32::try_from(level).unwrap_or(6));
    let parts: Vec<(Vec<u8>, crc32fast::Hasher)> = if count == 1 {
        vec![deflate_chunk(data, 0, data.len(), level, true)]
    } else {
        std::thread::scope(|s| {
            let hs: Vec<_> = (1..count)
                .map(|k| s.spawn(move || deflate_chunk(data, k * chunk, ((k + 1) * chunk).min(data.len()), level, k + 1 == count)))
                .collect();
            let mut v = vec![deflate_chunk(data, 0, chunk, level, false)];
            v.extend(hs.into_iter().map(joined));
            v
        })
    };
    let mut crc = crc32fast::Hasher::new();
    let mut body = Vec::with_capacity(parts.iter().map(|p| p.0.len()).sum());
    for (bytes, c) in parts {
        crc.combine(&c);
        body.extend_from_slice(&bytes);
    }
    Some(one_entry_zip(b"g", &body, crc.finalize(), size))
}

/// `data[start..end]` raw-deflated, primed with the 32 KB before it; ended
/// when `last`, else sync-flushed (byte-aligned, no final block) for the
/// next chunk to follow. With its CRC.
fn deflate_chunk(data: &[u8], start: usize, end: usize, level: flate2::Compression, last: bool) -> (Vec<u8>, crc32fast::Hasher) {
    use flate2::{Compress, FlushCompress, Status};
    const WINDOW: usize = 32 * 1024;
    let piece = &data[start..end];
    let mut c = Compress::new(level, false);
    if start > 0 {
        let _ = c.set_dictionary(&data[start.saturating_sub(WINDOW)..start]);
    }
    let mut out = Vec::with_capacity(piece.len() / 4 + 4096);
    let flush = if last { FlushCompress::Finish } else { FlushCompress::Sync };
    loop {
        let read = usize::try_from(c.total_in()).unwrap_or(usize::MAX).min(piece.len());
        if out.capacity() - out.len() < 4096 {
            out.reserve(piece.len() / 8 + 4096);
        }
        match c.compress_vec(&piece[read..], &mut out, flush) {
            Ok(Status::StreamEnd) | Err(_) => break,
            // A sync flush is done once all is read and it left room.
            Ok(_) if !last && usize::try_from(c.total_in()).ok() == Some(piece.len()) && out.len() < out.capacity() => break,
            Ok(_) => {}
        }
    }
    let mut crc = crc32fast::Hasher::new();
    crc.update(piece);
    (out, crc)
}

/// A zip holding one deflated entry `name` (under 4 GB), its headers
/// written by hand.
fn one_entry_zip(name: &[u8], deflated: &[u8], crc: u32, size: u32) -> Vec<u8> {
    let mut z = Vec::with_capacity(deflated.len() + 128);
    let le16 = |z: &mut Vec<u8>, v: u16| z.extend_from_slice(&v.to_le_bytes());
    let le32 = |z: &mut Vec<u8>, v: u32| z.extend_from_slice(&v.to_le_bytes());
    let csize = u32::try_from(deflated.len()).unwrap_or(u32::MAX);
    let name_len = u16::try_from(name.len()).unwrap_or(0);
    // Version 2.0, no flags, deflated, DOS time and date 1980-01-01 (the
    // zip crate's default), CRC, sizes.
    let common = |z: &mut Vec<u8>| {
        for v in [0u16, 8, 0, 0x21] {
            le16(z, v);
        }
        le32(z, crc);
        le32(z, csize);
        le32(z, size);
        le16(z, name_len);
    };
    le32(&mut z, 0x0403_4b50);
    le16(&mut z, 20);
    common(&mut z);
    le16(&mut z, 0);
    z.extend_from_slice(name);
    z.extend_from_slice(deflated);
    let cd = u32::try_from(z.len()).unwrap_or(u32::MAX);
    le32(&mut z, 0x0201_4b50);
    le16(&mut z, 20);
    le16(&mut z, 20);
    common(&mut z);
    // Extra, comment, disk, attributes, offset.
    for v in [0u16, 0, 0, 0] {
        le16(&mut z, v);
    }
    le32(&mut z, 0);
    le32(&mut z, 0);
    z.extend_from_slice(name);
    let cd_len = u32::try_from(z.len()).unwrap_or(u32::MAX) - cd;
    le32(&mut z, 0x0605_4b50);
    for v in [0u16, 0, 1, 1] {
        le16(&mut z, v);
    }
    le32(&mut z, cd_len);
    le32(&mut z, cd);
    le16(&mut z, 0);
    z
}

/// One plate of a project for [`merge_packages`].
#[derive(Clone, Copy, Debug)]
pub struct MergePlate<'a> {
    /// Its 1-based number in the project.
    pub plate: usize,
    /// Its name (`plater_name`).
    pub name: &'a str,
    /// Its own package ([`write_gcode_3mf`], any plate number) and what it
    /// reports; `None`: the plate is listed, not printed (an empty plate,
    /// or one not exported).
    pub sliced: Option<(&'a [u8], &'a SliceInfo)>,
}

/// One package of several plates, as Bambu's "export all plates": each
/// sliced plate's files renamed to its number and copied as they are
/// compressed, the metadata of every plate, the project settings and cover
/// of the first sliced one.
///
/// # Errors
///
/// When a plate's package is not one [`write_gcode_3mf`] wrote, or no plate
/// is sliced.
pub fn merge_packages(plates: &[MergePlate<'_>]) -> Result<Vec<u8>, PackageError> {
    use std::io::Cursor;
    let bad = |m: String| PackageError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, m));
    let mut sources = Vec::new();
    for p in plates {
        let Some((bytes, info)) = p.sliced else { continue };
        let zip = zip::ZipArchive::new(Cursor::new(bytes))?;
        let own = zip
            .file_names()
            .find_map(|n| n.strip_prefix("Metadata/plate_")?.strip_suffix(".gcode")?.parse::<usize>().ok())
            .ok_or_else(|| bad(format!("plate {}: no plate G-code in its package", p.plate)))?;
        let pictures = zip.index_for_name(&format!("Metadata/top_{own}.png")).is_some()
            && zip.index_for_name(&format!("Metadata/pick_{own}.png")).is_some();
        sources.push((p.plate, own, zip, info, pictures));
    }
    let Some(&(first, _, _, _, _)) = sources.first() else {
        return Err(bad("no sliced plate to export".into()));
    };
    let total: usize = plates.iter().filter_map(|p| p.sliced.map(|s| s.0.len())).sum();
    let mut out = ZipWriter::new(Cursor::new(Vec::with_capacity(total + 64 * 1024)));
    let deflate = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).compression_level(Some(DEFLATE_LEVEL));
    let put = |zip: &mut ZipWriter<Cursor<Vec<u8>>>, name: &str, data: &[u8]| -> Result<(), PackageError> {
        zip.start_file(name, deflate)?;
        zip.write_all(data)?;
        Ok(())
    };
    let copy = |zip: &mut ZipWriter<Cursor<Vec<u8>>>, src: &mut zip::ZipArchive<Cursor<&[u8]>>, from: &str, to: &str| -> Result<(), PackageError> {
        let f = src.by_name(from)?;
        zip.raw_copy_file_rename(f, to)?;
        Ok(())
    };
    put(&mut out, "[Content_Types].xml", CONTENT_TYPES.as_bytes())?;
    put(&mut out, "_rels/.rels", rels(first).as_bytes())?;
    put(&mut out, "3D/3dmodel.model", model_xml().as_bytes())?;
    // Each plate's objects numbered on across the package: every file that
    // names them (`slice_info.config`, `model_settings.config`, the pick
    // picture, `plate_<n>.json`) says the same numbers.
    let bases = id_bases(sources.iter().map(|s| s.3));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    // The pick pictures of plates after the first, renumbered on threads
    // (a few ms each).
    let picks: Vec<Option<Result<Vec<u8>, PackageError>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = sources
            .iter_mut()
            .zip(&bases)
            .map(|((n, own, src, _, pictures), &base)| {
                let shift = i64::from(base) - i64::from(FIRST_IDENTIFY_ID);
                let from = format!("Metadata/pick_{own}.png");
                let png = (*pictures && shift != 0).then(|| -> Result<Vec<u8>, PackageError> {
                    let mut png = Vec::new();
                    std::io::Read::read_to_end(&mut src.by_name(&from)?, &mut png)?;
                    Ok(png)
                });
                let n = *n;
                scope.spawn(move || {
                    png.map(|png| crate::png::shift_pick_ids(&png?, shift).ok_or_else(|| bad(format!("plate {n}: {from} is not a PNG nudl reads"))))
                })
            })
            .collect();
        handles.into_iter().map(joined).collect()
    });
    for (((n, own, src, _, pictures), &base), pick) in sources.iter_mut().zip(&bases).zip(picks) {
        let shift = i64::from(base) - i64::from(FIRST_IDENTIFY_ID);
        let mut files = vec![
            (format!("Metadata/plate_{own}.png"), format!("Metadata/plate_{n}.png")),
            (format!("Metadata/plate_no_light_{own}.png"), format!("Metadata/plate_no_light_{n}.png")),
            (format!("Metadata/plate_{own}_small.png"), format!("Metadata/plate_{n}_small.png")),
        ];
        if *pictures {
            files.push((format!("Metadata/top_{own}.png"), format!("Metadata/top_{n}.png")));
        }
        for (from, to) in files {
            copy(&mut out, src, &from, &to)?;
        }
        if *pictures {
            let from = format!("Metadata/pick_{own}.png");
            let to = format!("Metadata/pick_{n}.png");
            match pick {
                Some(png) => {
                    out.start_file(to.as_str(), stored)?;
                    out.write_all(&png?)?;
                }
                None => copy(&mut out, src, &from, &to)?,
            }
        }
        let json = format!("Metadata/plate_{own}.json");
        if shift == 0 {
            copy(&mut out, src, &json, &format!("Metadata/plate_{n}.json"))?;
        } else {
            let mut text = Vec::new();
            std::io::Read::read_to_end(&mut src.by_name(&json)?, &mut text)?;
            let mut v: serde_json::Value = serde_json::from_slice(&text).map_err(|e| bad(format!("plate {n}: {json}: {e}")))?;
            if let Some(objects) = v.get_mut("bbox_objects").and_then(serde_json::Value::as_array_mut) {
                for o in objects {
                    if let Some(id) = o.get("id").and_then(serde_json::Value::as_i64) {
                        o["id"] = (id + shift).into();
                    }
                }
            }
            put(&mut out, &format!("Metadata/plate_{n}.json"), v.to_string().as_bytes())?;
        }
    }
    if let Some((_, _, src, _, _)) = sources.first_mut() {
        copy(&mut out, src, "Metadata/project_settings.config", "Metadata/project_settings.config")?;
    }
    let listed: Vec<Listed<'_>> = plates
        .iter()
        .map(|p| Listed {
            n: p.plate,
            name: p.name,
            sliced: p.sliced.map(|s| (s.1, sources.iter().find(|x| x.0 == p.plate).is_some_and(|x| x.4))),
        })
        .collect();
    put(&mut out, "Metadata/model_settings.config", model_settings_xml(&listed).as_bytes())?;
    let numbers: Vec<usize> = sources.iter().map(|s| s.0).collect();
    put(&mut out, "Metadata/_rels/model_settings.config.rels", model_settings_rels(&numbers).as_bytes())?;
    // Each plate's block, from its own settings (its filaments' colours),
    // its objects numbered on across the package.
    let mut info = String::new();
    for ((n, own, src, _, _), base) in sources.iter_mut().zip(bases) {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut src.by_name("Metadata/slice_info.config")?, &mut text)?;
        let block = plate_block(&text).ok_or_else(|| bad(format!("plate {n}: no <plate> in its slice_info.config")))?;
        let block = block.replacen(
            &format!(r#"<metadata key="index" value="{own}"/>"#),
            &format!(r#"<metadata key="index" value="{n}"/>"#),
            1,
        );
        info.push_str(&renumber_ids(&block, base));
    }
    let header = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <header>
    <header_item key="X-BBL-Client-Type" value="slicer"/>
    <header_item key="X-BBL-Client-Version" value="{BAMBU_COMPAT_VERSION}"/>
  </header>
"#
    );
    put(&mut out, "Metadata/slice_info.config", format!("{header}{info}</config>\n").as_bytes())?;
    for (n, own, src, _, _) in &mut sources {
        for (from, to) in [
            (format!("Metadata/plate_{own}.gcode.md5"), format!("Metadata/plate_{n}.gcode.md5")),
            (format!("Metadata/plate_{own}.gcode"), format!("Metadata/plate_{n}.gcode")),
        ] {
            copy(&mut out, src, &from, &to)?;
        }
    }
    Ok(out.finish()?.into_inner())
}

/// A plate's `slice_info.config` block with its objects numbered from
/// `first` (its own package numbers them from [`FIRST_IDENTIFY_ID`]).
fn renumber_ids(block: &str, first: u32) -> String {
    const KEY: &str = "identify_id=\"";
    let mut out = String::with_capacity(block.len());
    let mut rest = block;
    while let Some(at) = rest.find(KEY) {
        let start = at + KEY.len();
        out.push_str(&rest[..start]);
        let len = rest[start..].find('"').unwrap_or(0);
        match rest[start..start + len].parse::<u32>() {
            Ok(id) => out.push_str(&(id - FIRST_IDENTIFY_ID.min(id) + first).to_string()),
            Err(_) => out.push_str(&rest[start..start + len]),
        }
        rest = &rest[start + len..];
    }
    out.push_str(rest);
    out
}

/// The `  <plate>` ... `  </plate>` block of a one-plate `slice_info.config`,
/// with its line ends.
fn plate_block(text: &str) -> Option<&str> {
    let start = text.find("  <plate>")?;
    let end = text[start..].find("</plate>\n")? + start + "</plate>\n".len();
    Some(&text[start..end])
}

/// The package as bytes.
///
/// # Errors
///
/// See [`write_gcode_3mf`].
pub fn gcode_3mf_bytes(input: &PackageInput<'_>) -> Result<Vec<u8>, PackageError> {
    let cursor = std::io::Cursor::new(Vec::with_capacity(input.gcode.len() / 3 + 64 * 1024));
    Ok(write_gcode_3mf(cursor, input)?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// A G-code deflated in chunks on several threads reads back whole (the
    /// zip reader checks its CRC), about as small as in one piece.
    #[test]
    fn gcode_deflates_in_parallel_chunks() {
        let gcode: Vec<u8> = (0..120_000u32).flat_map(|i| format!("G1 X{}.{} Y{} E{}\n", i % 251, i % 7, i % 199, i / 3).into_bytes()).collect();
        assert!(gcode.len() > 2 << 20, "{}", gcode.len());
        for data in [&gcode[..], &gcode[..1000], &[][..]] {
            let entry = deflated_entry(data, DEFLATE_LEVEL).unwrap();
            let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&entry)).unwrap();
            let mut back = Vec::new();
            zip.by_index(0).unwrap().read_to_end(&mut back).unwrap();
            assert_eq!(back, data);
        }
        let parallel = deflated_entry(&gcode, DEFLATE_LEVEL).unwrap().len();
        let mut one = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(5));
        one.write_all(&gcode).unwrap();
        let one = one.finish().unwrap().len();
        assert!(parallel < one + one / 50, "{parallel} vs {one}");
    }

    #[test]
    fn md5_is_uppercase_hex() {
        assert_eq!(md5_upper_hex(b""), "D41D8CD98F00B204E9800998ECF8427E");
    }

    /// Bambu Connect refuses a package whose settings lack Bambu's options or
    /// give a list option as text (found on the A1 with Connect 2.6).
    #[test]
    fn project_settings_are_typed_as_bambu() {
        let config = nudl_profile::bundled::a1_standard_pla().unwrap().merged();
        let info = SliceInfo {
            prediction_s: 1.0,
            weight_g: 1.0,
            filament_used_m: 1.0,
            object_name: "x".into(),
            first_layer_bbox: [0.0; 4],
            first_layer_area: 1.0,
            layer_height: 0.2,
            curr_bed_type: "Textured PEI Plate".into(),
            filaments: Vec::new(),
            layer_filaments: Vec::new(),
            layer_count: 0,
            objects: Vec::new(),
        };
        let v: serde_json::Value = serde_json::from_slice(&project_settings(&config, &info.curr_bed_type)).unwrap();
        assert!(v["filament_settings_id"].is_array());
        assert!(v["filament_colour"].is_array());
        assert_eq!(v["best_object_pos"], "0.5,0.5");
        assert_eq!(v["wall_sequence"], "inner wall/outer wall");
        assert_eq!(v["inherits_group"].as_array().map(Vec::len), Some(3));
        let defaults: serde_json::Value = serde_json::from_str(PROJECT_DEFAULTS).unwrap();
        for k in defaults.as_object().unwrap().keys() {
            assert!(v.get(k).is_some(), "{k} missing");
        }
        // nudl's own zonal infill is written as Bambu's closest pattern.
        let mut zonal = config.clone();
        zonal.set_text("sparse_infill_pattern", "zonal");
        let v: serde_json::Value = serde_json::from_slice(&project_settings(&zonal, &info.curr_bed_type)).unwrap();
        assert_eq!(v["sparse_infill_pattern"], "tri-hexagon");
    }

    #[test]
    fn package_round_trips() {
        let set = nudl_profile::bundled::a1_standard_pla().unwrap();
        let config = set.merged();
        let gcode = b"; HEADER_BLOCK_START\nG1 X1 Y2\n".repeat(1000);
        let info = SliceInfo {
            prediction_s: 2967.4,
            weight_g: 11.744,
            filament_used_m: 3.874,
            object_name: "benchy & co".into(),
            first_layer_bbox: [1.0, 2.0, 3.0, 4.0],
            first_layer_area: 4.0,
            layer_height: 0.2,
            curr_bed_type: "Textured PEI Plate".into(),
            filaments: Vec::new(),
            layer_filaments: Vec::new(),
            layer_count: 0,
            objects: Vec::new(),
        };
        let png = [0x89, b'P', b'N', b'G'];
        let bytes = gcode_3mf_bytes(&PackageInput {
            plate: 1,
            plate_name: "",
            gcode: &gcode,
            thumbnail_png: &png,
            thumbnail_no_light_png: &[],
            thumbnail_small_png: &png,
            top_png: &[],
            pick_png: &[],
            config: &config,
            info: &info,
        })
        .unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        for name in [
            "[Content_Types].xml",
            "_rels/.rels",
            "3D/3dmodel.model",
            "Metadata/plate_1.png",
            "Metadata/plate_1_small.png",
            "Metadata/plate_1.json",
            "Metadata/project_settings.config",
            "Metadata/model_settings.config",
            "Metadata/slice_info.config",
            "Metadata/plate_1.gcode.md5",
            "Metadata/plate_1.gcode",
        ] {
            assert!(zip.by_name(name).is_ok(), "{name} missing");
        }
        let mut g = Vec::new();
        zip.by_name("Metadata/plate_1.gcode").unwrap().read_to_end(&mut g).unwrap();
        assert_eq!(g, gcode);
        let mut md5 = String::new();
        zip.by_name("Metadata/plate_1.gcode.md5").unwrap().read_to_string(&mut md5).unwrap();
        assert_eq!(md5, md5_upper_hex(&gcode));
        let mut si = String::new();
        zip.by_name("Metadata/slice_info.config").unwrap().read_to_string(&mut si).unwrap();
        assert!(si.contains(r#"<metadata key="prediction" value="2967"/>"#), "{si}");
        assert!(si.contains(r#"used_g="11.74""#));
        assert!(si.contains(r#"tray_info_idx="GFA00""#));
        let mut pj = String::new();
        zip.by_name("Metadata/plate_1.json").unwrap().read_to_string(&mut pj).unwrap();
        let pj: serde_json::Value = serde_json::from_str(&pj).unwrap();
        assert_eq!(pj["bed_type"], "textured_plate");
        assert_eq!(pj["bbox_objects"][0]["name"], "benchy & co");
    }

    fn info(seconds: f64) -> SliceInfo {
        SliceInfo {
            prediction_s: seconds,
            weight_g: 1.5,
            filament_used_m: 0.5,
            object_name: "o".into(),
            first_layer_bbox: [0.0; 4],
            first_layer_area: 1.0,
            layer_height: 0.2,
            curr_bed_type: "Textured PEI Plate".into(),
            filaments: Vec::new(),
            layer_filaments: Vec::new(),
            layer_count: 10,
            objects: vec![ObjectInfo { name: "o".into(), bbox: [1.0, 2.0, 3.0, 4.0], area: 4.0 }],
        }
    }

    /// Plate 1 of a one-plate package: its relationships as before plates,
    /// its `<plate>` blocks as Bambu Studio's (checked against its CLI's
    /// 3-plate export: `filament_volume_maps`, the top and pick pictures, a
    /// `<model_instance>` and an `<object>` per object, numbered from 101,
    /// the layers' filament).
    #[test]
    fn plate_one_is_written_as_bambus() {
        assert_eq!(
            rels(1),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/3D/3dmodel.model" Id="rel-1" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
 <Relationship Target="/Metadata/plate_1.png" Id="rel-2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail"/>
 <Relationship Target="/Metadata/plate_1.png" Id="rel-4" Type="http://schemas.bambulab.com/package/2021/cover-thumbnail-middle"/>
<Relationship Target="/Metadata/plate_1_small.png" Id="rel-5" Type="http://schemas.bambulab.com/package/2021/cover-thumbnail-small"/>
</Relationships>"#
        );
        assert_eq!(
            model_settings_rels(&[1]),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/Metadata/plate_1.gcode" Id="rel-1" Type="http://schemas.bambulab.com/package/2021/gcode"/>
</Relationships>"#
        );
        assert_eq!(
            model_settings_xml(&[Listed { n: 1, name: "", sliced: Some((&info(1.0), true)) }]),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <plate>
    <metadata key="plater_id" value="1"/>
    <metadata key="plater_name" value=""/>
    <metadata key="locked" value="false"/>
    <metadata key="filament_map_mode" value="Auto For Flush"/>
    <metadata key="filament_maps" value="1"/>
    <metadata key="filament_volume_maps" value="0"/>
    <metadata key="gcode_file" value="Metadata/plate_1.gcode"/>
    <metadata key="thumbnail_file" value="Metadata/plate_1.png"/>
    <metadata key="thumbnail_no_light_file" value="Metadata/plate_no_light_1.png"/>
    <metadata key="top_file" value="Metadata/top_1.png"/>
    <metadata key="pick_file" value="Metadata/pick_1.png"/>
    <model_instance>
      <metadata key="object_id" value="1"/>
      <metadata key="instance_id" value="0"/>
      <metadata key="identify_id" value="101"/>
    </model_instance>
  </plate>
  <assemble>
  </assemble>
</config>
"#
        );
        let config = nudl_profile::bundled::a1_standard_pla().unwrap().merged();
        let si = slice_info_xml(&config, &[(1, &info(60.0))], FIRST_IDENTIFY_ID);
        assert!(si.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n  <header>"), "{si}");
        assert!(si.contains("<metadata key=\"limit_filament_maps\" value=\"0\"/>\n    <object identify_id=\"101\" name=\"o\" skipped=\"false\" />\n    <filament id=\"1\""), "{si}");
        assert!(si.contains("    <layer_filament_lists>\n      <layer_filament_list filament_list=\"0\" layer_ranges=\"0 9\" />\n    </layer_filament_lists>\n"), "{si}");
        assert!(si.contains("  </header>\n  <plate>\n    <metadata key=\"index\" value=\"1\"/>"), "{si}");
        assert!(si.ends_with("  </plate>\n</config>\n"), "{si}");
    }

    fn read(bytes: &[u8], name: &str) -> Vec<u8> {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut out = Vec::new();
        zip.by_name(name).unwrap_or_else(|e| panic!("{name}: {e}")).read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn plates_merge_into_one_package_as_bambus_export_all() {
        let config = nudl_profile::bundled::a1_standard_pla().unwrap().merged();
        let png = [0x89, b'P', b'N', b'G', 1];
        // A plate's one object in its own package's first number.
        let mut px = vec![0u8; 8 * 8 * 4];
        for p in &mut px.as_chunks_mut::<4>().0[9..12] {
            *p = crate::png::pick_colour(FIRST_IDENTIFY_ID);
        }
        let pick = crate::png::encode_rgba(8, 8, &px);
        let infos = [info(100.0), info(200.0), info(300.0)];
        let gcodes: Vec<Vec<u8>> = (0..3).map(|k| format!("; plate {k}\nG1 X{k}\n").repeat(500).into_bytes()).collect();
        // Each plate's own package; plate 3 exported as plate 7 once (its
        // number then), renumbered on merging.
        let own = [1, 2, 7];
        let packages: Vec<Vec<u8>> = (0..3)
            .map(|k| {
                gcode_3mf_bytes(&PackageInput {
                    plate: own[k],
                    plate_name: "x",
                    gcode: &gcodes[k],
                    thumbnail_png: &png,
                    thumbnail_no_light_png: &png,
                    thumbnail_small_png: &png,
                    top_png: &png,
                    pick_png: &pick,
                    config: &config,
                    info: &infos[k],
                })
                .unwrap()
            })
            .collect();
        // Plate 2 of 4 is empty: listed, not printed.
        let plates = [
            MergePlate { plate: 1, name: "Cubes", sliced: Some((&packages[0], &infos[0])) },
            MergePlate { plate: 2, name: "", sliced: None },
            MergePlate { plate: 3, name: "Bar & co", sliced: Some((&packages[1], &infos[1])) },
            MergePlate { plate: 4, name: "Post", sliced: Some((&packages[2], &infos[2])) },
        ];
        let bytes = merge_packages(&plates).unwrap();
        for (n, k) in [(1, 0), (3, 1), (4, 2)] {
            assert_eq!(read(&bytes, &format!("Metadata/plate_{n}.gcode")), gcodes[k]);
            assert_eq!(String::from_utf8(read(&bytes, &format!("Metadata/plate_{n}.gcode.md5"))).unwrap(), md5_upper_hex(&gcodes[k]));
            for f in [
                format!("plate_{n}.png"),
                format!("plate_no_light_{n}.png"),
                format!("plate_{n}_small.png"),
                format!("top_{n}.png"),
                format!("pick_{n}.png"),
                format!("plate_{n}.json"),
            ] {
                read(&bytes, &format!("Metadata/{f}"));
            }
        }
        let zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        assert!(!zip.file_names().any(|n| n.starts_with("Metadata/plate_2")), "the empty plate has no files");
        let ms = String::from_utf8(read(&bytes, "Metadata/model_settings.config")).unwrap();
        assert_eq!(ms.matches("<plate>").count(), 4);
        assert!(ms.contains(r#"<metadata key="plater_name" value="Bar &amp; co"/>"#));
        assert!(ms.contains(r#"<metadata key="plater_id" value="2"/>
    <metadata key="plater_name" value=""/>
    <metadata key="locked" value="false"/>
    <metadata key="filament_map_mode" value="Auto For Flush"/>
    <metadata key="gcode_file" value=""/>"#), "{ms}");
        assert!(ms.contains(r#"value="Metadata/plate_4.gcode""#));
        let si = String::from_utf8(read(&bytes, "Metadata/slice_info.config")).unwrap();
        assert_eq!(si.matches("<plate>").count(), 3);
        for (n, t) in [(1, 100), (3, 200), (4, 300)] {
            assert!(si.contains(&format!("<metadata key=\"index\" value=\"{n}\"/>\n    <metadata key=\"extruder_type\"")), "{si}");
            assert!(si.contains(&format!("<metadata key=\"prediction\" value=\"{t}\"/>")));
        }
        // Objects numbered on across the plates, in both files.
        for id in [101, 102, 103] {
            assert!(si.contains(&format!("<object identify_id=\"{id}\" name=\"o\"")), "{si}");
            assert!(ms.contains(&format!("<metadata key=\"identify_id\" value=\"{id}\"/>")), "{ms}");
        }
        assert!(ms.contains(r#"<metadata key="pick_file" value="Metadata/pick_4.png"/>"#));
        // The pick pictures and plate_<n>.json say the same numbers (each
        // plate's own package numbers its objects from 101), as Bambu's
        // export of all plates on the 3-plate oracle.
        for (n, id) in [(1, 101), (3, 102), (4, 103)] {
            let (_, _, px) = crate::png::decode_rgba(&read(&bytes, &format!("Metadata/pick_{n}.png"))).unwrap();
            let opaque: std::collections::BTreeSet<[u8; 4]> = px.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).copied().collect();
            assert_eq!(opaque.into_iter().collect::<Vec<_>>(), [crate::png::pick_colour(id)], "pick_{n}.png");
            let pj: serde_json::Value = serde_json::from_slice(&read(&bytes, &format!("Metadata/plate_{n}.json"))).unwrap();
            assert_eq!(pj["bbox_objects"][0]["id"], id, "plate_{n}.json");
        }
        let rels = String::from_utf8(read(&bytes, "Metadata/_rels/model_settings.config.rels")).unwrap();
        assert!(rels.contains("/Metadata/plate_1.gcode") && rels.contains("/Metadata/plate_3.gcode") && rels.contains("/Metadata/plate_4.gcode"));
        let cover = String::from_utf8(read(&bytes, "_rels/.rels")).unwrap();
        assert!(cover.contains("/Metadata/plate_1.png"));
        read(&bytes, "Metadata/project_settings.config");
        assert!(merge_packages(&[MergePlate { plate: 1, name: "", sliced: None }]).is_err());
    }
}
