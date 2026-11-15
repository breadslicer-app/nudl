//! What the printer needs to know about a `.gcode.3mf`: which plate to
//! print and on which bed.

use std::io::{Cursor, Read as _};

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
}

/// Reads the first sliced plate of a `.gcode.3mf`.
///
/// # Errors
///
/// [`Error::Package`] when it is not a zip or holds no sliced plate.
pub fn plate_info(package: &[u8]) -> Result<PlateInfo, Error> {
    let mut zip =
        zip::ZipArchive::new(Cursor::new(package)).map_err(|e| Error::Package(format!("not a 3MF package: {e}")))?;
    let plate = zip
        .file_names()
        .filter_map(|n| n.strip_prefix("Metadata/plate_")?.strip_suffix(".gcode")?.parse::<u32>().ok())
        .min()
        .ok_or_else(|| Error::Package("no sliced plate (Metadata/plate_<n>.gcode) in it: slice it first".into()))?;
    let mut read = |name: &str| -> Option<String> {
        let mut f = zip.by_name(name).ok()?;
        let mut s = String::new();
        f.read_to_string(&mut s).ok()?;
        Some(s)
    };
    let bed_type = read(&format!("Metadata/plate_{plate}.json"))
        .and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok())
        .and_then(|v| v.get("bed_type")?.as_str().map(str::to_owned))
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| "auto".to_owned());
    let gcode_md5 = read(&format!("Metadata/plate_{plate}.gcode.md5")).map(|s| s.trim().to_owned());
    Ok(PlateInfo {
        plate,
        bed_type,
        gcode_md5,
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
        assert_eq!(info.gcode_md5.as_deref(), Some("ABC"));
    }

    #[test]
    fn refuses_an_unsliced_project() {
        let p = package(&[("3D/3dmodel.model", "<model/>")]);
        assert!(matches!(plate_info(&p), Err(Error::Package(_))));
        assert!(matches!(plate_info(b"nope"), Err(Error::Package(_))));
    }
}
