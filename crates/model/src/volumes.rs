//! Bambu's volume types and per-volume settings: what each part of a 3MF
//! object is (`ModelVolumeType`: a printed part, a negative volume, a
//! modifier, a support enforcer or blocker) and the settings a modifier, an
//! object or a layer range carries, from `Metadata/model_settings.config`
//! and `Metadata/layer_config_ranges.xml` (`bbs_3mf.cpp`).
//!
//! Only parts print. A modifier changes the region settings (Bambu's
//! `PrintRegionConfig`, `nudl_profile::REGION_KEYS`) of the printed parts it
//! overlaps, a negative volume is cut out of them, and support volumes join
//! the painted supports. The settings are kept as Bambu writes them
//! (`key`, text value); the slicer applies only the region options.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use quick_xml::events::Event;
use sc_mesh_core::IndexedMesh;

/// Option name and text value, as Bambu writes them.
pub type Settings = Vec<(String, String)>;

/// What a part of an object is (Bambu's `ModelVolumeType`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VolumeKind {
    /// A printed part (`normal_part`).
    #[default]
    Part,
    /// Cut out of the parts (`negative_part`).
    Negative,
    /// Changes the settings where it overlaps the parts (`modifier_part`).
    Modifier,
    /// Supports wherever it is (`support_enforcer`).
    SupportEnforcer,
    /// No supports inside it (`support_blocker`).
    SupportBlocker,
}

impl VolumeKind {
    /// Bambu's `ModelVolume::type_from_string`: an unknown subtype is a part.
    #[must_use]
    pub fn from_subtype(s: &str) -> Self {
        match s {
            "negative_part" => Self::Negative,
            "modifier_part" => Self::Modifier,
            "support_enforcer" => Self::SupportEnforcer,
            "support_blocker" => Self::SupportBlocker,
            _ => Self::Part,
        }
    }
}

/// A part that does not print (modifier, negative or support volume), in
/// the same frame as its object's mesh.
#[derive(Clone, Debug)]
pub struct Volume {
    pub kind: VolumeKind,
    /// Shared where several volumes are the same mesh in the same place
    /// (a `.bread` file's entries may name one mesh).
    pub mesh: Arc<IndexedMesh>,
    /// Its settings (a modifier's overrides; empty for the others).
    pub settings: Arc<Settings>,
    pub name: String,
}

/// Settings for the layers of an object between `min_z` and `max_z`
/// (mm above its bottom; Bambu's `layer_config_ranges`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerRange {
    pub min_z: f64,
    pub max_z: f64,
    pub settings: Settings,
}

/// One part of an object in `model_settings.config`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PartSettings {
    pub kind: VolumeKind,
    pub name: String,
    pub settings: Settings,
}

/// What `model_settings.config` and `layer_config_ranges.xml` say about one
/// object: its own settings, its parts in file order and its layer ranges.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObjectSettings {
    /// The object's name as Bambu Studio lists it.
    pub name: Option<String>,
    pub settings: Settings,
    pub parts: Vec<PartSettings>,
    pub layer_ranges: Vec<LayerRange>,
    /// Its variable layer height profile (`Metadata/layer_heights_profile.txt`):
    /// Bambu's `z, h` pairs from the object's bottom; empty when none.
    pub layer_height_profile: Vec<f64>,
}

/// Metadata keys that are not print options.
const NOT_OPTIONS: &[&str] = &[
    "name",
    "extruder",
    "matrix",
    "source_file",
    "source_object_id",
    "source_volume_id",
    "source_offset_x",
    "source_offset_y",
    "source_offset_z",
    "source_in_inches",
    "source_in_meters",
    "mesh_shared",
    "volume_type",
    "part_type",
];

fn attr(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref() == key)
        .map(|a| unescape(&String::from_utf8_lossy(&a.value)))
}

/// XML text with its entities (`&amp;`...) resolved; as is when malformed.
fn unescape(text: &str) -> String {
    quick_xml::escape::unescape(text).map_or_else(|_| text.to_owned(), std::borrow::Cow::into_owned)
}

