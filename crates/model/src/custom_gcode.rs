//! G-code by layer: Bambu Studio's `CustomGCode` (`libslic3r/CustomGCode.hpp`),
//! the marks of the layer slider (pause, filament change, custom G-code,
//! template), kept per plate in `Metadata/custom_gcode_per_layer.xml`
//! (`bbs_3mf.cpp` `_extract_custom_gcode_per_print_z_from_archive` /
//! `_add_custom_gcode_per_print_z_file_to_archive`).

use std::fmt::Write as _;

use quick_xml::events::Event;

/// The file inside a 3MF.
pub const FILE: &str = "Metadata/custom_gcode_per_layer.xml";

/// Bambu's `CustomGCode::Type`, numbered as the file stores it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    /// `M600` in PrusaSlicer; Bambu 02.07 writes only its tag and `extra`
    /// (its colour change code is compiled out, `GCode.cpp`
    /// `emit_custom_gcode_per_print_z`).
    ColorChange,
    /// The machine's `machine_pause_gcode` (A1: `M400 U1`).
    #[default]
    PausePrint,
    /// From this layer up the plate prints with filament `extruder`
    /// (the slider's "Change Filament").
    ToolChange,
    /// The machine's `template_custom_gcode`.
    Template,
    /// The user's own text, in `extra`.
    Custom,
    Unknown,
}

impl Kind {
    /// The number in the file (`static_cast<int>(type)`).
    #[must_use]
    pub fn number(self) -> i64 {
        match self {
            Self::ColorChange => 0,
            Self::PausePrint => 1,
            Self::ToolChange => 2,
            Self::Template => 3,
            Self::Custom => 4,
            Self::Unknown => 5,
        }
    }

    #[must_use]
    pub fn from_number(n: i64) -> Self {
        match n {
            0 => Self::ColorChange,
            1 => Self::PausePrint,
            2 => Self::ToolChange,
            3 => Self::Template,
            4 => Self::Custom,
            _ => Self::Unknown,
        }
    }
}

/// One mark (`CustomGCode::Item`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    /// The top of the layer it was put on, mm: the item belongs to the layer
    /// whose top is nearest (`ToolOrdering::assign_custom_gcodes`).
    pub print_z: f64,
    pub kind: Kind,
    /// 1-based filament: the one a `ToolChange` switches to.
    pub extruder: usize,
    /// `#RRGGBB` of a colour or filament change.
    pub color: String,
    /// The G-code of a `Custom` item, the message of a pause.
    pub extra: String,
    /// nudl's own: the 1-based filament an AMS filament change turned into a
    /// pause changed to ([`Item::as_pause`]); 0 for every other mark. The
    /// 3MF writes it as `nudl_target` (Bambu's reader takes only the
    /// attributes it names, and its writer drops this one), `.bread` as
    /// `target`.
    pub target: usize,
}

impl Item {
    /// The filament change as a pause at the same height: the printer stops
    /// and the filament is changed by hand (a printer without an AMS skips
    /// the change's `M620 S[n]A` block). nudl's own: Bambu's slider has no
    /// switch between kinds, only `switch_code_for_tick` from one filament
    /// to another. The pause is Bambu's: `extruder` the filament printing
    /// there (`printing`, 1-based; Bambu's slider gives a pause the plate's
    /// filament, `IMSlider::add_code_as_tick`, and its legend reads that
    /// filament's colour, `last_color[extruder - 1]`), no colour. The
    /// change's filament goes to [`Item::target`], so
    /// [`Item::as_tool_change`] can turn it back.
    #[must_use]
    pub fn as_pause(&self, printing: usize) -> Self {
        Self { kind: Kind::PausePrint, extruder: printing.max(1), color: String::new(), target: self.extruder, ..self.clone() }
    }

    /// The pause as a filament change to `extruder` (1-based) with
    /// `colour`, at the same height (Bambu's `switch_code_for_tick` sets
    /// type, extruder and colour together).
    #[must_use]
    pub fn as_tool_change(&self, extruder: usize, colour: String) -> Self {
        Self { kind: Kind::ToolChange, extruder: extruder.max(1), color: colour, target: 0, ..self.clone() }
    }

