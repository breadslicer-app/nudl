//! One plate out of a package of several, on the client's side: what
//! [`crate::Client::print`] sends when a plate is chosen, so the printer
//! prints that plate whatever daemon receives it (one from before
//! [`crate::protocol::PrintOptions::plate`] ignores the field and prints the
//! package's first plate; a package of one plate leaves it no choice).
//!
//! The plate keeps its number (`Metadata/plate_<n>.*`), as Bambu Studio's
//! export of plate n: the other plates' files go, `slice_info.config` keeps
//! the plate's block, `model_settings.config` still lists every plate but
//! only this one with its G-code.

use std::io::{Cursor, Write as _};

/// The plates a package holds (`Metadata/plate_<n>.gcode`), in order.
#[must_use]
pub fn plates_in(package: &[u8]) -> Vec<u32> {
    let Ok(zip) = zip::ZipArchive::new(Cursor::new(package)) else { return Vec::new() };
    let mut n: Vec<u32> = zip.file_names().filter_map(plate_gcode_number).collect();
    n.sort_unstable();
    n
}

fn plate_gcode_number(name: &str) -> Option<u32> {
    name.strip_prefix("Metadata/plate_")?.strip_suffix(".gcode")?.parse().ok()
}

/// The plate a per-plate entry belongs to (`plate_3.gcode.md5`,
/// `plate_no_light_3.png`, `top_3.png`...); `None` for the package's own.
fn entry_plate(name: &str) -> Option<u32> {
    let file = name.strip_prefix("Metadata/")?;
    let rest = ["plate_no_light_", "plate_", "top_", "pick_"].iter().find_map(|p| file.strip_prefix(p))?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let tail = &rest[digits.len()..];
    let known = [".gcode", ".gcode.md5", ".json", ".png", "_small.png"];
    known.contains(&tail).then(|| digits.parse().ok()).flatten()
}

