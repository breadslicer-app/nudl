//! Compiles the Slint interface.

fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    if let Err(e) = slint_build::compile_with_config("ui/main.slint", config) {
        panic!("slint: {e}");
    }
}
