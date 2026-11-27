//! A bridge daemon against the stand-in printer of `crates/send/tests/support`
//! (its FTPS, MQTT and camera servers on 127.0.0.1), with the remote
//! transport on (no relay), to try a client end to end without touching a
//! real printer: the phone layout's send (`nudl-gui --phone --pair <ticket>`),
//! `nudl remote`. Its files live in a temp folder; what the printer gets
//! stays in memory and is logged. Prints a pairing ticket of this stand-in
//! and runs until killed.
//!
//! ```text
//! cargo run -p nudl-bridge --example standin_bridge
//! ```

#[path = "../../send/tests/support/mod.rs"]
#[allow(dead_code, unreachable_pub, missing_debug_implementations, clippy::all)]
mod support;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use nudl_bridge::log::Log;
use nudl_bridge::{Bridge, Config, LocalClient, LocalServer, RemoteOptions, RemoteServer};
use nudl_send::{Printer, PrinterStore};
use support::{Answer, CODE, CameraState, FtpsState, MqttState, SERIAL, camera_server, ftps_server, mqtt_server};

fn main() {
    let dir = std::env::temp_dir().join(format!("nudl-standin-bridge-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a temp folder");
    let files = FtpsState::default();
    let mut p = Printer::new("A1 de prueba", "127.0.0.1", SERIAL, CODE);
    p.ftps_port = Some(ftps_server(CODE, files.clone()));
    p.mqtt_port = Some(mqtt_server(MqttState::new(Answer::Start)));
    p.camera_port = Some(camera_server(CameraState::new(2)));
    let store = dir.join("printers.json");
    let mut s = PrinterStore::default();
    s.upsert(p);
    s.save(&store).expect("printers.json");
    // `nudl check` runs as on the real daemon: a package that fails it is
    // refused (the client's Spanish refusal can be seen).
    let config = Config {
        store,
        ..Config::default()
    };
    let bridge = Bridge::start(config, Arc::new(Log::new(None, true)));
    let local = LocalServer::start(&bridge, 0, None).expect("the local transport");
    let _remote = RemoteServer::start(
        &bridge,
        RemoteOptions {
            key_path: dir.join("bridge-key"),
            peers_path: dir.join("bridge-peers.json"),
            relay: None,
            bind: Some("127.0.0.1:0".parse().expect("an address")),
            name: "PC de prueba".into(),
            pairing_ttl: Duration::from_secs(600),
        },
    )
    .expect("the remote transport");
    let mut c = LocalClient::connect_tcp(local.addr(), &local.endpoint().token, "standin").expect("hello");
    let (ticket, _) = c.pairing().expect("a ticket");
    // A ticket of this stand-in only: printing it is the point.
    println!("{ticket}");
    eprintln!("stand-in printer {SERIAL}; folder {}", dir.display());
    let mut seen = BTreeSet::new();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let names: Vec<(String, usize)> = files
            .files
            .lock()
            .map(|f| f.iter().map(|(k, v)| (k.clone(), v.len())).collect())
            .unwrap_or_default();
        for (name, size) in names {
            if seen.insert(name.clone()) {
                eprintln!("the printer got {name} ({size} bytes)");
            }
        }
    }
}
