//! One client connection, over any byte stream: the transport hands
//! [`serve`] the stream's two halves and says who the peer is.
//!
//! The reading half runs on the caller's thread; a writer thread sends the
//! responses, events and data frames; slow requests (commands, prints,
//! files) run on threads of their own, so a client can watch the state
//! while its upload goes on.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};

use serde_json::Value;

use crate::daemon::Bridge;
use crate::frame::{self, DATA_CHUNK, Frame, FrameReader, Next};
use crate::link::Command;
use crate::protocol::{
    Answer, Body, CameraOp, ErrorCode, Event, Failure, FilesOp, MAX_DOWNLOAD, MAX_PACKAGE, Message, Outcome,
    PrintOptions, PrintStage, Request, Response, SUPPORTED, VERSION,
};

/// Who is on the other end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Peer {
    /// A process on this PC (the local TCP transport).
    Local,
    /// A paired device (the iroh transport), by its name in
    /// `bridge-peers.json` (iroh has checked its key).
    Remote { id: String },
}

/// How the session checks `hello`.
#[derive(Clone, Debug)]
pub enum Auth {
    /// `hello` must carry this token (the local transport's `bridge.json`).
    Token(String),
    /// The transport authenticated the peer already (iroh's keys).
    Trusted,
}

/// Says whether the connection goes through a relay right now.
pub type Relayed = Arc<dyn Fn() -> bool + Send + Sync>;

/// What the transport tells the session besides the peer.
#[derive(Clone, Default)]
pub struct Options {
    /// For remote peers: the camera is capped while this says true.
    pub relayed: Option<Relayed>,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options").field("relayed", &self.relayed.is_some()).finish()
    }
}

/// What the writer thread sends.
pub(crate) enum Out {
    Body(Body),
    /// A data frame; `in_flight` is decremented once it is written.
    Data {
        id: u64,
        bytes: Arc<[u8]>,
        in_flight: Option<Arc<AtomicUsize>>,
    },
}

impl std::fmt::Debug for Out {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Body(b) => f.debug_tuple("Body").field(b).finish(),
            Self::Data { id, bytes, .. } => write!(f, "Data({id}, {} bytes)", bytes.len()),
        }
    }
}

/// Messages queued for a client before events start getting lost.
const QUEUE: usize = 512;

/// A package being received.
#[derive(Debug)]
struct Upload {
    printer: String,
    file_name: String,
    options: PrintOptions,
    force: bool,
    size: u64,
    bytes: Vec<u8>,
    last_report: u64,
}

/// Serves one client until it leaves or the daemon stops.
pub fn serve<R: Read, W: Write + Send + 'static>(bridge: &Bridge, reader: R, writer: W, peer: &Peer, auth: &Auth) {
    serve_with(bridge, reader, writer, peer, auth, &Options::default());
}

/// [`serve`] with what the transport knows about the connection.
pub fn serve_with<R: Read, W: Write + Send + 'static>(
    bridge: &Bridge,
    reader: R,
    writer: W,
    peer: &Peer,
    auth: &Auth,
    options: &Options,
) {
    let (tx, rx) = mpsc::sync_channel::<Out>(QUEUE);
    let writer = std::thread::Builder::new()
        .name("nudl-bridge-writer".into())
        .spawn(move || write_all(writer, &rx));
    let Ok(writer) = writer else { return };
    let mut s = Session {
        bridge: bridge.clone(),
        tx,
        peer: peer.clone(),
        auth: auth.clone(),
        options: options.clone(),
        authed: false,
        registered: None,
        subscription: None,
        uploads: HashMap::new(),
        cameras: Vec::new(),
    };
    let mut frames = FrameReader::new(reader);
    loop {
        if bridge.stopped() {
            break;
        }
        match frames.poll() {
            Ok(Next::Frame(Frame::Json(json))) => {
                if !s.message(&json) {
                    break;
                }
            }
            Ok(Next::Frame(Frame::Data { id, bytes })) => s.data(id, &bytes),
            Ok(Next::Timeout) => {}
            Ok(Next::Closed) | Err(_) => break,
        }
    }
    if let Some(id) = s.subscription.take() {
        bridge.unsubscribe(id);
    }
    if let Some(id) = s.registered.take() {
        bridge.session_closed(id);
    }
    for (serial, token) in s.cameras.drain(..) {
        bridge.camera_stop(&serial, token);
    }
    // Let the writer send what is queued (a refusal before closing); it
    // ends when the last request running for this client is done.
    drop(s);
    let _ = writer.join();
}

