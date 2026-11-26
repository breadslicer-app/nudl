//! The daemon end to end against the stand-in printer of `nudl-send`'s tests
//! (`crates/send/tests/support`): state from deltas, reconnection, commands,
//! uploads through the API, the check, protocol versions.

#[path = "../../send/tests/support/mod.rs"]
mod support;

use std::io::Write as _;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nudl_bridge::frame::{self, Frame, FrameReader, Next};
use nudl_bridge::log::Log;
use nudl_bridge::protocol::{
    CheckSummary, Confirmation, ControlCommand, ErrorCode, Event, Link, PrintOptions, PrintStage,
    PrinterInfo, Request,
};
use nudl_bridge::{Bridge, ClientError, Config, LinkTiming, LocalClient, LocalServer};
use nudl_send::{MonitorOptions, Printer, PrinterStore};
use serde_json::{Value, json};
use support::{Answer as How, CODE, FtpsState, MqttState, SERIAL, ftps_server, mqtt_server, package};

struct Setup {
    dir: PathBuf,
    mqtt: MqttState,
    files: FtpsState,
    bridge: Bridge,
    server: Option<LocalServer>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.bridge.shutdown();
        drop(self.server.take());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn passes(_: &[u8]) -> Result<CheckSummary, String> {
    Ok(CheckSummary {
        passes: true,
        ..CheckSummary::default()
    })
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nudl-bridge-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn save_printer(store: &std::path::Path, ftps: u16, mqtt: u16) {
    let mut p = Printer::new("A1 test", "127.0.0.1", SERIAL, CODE);
    p.ftps_port = Some(ftps);
    p.mqtt_port = Some(mqtt);
    let mut s = PrinterStore::default();
    s.upsert(p);
    s.save(store).unwrap();
}

fn setup_with(name: &str, check: nudl_bridge::Checker, with_printer: bool) -> Setup {
    let dir = temp_dir(name);
    let mqtt = MqttState::new(How::Start);
    let files = FtpsState::default();
    let store = dir.join("printers.json");
    if with_printer {
        save_printer(&store, ftps_server(CODE, files.clone()), mqtt_server(mqtt.clone()));
    }
    let config = Config {
        store,
        store_poll: Duration::from_millis(100),
        timing: LinkTiming {
            monitor: MonitorOptions {
                timeout: Duration::from_secs(2),
                ping_every: Duration::from_millis(150),
                silence_limit: Duration::from_millis(800),
            },
            min_backoff: Duration::from_millis(50),
            max_backoff: Duration::from_millis(300),
        },
        check,
    };
    let bridge = Bridge::start(config, Arc::new(Log::none()));
    let server = LocalServer::start(&bridge, 0, None).unwrap();
    Setup {
        dir,
        mqtt,
        files,
        bridge,
        server: Some(server),
    }
}

fn setup(name: &str) -> Setup {
    setup_with(name, nudl_bridge::nudl_check_summary, true)
}

impl Setup {
    fn client(&self) -> LocalClient {
        let s = self.server.as_ref().unwrap();
        LocalClient::connect_tcp(s.addr(), &s.endpoint().token, "test").unwrap()
    }
}

/// Waits for a state event that satisfies `want`.
fn wait_for(c: &mut LocalClient, what: &str, want: impl Fn(&PrinterInfo) -> bool) -> PrinterInfo {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(Event::State { printer }) = c.next_event(Duration::from_millis(200)).unwrap()
            && want(&printer)
        {
            return *printer;
        }
    }
    panic!("no state event: {what}");
}

fn online_idle(p: &PrinterInfo) -> bool {
    p.link == Link::Online && p.state.as_ref().is_some_and(|s| s.gcode_state == "IDLE")
}

#[test]
fn tracks_the_state_from_deltas() {
    let t = setup("deltas");
    let mut c = t.client();
    c.subscribe(&[]).unwrap();
    let first = wait_for(&mut c, "online after pushall", online_idle);
    assert_eq!(first.id, SERIAL);
    assert_eq!(first.name, "A1 test");
    assert_eq!(first.state.as_ref().unwrap().total_layers, Some(240));

    t.mqtt.control.push(json!({"print": {"command": "push_status", "bed_temper": 55.5}}));
    let p = wait_for(&mut c, "bed at 55.5", |p| p.state.as_ref().unwrap().bed_temp == Some(55.5));
    // A delta keeps what it does not mention.
    let s = p.state.unwrap();
    assert_eq!(s.total_layers, Some(240));
    assert_eq!(s.nozzle_target, Some(220.0));
    assert_eq!(s.gcode_state, "IDLE");

    t.mqtt.control.push(json!({"print": {"gcode_state": "RUNNING", "mc_percent": "10", "layer_num": 3,
        "stg_cur": 0, "hms": [{"attr": 0x0300_0100, "code": 0x0001_0007}]}}));
    let p = wait_for(&mut c, "running", |p| p.state.as_ref().unwrap().gcode_state == "RUNNING");
    let s = p.state.unwrap();
    assert_eq!((s.percent, s.layer), (Some(10), Some(3)));
    assert_eq!(s.stage_name.as_deref(), Some("printing"));
    assert_eq!(s.hms, ["0300_0100_0001_0007"]);

    // A new client sees the same state without subscribing.
    let printers = t.client().printers().unwrap();
    assert_eq!(printers[0].state.as_ref().unwrap().gcode_state, "RUNNING");
    // The access code never reaches a client.
    let json = serde_json::to_string(&printers).unwrap();
    assert!(!json.contains(CODE), "{json}");
    // One MQTT connection for any number of clients.
    assert_eq!(t.mqtt.control.connects(), 1);
}

#[test]
fn reconnects_when_the_printer_comes_back() {
    let t = setup("reconnect");
    let mut c = t.client();
    c.subscribe(&[SERIAL.to_owned()]).unwrap();
    wait_for(&mut c, "online", online_idle);

    t.mqtt.control.set_offline(true);
    let off = wait_for(&mut c, "offline", |p| matches!(p.link, Link::Offline { .. }));
    // The last state is kept while offline.
    assert_eq!(off.state.unwrap().gcode_state, "IDLE");
    // Several failed attempts, with backoff.
    std::thread::sleep(Duration::from_millis(600));
    assert!(matches!(c.pause(SERIAL), Err(ClientError::Refused(f)) if f.code == ErrorCode::PrinterOffline));

    t.mqtt.control.set_offline(false);
    wait_for(&mut c, "online again", online_idle);
    assert_eq!(t.mqtt.control.connects(), 2);
    // pushall again after reconnecting.
    let reqs = t.mqtt.requests.lock().unwrap();
    assert_eq!(reqs.iter().filter(|r| r["pushing"]["command"] == "pushall").count(), 2);
}

#[test]
fn notices_a_silent_printer_and_reconnects() {
    let t = setup("silent");
    let mut c = t.client();
    c.subscribe(&[]).unwrap();
    wait_for(&mut c, "online", online_idle);
    // A Wi-Fi drop: the connection stays open, nothing answers.
    t.mqtt.control.set_silent(true);
    let off = wait_for(&mut c, "offline", |p| matches!(p.link, Link::Offline { .. }));
    let Link::Offline { error, .. } = off.link else { unreachable!() };
    assert!(error.contains("stopped answering"), "{error}");
    t.mqtt.control.set_silent(false);
    wait_for(&mut c, "online again", |p| p.link == Link::Online);
}

#[test]
fn pauses_resumes_and_stops() {
    let t = setup("commands");
    let mut c = t.client();
    c.subscribe(&[]).unwrap();
    wait_for(&mut c, "online", online_idle);
    c.pause(SERIAL).unwrap();
    wait_for(&mut c, "paused", |p| p.state.as_ref().unwrap().gcode_state == "PAUSE");
    c.resume("a1 TEST").unwrap(); // by name too
    wait_for(&mut c, "running", |p| p.state.as_ref().unwrap().gcode_state == "RUNNING");
    c.stop(SERIAL).unwrap();
    let p = wait_for(&mut c, "stopped", |p| p.state.as_ref().unwrap().gcode_state == "FAILED");
    assert_eq!(p.state.unwrap().print_error.as_deref(), Some("0300_400C"));
    let names: Vec<String> = t
        .mqtt
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter_map(|r| r["print"]["command"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(names, ["pause", "resume", "stop"]);
    assert!(matches!(c.pause("nope"), Err(ClientError::Refused(f)) if f.code == ErrorCode::NoSuchPrinter));
}

#[test]
fn uploads_and_prints_through_the_api() {
    let t = setup_with("print", passes, true);
    let mut c = t.client();
    wait_until_online(&mut c);
    let pkg = package("cool_plate", 600_000);
    let opts = PrintOptions {
        timelapse: true,
        bed_leveling: false,
        ..PrintOptions::default()
    };
    let mut stages = Vec::new();
    let printed = c
        .print(SERIAL, "Mi Barco.gcode.3mf", &pkg, &opts, false, |stage, done, total| {
            stages.push((stage, done, total));
        })
        .unwrap();
    assert_eq!(printed.file, "Mi_Barco.gcode.3mf");
    assert_eq!(printed.bed_type, "cool_plate");
    assert_eq!(printed.confirmation, Confirmation::Started { state: "PREPARE".into() });
    assert!(!printed.forced);
    assert_eq!(t.files.files.lock().unwrap()["Mi_Barco.gcode.3mf"], pkg);
    // The options reach the printer.
    let reqs = t.mqtt.requests.lock().unwrap();
    let pf = reqs.iter().find(|r| r["print"]["command"] == "project_file").unwrap();
    assert_eq!(pf["print"]["timelapse"], true);
    assert_eq!(pf["print"]["bed_leveling"], false);
    assert_eq!(pf["print"]["vibration_cali"], true);
    assert_eq!(pf["print"]["flow_cali"], false);
    // Progress: checking, the upload up to the whole file, then starting.
    let kinds: Vec<PrintStage> = stages.iter().map(|s| s.0).collect();
    assert!(kinds.contains(&PrintStage::Checking), "{stages:?}");
    assert!(stages.contains(&(PrintStage::Uploading, pkg.len() as u64, pkg.len() as u64)), "{stages:?}");
    assert_eq!(kinds.last(), Some(&PrintStage::Starting), "{stages:?}");
}

fn wait_until_online(c: &mut LocalClient) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !c.printers().unwrap().iter().any(online_idle) {
        assert!(Instant::now() < deadline, "the printer never came online");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn refuses_a_file_that_fails_the_check() {
    let t = setup("check");
    let mut c = t.client();
    wait_until_online(&mut c);
    // The stand-in package is a zip with two lines of G-code: nudl check
    // fails it.
    let pkg = package("textured_plate", 0);
    let err = c
        .print(SERIAL, "a.gcode.3mf", &pkg, &PrintOptions::default(), false, |_, _, _| {})
        .unwrap_err();
    let ClientError::Refused(f) = err else { panic!("{err}") };
    assert_eq!(f.code, ErrorCode::CheckFailed);
    let check = f.check.unwrap();
    assert!(!check.passes && check.errors > 0, "{check:?}");
    assert!(check.issues.iter().any(|i| i.severity == "ERROR"));
    assert!(t.files.files.lock().unwrap().is_empty(), "nothing uploaded");

    // Forced, it goes.
    let printed = c
        .print(SERIAL, "a.gcode.3mf", &pkg, &PrintOptions::default(), true, |_, _, _| {})
        .unwrap();
    assert!(printed.forced);
    assert!(!printed.check.passes);
    assert!(t.files.files.lock().unwrap().contains_key("a.gcode.3mf"));

    // Not a package at all: refused even when forced.
    let err = c
        .print(SERIAL, "b.gcode.3mf", b"PK not really", &PrintOptions::default(), true, |_, _, _| {})
        .unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::CheckFailed), "{err}");
}

#[test]
fn refuses_other_protocol_versions() {
    let t = setup("versions");
    let mut c = t.client();
    let err = c.request_version(2, Request::ListPrinters).unwrap_err();
    let ClientError::Refused(f) = err else { panic!("{err}") };
    assert_eq!(f.code, ErrorCode::UnsupportedVersion);
    assert_eq!(f.supported, [1]);
    // The connection stays usable.
    assert_eq!(c.printers().unwrap().len(), 1);
}

/// A raw client: frames written by hand.
fn raw(t: &Setup) -> (TcpStream, FrameReader<TcpStream>) {
    let s = TcpStream::connect(t.server.as_ref().unwrap().addr()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let r = FrameReader::new(s.try_clone().unwrap());
    (s, r)
}

fn send_raw(s: &mut TcpStream, v: &Value) {
    frame::write_json(s, &serde_json::to_vec(v).unwrap()).unwrap();
}

fn read_raw(r: &mut FrameReader<TcpStream>) -> Value {
    match r.poll().unwrap() {
        Next::Frame(Frame::Json(j)) => serde_json::from_slice(&j).unwrap(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn answers_unknown_requests_and_versions_cleanly() {
    let t = setup("raw");
    let (mut s, mut r) = raw(&t);
    let token = t.server.as_ref().unwrap().endpoint().token.clone();
    send_raw(&mut s, &json!({"v": 1, "id": 1, "request": {"type": "hello", "client": "raw", "token": token}}));
    assert_eq!(read_raw(&mut r)["response"]["result"]["ok"]["type"], "welcome");
    // A request of a newer client.
    send_raw(&mut s, &json!({"v": 1, "id": 2, "request": {"type": "teleport", "where": "moon"}}));
    let m = read_raw(&mut r);
    assert_eq!(m["response"]["id"], 2);
    assert_eq!(m["response"]["result"]["error"]["code"], "unknown_request");
    // A known one with a missing field.
    send_raw(&mut s, &json!({"v": 1, "id": 3, "request": {"type": "pause"}}));
    assert_eq!(read_raw(&mut r)["response"]["result"]["error"]["code"], "bad_request");
    // A future version, with its upload's data: both refused, nothing breaks.
    send_raw(&mut s, &json!({"v": 7, "id": 4, "request": {"type": "print", "printer": SERIAL,
        "file_name": "x.gcode.3mf", "size": 3}}));
    frame::write_data(&mut s, 4, b"abc").unwrap();
    let m = read_raw(&mut r);
    assert_eq!(m["v"], 1);
    assert_eq!(m["response"]["result"]["error"]["code"], "unsupported_version");
    assert_eq!(m["response"]["result"]["error"]["supported"], json!([1]));
    send_raw(&mut s, &json!({"v": 1, "id": 5, "request": {"type": "list_printers"}}));
    assert_eq!(read_raw(&mut r)["response"]["result"]["ok"]["type"], "printers");
    assert!(t.files.files.lock().unwrap().is_empty());
}

#[test]
fn needs_hello_and_the_token() {
    let t = setup("auth");
    let addr = t.server.as_ref().unwrap().addr();
    let err = LocalClient::connect_tcp(addr, "not the token", "test").unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::Unauthorized), "{err}");
    // Anything before hello closes the connection.
    let (mut s, mut r) = raw(&t);
    send_raw(&mut s, &json!({"v": 1, "id": 1, "request": {"type": "list_printers"}}));
    assert_eq!(read_raw(&mut r)["response"]["result"]["error"]["code"], "unauthorized");
    assert_eq!(r.poll().unwrap(), Next::Closed);
    // So does a browser's request.
    let (mut s, mut r) = raw(&t);
    s.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    assert!(!matches!(r.poll(), Ok(Next::Frame(_))));
}

#[test]
fn extension_points_say_what_is_planned() {
    let t = setup("stubs");
    let mut c = t.client();
    let err = c
        .request(Request::Control {
            printer: SERIAL.into(),
            command: ControlCommand::Light { on: true },
        })
        .unwrap_err();
    let ClientError::Refused(f) = err else { panic!("{err}") };
    assert_eq!(f.code, ErrorCode::NotImplemented);
    assert!(f.message.contains("#18"), "{}", f.message);
    let err = c.request(Request::ClearBed { printer: SERIAL.into() }).unwrap_err();
    assert!(err.to_string().contains("#27"), "{err}");
}

#[test]
fn follows_the_saved_printers() {
    let t = setup_with("reload", passes, false);
    let mut c = t.client();
    assert!(c.printers().unwrap().is_empty());
    c.subscribe(&[]).unwrap();
    // `nudl printers add` while the daemon runs.
    save_printer(&t.dir.join("printers.json"), ftps_server(CODE, t.files.clone()), mqtt_server(t.mqtt.clone()));
    wait_for(&mut c, "the new printer online", online_idle);
    // The certificate seen is pinned in the store.
    let store = PrinterStore::load(&t.dir.join("printers.json")).unwrap();
    assert_eq!(store.printers[0].pins.mqtt.as_ref().map(String::len), Some(64));
    // Pinning rewrote the store; that must not restart the link.
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(t.mqtt.control.connects(), 1);
    // Removed: gone.
    PrinterStore::default().save(&t.dir.join("printers.json")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !c.printers().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the printer was not dropped");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn shuts_down_on_request() {
    let mut t = setup("shutdown");
    let mut c = t.client();
    c.shutdown().unwrap();
    let server = t.server.take().unwrap();
    let done = std::thread::spawn(move || server.wait());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done.is_finished() {
        assert!(Instant::now() < deadline, "the daemon did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(t.bridge.stopped());
}
