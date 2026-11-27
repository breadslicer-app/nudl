//! `nudl-bridge`: the bridge daemon without a console window, what
//! `nudl bridge install` runs at login. `nudl bridge` runs the same daemon
//! in a console. Logs go to `%APPDATA%\nudl\bridge.log`. Flags as
//! `nudl bridge`: `--port N`, `--relay URL|none`, `--no-remote`,
//! `--start-separately`.

// No console window (Windows); elsewhere the attribute does nothing.
#![windows_subsystem = "windows"]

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
    let mut opts = nudl_bridge::RunOptions {
        port,
        echo: false,
        ..nudl_bridge::RunOptions::default()
    };
    opts.remote = if has("--no-remote") || settings.remote == Some(false) {
        None
    } else {
        Some(nudl_bridge::RemoteOptions::from_settings(&settings))
    };
    opts.config.start_on_link = !has("--start-separately");
    // The error is in the log already.
    if nudl_bridge::run(opts).is_err() {
        std::process::exit(1);
    }
}
