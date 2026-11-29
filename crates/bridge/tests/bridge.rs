//! The daemon end to end against the stand-in printer of `nudl-send`'s tests
//! (`crates/send/tests/support`): state from deltas, reconnection, commands,
//! uploads through the API, the check, protocol versions, #18's commands,
//! #19's SD files and #20's camera.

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
    Answer, Axis, CheckSummary, Confirmation, ControlCommand, ErrorCode, Event, Fan, FilesOp, Link, PrintOptions,
    PrintStage, PrinterInfo, Request,
};
use nudl_bridge::{Bridge, ClientError, Config, LinkTiming, LocalClient, LocalServer};
use nudl_send::{MonitorOptions, Printer, PrinterStore};
use serde_json::{Value, json};
use support::{
    Answer as How, CODE, CameraState, FtpsState, MqttState, SERIAL, camera_server, ftps_server, gcode_lines,
    mqtt_server, package,
};

struct Setup {
    dir: PathBuf,
    mqtt: MqttState,
    files: FtpsState,
    camera: CameraState,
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

fn save_printer(store: &std::path::Path, ftps: u16, mqtt: u16, camera: u16) {
    let mut p = Printer::new("A1 test", "127.0.0.1", SERIAL, CODE);
    p.ftps_port = Some(ftps);
    p.mqtt_port = Some(mqtt);
    p.camera_port = Some(camera);
    let mut s = PrinterStore::default();
    s.upsert(p);
    s.save(store).unwrap();
}

fn setup_with(name: &str, check: nudl_bridge::Checker, with_printer: bool) -> Setup {
    setup_full(name, check, with_printer, true)
}

fn setup_full(name: &str, check: nudl_bridge::Checker, with_printer: bool, start_on_link: bool) -> Setup {
    let dir = temp_dir(name);
    let mqtt = MqttState::new(How::Start);
    let files = FtpsState::default();
    let camera = CameraState::new(20);
    let store = dir.join("printers.json");
    if with_printer {
        save_printer(
            &store,
            ftps_server(CODE, files.clone()),
            mqtt_server(mqtt.clone()),
            camera_server(camera.clone()),
        );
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
        start_on_link,
    };
    let bridge = Bridge::start(config, Arc::new(Log::none()));
    let server = LocalServer::start(&bridge, 0, None).unwrap();
    Setup {
        dir,
        mqtt,
        files,
        camera,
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
    // Started over the daemon's own connection: still one MQTT client.
    assert_eq!(t.mqtt.control.connects(), 1);
}

/// A package of several plates with plate 2 chosen: the printer gets plate
/// 2's package alone, so a daemon from before `PrintOptions::plate` (which
/// ignores the field and prints the first plate it finds) prints plate 2.
#[test]
fn a_plate_of_several_goes_alone() {
    let t = setup_with("plate", passes, true);
    let mut c = t.client();
    wait_until_online(&mut c);
    let pkg = {
        let mut out = std::io::Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut out);
        let o = zip::write::SimpleFileOptions::default();
        for (n, bed) in [(1, "textured_plate"), (2, "cool_plate"), (3, "eng_plate")] {
            zip.start_file(format!("Metadata/plate_{n}.gcode"), o).unwrap();
            zip.write_all(format!("; HEADER_BLOCK_START\n; plate {n}\nG28\n").as_bytes()).unwrap();
            zip.start_file(format!("Metadata/plate_{n}.json"), o).unwrap();
            zip.write_all(format!(r#"{{"bed_type":"{bed}"}}"#).as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        out.into_inner()
    };
    let opts = PrintOptions { plate: Some(2), ..PrintOptions::default() };
    let printed = c.print(SERIAL, "three.gcode.3mf", &pkg, &opts, false, |_, _, _| {}).unwrap();
    assert_eq!(printed.plate, 2);
    assert_eq!(printed.bed_type, "cool_plate");
    let sent = t.files.files.lock().unwrap()["three.gcode.3mf"].clone();
    assert_eq!(nudl_bridge::plate::plates_in(&sent), vec![2], "only plate 2 reaches the printer");
    let reqs = t.mqtt.requests.lock().unwrap();
    let pf = reqs.iter().find(|r| r["print"]["command"] == "project_file").unwrap();
    assert_eq!(pf["print"]["param"], "Metadata/plate_2.gcode");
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
    let err = c.request(Request::ClearBed { printer: SERIAL.into() }).unwrap_err();
    let ClientError::Refused(f) = err else { panic!("{err}") };
    assert_eq!(f.code, ErrorCode::NotImplemented);
    assert!(f.message.contains("#27"), "{}", f.message);
}

/// The requests the printer got after the first `n`.
fn requests_after(t: &Setup, n: usize) -> Vec<Value> {
    t.mqtt.requests.lock().unwrap()[n..].to_vec()
}

/// Waits until the printer got `n` requests in all.
fn wait_requests(t: &Setup, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while t.mqtt.requests.lock().unwrap().len() < n {
        assert!(Instant::now() < deadline, "the printer did not get {n} requests");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn controls_go_out_over_the_link_as_bambu_studio_sends_them() {
    let t = setup("control");
    let mut c = t.client();
    wait_until_online(&mut c);
    let before = t.mqtt.requests.lock().unwrap().len();
    let commands = [
        ControlCommand::Speed { level: 3 },
        ControlCommand::Light { on: true },
        ControlCommand::Fan {
            fan: Fan::Part,
            percent: 100,
        },
        ControlCommand::NozzleTemp { celsius: 220 },
        ControlCommand::BedTemp { celsius: 65 },
        ControlCommand::Home,
        ControlCommand::Move {
            axis: Axis::X,
            mm: 10.0,
            speed: None,
        },
        // The A1 is a bed slinger: Y and Z go the other way (Bambu's i3 arch).
        ControlCommand::Move {
            axis: Axis::Z,
            mm: 1.0,
            speed: None,
        },
        ControlCommand::Move {
            axis: Axis::E,
            mm: -5.0,
            speed: None,
        },
        ControlCommand::LoadFilament {
            ams: None,
            slot: 0,
            temp: Some(220),
        },
        ControlCommand::UnloadFilament { ams: None },
        ControlCommand::GcodeLine { line: "M17\nM400".into() },
    ];
    for cmd in commands {
        c.control(SERIAL, cmd).unwrap();
    }
    // The light is two messages (both nodes, as Bambu Studio).
    wait_requests(&t, before + 13);
    let got = requests_after(&t, before);
    assert_eq!(got[0]["print"]["command"], "print_speed");
    assert_eq!(got[0]["print"]["param"], "3");
    assert_eq!(got[1]["system"]["led_node"], "chamber_light");
    assert_eq!(got[2]["system"]["led_node"], "chamber_light2");
    assert_eq!(got[1]["system"]["led_mode"], "on");
    assert_eq!(
        gcode_lines(&got),
        [
            "M106 P1 S255 \n",
            "M104 S220\n",
            "M140 S65\n",
            "G28 \n",
            "M211 S \nM211 X1 Y1 Z1\nM1002 push_ref_mode\nG91 \nG1 X10.0 F3000\nM1002 pop_ref_mode\nM211 R\n",
            "M211 S \nM211 X1 Y1 Z1\nM1002 push_ref_mode\nG91 \nG1 Z-1.0 F900\nM1002 pop_ref_mode\nM211 R\n",
            "M83 \nG0 E-5.0 F900\n",
            "M17\nM400\n",
        ]
    );
    let change: Vec<&Value> = got.iter().filter(|r| r["print"]["command"] == "ams_change_filament").collect();
    assert_eq!(change[0]["print"]["target"], 254, "load from the external spool");
    assert_eq!(change[0]["print"]["tar_temp"], 220);
    assert_eq!(change[1]["print"]["target"], 255, "unload");
    // Every command went over the daemon's one connection.
    assert_eq!(t.mqtt.control.connects(), 1);
    // Out of range: refused before anything is sent.
    let err = c.control(SERIAL, ControlCommand::Speed { level: 9 }).unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::PrinterError), "{err}");
    let err = c.control(SERIAL, ControlCommand::NozzleTemp { celsius: 400 }).unwrap_err();
    assert!(err.to_string().contains("300"), "{err}");
}

#[test]
fn uses_mqtt_commands_when_the_printer_offers_them() {
    let t = setup("control-fun");
    let mut c = t.client();
    c.subscribe(&[]).unwrap();
    wait_for(&mut c, "online", online_idle);
    // `fun` bits 32 (homing), 38 (axis control), 39 (bed temperature).
    let fun = format!("{:X}", (1_u64 << 32) | (1 << 38) | (1 << 39));
    t.mqtt.control.push(json!({"print": {"command": "push_status", "fun": fun, "nozzle_temper": 30.5}}));
    wait_for(&mut c, "the fun bits", |p| p.state.as_ref().unwrap().nozzle_temp == Some(30.5));
    let before = t.mqtt.requests.lock().unwrap().len();
    c.control(SERIAL, ControlCommand::Home).unwrap();
    c.control(
        SERIAL,
        ControlCommand::Move {
            axis: Axis::Y,
            mm: 10.0,
            speed: None,
        },
    )
    .unwrap();
    c.control(SERIAL, ControlCommand::BedTemp { celsius: 60 }).unwrap();
    wait_requests(&t, before + 3);
    let got = requests_after(&t, before);
    assert_eq!(got[0]["print"]["command"], "back_to_center");
    assert_eq!(got[1]["print"]["command"], "xyz_ctrl");
    assert_eq!(got[1]["print"]["axis"], "Y");
    assert_eq!(got[1]["print"]["dir"], -1, "Y flipped on the A1");
    assert_eq!(got[1]["print"]["mode"], 1, "a 10 mm step");
    assert_eq!(got[2]["print"]["command"], "set_bed_temp");
    assert_eq!(got[2]["print"]["temp"], 60);
}

#[test]
fn refuses_moves_while_printing() {
    let t = setup("control-busy");
    let mut c = t.client();
    c.subscribe(&[]).unwrap();
    wait_for(&mut c, "online", online_idle);
    t.mqtt.control.push(json!({"print": {"gcode_state": "RUNNING"}}));
    wait_for(&mut c, "running", |p| p.state.as_ref().unwrap().gcode_state == "RUNNING");
    for cmd in [
        ControlCommand::Home,
        ControlCommand::Move {
            axis: Axis::Z,
            mm: 1.0,
            speed: None,
        },
        ControlCommand::UnloadFilament { ams: None },
    ] {
        let err = c.control(SERIAL, cmd).unwrap_err();
        assert_eq!(err.code(), Some(ErrorCode::Busy), "{err}");
    }
    // Temperatures, fans, light and speed are fine while printing.
    c.control(SERIAL, ControlCommand::Speed { level: 2 }).unwrap();
}

#[test]
fn lists_downloads_and_deletes_sd_files() {
    let t = setup("files");
    let mut c = t.client();
    {
        let mut f = t.files.files.lock().unwrap();
        f.insert("Benchy.gcode.3mf".into(), package("textured_plate", 1000));
        f.insert("timelapse/video_2026-11-26.mp4".into(), (0..700_000_u32).map(|i| i as u8).collect());
    }
    let root = c.list_files(SERIAL, "").unwrap();
    let names: Vec<(&str, bool)> = root.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
    assert_eq!(names, [("timelapse", true), ("Benchy.gcode.3mf", false)]);
    let lapses = c.list_files("A1 test", "/timelapse/").unwrap();
    assert_eq!(lapses[0].path, "timelapse/video_2026-11-26.mp4");
    assert_eq!(lapses[0].size, 700_000);

    let mut seen = 0;
    let video = c.download(SERIAL, &lapses[0].path, |n| seen = n).unwrap();
    assert_eq!(video, t.files.files.lock().unwrap()["timelapse/video_2026-11-26.mp4"]);
    assert_eq!(seen, 700_000);
    let err = c.download(SERIAL, "nope.mp4", |_| {}).unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::PrinterError), "{err}");
    let err = c.download(SERIAL, "../secret", |_| {}).unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::PrinterError), "{err}");

