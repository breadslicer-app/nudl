//! The JSON commands published to `device/<serial>/request`.

use serde_json::{Value, json};

use crate::job::JobOptions;

/// `print.project_file`: print plate `plate` of the package `file` already
/// uploaded to the SD card.
///
/// Field set as Bambu Studio's LAN print and ha-bambulab send it: the
/// `*_id` fields are `"0"` for a local print, the bed levelling flag goes
/// both as `bed_leveling` (bool) and `auto_bed_leveling` (0/1, read by newer
/// firmware), `md5` may be empty.
pub(crate) fn project_file(seq: u64, file: &str, plate: u32, bed_type: &str, md5: &str, opts: &JobOptions) -> Value {
    let url = format!("{}{}", opts.url_prefix, file);
    let name = opts.task_name.clone().unwrap_or_else(|| task_name(file));
    json!({
        "print": {
            "sequence_id": seq.to_string(),
            "command": "project_file",
            "param": format!("Metadata/plate_{plate}.gcode"),
            "project_id": "0",
            "profile_id": "0",
            "task_id": "0",
            "subtask_id": "0",
            "subtask_name": name,
            "file": file,
            "url": url,
            "md5": md5,
            "bed_type": bed_type,
            "timelapse": opts.timelapse,
            "bed_leveling": opts.bed_leveling,
            "auto_bed_leveling": i32::from(opts.bed_leveling),
            "flow_cali": opts.flow_calibration,
            "extrude_cali_flag": i32::from(opts.flow_calibration),
            "vibration_cali": opts.vibration_calibration,
            "layer_inspect": opts.layer_inspect,
            "use_ams": opts.use_ams,
            "ams_mapping": opts.ams_mapping,
        }
    })
}

/// `pushing.pushall`: ask for the whole status (the A1 then sends only what
/// changes).
pub(crate) fn pushall(seq: u64) -> Value {
    json!({ "pushing": { "sequence_id": seq.to_string(), "command": "pushall", "version": 1, "push_target": 1 } })
}

/// `print.pause`, `print.resume`, `print.stop`.
pub(crate) fn print_simple(seq: u64, command: &str) -> Value {
    json!({ "print": { "sequence_id": seq.to_string(), "command": command, "param": "" } })
}

/// The name the printer shows for the job: the file name without
/// `.gcode.3mf` / `.3mf`.
pub(crate) fn task_name(file: &str) -> String {
    let base = file.rsplit('/').next().unwrap_or(file);
    let lower = base.to_ascii_lowercase();
    for ext in [".gcode.3mf", ".3mf"] {
        if lower.ends_with(ext) {
            return base[..base.len() - ext.len()].to_owned();
        }
    }
    base.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_file_matches_the_community_payload() {
        let opts = JobOptions::default();
        let v = project_file(7, "benchy.gcode.3mf", 1, "textured_plate", "", &opts);
        let p = &v["print"];
        assert_eq!(p["command"], "project_file");
        assert_eq!(p["sequence_id"], "7");
        assert_eq!(p["param"], "Metadata/plate_1.gcode");
        assert_eq!(p["url"], "file:///sdcard/benchy.gcode.3mf");
        assert_eq!(p["subtask_name"], "benchy");
        assert_eq!(p["bed_type"], "textured_plate");
        assert_eq!(p["bed_leveling"], true);
        assert_eq!(p["auto_bed_leveling"], 1);
        // Off by default, as Bambu's A1 send dialog; flow calibration is for a new filament.
        assert_eq!(p["timelapse"], false);
        assert_eq!(p["flow_cali"], false);
        assert_eq!(p["extrude_cali_flag"], 0);
        assert_eq!(p["vibration_cali"], true);
        assert_eq!(p["use_ams"], false);
        assert_eq!(p["ams_mapping"], json!([0]));
        for id in ["project_id", "profile_id", "task_id", "subtask_id"] {
            assert_eq!(p[id], "0");
        }
    }

    #[test]
    fn pushall_is_bambu_studios() {
        assert_eq!(
            pushall(3),
            json!({"pushing": {"sequence_id": "3", "command": "pushall", "version": 1, "push_target": 1}})
        );
    }

    #[test]
    fn task_names() {
        assert_eq!(task_name("a.b.gcode.3mf"), "a.b");
        assert_eq!(task_name("dir/x.3MF"), "x");
        assert_eq!(task_name("plain"), "plain");
    }
}
