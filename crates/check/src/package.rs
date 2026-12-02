//! The `.gcode.3mf` package: entries, MD5, parseable metadata.

use std::io::Cursor;

use md5::{Digest, Md5};
use serde_json::Value;

use crate::gcode::{Analysis, Limits};
use crate::{CheckError, Issue, Severity};

/// The plate G-code of a one-plate Bambu package.
pub const GCODE_ENTRY: &str = "Metadata/plate_1.gcode";

/// Entries the printer or Bambu's own tools read; a package without one of
/// them is refused or shows wrong information. Each plate also needs its
/// `plate_<n>.gcode`, `.gcode.md5` and `.json`.
const REQUIRED: &[&str] = &[
    "[Content_Types].xml",
    "_rels/.rels",
    "3D/3dmodel.model",
    "Metadata/slice_info.config",
    "Metadata/project_settings.config",
    "Metadata/model_settings.config",
];

/// What one plate of the package says about itself.
#[derive(Clone, Debug, Default)]
pub struct PlateEntry {
    /// 1-based: `Metadata/plate_<plate>.gcode`.
    pub plate: u32,
    /// Size of its G-code, bytes.
    pub gcode_size: u64,
    /// The MD5 the package declares for it, and whether it matches.
    pub md5_declared: Option<String>,
    pub md5_ok: bool,
    /// `prediction` (s) and `weight` (g) of its `slice_info.config` block.
    pub prediction_s: Option<f64>,
    pub weight_g: Option<f64>,
    /// `bed_type` of its `plate_<n>.json`.
    pub bed_type: Option<String>,
    /// Its objects as `plate_<n>.json` lists them (`bbox_objects`): name and
    /// footprint box `[min x, min y, max x, max y]`, mm.
    pub objects: Vec<(String, [f64; 4])>,
}

/// What the package says about itself.
#[derive(Clone, Debug, Default)]
pub struct PackageInfo {
    /// Every entry with its uncompressed size, in zip order.
    pub entries: Vec<(String, u64)>,
    /// Size of the whole package, bytes.
    pub package_size: u64,
    /// Every plate it holds, in plate order (most packages hold one); the
    /// fields below are the first's.
    pub plates: Vec<PlateEntry>,
    /// Size of the plate G-code, bytes.
    pub gcode_size: u64,
    /// The MD5 the package declares for the G-code, and whether it matches.
    pub md5_declared: Option<String>,
    pub md5_ok: bool,
    /// `prediction` (s) and `weight` (g) from `slice_info.config`.
    pub prediction_s: Option<f64>,
    pub weight_g: Option<f64>,
    /// `X-BBL-Client-Version` from `slice_info.config`.
    pub client_version: Option<String>,
    /// `bed_type` from the plate's `plate_<n>.json`.
    pub bed_type: Option<String>,
    /// Limits and names read from `project_settings.config`.
    pub settings: Option<Limits>,
    /// The plate's objects (`PlateEntry::objects`; the first plate's).
    pub objects: Vec<(String, [f64; 4])>,
}

/// Whether `bytes` are a zip holding a plate G-code (a sliced package),
/// from its directory alone.
#[must_use]
pub fn has_plate_gcode(bytes: &[u8]) -> bool {
    zip::ZipArchive::new(Cursor::new(bytes)).is_ok_and(|z| z.file_names().any(|n| plate_gcode_number(n).is_some()))
}

fn plate_gcode_number(name: &str) -> Option<u32> {
    name.strip_prefix("Metadata/plate_")?.strip_suffix(".gcode")?.parse().ok()
}