fn write_all<W: Write>(mut w: W, rx: &Receiver<Out>) {
    for out in rx {
        let ok = match out {
            Out::Body(body) => {
                let Ok(json) = serde_json::to_vec(&Message { v: VERSION, body }) else {
                    continue;
                };
                frame::write_json(&mut w, &json).is_ok()
            }
            Out::Data { id, bytes, in_flight } => {
                let ok = frame::write_data(&mut w, id, &bytes).is_ok();
                if let Some(n) = in_flight {
                    n.fetch_sub(1, Ordering::SeqCst);
                }
                ok
            }
        };
        if !ok {
            return;
        }
    }
}

struct Session {
    bridge: Bridge,
    tx: SyncSender<Out>,
    peer: Peer,
    auth: Auth,
    options: Options,
    authed: bool,
    /// Its id among the connected ([`Bridge::session_opened`]).
    registered: Option<u64>,
    subscription: Option<u64>,
    uploads: HashMap<u64, Upload>,
    /// Camera viewers: (printer serial, token).
    cameras: Vec<(String, u64)>,
}

impl Session {
    fn respond(&self, id: u64, result: Result<Answer, Failure>) {
        respond(&self.tx, id, result);
    }

    /// Handles one JSON frame; false to close the connection.
    fn message(&mut self, json: &[u8]) -> bool {
        let Ok(v) = serde_json::from_slice::<Value>(json) else {
            self.respond(0, Err(Failure::new(ErrorCode::BadRequest, "not JSON")));
            return self.authed;
        };
        let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
        let Some(version) = v.get("v").and_then(Value::as_u64) else {
            self.respond(id, Err(Failure::new(ErrorCode::BadRequest, "no protocol version (\"v\")")));
            return self.authed;
        };
        if !SUPPORTED.iter().any(|&s| u64::from(s) == version) {
            self.respond(
                id,
                Err(Failure {
                    supported: SUPPORTED.to_vec(),
                    ..Failure::new(
                        ErrorCode::UnsupportedVersion,
                        format!("protocol version {version} is not supported (this daemon speaks {SUPPORTED:?})"),
                    )
                }),
            );
            return true;
        }
        let raw = v.get("request").cloned().unwrap_or(Value::Null);
        let request = match serde_json::from_value::<Request>(raw.clone()) {
            Ok(r) => r,
            Err(e) => {
                let known = raw.get("type").and_then(Value::as_str).is_some_and(is_known);
                let code = if known || raw.get("type").is_none() {
                    ErrorCode::BadRequest
                } else {
                    ErrorCode::UnknownRequest
                };
                self.respond(id, Err(Failure::new(code, e.to_string())));
                return self.authed;
            }
        };
        if !self.authed {
            return self.hello(id, request);
        }
        self.request(id, request);
        true
    }

    fn welcome(&self) -> Answer {
        Answer::Welcome {
            daemon: env!("CARGO_PKG_VERSION").to_owned(),
            protocol: VERSION,
            supported: SUPPORTED.to_vec(),
            relay: match self.peer {
                Peer::Remote { .. } => self.bridge.remote().and_then(|r| r.relay()),
                Peer::Local => None,
            },
        }
    }

    fn hello(&mut self, id: u64, request: Request) -> bool {
        let Request::Hello { client, token } = request else {
            self.respond(id, Err(Failure::new(ErrorCode::Unauthorized, "say hello first")));
            return false;
        };
        let ok = match &self.auth {
            Auth::Trusted => true,
            Auth::Token(want) => token.as_deref().is_some_and(|t| same(t.as_bytes(), want.as_bytes())),
        };
        if !ok {
            self.bridge.log().warn(&format!("refused a client ({client:?}): wrong token"));
            self.respond(id, Err(Failure::new(ErrorCode::Unauthorized, "wrong token")));
            return false;
        }
        self.authed = true;
        self.registered = Some(self.bridge.session_opened(&self.peer, &client));
        // Local clients come and go (the app asks every 15 s); remote ones
        // are worth a line.
        if let Peer::Remote { id } = &self.peer {
            self.bridge.log().info(&format!("client {client:?} connected (device {id})"));
        }
        self.respond(id, Ok(self.welcome()));
        true
    }

    fn local_only(&self, id: u64) -> bool {
        if self.peer == Peer::Local {
            return true;
        }
        self.respond(id, Err(Failure::new(ErrorCode::Forbidden, "only from this PC")));
        false
    }

