//! Sending to the printer, behind a small adapter so the app does not
//! depend on how it is done. The LAN sender (`nudl-send`: FTPS upload and
//! the MQTT print command) plugs in here; until it does, the functions say
//! it is not available and the printers the user adds are kept in
//! `%APPDATA%\nudl\gui_printers.json`.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

/// A printer on the LAN.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SavedPrinter {
    pub(crate) name: String,
    pub(crate) ip: String,
    pub(crate) serial: String,
    /// The LAN access code shown on the printer's screen.
    pub(crate) access_code: String,
}

/// Whether sending works in this build.
pub(crate) const AVAILABLE: bool = false;

const UNAVAILABLE: &str = "el envío por LAN todavía no está disponible";

fn file() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("nudl").join("gui_printers.json"))
}

pub(crate) fn load() -> Vec<SavedPrinter> {
    let Some(text) = file().and_then(|p| std::fs::read_to_string(p).ok()) else {
        return Vec::new();
    };
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|p| {
            Some(SavedPrinter {
                name: p["name"].as_str().unwrap_or_default().to_owned(),
                ip: p["ip"].as_str()?.to_owned(),
                serial: p["serial"].as_str()?.to_owned(),
                access_code: p["access_code"].as_str()?.to_owned(),
            })
        })
        .collect()
}

pub(crate) fn store(printers: &[SavedPrinter]) {
    let Some(path) = file() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let v: Vec<Value> = printers
        .iter()
        .map(|p| json!({"name": p.name, "ip": p.ip, "serial": p.serial, "access_code": p.access_code}))
        .collect();
    let _ = std::fs::write(path, serde_json::to_string_pretty(&v).unwrap_or_default());
}

/// Printers announcing themselves on the LAN.
pub(crate) fn discover(_timeout: Duration) -> Result<Vec<SavedPrinter>, String> {
    Err(UNAVAILABLE.into())
}

/// Uploads `bytes` as `file_name` and starts the print; `progress` gets the
/// share uploaded, 0 to 1.
pub(crate) fn send(
    _printer: &SavedPrinter,
    _bytes: &[u8],
    _file_name: &str,
    _progress: &dyn Fn(f32),
) -> Result<(), String> {
    Err(UNAVAILABLE.into())
}

/// One line on what the printer is doing.
pub(crate) fn status(_printer: &SavedPrinter) -> Result<String, String> {
    Err(UNAVAILABLE.into())
}
