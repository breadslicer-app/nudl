//! Saving the plate as a 3MF project: each object's mesh as loaded, placed
//! by its build item's transform, with its painted supports as Bambu's
//! per-triangle `paint_supports` strings. Bambu Studio opens it with the
//! painting (it reads `paint_supports` from any 3MF and bakes a single
//! instance's transform into the mesh), and so does nudl.
//!
//! An object with Bambu's volumes (modifiers, negative and support
//! volumes) is written as Bambu does: one object of components, its printed
//! mesh first, then each volume, with `Metadata/model_settings.config`
//! giving each part's `subtype` and settings, and the object's own
//! settings; its layer ranges go to `Metadata/layer_config_ranges.xml`.
//! nudl reads them back the same ([`crate::volumes`]).
//!
//! Several plates go as Bambu writes them: `<plate>` blocks in
//! `model_settings.config` and the objects on Bambu's plate grid
//! ([`crate::plates`]).
//!
//! Only geometry, painting and the model's own settings are written by
//! nudl itself (nudl never reads printer, filament or process settings back
//! from a project), and an object's filament slots are not kept. A caller
//! may add the model's metadata and package files ([`ProjectMeta`]): the app
//! writes Bambu Studio's `Application` and `project_settings.config` when
//! the file is to open in Bambu Studio as its own project, with its plates.

use std::fmt;
use std::fmt::Write as _;
use std::io::{Cursor, Write};
use std::sync::Arc;

use quick_xml::escape::escape;
use quick_xml::events::Event;

use sc_mesh_core::MeshMetadata;
use sc_mesh_core::transform::{AffineTransform3D, Transform3D};
use sc_scene::{LeafPayload, Scene, SceneMetadata};

use crate::Object;
use crate::plates::SavePlates;
use crate::volumes::VolumeKind;

/// Why the project could not be written.
#[derive(Debug)]
pub struct SaveError(String);

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SaveError {}

/// What a project says beside its objects: the model's `<metadata>`
/// (`(name, value)`, e.g. `Application`; a prefixed name's namespace in
/// `namespaces`) and package files of its own (`(path, bytes)`).
#[derive(Clone, Copy, Debug, Default)]
pub struct ProjectMeta<'a> {
    pub metadata: &'a [(&'a str, &'a str)],
    /// `(prefix, uri)` of the prefixed metadata names.
    pub namespaces: &'a [(&'a str, &'a str)],
    pub files: &'a [(&'a str, &'a [u8])],
}

impl ProjectMeta<'_> {
    fn is_empty(&self) -> bool {
        self.metadata.is_empty() && self.files.is_empty()
    }
}

/// The plate as a 3MF scene: one build item per object.
///
/// # Errors
///
/// When an object cannot become a scene node (never for a loaded object).
pub fn project_scene(objects: &[Object]) -> Result<Scene, SaveError> {
    let err = |e: &dyn fmt::Display| SaveError(e.to_string());
    let mut scene = Scene::new();
    for o in objects {
        let mut mesh = (*o.mesh).clone();
        let mut meta = mesh.meta().clone().unwrap_or_default();
        meta.name = Some(o.name.clone());
        meta.declared_facet_normals = None;
        meta.support_paint = o.support_paint.strings();
        meta.fuzzy_paint = o.fuzzy_paint.strings();
        mesh.set_meta(Some(MeshMetadata { ..meta }));
        let a = o.world_affine();
        let linear = [0, 1, 2].map(|r| [a[r][0], a[r][1], a[r][2]]);
        let translation = [a[0][3], a[1][3], a[2][3]];
        let transform = Transform3D::Affine(AffineTransform3D::from_linear_and_translation(linear, translation));
        let name = |n: &str| {
            Some(SceneMetadata {
                name: Some(n.to_owned()),
                comment: None,
            })
        };
        if o.volumes.is_empty() {
            let leaf = scene
                .add_leaf(name(&o.name), transform, LeafPayload::Mesh(Arc::new(mesh)))
                .map_err(|e| err(&e))?;
            scene.add_root(leaf).map_err(|e| err(&e))?;
            continue;
        }
        // The parts share the object's transform: they are in its frame.
        let group = scene.add_group(name(&o.name), transform);
        let leaf = scene
            .add_leaf(name(&o.name), Transform3D::Identity, LeafPayload::Mesh(Arc::new(mesh)))
            .map_err(|e| err(&e))?;
        scene.add_child(group, leaf).map_err(|e| err(&e))?;
        for v in o.volumes.iter() {
            let mut mesh = v.mesh.as_ref().clone();
            mesh.set_meta(Some(MeshMetadata {
                name: Some(v.name.clone()),
                ..MeshMetadata::default()
            }));
            let leaf = scene
                .add_leaf(name(&v.name), Transform3D::Identity, LeafPayload::Mesh(Arc::new(mesh)))
                .map_err(|e| err(&e))?;
            scene.add_child(group, leaf).map_err(|e| err(&e))?;
        }
        scene.add_root(group).map_err(|e| err(&e))?;
    }
    Ok(scene)
}