/// The settings of the build items of the 3MF at `path`, in build order;
/// `None` when the file has no Bambu settings.
#[must_use]
pub fn read_3mf_settings(path: &Path) -> Option<Vec<ObjectSettings>> {
    let file = std::fs::File::open(path).ok()?;
    let mut zip = zip::ZipArchive::new(file).ok()?;
    let mut budget = nudl_zip::Budget::default();
    let text = nudl_zip::text(&mut zip, "Metadata/model_settings.config", nudl_zip::MAX_TEXT, &mut budget).ok()?;
    let mut by_id = parse_settings(&text);
    let model = nudl_zip::text(&mut zip, "3D/3dmodel.model", nudl_zip::MAX_PART, &mut budget).ok()?;
    let (_, build) = model_objects(&model);
    // Layer ranges are keyed by the 1-based index of the object among the
    // model's objects (`bbs_3mf.cpp`: `m_layer_config_ranges.find(index + 1)`),
    // which Bambu makes in build-item order ([`model_object_order`]).
    let order = model_object_order(&build);
    if let Ok(ranges_text) = nudl_zip::text(&mut zip, "Metadata/layer_config_ranges.xml", nudl_zip::MAX_TEXT, &mut budget) {
        for (index, ranges) in parse_layer_ranges(&ranges_text) {
            if let Some(id) = index.checked_sub(1).and_then(|k| order.get(k)) {
                by_id.entry((*id).clone()).or_default().layer_ranges = ranges;
            }
        }
    }
    // So are the layer height profiles (`m_layer_heights_profiles`).
    if let Ok(text) = nudl_zip::text(&mut zip, PROFILE_FILE, nudl_zip::MAX_TEXT, &mut budget) {
        for (index, profile) in parse_profiles(&text) {
            if let Some(id) = index.checked_sub(1).and_then(|k| order.get(k)) {
                by_id.entry((*id).clone()).or_default().layer_height_profile = profile;
            }
        }
    }
    Some(build.iter().map(|id| by_id.get(id).cloned().unwrap_or_default()).collect())
}

/// The model's objects in Bambu's order: each build item's object the
/// first time an item names it (`_BBS_3MF_Importer::_create_object_instance`
/// adds a `ModelObject` then, another instance after). Files keyed by
/// object (`layer_config_ranges.xml`, `layer_heights_profile.txt`) count in
/// this order from 1, also when the writer counts `model.objects`.
pub(crate) fn model_object_order(build: &[String]) -> Vec<&String> {
    let mut order: Vec<&String> = Vec::new();
    for id in build {
        if !order.contains(&id) {
            order.push(id);
        }
    }
    order
}

/// Bambu's `BBS_LAYER_HEIGHTS_PROFILE_FILE`.
pub(crate) const PROFILE_FILE: &str = "Metadata/layer_heights_profile.txt";

/// Bambu's `_add_layer_height_profile_file_to_archive` line for one object
/// (1-based `object_id` among the model's objects): `object_id=N|z;h;...`
/// with `%f` numbers. `None` for a profile Bambu does not write.
#[must_use]
pub(crate) fn profile_line(object_id: usize, profile: &[f64]) -> Option<String> {
    if profile.len() < 4 || !profile.len().is_multiple_of(2) {
        return None;
    }
    let values: Vec<String> = profile.iter().map(|v| format!("{v:.6}")).collect();
    Some(format!("object_id={object_id}|{}", values.join(";")))
}

