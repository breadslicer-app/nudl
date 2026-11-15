//! The `.gcode.3mf` package Bambu printers print from: a zip (OPC) with the
//! plate's G-code, its MD5, thumbnails and the metadata Bambu Studio writes.
//!
//! The layout mirrors Bambu Studio's (`bbs_3mf.cpp`, `_add_gcode_file_to_archive`
//! and friends) for one plate, with one difference: Bambu also stores the full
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
}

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
    pub gcode: &'a [u8],
    /// 512x512 PNG.
    pub thumbnail_png: &'a [u8],
    /// 128x128 PNG.
    pub thumbnail_small_png: &'a [u8],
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

const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/3D/3dmodel.model" Id="rel-1" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
 <Relationship Target="/Metadata/plate_1.png" Id="rel-2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail"/>
 <Relationship Target="/Metadata/plate_1.png" Id="rel-4" Type="http://schemas.bambulab.com/package/2021/cover-thumbnail-middle"/>
<Relationship Target="/Metadata/plate_1_small.png" Id="rel-5" Type="http://schemas.bambulab.com/package/2021/cover-thumbnail-small"/>
</Relationships>"#;

const MODEL_SETTINGS_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/Metadata/plate_1.gcode" Id="rel-1" Type="http://schemas.bambulab.com/package/2021/gcode"/>
</Relationships>"#;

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

fn model_settings_xml(info: &SliceInfo) -> String {
    let maps = filament_maps(info);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <plate>
    <metadata key="plater_id" value="1"/>
    <metadata key="plater_name" value=""/>
    <metadata key="locked" value="false"/>
    <metadata key="filament_map_mode" value="Auto For Flush"/>
    <metadata key="filament_maps" value="{maps}"/>
    <metadata key="gcode_file" value="Metadata/plate_1.gcode"/>
    <metadata key="thumbnail_file" value="Metadata/plate_1.png"/>
    <metadata key="thumbnail_no_light_file" value="Metadata/plate_no_light_1.png"/>
  </plate>
  <assemble>
  </assemble>
</config>
"#
    )
}

/// `filament_maps`: every filament on the one extruder ("1 1" for two).
fn filament_maps(info: &SliceInfo) -> String {
    let n = info.filaments.iter().map(|f| f.slot + 1).max().unwrap_or(1).max(1);
    vec!["1"; n].join(" ")
}

fn slice_info_xml(config: &RawConfig, info: &SliceInfo) -> String {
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
    let layer_lists = if info.layer_filaments.is_empty() {
        String::new()
    } else {
        let mut l = String::from("    <layer_filament_lists>\n");
        for (slots, a, b) in &info.layer_filaments {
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
    let mut s = String::with_capacity(2048);
    let _ = write!(
        s,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <header>
    <header_item key="X-BBL-Client-Type" value="slicer"/>
    <header_item key="X-BBL-Client-Version" value="{BAMBU_COMPAT_VERSION}"/>
  </header>
  <plate>
    <metadata key="index" value="1"/>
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
{filament_lines}    <nozzle id="0" extruder_id="1" nozzle_diameter="{nozzle}" volume_type="Standard"/>
{layer_lists}  </plate>
</config>
"#,
        prediction = info.prediction_s.round() as i64,
        weight = info.weight_g,
    );
    s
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
    let v = serde_json::json!({
        "bbox_all": b,
        "bbox_objects": [{
            "area": info.first_layer_area,
            "bbox": b,
            "id": 1,
            "layer_height": info.layer_height,
            "name": info.object_name,
        }],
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
fn project_settings(config: &RawConfig, info: &SliceInfo) -> Vec<u8> {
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
    obj.insert("curr_bed_type".into(), info.curr_bed_type.clone().into());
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

/// Writes the package to `w`.
///
/// # Errors
///
/// I/O and zip errors.
pub fn write_gcode_3mf<W: Write + Seek>(w: W, input: &PackageInput<'_>) -> Result<W, PackageError> {
    let mut zip = ZipWriter::new(w);
    // Deflate level 1: 4x faster than the default for ~1.6x the size of the
    // G-code, which compresses well anyway.
    let deflate = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(1))
        .large_file(input.gcode.len() >= u32::MAX as usize);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

    let mut put = |name: &str, data: &[u8], opts: SimpleFileOptions| -> Result<(), PackageError> {
        zip.start_file(name, opts)?;
        zip.write_all(data)?;
        Ok(())
    };
    put("[Content_Types].xml", CONTENT_TYPES.as_bytes(), deflate)?;
    put("_rels/.rels", RELS.as_bytes(), deflate)?;
    put("3D/3dmodel.model", model_xml().as_bytes(), deflate)?;
    // PNGs are already compressed.
    put("Metadata/plate_1.png", input.thumbnail_png, stored)?;
    put("Metadata/plate_no_light_1.png", input.thumbnail_png, stored)?;
    put("Metadata/plate_1_small.png", input.thumbnail_small_png, stored)?;
    put(
        "Metadata/plate_1.json",
        plate_json(input.config, input.info).as_bytes(),
        deflate,
    )?;
    put(
        "Metadata/project_settings.config",
        &project_settings(input.config, input.info),
        deflate,
    )?;
    put("Metadata/model_settings.config", model_settings_xml(input.info).as_bytes(), deflate)?;
    put(
        "Metadata/_rels/model_settings.config.rels",
        MODEL_SETTINGS_RELS.as_bytes(),
        deflate,
    )?;
    put(
        "Metadata/slice_info.config",
        slice_info_xml(input.config, input.info).as_bytes(),
        deflate,
    )?;
    put(
        "Metadata/plate_1.gcode.md5",
        md5_upper_hex(input.gcode).as_bytes(),
        deflate,
    )?;
    put("Metadata/plate_1.gcode", input.gcode, deflate)?;
    Ok(zip.finish()?)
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
        };
        let v: serde_json::Value = serde_json::from_slice(&project_settings(&config, &info)).unwrap();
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
        let v: serde_json::Value = serde_json::from_slice(&project_settings(&zonal, &info)).unwrap();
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
        };
        let png = [0x89, b'P', b'N', b'G'];
        let bytes = gcode_3mf_bytes(&PackageInput {
            gcode: &gcode,
            thumbnail_png: &png,
            thumbnail_small_png: &png,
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
}
