//! The whole LAN path against stand-in servers (`support`): upload over
//! FTPS, start over MQTT, status, monitor, certificate pinning.

mod support;

use std::time::Duration;

use nudl_send::{Confirmation, Error, GcodeState, JobOptions, Monitor, MonitorOptions, Printer, send, status};
use support::{Answer, CODE, FtpsState, MqttState, SERIAL, ftps_server, mqtt_server, package};

fn printer(ftps: u16, mqtt: u16) -> Printer {
    let mut p = Printer::new("A1 test", "127.0.0.1", SERIAL, CODE);
    p.ftps_port = Some(ftps);
    p.mqtt_port = Some(mqtt);
    p
}

fn quick() -> JobOptions {
    JobOptions {
        after_upload: Duration::ZERO,
        confirm_timeout: Duration::from_secs(5),
        step_timeout: Duration::from_secs(5),
        ..JobOptions::default()
    }
}

#[test]
fn uploads_and_starts_a_print() {
    let files = FtpsState::default();
    let mqtt = MqttState::new(Answer::Start);
    let p = printer(ftps_server(CODE, files.clone()), mqtt_server(mqtt.clone()));
    let pkg = package("textured_plate", 300_000);

    let mut calls = Vec::new();
    let sent = send(&p, &pkg, "My Benchy.gcode.3mf", &quick(), |s, t| calls.push((s, t))).unwrap();

    assert_eq!(sent.file, "My_Benchy.gcode.3mf");
    assert_eq!(sent.plate, 1);
    assert_eq!(sent.bed_type, "textured_plate");
    assert_eq!(sent.confirmation, Confirmation::Started(GcodeState::Prepare));
    assert_eq!(files.files.lock().unwrap()["My_Benchy.gcode.3mf"], pkg);
    // Progress: from 0 to the whole file, never backwards.
    assert_eq!(calls.first(), Some(&(0, pkg.len() as u64)));
    assert_eq!(calls.last(), Some(&(pkg.len() as u64, pkg.len() as u64)));
    assert!(calls.windows(2).all(|w| w[0].0 <= w[1].0));
    // Pins for both services: 64 hex digits.
    assert_eq!(sent.pins.ftps.as_ref().map(String::len), Some(64));
    assert_eq!(sent.pins.mqtt.as_ref().map(String::len), Some(64));
    // The FTP dialogue: TLS protection on, binary mode, passive.
    let cmds = files.commands.lock().unwrap().join("|");
    assert!(cmds.contains("PBSZ 0|PROT P|TYPE I|PASV|STOR My_Benchy.gcode.3mf"), "{cmds}");
    assert!(!cmds.contains("SPLIT"), "a command split across TLS records: {cmds}");
    // The server never closes the data connection (as the A1): the upload
    // must not wait for it (step timeout 5 s).
    assert!(sent.upload_time < Duration::from_secs(2), "upload took {:?}", sent.upload_time);
    // The start command.
    let reqs = mqtt.requests.lock().unwrap();
    let pf = &reqs[0]["print"];
    assert_eq!(pf["command"], "project_file");
    assert_eq!(pf["url"], "file:///sdcard/My_Benchy.gcode.3mf");
    assert_eq!(pf["param"], "Metadata/plate_1.gcode");
    assert_eq!(pf["bed_type"], "textured_plate");
    assert_eq!(pf["subtask_name"], "My_Benchy");
    assert_eq!(pf["md5"], "");
}

#[test]
fn uploads_into_a_folder_with_md5() {
    let files = FtpsState::default();
    let mqtt = MqttState::new(Answer::Start);
    let p = printer(ftps_server(CODE, files.clone()), mqtt_server(mqtt.clone()));
    let opts = JobOptions {
        remote_dir: "/nudl/".into(),
        send_md5: true,
        task_name: Some("barco".into()),
        ..quick()
    };
    let sent = send(&p, &package("cool_plate", 10), "x.3mf", &opts, |_, _| {}).unwrap();
    assert_eq!(sent.file, "nudl/x.gcode.3mf");
    assert!(files.files.lock().unwrap().contains_key("nudl/x.gcode.3mf"));
    let reqs = mqtt.requests.lock().unwrap();
    assert_eq!(reqs[0]["print"]["url"], "file:///sdcard/nudl/x.gcode.3mf");
    assert_eq!(reqs[0]["print"]["md5"].as_str().map(str::len), Some(32));
    assert_eq!(reqs[0]["print"]["bed_type"], "cool_plate");
}

#[test]
fn a_wrong_access_code_is_refused() {
    let p = {
        let mut p = printer(ftps_server("99999999", FtpsState::default()), mqtt_server(MqttState::new(Answer::Start)));
        p.access_code = CODE.into();
        p
    };
    let err = send(&p, &package("textured_plate", 0), "a.gcode.3mf", &quick(), |_, _| {}).unwrap_err();
    assert!(matches!(err, Error::AccessDenied), "{err}");

    let mut wrong = MqttState::new(Answer::Start);
    wrong.password = "00000000";
    let p = printer(0, mqtt_server(wrong));
    assert!(matches!(status(&p, Duration::from_secs(5)), Err(Error::AccessDenied)));
}

