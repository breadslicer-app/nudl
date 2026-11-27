//! The remote transport end to end on this PC: a daemon with an iroh
//! endpoint on 127.0.0.1 (no relay), devices that pair and connect the way
//! the phone does (`nudl_bridge::remote`), against the stand-in printer.

#[path = "../../send/tests/support/mod.rs"]
mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nudl_bridge::log::Log;
use nudl_bridge::peers::Peers;
use nudl_bridge::protocol::{ControlCommand, ErrorCode, Event, Link, PrinterInfo, Request, SessionKind};
use nudl_bridge::remote::{self, DeviceKey, PairedDaemon, RemoteClient, Ticket};
use nudl_bridge::{Bridge, ClientError, Config, LinkTiming, LocalClient, LocalServer, RemoteOptions, RemoteServer};
use nudl_send::{MonitorOptions, Printer, PrinterStore};
use support::{
    Answer as How, CODE, CameraState, FtpsState, MqttState, SERIAL, camera_server, ftps_server, mqtt_server,
};

struct Setup {
    dir: PathBuf,
    mqtt: MqttState,
    files: FtpsState,
    bridge: Bridge,
    local: Option<LocalServer>,
    remote: Option<RemoteServer>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.bridge.shutdown();
        if let Some(r) = self.remote.take() {
            r.shutdown();
        }
        drop(self.local.take());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn setup(name: &str, ttl: Duration) -> Setup {
    let dir = std::env::temp_dir().join(format!("nudl-remote-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mqtt = MqttState::new(How::Start);
    let files = FtpsState::default();
    let store = dir.join("printers.json");
    let mut p = Printer::new("A1 test", "127.0.0.1", SERIAL, CODE);
    p.ftps_port = Some(ftps_server(CODE, files.clone()));
    p.mqtt_port = Some(mqtt_server(mqtt.clone()));
    p.camera_port = Some(camera_server(CameraState::new(10)));
    let mut s = PrinterStore::default();
    s.upsert(p);
    s.save(&store).unwrap();
    let config = Config {
        store,
        store_poll: Duration::from_millis(100),
        timing: LinkTiming {
            monitor: MonitorOptions {
                timeout: Duration::from_secs(2),
                ping_every: Duration::from_millis(300),
                silence_limit: Duration::from_secs(2),
            },
            min_backoff: Duration::from_millis(50),
            max_backoff: Duration::from_millis(300),
        },
        check: |_| {
            Ok(nudl_bridge::protocol::CheckSummary {
                passes: true,
                ..Default::default()
            })
        },
        start_on_link: true,
    };
    let bridge = Bridge::start(config, Arc::new(Log::none()));
    let local = LocalServer::start(&bridge, 0, None).unwrap();
    let remote = RemoteServer::start(
        &bridge,
        RemoteOptions {
            key_path: dir.join("bridge-key"),
            peers_path: dir.join("bridge-peers.json"),
            relay: None,
            bind: Some("127.0.0.1:0".parse().unwrap()),
            name: "PC de prueba".into(),
            pairing_ttl: ttl,
        },
    )
    .unwrap();
    Setup {
        dir,
        mqtt,
        files,
        bridge,
        local: Some(local),
        remote: Some(remote),
    }
}

impl Setup {
    fn local(&self) -> LocalClient {
        let s = self.local.as_ref().unwrap();
        LocalClient::connect_tcp(s.addr(), &s.endpoint().token, "test").unwrap()
    }

    /// A pairing ticket, as `nudl bridge pair` gets it.
    fn ticket(&self, c: &mut LocalClient) -> Ticket {
        let (uri, _) = c.pairing().unwrap();
        Ticket::parse(&uri).unwrap()
    }

    /// A device paired through a fresh ticket.
    fn paired(&self, name: &str) -> (DeviceKey, PairedDaemon) {
        let mut c = self.local();
        let ticket = self.ticket(&mut c);
        let key = DeviceKey::generate();
        let daemon = remote::pair(&key, &ticket, name).unwrap();
        (key, daemon)
    }

    fn peers(&self) -> Peers {
        Peers::load(&self.dir.join("bridge-peers.json")).unwrap()
    }
}

fn online(c: &mut RemoteClient) -> PrinterInfo {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let p = c.printers().unwrap().remove(0);
        if p.link == Link::Online && p.state.is_some() {
            return p;
        }
        assert!(Instant::now() < deadline, "the printer never came online");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn refused(r: Result<impl std::fmt::Debug, ClientError>) -> String {
    match r {
        Err(ClientError::Refused(f)) => {
            assert_eq!(f.code, ErrorCode::Unauthorized, "{}", f.message);
            f.message
        }
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn pairs_connects_and_drives_the_printer() {
    let t = setup("pair", Duration::from_secs(600));
    let mut local = t.local();
    let ticket = t.ticket(&mut local);
    assert_eq!(ticket.name, "PC de prueba");
    assert!(!ticket.addrs.is_empty());
    let key = DeviceKey::generate();
    let daemon = remote::pair(&key, &ticket, "Pixel de prueba").unwrap();
    assert_eq!(daemon.name, "PC de prueba");

    // The session that asked for the ticket hears about it.
    let deadline = Instant::now() + Duration::from_secs(5);
    let device = loop {
        assert!(Instant::now() < deadline, "no paired event");
        if let Some(Event::Paired { device }) = local.next_event(Duration::from_millis(100)).unwrap() {
            break device;
        }
    };
    assert_eq!(device.name, "Pixel de prueba");
    assert_eq!(device.key, key.id());
    assert!(t.peers().contains(&key.id()));

    let mut c = remote::connect(&key, &daemon, "phone test").unwrap();
    let p = online(&mut c);
    assert_eq!(p.id, SERIAL);
    // The access code never crosses.
    assert!(!serde_json::to_string(&p).unwrap().contains(CODE));
    // Subscriptions and commands work as on the local transport.
    c.subscribe(&[]).unwrap();
    assert!(matches!(c.next_event(Duration::from_secs(5)).unwrap(), Some(Event::State { .. })));
    c.control(SERIAL, ControlCommand::Light { on: false }).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !t.mqtt.requests.lock().unwrap().iter().any(|r| r["system"]["led_mode"] == "off") {
        assert!(Instant::now() < deadline, "the light command never reached the printer");
        std::thread::sleep(Duration::from_millis(20));
    }
    // A local client sees the device connected.
    let devices = local.devices().unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices[0].connected);
    let status = local.remote_status().unwrap();
    assert!(status.enabled);
    assert_eq!(status.connected, ["Pixel de prueba"]);
    // What only this PC may do.
    for r in [Request::Shutdown, Request::Pairing, Request::Devices] {
        let err = c.request(r).unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::Forbidden), "{err}");
    }
    assert!(!t.bridge.stopped());
}

#[test]
fn refuses_an_unpaired_key() {
    let t = setup("unpaired", Duration::from_secs(600));
    let (_, daemon) = t.paired("phone");
    let stranger = DeviceKey::generate();
    let msg = refused(remote::connect(&stranger, &daemon, "stranger"));
    assert!(msg.contains("not paired"), "{msg}");
}

#[test]
fn a_ticket_works_once() {
    let t = setup("once", Duration::from_secs(600));
    let mut c = t.local();
    let ticket = t.ticket(&mut c);
    remote::pair(&DeviceKey::generate(), &ticket, "first").unwrap();
    let msg = refused(remote::pair(&DeviceKey::generate(), &ticket, "second"));
    assert!(msg.contains("no pairing code"), "{msg}");
    assert_eq!(t.peers().devices.len(), 1);
}

#[test]
fn refuses_an_expired_ticket() {
    let t = setup("expired", Duration::from_secs(1));
    let mut c = t.local();
    let mut ticket = t.ticket(&mut c);
    std::thread::sleep(Duration::from_millis(1500));
    // The device refuses it on its own...
    assert!(refused(remote::pair(&DeviceKey::generate(), &ticket, "late")).contains("expired"));
    // ...and so does the daemon when the device's clock is wrong.
    ticket.expires = u64::MAX;
    let msg = refused(remote::pair(&DeviceKey::generate(), &ticket, "late"));
    assert!(msg.contains("no pairing code"), "{msg}");
    assert!(t.peers().devices.is_empty());
}

#[test]
fn wrong_secrets_cancel_the_ticket() {
    let t = setup("wrong", Duration::from_secs(600));
    let mut c = t.local();
    let ticket = t.ticket(&mut c);
    let mut bad = ticket.clone();
    bad.secret = "0".repeat(32);
    for _ in 0..5 {
        let msg = refused(remote::pair(&DeviceKey::generate(), &bad, "guess"));
        assert!(msg.contains("wrong pairing code"), "{msg}");
    }
    // Cancelled: the right one no longer works either.
    refused(remote::pair(&DeviceKey::generate(), &ticket, "late"));
    assert!(t.peers().devices.is_empty());
}

#[test]
fn revoking_a_device_closes_it_out() {
    let t = setup("revoke", Duration::from_secs(600));
    let (key, daemon) = t.paired("Tablet");
    let (other_key, other) = t.paired("Phone");
    let mut c = remote::connect(&key, &daemon, "tablet").unwrap();
    let mut keep = remote::connect(&other_key, &other, "phone").unwrap();
    online(&mut c);
    // `nudl bridge revoke Tablet` edits the file while the daemon runs.
    let path = t.dir.join("bridge-peers.json");
    let mut peers = Peers::load(&path).unwrap();
    peers.remove("tablet").unwrap();
    peers.save(&path).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Err(e) = c.printers() {
            assert!(e.to_string().contains("removed"), "{e}");
            break;
        }
        assert!(Instant::now() < deadline, "the revoked device is still connected");
        std::thread::sleep(Duration::from_millis(100));
    }
    refused(remote::connect(&key, &daemon, "tablet"));
    // The other device is untouched.
    assert_eq!(keep.printers().unwrap().len(), 1);
}

#[test]
fn revoking_closes_the_device_while_a_window_polls_the_devices() {
    let t = setup("revoke-polled", Duration::from_secs(600));
    let (key, daemon) = t.paired("Tablet");
    let mut c = remote::connect(&key, &daemon, "tablet").unwrap();
    online(&mut c);
    // The tray's panel asks for the devices every second: its read of the
    // changed file must not keep the revoked device in.
    let mut local = t.local();
    let path = t.dir.join("bridge-peers.json");
    let mut peers = Peers::load(&path).unwrap();
    peers.remove("tablet").unwrap();
    peers.save(&path).unwrap();
    assert!(local.devices().unwrap().is_empty());
    let deadline = Instant::now() + Duration::from_secs(5);
    while c.printers().is_ok() {
        assert!(Instant::now() < deadline, "the revoked device is still connected");
        let _ = local.devices();
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn sessions_list_who_is_connected() {
    let t = setup("sessions", Duration::from_secs(600));
    let (key, daemon) = t.paired("Phone");
    let mut c = remote::connect(&key, &daemon, "nudl Android").unwrap();
    online(&mut c);
    let mut local = t.local();
    let sessions = local.sessions().unwrap();
    let mine = sessions.iter().find(|s| s.kind == SessionKind::Local).unwrap();
    assert_eq!(mine.client, "test");
    let phone = sessions.iter().find(|s| s.kind == SessionKind::Remote).unwrap();
    assert_eq!(phone.device.as_deref(), Some("Phone"));
    assert_eq!(phone.key.as_deref(), Some(key.id().as_str()));
    assert_eq!(phone.client, "nudl Android");
    // A direct path on 127.0.0.1.
    assert_eq!(phone.relayed, Some(false));
    // Only from this PC.
    let e = c.sessions().unwrap_err();
    assert_eq!(e.code(), Some(ErrorCode::Forbidden));
    // Gone once it leaves.
    drop(c);
    let deadline = Instant::now() + Duration::from_secs(5);
    while local.sessions().unwrap().iter().any(|s| s.kind == SessionKind::Remote) {
        assert!(Instant::now() < deadline, "the phone still counts as connected");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn data_frames_cross_iroh() {
    let t = setup("data", Duration::from_secs(600));
    let (key, daemon) = t.paired("phone");
    let mut c = remote::connect(&key, &daemon, "phone").unwrap();
    online(&mut c);
    // Not relayed: this is a direct path on 127.0.0.1.
    assert!(!c.transport().relayed());
    // A download (data frames, then the answer).
    let video: Vec<u8> = (0..1_500_000_u32).map(|i| (i % 251) as u8).collect();
    t.files.files.lock().unwrap().insert("timelapse/a.mp4".into(), video.clone());
    assert_eq!(c.download(SERIAL, "timelapse/a.mp4", |_| {}).unwrap(), video);
    // Camera frames.
    let (id, _) = c.camera_start(SERIAL, None).unwrap();
    let mut frames = 0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while frames < 3 {
        assert!(Instant::now() < deadline, "only {frames} camera frames");
        if let Some((of, jpeg)) = c.next_frame(Duration::from_millis(200)).unwrap() {
            assert_eq!(of, id);
            assert!(jpeg.starts_with(&[0xFF, 0xD8]));
            frames += 1;
        }
    }
    c.camera_stop(SERIAL).unwrap();
    // An upload the other way, and its print.
    let pkg = support::package("textured_plate", 300_000);
    let printed = c
        .print(SERIAL, "remote.gcode.3mf", &pkg, &Default::default(), false, |_, _, _| {})
        .unwrap();
    assert_eq!(t.files.files.lock().unwrap()["remote.gcode.3mf"], pkg);
    assert!(matches!(printed.confirmation, nudl_bridge::protocol::Confirmation::Started { .. }));
}
