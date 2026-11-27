//! Compiles the panel's Slint interface (Windows only, as the crate).

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // The app's style: the kit's Theme reads dark, as in nudl-gui.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    if let Err(e) = slint_build::compile_with_config("ui/panel.slint", config) {
        panic!("slint: {e}");
    }
}