    fn request(&mut self, id: u64, request: Request) {
        let not_yet = |issue: u32, what: &str| {
            Err(Failure::new(ErrorCode::NotImplemented, format!("{what} is not implemented yet (issue #{issue})")))
        };
        match request {
            Request::Hello { .. } => self.respond(id, Ok(self.welcome())),
            Request::ListPrinters => self.respond(
                id,
                Ok(Answer::Printers {
                    printers: self.bridge.printers(),
                }),
            ),
            Request::Subscribe { printers } => {
                if let Some(old) = self.subscription.take() {
                    self.bridge.unsubscribe(old);
                }
                self.respond(id, Ok(Answer::Done));
                self.subscription = Some(self.bridge.subscribe(printers, self.tx.clone()));
            }
            Request::Unsubscribe => {
                if let Some(old) = self.subscription.take() {
                    self.bridge.unsubscribe(old);
                }
                self.respond(id, Ok(Answer::Done));
            }
            Request::Pause { printer } => self.command(id, printer, Command::Pause),
            Request::Resume { printer } => self.command(id, printer, Command::Resume),
            Request::Stop { printer } => self.command(id, printer, Command::Stop),
            Request::Print {
                printer,
                file_name,
                size,
                options,
                force,
            } => {
                if size > MAX_PACKAGE {
                    self.respond(
                        id,
                        Err(Failure::new(ErrorCode::BadRequest, format!("the file is over {MAX_PACKAGE} bytes"))),
                    );
                    return;
                }
                let upload = Upload {
                    printer,
                    file_name,
                    options,
                    force,
                    size,
                    bytes: Vec::with_capacity(usize::try_from(size).unwrap_or(0)),
                    last_report: 0,
                };
                if size == 0 {
                    self.finish(id, upload);
                } else {
                    self.uploads.insert(id, upload);
                }
            }
            Request::Control { printer, command } => {
                let (b, tx) = (self.bridge.clone(), self.tx.clone());
                std::thread::spawn(move || respond(&tx, id, b.control(&printer, &command)));
            }
            Request::Files { printer, op } => self.files(id, printer, op),
            Request::Camera { printer, op } => self.camera(id, &printer, op),
            Request::ClearBed { .. } => self.respond(id, not_yet(27, "clearing the bed")),
            Request::Shutdown => {
                if self.local_only(id) {
                    self.respond(id, Ok(Answer::Done));
                    let b = self.bridge.clone();
                    std::thread::spawn(move || b.shutdown());
                }
            }
            Request::Pairing => {
                if self.local_only(id) {
                    let result = match self.bridge.remote() {
                        Some(r) => r
                            .start_pairing(self.tx.clone())
                            .map(|(ticket, expires_in_s)| Answer::Pairing { ticket, expires_in_s }),
                        None => Err(self.remote_off()),
                    };
                    self.respond(id, result);
                }
            }
            Request::Devices => {
                if self.local_only(id) {
                    let result = match self.bridge.remote() {
                        Some(r) => Ok(Answer::Devices { devices: r.devices() }),
                        None => Err(self.remote_off()),
                    };
                    self.respond(id, result);
                }
            }
            Request::RemoteStatus => {
                if self.local_only(id) {
                    self.respond(id, Ok(Answer::Remote(self.bridge.remote_status())));
                }
            }
            Request::Sessions => {
                if self.local_only(id) {
                    self.respond(
                        id,
                        Ok(Answer::Sessions {
                            sessions: self.bridge.sessions(),
                        }),
                    );
                }
            }
        }
    }

    fn remote_off(&self) -> Failure {
        let why = self
            .bridge
            .remote_status()
            .error
            .unwrap_or_else(|| "it is switched off (nudl bridge remote on)".into());
        Failure::new(ErrorCode::Unavailable, format!("remote access is off: {why}"))
    }

    fn command(&self, id: u64, printer: String, cmd: Command) {
        let (b, tx) = (self.bridge.clone(), self.tx.clone());
        std::thread::spawn(move || respond(&tx, id, b.command(&printer, cmd)));
    }