/// Bambu's `_extract_layer_heights_profile_config_from_archive`: each line's
/// 1-based object index and its profile; lines it rejects (a bad id, a
/// duplicate, 4 values or fewer, an odd count) are left out.
#[must_use]
pub(crate) fn parse_profiles(text: &str) -> Vec<(usize, Vec<f64>)> {
    let text = text.strip_suffix('\n').unwrap_or(text);
    let mut out: Vec<(usize, Vec<f64>)> = Vec::new();
    for object in text.split('\n') {
        let data: Vec<&str> = object.split('|').collect();
        let [id, values] = data[..] else { continue };
        let id_parts: Vec<&str> = id.split('=').collect();
        let [_, id] = id_parts[..] else { continue };
        let id = atoi(id);
        if id <= 0 {
            continue;
        }
        let id = id.unsigned_abs() as usize;
        if out.iter().any(|(k, _)| *k == id) {
            continue;
        }
        let values: Vec<&str> = values.split(';').collect();
        if values.len() <= 4 || !values.len().is_multiple_of(2) {
            continue;
        }
        out.push((id, values.iter().map(|v| atof(v)).collect()));
    }
    out
}

/// C's `atoi`: leading spaces, a sign and digits; 0 when none.
fn atoi(s: &str) -> i64 {
    let t = s.trim_start();
    let (neg, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let end = digits.bytes().position(|b| !b.is_ascii_digit()).unwrap_or(digits.len());
    let n: i64 = digits[..end].parse().unwrap_or(0);
    if neg { -n } else { n }
}

/// C's `atof` for the numbers Bambu writes: the longest number at the start
/// (after spaces), 0 when none.
fn atof(s: &str) -> f64 {
    let t = s.trim_start();
    let b = t.as_bytes();
    let mut end = 0;
    if matches!(b.first(), Some(b'-' | b'+')) {
        end = 1;
    }
    while end < b.len() && (b[end].is_ascii_digit() || b[end] == b'.') {
        end += 1;
    }
    if end < b.len() && matches!(b[end], b'e' | b'E') {
        let mut e = end + 1;
        if e < b.len() && matches!(b[e], b'-' | b'+') {
            e += 1;
        }
        if e < b.len() && b[e].is_ascii_digit() {
            while e < b.len() && b[e].is_ascii_digit() {
                e += 1;
            }
            end = e;
        }
    }
    // A trailing dot or sign alone parses as far as it is a number.
    let mut cut = end;
    while cut > 0 {
        if let Ok(v) = t[..cut].parse::<f64>() {
            return v;
        }
        cut -= 1;
    }
    0.0
}


/// `object id` -> its settings and parts.
pub(crate) fn parse_settings(text: &str) -> HashMap<String, ObjectSettings> {
    let mut out = HashMap::new();
    let mut reader = quick_xml::Reader::from_str(text);
    let mut object: Option<(String, ObjectSettings)> = None;
    let mut in_part = false;
    // Depth of tags that are neither objects nor parts (a plate, a mesh
    // stat), whose metadata is not the object's.
    let mut other = 0usize;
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
                    b"metadata" => {}
                    _ if object.is_some() => other = other.saturating_sub(1),
                    _ => {}
                }
                continue;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => continue,
        };
        match e.name().as_ref() {
            b"object" => {
                object = Some((attr(&e, b"id").unwrap_or_default(), ObjectSettings::default()));
            }
            b"part" | b"volume" => {
                if let Some((_, o)) = &mut object {
                    o.parts.push(PartSettings {
                        kind: VolumeKind::from_subtype(&attr(&e, b"subtype").unwrap_or_default()),
                        ..PartSettings::default()
                    });
                    in_part = has_children;
                }
            }
            b"metadata" => {
                let (Some(key), Some(value)) = (attr(&e, b"key"), attr(&e, b"value")) else { continue };
                let Some((_, o)) = &mut object else { continue };
                if other > 0 {
                    continue;
                }
                match o.parts.last_mut() {
                    Some(p) if in_part => {
                        if key == "name" {
                            p.name = value;
                        } else if key == "volume_type" || key == "part_type" {
                            // Older files: the type as metadata.
                            p.kind = VolumeKind::from_subtype(&value);
                        } else if !NOT_OPTIONS.contains(&key.as_str()) {
                            p.settings.push((key, value));
                        }
                    }
                    _ => {
                        if key == "name" {
                            o.name = Some(value).filter(|n| !n.trim().is_empty());
                        } else if !NOT_OPTIONS.contains(&key.as_str()) {
                            o.settings.push((key, value));
                        }
                    }
                }
            }
            _ => {
                if has_children && object.is_some() {
                    other += 1;
                }
            }
        }
    }
    out
}

