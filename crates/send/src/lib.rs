//! Sends prints to Bambu Lab printers over the LAN, the way Bambu Studio does
//! in LAN mode, without Bambu's network plugin.
//!
//! - **Upload**: FTPS with implicit TLS on port 990, user `bblp`, password
//!   the printer's LAN access code. The A1's FTP root is its SD card; the
//!   package goes there.
//! - **Start, control, status**: MQTT 3.1.1 over TLS on port 8883, same
//!   credentials, `device/<serial>/request` to send, `device/<serial>/report`
//!   to listen. The print starts with `print.project_file` pointing at
//!   `file:///sdcard/<file>` and the plate's `Metadata/plate_<n>.gcode`.
//! - **Discovery**: the printers announce themselves every few seconds with
//!   SSDP-style `NOTIFY` packets on UDP 2021 (broadcast) and 1990
//!   (multicast); [`discover`] listens for them.
//!
//! The protocol is not documented by Bambu: it comes from Bambu Studio's
//! source (printer config `ftp_folder: "sdcard/"`, bed type names, HMS code
//! format, `pushall`), the community references OpenBambuAPI and
//! ha-bambulab (payloads, the `file:///sdcard/` URL for A1/P1/X1), and
//! captured SSDP packets. See the crate's README section in CLAUDE.md.
//!
//! **The printer must allow it.** Since the January 2025 firmware, starting
//! a print from third-party software needs the printer in *LAN Only* mode
//! with *Developer Mode* on (A1: firmware 01.05.00.00 or later). The upload
//! alone works without it; `project_file` is then refused or ignored.
//! For a printer that is not in Developer Mode, [`connect`] hands the file
//! to Bambu Connect instead (one click there).
//!
//! # Certificates
//!
//! The printer's TLS certificate is self-signed (Bambu's own CA, the serial
//! as name). It is accepted on first use and its SHA-256 fingerprint is
//! returned ([`Pins`]); store it in the [`Printer`] and later connections
//! fail with [`Error::CertificateChanged`] if it changes. Signatures are
//! still checked: only the chain of trust is skipped.
//!
//! # Dependencies
//!
//! `rustls` (with `ring`) for TLS, and hand-written FTP and MQTT 3.1.1
//! clients over blocking sockets (~500 lines): the usual Rust MQTT clients
//! bring in Tokio, which nudl does not otherwise need, and only a handful of
//! packet types are used. `socket2` binds the discovery ports shared with a
//! running Bambu Studio.
//!
//! # API for the GUI
//!
//! Everything blocks: call it from a worker thread.
//!
//! - [`discover`]`(timeout)` → printers seen on the LAN ([`Found`]); turn
//!   one into a [`Printer`] with [`Found::to_printer`] and the access code
//!   the user reads on the printer's screen (Settings → WLAN on the A1).
//! - [`PrinterStore`]: the saved printers, `%APPDATA%\nudl\printers.json`
//!   ([`store::default_path`]). The access code is kept there in plain text,
//!   as Bambu Studio keeps it in its own config: it only grants LAN access.
//!   Never log it ([`Printer`]'s `Debug` hides it).
//! - [`send`]`(&printer, &package, file_name, &JobOptions, progress)` →
//!   [`Sent`]: uploads, starts the print and waits for the printer to accept
//!   it. `progress(sent, total)` is called while uploading. Save
//!   [`Sent::pins`] into the printer when they differ.
//! - [`status`]`(&printer, timeout)` → one full [`Status`].
//! - [`Monitor::connect`]: keeps the MQTT connection open; [`Monitor::latest`]
//!   / [`Monitor::wait`] give the status as it changes, and
//!   [`Monitor::pause`], [`Monitor::resume`], [`Monitor::stop`] control the
//!   print. It pings the printer and gives the connection up after
//!   [`MonitorOptions::silence_limit`] without a word ([`Monitor::connect_with`]).
//!   [`Monitor::control`] sends the device panel's commands ([`Control`]:
//!   speed, light, fans, temperatures, homing, jogging, filament, G-code) as
//!   Bambu Studio does for that printer; [`Monitor::start_print`] starts an
//!   [`upload`]ed package on the same connection ([`StartWatch`] follows it).
//! - [`sd::Sd`]: the SD card over FTPS (list, download, delete);
//!   [`prepare_sd_print`] readies a package already there for a start.
//! - [`camera::Camera`]: the LAN camera (TLS on 6000, JPEG frames).