    fn files(&self, id: u64, printer: String, op: FilesOp) {
        let (b, tx) = (self.bridge.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let result = match op {
                FilesOp::List { dir } => b.list_files(&printer, &dir),
                FilesOp::Delete { path } => b.delete_file(&printer, &path),
                FilesOp::Print { path, options } => b.print_sd(&printer, &path, &options),
                FilesOp::Download { path } => {
                    let mut sent = 0_u64;
                    let mut pending = Vec::with_capacity(DATA_CHUNK);
                    let mut sink = |chunk: &[u8]| -> std::io::Result<()> {
                        sent += chunk.len() as u64;
                        if sent > MAX_DOWNLOAD {
                            return Err(std::io::Error::other(format!("the file is over {MAX_DOWNLOAD} bytes")));
                        }
                        pending.extend_from_slice(chunk);
                        if pending.len() >= DATA_CHUNK {
                            send_data(&tx, id, &mut pending)?;
                        }
                        Ok(())
                    };
                    let res = b.download(&printer, &path, &mut sink);
                    res.and_then(|size| {
                        send_data(&tx, id, &mut pending)
                            .map_err(|e| Failure::new(ErrorCode::PrinterError, e.to_string()))?;
                        Ok(Answer::Downloaded { path, size })
                    })
                }
            };
            respond(&tx, id, result);
        });
    }

    fn camera(&mut self, id: u64, printer: &str, op: CameraOp) {
        match op {
            CameraOp::Start { max_fps } => {
                let relayed = self.options.relayed.clone();
                match self.bridge.camera_start(printer, id, self.tx.clone(), max_fps, relayed) {
                    Ok((serial, token, cap)) => {
                        // The answer first: frames carry this request's id.
                        self.respond(id, Ok(Answer::CameraStarted { max_fps: cap }));
                        self.cameras.push((serial, token));
                    }
                    Err(f) => self.respond(id, Err(f)),
                }
            }
            CameraOp::Stop => match self.bridge.serial_of(printer) {
                Ok(serial) => {
                    for (s, token) in &self.cameras {
                        if *s == serial {
                            self.bridge.camera_stop(s, *token);
                        }
                    }
                    self.cameras.retain(|(s, _)| *s != serial);
                    self.respond(id, Ok(Answer::Done));
                }
                Err(f) => self.respond(id, Err(f)),
            },
        }
    }

    /// Bytes for the upload `id`; ignored when there is none (a request
    /// that was refused before its data came).
    fn data(&mut self, id: u64, bytes: &[u8]) {
        let Some(up) = self.uploads.get_mut(&id) else { return };
        up.bytes.extend_from_slice(bytes);
        let got = up.bytes.len() as u64;
        if got > up.size {
            self.uploads.remove(&id);
            self.respond(id, Err(Failure::new(ErrorCode::BadRequest, "more bytes than the request said")));
            return;
        }
        if got == up.size {
            if let Some(up) = self.uploads.remove(&id) {
                self.finish(id, up);
            }
        } else if got - up.last_report >= up.size / 50 {
            up.last_report = got;
            let _ = self.tx.try_send(Out::Body(Body::Event(Event::Progress {
                id,
                stage: PrintStage::Receiving,
                done: got,
                total: up.size,
            })));
        }
    }

    /// Checks and sends a whole package, on its own thread.
    fn finish(&self, id: u64, up: Upload) {
        let (b, tx) = (self.bridge.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let mut last = (PrintStage::Receiving, u64::MAX);
            let mut progress = |stage: PrintStage, done: u64, total: u64| {
                let pct = (done * 100).checked_div(total).unwrap_or(0);
                if (stage, pct) == last {
                    return;
                }
                last = (stage, pct);
                let _ = tx.try_send(Out::Body(Body::Event(Event::Progress { id, stage, done, total })));
            };
            let result = b.print(&up.printer, &up.file_name, &up.bytes, &up.options, up.force, &mut progress);
            respond(&tx, id, result);
        });
    }
}

/// Sends what `pending` holds as one data frame (blocking: downloads are
/// never dropped).
fn send_data(tx: &SyncSender<Out>, id: u64, pending: &mut Vec<u8>) -> std::io::Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let bytes: Arc<[u8]> = std::mem::take(pending).into();
    tx.send(Out::Data {
        id,
        bytes,
        in_flight: None,
    })
    .map_err(|_| std::io::Error::other("the client left"))
}

fn respond(tx: &SyncSender<Out>, id: u64, result: Result<Answer, Failure>) {
    let result = match result {
        Ok(a) => Outcome::Ok(a),
        Err(f) => Outcome::Error(f),
    };
    // Blocks while the client's queue is full: responses are never dropped.
    let _ = tx.send(Out::Body(Body::Response(Response { id, result })));
}

/// Request types of this version (to tell a malformed one from a new one).
fn is_known(t: &str) -> bool {
    matches!(
        t,
        "hello"
            | "list_printers"
            | "subscribe"
            | "unsubscribe"
            | "pause"
            | "resume"
            | "stop"
            | "print"
            | "control"
            | "files"
            | "camera"
            | "clear_bed"
            | "shutdown"
            | "pairing"
            | "devices"
            | "remote_status"
            | "sessions"
    )
}

/// Compares without stopping at the first difference.
pub(crate) fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
