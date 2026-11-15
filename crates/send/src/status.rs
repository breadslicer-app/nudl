//! The printer's state, from its `device/<serial>/report` messages.
//!
//! The A1 (like the P1) sends the whole state once after `pushall`, then
//! only the fields that changed; [`Status::apply`] merges each report into
//! what is known. Numbers arrive as JSON numbers or as strings, depending on
//! the field and the firmware: both are read.

use serde_json::{Map, Value};

/// `gcode_state`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GcodeState {
    Idle,
    /// Heating, levelling, calibrating before the print.
    Prepare,
    Running,
    Pause,
    Finish,
    Failed,
    Slicing,
    Init,
    Offline,
    /// Nothing reported yet.
    #[default]
    Unknown,
    /// A value this crate does not know.
    Other(String),
}

impl GcodeState {
    fn parse(s: &str) -> Self {
        match s.to_ascii_uppercase().as_str() {
            "IDLE" => Self::Idle,
            "PREPARE" => Self::Prepare,
            "RUNNING" => Self::Running,
            "PAUSE" => Self::Pause,
            "FINISH" => Self::Finish,
            "FAILED" => Self::Failed,
            "SLICING" => Self::Slicing,
            "INIT" => Self::Init,
            "OFFLINE" => Self::Offline,
            "" => Self::Unknown,
            _ => Self::Other(s.to_owned()),
        }
    }

    /// A print is on the printer (preparing, printing or paused).
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Prepare | Self::Running | Self::Pause)
    }
}

/// One Health Management System message: what the printer's screen shows
/// as a warning or error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hms {
    pub attr: u32,
    pub code: u32,
}

impl Hms {
    /// Bambu's 16-digit code, as Bambu Studio forms it
    /// (`DevHMSItem::get_long_error_code`): module, module number, part,
    /// reserved, `00`, level, message.
    #[must_use]
    pub fn long_code(&self) -> String {
        format!(
            "{:02X}{:02X}{:02X}{:02X}00{:02X}{:04X}",
            self.attr >> 24,
            (self.attr >> 16) & 0xFF,
            (self.attr >> 8) & 0xFF,
            self.attr & 0xFF,
            (self.code >> 16) & 0xFF,
            self.code & 0xFFFF
        )
    }

    /// The code as the wiki writes it: `0300_0100_0001_0007`, from `attr`
    /// and `code` as they are.
    #[must_use]
    pub fn wiki_code(&self) -> String {
        format!(
            "{:04X}_{:04X}_{:04X}_{:04X}",
            self.attr >> 16,
            self.attr & 0xFFFF,
            self.code >> 16,
            self.code & 0xFFFF
        )
    }

    /// 1 fatal, 2 serious, 3 common, 4 info.
    #[must_use]
    pub fn severity(&self) -> u32 {
        self.code >> 16
    }
}

/// What the printer is doing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub state: GcodeState,
    /// `stg_cur`: the current stage (see [`stage_name`]); -1 or 255 idle.
    pub stage: Option<i64>,
    /// 0–100.
    pub percent: Option<u32>,
    /// Minutes left.
    pub remaining_minutes: Option<u32>,
    pub layer: Option<u32>,
    pub total_layers: Option<u32>,
    pub nozzle_temp: Option<f64>,
    pub nozzle_target: Option<f64>,
    pub bed_temp: Option<f64>,
    pub bed_target: Option<f64>,
    /// The job's name and file.
    pub task_name: Option<String>,
    pub gcode_file: Option<String>,
    /// 0 when there is none.
    pub print_error: u32,
    pub hms: Vec<Hms>,
    /// Wi-Fi signal, as the printer reports it (`-61dBm`).
    pub wifi_signal: Option<String>,
    /// Everything reported so far, merged: the `print` object.
    pub raw: Value,
}

impl Status {
    /// Merges a report (the whole MQTT payload) into the status. Returns
    /// whether it carried printer state (a `print` object).
    pub fn apply(&mut self, report: &Value) -> bool {
        let Some(print) = report.get("print").and_then(Value::as_object) else {
            return false;
        };
        if !self.raw.is_object() {
            self.raw = Value::Object(Map::new());
        }
        merge(&mut self.raw, print);
        self.refresh();
        true
    }

    /// The print error as Bambu writes it (`0300_400C`), if any.
    #[must_use]
    pub fn print_error_code(&self) -> Option<String> {
        (self.print_error != 0).then(|| format!("{:04X}_{:04X}", self.print_error >> 16, self.print_error & 0xFFFF))
    }

