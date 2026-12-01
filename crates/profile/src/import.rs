//! Importing the user's own presets from a file: a Bambu Studio preset
//! `.json`, Bambu Studio's exported bundles (`.bbscfg` printer bundle,
//! `.bbsflmt` filament bundle: zips with a `bundle_structure.json` and one
//! preset JSON per entry, `printer/`, `process/`, `filament/` or
//! `<vendor>/`), or a plain `.zip` of preset JSONs.
//!
//! As Bambu Studio's `PresetBundle::import_presets`, every JSON in a zip is
//! a preset whatever its folder; its kind is its `type`, else which of
//! `printer_settings_id`, `print_settings_id` or `filament_settings_id` it
//! has. Presets land in nudl's preset folder
//! (`<dir>/{machine,process,filament}/<name>.json`, [`VendorDir::standard`]
//! reads `%APPDATA%\nudl\presets`), one file per name: importing a name
//! again replaces it. A preset named as a system profile, or inheriting a
//! profile that is not a system one, is skipped (Bambu Studio's rules too).

use std::io::Cursor;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{Kind, RawConfig, VendorDir};

/// What one import did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportReport {
    /// Presets written, by kind and name.
    pub imported: Vec<(Kind, String)>,
    /// Imported, but for a printer nudl does not offer (it is not listed):
    /// the preset and the printer.
    pub not_offered: Vec<(String, String)>,
    /// Entries not imported: the entry (its name, or its file) and why.
    pub skipped: Vec<(String, Skip)>,
}

/// Why an entry was not imported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skip {
    /// Not JSON, or JSON that is not a preset (no kind, no name).
    NotAPreset,
    /// Its name is a Bambu system profile's.
    SystemName,
    /// Its name cannot be a file name (`/`, `:`...).
    BadName,
    /// It inherits a profile that is not among Bambu's system profiles.
    UnknownParent(String),
    /// The file could not be read or written.
    Io(String),
}

impl ImportReport {
    /// How many presets of `kind` were imported.
    #[must_use]
    pub fn count(&self, kind: Kind) -> usize {
        self.imported.iter().filter(|(k, _)| *k == kind).count()
    }
}

/// The kind of a preset document (Bambu's rule, `type` first).
fn kind_of(doc: &serde_json::Map<String, Value>) -> Option<Kind> {
    match doc.get("type").and_then(Value::as_str) {
        Some("machine" | "printer") => return Some(Kind::Machine),
        Some("process" | "print") => return Some(Kind::Process),
        Some("filament") => return Some(Kind::Filament),
        _ => {}
    }
    if doc.contains_key("printer_settings_id") {
        Some(Kind::Machine)
    } else if doc.contains_key("print_settings_id") {
        Some(Kind::Process)
    } else if doc.contains_key("filament_settings_id") {
        Some(Kind::Filament)
    } else {
        None
    }
}

/// Whether `name` can be a file name on Windows and Android.
fn file_safe(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && !name.ends_with('.')
        && !name.chars().any(|c| c.is_control() || "/\\:*?\"<>|".contains(c))
}

/// Imports the presets in `file` (see the module doc) into `into`.
///
/// # Errors
///
/// When `file` cannot be read. Each preset's own trouble is a [`Skip`] in
/// the report.
pub fn import_file(file: &Path, into: &Path, vendor: &VendorDir) -> std::io::Result<ImportReport> {
    let bytes = std::fs::read(file)?;
    let label = file.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    Ok(import_bytes(label, &bytes, into, vendor))
}

/// Imports `bytes` (a preset JSON or a zip of them; `label` names it in the
/// report) into `into`.
#[must_use]
pub fn import_bytes(label: &str, bytes: &[u8], into: &Path, vendor: &VendorDir) -> ImportReport {
    let mut report = ImportReport::default();
    if bytes.starts_with(b"PK") {
        let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else {
            report.skipped.push((label.to_owned(), Skip::NotAPreset));
            return report;
        };
        // Within nudl-zip's limits: a preset is kilobytes, and a bundle's
        // entries can inflate far past what they declare.
        let mut budget = nudl_zip::Budget::default();
        for i in 0..zip.len() {
            let Ok(entry) = zip.by_index(i) else { continue };
            let path = entry.name().to_owned();
            if entry.is_dir() || path.rsplit('/').next() == Some(BUNDLE_STRUCTURE) || !path.to_ascii_lowercase().ends_with(".json") {
                continue;
            }
            let declared = entry.size();
            let text = match nudl_zip::read(entry, &path, declared, nudl_zip::MAX_TEXT, &mut budget) {
                Ok(text) => text,
                Err(nudl_zip::Error::TooBig(..)) => {
                    report.skipped.push((path, Skip::Io("too big to unpack".into())));
                    continue;
                }
                Err(_) => {
                    report.skipped.push((path, Skip::Io("cannot unpack".into())));
                    continue;
                }
            };
            import_one(&path, &text, into, vendor, &mut report);
        }
    } else {
        import_one(label, bytes, into, vendor, &mut report);
    }
    report
}