/// Bambu's `subtype` of a part.
fn subtype(kind: VolumeKind) -> &'static str {
    match kind {
        VolumeKind::Part => "normal_part",
        VolumeKind::Negative => "negative_part",
        VolumeKind::Modifier => "modifier_part",
        VolumeKind::SupportEnforcer => "support_enforcer",
        VolumeKind::SupportBlocker => "support_blocker",
    }
}

/// Whether the plate has anything for `model_settings.config`.
fn has_model_settings(objects: &[Object]) -> bool {
    objects
        .iter()
        .any(|o| !o.volumes.is_empty() || !o.settings.is_empty() || !o.layer_ranges.is_empty() || !o.layer_height_profile.is_empty())
}

/// The model's object resources in file order, each with its components'
/// object ids (empty for a mesh object), and the build items' object ids.
fn written_objects(model: &str) -> (Vec<(String, Vec<String>)>, Vec<String>) {
    let attr = |e: &quick_xml::events::BytesStart<'_>, key: &[u8]| {
        e.attributes()
            .flatten()
            .find(|a| a.key.as_ref() == key)
            .map(|a| String::from_utf8_lossy(&a.value).into_owned())
    };
    let mut reader = quick_xml::Reader::from_str(model);
    let (mut objects, mut build): (Vec<(String, Vec<String>)>, Vec<String>) = (Vec::new(), Vec::new());
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => match e.local_name().as_ref() {
                b"object" => objects.extend(attr(&e, b"id").map(|id| (id, Vec::new()))),
                b"component" => {
                    if let (Some(o), Some(id)) = (objects.last_mut(), attr(&e, b"objectid")) {
                        o.1.push(id);
                    }
                }
                b"item" => build.extend(attr(&e, b"objectid")),
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    (objects, build)
}

