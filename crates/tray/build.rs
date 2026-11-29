//! Compiles the panel's Slint interface (Windows only, as the crate).

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // The app's style: the kit's Theme reads dark, as in nudl-gui.
    // Translations of the `@tr()` texts (`translations/<lang>/LC_MESSAGES/nudl-tray.po`).
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into())
        .with_bundled_translations("translations")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    if let Err(e) = slint_build::compile_with_config("ui/panel.slint", config) {
        panic!("slint: {e}");
    }
}