pub mod camera;
mod commands;
pub mod connect;
mod discover;
mod ftps;
mod job;
mod mqtt;
mod package;
pub mod sd;
mod status;
pub mod store;
mod tls;

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use discover::{Found, discover, model_name};
pub use job::{
    Confirmation, Control, JobOptions, Monitor, MonitorOptions, Sent, StartWatch, Uploaded, prepare_sd_print, send,
    start, status, upload,
};
pub use package::{PlateInfo, plate_info, plate_info_of, sliced_plates};
pub use status::{GcodeState, Hms, Status, stage_name};
pub use store::PrinterStore;

/// FTPS port (implicit TLS).
pub const FTPS_PORT: u16 = 990;
/// MQTT over TLS port.
pub const MQTT_PORT: u16 = 8883;
/// The LAN user name of every Bambu printer.
pub const USER: &str = "bblp";

/// A printer on the LAN and how to reach it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Printer {
    /// What the user calls it (the name it announces by default).
    pub name: String,
    /// IPv4 address or host name.
    pub ip: String,
    /// Serial number: the MQTT topics are `device/<serial>/...`.
    pub serial: String,
    /// The 8-character LAN access code shown on the printer.
    pub access_code: String,
    /// Bambu's model code (`N2S` for the A1), when known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Fingerprints of the printer's certificates, pinned on first use.
    #[serde(default)]
    pub pins: Pins,
    /// Other ports, for tests or port forwarding (default 990).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ftps_port: Option<u16>,
    /// Other ports, for tests or port forwarding (default 8883).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mqtt_port: Option<u16>,
    /// Other ports, for tests or port forwarding (default 6000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_port: Option<u16>,
}

impl Printer {
    /// A printer with the default ports and no pinned certificate.
    #[must_use]
    pub fn new(name: &str, ip: &str, serial: &str, access_code: &str) -> Self {
        Self {
            name: name.to_owned(),
            ip: ip.to_owned(),
            serial: serial.to_owned(),
            access_code: access_code.to_owned(),
            model: String::new(),
            pins: Pins::default(),
            ftps_port: None,
            mqtt_port: None,
            camera_port: None,
        }
    }

    pub(crate) fn ftps_port(&self) -> u16 {
        self.ftps_port.unwrap_or(FTPS_PORT)
    }

    pub(crate) fn mqtt_port(&self) -> u16 {
        self.mqtt_port.unwrap_or(MQTT_PORT)
    }

    pub(crate) fn camera_port(&self) -> u16 {
        self.camera_port.unwrap_or(camera::CAMERA_PORT)
    }

    /// A bed slinger (A1, A1 mini: Bambu's `printer_arch: i3`), whose Y and
    /// Z jog the other way round from the CoreXY printers. Known from the
    /// model code or, without one, the serial (A1 `039`, A1 mini `030`).
    #[must_use]
    pub fn is_bed_slinger(&self) -> bool {
        match self.model.as_str() {
            "N2S" | "N1" => true,
            "" => self.serial.starts_with("039") || self.serial.starts_with("030"),
            _ => false,
        }
    }

    /// The printer's model (`Bambu Lab A1 mini`), from the model code or,
    /// without one, the serial (A1 `039`, A1 mini `030`); `None` when
    /// neither tells.
    #[must_use]
    pub fn model_name(&self) -> Option<&str> {
        if !self.model.is_empty() {
            return Some(model_name(&self.model));
        }
        nudl_profile::printer_for_device("", &self.serial).map(|p| p.model)
    }

