//! `nudl-bridge`: the bridge daemon without a console window, what
//! `nudl bridge install` runs at login, with its icon in the tray
//! (`nudl-tray`). `nudl bridge` runs the same daemon in a console. Logs go
//! to `%APPDATA%\nudl\bridge.log`. Flags as `nudl bridge`: `--port N`,
//! `--relay URL|none`, `--no-remote`, `--start-separately`, `--no-tray`.

// No console window (Windows); elsewhere the attribute does nothing.
#![windows_subsystem = "windows"]

use std::sync::Arc;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1));
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let port = value("--port")
        .and_then(|p| p.parse().ok())
        .unwrap_or(nudl_bridge::DEFAULT_PORT);
    let mut settings = nudl_bridge::Settings::load_default();
    if let Some(r) = value("--relay") {
        settings.relay = Some(r.clone());
    }
    let log = Arc::new(nudl_bridge::log::Log::new(Some(nudl_bridge::default_log_path()), false));
    let mut opts = nudl_bridge::RunOptions {
        port,
        echo: false,
        log_handle: Some(Arc::clone(&log)),
        ..nudl_bridge::RunOptions::default()
    };
    opts.remote = if has("--no-remote") || settings.remote == Some(false) {
        None
    } else {
        Some(nudl_bridge::RemoteOptions::from_settings(&settings))
    };
    opts.config.start_on_link = !has("--start-separately");
    // The tray runs beside the daemon, on a thread of its own: if it fails,
    // the daemon goes on without it.
    let tray = if has("--no-tray") { None } else { nudl_tray::start(log) };
    let result = nudl_bridge::run(opts);
    if let Some(t) = tray {
        t.stop();
    }
    // The error is in the log already.
    if result.is_err() {
        std::process::exit(1);
    }
}
