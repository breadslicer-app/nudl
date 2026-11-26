//! The bridge's protocol: what clients ask, what the daemon answers, and the
//! events it pushes. JSON (serde) in length-prefixed frames ([`crate::frame`]).
//!
//! ```text
//! client → daemon   {"v":1,"id":7,"request":{"type":"pause","printer":"<serial>"}}
//! daemon → client   {"v":1,"response":{"id":7,"result":{"ok":{"type":"done"}}}}
//! daemon → client   {"v":1,"event":{"type":"state","printer":{...}}}
//! ```
//!
//! # Versions
//!
//! Every request carries the protocol version (`v`). The daemon answers a
//! version it does not support with [`ErrorCode::UnsupportedVersion`] and the
//! versions it does ([`Failure::supported`]), and keeps the connection: the
//! client can retry with another one. Within a version, changes are additive:
//! new optional fields (`#[serde(default)]`), new requests (an older daemon
//! answers [`ErrorCode::UnknownRequest`]), new events and error codes (older
//! clients read them as `Unknown`). Anything else is a new version.
//!
//! # Uploads
//!
//! [`Request::Print`] says how many bytes the package has; the client sends
//! them right after the request as data frames tagged with the request's id
//! (no base64, no round trip). The daemon answers once it has them all.

use serde::{Deserialize, Serialize};

/// The version this crate speaks.
pub const VERSION: u32 = 1;
/// The versions the daemon accepts.
pub const SUPPORTED: &[u32] = &[VERSION];

/// The largest package the daemon takes (the A1's files are a few MB).
pub const MAX_PACKAGE: u64 = 256 * 1024 * 1024;

/// A request, client to daemon.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    /// Protocol version.
    pub v: u32,
    /// Chosen by the client; the response carries it back.
    pub id: u64,
    pub request: Request,
}

/// What a client can ask.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Must come first. `token`: the local transport's secret (from
    /// `bridge.json`); transports that authenticate the peer themselves
    /// (iroh, #21) ignore it.
    Hello {
        client: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    /// The printers and their live state.
    ListPrinters,
    /// Push [`Event::State`] for `printers` (all when empty) from now on,
    /// starting with the current state of each.
    Subscribe {
        #[serde(default)]
        printers: Vec<String>,
    },
    Unsubscribe,
    Pause { printer: String },
    Resume { printer: String },
    Stop { printer: String },
    /// Upload and print a sliced `.gcode.3mf` of `size` bytes, sent as data
    /// frames after this request. The daemon runs `nudl check` on it and
    /// refuses a file that fails unless `force`.
    Print {
        printer: String,
        file_name: String,
        size: u64,
        #[serde(default)]
        options: PrintOptions,
        #[serde(default)]
        force: bool,
    },
    /// Full MQTT control: speed, light, fans, temperatures, axes, filament,
    /// G-code lines (#18). Not implemented yet.
    Control { printer: String, command: ControlCommand },
    /// The SD card's files (#19). Not implemented yet.
    Files { printer: String, op: FilesOp },
    /// The camera stream (#20). Not implemented yet.
    Camera { printer: String, op: CameraOp },
    /// The bed-clearing routine (#27). Not implemented yet.
    ClearBed { printer: String },
    /// Stops the daemon. Only from the local transport.
    Shutdown,
}

/// The switches of the send dialog. Missing fields take nudl's defaults
/// (leveling and vibration calibration on, flow calibration and timelapse
/// off), as `nudl send`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrintOptions {
    pub bed_leveling: bool,
    pub flow_calibration: bool,
    pub vibration_calibration: bool,
    pub timelapse: bool,
    /// The name the printer shows; default: the file name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_name: Option<String>,
}

impl Default for PrintOptions {
    fn default() -> Self {
        let d = nudl_send::JobOptions::default();
        Self {
            bed_leveling: d.bed_leveling,
            flow_calibration: d.flow_calibration,
            vibration_calibration: d.vibration_calibration,
            timelapse: d.timelapse,
            task_name: None,
        }
    }
}

impl PrintOptions {
    /// `nudl-send`'s options: these switches, everything else as `nudl send`.
    #[must_use]
    pub fn to_job_options(&self) -> nudl_send::JobOptions {
        nudl_send::JobOptions {
            bed_leveling: self.bed_leveling,
            flow_calibration: self.flow_calibration,
            vibration_calibration: self.vibration_calibration,
            timelapse: self.timelapse,
            task_name: self.task_name.clone(),
            ..nudl_send::JobOptions::default()
        }
    }
}

