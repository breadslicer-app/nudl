//! Compiles the Slint interface and, for Windows, embeds nudl's icon in the
//! executable (Explorer, shortcuts, a pinned taskbar button).

fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    if let Err(e) = slint_build::compile_with_config("ui/main.slint", config) {
        panic!("slint: {e}");
    }
    windows_icon("../../packaging/windows/nudl.ico");
}

/// The icon (and the version `winresource` takes from `CARGO_PKG_*`) as a
/// Windows resource, only when building for Windows: the build script runs
/// on the host, also for Android.
fn windows_icon(ico: &str) {
    println!("cargo:rerun-if-changed={ico}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico);
    if let Err(e) = res.compile() {
        panic!("Windows resources: {e}");
    }
}
