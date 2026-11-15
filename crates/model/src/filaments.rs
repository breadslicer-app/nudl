//! Which filament prints which object or part of a 3MF: Bambu Studio's
//! `extruder` metadata in `Metadata/model_settings.config`.
//!
//! That is the only setting nudl reads from a project. The file's filament
//! numbers (1-based) map onto the user's own slots by index; a number past
//! the user's last slot is clamped by the caller, never turned into a new
//! slot or a different filament.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::Path;

use quick_xml::events::Event;

/// The filament of each part of one object, in the file's part order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectFilaments {
    /// The object's own filament, 1-based (0 = not given).
    pub extruder: usize,
    /// Its parts: triangle range (when the file gives one) and filament,
    /// 1-based (0 = the object's).
    pub parts: Vec<PartFilament>,
}

/// One part of an object.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartFilament {
    /// `firstid`..=`lastid` of the object's triangles, when given.
    pub triangles: Option<(usize, usize)>,
    pub extruder: usize,
}

fn attr(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref() == key)
        .map(|a| String::from_utf8_lossy(&a.value).into_owned())
}

/// The filaments of the build items of the 3MF at `path`, in build order;
/// `None` when the file has no Bambu settings.
#[must_use]
pub fn read_3mf_filaments(path: &Path) -> Option<Vec<ObjectFilaments>> {
    let file = std::fs::File::open(path).ok()?;
    let mut zip = zip::ZipArchive::new(file).ok()?;
    let mut text = String::new();
    zip.by_name("Metadata/model_settings.config").ok()?.read_to_string(&mut text).ok()?;
    let by_id = parse_settings(&text);
    let mut model = String::new();
    zip.by_name("3D/3dmodel.model").ok()?.read_to_string(&mut model).ok()?;
    let order = build_items(&model);
    Some(order.iter().map(|id| by_id.get(id).cloned().unwrap_or_default()).collect())
}