/// Opens the package and checks its structure, handing each plate's G-code
/// as text to `each` (with what the package says so far, its settings
/// included, and the plate's entry), one plate at a time in plate order: a
/// package of many plates never holds more than one G-code in memory.
/// Returns what it found and the findings; with several plates a finding
/// about one says which.
///
/// # Errors
///
/// When the bytes are not a zip or hold no plate G-code.
pub fn inspect_each(
    bytes: &[u8],
    mut each: impl FnMut(&PackageInfo, &PlateEntry, &str),
) -> Result<(PackageInfo, Vec<Issue>), CheckError> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| CheckError::NotAPackage(e.to_string()))?;
    let mut info = PackageInfo {
        package_size: bytes.len() as u64,
        ..PackageInfo::default()
    };
    let mut issues = Vec::new();
    // Everything but the plates' G-code, read within nudl-zip's limits (an
    // entry can inflate far past the size it declares: 16 MiB for settings
    // and thumbnails, 2 GiB for a model part, 4 GiB in all); the G-code is
    // read in turn below, one plate at a time within its own limit.
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut gcode_entries: Vec<(u32, usize)> = Vec::new();
    let mut budget = nudl_zip::Budget::default();
    for i in 0..zip.len() {
        let f = match zip.by_index(i) {
            Ok(f) => f,
            Err(e) => {
                issues.push(Issue::new(
                    Severity::Error,
                    "zip-entry-unreadable",
                    format!("entry #{i} cannot be read: {e}"),
                ));
                continue;
            }
        };
        let name = f.name().to_owned();
        if let Some(n) = plate_gcode_number(&name) {
            info.entries.push((name, f.size()));
            gcode_entries.push((n, i));
            continue;
        }
        let max = if name.ends_with(".model") { nudl_zip::MAX_PART } else { nudl_zip::MAX_TEXT };
        let declared = f.size();
        let data = match nudl_zip::read(f, &name, declared, max, &mut budget) {
            Ok(data) => data,
            // Not read: a required entry is also reported missing below.
            Err(e @ nudl_zip::Error::TooBig(..)) => {
                issues.push(Issue::new(Severity::Warning, "zip-entry-too-big", format!("{e}: not read")));
                continue;
            }
            Err(e @ nudl_zip::Error::Larger(..)) => {
                issues.push(Issue::new(Severity::Error, "zip-entry-forged", format!("{e}: not read")));
                continue;
            }
            Err(e) => {
                issues.push(Issue::new(
                    Severity::Error,
                    "zip-entry-corrupt",
                    format!("{e} (CRC or deflate error)"),
                ));
                continue;
            }
        };
        info.entries.push((name.clone(), data.len() as u64));
        files.push((name, data));
    }
    let get = |name: &str| {
        files
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, d)| d.as_slice())
    };

    for name in REQUIRED {
        if get(name).is_none() {
            issues.push(Issue::new(
                Severity::Error,
                "missing-entry",
                format!("{name} is missing"),
            ));
        }
    }
    gcode_entries.sort_unstable();
    if gcode_entries.is_empty() {
        return Err(CheckError::NotAPackage(format!("no {GCODE_ENTRY} (no plate G-code)")));
    }
    if let Some(text) = get("Metadata/slice_info.config") {
        info.client_version = xml_attr_value(&String::from_utf8_lossy(text), "X-BBL-Client-Version");
    }
    if let Some(ps) = get("Metadata/project_settings.config")
        && let Ok(v) = serde_json::from_slice::<Value>(ps)
    {
        info.settings = Some(Limits::from_settings(&v));
    }
    let several = gcode_entries.len() > 1;
    let on = |n: u32, m: String| if several { format!("plate {n}: {m}") } else { m };
    let slice_info = get("Metadata/slice_info.config").map(|d| String::from_utf8_lossy(d).into_owned());
    for &(n, index) in &gcode_entries {
        for name in [format!("Metadata/plate_{n}.gcode.md5"), format!("Metadata/plate_{n}.json")] {
            if get(&name).is_none() {
                issues.push(Issue::new(Severity::Error, "missing-entry", format!("{name} is missing")));
            }
        }
        for name in [format!("Metadata/plate_{n}.png"), format!("Metadata/plate_{n}_small.png")] {
            if get(&name).is_none() {
                issues.push(Issue::new(
                    Severity::Warning,
                    "missing-thumbnail",
                    format!("{name} is missing (no preview on the printer)"),
                ));
            }
        }
        let name = format!("Metadata/plate_{n}.gcode");
        // One plate's G-code in memory at a time: its own 2 GiB limit.
        let mut gcode = Vec::new();
        match zip.by_index(index) {
            Ok(f) => {
                let declared = f.size();
                match nudl_zip::read(f, &name, declared, nudl_zip::MAX_PART, &mut nudl_zip::Budget::new(nudl_zip::MAX_PART)) {
                    Ok(g) => gcode = g,
                    Err(e @ nudl_zip::Error::TooBig(..)) => {
                        issues.push(Issue::new(Severity::Error, "zip-entry-too-big", format!("{e}: not read")));
                    }
                    Err(e @ nudl_zip::Error::Larger(..)) => {
                        issues.push(Issue::new(Severity::Error, "zip-entry-forged", format!("{e}: not read")));
                    }
                    Err(e) => issues.push(Issue::new(Severity::Error, "zip-entry-corrupt", format!("{e} (CRC or deflate error)"))),
                }
            }
            Err(e) => issues.push(Issue::new(Severity::Error, "zip-entry-unreadable", format!("{name} cannot be read: {e}"))),
        }
        let mut entry = PlateEntry {
            plate: n,
            gcode_size: gcode.len() as u64,
            ..PlateEntry::default()
        };
        if let Some(md5) = get(&format!("Metadata/plate_{n}.gcode.md5")) {
            let declared = String::from_utf8_lossy(md5).trim().to_owned();
            let actual = hex_upper(&Md5::digest(&gcode));
            entry.md5_ok = declared.eq_ignore_ascii_case(&actual);
            if !entry.md5_ok {
                issues.push(Issue::new(
                    Severity::Error,
                    "md5-mismatch",
                    format!("plate_{n}.gcode.md5 says {declared}, the G-code hashes to {actual}"),
                ));
            } else if declared != actual {
                issues.push(Issue::new(
                    Severity::Warning,
                    "md5-case",
                    on(n, "the MD5 is lower case; Bambu Studio writes upper case".into()),
                ));
            }
            entry.md5_declared = Some(declared);
        }
        if let Some(block) = slice_info.as_deref().and_then(|t| plate_block(t, n, several)) {
            entry.prediction_s = xml_attr_value(block, "prediction").and_then(|v| v.parse().ok());
            entry.weight_g = xml_attr_value(block, "weight").and_then(|v| v.parse().ok());
        }
        if let Some(pj) = get(&format!("Metadata/plate_{n}.json"))
            && let Ok(v) = serde_json::from_slice::<Value>(pj)
        {
            entry.bed_type = v.get("bed_type").and_then(Value::as_str).map(str::to_owned);
            entry.objects = v
                .get("bbox_objects")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|o| {
                            let b: Vec<f64> = o.get("bbox")?.as_array()?.iter().filter_map(Value::as_f64).collect();
                            let name = o.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                            (b.len() == 4).then(|| (name, [b[0], b[1], b[2], b[3]]))
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
        let text = match String::from_utf8(gcode) {
            Ok(t) => t,
            Err(e) => {
                issues.push(Issue::new(
                    Severity::Error,
                    "gcode-not-utf8",
                    on(n, "the G-code has bytes that are not text".into()),
                ));
                String::from_utf8_lossy(e.as_bytes()).into_owned()
            }
        };
        if info.plates.is_empty() {
            info.gcode_size = entry.gcode_size;
            info.md5_declared.clone_from(&entry.md5_declared);
            info.md5_ok = entry.md5_ok;
            info.prediction_s = entry.prediction_s;
            info.weight_g = entry.weight_g;
            info.bed_type.clone_from(&entry.bed_type);
            info.objects.clone_from(&entry.objects);
        }
        each(&info, &entry, &text);
        info.plates.push(entry);
    }

    for (name, data) in &files {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".xml")
            || lower.ends_with(".rels")
            || lower.ends_with(".model")
            || lower.ends_with(".config") && !lower.ends_with("project_settings.config")
        {
            if let Err(e) = xml_well_formed(data) {
                issues.push(Issue::new(
                    Severity::Error,
                    "bad-xml",
                    format!("{name} is not well-formed XML: {e}"),
                ));
            }
        } else if lower.ends_with(".json") || lower.ends_with("project_settings.config") {
            if let Err(e) = serde_json::from_slice::<Value>(data) {
                issues.push(Issue::new(
                    Severity::Error,
                    "bad-json",
                    format!("{name} is not valid JSON: {e}"),
                ));
            }
        } else if lower.ends_with(".png") && !data.starts_with(b"\x89PNG\r\n\x1a\n") {
            issues.push(Issue::new(
                Severity::Warning,
                "bad-png",
                format!("{name} is not a PNG"),
            ));
        }
    }

    Ok((info, issues))
}

