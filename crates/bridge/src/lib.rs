//! `nudl bridge`: a daemon on the PC that keeps the printers on the LAN
//! connected and lets clients (the CLI's `nudl remote`, the desktop app,
//! the Android app through iroh) see and drive them, without ever seeing
//! their access codes.
//!
//! ```text
//!  clients ──frames──▶ transport ──▶ session::serve ──▶ Bridge ──▶ PrinterLink ×N ──MQTT──▶ A1
//!  (nudl remote,        local TCP      one per client     links,     one thread and one       (FTPS for
//!   app, phone)         127.0.0.1;     stream             check,     connection per printer    files,
//!                       iroh QUIC                         subscribers                          camera)
//! ```
//!
//! - [`protocol`]: the versioned messages (serde JSON), [`frame`]: how they
//!   travel (length-prefixed frames, data frames for uploads, downloads and
//!   camera frames).
//! - [`Bridge`]: the transport-free core. One link per saved printer
//!   (`%APPDATA%\nudl\printers.json`, re-read when it changes) holds an MQTT
//!   connection ([`nudl_send::Monitor`]), merges the A1's delta reports
//!   after a `pushall`, sends every command (#18) and starts prints over
//!   it, and reconnects with backoff (1 s doubling to 60 s) when the printer
//!   goes off or the network drops (a silent connection is given up after
//!   60 s without even a PINGRESP).
//! - [`session::serve`]: one client over any stream's reader and writer,
//!   told who the peer is ([`Peer`]) and how to check its `hello`
//!   ([`Auth`]). A transport is a listener that calls it: the local one
//!   ([`local`]) passes `Peer::Local` and the token of `bridge.json`; the
//!   remote one ([`remote`], iroh) passes `Peer::Remote` with the paired
//!   device's key and `Auth::Trusted`, from a QUIC stream's halves.
//! - [`Client`]: the other end, over any reader and writer too
//!   ([`remote::connect`] gives one over iroh).
//! - [`log`]: the rotating log; [`autostart`]: start at login;
//!   [`pairing`]: pairing a phone from this PC's windows (the app, the tray).
//!
//! # Features
//!
//! Without features: [`protocol`], [`frame`] and [`Client`]. `remote`: the
//! iroh client and pairing ([`remote`]), what the Android app needs (it
//! builds for `aarch64-linux-android`). `daemon` (default): the daemon.

#[cfg(feature = "daemon")]
pub mod autostart;
#[cfg(feature = "daemon")]
mod camera;
mod client;
pub mod plate;
#[cfg(feature = "daemon")]
mod daemon;
pub mod frame;
#[cfg(feature = "daemon")]
mod link;
#[cfg(feature = "daemon")]
pub mod local;
#[cfg(feature = "daemon")]
pub mod log;
#[cfg(feature = "daemon")]
pub mod pairing;
#[cfg(feature = "daemon")]
pub mod peers;
pub mod protocol;
#[cfg(feature = "daemon")]
pub mod qr;
#[cfg(feature = "remote")]
pub mod remote;
#[cfg(feature = "daemon")]
pub mod secret_file;
#[cfg(feature = "daemon")]
pub mod session;

#[cfg(feature = "daemon")]
use std::io;
#[cfg(feature = "daemon")]
use std::path::PathBuf;
#[cfg(feature = "daemon")]
use std::sync::Arc;

pub use client::{Client, ClientError, LocalClient, ReadTimeout};
#[cfg(feature = "daemon")]
pub use camera::RELAY_MAX_FPS;
#[cfg(feature = "daemon")]
pub use daemon::{Bridge, Checker, Config, nudl_check_summary};
#[cfg(feature = "daemon")]
pub use link::LinkTiming;
#[cfg(feature = "daemon")]
pub use local::{DEFAULT_PORT, Endpoint, LocalServer, default_endpoint_path, default_log_path, nudl_dir};
#[cfg(feature = "daemon")]
pub use remote::server::{RemoteOptions, RemoteServer, Settings};
#[cfg(feature = "daemon")]
pub use session::{Auth, Peer};

/// How [`run`] starts the daemon.
#[cfg(feature = "daemon")]
#[derive(Clone, Debug)]
pub struct RunOptions {
    pub port: u16,
    /// Also print the log on stderr (running in a console).
    pub echo: bool,
    pub log: Option<PathBuf>,
    /// A log already open (the tray writes to it too); `log` and `echo`
    /// are then ignored.
    pub log_handle: Option<Arc<log::Log>>,
    pub endpoint: PathBuf,
    pub config: Config,
    /// The remote transport (iroh); `None`: local only.
    pub remote: Option<RemoteOptions>,
}

#[cfg(feature = "daemon")]
impl Default for RunOptions {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            echo: true,
            log: Some(default_log_path()),
            log_handle: None,
            endpoint: default_endpoint_path(),
            config: Config::default(),
            remote: Some(RemoteOptions::from_settings(&Settings::load_default())),
        }
    }
}

/// Runs the daemon with the local transport (and the remote one, unless
/// off) until it is told to stop (`nudl bridge stop`, or a `shutdown`
/// request).
///
/// # Errors
///
/// When the port is taken (another daemon is running?).
#[cfg(feature = "daemon")]
pub fn run(opts: RunOptions) -> io::Result<()> {
    let log = opts
        .log_handle
        .clone()
        .unwrap_or_else(|| Arc::new(log::Log::new(opts.log.clone(), opts.echo)));
    log.info(&format!("nudl bridge {} starting (protocol {})", env!("CARGO_PKG_VERSION"), protocol::VERSION));
    let bridge = Bridge::start(opts.config, Arc::clone(&log));
    let server = match LocalServer::start(&bridge, opts.port, Some(opts.endpoint)) {
        Ok(s) => s,
        Err(e) => {
            bridge.shutdown();
            let msg = if e.kind() == io::ErrorKind::AddrInUse {
                format!("port {} is taken: is the bridge already running?", opts.port)
            } else {
                e.to_string()
            };
            log.warn(&msg);
            return Err(io::Error::new(e.kind(), msg));
        }
    };
    // The remote side failing (no network, a bad relay URL) leaves the
    // daemon running locally: `nudl bridge status` says why.
    let remote = opts.remote.and_then(|r| match RemoteServer::start(&bridge, r) {
        Ok(s) => Some(s),
        Err(e) => {
            log.warn(&format!("remote access is off: {e}"));
            bridge.set_remote_error(e.to_string());
            None
        }
    });
    server.wait();
    bridge.shutdown();
    if let Some(r) = remote {
        r.shutdown();
    }
    log.info("stopped");
    Ok(())
}
