//! What the printer needs to know about a `.gcode.3mf`: which plate to
//! print and on which bed.

use std::io::Cursor;

use crate::Error;

/// The plate a package holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlateInfo {
    /// 1-based: the package has `Metadata/plate_<plate>.gcode`.
    pub plate: u32,
    /// Bed type as the printer names it (`textured_plate`, `cool_plate`,
    /// `hot_plate`, `eng_plate`, `supertack_plate`), from
    /// `Metadata/plate_<n>.json`; `auto` when the package does not say.
    pub bed_type: String,
    /// `Metadata/plate_<n>.gcode.md5`, when present.
    pub gcode_md5: Option<String>,
    /// The project filaments the plate uses, 0-based (`filament_ids` of
    /// `Metadata/plate_<n>.json`; `[0]` when it does not say).
    pub filament_ids: Vec<usize>,
    /// The printer model it was sliced for (`printer_model` of
    /// `Metadata/project_settings.config`, e.g. `Bambu Lab A1 mini`).
    pub printer_model: Option<String>,
}

impl PlateInfo {
    /// Bambu's `ams_mapping` for an AMS Lite whose slots hold the project's
    /// filaments in order (filament `i` from slot `i`): one entry per
    /// project filament up to the last used, `-1` for those not used.
    #[must_use]
    pub fn ams_mapping(&self) -> Vec<i32> {
        let n = self.filament_ids.iter().max().map_or(1, |m| m + 1);
        (0..n)
            .map(|i| if self.filament_ids.contains(&i) { i32::try_from(i).unwrap_or(-1) } else { -1 })
            .collect()
    }
}

/// Reads the first sliced plate of a `.gcode.3mf`.
///
/// # Errors
///
/// [`Error::Package`] when it is not a zip or holds no sliced plate.
pub fn plate_info(package: &[u8]) -> Result<PlateInfo, Error> {
    plate_info_of(package, None)
}

/// The sliced plates of a `.gcode.3mf` (1-based numbers, in order).
///
/// # Errors
///
/// [`Error::Package`] when it is not a zip.
pub fn sliced_plates(package: &[u8]) -> Result<Vec<u32>, Error> {
    let zip = zip::ZipArchive::new(Cursor::new(package)).map_err(|e| Error::Package(format!("not a 3MF package: {e}")))?;
    let mut plates: Vec<u32> = zip
        .file_names()
        .filter_map(|n| n.strip_prefix("Metadata/plate_")?.strip_suffix(".gcode")?.parse::<u32>().ok())
        .collect();
    plates.sort_unstable();
    Ok(plates)
}