/// `object id` -> its filaments.
fn parse_settings(text: &str) -> HashMap<String, ObjectFilaments> {
    let mut out = HashMap::new();
    let mut reader = quick_xml::Reader::from_str(text);
    let mut object: Option<(String, ObjectFilaments)> = None;
    let mut in_part = false;
    loop {
        let (e, has_children) = match reader.read_event() {
            Ok(Event::Start(e)) => (e.into_owned(), true),
            Ok(Event::Empty(e)) => (e.into_owned(), false),
            Ok(Event::End(e)) => {
                match e.name().as_ref() {
                    b"part" | b"volume" => in_part = false,
                    b"object" => {
                        if let Some((id, o)) = object.take() {
                            out.insert(id, o);
                        }
                        in_part = false;
                    }
                    _ => {}
                }
                continue;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => continue,
        };
        match e.name().as_ref() {
            b"object" => {
                object = Some((attr(&e, b"id").unwrap_or_default(), ObjectFilaments::default()));
            }
            b"part" | b"volume" => {
                if let Some((_, o)) = &mut object {
                    let first = attr(&e, b"firstid").and_then(|v| v.parse::<usize>().ok());
                    let last = attr(&e, b"lastid").and_then(|v| v.parse::<usize>().ok());
                    o.parts.push(PartFilament {
                        triangles: match (first, last) {
                            (Some(a), Some(b)) if b > 0 => Some((a, b)),
                            _ => None,
                        },
                        extruder: 0,
                    });
                    in_part = has_children;
                }
            }
            b"metadata" => {
                if attr(&e, b"key").as_deref() == Some("extruder")
                    && let Some(v) = attr(&e, b"value").and_then(|v| v.parse::<usize>().ok())
                    && let Some((_, o)) = &mut object
                {
                    match o.parts.last_mut() {
                        Some(p) if in_part => p.extruder = v,
                        _ => o.extruder = v,
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// What else a project says about colours, besides each object's filament:
/// Bambu's colour changes by height (`Metadata/custom_gcode_per_layer.xml`,
/// plate 1) and whether triangles are painted (`paint_color`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColourInfo {
    /// Filament changes by height: from the layer at `z` (mm) up, the
    /// plate prints with filament `n` (1-based), as Bambu's `ToolChange`
    /// items (type 2). In print order.
    pub tool_changes: Vec<(f64, usize)>,
    /// Whether the file's mode is `MultiAsSingle` (one filament per object,
    /// changed by height), the only mode where Bambu applies tool changes.
    pub multi_as_single: bool,
    /// Other items by height (colour change `M600`, pause, custom G-code)
    /// that nudl does not print.
    pub other: usize,
    /// Triangles painted with colours (Bambu's brush), not supported yet.
    pub painted: bool,
}

impl ColourInfo {
    /// Whether the file asks for anything nudl does not show by itself.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tool_changes.is_empty() && self.other == 0 && !self.painted
    }
}

/// The colour changes by height and painting of the 3MF at `path`; empty
/// for other files.
#[must_use]
pub fn read_3mf_colours(path: &Path) -> ColourInfo {
    let mut out = ColourInfo::default();
    let Ok(file) = std::fs::File::open(path) else { return out };
    let Ok(mut zip) = zip::ZipArchive::new(file) else { return out };
    let mut text = String::new();
    if zip
        .by_name("Metadata/custom_gcode_per_layer.xml")
        .ok()
        .and_then(|mut f| f.read_to_string(&mut text).ok())
        .is_some()
    {
        parse_custom_gcodes(&text, &mut out);
    }
    // Painted triangles carry `paint_color` (Bambu's MMU segmentation).
    let models: Vec<String> = zip
        .file_names()
        .filter(|n| n.ends_with(".model"))
        .map(str::to_owned)
        .collect();
    for name in models {
        let mut body = Vec::new();
        if zip.by_name(&name).ok().and_then(|mut f| f.read_to_end(&mut body).ok()).is_some()
            && body.windows(b"paint_color=".len()).any(|w| w == b"paint_color=")
        {
            out.painted = true;
            break;
        }
    }
    out
}

/// Bambu's `custom_gcodes_per_layer` document, plate 1.
fn parse_custom_gcodes(text: &str, out: &mut ColourInfo) {
    let mut reader = quick_xml::Reader::from_str(text);
    let mut plate: Option<i64> = None;
    loop {
        let e = match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => e.into_owned(),
            Ok(Event::End(e)) if e.name().as_ref() == b"plate" => {
                plate = None;
                continue;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => continue,
        };
        match e.name().as_ref() {
            b"plate" => plate = Some(0),
            b"plate_info" => plate = attr(&e, b"id").and_then(|v| v.parse().ok()),
            b"mode" if plate == Some(1) => {
                out.multi_as_single = attr(&e, b"value").as_deref() == Some("MultiAsSingle");
            }
            b"layer" if plate == Some(1) => {
                let z = attr(&e, b"top_z").and_then(|v| v.parse::<f64>().ok());
                let extruder = attr(&e, b"extruder").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                // Files from before the `type` attribute name the G-code.
                let kind = attr(&e, b"type").and_then(|v| v.parse::<i64>().ok()).unwrap_or_else(|| {
                    match attr(&e, b"gcode").as_deref() {
                        Some("tool_change") => 2,
                        Some("M600") => 0,
                        Some("M601") => 1,
                        _ => 4,
                    }
                });
                match (kind, z) {
                    (2, Some(z)) => out.tool_changes.push((z, extruder.max(1))),
                    _ => out.other += 1,
                }
            }
            _ => {}
        }
    }
    out.tool_changes.sort_by(|a, b| a.0.total_cmp(&b.0));
}

/// Object ids of the build items, in order.
fn build_items(model: &str) -> Vec<String> {
    let mut reader = quick_xml::Reader::from_str(model);
    let mut out = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == b"item" => {
                if let Some(id) = attr(&e, b"objectid") {
                    out.push(id);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_tool_changes_by_height() {
        let xml = r##"<?xml version="1.0" encoding="utf-8"?><custom_gcodes_per_layer><plate><plate_info id="1"/><layer top_z="10" type="2" extruder="3" color="#E02020" extra="" gcode="tool_change"/><layer top_z="5" type="2" extruder="2" color="#101010" extra="" gcode="tool_change"/><layer top_z="7" type="1" extruder="1" color="" extra="pause" gcode="M601"/><mode value="MultiAsSingle"/></plate><plate><plate_info id="2"/><layer top_z="3" type="2" extruder="2" color="" extra="" gcode="tool_change"/></plate></custom_gcodes_per_layer>"##;
        let mut info = ColourInfo::default();
        parse_custom_gcodes(xml, &mut info);
        assert_eq!(info.tool_changes, vec![(5.0, 2), (10.0, 3)]);
        assert!(info.multi_as_single);
        assert_eq!(info.other, 1);
        assert!(!info.painted);
    }
}
