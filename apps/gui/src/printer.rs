//! Sending to the printer: a thin adapter over `nudl-send` (FTPS upload and
//! the MQTT print command, LAN mode), so the app only sees what it shows.
//! The saved printers are `nudl-send`'s store, `%APPDATA%\nudl\printers.json`,
//! shared with `nudl send` on the command line.
//!
//! When the bridge daemon runs (`nudl bridge`), status and sending go through
//! it: it already holds the printer's MQTT connection, and the A1 takes only
//! 4 LAN clients at once. Without it, the app talks to the printer directly.

use std::time::Duration;

use nudl_bridge::protocol::{ErrorCode, Link, PrintOptions, PrintStage, PrinterState};
use nudl_bridge::{ClientError, LocalClient};
use nudl_send::{GcodeState, JobOptions, PrinterStore, store};

use crate::i18n::{fill, tr};

/// What the printer does before printing (the send dialog's switches).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Before {
    pub leveling: bool,
    pub flow_calibration: bool,
    pub vibration_calibration: bool,
    pub timelapse: bool,
    /// Which plate of a package of several (1-based; `None`: its only or
    /// first one).
    pub plate: Option<u32>,
}

/// A printer on the LAN (its access code is never logged: `Debug` hides it).
pub(crate) type SavedPrinter = nudl_send::Printer;

/// Whether sending works in this build.
pub(crate) const AVAILABLE: bool = true;

pub(crate) fn new_printer(name: &str, ip: &str, serial: &str, access_code: &str) -> SavedPrinter {
    nudl_send::Printer::new(name, ip, serial, access_code)
}

/// The printer's model code (`N1`), empty when not known.
pub(crate) fn model_code(p: &SavedPrinter) -> &str {
    &p.model
}

/// The printer's model name (`Bambu Lab A1 mini`), from its code or serial.
pub(crate) fn model_name(p: &SavedPrinter) -> Option<&str> {
    p.model_name()
}

/// `p` is the printer `found` on the LAN: keeps the model it announced.
pub(crate) fn copy_model(p: &mut SavedPrinter, found: &SavedPrinter) {
    p.model.clone_from(&found.model);
}

pub(crate) fn load() -> Vec<SavedPrinter> {
    PrinterStore::load(&store::default_path())
        .map(|s| s.printers)
        .unwrap_or_default()
}

pub(crate) fn store(printers: &[SavedPrinter]) {
    let s = PrinterStore {
        printers: printers.to_vec(),
    };
    if let Err(e) = s.save(&store::default_path()) {
        eprintln!("[nudl-gui] cannot save the printers: {e}");
    }
}

/// Printers announcing themselves on the LAN, without their access code
/// (the user reads it on the printer's screen).
pub(crate) fn discover(timeout: Duration) -> Result<Vec<SavedPrinter>, String> {
    nudl_send::discover(timeout)
        .map(|found| found.iter().map(|f| f.to_printer("")).collect())
        .map_err(|e| e.to_string())
}

/// Uploads `bytes` as `file_name` and starts the print; `progress` gets the
/// share uploaded, 0 to 1. Returns the printer with the certificate pins
/// seen, to save.
pub(crate) fn send(
    printer: &SavedPrinter,
    bytes: &[u8],
    file_name: &str,
    before: Before,
    progress: &dyn Fn(f32),
) -> Result<SavedPrinter, String> {
    if let Some(sent) = send_via_bridge(printer, bytes, file_name, before, progress) {
        // The daemon keeps the certificate pins itself.
        return sent.map(|()| printer.clone());
    }
    let opts = JobOptions {
        bed_leveling: before.leveling,
        flow_calibration: before.flow_calibration,
        vibration_calibration: before.vibration_calibration,
        timelapse: before.timelapse,
        plate: before.plate,
        ..JobOptions::default()
    };
    let sent = nudl_send::send(printer, bytes, file_name, &opts, |done, total| {
        if total > 0 {
            progress((done as f64 / total as f64) as f32);
        }
    })
    .map_err(|e| e.to_string())?;
    let mut p = printer.clone();
    p.pins = sent.pins;
    Ok(p)
}

