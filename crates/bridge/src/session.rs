//! One client connection, over any byte stream: the transport hands
//! [`serve`] the stream's two halves and says who the peer is.
//!
//! The reading half runs on the caller's thread; a writer thread sends the
//! responses and events; slow requests (commands, prints) run on threads of
//! their own, so a client can watch the state while its upload goes on.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, SyncSender};

use serde_json::Value;

use crate::daemon::Bridge;
use crate::frame::{self, Frame, FrameReader, Next};
use crate::link::Command;
use crate::protocol::{
    Answer, Body, ErrorCode, Event, Failure, MAX_PACKAGE, Message, Outcome, PrintOptions, PrintStage, Request,
    Response, SUPPORTED, VERSION,
};

/// Who is on the other end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Peer {
    /// A process on this PC (the local TCP transport).
    Local,
    /// A paired device, by its key (#21).
    Remote { id: String },
}

/// How the session checks `hello`.
#[derive(Clone, Debug)]
pub enum Auth {
    /// `hello` must carry this token (the local transport's `bridge.json`).
    Token(String),
    /// The transport authenticated the peer already (iroh's node keys).
    Trusted,
}

/// Events queued for a client before it starts losing them.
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
    let (tx, rx) = mpsc::sync_channel::<Body>(QUEUE);
    let writer = std::thread::Builder::new()
        .name("nudl-bridge-writer".into())
        .spawn(move || write_all(writer, &rx));
    let Ok(writer) = writer else { return };
    let mut s = Session {
        bridge: bridge.clone(),
        tx,
        peer: peer.clone(),
        auth: auth.clone(),
        authed: false,
        subscription: None,
        uploads: HashMap::new(),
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
            Ok(Next::Closed) => break,
            Err(_) => break,
        }
    }
    if let Some(id) = s.subscription.take() {
        bridge.unsubscribe(id);
    }
    // Let the writer send what is queued (a refusal before closing); it
    // ends when the last request running for this client is done.
    drop(s);
    let _ = writer.join();
}

fn write_all<W: Write>(mut w: W, rx: &Receiver<Body>) {
    for body in rx {
        let Ok(json) = serde_json::to_vec(&Message { v: VERSION, body }) else {
            continue;
        };
        if frame::write_json(&mut w, &json).is_err() {
            return;
        }
    }
}

struct Session {
    bridge: Bridge,
    tx: SyncSender<Body>,
    peer: Peer,
    auth: Auth,
    authed: bool,
    subscription: Option<u64>,
    uploads: HashMap<u64, Upload>,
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
        // Local clients come and go (the app asks every 15 s); remote ones
        // are worth a line.
        if let Peer::Remote { id } = &self.peer {
            self.bridge.log().info(&format!("client {client:?} connected (peer {id})"));
        }
        self.respond(
            id,
            Ok(Answer::Welcome {
                daemon: env!("CARGO_PKG_VERSION").to_owned(),
                protocol: VERSION,
                supported: SUPPORTED.to_vec(),
            }),
        );
        true
    }

    fn request(&mut self, id: u64, request: Request) {
        let not_yet = |issue: u32, what: &str| {
            Err(Failure::new(ErrorCode::NotImplemented, format!("{what} is not implemented yet (issue #{issue})")))
        };
        match request {
            Request::Hello { .. } => self.respond(
                id,
                Ok(Answer::Welcome {
                    daemon: env!("CARGO_PKG_VERSION").to_owned(),
                    protocol: VERSION,
                    supported: SUPPORTED.to_vec(),
                }),
            ),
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
            Request::Control { .. } => self.respond(id, not_yet(18, "full MQTT control")),
            Request::Files { .. } => self.respond(id, not_yet(19, "the SD card's files")),
            Request::Camera { .. } => self.respond(id, not_yet(20, "the camera")),
            Request::ClearBed { .. } => self.respond(id, not_yet(27, "clearing the bed")),
            Request::Shutdown => {
                if self.peer == Peer::Local {
                    self.respond(id, Ok(Answer::Done));
                    let b = self.bridge.clone();
                    std::thread::spawn(move || b.shutdown());
                } else {
                    self.respond(id, Err(Failure::new(ErrorCode::Forbidden, "only from this PC")));
                }
            }
        }
    }

    fn command(&self, id: u64, printer: String, cmd: Command) {
        let (b, tx) = (self.bridge.clone(), self.tx.clone());
        std::thread::spawn(move || respond(&tx, id, b.command(&printer, cmd)));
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
            let _ = self.tx.try_send(Body::Event(Event::Progress {
                id,
                stage: PrintStage::Receiving,
                done: got,
                total: up.size,
            }));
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
                let _ = tx.try_send(Body::Event(Event::Progress { id, stage, done, total }));
            };
            let result = b.print(&up.printer, &up.file_name, &up.bytes, &up.options, up.force, &mut progress);
            respond(&tx, id, result);
        });
    }
}

fn respond(tx: &SyncSender<Body>, id: u64, result: Result<Answer, Failure>) {
    let result = match result {
        Ok(a) => Outcome::Ok(a),
        Err(f) => Outcome::Error(f),
    };
    // Blocks while the client's queue is full: responses are never dropped.
    let _ = tx.send(Body::Response(Response { id, result }));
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
    )
}

/// Compares without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