/// `model_settings.config`, `layer_config_ranges.xml` (empty when no
/// object has layer ranges) and `layer_heights_profile.txt` (empty when no
/// object has a profile) for `objects`, written as the 3MF `model` (their
/// build items in order), with the plates listed when given.
fn model_settings(objects: &[Object], model: &str, plates: Option<&SavePlates<'_>>) -> (String, String, String) {
    let (resources, build) = written_objects(model);
    let meta = |out: &mut String, indent: &str, key: &str, value: &str| {
        let _ = writeln!(out, r#"{indent}<metadata key="{}" value="{}"/>"#, escape(key), escape(value));
    };
    let mut config = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n");
    let mut ranges = String::new();
    let mut profiles = String::new();
    // Bambu numbers the model's objects by build item, not by resource.
    let order = crate::volumes::model_object_order(&build);
    let mut keyed: Vec<&String> = Vec::new();
    for (o, id) in objects.iter().zip(&build) {
        let Some(index) = resources.iter().position(|(r, _)| r == id) else { continue };
        let Some(number) = order.iter().position(|r| *r == id).map(|k| k + 1) else { continue };
        // One entry per model object (a second would be a duplicate there).
        let first = !keyed.contains(&id);
        keyed.push(id);
        let components = &resources[index].1;
        let _ = writeln!(config, r#"  <object id="{}">"#, escape(id.as_str()));
        meta(&mut config, "    ", "name", &o.name);
        for (k, v) in o.settings.iter() {
            meta(&mut config, "    ", k, v);
        }
        // The printed mesh, then the volumes, as `project_scene` wrote them.
        let parts = std::iter::once((VolumeKind::Part, o.name.as_str(), &[][..]))
            .chain(o.volumes.iter().map(|v| (v.kind, v.name.as_str(), v.settings.as_slice())));
        for (k, (kind, name, settings)) in parts.enumerate() {
            let part_id = components.get(k).unwrap_or(id);
            let _ = writeln!(config, r#"    <part id="{}" subtype="{}">"#, escape(part_id.as_str()), subtype(kind));
            meta(&mut config, "      ", "name", name);
            for (k, v) in settings {
                meta(&mut config, "      ", k, v);
            }
            config.push_str("    </part>\n");
        }
        config.push_str("  </object>\n");
        if first && !o.layer_ranges.is_empty() {
            // Keyed by the object's 1-based number among the model's objects.
            let _ = writeln!(ranges, r#"  <object id="{number}">"#);
            for r in o.layer_ranges.iter() {
                let _ = writeln!(ranges, r#"    <range min_z="{}" max_z="{}">"#, r.min_z, r.max_z);
                for (k, v) in &r.settings {
                    let _ = writeln!(ranges, r#"      <option opt_key="{}">{}</option>"#, escape(k.as_str()), escape(v.as_str()));
                }
                ranges.push_str("    </range>\n");
            }
            ranges.push_str("  </object>\n");
        }
        // Bambu's `_add_layer_height_profile_file_to_archive`, keyed the same.
        if let Some(line) = crate::volumes::profile_line(number, &o.layer_height_profile).filter(|_| first) {
            profiles.push_str(&line);
            profiles.push('\n');
        }
    }
    if let Some(p) = plates {
        config.push_str(&crate::plates::plates_config(p.plates, &build, p.plate_of));
    }
    config.push_str("</config>\n");
    if !ranges.is_empty() {
        ranges = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<objects>\n{ranges}</objects>\n");
    }
    (config, ranges, profiles)
}

/// The 3MF package in `package` with the model's settings files and
/// `meta` added (the model's metadata in its XML, so the package is
/// written again around it).
fn add_model_settings(
    objects: &[Object],
    package: Vec<u8>,
    plates: Option<&SavePlates<'_>>,
    parked: &[(usize, [f64; 2])],
    meta: &ProjectMeta<'_>,
) -> Result<Vec<u8>, SaveError> {
    use std::io::Read as _;
    const MODEL: &str = "3D/3dmodel.model";
    let err = |e: &dyn fmt::Display| SaveError(e.to_string());
    let mut source = zip::ZipArchive::new(Cursor::new(package)).map_err(|e| err(&e))?;
    let mut model = String::new();
    source.by_name(MODEL).map_err(|e| err(&e))?.read_to_string(&mut model).map_err(|e| err(&e))?;
    let (config, ranges, profiles) = if has_model_settings(objects) || plates.is_some() { model_settings(objects, &model, plates) } else { Default::default() };
    let bed = plates.map(|p| crate::plates::bed_file(&p.layout, parked)).unwrap_or_default();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let names: Vec<String> = source.file_names().map(str::to_owned).collect();
    for name in names {
        if name == MODEL {
            zip.start_file(MODEL, options).map_err(|e| err(&e))?;
            zip.write_all(with_metadata(&model, meta).as_bytes()).map_err(|e| err(&e))?;
        } else {
            zip.raw_copy_file(source.by_name(&name).map_err(|e| err(&e))?).map_err(|e| err(&e))?;
        }
    }
    let files = [
        ("Metadata/model_settings.config", config.as_bytes()),
        ("Metadata/layer_config_ranges.xml", ranges.as_bytes()),
        (crate::volumes::PROFILE_FILE, profiles.as_bytes()),
        (crate::plates::BED_FILE, bed.as_bytes()),
    ];
    for (name, bytes) in files.iter().copied().chain(meta.files.iter().copied()) {
        if bytes.is_empty() {
            continue;
        }
        zip.start_file(name, options).map_err(|e| err(&e))?;
        zip.write_all(bytes).map_err(|e| err(&e))?;
    }
    Ok(zip.finish().map_err(|e| err(&e))?.into_inner())
}

/// Writes the plate as a 3MF project to `out`.
///
/// # Errors
///
/// When the package cannot be built or written.
pub fn write_project(objects: &[Object], out: &mut impl Write) -> Result<(), SaveError> {
    write_project_plates(objects, None, out)
}

/// [`write_project`] with the project's plates: their names and settings in
/// `model_settings.config`, the objects laid out on Bambu's plate grid, so
/// Bambu Studio and nudl ([`crate::plates::load_project`]) open each on its
/// plate. One unnamed plate writes what [`write_project`] does.
///
/// # Errors
///
/// When the package cannot be built or written.
pub fn write_project_plates(objects: &[Object], plates: Option<&SavePlates<'_>>, out: &mut impl Write) -> Result<(), SaveError> {
    write_project_meta(objects, plates, &ProjectMeta::default(), out)
}

/// [`write_project_plates`] with the model's metadata and package files of
/// the caller's (`meta`).
///
/// # Errors
///
/// When the package cannot be built or written.
pub fn write_project_meta(objects: &[Object], plates: Option<&SavePlates<'_>>, meta: &ProjectMeta<'_>, out: &mut impl Write) -> Result<(), SaveError> {
    // Each plate's G-code by layer (Bambu's `custom_gcode_per_layer.xml`),
    // whether or not the plates are listed.
    let codes = plates.map_or_else(String::new, |p| {
        let infos: Vec<&crate::custom_gcode::Info> = p.plates.iter().map(|i| &i.custom_gcodes).collect();
        crate::custom_gcode::write(&infos, p.machine_gcodes.0, p.machine_gcodes.1)
    });
    let mut files: Vec<(&str, &[u8])> = meta.files.to_vec();
    if !codes.is_empty() {
        files.push((crate::custom_gcode::FILE, codes.as_bytes()));
    }
    let meta = &ProjectMeta { metadata: meta.metadata, namespaces: meta.namespaces, files: &files };
    let plates = plates.filter(|p| p.listed());
    // Objects off the plates: where they stand in nudl, for the file.
    let mut parked = Vec::new();
    let moved: Option<Vec<Object>> = plates.map(|p| {
        objects
            .iter()
            .enumerate()
            .map(|(i, o)| {
                let mut o = o.clone();
                let plate = p.plate_of.get(i).copied().flatten();
                let centre = if plate.is_none() {
                    parked.push((i, o.placement.position));
                    let (lo, hi) = o.world_bounds();
                    [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]
                } else {
                    [0.0; 2]
                };
                let d = p.file_shift(plate, centre);
                o.placement.position[0] += d[0];
                o.placement.position[1] += d[1];
                o
            })
            .collect()
    });
    let objects = moved.as_deref().unwrap_or(objects);
    let scene = project_scene(objects)?;
    let mut package = Vec::new();
    sc_mesh_formats::threemf::write_threemf(&scene, &mut package).map_err(|e| SaveError(e.to_string()))?;
    if has_model_settings(objects) || plates.is_some() || !meta.is_empty() {
        package = add_model_settings(objects, package, plates, &parked, meta)?;
    }
    out.write_all(&package).map_err(|e| SaveError(e.to_string()))
}

/// `model` (the 3D model's XML) with `meta`'s metadata first in `<model>`
/// and their namespaces declared on it.
fn with_metadata(model: &str, meta: &ProjectMeta<'_>) -> String {
    if meta.metadata.is_empty() {
        return model.to_owned();
    }
    let Some(start) = model.find("<model") else { return model.to_owned() };
    let Some(end) = model[start..].find('>').map(|e| start + e) else { return model.to_owned() };
    let mut out = String::with_capacity(model.len() + 512);
    out.push_str(&model[..end]);
    for (prefix, uri) in meta.namespaces {
        if !model[start..end].contains(&format!("xmlns:{prefix}=")) {
            let _ = write!(out, r#" xmlns:{prefix}="{}""#, escape(*uri));
        }
    }
    out.push('>');
    for (name, value) in meta.metadata {
        let _ = write!(out, r#"<metadata name="{}">{}</metadata>"#, escape(*name), escape(*value));
    }
    out.push_str(&model[end + 1..]);
    out
}

/// Writes the plate as a 3MF project at `path` (through a temporary file,
/// so a failed save never leaves half a project).
///
/// # Errors
///
/// When the package cannot be built or the file written.
pub fn save_project(objects: &[Object], path: &std::path::Path) -> Result<(), SaveError> {
    save_project_plates(objects, None, path)
}

/// [`save_project`] with the project's plates ([`write_project_plates`]).
///
/// # Errors
///
/// When the package cannot be built or the file written.
pub fn save_project_plates(objects: &[Object], plates: Option<&SavePlates<'_>>, path: &std::path::Path) -> Result<(), SaveError> {
    save_project_meta(objects, plates, &ProjectMeta::default(), path)
}

/// [`save_project_plates`] with [`ProjectMeta`].
///
/// # Errors
///
/// When the package cannot be built or the file written.
pub fn save_project_meta(objects: &[Object], plates: Option<&SavePlates<'_>>, meta: &ProjectMeta<'_>, path: &std::path::Path) -> Result<(), SaveError> {
    let mut buf = Vec::new();
    write_project_meta(objects, plates, meta, &mut buf)?;
    let tmp = path.with_extension("3mf.part");
    std::fs::write(&tmp, &buf).map_err(|e| SaveError(format!("{}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, path).map_err(|e| SaveError(format!("{}: {e}", path.display())))
}