/// The model's object resources in file order, and the build items' object
/// ids in build order.
fn model_objects(model: &str) -> (Vec<String>, Vec<String>) {
    let mut reader = quick_xml::Reader::from_str(model);
    let (mut resources, mut build) = (Vec::new(), Vec::new());
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => match e.local_name().as_ref() {
                b"object" => resources.extend(attr(&e, b"id")),
                b"item" => build.extend(attr(&e, b"objectid")),
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    (resources, build)
}

/// `layer_config_ranges.xml`: (1-based object index, its ranges).
fn parse_layer_ranges(text: &str) -> Vec<(usize, Vec<LayerRange>)> {
    let mut out: Vec<(usize, Vec<LayerRange>)> = Vec::new();
    let mut reader = quick_xml::Reader::from_str(text);
    let mut option: Option<String> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => match e.name().as_ref() {
                b"object" => {
                    let id = attr(&e, b"id").and_then(|v| v.parse().ok()).unwrap_or(0);
                    out.push((id, Vec::new()));
                }
                b"range" => {
                    let z = |k: &[u8]| attr(&e, k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                    if let Some((_, ranges)) = out.last_mut() {
                        ranges.push(LayerRange {
                            min_z: z(b"min_z"),
                            max_z: z(b"max_z"),
                            settings: Settings::new(),
                        });
                    }
                }
                b"option" => option = attr(&e, b"opt_key"),
                _ => {}
            },
            Ok(Event::Text(t)) => {
                if let (Some(key), Some((_, ranges))) = (option.take(), out.last_mut())
                    && let Some(r) = ranges.last_mut()
                {
                    let value = unescape(String::from_utf8_lossy(&t).trim());
                    r.settings.push((key, value));
                }
            }
            Ok(Event::End(e)) => {
                if e.name().as_ref() == b"option" {
                    option = None;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out.retain(|(id, r)| *id > 0 && !r.is_empty());
    out
}

/// Where a [`BedVolume`] is.
#[derive(Clone, Debug)]
pub enum BedShape {
    /// A closed mesh in bed space.
    Mesh(IndexedMesh),
    /// Everything of the plate's parts inside `hull` (bed space, mm,
    /// counter-clockwise) on layers whose slicing plane is in
    /// `min_z..max_z`: an object's own settings or one of its layer ranges.
    Prism { hull: Vec<[f64; 2]>, min_z: f64, max_z: f64 },
}

/// A non-printing volume or a settings region of the plate, for the
/// slicer.
#[derive(Clone, Debug)]
pub struct BedVolume {
    /// [`VolumeKind::Modifier`] for an object's settings and layer ranges.
    pub kind: VolumeKind,
    pub shape: BedShape,
    pub settings: Arc<Settings>,
    pub name: String,
}

/// Whether `settings` change any region option (an object's settings that
/// only name it or pick its filament change nothing here).
#[must_use]
pub fn has_region_settings(settings: &[(String, String)]) -> bool {
    settings.iter().any(|(k, _)| nudl_profile::is_region_key(k))
}

/// An object's own settings and its layer ranges as settings regions, for
/// an object whose footprint is `hull` and that spans `min_z..max_z` on the
/// bed. Its region settings cover the whole object; each layer range covers
/// its heights above the object's bottom.
#[must_use]
pub fn settings_regions(
    hull: &[[f64; 2]],
    min_z: f64,
    max_z: f64,
    settings: &[(String, String)],
    ranges: &[LayerRange],
) -> Vec<BedVolume> {
    let mut out = Vec::new();
    if has_region_settings(settings) {
        out.push(BedVolume {
            kind: VolumeKind::Modifier,
            shape: BedShape::Prism {
                hull: hull.to_vec(),
                min_z: f64::NEG_INFINITY,
                max_z: f64::INFINITY,
            },
            settings: Arc::new(settings.to_vec()),
            name: "object settings".to_owned(),
        });
    }
    for r in ranges.iter().filter(|r| has_region_settings(&r.settings)) {
        out.push(BedVolume {
            kind: VolumeKind::Modifier,
            shape: BedShape::Prism {
                hull: hull.to_vec(),
                min_z: min_z + r.min_z,
                max_z: (min_z + r.max_z).min(max_z + 1.0),
            },
            settings: Arc::new(r.settings.clone()),
            name: format!("layers {:.2}-{:.2} mm", r.min_z, r.max_z),
        });
    }
    out
}

/// The settings of `objects` (with each object's name) that Bambu applies
/// per object and nudl only per plate (`nudl_profile::OBJECT_KEYS_PLATE_ONLY`:
/// the writer's wipe, seam gap and support speeds). Each object's other
/// object options apply to it (#60) and its region options to its regions;
/// what is neither, and a layer range's options but its region ones and
/// `layer_height`, Bambu ignores too. Each is `(object name, keys)`.
#[must_use]
pub fn object_only_settings<'a>(objects: impl IntoIterator<Item = (&'a str, &'a [(String, String)], &'a [LayerRange])>) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for (name, settings, _ranges) in objects {
        let mut keys: Vec<String> = settings
            .iter()
            .map(|(k, _)| k.clone())
            .filter(|k| nudl_profile::OBJECT_KEYS_PLATE_ONLY.iter().any(|(p, _)| p == k))
            .collect();
        keys.sort();
        keys.dedup();
        if !keys.is_empty() {
            out.push((name.to_owned(), keys));
        }
    }
    out
}

/// An object's layer ranges that set a layer height of their own:
/// `(min_z, max_z, height)`, mm above the object's bottom (a range's other
/// options are region settings, [`settings_regions`]).
#[must_use]
pub fn range_heights(ranges: &[LayerRange]) -> Vec<(f64, f64, f64)> {
    ranges
        .iter()
        .filter_map(|r| {
            // Any number: a height that cannot print is refused by the
            // slicer's checks (`nudl_profile::validate_object_layers`).
            let h = r.settings.iter().rev().find(|(k, _)| k == "layer_height")?.1.trim().parse::<f64>().ok()?;
            (r.max_z > r.min_z).then_some((r.min_z, r.max_z, h))
        })
        .collect()
}

/// Whether an object's own settings, layer ranges or layer height profile
/// make it slice apart from the plate's other objects: an object option it
/// applies (`nudl_profile::object_overrides`), a layer range of its own
/// height or a variable layer height profile.
#[must_use]
pub fn has_object_settings(settings: &[(String, String)], ranges: &[LayerRange], profile: &[f64]) -> bool {
    !nudl_profile::object_overrides(settings).is_empty() || !range_heights(ranges).is_empty() || !profile.is_empty()
}

/// The kind of each of an object's `parts` leaves: from the file's part
/// list when it lists as many parts, else all printed.
#[must_use]
pub fn part_kinds(settings: Option<&ObjectSettings>, parts: usize) -> Vec<VolumeKind> {
    match settings {
        Some(s) if s.parts.len() == parts => s.parts.iter().map(|p| p.kind).collect(),
        _ => vec![VolumeKind::Part; parts],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_parts_types_and_settings() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <object id="8">
    <metadata key="name" value="shark"/>
    <metadata key="extruder" value="1"/>
    <metadata key="sparse_infill_density" value="30%"/>
    <metadata face_count="109936"/>
    <part id="6" subtype="normal_part">
      <metadata key="name" value="body"/>
      <metadata key="matrix" value="1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1"/>
      <mesh_stat face_count="109936" edges_fixed="0"/>
    </part>
    <part id="7" subtype="modifier_part">
      <metadata key="name" value="Generic-Cube"/>
      <metadata key="outer_wall_speed" value="60,nil"/>
      <metadata key="wall_loops" value="4"/>
      <mesh_stat face_count="12"/>
    </part>
    <part id="9" subtype="support_blocker"/>
  </object>
  <plate>
    <metadata key="plater_id" value="1"/>
  </plate>
</config>"#;
        let by_id = parse_settings(xml);
        let o = &by_id["8"];
        assert_eq!(o.settings, vec![("sparse_infill_density".to_owned(), "30%".to_owned())]);
        let kinds: Vec<VolumeKind> = o.parts.iter().map(|p| p.kind).collect();
        assert_eq!(kinds, vec![VolumeKind::Part, VolumeKind::Modifier, VolumeKind::SupportBlocker]);
        assert_eq!(o.parts[1].name, "Generic-Cube");
        assert_eq!(
            o.parts[1].settings,
            vec![("outer_wall_speed".to_owned(), "60,nil".to_owned()), ("wall_loops".to_owned(), "4".to_owned())]
        );
        assert!(o.parts[0].settings.is_empty());
    }

    #[test]
    fn object_settings_that_slice_apart() {
        let s = |pairs: &[(&str, &str)]| -> Settings { pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect() };
        let range = |lo: f64, hi: f64, pairs: &[(&str, &str)]| LayerRange { min_z: lo, max_z: hi, settings: s(pairs) };
        // Region options alone keep an object with the plate.
        assert!(!has_object_settings(&s(&[("sparse_infill_density", "30%")]), &[], &[]));
        assert!(has_object_settings(&s(&[("enable_support", "1")]), &[], &[]));
        let ranges = [range(2.0, 5.0, &[("sparse_infill_density", "40%")]), range(5.0, 8.0, &[("layer_height", "0.08")])];
        assert_eq!(range_heights(&ranges), vec![(5.0, 8.0, 0.08)]);
        assert!(has_object_settings(&[], &ranges, &[]));
        // What only the plate's settings print with is told.
        let told = object_only_settings([("a", &s(&[("support_speed", "40"), ("layer_height", "0.1")])[..], &[][..])]);
        assert_eq!(told, vec![("a".to_owned(), vec!["support_speed".to_owned()])]);
    }

    #[test]
    fn reads_layer_height_profiles_as_bambu() {
        // Bambu's reader: a line per object, `|` then `;`-separated
        // numbers; a bad id, a duplicate, 4 values or fewer, an odd count
        // are left out.
        let text = concat!(
            "object_id=2|0.000000;0.200000;0.2;0.2;48.000000;0.207444\n",
            "object_id=0|0;0.2;0.2;0.2;1;0.2\n",
            "object_id=2|0;0.2;0.2;0.2;1;0.2\n",
            "object_id=3|0;0.2;1;0.2\n",
            "object_id=4|0;0.2;0.2;0.2;1\n",
        );
        assert_eq!(parse_profiles(text), vec![(2, vec![0.0, 0.2, 0.2, 0.2, 48.0, 0.207_444])]);
        assert_eq!(profile_line(1, &[0.0, 0.2, 48.0, 0.207_444_4]).as_deref(), Some("object_id=1|0.000000;0.200000;48.000000;0.207444"));
        assert_eq!(profile_line(1, &[0.0, 0.2]), None);
    }

    #[test]
    fn reads_layer_ranges() {
        let xml = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<objects>\n <object id=\"2\">\n  <range min_z=\"2\" max_z=\"5.5\">\n   <option opt_key=\"sparse_infill_density\">40%</option>\n   <option opt_key=\"layer_height\">0.2</option>\n  </range>\n </object>\n</objects>";
        let r = parse_layer_ranges(xml);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].0, 2);
        assert_eq!(r[0].1[0].min_z, 2.0);
        assert_eq!(r[0].1[0].max_z, 5.5);
        assert_eq!(r[0].1[0].settings[0], ("sparse_infill_density".to_owned(), "40%".to_owned()));
        assert_eq!(r[0].1[0].settings.len(), 2);
    }
}