/// Through the bridge daemon; `None` when it is not running or does not
/// know the printer (then the app sends directly). The daemon runs
/// `nudl check` first and refuses a file that fails it.
fn send_via_bridge(
    printer: &SavedPrinter,
    bytes: &[u8],
    file_name: &str,
    before: Before,
    progress: &dyn Fn(f32),
) -> Option<Result<(), String>> {
    let mut client = LocalClient::connect_local("nudl-gui").ok()?;
    let options = PrintOptions {
        bed_leveling: before.leveling,
        flow_calibration: before.flow_calibration,
        vibration_calibration: before.vibration_calibration,
        timelapse: before.timelapse,
        task_name: None,
        plate: before.plate,
    };
    let res = client.print(&printer.serial, file_name, bytes, &options, false, |stage, done, total| {
        if stage == PrintStage::Uploading && total > 0 {
            progress((done as f64 / total as f64) as f32);
        }
    });
    match res {
        Ok(_) => Some(Ok(())),
        Err(e) if e.code() == Some(ErrorCode::NoSuchPrinter) => None,
        Err(ClientError::Refused(f)) if f.code == ErrorCode::CheckFailed => {
            let first = f.check.as_ref().and_then(|c| c.issues.iter().find(|i| i.severity == "ERROR"));
            Some(Err(match first {
                Some(i) => fill(tr("it fails the safety check ({}): {}"), &[&i.code, &i.message]),
                None => fill(tr("it fails the safety check: {}"), &[&f.message]),
            }))
        }
        Err(e) => Some(Err(e.to_string())),
    }
}

/// The bridge's live state; `None` when it is not running or does not
/// know the printer.
fn status_via_bridge(printer: &SavedPrinter) -> Option<Result<String, String>> {
    let mut client = LocalClient::connect_local("nudl-gui").ok()?;
    let info = client.printers().ok()?.into_iter().find(|p| p.id == printer.serial)?;
    Some(match (&info.link, &info.state) {
        (Link::Offline { error, .. }, _) => Err(error.clone()),
        (_, None) => Ok(tr("connecting").to_owned()),
        (_, Some(s)) => Ok(bridge_line(s)),
    })
}

fn bridge_line(s: &PrinterState) -> String {
    let state = match s.gcode_state.to_ascii_uppercase().as_str() {
        "IDLE" | "FINISH" | "INIT" => tr("ready"),
        "PREPARE" => tr("preparing"),
        "RUNNING" => tr("printing"),
        "PAUSE" => tr("paused"),
        "FAILED" => tr("print failed"),
        "SLICING" => tr("slicing"),
        "OFFLINE" => tr("offline"),
        _ => tr("connected"),
    };
    line(state, s.is_active(), s.percent, s.remaining_minutes, s.hms.len())
}

fn line(state: &str, active: bool, percent: Option<u32>, remaining: Option<u32>, warnings: usize) -> String {
    let mut line = state.to_owned();
    if active {
        if let Some(p) = percent {
            line += &format!(" {p}%");
        }
        if let Some(m) = remaining {
            line += &fill(tr(" · {} left"), &[&format!("{}h {:02}m", m / 60, m % 60)]);
        }
    }
    if warnings > 0 {
        line += &fill(tr(" · {} warning(s)"), &[&warnings]);
    }
    line
}

/// Opens the package in Bambu Connect, Bambu's own sender (for a printer
/// that is not in Developer Mode); the line to show.
pub(crate) fn open_in_connect(bytes: &[u8], stem: &str) -> String {
    use nudl_send::connect;
    if !connect::is_installed() {
        return fill(tr("Bambu Connect is not installed. Download it from {}"), &[&connect::DOWNLOAD_URL]);
    }
    match connect::stage(bytes, &format!("{stem}.gcode.3mf")).and_then(|p| connect::open(&p, stem)) {
        Ok(()) => tr("Opened in Bambu Connect: pick the printer and press Print there.").to_owned(),
        Err(e) => fill(tr("Could not open Bambu Connect: {}"), &[&e]),
    }
}

/// One line on what the printer is doing.
pub(crate) fn status(printer: &SavedPrinter) -> Result<String, String> {
    if let Some(line) = status_via_bridge(printer) {
        return line;
    }
    let s = nudl_send::status(printer, Duration::from_secs(6)).map_err(|e| e.to_string())?;
    let state = match &s.state {
        GcodeState::Idle | GcodeState::Finish | GcodeState::Init => tr("ready"),
        GcodeState::Prepare => tr("preparing"),
        GcodeState::Running => tr("printing"),
        GcodeState::Pause => tr("paused"),
        GcodeState::Failed => tr("print failed"),
        GcodeState::Slicing => tr("slicing"),
        GcodeState::Offline => tr("offline"),
        GcodeState::Unknown | GcodeState::Other(_) => tr("connected"),
    };
    Ok(line(state, s.state.is_active(), s.percent, s.remaining_minutes, s.hms.len()))
}
