//! Stand-ins for the printer: an FTPS server (implicit TLS, passive mode,
//! TLS on the data connection) and an MQTT 3.1.1 broker over TLS that
//! answers like an A1, both with a self-signed certificate.

#![allow(dead_code, unreachable_pub, missing_debug_implementations)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};

pub const SERIAL: &str = "03919A0B0000000";
pub const CODE: &str = "12345678";

type Tls = StreamOwned<ServerConnection, TcpStream>;

/// A server certificate for 127.0.0.1.
pub fn server_config() -> Arc<ServerConfig> {
    let ck = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
    let cert: CertificateDer<'static> = ck.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(ck.signing_key.serialize_der()));
    Arc::new(
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            // TLS 1.2 only, as the A1 (no TLS 1.3 session tickets to wake a waiting reader).
            .with_protocol_versions(&[&rustls::version::TLS12])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap(),
    )
}

fn accept_tls(config: &Arc<ServerConfig>, mut tcp: TcpStream) -> Option<Tls> {
    tcp.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
    let mut conn = ServerConnection::new(Arc::clone(config)).ok()?;
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp).ok()?;
    }
    Some(StreamOwned::new(conn, tcp))
}

// ---------------------------------------------------------------- FTPS

#[derive(Clone, Default)]
pub struct FtpsState {
    pub files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    pub commands: Arc<Mutex<Vec<String>>>,
}

/// Starts the FTPS server; returns its port.
pub fn ftps_server(password: &'static str, state: FtpsState) -> u16 {
    let config = server_config();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            let config = Arc::clone(&config);
            let state = state.clone();
            std::thread::spawn(move || {
                if let Some(tls) = accept_tls(&config, tcp) {
                    ftps_session(&config, tls, password, &state);
                }
            });
        }
    });
    port
}

fn reply(s: &mut Tls, line: &str) {
    let _ = s.write_all(format!("{line}\r\n").as_bytes());
    let _ = s.flush();
}

/// One command, as the A1 reads them: each TLS record is a command, so a
/// command whose CRLF comes in another record arrives as `SPLIT ...` (the A1
/// answers the lone CRLF with a 332 that shifts every later reply).
fn read_line(s: &mut Tls) -> Option<String> {
    let mut buf = [0_u8; 4096];
    match s.read(&mut buf) {
        Ok(0) | Err(_) => None,
        Ok(n) => {
            let text = String::from_utf8_lossy(&buf[..n]);
            Some(match text.strip_suffix("\r\n") {
                Some(line) => line.to_owned(),
                None => format!("SPLIT {}", text.trim_end()),
            })
        }
    }
}

fn ftps_session(config: &Arc<ServerConfig>, mut s: Tls, password: &str, state: &FtpsState) {
    reply(&mut s, "220-Welcome");
    reply(&mut s, "220 Bambu FTP ready");
    let mut data: Option<TcpListener> = None;
    // Like the A1, data connections are never closed from this side (no
    // close_notify): a client that waits for one hangs until its timeout.
    let mut held = Vec::new();
    let mut logged_in = false;
    while let Some(line) = read_line(&mut s) {
        state.commands.lock().unwrap().push(line.clone());
        let (cmd, arg) = line.split_once(' ').unwrap_or((line.as_str(), ""));
        match cmd {
            "SPLIT" => reply(&mut s, "332 "),
            "USER" => reply(&mut s, "331 password please"),
            "PASS" if arg == password => {
                logged_in = true;
                reply(&mut s, "230 logged in");
            }
            "PASS" => reply(&mut s, "530 Login incorrect."),
            _ if !logged_in => reply(&mut s, "530 Please login with USER and PASS."),
            "PBSZ" | "PROT" | "TYPE" => reply(&mut s, "200 OK"),
            "PASV" => {
                let l = TcpListener::bind("127.0.0.1:0").unwrap();
                let p = l.local_addr().unwrap().port();
                // A different address than the control one: the client must
                // ignore it.
                reply(&mut s, &format!("227 Entering Passive Mode (10,9,8,7,{},{})", p / 256, p % 256));
                data = Some(l);
            }
            "LIST" | "RETR" => {
                let Some(l) = data.take() else {
                    reply(&mut s, "425 use PASV first");
                    continue;
                };
                let body = if cmd == "LIST" {
                    Some(listing(&state.files.lock().unwrap(), arg.trim_matches('/')))
                } else {
                    state.files.lock().unwrap().get(arg.trim_matches('/')).cloned()
                };
                let Some(body) = body else {
                    reply(&mut s, "550 No such file");
                    continue;
                };
                reply(&mut s, "150 Opening BINARY mode data connection");
                let (tcp, _) = l.accept().unwrap();
                let Some(mut d) = accept_tls(config, tcp) else {
                    reply(&mut s, "425 TLS failed");
                    continue;
                };
                let _ = d.write_all(&body);
                let _ = d.flush();
                // Like the A1: no close_notify, just the TCP close.
                let _ = d.sock.shutdown(std::net::Shutdown::Both);
                reply(&mut s, "226 Transfer complete");
            }
            "DELE" => {
                if state.files.lock().unwrap().remove(arg.trim_matches('/')).is_some() {
                    reply(&mut s, "250 DELE command successful");
                } else {
                    reply(&mut s, "550 No such file");
                }
            }
            "STOR" => {
                let Some(l) = data.take() else {
                    reply(&mut s, "425 use PASV first");
                    continue;
                };
                reply(&mut s, "150 Opening BINARY mode data connection");
                let (tcp, _) = l.accept().unwrap();
                let Some(mut d) = accept_tls(config, tcp) else {
                    reply(&mut s, "425 TLS failed");
                    continue;
                };
                let mut body = Vec::new();
                let _ = d.read_to_end(&mut body);
                state.files.lock().unwrap().insert(arg.to_owned(), body);
                held.push(d);
                reply(&mut s, "226 Transfer complete");
            }
            "QUIT" => {
                reply(&mut s, "221 Goodbye");
                return;
            }
            _ => reply(&mut s, "502 not implemented"),
        }
    }
}