#[test]
fn a_changed_certificate_is_refused() {
    let p = {
        let mut p = printer(ftps_server(CODE, FtpsState::default()), mqtt_server(MqttState::new(Answer::Start)));
        p.pins.ftps = Some("00".repeat(32));
        p
    };
    let err = send(&p, &package("textured_plate", 0), "a.gcode.3mf", &quick(), |_, _| {}).unwrap_err();
    assert!(matches!(err, Error::CertificateChanged { service: "ftps", .. }), "{err}");
}

#[test]
fn a_pinned_certificate_is_accepted() {
    let files = FtpsState::default();
    let ftps = ftps_server(CODE, files);
    let mqtt = mqtt_server(MqttState::new(Answer::Start));
    let first = send(&printer(ftps, mqtt), &package("textured_plate", 0), "a.gcode.3mf", &quick(), |_, _| {}).unwrap();
    let mut p = printer(ftps, mqtt);
    p.pins = first.pins.clone();
    let again = send(&p, &package("textured_plate", 0), "a.gcode.3mf", &quick(), |_, _| {}).unwrap();
    assert_eq!(again.pins, first.pins);
}

#[test]
fn a_refused_print_is_an_error() {
    let p = printer(ftps_server(CODE, FtpsState::default()), mqtt_server(MqttState::new(Answer::Reject)));
    let err = send(&p, &package("textured_plate", 0), "a.gcode.3mf", &quick(), |_, _| {}).unwrap_err();
    let Error::Rejected { reason, code } = err else {
        panic!("{err}");
    };
    assert_eq!(reason, "file not found");
    assert_eq!(code, Some(84_033_543));
}

#[test]
fn silence_is_unconfirmed_not_an_error() {
    let p = printer(ftps_server(CODE, FtpsState::default()), mqtt_server(MqttState::new(Answer::Silent)));
    let opts = JobOptions {
        confirm_timeout: Duration::from_millis(500),
        ..quick()
    };
    let sent = send(&p, &package("textured_plate", 0), "a.gcode.3mf", &opts, |_, _| {}).unwrap();
    assert_eq!(sent.confirmation, Confirmation::Unconfirmed);
}

#[test]
fn an_unsliced_file_is_not_sent() {
    let files = FtpsState::default();
    let p = printer(ftps_server(CODE, files.clone()), 1);
    let err = send(&p, b"not a zip", "a.gcode.3mf", &quick(), |_, _| {}).unwrap_err();
    assert!(matches!(err, Error::Package(_)));
    assert!(files.files.lock().unwrap().is_empty());
}

#[test]
fn reads_the_status() {
    let p = printer(0, mqtt_server(MqttState::new(Answer::Start)));
    let s = status(&p, Duration::from_secs(5)).unwrap();
    assert_eq!(s.state, GcodeState::Idle);
    assert_eq!(s.total_layers, Some(240));
    assert_eq!(s.bed_temp, Some(40.2));
    assert_eq!(s.remaining_minutes, Some(47));
    assert_eq!(s.wifi_signal.as_deref(), Some("-52dBm"));
}

#[test]
fn the_monitor_follows_and_controls_the_print() {
    let mqtt = MqttState::new(Answer::Start);
    let p = printer(0, mqtt_server(mqtt.clone()));
    let mut m = Monitor::connect(&p, Duration::from_secs(5)).unwrap();
    let s = m.wait(Duration::from_secs(5)).unwrap().unwrap();
    assert_eq!(s.state, GcodeState::Idle);
    assert_eq!(m.pins().mqtt.as_ref().map(String::len), Some(64));

    m.pause().unwrap();
    let s = m.wait(Duration::from_secs(5)).unwrap().unwrap();
    assert_eq!(s.state, GcodeState::Pause);
    // The rest of the state is kept across the delta.
    assert_eq!(s.total_layers, Some(240));

    m.stop().unwrap();
    let s = m.wait(Duration::from_secs(5)).unwrap().unwrap();
    assert_eq!(s.state, GcodeState::Failed);
    assert_eq!(s.print_error_code().as_deref(), Some("0300_400C"));
    assert_eq!(m.latest().state, GcodeState::Failed);
    drop(m);

    let reqs = mqtt.requests.lock().unwrap();
    let names: Vec<&str> = reqs
        .iter()
        .filter_map(|r| r["print"]["command"].as_str().or(r["pushing"]["command"].as_str()))
        .collect();
    assert_eq!(names, ["pushall", "pause", "stop"]);
}

#[test]
fn the_monitor_gives_up_on_a_silent_printer() {
    let mqtt = MqttState::new(Answer::Start);
    let p = printer(0, mqtt_server(mqtt.clone()));
    let opts = MonitorOptions {
        timeout: Duration::from_secs(5),
        ping_every: Duration::from_millis(100),
        silence_limit: Duration::from_millis(600),
    };
    let mut m = Monitor::connect_with(&p, &opts).unwrap();
    assert!(m.wait(Duration::from_secs(5)).unwrap().is_some());
    // Pings are answered: quiet is not silence.
    std::thread::sleep(Duration::from_millis(900));
    assert!(m.wait(Duration::from_millis(10)).is_ok());
    // A Wi-Fi drop: the connection stays open but nothing comes back.
    mqtt.control.set_silent(true);
    let err = loop {
        match m.wait(Duration::from_secs(5)) {
            Ok(Some(_)) => {}
            Ok(None) => panic!("the monitor did not notice the silence"),
            Err(e) => break e,
        }
    };
    assert!(matches!(err, Error::Timeout(_)), "{err}");
}