/// Plate `n`'s `<plate>` block of `slice_info.config` (its `index`); the
/// whole text for a one-plate package that does not say.
fn plate_block(text: &str, n: u32, several: bool) -> Option<&str> {
    let mut rest = text;
    while let Some(start) = rest.find("<plate>") {
        let end = rest[start..].find("</plate>").map_or(rest.len(), |e| start + e);
        let block = &rest[start..end];
        if xml_attr_value(block, "index").and_then(|v| v.trim().parse::<u32>().ok()) == Some(n) {
            return Some(block);
        }
        rest = &rest[end..];
    }
    (!several).then_some(text)
}

/// Checks the metadata against what the G-code actually does.
#[must_use]
pub fn cross_check(info: &PackageInfo, g: &Analysis) -> Vec<Issue> {
    let mut out = Vec::new();
    // Every object the plate lists prints something inside its box (an
    // object sliced to nothing left the plate without a word).
    let missing: Vec<&str> = info.objects.iter().filter(|(_, b)| !g.extruded_in(*b)).map(|(n, _)| n.as_str()).collect();
    if !missing.is_empty() {
        out.push(Issue::new(
            Severity::Error,
            "object-not-printed",
            format!("nothing is printed inside the box of {}", missing.join(", ")),
        ));
    }
    let near = |a: f64, b: f64, rel: f64| (a - b).abs() <= rel * a.abs().max(b.abs()).max(1e-9);
    if let (Some(w), Some(hw)) = (info.weight_g, g.header.weight_g)
        && !near(w, hw, 0.01)
    {
        out.push(Issue::new(
            Severity::Warning,
            "weight-disagrees",
            format!("slice_info says {w:.2} g, the G-code header {hw:.2} g"),
        ));
    }
    if let Some(w) = info.weight_g
        && g.filament_weight_g > 0.0
        && !near(w, g.filament_weight_g, 0.03)
    {
        out.push(Issue::new(
            Severity::Warning,
            "weight-vs-extrusion",
            format!(
                "slice_info says {w:.2} g but the G-code extrudes {:.2} g",
                g.filament_weight_g
            ),
        ));
    }
    if let (Some(p), Some(ht)) = (info.prediction_s, g.header.total_time_s)
        && (p - ht).abs() > 2.0
    {
        out.push(Issue::new(
            Severity::Warning,
            "time-disagrees",
            format!("slice_info predicts {p:.0} s, the G-code header {ht:.0} s"),
        ));
    }
    out
}