/// A Unix-style `LIST` of `dir`: its files, and its subfolders (from the
/// paths of deeper files).
fn listing(files: &HashMap<String, Vec<u8>>, dir: &str) -> Vec<u8> {
    let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
    let mut lines = std::collections::BTreeSet::new();
    for (path, body) in files {
        let Some(rest) = path.strip_prefix(&prefix) else { continue };
        match rest.split_once('/') {
            Some((sub, _)) => lines.insert(format!("drwxrwxrwx 1 root root 0 Jan  1  2025 {sub}\r\n")),
            None => lines.insert(format!("-rw-rw-rw- 1 root root {} Nov 26 14:03 {rest}\r\n", body.len())),
        };
    }
    lines.into_iter().collect::<String>().into_bytes()
}

// ---------------------------------------------------------------- camera

/// The camera: what the test serves and sees.
#[derive(Clone)]
pub struct CameraState {
    pub password: &'static str,
    /// Frames sent in turn, one every `interval`.
    pub frames: Arc<Vec<Vec<u8>>>,
    pub interval: Duration,
    /// Logins accepted so far.
    pub connects: Arc<AtomicUsize>,
    /// Sessions open now.
    pub open: Arc<AtomicUsize>,
}

impl CameraState {
    pub fn new(fps: u32) -> Self {
        let frames = (0..3_u8)
            .map(|i| {
                let mut f = vec![0xFF, 0xD8, 0xFF, 0xE0, i];
                f.extend(std::iter::repeat_n(i, 5000));
                f.extend_from_slice(&[0xFF, 0xD9]);
                f
            })
            .collect();
        Self {
            password: CODE,
            frames: Arc::new(frames),
            interval: Duration::from_millis(1000 / u64::from(fps.max(1))),
            connects: Arc::default(),
            open: Arc::default(),
        }
    }
}

