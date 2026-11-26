//! `nudl bridge`: a daemon on the PC that keeps the printers on the LAN
//! connected and lets clients (the CLI's `nudl remote`, the desktop app,
//! later the Android app through iroh) see and drive them, without ever
//! seeing their access codes.
//!
//! ```text
//!  clients ──frames──▶ transport ──▶ session::serve ──▶ Bridge ──▶ PrinterLink ×N ──MQTT──▶ A1
//!  (nudl remote,        local TCP      one per client     links,     one thread and one       (FTPS for
//!   app, phone)         127.0.0.1;                         check,     connection per printer    uploads)
//!                       iroh (#21)                          subscribers
//! ```
//!
//! - [`protocol`]: the versioned messages (serde JSON), [`frame`]: how they
//!   travel (length-prefixed frames, data frames for uploads).
//! - [`Bridge`]: the transport-free core. One [`link`] per saved printer
//!   (`%APPDATA%\nudl\printers.json`, re-read when it changes) holds an MQTT
//!   connection ([`nudl_send::Monitor`]), merges the A1's delta reports
//!   after a `pushall`, and reconnects with backoff (1 s doubling to 60 s)
//!   when the printer goes off or the network drops (a silent connection is
//!   given up after 60 s without even a PINGRESP).
//! - [`session::serve`]: one client over any stream's reader and writer,
//!   told who the peer is ([`Peer`]) and how to check its `hello`
//!   ([`Auth`]). A new transport is a listener that calls it: the local one
//!   ([`local`]) passes `Peer::Local` and the token of `bridge.json`; iroh
//!   (#21) will pass `Peer::Remote` with the paired device's key and
//!   `Auth::Trusted`, from a QUIC stream's halves.
//! - [`Client`]: the other end, over any reader and writer too.
//! - [`log`]: the rotating log; [`autostart`]: start at login.
//!
//! Printing through the daemon reuses `nudl_send::send` (FTPS upload, then
//! `project_file` on a short MQTT session of its own, the path proven on the
//! A1), after `nudl check`. While it runs the printer sees two MQTT clients.

pub mod autostart;
mod client;
mod daemon;
pub mod frame;
mod link;
pub mod local;
pub mod log;
pub mod protocol;
pub mod session;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

pub use client::{Client, ClientError, LocalClient, ReadTimeout};
pub use daemon::{Bridge, Checker, Config, nudl_check_summary};
pub use link::LinkTiming;
pub use local::{DEFAULT_PORT, Endpoint, LocalServer, default_endpoint_path, default_log_path};
pub use session::{Auth, Peer};

/// How [`run`] starts the daemon.
#[derive(Clone, Debug)]
pub struct RunOptions {
    pub port: u16,
    /// Also print the log on stderr (running in a console).
    pub echo: bool,
    pub log: Option<PathBuf>,
    pub endpoint: PathBuf,
    pub config: Config,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            echo: true,
            log: Some(default_log_path()),
            endpoint: default_endpoint_path(),
            config: Config::default(),
        }
    }
}

/// Runs the daemon with the local transport until it is told to stop
/// (`nudl bridge stop`, or a `shutdown` request).
///
/// # Errors
///
/// When the port is taken (another daemon is running?).
pub fn run(opts: RunOptions) -> io::Result<()> {
    let log = Arc::new(log::Log::new(opts.log.clone(), opts.echo));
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
    server.wait();
    bridge.shutdown();
    log.info("stopped");
    Ok(())
}
