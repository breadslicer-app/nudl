//! nudl's own data in a `.bread` file (spec v3): the documents of its
//! `PROG` and `VOLM` entries, and its `SURF` paint.
//!
//! The documents are JSON, version [`DOC_VERSION`]:
//!
//! - **About the whole file** (`PROG`, subject `FFFFFFFF`): the plates
//!   (`plates`: name, lock, settings, and `custom_gcode`, their G-code by
//!   layer), written when the objects' places are, and always when a plate
//!   has marks. The marks' heights hold only while the places do: a reader
//!   that drops the places drops them too.
//! - **About one object** (`PROG`, subject the node that stands for that
//!   copy alone, the leaf mostly): `filaments` (face runs, `(first face,
//!   slot)`), `settings` and `layer_ranges` (Bambu's keys and texts), and
//!   `place`: the leaf's world transform as saved (`leaf`) and where nudl
//!   had the leaf's mesh on its bed (`bed`), both row-major 3 x 4. A place
//!   applies only while the scene still puts the leaf at `leaf`: another
//!   program that moved it wins. `mesh` is the fingerprint (SPEC §10.1,
//!   hex) of the leaf's mesh when something here hangs on its faces or its
//!   shape (face runs, a place): when the mesh changed under nudl's data
//!   (Caliper repaired it), that part is dropped and told.
//! - **A volume** (`VOLM`): `settings` (a modifier's) and `model`, the
//!   fingerprint of the model's mesh it was placed on.
//!
//! nudl's paint is one `SURF` entry of kind 3 per leaf, document version 2:
//! Bambu's `paint_supports` trees, enforcer 1 and blocker 2, which are
//! kind 3's values.

use bread_format::{
    Mesh, PAINT_SUPPORTS_BOTH_WAYS, PAINT_SUPPORTS_MUST_NOT_TOUCH, PAINT_SUPPORTS_MUST_TOUCH, PaintDocument, PaintNode,
    PaintTrees, PaintedTriangle, SurfaceEntry, decode_paint,
};
use nudl_paint::PaintData;
use serde::{Deserialize, Serialize};

use crate::bread_scene::Affine;
use crate::custom_gcode::{Info, Item, Kind, Mode};
use crate::volumes::{LayerRange, Settings};

/// nudl's program name in `.bread` files (`PROG`, `SURF`, `VOLM`).
pub const PROGRAM: &str = "nudl";

/// The version of nudl's `PROG` and `VOLM` documents.
pub const DOC_VERSION: u32 = 1;

/// Surface paint values from this one up paint the triangle (0 is bare, 255
/// fully painted): half way, so a soft brush's stroke counts where it is
/// more painted than not. For kinds 1 and 2.
pub const PAINT_THRESHOLD: u8 = 128;

/// nudl's document about the whole file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FileDoc {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plates: Vec<PlateDoc>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlateDoc {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Settings,
    /// The plate's G-code by layer (issue #48); absent in files from
    /// before it and for a plate without marks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_gcode: Option<CustomGcodeDoc>,
}

/// A plate's G-code by layer: Bambu's `CustomGCode::Info`
/// (`custom_gcode_per_layer.xml`), its names spelled out.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CustomGcodeDoc {
    /// `SingleExtruder`, `MultiAsSingle` or `MultiExtruder`.
    pub mode: String,
    /// In the plate's order (by `print_z`, as the slider keeps them).
    pub marks: Vec<MarkDoc>,
}

/// One mark: Bambu's `CustomGCode::Item`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MarkDoc {
    /// The top of the layer it is on, mm.
    pub print_z: f64,
    /// `color_change`, `pause`, `custom`, `template`, `tool_change` (or
    /// `unknown`).
    #[serde(rename = "type")]
    pub kind: String,
    /// 1-based filament (a filament change's).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub extruder: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    /// A custom mark's G-code, a pause's message.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub extra: String,
    /// nudl's own: the filament an AMS filament change turned into a pause
    /// changed to (`Item::target`); absent for every other mark.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub target: u32,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(v: &u32) -> bool {
    *v == 0
}

impl From<&Info> for CustomGcodeDoc {
    fn from(info: &Info) -> Self {
        Self {
            mode: info.mode.name().to_owned(),
            // A height that is no number would be written `null`, and the
            // whole document would not read back.
            marks: info
                .items
                .iter()
                .filter(|i| i.print_z.is_finite())
                .map(|i| MarkDoc {
                    print_z: i.print_z,
                    kind: match i.kind {
                        Kind::ColorChange => "color_change",
                        Kind::PausePrint => "pause",
                        Kind::ToolChange => "tool_change",
                        Kind::Template => "template",
                        Kind::Custom => "custom",
                        Kind::Unknown => "unknown",
                    }
                    .to_owned(),
                    extruder: u32::try_from(i.extruder).unwrap_or(0),
                    color: i.color.clone(),
                    extra: i.extra.clone(),
                    target: u32::try_from(i.target).unwrap_or(0),
                })
                .collect(),
        }
    }
}