/// Package `package` with only plate `plate` (1-based) in it; the package
/// itself when it holds that plate alone.
///
/// # Errors
///
/// When it is not a zip, or holds no such plate.
pub fn single_plate(package: &[u8], plate: u32) -> Result<Vec<u8>, String> {
    let held = plates_in(package);
    if !held.contains(&plate) {
        return Err(format!("the package has no plate {plate} (it has {held:?})"));
    }
    if held.len() == 1 {
        return Ok(package.to_vec());
    }
    let mut src = zip::ZipArchive::new(Cursor::new(package)).map_err(|e| e.to_string())?;
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::with_capacity(package.len())));
    let deflate = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let names: Vec<String> = src.file_names().map(str::to_owned).collect();
    // The entries rewritten are read within nudl-zip's limits (they can
    // inflate far past what they declare); the rest is copied raw.
    let mut budget = nudl_zip::Budget::default();
    for name in names {
        if entry_plate(&name).is_some_and(|n| n != plate) {
            continue;
        }
        let rewrite: Option<fn(&str, u32) -> String> = match name.as_str() {
            "_rels/.rels" => Some(cover_rels),
            "Metadata/_rels/model_settings.config.rels" => Some(gcode_rels),
            "Metadata/slice_info.config" => Some(slice_info),
            "Metadata/model_settings.config" => Some(model_settings),
            _ => None,
        };
        match rewrite {
            Some(edit) => {
                let text = nudl_zip::text(&mut src, &name, nudl_zip::MAX_TEXT, &mut budget).map_err(|e| e.to_string())?;
                out.start_file(name.as_str(), deflate).map_err(|e| e.to_string())?;
                out.write_all(edit(&text, plate).as_bytes()).map_err(|e| e.to_string())?;
            }
            None => {
                let f = src.by_name(&name).map_err(|e| e.to_string())?;
                out.raw_copy_file(f).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(out.finish().map_err(|e| e.to_string())?.into_inner())
}

/// The cover thumbnails: plate `n`'s.
fn cover_rels(text: &str, n: u32) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("/Metadata/plate_") {
        let start = at + "/Metadata/plate_".len();
        out.push_str(&rest[..start]);
        let digits = rest[start..].chars().take_while(char::is_ascii_digit).count();
        out.push_str(&n.to_string());
        rest = &rest[start + digits..];
    }
    out.push_str(rest);
    out
}

/// `model_settings.config.rels`: plate `n`'s G-code only.
fn gcode_rels(text: &str, n: u32) -> String {
    let wanted = format!("/Metadata/plate_{n}.gcode\"");
    text.lines()
        .filter(|l| !l.contains("<Relationship ") || l.contains(&wanted))
        .map(|l| match l.find(r#"Id="rel-"#) {
            // The one relationship left is the first.
            Some(at) => {
                let id = at + r#"Id="rel-"#.len();
                let end = l[id..].find('"').map_or(l.len(), |e| id + e);
                format!("{}1{}", &l[..id], &l[end..])
            }
            None => l.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `slice_info.config`: its header and plate `n`'s block.
fn slice_info(text: &str, n: u32) -> String {
    blocks(text, |block| {
        let index = format!(r#"key="index" value="{n}""#);
        block.contains(&index)
    })
}

/// `model_settings.config`: every plate listed, the others without their
/// G-code and pictures.
fn model_settings(text: &str, n: u32) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_plate = false;
    let mut other = false;
    let mine = format!(r#"key="plater_id" value="{n}""#);
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        if t.starts_with("<plate>") {
            in_plate = true;
            other = false;
        } else if t.starts_with("</plate>") {
            in_plate = false;
        } else if in_plate && t.contains(r#"key="plater_id""#) {
            other = !t.contains(&mine);
        }
        if in_plate && other {
            if t.contains(r#"key="gcode_file""#) {
                let indent = &line[..line.len() - t.len()];
                out.push_str(indent);
                out.push_str("<metadata key=\"gcode_file\" value=\"\"/>\n");
                continue;
            }
            if ["thumbnail_file", "thumbnail_no_light_file", "top_file", "pick_file", "pattern_bbox_file"]
                .iter()
                .any(|k| t.contains(&format!(r#"key="{k}""#)))
            {
                continue;
            }
        }
        out.push_str(line);
    }
    out
}

/// `text` with only the `<plate>` blocks `keep` takes.
fn blocks(text: &str, keep: impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<plate>") {
        // From the start of its line.
        let line_start = rest[..start].rfind('\n').map_or(0, |i| i + 1);
        out.push_str(&rest[..line_start]);
        let end = rest[start..].find("</plate>").map_or(rest.len(), |e| start + e + "</plate>".len());
        let end = if rest[end..].starts_with('\n') { end + 1 } else { end };
        let block = &rest[line_start..end];
        if keep(block) {
            out.push_str(block);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A package of three plates as `merge_packages` lays it out.
    fn three() -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        let mut put = |name: &str, data: &str| {
            w.start_file(name, o).unwrap();
            w.write_all(data.as_bytes()).unwrap();
        };
        put("[Content_Types].xml", "<Types/>");
        put("_rels/.rels", r#"<Relationships><Relationship Target="/Metadata/plate_1.png" Id="rel-2"/><Relationship Target="/Metadata/plate_1_small.png" Id="rel-5"/></Relationships>"#);
        put("3D/3dmodel.model", "<model/>");
        let mut settings = String::from("<config>\n");
        let mut info = String::from("<config>\n  <header>\n  </header>\n");
        let mut rels = String::from("<Relationships>\n");
        for n in 1..=3 {
            for (f, d) in [
                (format!("Metadata/plate_{n}.gcode"), format!("; plate {n}\n")),
                (format!("Metadata/plate_{n}.gcode.md5"), "X".into()),
                (format!("Metadata/plate_{n}.json"), "{}".into()),
                (format!("Metadata/plate_{n}.png"), "png".into()),
                (format!("Metadata/plate_{n}_small.png"), "png".into()),
                (format!("Metadata/plate_no_light_{n}.png"), "png".into()),
                (format!("Metadata/top_{n}.png"), "png".into()),
                (format!("Metadata/pick_{n}.png"), "png".into()),
            ] {
                put(&f, &d);
            }
            settings.push_str(&format!(
                "  <plate>\n    <metadata key=\"plater_id\" value=\"{n}\"/>\n    <metadata key=\"gcode_file\" value=\"Metadata/plate_{n}.gcode\"/>\n    <metadata key=\"thumbnail_file\" value=\"Metadata/plate_{n}.png\"/>\n    <metadata key=\"top_file\" value=\"Metadata/top_{n}.png\"/>\n  </plate>\n"
            ));
            info.push_str(&format!("  <plate>\n    <metadata key=\"index\" value=\"{n}\"/>\n  </plate>\n"));
            rels.push_str(&format!(" <Relationship Target=\"/Metadata/plate_{n}.gcode\" Id=\"rel-{n}\" Type=\"g\"/>\n"));
        }
        settings.push_str("</config>\n");
        info.push_str("</config>\n");
        rels.push_str("</Relationships>");
        put("Metadata/project_settings.config", "{}");
        put("Metadata/model_settings.config", &settings);
        put("Metadata/slice_info.config", &info);
        put("Metadata/_rels/model_settings.config.rels", &rels);
        w.finish().unwrap().into_inner()
    }

    fn read(bytes: &[u8], name: &str) -> Option<String> {
        let mut z = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
        nudl_zip::text(&mut z, name, nudl_zip::MAX_TEXT, &mut nudl_zip::Budget::default()).ok()
    }

    #[test]
    fn a_rewritten_entry_past_the_limit_is_refused() {
        // Two plates, model_settings.config 70 MB of spaces (deflated to kilobytes).
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let deflate = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in [
            ("Metadata/plate_1.gcode", "G28".to_owned()),
            ("Metadata/plate_2.gcode", "G28".to_owned()),
            ("Metadata/model_settings.config", " ".repeat(70 << 20)),
        ] {
            w.start_file(name, deflate).unwrap();
            w.write_all(body.as_bytes()).unwrap();
        }
        let p = w.finish().unwrap().into_inner();
        assert!(p.len() < 1 << 20);
        let refused = single_plate(&p, 2).unwrap_err();
        assert!(refused.contains("model_settings.config") && refused.contains("more than"), "{refused}");
    }

    #[test]
    fn a_plate_comes_out_alone_with_its_number() {
        let p = three();
        assert_eq!(plates_in(&p), vec![1, 2, 3]);
        let two = single_plate(&p, 2).unwrap();
        assert_eq!(plates_in(&two), vec![2]);
        let z = zip::ZipArchive::new(Cursor::new(two.as_slice())).unwrap();
        let names: Vec<&str> = z.file_names().collect();
        for gone in ["Metadata/plate_1.gcode", "Metadata/top_3.png", "Metadata/plate_no_light_1.png", "Metadata/pick_3.png"] {
            assert!(!names.contains(&gone), "{gone} kept");
        }
        for kept in ["Metadata/plate_2.gcode", "Metadata/plate_2.gcode.md5", "Metadata/pick_2.png", "Metadata/project_settings.config"] {
            assert!(names.contains(&kept), "{kept} gone");
        }
        assert_eq!(read(&two, "Metadata/plate_2.gcode").as_deref(), Some("; plate 2\n"));
        let info = read(&two, "Metadata/slice_info.config").unwrap();
        assert_eq!(info.matches("<plate>").count(), 1);
        assert!(info.contains(r#"value="2""#) && info.contains("<header>"));
        let settings = read(&two, "Metadata/model_settings.config").unwrap();
        assert_eq!(settings.matches("<plate>").count(), 3, "every plate listed");
        assert!(settings.contains("Metadata/plate_2.gcode") && !settings.contains("Metadata/plate_1.gcode"));
        assert!(!settings.contains("top_1.png") && settings.contains("top_2.png"));
        let rels = read(&two, "Metadata/_rels/model_settings.config.rels").unwrap();
        assert_eq!(rels.matches("<Relationship ").count(), 1);
        assert!(rels.contains(r#"Target="/Metadata/plate_2.gcode" Id="rel-1""#), "{rels}");
        let cover = read(&two, "_rels/.rels").unwrap();
        assert!(cover.contains("/Metadata/plate_2.png") && cover.contains("/Metadata/plate_2_small.png"), "{cover}");
        assert!(single_plate(&p, 4).is_err());
        assert_eq!(single_plate(&two, 2).unwrap(), two);
    }
}
