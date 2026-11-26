//! Sending to the printer: a thin adapter over `nudl-send` (FTPS upload and
//! the MQTT print command, LAN mode), so the app only sees what it shows.
//! The saved printers are `nudl-send`'s store, `%APPDATA%\nudl\printers.json`,
//! shared with `nudl send` on the command line.

use std::time::Duration;

use nudl_send::{GcodeState, JobOptions, PrinterStore, store};

/// What the printer does before printing (the send dialog's switches).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Before {
    pub leveling: bool,
    pub flow_calibration: bool,
    pub vibration_calibration: bool,
    pub timelapse: bool,
}

/// A printer on the LAN (its access code is never logged: `Debug` hides it).
pub(crate) type SavedPrinter = nudl_send::Printer;

/// Whether sending works in this build.
pub(crate) const AVAILABLE: bool = true;

pub(crate) fn new_printer(name: &str, ip: &str, serial: &str, access_code: &str) -> SavedPrinter {
    nudl_send::Printer::new(name, ip, serial, access_code)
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
    let opts = JobOptions {
        bed_leveling: before.leveling,
        flow_calibration: before.flow_calibration,
        vibration_calibration: before.vibration_calibration,
        timelapse: before.timelapse,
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

/// One line on what the printer is doing.
pub(crate) fn status(printer: &SavedPrinter) -> Result<String, String> {
    let s = nudl_send::status(printer, Duration::from_secs(6)).map_err(|e| e.to_string())?;
    let state = match &s.state {
        GcodeState::Idle | GcodeState::Finish | GcodeState::Init => "lista",
        GcodeState::Prepare => "preparando",
        GcodeState::Running => "imprimiendo",
        GcodeState::Pause => "en pausa",
        GcodeState::Failed => "falló la impresión",
        GcodeState::Slicing => "cortando",
        GcodeState::Offline => "desconectada",
        GcodeState::Unknown | GcodeState::Other(_) => "conectada",
    };
    let mut line = state.to_owned();
    if s.state.is_active() {
        if let Some(p) = s.percent {
            line += &format!(" {p}%");
        }
        if let Some(m) = s.remaining_minutes {
            line += &format!(" · faltan {}h {:02}m", m / 60, m % 60);
        }
    }
    if !s.hms.is_empty() {
        line += &format!(" · {} aviso(s)", s.hms.len());
    }
    Ok(line)
}