impl From<&CustomGcodeDoc> for Info {
    fn from(doc: &CustomGcodeDoc) -> Self {
        Self {
            mode: match doc.mode.as_str() {
                "SingleExtruder" => Mode::SingleExtruder,
                "MultiAsSingle" => Mode::MultiAsSingle,
                "MultiExtruder" => Mode::MultiExtruder,
                _ => Mode::Undef,
            },
            items: doc
                .marks
                .iter()
                .map(|m| Item {
                    print_z: m.print_z,
                    kind: match m.kind.as_str() {
                        "color_change" => Kind::ColorChange,
                        "pause" => Kind::PausePrint,
                        "tool_change" => Kind::ToolChange,
                        "template" => Kind::Template,
                        "custom" => Kind::Custom,
                        _ => Kind::Unknown,
                    },
                    extruder: usize::try_from(m.extruder).unwrap_or(0),
                    color: m.color.clone(),
                    extra: m.extra.clone(),
                    target: usize::try_from(m.target).unwrap_or(0),
                })
                .collect(),
        }
    }
}

impl CustomGcodeDoc {
    /// A plate's marks as a document; `None` when it has none.
    #[must_use]
    pub fn of(info: &Info) -> Option<Self> {
        (!info.is_empty()).then(|| Self::from(info))
    }
}

/// nudl's document about one object.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ObjectDoc {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filaments: Option<Vec<(usize, usize)>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Settings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layer_ranges: Vec<RangeDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<PlaceDoc>,
}

impl ObjectDoc {
    /// Nothing worth an entry.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.filaments.is_none() && self.settings.is_empty() && self.layer_ranges.is_empty() && self.place.is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RangeDoc {
    pub min_z: f64,
    pub max_z: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Settings,
}

impl From<&LayerRange> for RangeDoc {
    fn from(r: &LayerRange) -> Self {
        Self { min_z: r.min_z, max_z: r.max_z, settings: r.settings.clone() }
    }
}

