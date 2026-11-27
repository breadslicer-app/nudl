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

/// `print.gcode_line` (Bambu Studio's `publish_gcode`): one or more lines,
/// each ending in `\n`.
pub(crate) fn gcode_line(seq: u64, gcode: &str) -> Value {
    let mut text = gcode.replace("\r\n", "\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    json!({ "print": { "command": "gcode_line", "param": text, "sequence_id": seq.to_string() } })
}

/// `print.print_speed` (`command_set_printing_speed`): 1 silent, 2 standard,
/// 3 sport, 4 ludicrous.
pub(crate) fn print_speed(seq: u64, level: u8) -> Value {
    json!({ "print": { "command": "print_speed", "sequence_id": seq.to_string(), "param": level.to_string() } })
}

/// `system.ledctrl` for one light node (`DevLamp::command_set_chamber_light`,
/// with its default timings).
pub(crate) fn ledctrl(seq: u64, node: &str, on: bool) -> Value {
    json!({ "system": {
        "command": "ledctrl",
        "led_node": node,
        "sequence_id": seq.to_string(),
        "led_mode": if on { "on" } else { "off" },
        "led_on_time": 500,
        "led_off_time": 500,
        "loop_times": 1,
        "interval_time": 1000,
    } })
}

/// The fan G-code of `DevFan::command_control_fan` (old protocol, the A1's):
/// `fan` 1 part, 2 aux, 3 chamber; `percent` 0–100 → S0–255.
pub(crate) fn fan_gcode(fan: u8, percent: u8) -> String {
    let s = u32::from(percent.min(100)) * 255 / 100;
    format!("M106 P{fan} S{s} \n")
}

/// `print.set_bed_temp` (`command_set_bed`, printers that say so in `fun`).
pub(crate) fn set_bed_temp(seq: u64, temp: u16) -> Value {
    json!({ "print": { "command": "set_bed_temp", "temp": temp, "sequence_id": seq.to_string() } })
}

/// `print.back_to_center` (`DevAxis::Ctrl_GoHome` on printers with MQTT
/// homing).
pub(crate) fn back_to_center(seq: u64) -> Value {
    json!({ "print": { "command": "back_to_center", "sequence_id": seq.to_string() } })
}

/// `print.xyz_ctrl` (`DevAxis::Ctrl_Axis` on printers with MQTT axis
/// control): one step of 1 mm (`mode` 0) or 10 mm (1).
pub(crate) fn xyz_ctrl(seq: u64, axis: char, dir: i32, ten: bool) -> Value {
    json!({ "print": {
        "command": "xyz_ctrl",
        "axis": axis.to_string(),
        "dir": dir,
        "mode": i32::from(ten),
        "sequence_id": seq.to_string(),
    } })
}

/// The jog G-code of `DevAxis::Ctrl_Axis` (`value` already signed for the
/// printer's arch): soft limits off for the move, relative, then restored.
pub(crate) fn jog_gcode(axis: char, value: f64, speed: u32) -> String {
    if axis == 'E' {
        format!("M83 \nG0 E{value:.1} F{speed}\n")
    } else {
        format!("M211 S \nM211 X1 Y1 Z1\nM1002 push_ref_mode\nG91 \nG1 {axis}{value:.1} F{speed}\nM1002 pop_ref_mode\nM211 R\n")
    }
}

/// `print.ams_change_filament` (`command_ams_change_filament`). `load`
/// from `ams_id` (0–3, or 254 for the external spool) and `slot_id`;
/// unload: `ams_id` the AMS it came from (255 for the external spool).
pub(crate) fn ams_change_filament(seq: u64, load: bool, ams_id: u32, slot_id: u32, old_temp: i32, new_temp: i32) -> Value {
    let tray_id = if ams_id < 16 { ams_id * 4 + slot_id } else { 0 };
    let (target, slot) = if load {
        (if tray_id == 0 { ams_id } else { tray_id }, slot_id)
    } else {
        (255, 255)
    };
    json!({ "print": {
        "command": "ams_change_filament",
        "sequence_id": seq.to_string(),
        "curr_temp": old_temp,
        "tar_temp": new_temp,
        "ams_id": ams_id,
        "target": target,
        "slot_id": slot,
    } })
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
    fn control_payloads_are_bambu_studios() {
        assert_eq!(fan_gcode(1, 100), "M106 P1 S255 \n");
        assert_eq!(fan_gcode(1, 50), "M106 P1 S127 \n");
        assert_eq!(
            jog_gcode('Y', -10.0, 3000),
            "M211 S \nM211 X1 Y1 Z1\nM1002 push_ref_mode\nG91 \nG1 Y-10.0 F3000\nM1002 pop_ref_mode\nM211 R\n"
        );
        assert_eq!(jog_gcode('E', 10.0, 900), "M83 \nG0 E10.0 F900\n");
        assert_eq!(gcode_line(1, "G28")["print"]["param"], "G28\n");
        assert_eq!(print_speed(4, 2)["print"]["param"], "2");
        let l = ledctrl(5, "chamber_light", true);
        assert_eq!(l["system"]["led_mode"], "on");
        assert_eq!(l["system"]["command"], "ledctrl");
        // External spool on the A1: load from 254 slot 0, unload from 255.
        let load = ams_change_filament(6, true, 254, 0, -1, 220);
        assert_eq!((load["print"]["target"].clone(), load["print"]["slot_id"].clone()), (json!(254), json!(0)));
        let unload = ams_change_filament(7, false, 255, 255, -1, -1);
        assert_eq!((unload["print"]["target"].clone(), unload["print"]["slot_id"].clone()), (json!(255), json!(255)));
        let ams = ams_change_filament(8, true, 1, 2, 200, 220);
        assert_eq!(ams["print"]["target"], 6);
    }

    #[test]
    fn task_names() {
        assert_eq!(task_name("a.b.gcode.3mf"), "a.b");
        assert_eq!(task_name("dir/x.3MF"), "x");
        assert_eq!(task_name("plain"), "plain");
    }
}