    assert_eq!(
        c.files(SERIAL, FilesOp::Delete { path: lapses[0].path.clone() }).unwrap(),
        Answer::Done
    );
    assert!(c.list_files(SERIAL, "timelapse").unwrap().is_empty());
    // The FTPS certificate was pinned on first use.
    let store = PrinterStore::load(&t.dir.join("printers.json")).unwrap();
    assert_eq!(store.printers[0].pins.ftps.as_ref().map(String::len), Some(64));
}

#[test]
fn reprints_a_file_from_the_sd_card() {
    let t = setup("reprint");
    let mut c = t.client();
    wait_until_online(&mut c);
    t.files
        .files
        .lock()
        .unwrap()
        .insert("old.gcode.3mf".into(), package("engineering_plate", 100));
    let answer = c
        .files(
            SERIAL,
            FilesOp::Print {
                path: "old.gcode.3mf".into(),
                options: PrintOptions::default(),
            },
        )
        .unwrap();
    let Answer::Printed(p) = answer else { panic!("{answer:?}") };
    assert_eq!(p.bed_type, "engineering_plate");
    assert_eq!(p.confirmation, Confirmation::Started { state: "PREPARE".into() });
    let reqs = t.mqtt.requests.lock().unwrap();
    let pf = reqs.iter().find(|r| r["print"]["command"] == "project_file").unwrap();
    assert_eq!(pf["print"]["url"], "file:///sdcard/old.gcode.3mf");
    // Nothing uploaded, one MQTT client.
    assert!(!t.files.commands.lock().unwrap().iter().any(|c| c.starts_with("STOR")));
    assert_eq!(t.mqtt.control.connects(), 1);
}

