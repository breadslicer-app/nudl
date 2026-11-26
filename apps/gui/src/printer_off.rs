//! Sending to the printer on Android: not here yet. The phone will reach
//! the printers through the PC's bridge (issue #24, the "Impresoras" tab),
//! not over the LAN itself, so this build has no `nudl-send`. Same API as
//! `printer.rs`, with nothing saved and every call failing.

use std::time::Duration;

/// What the printer does before printing (the send dialog's switches; set
/// by the app, read by no one here).
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub(crate) struct Before {
    pub leveling: bool,
    pub flow_calibration: bool,
    pub vibration_calibration: bool,
    pub timelapse: bool,
}

/// A saved printer (none on Android).
#[derive(Clone, Debug, Default)]
pub(crate) struct SavedPrinter {
    pub name: String,
    pub ip: String,
    pub serial: String,
    pub pins: Vec<String>,
}

/// Whether sending works in this build.
pub(crate) const AVAILABLE: bool = false;

const OFF: &str = "Enviar a la impresora desde el celular llega con la pestaña Impresoras.";

pub(crate) fn new_printer(name: &str, ip: &str, serial: &str, _access_code: &str) -> SavedPrinter {
    SavedPrinter {
        name: name.to_owned(),
        ip: ip.to_owned(),
        serial: serial.to_owned(),
        pins: Vec::new(),
    }
}

pub(crate) fn load() -> Vec<SavedPrinter> {
    Vec::new()
}

pub(crate) fn store(_printers: &[SavedPrinter]) {}

pub(crate) fn discover(_timeout: Duration) -> Result<Vec<SavedPrinter>, String> {
    Err(OFF.to_owned())
}

pub(crate) fn send(
    _printer: &SavedPrinter,
    _bytes: &[u8],
    _file_name: &str,
    _before: Before,
    _progress: &dyn Fn(f32),
) -> Result<SavedPrinter, String> {
    Err(OFF.to_owned())
}

pub(crate) fn open_in_connect(_bytes: &[u8], _stem: &str) -> String {
    OFF.to_owned()
}

pub(crate) fn status(_printer: &SavedPrinter) -> Result<String, String> {
    Err(OFF.to_owned())
}