/// #18's commands (placeholders: the daemon answers `not_implemented`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlCommand {
    /// 1 silent, 2 standard, 3 sport, 4 ludicrous.
    Speed { level: u8 },
    Light { on: bool },
    /// One G-code line (`gcode_line`, Developer Mode).
    GcodeLine { line: String },
}

/// #19's operations (placeholders).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FilesOp {
    List {
        #[serde(default)]
        dir: String,
    },
    Delete { path: String },
    Print {
        path: String,
        #[serde(default)]
        options: PrintOptions,
    },
}

/// #20's operations (placeholders): frames will come as data frames tagged
/// with the request's id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CameraOp {
    Start,
    Stop,
}

/// A message from the daemon.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub v: u32,
    #[serde(flatten)]
    pub body: Body,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Body {
    Response(Response),
    Event(Event),
}

/// The answer to the request `id`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    pub result: Outcome,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok(Answer),
    Error(Failure),
}

/// What a request got.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Answer {
    Welcome {
        /// The daemon's version (`nudl-bridge` crate).
        daemon: String,
        protocol: u32,
        supported: Vec<u32>,
    },
    Printers { printers: Vec<PrinterInfo> },
    /// Subscribed, unsubscribed, a command sent to the printer.
    Done,
    Printed(Printed),
    #[serde(other)]
    Unknown,
}

/// Why a request failed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Failure {
    pub code: ErrorCode,
    pub message: String,
    /// With [`ErrorCode::UnsupportedVersion`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported: Vec<u32>,
    /// With [`ErrorCode::CheckFailed`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<Box<CheckSummary>>,
}

impl Failure {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            supported: Vec::new(),
            check: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The request's `v` is not one the daemon speaks.
    UnsupportedVersion,
    /// A request type this daemon does not know (a newer client).
    UnknownRequest,
    /// Not JSON, or not the fields the request needs.
    BadRequest,
    /// No `hello`, or a wrong token.
    Unauthorized,
    /// Not allowed from this transport (`shutdown` from a remote peer).
    Forbidden,
    NoSuchPrinter,
    /// The daemon has no connection to the printer right now.
    PrinterOffline,
    /// A print is running, or another upload to it is going on.
    Busy,
    /// The package fails `nudl check` (and `force` was off).
    CheckFailed,
    /// The printer refused or the transfer failed.
    PrinterError,
    /// Planned (the message says which issue).
    NotImplemented,
    #[serde(other)]
    Unknown,
}

/// A saved printer, without its access code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrinterInfo {
    /// The serial number: what requests name the printer by.
    pub id: String,
    pub name: String,
    /// Bambu's model code (`N2S` for the A1) and its name.
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub model_name: String,
    pub link: Link,
    /// The last state reported (kept while offline).
    #[serde(default)]
    pub state: Option<PrinterState>,
}

/// The daemon's connection to the printer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Link {
    Connecting,
    Online,
    /// The last error, and when the daemon tries again.
    Offline { error: String, retry_in_ms: u64 },
    #[serde(other)]
    Unknown,
}

/// What the printer is doing, from its reports (`nudl_send::Status`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrinterState {
    /// `IDLE`, `PREPARE`, `RUNNING`, `PAUSE`, `FINISH`, `FAILED`... as the
    /// printer reports it.
    pub gcode_state: String,
    /// `stg_cur` and its meaning.
    pub stage: Option<i64>,
    pub stage_name: Option<String>,
    pub percent: Option<u32>,
    pub remaining_minutes: Option<u32>,
    pub layer: Option<u32>,
    pub total_layers: Option<u32>,
    pub nozzle_temp: Option<f64>,
    pub nozzle_target: Option<f64>,
    pub bed_temp: Option<f64>,
    pub bed_target: Option<f64>,
    pub task_name: Option<String>,
    /// `0300_400C`.
    pub print_error: Option<String>,
    /// HMS codes as the wiki writes them (`0300_0100_0001_0007`).
    pub hms: Vec<String>,
    pub wifi_signal: Option<String>,
}