#[test]
fn starts_on_a_session_of_its_own_when_told() {
    let t = setup_full("print-separate", passes, true, false);
    let mut c = t.client();
    wait_until_online(&mut c);
    let printed = c
        .print(SERIAL, "a.gcode.3mf", &package("cool_plate", 100), &PrintOptions::default(), false, |_, _, _| {})
        .unwrap();
    assert_eq!(printed.confirmation, Confirmation::Started { state: "PREPARE".into() });
    assert_eq!(t.mqtt.control.connects(), 2);
}

#[test]
fn shares_one_camera_connection_between_clients() {
    let t = setup("camera");
    let mut a = t.client();
    let mut b = t.client();
    wait_until_online(&mut a);
    let (id_a, cap) = a.camera_start(SERIAL, None).unwrap();
    assert!(cap >= 20.0, "{cap}");
    let (id_b, cap_b) = b.camera_start(SERIAL, Some(2.0)).unwrap();
    assert!((cap_b - 2.0).abs() < 1e-6);
    let started = Instant::now();
    let (mut got_a, mut got_b) = (0, 0);
    while started.elapsed() < Duration::from_millis(1500) {
        if let Some((id, jpeg)) = a.next_frame(Duration::from_millis(20)).unwrap() {
            assert_eq!(id, id_a);
            assert!(jpeg.starts_with(&[0xFF, 0xD8]) && jpeg.ends_with(&[0xFF, 0xD9]));
            got_a += 1;
        }
        if let Some((id, _)) = b.next_frame(Duration::from_millis(20)).unwrap() {
            assert_eq!(id, id_b);
            got_b += 1;
        }
    }
    // a: ~20 fps (the camera's own rate); b: capped at 2 fps.
    assert!(got_a >= 10, "a got {got_a}");
    assert!((2..=5).contains(&got_b), "b got {got_b}");
    assert_eq!(t.camera.connects.load(std::sync::atomic::Ordering::SeqCst), 1, "one camera connection");
    a.camera_stop(SERIAL).unwrap();
    b.camera_stop(SERIAL).unwrap();
    // The last viewer gone, the camera closes.
    let deadline = Instant::now() + Duration::from_secs(5);
    while t.camera.open.load(std::sync::atomic::Ordering::SeqCst) > 0 {
        assert!(Instant::now() < deadline, "the camera stayed open");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Its certificate is pinned too.
    let store = PrinterStore::load(&t.dir.join("printers.json")).unwrap();
    assert_eq!(store.printers[0].pins.camera.as_ref().map(String::len), Some(64));
}

#[test]
fn says_when_the_camera_refuses() {
    let t = setup("camera-off");
    let mut c = t.client();
    c.subscribe(&[]).unwrap();
    wait_for(&mut c, "online", online_idle);
    // A printer with LAN liveview off: nothing listens on the camera port.
    let mut store = PrinterStore::load(&t.dir.join("printers.json")).unwrap();
    let mut p = store.printers[0].clone();
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    p.camera_port = Some(closed);
    store.upsert(p);
    store.save(&t.dir.join("printers.json")).unwrap();
    // The link restarts with the new port.
    std::thread::sleep(Duration::from_millis(300));
    wait_until_online(&mut c);
    let (id, _) = c.camera_start(SERIAL, None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        assert!(Instant::now() < deadline, "no camera_stopped event");
        if let Some(Event::CameraStopped { id: of, error }) = c.next_event(Duration::from_millis(200)).unwrap() {
            assert_eq!(of, id);
            assert!(!error.is_empty());
            break;
        }
    }
}

#[test]
fn follows_the_saved_printers() {
    let t = setup_with("reload", passes, false);
    let mut c = t.client();
    assert!(c.printers().unwrap().is_empty());
    c.subscribe(&[]).unwrap();
    // `nudl printers add` while the daemon runs.
    save_printer(
        &t.dir.join("printers.json"),
        ftps_server(CODE, t.files.clone()),
        mqtt_server(t.mqtt.clone()),
        camera_server(t.camera.clone()),
    );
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