    /// The filament (1-based) a pause made from a filament change still
    /// names ([`Item::target`]); `None` for any other mark, also for a
    /// pause added as one.
    #[must_use]
    pub fn remembered_filament(&self) -> Option<usize> {
        (self.kind == Kind::PausePrint && self.target >= 1).then_some(self.target)
    }
}

/// Bambu's `CustomGCode::Mode`: what the marks were made for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    Undef,
    /// One filament.
    #[default]
    SingleExtruder,
    /// Several filaments, the whole plate printed with one of them: the
    /// only mode in which filament changes by height apply.
    MultiAsSingle,
    MultiExtruder,
}

impl Mode {
    /// The file's name of it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::SingleExtruder | Self::Undef => "SingleExtruder",
            Self::MultiAsSingle => "MultiAsSingle",
            Self::MultiExtruder => "MultiExtruder",
        }
    }

    /// The mode of a print (`ToolOrdering::assign_custom_gcodes`): one
    /// filament, or several with the plate's objects all on one, or not.
    #[must_use]
    pub fn of_print(filaments: usize, object_filaments: usize) -> Self {
        if filaments <= 1 {
            Self::SingleExtruder
        } else if object_filaments <= 1 {
            Self::MultiAsSingle
        } else {
            Self::MultiExtruder
        }
    }
}

/// Why a plate's filament changes by height do not apply (Bambu's condition
/// in `ToolOrdering::initialize_layers`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skipped {
    /// The print has one filament.
    OneFilament,
    /// The plate's objects print with several filaments.
    ObjectsOnSeveral,
    /// The marks were made for another kind of print (their mode is not
    /// `MultiAsSingle`).
    OtherMode,
}

/// The 0-based filament a `ToolChange` prints with among `filaments`
/// (`custom_tool_changes`: one past the last is the first).
#[must_use]
pub fn tool_change_slot(item: &Item, filaments: usize) -> usize {
    if item.extruder > filaments || item.extruder == 0 { 0 } else { item.extruder - 1 }
}

/// A plate's marks (`CustomGCode::Info`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub mode: Mode,
    /// In the order the file has them (Bambu's slider keeps them by layer).
    pub items: Vec<Item>,
}

impl Info {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Bambu's `custom_tool_changes`: `(print_z, 0-based filament)` of each
    /// `ToolChange`, a filament past the last one being the first
    /// ([`tool_change_slot`]). Applied only when the print is
    /// `MultiAsSingle` and so are the marks (`ToolOrdering::initialize_layers`;
    /// [`Info::tool_changes_skipped`] says why not).
    #[must_use]
    pub fn tool_changes(&self, filaments: usize, object_filaments: usize) -> Vec<(f64, usize)> {
        if self.tool_changes_skipped(filaments, object_filaments).is_some() {
            return Vec::new();
        }
        let mut out: Vec<(f64, usize)> = self
            .items
            .iter()
            .filter(|i| i.kind == Kind::ToolChange)
            .map(|i| (i.print_z, tool_change_slot(i, filaments)))
            .collect();
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out
    }

    /// Why the filament changes by height do not apply to a print of
    /// `filaments` slots whose objects use `object_filaments` of them
    /// (`None`: they apply).
    #[must_use]
    pub fn tool_changes_skipped(&self, filaments: usize, object_filaments: usize) -> Option<Skipped> {
        if filaments <= 1 {
            Some(Skipped::OneFilament)
        } else if object_filaments > 1 {
            Some(Skipped::ObjectsOnSeveral)
        } else if self.mode != Mode::MultiAsSingle {
            Some(Skipped::OtherMode)
        } else {
            None
        }
    }

    /// The item on the layer whose top is `print_z` (the slider's tick), if
    /// any.
    #[must_use]
    pub fn at(&self, print_z: f64) -> Option<usize> {
        self.items.iter().position(|i| (i.print_z - print_z).abs() < 1e-4)
    }