/// Bambu's bundle index, not a preset.
const BUNDLE_STRUCTURE: &str = "bundle_structure.json";

fn import_one(label: &str, text: &[u8], into: &Path, vendor: &VendorDir, report: &mut ImportReport) {
    let doc = match serde_json::from_slice::<Value>(text) {
        Ok(Value::Object(doc)) => doc,
        _ => {
            report.skipped.push((label.to_owned(), Skip::NotAPreset));
            return;
        }
    };
    let (Some(kind), Some(name)) = (kind_of(&doc), doc.get("name").and_then(Value::as_str).map(str::to_owned)) else {
        report.skipped.push((label.to_owned(), Skip::NotAPreset));
        return;
    };
    if vendor.system_profile(kind, &name).is_ok() {
        report.skipped.push((name, Skip::SystemName));
        return;
    }
    if !file_safe(&name) {
        report.skipped.push((name, Skip::BadName));
        return;
    }
    let parent = doc.get("inherits").and_then(Value::as_str).filter(|p| !p.is_empty()).map(str::to_owned);
    if let Some(p) = &parent
        && vendor.system_profile(kind, p).is_err()
    {
        report.skipped.push((name, Skip::UnknownParent(p.clone())));
        return;
    }
    let path = preset_path(into, kind, &name);
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, text));
    if let Err(e) = written {
        report.skipped.push((name, Skip::Io(e.to_string())));
        return;
    }
    if let Some(printer) = not_offered_printer(kind, &doc, parent.as_deref(), vendor) {
        report.not_offered.push((name.clone(), printer));
    }
    report.imported.push((kind, name));
}

fn preset_path(into: &Path, kind: Kind, name: &str) -> PathBuf {
    into.join(kind.folder()).join(format!("{name}.json"))
}

/// The printer a preset is for when nudl does not offer it (no machine of
/// [`crate::offered_machines`]): a machine's model, else the printers a
/// process or filament lists (its own or its parent's `compatible_printers`).
fn not_offered_printer(
    kind: Kind,
    doc: &serde_json::Map<String, Value>,
    parent: Option<&str>,
    vendor: &VendorDir,
) -> Option<String> {
    let own = |key: &str| doc.get(key).cloned();
    let inherited = |key: &str| own(key).or_else(|| parent.and_then(|p| vendor.inherited_value(kind, p, key)));
    match kind {
        Kind::Machine => {
            let model = inherited("printer_model")
                .and_then(|v| v.as_str().map(str::to_owned))
                .or_else(|| parent.map(|p| crate::printer_model_of(p).to_owned()))?;
            let offered = crate::offered_machines().iter().any(|m| crate::printer_model_of(m) == model);
            (!offered).then_some(model)
        }
        Kind::Process | Kind::Filament => {
            let list: Vec<String> = inherited("compatible_printers")?
                .as_array()?
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            let offered = list.iter().any(|m| crate::is_offered(m));
            (!list.is_empty() && !offered).then(|| crate::printer_model_of(&list[0]).to_owned())
        }
    }
}

/// Deletes the imported preset `name` of `kind` from `into`.
///
/// # Errors
///
/// When it is not there or cannot be removed.
pub fn delete(into: &Path, kind: Kind, name: &str) -> std::io::Result<()> {
    if !file_safe(name) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a preset name"));
    }
    std::fs::remove_file(preset_path(into, kind, name))
}

/// Whether `name` of `kind` is an imported preset in `into`.
#[must_use]
pub fn is_imported(into: &Path, kind: Kind, name: &str) -> bool {
    file_safe(name) && preset_path(into, kind, name).is_file()
}

/// nudl's own preset folder on the desktop (`%APPDATA%\nudl\presets`).
#[must_use]
pub fn default_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("nudl").join("presets"))
}