impl From<&RangeDoc> for LayerRange {
    fn from(r: &RangeDoc) -> Self {
        Self { min_z: r.min_z, max_z: r.max_z, settings: r.settings.clone() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaceDoc {
    /// The leaf's world transform as saved.
    pub leaf: Affine,
    /// The leaf's mesh to nudl's bed.
    pub bed: Affine,
}

/// nudl's document of a volume entry.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VolumeDoc {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Settings,
}

/// A document as nudl writes it.
pub fn to_bytes<T: Serialize>(doc: &T) -> Vec<u8> {
    serde_json::to_vec(doc).unwrap_or_default()
}

/// One of nudl's documents, `None` when it is of a newer version or does
/// not read (treated as absent, SPEC §13.2).
pub fn from_bytes<T: for<'de> Deserialize<'de>>(version: u32, bytes: &[u8]) -> Option<T> {
    if version != DOC_VERSION {
        return None;
    }
    serde_json::from_slice(bytes).ok()
}

/// A fingerprint as the documents write it: lowercase hex.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// How each face of `faces` lists the corners of the same triangle of
/// `leaf` (same vertex indices): `order[i][j]` is the leaf corner that is
/// the face's corner `j`. `None` when the faces are not the leaf's
/// triangles, each in some order (a repair that rebuilt the mesh).
#[must_use]
pub fn corner_orders(leaf: &Mesh, vertices: usize, faces: &[[u32; 3]]) -> Option<Vec<[usize; 3]>> {
    if leaf.vertices.len() != vertices || leaf.triangles.len() != faces.len() {
        return None;
    }
    faces
        .iter()
        .zip(&leaf.triangles)
        .map(|(f, t)| {
            let order = f.map(|v| t.iter().position(|&w| w == v).unwrap_or(3));
            let distinct = order[0] != order[1] && order[1] != order[2] && order[0] != order[2];
            (order.iter().all(|&o| o < 3) && distinct).then_some(order)
        })
        .collect()
}

/// The inverse of a corner order.
#[must_use]
pub fn inverse_order(o: [usize; 3]) -> [usize; 3] {
    let mut inv = [0; 3];
    for (j, &k) in o.iter().enumerate() {
        inv[k % 3] = j;
    }
    inv
}

/// The support paint nudl takes from a leaf's `SURF` entries, in the
/// leaf's corner order: its own (`nudl`) and those that name no program
/// (chunk version 1). Another program's paint is its own business (a resin
/// slicer's paint is for resin). Within one program a kind 3 entry wins
/// over kinds 1 and 2 (SPEC §10.2). Kinds 1 and 2 paint a piece from
/// [`PAINT_THRESHOLD`] up; where both cover a piece, the enforcer wins.
/// Entries made on another mesh, of a newer document version or malformed
/// are left out. `fingerprint` is the leaf mesh's.
#[must_use]
pub fn leaf_paint(entries: &[&SurfaceEntry], mesh: &Mesh, fingerprint: &[u8; 48]) -> PaintData {
    let usable = |e: &&&SurfaceEntry| e.program.as_deref().is_none_or(|p| p == PROGRAM);
    let doc = |e: &SurfaceEntry| {
        decode_paint(e.version, &e.document)
            .ok()
            .filter(|d| d.allows_kind(e.kind) && d.fits(mesh.triangles.len(), fingerprint))
    };
    // nudl's own kind 3 first; otherwise kinds 1 and 2 of nudl or of no
    // program (they never share a chunk: version 1 names none).
    let both: Vec<PaintDocument> =
        entries.iter().filter(usable).filter(|e| e.kind == PAINT_SUPPORTS_BOTH_WAYS).filter_map(|e| doc(e)).collect();
    let mut trees: std::collections::BTreeMap<u32, PaintNode> = std::collections::BTreeMap::new();
    if let Some(d) = both.into_iter().next() {
        for (t, tree) in document_trees(&d, |v| v) {
            trees.insert(t, tree);
        }
    } else {
        for (kind, state) in [(PAINT_SUPPORTS_MUST_TOUCH, 1u8), (PAINT_SUPPORTS_MUST_NOT_TOUCH, 2u8)] {
            for e in entries.iter().filter(usable).filter(|e| e.kind == kind) {
                let Some(d) = doc(e) else { continue };
                let painted = move |v: u8| if v >= PAINT_THRESHOLD { state } else { 0 };
                for (t, tree) in document_trees(&d, painted) {
                    let merged = match trees.remove(&t) {
                        Some(old) => overlay(&old, &tree),
                        None => tree,
                    };
                    trees.insert(t, merged);
                }
            }
        }
    }
    let strings: Vec<(u32, String)> =
        trees.into_iter().filter(|(_, tree)| tree.max_value() > 0).filter_map(|(t, tree)| Some((t, tree.to_3mf()?))).collect();
    PaintData::from_strings(strings.iter().map(|(t, s)| (*t, s.as_str())))
}

/// Each triangle a document paints, as a tree whose values went through
/// `value`.
fn document_trees(d: &PaintDocument, value: impl Fn(u8) -> u8 + Copy) -> Vec<(u32, PaintNode)> {
    match d {
        PaintDocument::Runs(runs) => {
            let mut out = Vec::new();
            let mut t = 0u32;
            for run in &runs.runs {
                let v = value(run.value);
                if v != 0 {
                    out.extend((t..t.saturating_add(run.length)).map(|i| (i, PaintNode::Leaf(v))));
                }
                t = t.saturating_add(run.length);
            }
            out
        }
        PaintDocument::Trees(trees) => trees.triangles.iter().map(|p| (p.triangle, map_values(&p.tree, value))).collect(),
    }
}

fn map_values(node: &PaintNode, value: impl Fn(u8) -> u8 + Copy) -> PaintNode {
    match node {
        PaintNode::Leaf(v) => PaintNode::Leaf(value(*v)),
        PaintNode::Split { special, children } => {
            PaintNode::Split { special: *special, children: children.iter().map(|c| map_values(c, value)).collect() }
        }
    }
}

/// `a` with `b` laid over it where `a` is bare (an enforcer, painted
/// first, wins over a blocker). Where both split a piece differently, `a`'s
/// split is kept and `b` fills its bare pieces whole.
fn overlay(a: &PaintNode, b: &PaintNode) -> PaintNode {
    match (a, b) {
        (PaintNode::Leaf(0), _) => b.clone(),
        (PaintNode::Leaf(_), _) => a.clone(),
        (PaintNode::Split { special, children }, PaintNode::Leaf(_)) => {
            PaintNode::Split { special: *special, children: children.iter().map(|c| overlay(c, b)).collect() }
        }
        (PaintNode::Split { special: sa, children: ca }, PaintNode::Split { special: sb, children: cb })
            if sa == sb && ca.len() == cb.len() =>
        {
            PaintNode::Split { special: *sa, children: ca.iter().zip(cb).map(|(x, y)| overlay(x, y)).collect() }
        }
        (PaintNode::Split { .. }, PaintNode::Split { .. }) => a.clone(),
    }
}

/// nudl's paint as a kind 3 document of version 2 on `mesh` (its
/// fingerprint `fingerprint`), in the leaf's corner order. `None` when
/// nothing is painted.
#[must_use]
pub fn paint_document(paint: &PaintData, mesh: &Mesh, fingerprint: &[u8; 48]) -> Option<PaintDocument> {
    let triangles: Vec<PaintedTriangle> = paint
        .strings()
        .into_iter()
        .filter(|(t, _)| (*t as usize) < mesh.triangles.len())
        .filter_map(|(triangle, s)| {
            let tree = PaintNode::from_3mf(&s)?;
            (tree.max_value() > 0 && tree.max_value() <= 2).then_some(PaintedTriangle { triangle, tree })
        })
        .collect();
    if triangles.is_empty() {
        return None;
    }
    Some(PaintDocument::Trees(PaintTrees {
        triangle_count: u32::try_from(mesh.triangles.len()).unwrap_or(u32::MAX),
        fingerprint: *fingerprint,
        triangles,
    }))
}