    /// Whether its LAN camera is the JPEG stream nudl reads (A1, P1; the
    /// X1's is RTSP). A printer of unknown model is tried.
    #[must_use]
    pub fn jpeg_camera(&self) -> bool {
        nudl_profile::printer_for_device(&self.model, &self.serial).is_none_or(|p| p.jpeg_camera)
    }

    /// Refuses `package` when it was sliced for another printer model
    /// (its `printer_model`, e.g. A1 G-code on an A1 mini: another bed,
    /// another start G-code). Passes when either side is not known.
    ///
    /// # Errors
    ///
    /// [`Error::OtherPrinter`].
    pub fn check_package(&self, info: &PlateInfo) -> Result<(), Error> {
        match (info.printer_model.as_deref(), self.model_name()) {
            (Some(sliced), Some(printer)) if sliced != printer => Err(Error::OtherPrinter {
                sliced: sliced.to_owned(),
                printer: printer.to_owned(),
            }),
            _ => Ok(()),
        }
    }

    pub(crate) fn request_topic(&self) -> String {
        format!("device/{}/request", self.serial)
    }

    pub(crate) fn report_topic(&self) -> String {
        format!("device/{}/report", self.serial)
    }
}

/// The access code stays out of logs.
impl fmt::Debug for Printer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Printer")
            .field("name", &self.name)
            .field("ip", &self.ip)
            .field("serial", &self.serial)
            .field("access_code", &"<hidden>")
            .field("model", &self.model)
            .field("pins", &self.pins)
            .field("ftps_port", &self.ftps_port)
            .field("mqtt_port", &self.mqtt_port)
            .field("camera_port", &self.camera_port)
            .finish()
    }
}

/// SHA-256 fingerprints (lower-case hex) of the printer's TLS certificates,
/// per service. `None` until first seen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pins {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ftps: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mqtt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
}

/// Why talking to the printer failed.
#[derive(Debug)]
pub enum Error {
    /// Network or file error.
    Io(std::io::Error),
    /// TLS failed (not a certificate change).
    Tls(String),
    /// The printer's certificate is not the pinned one: another device
    /// answers at that address, or the printer was reset.
    CertificateChanged {
        service: &'static str,
        expected: String,
        found: String,
    },
    /// The printer refused the access code.
    AccessDenied,
    /// The FTP server answered with an error.
    Ftp { code: u16, message: String },
    /// The MQTT exchange went wrong.
    Mqtt(String),
    /// No answer in time; says what was being waited for.
    Timeout(&'static str),
    /// The printer refused the print (`result: fail`).
    Rejected { reason: String, code: Option<i64> },
    /// The file is not a sliced `.gcode.3mf`.
    Package(String),
    /// The package was sliced for another printer model.
    OtherPrinter { sliced: String, printer: String },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Tls(e) => write!(f, "TLS: {e}"),
            Self::CertificateChanged {
                service,
                expected,
                found,
            } => write!(
                f,
                "the printer's {service} certificate changed (expected {expected}, found {found})"
            ),
            Self::AccessDenied => write!(f, "the printer refused the access code"),
            Self::Ftp { code, message } => write!(f, "FTP error {code}: {message}"),
            Self::Mqtt(e) => write!(f, "MQTT: {e}"),
            Self::Timeout(what) => write!(f, "timed out waiting for {what}"),
            Self::Rejected { reason, code } => match code {
                Some(c) => write!(f, "the printer refused the print: {reason} (error {c})"),
                None => write!(f, "the printer refused the print: {reason}"),
            },
            Self::Package(e) => write!(f, "not a printable package: {e}"),
            Self::OtherPrinter { sliced, printer } => {
                write!(f, "this file was sliced for a {sliced}, but the printer is a {printer}: slice it for the {printer}")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Default time allowed for one network step (connect, a reply).
pub const STEP_TIMEOUT: Duration = Duration::from_secs(10);