/// Reads an imported preset back, unresolved.
///
/// # Errors
///
/// When it is not there or not JSON.
pub fn read(into: &Path, kind: Kind, name: &str) -> Result<RawConfig, crate::ProfileError> {
    RawConfig::read(&preset_path(into, kind, name))
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nudl-import-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn zip_of(files: &[(&str, String)]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let mut z = zip::ZipWriter::new(&mut out);
        for (name, body) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        out.into_inner()
    }

    /// A process preset as Bambu Studio writes one in `user/<id>/process`.
    fn process(name: &str, parent: &str) -> String {
        format!(
            r#"{{"name": "{name}", "from": "User", "inherits": "{parent}", "print_settings_id": "{name}",
                "sparse_infill_density": "25%", "version": "2.7.1.62"}}"#
        )
    }

    #[test]
    fn a_json_preset_imports_and_resolves() {
        let dir = temp("json");
        let vendor = VendorDir::bundled().with_imported(dir.clone());
        let text = process("Mi 0.20 A1M", "0.20mm Standard @BBL A1M");
        let r = import_bytes("mi.json", text.as_bytes(), &dir, &vendor);
        assert_eq!(r.imported, [(Kind::Process, "Mi 0.20 A1M".to_owned())]);
        assert!(r.skipped.is_empty() && r.not_offered.is_empty(), "{r:?}");
        let raw = vendor.flatten(Kind::Process, "Mi 0.20 A1M").unwrap();
        assert_eq!(raw.str("sparse_infill_density"), Some("25%"));
        assert_eq!(raw.str("layer_height"), Some("0.2"));
        assert!(vendor.is_user_preset(Kind::Process, "Mi 0.20 A1M"));
        // Again: replaced, not doubled.
        let r = import_bytes("mi.json", text.as_bytes(), &dir, &vendor);
        assert_eq!(r.count(Kind::Process), 1);
        assert_eq!(vendor.user_presets(Kind::Process), ["Mi 0.20 A1M"]);
        delete(&dir, Kind::Process, "Mi 0.20 A1M").unwrap();
        assert!(vendor.user_presets(Kind::Process).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_printer_bundle_imports_what_fits_and_tells_the_rest() {
        let dir = temp("bbscfg");
        let vendor = VendorDir::bundled().with_imported(dir.clone());
        let machine = r#"{"name": "Mi A1 mini", "from": "User", "inherits": "Bambu Lab A1 mini 0.4 nozzle",
            "printer_settings_id": "Mi A1 mini", "version": "2.7.1.62"}"#;
        let filament = r#"{"name": "Mi PLA @A1M", "from": "User", "inherits": "Bambu PLA Basic @BBL A1M",
            "filament_settings_id": ["Mi PLA @A1M"], "nozzle_temperature": ["215"], "version": "2.7.1.62"}"#;
        // The H2D has two nozzles: never offered.
        let p1s = process("Mi H2D", "0.20mm Standard @BBL H2D");
        let bundle = zip_of(&[
            ("bundle_structure.json", r#"{"bundle_type": "printer config bundle"}"#.to_owned()),
            ("printer/Mi A1 mini.json", machine.to_owned()),
            ("filament/Mi PLA @A1M.json", filament.to_owned()),
            ("process/Mi H2D.json", p1s),
            ("process/Raro.json", process("Raro", "No existe @BBL A1")),
            ("process/Sistema.json", process("0.20mm Standard @BBL A1", "fdm_process_single_0.20")),
        ]);
        let r = import_bytes("Mi A1 mini.bbscfg", &bundle, &dir, &vendor);
        assert_eq!(r.count(Kind::Machine), 1);
        assert_eq!(r.count(Kind::Filament), 1);
        assert_eq!(r.count(Kind::Process), 1, "{r:?}");
        assert_eq!(r.not_offered, [("Mi H2D".to_owned(), "Bambu Lab H2D".to_owned())]);
        assert!(r.skipped.contains(&("Raro".to_owned(), Skip::UnknownParent("No existe @BBL A1".to_owned()))));
        assert!(r.skipped.contains(&("0.20mm Standard @BBL A1".to_owned(), Skip::SystemName)));
        let m = vendor.flatten(Kind::Machine, "Mi A1 mini").unwrap();
        assert_eq!(m.str("printer_model"), Some("Bambu Lab A1 mini"));
        let f = vendor.flatten(Kind::Filament, "Mi PLA @A1M").unwrap();
        assert_eq!(f.str("nozzle_temperature"), Some("215"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_bundle_entry_past_the_limit_is_not_unpacked() {
        let dir = temp("big");
        let vendor = VendorDir::bundled().with_imported(dir.clone());
        // 70 MB of spaces (deflated to kilobytes) beside a real preset.
        let big = " ".repeat(70 << 20);
        let bytes = zip_of(&[("process/huge.json", big), ("process/mi.json", process("Mi big test", "0.20mm Standard @BBL A1M"))]);
        assert!(bytes.len() < 1 << 20);
        let r = import_bytes("bundle.zip", &bytes, &dir, &vendor);
        assert_eq!(r.imported, [(Kind::Process, "Mi big test".to_owned())]);
        assert!(r.skipped.iter().any(|(p, s)| p == "process/huge.json" && matches!(s, Skip::Io(why) if why.contains("too big"))), "{r:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn junk_is_reported() {
        let dir = temp("junk");
        let vendor = VendorDir::bundled().with_imported(dir.clone());
        let r = import_bytes("x.json", b"{\"hello\": 1}", &dir, &vendor);
        assert_eq!(r.skipped, [("x.json".to_owned(), Skip::NotAPreset)]);
        let r = import_bytes("x.zip", b"PK nope", &dir, &vendor);
        assert_eq!(r.skipped, [("x.zip".to_owned(), Skip::NotAPreset)]);
        let r = import_bytes("x.json", process("a/b", "0.20mm Standard @BBL A1").as_bytes(), &dir, &vendor);
        assert_eq!(r.skipped, [("a/b".to_owned(), Skip::BadName)]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