    /// Hashes what slicing reads.
    pub fn hash_into(&self, h: &mut impl std::hash::Hasher) {
        use std::hash::Hash as _;
        self.mode.hash(h);
        for i in &self.items {
            i.print_z.to_bits().hash(h);
            i.kind.hash(h);
            i.extruder.hash(h);
            i.color.hash(h);
            i.extra.hash(h);
        }
    }
}

fn attr(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref() == key)
        .map(|a| {
            // Raw newlines are kept, as Bambu's reader keeps them.
            let raw = String::from_utf8_lossy(&a.value);
            quick_xml::escape::unescape(&raw).map_or_else(|_| raw.clone().into_owned(), std::borrow::Cow::into_owned)
        })
}

/// Reads the file: each plate's marks by its 1-based id (a file without
/// `<plate>` blocks is plate 1's, as Bambu reads it).
#[must_use]
pub fn parse(text: &str) -> Vec<(usize, Info)> {
    let mut out: Vec<(usize, Info)> = Vec::new();
    let mut reader = quick_xml::Reader::from_str(text);
    let mut in_plate = false;
    let mut current = Info::default();
    let mut id: Option<usize> = None;
    let mut any_plate = false;
    let mut loose = Info::default();
    loop {
        let e = match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => e.into_owned(),
            Ok(Event::End(e)) if e.name().as_ref() == b"plate" => {
                if let Some(id) = id.take() {
                    out.push((id, std::mem::take(&mut current)));
                }
                current = Info::default();
                in_plate = false;
                continue;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => continue,
        };
        let target = if in_plate { &mut current } else { &mut loose };
        match e.name().as_ref() {
            b"plate" => {
                in_plate = true;
                any_plate = true;
                current = Info::default();
                id = None;
            }
            b"plate_info" => id = attr(&e, b"id").and_then(|v| v.parse().ok()),
            b"mode" => {
                target.mode = match attr(&e, b"value").as_deref() {
                    Some("SingleExtruder") => Mode::SingleExtruder,
                    Some("MultiAsSingle") => Mode::MultiAsSingle,
                    _ => Mode::MultiExtruder,
                };
            }
            b"layer" => {
                // A height that is no number (`nan`, `inf` parse) is no layer.
                let Some(print_z) = attr(&e, b"top_z").and_then(|v| v.parse::<f64>().ok()).filter(|z| z.is_finite()) else { continue };
                let extruder = attr(&e, b"extruder").and_then(|v| v.parse::<i64>().ok()).unwrap_or(1).max(0);
                let color = attr(&e, b"color").unwrap_or_default();
                let (kind, extra) = match attr(&e, b"type").and_then(|v| v.parse::<i64>().ok()) {
                    Some(n) => (Kind::from_number(n), attr(&e, b"extra").unwrap_or_default()),
                    // PrusaSlicer 2.2 and older named the G-code instead.
                    None => {
                        let gcode = attr(&e, b"gcode").unwrap_or_default();
                        let kind = match gcode.as_str() {
                            "M600" => Kind::ColorChange,
                            "M601" => Kind::PausePrint,
                            "tool_change" => Kind::ToolChange,
                            _ => Kind::Custom,
                        };
                        let extra = match kind {
                            Kind::PausePrint => color.clone(),
                            Kind::Custom => gcode,
                            _ => String::new(),
                        };
                        (kind, extra)
                    }
                };
                let made_from = attr(&e, b"nudl_target").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                target.items.push(Item {
                    print_z,
                    kind,
                    extruder: usize::try_from(extruder).unwrap_or(1),
                    color,
                    extra,
                    target: made_from,
                });
            }
            _ => {}
        }
    }
    if !any_plate && (!loose.items.is_empty() || loose.mode != Mode::SingleExtruder) {
        out.push((1, loose));
    }
    out
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            c => out.push(c),
        }
    }
    out
}

/// `%g`-like as boost's `ptree::put` writes a double (up to 17 significant
/// digits, no trailing zeros).
fn number(v: f64) -> String {
    let s = format!("{v}");
    if s.contains('e') { format!("{v:.17}").trim_end_matches('0').trim_end_matches('.').to_owned() } else { s }
}

