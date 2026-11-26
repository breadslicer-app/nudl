//! `nudl-bridge`: the bridge daemon without a console window, what
//! `nudl bridge install` runs at login. `nudl bridge` runs the same daemon
//! in a console. Logs go to `%APPDATA%\nudl\bridge.log`.

// No console window (Windows); elsewhere the attribute does nothing.
#![windows_subsystem = "windows"]

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|i| args.get(i + 1))
        .and_then(|p| p.parse().ok())
        .unwrap_or(nudl_bridge::DEFAULT_PORT);
    let opts = nudl_bridge::RunOptions {
        port,
        echo: false,
        ..nudl_bridge::RunOptions::default()
    };
    // The error is in the log already.
    if nudl_bridge::run(opts).is_err() {
        std::process::exit(1);
    }
}