    fn refresh(&mut self) {
        let r = &self.raw;
        self.state = r.get("gcode_state").and_then(Value::as_str).map_or(GcodeState::Unknown, GcodeState::parse);
        self.stage = int(r.get("stg_cur"));
        self.percent = uint(r.get("mc_percent"));
        self.remaining_minutes = uint(r.get("mc_remaining_time"));
        self.layer = uint(r.get("layer_num"));
        self.total_layers = uint(r.get("total_layer_num"));
        self.nozzle_temp = float(r.get("nozzle_temper"));
        self.nozzle_target = float(r.get("nozzle_target_temper"));
        self.bed_temp = float(r.get("bed_temper"));
        self.bed_target = float(r.get("bed_target_temper"));
        self.task_name = text(r.get("subtask_name"));
        self.gcode_file = text(r.get("gcode_file"));
        self.print_error = uint(r.get("print_error")).unwrap_or(0);
        self.wifi_signal = text(r.get("wifi_signal"));
        self.hms = r
            .get("hms")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|h| {
                        Some(Hms {
                            attr: uint(h.get("attr"))?,
                            code: uint(h.get("code"))?,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
}

/// Deep merge: objects key by key, everything else replaced.
fn merge(into: &mut Value, from: &Map<String, Value>) {
    let Some(obj) = into.as_object_mut() else {
        return;
    };
    for (k, v) in from {
        match (obj.get_mut(k), v) {
            (Some(existing @ Value::Object(_)), Value::Object(new)) => merge(existing, new),
            _ => {
                obj.insert(k.clone(), v.clone());
            }
        }
    }
}

fn int(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.round() as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn uint(v: Option<&Value>) -> Option<u32> {
    int(v).and_then(|i| u32::try_from(i).ok())
}

fn float(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn text(v: Option<&Value>) -> Option<String> {
    v?.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

/// What `stg_cur` means (ha-bambulab's `CURRENT_STAGE_IDS`), in English.
#[must_use]
pub fn stage_name(stage: i64) -> &'static str {
    match stage {
        -1 | 255 => "idle",
        0 => "printing",
        1 => "auto bed leveling",
        2 => "heatbed preheating",
        3 => "vibration compensation",
        4 => "changing filament",
        5 => "M400 pause",
        6 => "paused: filament runout",
        7 => "heating hotend",
        8 => "calibrating extrusion",
        9 => "scanning bed surface",
        10 => "inspecting first layer",
        11 => "identifying build plate",
        12 | 18 => "calibrating micro lidar",
        13 => "homing toolhead",
        14 => "cleaning nozzle tip",
        15 => "checking extruder temperature",
        16 => "paused by the user",
        17 => "paused: front cover falling",
        19 => "calibrating extrusion flow",
        20 => "paused: nozzle temperature malfunction",
        21 => "paused: heatbed temperature malfunction",
        22 => "unloading filament",
        23 => "paused: skipped step",
        24 => "loading filament",
        25 => "calibrating motor noise",
        26 => "paused: AMS lost",
        27 => "paused: low heat-break fan speed",
        28 => "paused: chamber temperature error",
        29 => "cooling chamber",
        30 => "paused by G-code",
        31 => "motor noise showoff",
        32 => "paused: nozzle filament covered",
        33 => "paused: cutter error",
        34 => "paused: first layer error",
        35 => "paused: nozzle clog",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn merges_partial_reports() {
        let mut s = Status::default();
        assert!(s.apply(&json!({"print": {
            "command": "push_status", "gcode_state": "RUNNING", "mc_percent": 12,
            "mc_remaining_time": 40, "layer_num": 30, "total_layer_num": 240,
            "nozzle_temper": 219.8, "nozzle_target_temper": 220, "bed_temper": "65.0",
            "bed_target_temper": 65, "subtask_name": "benchy", "print_error": 0,
            "hms": [{"attr": 0x0300_0100, "code": 0x0001_0007}], "stg_cur": 0,
            "upgrade_state": {"status": "IDLE", "progress": "0"}
        }})));
        assert_eq!(s.state, GcodeState::Running);
        assert_eq!(s.bed_temp, Some(65.0));
        // A delta: only what changed.
        assert!(s.apply(&json!({"print": {"command": "push_status", "mc_percent": "13", "layer_num": 31,
            "upgrade_state": {"progress": "5"}}})));
        assert_eq!(s.percent, Some(13));
        assert_eq!(s.layer, Some(31));
        assert_eq!(s.total_layers, Some(240));
        assert_eq!(s.nozzle_target, Some(220.0));
        assert_eq!(s.raw["upgrade_state"]["status"], "IDLE");
        assert_eq!(s.raw["upgrade_state"]["progress"], "5");
        assert_eq!(s.hms.len(), 1);
        assert_eq!(s.hms[0].wiki_code(), "0300_0100_0001_0007");
        assert_eq!(s.hms[0].long_code(), "0300010000010007");
        assert_eq!(s.hms[0].severity(), 1);
        assert!(!s.apply(&json!({"info": {"command": "get_version"}})));
    }

    #[test]
    fn print_error_code() {
        let mut s = Status::default();
        s.apply(&json!({"print": {"print_error": 50_348_044}}));
        assert_eq!(s.print_error_code().as_deref(), Some("0300_400C"));
        assert_eq!(stage_name(255), "idle");
    }
}