/// The file for `plates` (each plate's marks, 0-based index; plates
/// without marks are left out); empty when no plate has any. `pause_gcode`
/// and `template_gcode` are the machine's, written in each item's `gcode`
/// attribute as Bambu does (only older slicers read it).
#[must_use]
pub fn write(plates: &[&Info], pause_gcode: &str, template_gcode: &str) -> String {
    if plates.iter().all(|p| p.is_empty()) {
        return String::new();
    }
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<custom_gcodes_per_layer>\n");
    for (i, p) in plates.iter().enumerate() {
        if p.is_empty() {
            continue;
        }
        let _ = write!(out, "<plate>\n<plate_info id=\"{}\"/>\n", i + 1);
        for item in p.items.iter().filter(|i| i.print_z.is_finite()) {
            let gcode = match item.kind {
                Kind::PausePrint => pause_gcode,
                Kind::Template => template_gcode,
                Kind::ToolChange => "tool_change",
                _ => item.extra.as_str(),
            };
            // nudl's own attribute last, only where there is one.
            let made_from = if item.target > 0 { format!(r#" nudl_target="{}""#, item.target) } else { String::new() };
            let _ = writeln!(
                out,
                r#"<layer top_z="{}" type="{}" extruder="{}" color="{}" extra="{}" gcode="{}"{made_from}/>"#,
                number(item.print_z),
                item.kind.number(),
                item.extruder,
                escape(&item.color),
                escape(&item.extra),
                escape(gcode),
            );
        }
        let _ = write!(out, "<mode value=\"{}\"/>\n</plate>\n", p.mode.name());
    }
    out.push_str("</custom_gcodes_per_layer>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BAMBU: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<custom_gcodes_per_layer>
<plate>
<plate_info id="1"/>
<layer top_z="5" type="1" extruder="1" color="" extra="" gcode="M400 U1"/>
<layer top_z="7.2000000000000002" type="2" extruder="2" color="#E02020" extra="" gcode="tool_change"/>
<layer top_z="9" type="4" extruder="1" color="" extra="M117 hi&#10;G4 S2" gcode="M117 hi&#10;G4 S2"/>
<mode value="MultiAsSingle"/>
</plate>
<plate>
<plate_info id="3"/>
<layer top_z="3" type="3" extruder="1" color="" extra="" gcode=""/>
<mode value="SingleExtruder"/>
</plate>
</custom_gcodes_per_layer>
"##;

    #[test]
    fn reads_every_plate() {
        let plates = parse(BAMBU);
        assert_eq!(plates.len(), 2);
        let (id, one) = &plates[0];
        assert_eq!(*id, 1);
        assert_eq!(one.mode, Mode::MultiAsSingle);
        assert_eq!(one.items.len(), 3);
        assert_eq!(one.items[0].kind, Kind::PausePrint);
        assert!((one.items[1].print_z - 7.2).abs() < 1e-12);
        assert_eq!(one.items[1].extruder, 2);
        assert_eq!(one.items[2].extra, "M117 hi\nG4 S2");
        assert_eq!(plates[1].0, 3);
        assert_eq!(plates[1].1.items[0].kind, Kind::Template);
        assert_eq!(one.tool_changes(2, 1), vec![(one.items[1].print_z, 1)]);
        // A filament past the last is the first; not for objects on several.
        assert_eq!(one.tool_changes(1, 1), vec![]);
        assert_eq!(one.tool_changes(2, 2), vec![]);
        assert_eq!(one.tool_changes_skipped(1, 1), Some(Skipped::OneFilament));
        assert_eq!(one.tool_changes_skipped(2, 2), Some(Skipped::ObjectsOnSeveral));
        assert_eq!(plates[1].1.tool_changes_skipped(2, 1), Some(Skipped::OtherMode));
        assert_eq!(tool_change_slot(&one.items[1], 1), 0);
    }

    #[test]
    fn writes_what_it_reads() {
        let plates = parse(BAMBU);
        let empty = Info::default();
        let text = write(&[&plates[0].1, &empty, &plates[1].1], "M400 U1", "");
        assert!(text.contains(r#"<layer top_z="5" type="1" extruder="1" color="" extra="" gcode="M400 U1"/>"#), "{text}");
        assert!(!text.contains(r#"id="2""#));
        let again = parse(&text);
        assert_eq!(again, plates);
    }

    /// A height that is no number is no layer: left out when read, and
    /// never written.
    #[test]
    fn heights_that_are_no_number_are_left_out() {
        let xml = r#"<custom_gcodes_per_layer><plate><plate_info id="1"/><layer top_z="nan" type="1" extruder="1" color="" extra=""/><layer top_z="inf" type="1" extruder="1" color="" extra=""/><layer top_z="-inf" type="4" extruder="1" color="" extra="G28"/><layer top_z="5" type="1" extruder="1" color="" extra=""/><mode value="SingleExtruder"/></plate></custom_gcodes_per_layer>"#;
        let p = parse(xml);
        assert_eq!(p[0].1.items.len(), 1);
        assert!((p[0].1.items[0].print_z - 5.0).abs() < 1e-12);
        let mut info = p[0].1.clone();
        info.items.push(Item { print_z: f64::NAN, ..Item::default() });
        let text = write(&[&info], "M400 U1", "");
        assert!(!text.to_lowercase().contains("nan") && text.matches("<layer ").count() == 1, "{text}");
    }

    /// A filament change turned into a pause keeps its height, its target
    /// filament and colour through the 3MF, and turns back into the same
    /// change.
    #[test]
    fn a_change_turned_into_a_pause_and_back() {
        let plates = parse(BAMBU);
        let change = plates[0].1.items[1].clone();
        // Filament 1 prints below it.
        let pause = change.as_pause(1);
        assert_eq!(pause.kind, Kind::PausePrint);
        assert_eq!(pause.print_z.to_bits(), change.print_z.to_bits());
        assert_eq!(pause.remembered_filament(), Some(2));
        assert_eq!(change.remembered_filament(), None);
        // A pause added as one names no filament.
        assert_eq!(plates[0].1.items[0].remembered_filament(), None);
        let info = Info { mode: Mode::MultiAsSingle, items: vec![pause.clone()] };
        let text = write(&[&info], "M400 U1", "");
        // Bambu's pause (the filament printing, no colour), nudl's target
        // in an attribute of its own.
        assert!(text.contains(r#"type="1" extruder="1" color="" extra="" gcode="M400 U1" nudl_target="2"/>"#), "{text}");
        let back = parse(&text);
        assert_eq!(back[0].1, info);
        // What Bambu writes back (no `nudl_target`): a plain pause.
        let bambu = text.replace(r#" nudl_target="2""#, "");
        assert_eq!(parse(&bambu)[0].1.items[0].remembered_filament(), None);
        // No filament change left: nothing switches by height.
        assert!(back[0].1.tool_changes(2, 1).is_empty());
        let again = back[0].1.items[0].as_tool_change(2, change.color.clone());
        assert_eq!(again, change);
        // Marks without it are written as before.
        assert!(!write(&[&plates[0].1], "M400 U1", "").contains("nudl_target"));
    }

    #[test]
    fn reads_old_prusa_items() {
        let xml = r#"<custom_gcodes_per_layer><code print_z="1"/><layer top_z="2" extruder="1" color="stop here" gcode="M601"/><layer top_z="4" extruder="1" color="" gcode="G28"/></custom_gcodes_per_layer>"#;
        let p = parse(xml);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].1.items[0].kind, Kind::PausePrint);
        assert_eq!(p[0].1.items[0].extra, "stop here");
        // Its message in `color` names no filament to load.
        assert_eq!(p[0].1.items[0].remembered_filament(), None);
        assert_eq!(p[0].1.items[1].kind, Kind::Custom);
        assert_eq!(p[0].1.items[1].extra, "G28");
    }
}
