//! Which filament prints which object or part of a 3MF: Bambu Studio's
//! `extruder` metadata in `Metadata/model_settings.config`.
//!
//! That is the only setting nudl reads from a project. The file's filament
//! numbers (1-based) map onto the user's own slots by index; a number past
//! the user's last slot is clamped by the caller, never turned into a new
//! slot or a different filament.

use std::collections::HashMap;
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
    let mut budget = nudl_zip::Budget::default();
    let text = nudl_zip::text(&mut zip, "Metadata/model_settings.config", nudl_zip::MAX_TEXT, &mut budget).ok()?;
    let by_id = parse_settings(&text);
    let model = nudl_zip::text(&mut zip, "3D/3dmodel.model", nudl_zip::MAX_PART, &mut budget).ok()?;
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
/// each plate's G-code by layer (`Metadata/custom_gcode_per_layer.xml`:
/// pauses, filament changes, custom G-code) and whether triangles are
/// painted (`paint_color`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColourInfo {
    /// Each plate's marks by its 1-based id ([`crate::custom_gcode::parse`]).
    pub codes: Vec<(usize, crate::custom_gcode::Info)>,
    /// Triangles painted with colours (Bambu's brush), not supported yet.
    pub painted: bool,
}

impl ColourInfo {
    /// Whether the file asks for anything nudl does not show by itself.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.codes.iter().all(|(_, c)| c.is_empty()) && !self.painted
    }

    /// The marks of plate `id` (1-based).
    #[must_use]
    pub fn plate(&self, id: usize) -> crate::custom_gcode::Info {
        self.codes.iter().find(|(p, _)| *p == id).map(|(_, c)| c.clone()).unwrap_or_default()
    }
}

/// The G-code by layer and painting of the 3MF at `path`; empty for other
/// files.
#[must_use]
pub fn read_3mf_colours(path: &Path) -> ColourInfo {
    let mut out = ColourInfo::default();
    let Ok(file) = std::fs::File::open(path) else { return out };
    let Ok(mut zip) = zip::ZipArchive::new(file) else { return out };
    let mut budget = nudl_zip::Budget::default();
    if let Ok(text) = nudl_zip::text(&mut zip, crate::custom_gcode::FILE, nudl_zip::MAX_TEXT, &mut budget) {
        out.codes = crate::custom_gcode::parse(&text);
    }
    // Painted triangles carry `paint_color` (Bambu's MMU segmentation).
    let models: Vec<String> = zip
        .file_names()
        .filter(|n| n.ends_with(".model"))
        .map(str::to_owned)
        .collect();
    for name in models {
        if nudl_zip::bytes(&mut zip, &name, nudl_zip::MAX_PART, &mut budget)
            .is_ok_and(|body| body.windows(b"paint_color=".len()).any(|w| w == b"paint_color="))
        {
            out.painted = true;
            break;
        }
    }
    out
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