fn hex_upper(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from(HEX[usize::from(b >> 4)]));
        s.push(char::from(HEX[usize::from(b & 0xf)]));
    }
    s
}

fn xml_well_formed(data: &[u8]) -> Result<(), String> {
    let mut reader = quick_xml::Reader::from_reader(data);
    let mut buf = Vec::new();
    let mut depth: i64 = 0;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(quick_xml::events::Event::Start(_)) => depth += 1,
            Ok(quick_xml::events::Event::End(_)) => depth -= 1,
            Ok(quick_xml::events::Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(e.to_string()),
        }
        if depth < 0 {
            return Err("closing tag without opening".into());
        }
        buf.clear();
    }
    if depth == 0 {
        Ok(())
    } else {
        Err(format!("{depth} element(s) left open"))
    }
}

/// The `value` of the first element whose `key` attribute is `key`
/// (Bambu's `<metadata key=".." value=".."/>` shape).
fn xml_attr_value(text: &str, key: &str) -> Option<String> {
    let needle = format!("key=\"{key}\"");
    let at = text.find(&needle)?;
    let rest = &text[at + needle.len()..];
    let end = rest.find('>')?;
    let tag = &rest[..end];
    let v = tag.find("value=\"")? + "value=\"".len();
    let len = tag[v..].find('"')?;
    Some(tag[v..v + len].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bambu_metadata_values() {
        let xml = r#"<plate><metadata key="prediction" value="2967"/><metadata key="weight" value="11.74"/></plate>"#;
        assert_eq!(xml_attr_value(xml, "prediction").as_deref(), Some("2967"));
        assert_eq!(xml_attr_value(xml, "weight").as_deref(), Some("11.74"));
        assert_eq!(xml_attr_value(xml, "missing"), None);
    }

    #[test]
    fn detects_broken_xml() {
        assert!(xml_well_formed(b"<a><b/></a>").is_ok());
        assert!(xml_well_formed(b"<a><b></a>").is_err());
    }

    #[test]
    fn md5_hex_is_upper_case() {
        assert_eq!(hex_upper(&[0xab, 0x01]), "AB01");
    }

    /// A ZIP of `entries`, with `liar`'s declared size set to 8 bytes in
    /// both headers (the review's bomb: zip 8.6 does not hold Deflate
    /// output to it).
    fn package(entries: &[(&str, &[u8])], liar: &str) -> Vec<u8> {
        use std::io::Write as _;
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in entries {
            w.start_file(*name, options).unwrap();
            w.write_all(body).unwrap();
        }
        let mut raw = w.finish().unwrap().into_inner();
        for (sig, size_at, name_len_at, name_at) in [(b"PK\x03\x04", 22, 26, 30), (b"PK\x01\x02", 24, 28, 46)] {
            let mut at = 0;
            while let Some(pos) = raw[at..].windows(4).position(|w| w == sig) {
                let pos = at + pos;
                let n = usize::from(u16::from_le_bytes([raw[pos + name_len_at], raw[pos + name_len_at + 1]]));
                if &raw[pos + name_at..pos + name_at + n] == liar.as_bytes() {
                    raw[pos + size_at..pos + size_at + 4].copy_from_slice(&8u32.to_le_bytes());
                }
                at = pos + 4;
            }
        }
        raw
    }

    #[test]
    fn an_entry_that_lies_about_its_size_is_not_read_past_it() {
        // 80 MB of zeros (about 80 KB packed) claiming 8 bytes, beside a plate.
        let zeros = vec![0u8; 80 << 20];
        let bytes = package(
            &[("Metadata/project_settings.config", &zeros), ("Metadata/plate_1.gcode", b"; HEADER_BLOCK_START\nG1 X1 Y1\n")],
            "Metadata/project_settings.config",
        );
        assert!(bytes.len() < 1 << 20);
        let mut plates = 0;
        let (info, issues) = inspect_each(&bytes, |_, _, _| plates += 1).unwrap();
        assert_eq!(plates, 1);
        assert!(issues.iter().any(|i| i.code == "zip-entry-forged" && i.severity == Severity::Error), "{issues:?}");
        // Not read, so reported missing, and nothing of it kept.
        assert!(issues.iter().any(|i| i.code == "missing-entry" && i.message.contains("project_settings")));
        assert!(!info.entries.iter().any(|(n, _)| n == "Metadata/project_settings.config"));
    }

    #[test]
    fn a_plate_gcode_that_lies_about_its_size_is_not_read() {
        let mut big = b"; HEADER_BLOCK_START\n".to_vec();
        big.resize(80 << 20, b';');
        let bytes = package(&[("Metadata/plate_1.gcode", &big)], "Metadata/plate_1.gcode");
        let mut seen = Vec::new();
        let (_, issues) = inspect_each(&bytes, |_, entry, text| seen.push((entry.gcode_size, text.len()))).unwrap();
        // Stopped 1 byte past the 8 it declares: an empty G-code, and an error.
        assert_eq!(seen, vec![(0, 0)]);
        assert!(issues.iter().any(|i| i.code == "zip-entry-forged" && i.severity == Severity::Error), "{issues:?}");
        // An honest 80 MB G-code is read whole.
        let honest = package(&[("Metadata/plate_1.gcode", &big)], "none");
        let mut seen = Vec::new();
        inspect_each(&honest, |_, entry, text| seen.push((entry.gcode_size, text.len()))).unwrap();
        assert_eq!(seen, vec![((80 << 20) as u64, 80 << 20)]);
    }

    #[test]
    fn an_object_that_prints_nothing_is_an_error() {
        let mut g = Analysis::default();
        g.extruded_cells.insert((50, 50));
        let info = |b: [f64; 4]| PackageInfo { objects: vec![("cube".into(), b)], ..PackageInfo::default() };
        // Extrusion at X100..102 Y100..102 lies in the first box only.
        assert!(cross_check(&info([95.0, 95.0, 105.0, 105.0]), &g).iter().all(|i| i.code != "object-not-printed"));
        let out = cross_check(&info([10.0, 10.0, 20.0, 20.0]), &g);
        assert!(out.iter().any(|i| i.code == "object-not-printed" && i.severity == Severity::Error), "{out:?}");
    }
}