/// The A1's LAN camera: TLS, the 80-byte login, then a 16-byte header and
/// a JPEG per frame. A wrong code closes the connection.
pub fn camera_server(state: CameraState) -> u16 {
    let config = server_config();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            let (config, state) = (Arc::clone(&config), state.clone());
            std::thread::spawn(move || {
                let Some(mut s) = accept_tls(&config, tcp) else { return };
                let mut login = [0_u8; 80];
                if s.read_exact(&mut login).is_err() {
                    return;
                }
                let field = |at: usize| {
                    let f = &login[at..at + 32];
                    String::from_utf8_lossy(&f[..f.iter().position(|&b| b == 0).unwrap_or(32)]).into_owned()
                };
                if login[..8] != [0x40, 0, 0, 0, 0, 0x30, 0, 0] || field(16) != "bblp" || field(48) != state.password {
                    let _ = s.sock.shutdown(std::net::Shutdown::Both);
                    return;
                }
                state.connects.fetch_add(1, Ordering::SeqCst);
                state.open.fetch_add(1, Ordering::SeqCst);
                for n in 0.. {
                    let f = &state.frames[n % state.frames.len()];
                    let mut out = (f.len() as u32).to_le_bytes().to_vec();
                    out.extend_from_slice(&[0; 12]);
                    out.extend_from_slice(f);
                    if s.write_all(&out).and_then(|()| s.flush()).is_err() {
                        break;
                    }
                    std::thread::sleep(state.interval);
                }
                state.open.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    port
}

// ---------------------------------------------------------------- MQTT

/// How the fake printer answers `project_file`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// `result: success`, then the job preparing.
    Start,
    /// `result: fail`.
    Reject,
    /// Nothing at all.
    Silent,
}

#[derive(Clone)]
pub struct MqttState {
    pub requests: Arc<Mutex<Vec<Value>>>,
    pub answer: Answer,
    pub password: &'static str,
    /// What the test does to the printer while clients are connected.
    pub control: Arc<Control>,
}

impl MqttState {
    pub fn new(answer: Answer) -> Self {
        Self {
            requests: Arc::default(),
            answer,
            password: CODE,
            control: Arc::default(),
        }
    }
}

/// The printer's side of the test: push reports to every connected client,
/// switch the printer off (connections dropped and refused), or make it go
/// silent (connections kept open, nothing answered: a Wi-Fi drop).
#[derive(Default)]
pub struct Control {
    offline: AtomicBool,
    silent: AtomicBool,
    /// Bumped to drop every open session.
    epoch: AtomicU64,
    /// Reports pushed so far; each session sends those after its start.
    pushed: Mutex<Vec<Value>>,
    /// CONNECT packets accepted.
    connects: AtomicUsize,
}

impl Control {
    /// Sends `report` (a whole MQTT payload) to every connected client.
    pub fn push(&self, report: Value) {
        self.pushed.lock().unwrap().push(report);
    }

    /// Off: open sessions close, new connections are dropped at once.
    pub fn set_offline(&self, off: bool) {
        self.offline.store(off, Ordering::SeqCst);
        if off {
            self.epoch.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Silent: sessions stay open but nothing is read or answered.
    pub fn set_silent(&self, silent: bool) {
        self.silent.store(silent, Ordering::SeqCst);
    }

    /// Sessions that got past CONNECT so far.
    pub fn connects(&self) -> usize {
        self.connects.load(Ordering::SeqCst)
    }

    fn pushed_len(&self) -> usize {
        self.pushed.lock().unwrap().len()
    }
}

pub fn mqtt_server(state: MqttState) -> u16 {
    let config = server_config();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            if state.control.offline.load(Ordering::SeqCst) {
                drop(tcp);
                continue;
            }
            let config = Arc::clone(&config);
            let state = state.clone();
            std::thread::spawn(move || {
                if let Some(tls) = accept_tls(&config, tcp) {
                    mqtt_session(tls, &state);
                }
            });
        }
    });
    port
}

/// One whole MQTT packet off the front of `buf`: header and body.
fn take_packet(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    let header = *buf.first()?;
    let mut len = 0_usize;
    let mut i = 1;
    loop {
        let b = *buf.get(i)?;
        len |= usize::from(b & 0x7F) << (7 * (i - 1));
        i += 1;
        if b & 0x80 == 0 {
            break;
        }
    }
    if buf.len() < i + len {
        return None;
    }
    let body = buf[i..i + len].to_vec();
    buf.drain(..i + len);
    Some((header, body))
}

fn write_packet(s: &mut Tls, header: u8, body: &[u8]) {
    let mut p = vec![header];
    let mut len = body.len();
    loop {
        let mut b = (len % 128) as u8;
        len /= 128;
        if len > 0 {
            b |= 0x80;
        }
        p.push(b);
        if len == 0 {
            break;
        }
    }
    p.extend_from_slice(body);
    let _ = s.write_all(&p);
    let _ = s.flush();
}

fn mqtt_str(body: &[u8], at: usize) -> (String, usize) {
    let n = usize::from(u16::from_be_bytes([body[at], body[at + 1]]));
    (String::from_utf8_lossy(&body[at + 2..at + 2 + n]).into_owned(), at + 2 + n)
}

fn report(s: &mut Tls, v: &Value) {
    let mut body = Vec::new();
    let topic = format!("device/{SERIAL}/report");
    body.extend_from_slice(&u16::try_from(topic.len()).unwrap().to_be_bytes());
    body.extend_from_slice(topic.as_bytes());
    body.extend_from_slice(&serde_json::to_vec(v).unwrap());
    write_packet(s, 0x30, &body);
}

fn full_status(state: &str, task: &str) -> Value {
    json!({"print": {
        "command": "push_status", "msg": 0, "sequence_id": "0",
        "gcode_state": state, "mc_percent": 0, "mc_remaining_time": 47,
        "layer_num": 0, "total_layer_num": 240, "stg_cur": 2,
        "nozzle_temper": 31.5, "nozzle_target_temper": 220, "bed_temper": "40.2",
        "bed_target_temper": 65, "subtask_name": task, "gcode_file": "",
        "print_error": 0, "hms": [], "wifi_signal": "-52dBm"
    }})
}