impl PrinterState {
    #[must_use]
    pub fn from_status(s: &nudl_send::Status) -> Self {
        let gcode_state = s
            .raw
            .get("gcode_state")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        Self {
            gcode_state,
            stage: s.stage,
            stage_name: s
                .stage
                .filter(|&st| st != -1 && st != 255)
                .map(|st| nudl_send::stage_name(st).to_owned()),
            percent: s.percent,
            remaining_minutes: s.remaining_minutes,
            layer: s.layer,
            total_layers: s.total_layers,
            nozzle_temp: s.nozzle_temp,
            nozzle_target: s.nozzle_target,
            bed_temp: s.bed_temp,
            bed_target: s.bed_target,
            task_name: s.task_name.clone(),
            print_error: s.print_error_code(),
            hms: s.hms.iter().map(nudl_send::Hms::wiki_code).collect(),
            wifi_signal: s.wifi_signal.clone(),
        }
    }

    /// Preparing, printing or paused.
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(self.gcode_state.to_ascii_uppercase().as_str(), "PREPARE" | "RUNNING" | "PAUSE")
    }
}

/// What a print request did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Printed {
    /// The path on the SD card.
    pub file: String,
    pub plate: u32,
    pub bed_type: String,
    pub confirmation: Confirmation,
    pub check: CheckSummary,
    /// Sent although the check failed.
    #[serde(default)]
    pub forced: bool,
    pub upload_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Confirmation {
    /// The printer reported the job running (`gcode_state`).
    Started { state: String },
    /// It answered `result: success`.
    Accepted,
    /// No answer in time: look at the printer (Developer Mode off?).
    Unconfirmed,
    #[serde(other)]
    Unknown,
}

/// `nudl check` on the package.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CheckSummary {
    pub passes: bool,
    pub errors: usize,
    pub warnings: usize,
    pub issues: Vec<CheckIssue>,
    /// The report as `nudl check` prints it.
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckIssue {
    /// `info`, `warning`, `ERROR`.
    pub severity: String,
    pub code: String,
    pub message: String,
}

/// Pushed after [`Request::Subscribe`], and while a print request runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// A printer's connection or state changed.
    State { printer: Box<PrinterInfo> },
    /// How far the print request `id` got.
    Progress {
        id: u64,
        stage: PrintStage,
        #[serde(default)]
        done: u64,
        #[serde(default)]
        total: u64,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrintStage {
    /// The daemon has `done` of `total` bytes from the client.
    Receiving,
    Checking,
    /// Uploading to the printer: `done` of `total` bytes.
    Uploading,
    /// Waiting for the printer to take the job.
    Starting,
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn requests_have_a_stable_shape() {
        let e = Envelope {
            v: 1,
            id: 7,
            request: Request::Pause { printer: "SN".into() },
        };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            json!({"v": 1, "id": 7, "request": {"type": "pause", "printer": "SN"}})
        );
        let print: Envelope = serde_json::from_value(json!({"v": 1, "id": 2, "request": {
            "type": "print", "printer": "SN", "file_name": "a.gcode.3mf", "size": 10,
            "options": {"timelapse": true}}}))
        .unwrap();
        let Request::Print { options, force, .. } = print.request else {
            panic!()
        };
        assert!(!force);
        assert!(options.timelapse);
        // Missing switches take nudl's defaults.
        assert!(options.bed_leveling && options.vibration_calibration && !options.flow_calibration);
    }

    #[test]
    fn messages_have_a_stable_shape() {
        let m = Message {
            v: 1,
            body: Body::Response(Response {
                id: 7,
                result: Outcome::Ok(Answer::Done),
            }),
        };
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            json!({"v": 1, "response": {"id": 7, "result": {"ok": {"type": "done"}}}})
        );
        let back: Message = serde_json::from_value(serde_json::to_value(&m).unwrap()).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn newer_messages_read_as_unknown() {
        let m: Message = serde_json::from_value(json!({"v": 1, "event": {"type": "camera_frame", "n": 3}})).unwrap();
        assert_eq!(m.body, Body::Event(Event::Unknown));
        let f: Failure = serde_json::from_value(json!({"code": "quota_exceeded", "message": "x"})).unwrap();
        assert_eq!(f.code, ErrorCode::Unknown);
        let l: Link = serde_json::from_value(json!({"status": "sleeping"})).unwrap();
        assert_eq!(l, Link::Unknown);
    }
}
