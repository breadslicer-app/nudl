//! Embeds nudl's icon in nudl.exe and nudl-bridge.exe on Windows (Explorer,
//! the bridge in Task Manager and in "Iniciar con Windows").

fn main() {
    let ico = "../../packaging/windows/nudl.ico";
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