/// Reads plate `plate` of a `.gcode.3mf` of several plates (`None`: its
/// first sliced plate).
///
/// # Errors
///
/// [`Error::Package`] when it is not a zip, holds no sliced plate, or not
/// that one.
pub fn plate_info_of(package: &[u8], plate: Option<u32>) -> Result<PlateInfo, Error> {
    let sliced = sliced_plates(package)?;
    let plate = match plate {
        Some(p) if sliced.contains(&p) => p,
        Some(p) => {
            let list: Vec<String> = sliced.iter().map(ToString::to_string).collect();
            return Err(Error::Package(format!("it has no sliced plate {p} (sliced: {})", list.join(", "))));
        }
        None => *sliced
            .first()
            .ok_or_else(|| Error::Package("no sliced plate (Metadata/plate_<n>.gcode) in it: slice it first".into()))?,
    };
    let mut zip =
        zip::ZipArchive::new(Cursor::new(package)).map_err(|e| Error::Package(format!("not a 3MF package: {e}")))?;
    // Within nudl-zip's limits (a package's entries can inflate far past
    // what they declare); these are small JSON and config entries.
    let mut budget = nudl_zip::Budget::default();
    let mut read = |name: &str| nudl_zip::text(&mut zip, name, nudl_zip::MAX_TEXT, &mut budget).ok();
    let json = read(&format!("Metadata/plate_{plate}.json")).and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok());
    let filament_ids = json
        .as_ref()
        .and_then(|v| v.get("filament_ids")?.as_array().cloned())
        .map(|a| a.iter().filter_map(|x| x.as_u64().and_then(|x| usize::try_from(x).ok())).collect::<Vec<_>>())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec![0]);
    let bed_type = json
        .and_then(|v| v.get("bed_type")?.as_str().map(str::to_owned))
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| "auto".to_owned());
    let gcode_md5 = read(&format!("Metadata/plate_{plate}.gcode.md5")).map(|s| s.trim().to_owned());
    let printer_model = read("Metadata/project_settings.config")
        .and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok())
        .and_then(|v| v.get("printer_model")?.as_str().map(str::to_owned))
        .filter(|m| !m.is_empty());
    Ok(PlateInfo {
        plate,
        bed_type,
        gcode_md5,
        filament_ids,
        printer_model,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn package(files: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut out);
        for (name, body) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        out.into_inner()
    }

    #[test]
    fn reads_the_plate() {
        let p = package(&[
            ("Metadata/plate_2.gcode", "G28"),
            ("Metadata/plate_2.json", r#"{"bed_type":"cool_plate"}"#),
            ("Metadata/plate_2.gcode.md5", "ABC\n"),
        ]);
        let info = plate_info(&p).unwrap();
        assert_eq!(info.plate, 2);
        assert_eq!(info.bed_type, "cool_plate");
        assert_eq!(info.ams_mapping(), [0]);
        assert_eq!(info.gcode_md5.as_deref(), Some("ABC"));
        assert_eq!(info.printer_model, None);
    }

    #[test]
    fn a_plate_json_past_the_limit_is_not_read() {
        // 70 MB of spaces (deflated to kilobytes): not read, so the plate's
        // defaults stand in, as for a missing json.
        let big = format!("{{\"bed_type\":\"cool_plate\"{}}}", " ".repeat(70 << 20));
        let p = package(&[("Metadata/plate_1.gcode", "G28"), ("Metadata/plate_1.json", &big)]);
        assert!(p.len() < 1 << 20);
        let info = plate_info(&p).unwrap();
        assert_eq!(info.plate, 1);
        assert_ne!(info.bed_type, "cool_plate");
    }

    /// A1 G-code is not sent to an A1 mini (nor the other way round); an
    /// unknown side passes.
    #[test]
    fn refuses_another_printer_model() {
        let p = package(&[
            ("Metadata/plate_1.gcode", "G28"),
            ("Metadata/project_settings.config", r#"{"printer_model":"Bambu Lab A1"}"#),
        ]);
        let info = plate_info(&p).unwrap();
        assert_eq!(info.printer_model.as_deref(), Some("Bambu Lab A1"));
        let mut mini = crate::Printer::new("mini", "127.0.0.1", "0300AA000000000", "12345678");
        assert_eq!(mini.model_name(), Some("Bambu Lab A1 mini"));
        assert!(matches!(mini.check_package(&info), Err(Error::OtherPrinter { .. })));
        mini.model = "N2S".into();
        assert!(mini.check_package(&info).is_ok());
        let unknown = crate::Printer::new("?", "127.0.0.1", "XYZ", "12345678");
        assert!(unknown.check_package(&info).is_ok());
    }

    #[test]
    fn picks_a_plate_of_several() {
        let p = package(&[
            ("Metadata/plate_1.gcode", "G28"),
            ("Metadata/plate_1.json", r#"{"bed_type":"textured_plate"}"#),
            ("Metadata/plate_3.gcode", "G28"),
            ("Metadata/plate_3.json", r#"{"bed_type":"cool_plate","filament_ids":[0,1]}"#),
        ]);
        assert_eq!(sliced_plates(&p).unwrap(), vec![1, 3]);
        assert_eq!(plate_info(&p).unwrap().plate, 1);
        let third = plate_info_of(&p, Some(3)).unwrap();
        assert_eq!((third.plate, third.bed_type.as_str()), (3, "cool_plate"));
        assert_eq!(third.filament_ids, vec![0, 1]);
        let Err(Error::Package(why)) = plate_info_of(&p, Some(2)) else { panic!("plate 2 is not sliced") };
        assert!(why.contains("sliced: 1, 3"), "{why}");
    }

    #[test]
    fn refuses_an_unsliced_project() {
        let p = package(&[("3D/3dmodel.model", "<model/>")]);
        assert!(matches!(plate_info(&p), Err(Error::Package(_))));
        assert!(matches!(plate_info(b"nope"), Err(Error::Package(_))));
    }
}