fn mqtt_session(mut s: Tls, state: &MqttState) {
    let control = &state.control;
    let epoch = control.epoch.load(Ordering::SeqCst);
    let mut sent = control.pushed_len();
    let mut connected = false;
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 16 * 1024];
    let _ = s.sock.set_read_timeout(Some(Duration::from_millis(20)));
    loop {
        if control.epoch.load(Ordering::SeqCst) != epoch {
            let _ = s.sock.shutdown(std::net::Shutdown::Both);
            return;
        }
        if control.silent.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        if connected {
            let new: Vec<Value> = control.pushed.lock().unwrap()[sent..].to_vec();
            sent += new.len();
            for v in &new {
                report(&mut s, v);
            }
        }
        match s.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
        while let Some((header, body)) = take_packet(&mut buf) {
            if !mqtt_packet(&mut s, state, header, &body) {
                return;
            }
            if header >> 4 == 1 {
                connected = true;
                control.connects.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
}

/// Answers one packet; false to close the session.
fn mqtt_packet(s: &mut Tls, state: &MqttState, header: u8, body: &[u8]) -> bool {
    match header >> 4 {
        1 => {
            // CONNECT: protocol name, level, flags, keepalive, then
            // client id, user, password.
            let (_, at) = mqtt_str(body, 0);
            let (_, at) = mqtt_str(body, at + 4);
            let (user, at) = mqtt_str(body, at);
            let (password, _) = mqtt_str(body, at);
            let ok = user == "bblp" && password == state.password;
            write_packet(s, 0x20, &[0, if ok { 0 } else { 5 }]);
            ok
        }
        8 => {
            let (topic, _) = mqtt_str(body, 2);
            let code = if topic == format!("device/{SERIAL}/report") { 0 } else { 0x80 };
            write_packet(s, 0x90, &[body[0], body[1], code]);
            true
        }
        3 => {
            let qos = (header >> 1) & 3;
            let (topic, mut at) = mqtt_str(body, 0);
            if qos > 0 {
                write_packet(s, 0x40, &body[at..at + 2]);
                at += 2;
            }
            assert_eq!(topic, format!("device/{SERIAL}/request"));
            let v: Value = serde_json::from_slice(&body[at..]).unwrap();
            state.requests.lock().unwrap().push(v.clone());
            answer(s, &v, state.answer);
            true
        }
        12 => {
            write_packet(s, 0xD0, &[]);
            true
        }
        14 => false,
        _ => true,
    }
}

/// The `gcode_line` texts the printer got, in order.
pub fn gcode_lines(requests: &[Value]) -> Vec<String> {
    requests
        .iter()
        .filter(|r| r["print"]["command"] == "gcode_line")
        .filter_map(|r| r["print"]["param"].as_str().map(str::to_owned))
        .collect()
}

fn answer(s: &mut Tls, v: &Value, how: Answer) {
    if v["pushing"]["command"] == "pushall" {
        report(s, &full_status("IDLE", ""));
        return;
    }
    let p = &v["print"];
    match p["command"].as_str() {
        Some("project_file") => {
            let seq = p["sequence_id"].clone();
            match how {
                Answer::Start => {
                    // An unrelated delta first, then the answer and the state.
                    report(s, &json!({"print": {"command": "push_status", "wifi_signal": "-50dBm"}}));
                    report(s, &json!({"print": {"command": "project_file", "sequence_id": seq, "result": "success", "param": p["param"]}}));
                    report(s, &full_status("PREPARE", p["subtask_name"].as_str().unwrap_or("")));
                }
                Answer::Reject => report(
                    s,
                    &json!({"print": {"command": "project_file", "sequence_id": seq, "result": "fail",
                        "reason": "file not found", "err_code": 84_033_543}}),
                ),
                Answer::Silent => {}
            }
        }
        Some("pause") => report(s, &json!({"print": {"command": "push_status", "gcode_state": "PAUSE"}})),
        Some("resume") => report(s, &json!({"print": {"command": "push_status", "gcode_state": "RUNNING"}})),
        Some("stop") => report(s, &json!({"print": {"command": "push_status", "gcode_state": "FAILED", "print_error": 50_348_044}})),
        _ => {}
    }
}

/// A minimal sliced package.
pub fn package(bed_type: &str, filler: usize) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut out);
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("Metadata/plate_1.gcode", stored).unwrap();
    zip.write_all(b"; HEADER_BLOCK_START\nG28\n").unwrap();
    zip.write_all(&vec![b';'; filler]).unwrap();
    zip.start_file("Metadata/plate_1.json", stored).unwrap();
    zip.write_all(format!(r#"{{"bed_type":"{bed_type}"}}"#).as_bytes()).unwrap();
    zip.finish().unwrap();
    out.into_inner()
}
