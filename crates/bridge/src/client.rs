//! A blocking client of the daemon: `nudl remote` and the desktop app use it
//! over the local transport; the Android app will use it over iroh (#21),
//! which is why it takes any reader and writer.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::frame::{self, DATA_CHUNK, Frame, FrameReader, Next};
use crate::local::{Endpoint, default_endpoint_path};
use crate::protocol::{
    Answer, Body, Envelope, ErrorCode, Event, Failure, Message, Outcome, PrintOptions, PrintStage, Printed,
    PrinterInfo, Request, VERSION,
};

/// Why a request failed.
#[derive(Debug)]
pub enum ClientError {
    /// No daemon is running (no `bridge.json`, or nobody on its port).
    NotRunning,
    Io(io::Error),
    /// The daemon answered with an error.
    Refused(Box<Failure>),
    /// The daemon said something this client does not understand.
    Protocol(String),
    /// No answer in time.
    Timeout,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => write!(f, "the nudl bridge is not running (start it with `nudl bridge`)"),
            Self::Io(e) => write!(f, "{e}"),
            Self::Refused(e) => write!(f, "{}", e.message),
            Self::Protocol(e) => write!(f, "unexpected answer from the bridge: {e}"),
            Self::Timeout => write!(f, "the bridge did not answer in time"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<io::Error> for ClientError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl ClientError {
    /// The daemon's error code, when it refused the request.
    #[must_use]
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Refused(f) => Some(f.code),
            _ => None,
        }
    }
}

/// Sets the read timeout of the transport's reading half.
pub trait ReadTimeout {
    /// # Errors
    ///
    /// When the transport cannot.
    fn set_read_timeout(&self, d: Option<Duration>) -> io::Result<()>;
}

impl ReadTimeout for TcpStream {
    fn set_read_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, d)
    }
}

/// A connected client.
#[derive(Debug)]
pub struct Client<R, W> {
    reader: FrameReader<R>,
    writer: W,
    next_id: u64,
    events: VecDeque<Event>,
    /// How long a request may go without hearing from the daemon.
    pub timeout: Duration,
}

/// Over the local transport.
pub type LocalClient = Client<TcpStream, TcpStream>;

impl LocalClient {
    /// Connects to the daemon running on this PC (from `bridge.json`).
    ///
    /// # Errors
    ///
    /// [`ClientError::NotRunning`] when there is none.
    pub fn connect_local(client: &str) -> Result<Self, ClientError> {
        Self::connect_endpoint(&default_endpoint_path(), client)
    }

    /// Connects with the endpoint file at `path`.
    ///
    /// # Errors
    ///
    /// [`ClientError::NotRunning`] when there is no daemon.
    pub fn connect_endpoint(path: &Path, client: &str) -> Result<Self, ClientError> {
        let Some(e) = Endpoint::load(path)? else {
            return Err(ClientError::NotRunning);
        };
        Self::connect_tcp(SocketAddr::from((Ipv4Addr::LOCALHOST, e.port)), &e.token, client)
    }

    /// Connects to `addr` with `token`.
    ///
    /// # Errors
    ///
    /// [`ClientError::NotRunning`] when nobody listens there.
    pub fn connect_tcp(addr: SocketAddr, token: &str, client: &str) -> Result<Self, ClientError> {
        let stream = match TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
            Ok(s) => s,
            Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionRefused | io::ErrorKind::TimedOut) => {
                return Err(ClientError::NotRunning);
            }
            Err(e) => return Err(e.into()),
        };
        stream.set_nodelay(true)?;
        let reader = stream.try_clone()?;
        let mut c = Client::new(reader, stream);
        c.hello(client, Some(token))?;
        Ok(c)
    }
}

impl<R: Read + ReadTimeout, W: Write> Client<R, W> {
    /// A client over a stream's two halves; call [`Client::hello`] first.
    pub fn new(reader: R, writer: W) -> Self {
        Self {
            reader: FrameReader::new(reader),
            writer,
            next_id: 1,
            events: VecDeque::new(),
            timeout: Duration::from_secs(30),
        }
    }

    /// Introduces the client.
    ///
    /// # Errors
    ///
    /// [`ClientError::Refused`] with `unauthorized` on a wrong token.
    pub fn hello(&mut self, client: &str, token: Option<&str>) -> Result<Answer, ClientError> {
        self.request(Request::Hello {
            client: client.to_owned(),
            token: token.map(str::to_owned),
        })
    }

    /// The printers and their live state.
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn printers(&mut self) -> Result<Vec<PrinterInfo>, ClientError> {
        match self.request(Request::ListPrinters)? {
            Answer::Printers { printers } => Ok(printers),
            other => Err(ClientError::Protocol(format!("{other:?}"))),
        }
    }

    /// State events for `printers` (all when empty) from now on: read them
    /// with [`Client::next_event`].
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn subscribe(&mut self, printers: &[String]) -> Result<(), ClientError> {
        self.request(Request::Subscribe {
            printers: printers.to_vec(),
        })
        .map(drop)
    }

    /// Pauses, resumes, stops.
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn pause(&mut self, printer: &str) -> Result<(), ClientError> {
        self.request(Request::Pause {
            printer: printer.to_owned(),
        })
        .map(drop)
    }

    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn resume(&mut self, printer: &str) -> Result<(), ClientError> {
        self.request(Request::Resume {
            printer: printer.to_owned(),
        })
        .map(drop)
    }

    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn stop(&mut self, printer: &str) -> Result<(), ClientError> {
        self.request(Request::Stop {
            printer: printer.to_owned(),
        })
        .map(drop)
    }

    /// Stops the daemon (local transport only).
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn shutdown(&mut self) -> Result<(), ClientError> {
        self.request(Request::Shutdown).map(drop)
    }

    /// Uploads and prints `package`. `progress(stage, done, total)` follows
    /// it; the daemon checks the file and refuses one that fails (unless
    /// `force`) with [`ErrorCode::CheckFailed`] and the report.
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn print(
        &mut self,
        printer: &str,
        file_name: &str,
        package: &[u8],
        options: &PrintOptions,
        force: bool,
        mut progress: impl FnMut(PrintStage, u64, u64),
    ) -> Result<Printed, ClientError> {
        let id = self.send(Request::Print {
            printer: printer.to_owned(),
            file_name: file_name.to_owned(),
            size: package.len() as u64,
            options: options.clone(),
            force,
        })?;
        for chunk in package.chunks(DATA_CHUNK) {
            frame::write_data(&mut self.writer, id, chunk)?;
        }
        let answer = self.wait(id, &mut |e| {
            if let Event::Progress {
                id: of,
                stage,
                done,
                total,
            } = e
                && *of == id
            {
                progress(*stage, *done, *total);
                return true;
            }
            false
        })?;
        match answer {
            Answer::Printed(p) => Ok(p),
            other => Err(ClientError::Protocol(format!("{other:?}"))),
        }
    }

    /// The next event, waiting up to `timeout`.
    ///
    /// # Errors
    ///
    /// When the connection breaks.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>, ClientError> {
        if let Some(e) = self.events.pop_front() {
            return Ok(Some(e));
        }
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            match self.read(left)? {
                Some(Body::Event(e)) => return Ok(Some(e)),
                Some(Body::Response(_)) | None => {}
            }
        }
    }

    /// Sends any request and waits for its answer.
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn request(&mut self, request: Request) -> Result<Answer, ClientError> {
        self.request_version(VERSION, request)
    }

    /// [`Client::request`] with another protocol version (tests).
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn request_version(&mut self, v: u32, request: Request) -> Result<Answer, ClientError> {
        let id = self.send_version(v, request)?;
        self.wait(id, &mut |_| false)
    }

    fn send(&mut self, request: Request) -> Result<u64, ClientError> {
        self.send_version(VERSION, request)
    }

    fn send_version(&mut self, v: u32, request: Request) -> Result<u64, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let json = serde_json::to_vec(&Envelope { v, id, request }).map_err(|e| ClientError::Protocol(e.to_string()))?;
        frame::write_json(&mut self.writer, &json)?;
        Ok(id)
    }

    /// Reads until the response to `id`; events go to `take` first and are
    /// queued when it does not want them. The timeout restarts with every
    /// message (a long upload keeps sending progress).
    fn wait(&mut self, id: u64, take: &mut dyn FnMut(&Event) -> bool) -> Result<Answer, ClientError> {
        let timeout = self.timeout;
        loop {
            match self.read(timeout)? {
                Some(Body::Response(r)) if r.id == id => {
                    return match r.result {
                        Outcome::Ok(a) => Ok(a),
                        Outcome::Error(f) => Err(ClientError::Refused(Box::new(f))),
                    };
                }
                Some(Body::Response(_)) => {}
                Some(Body::Event(e)) => {
                    if !take(&e) {
                        self.events.push_back(e);
                    }
                }
                None => return Err(ClientError::Timeout),
            }
        }
    }

    /// One message, or `None` after `timeout`.
    fn read(&mut self, timeout: Duration) -> Result<Option<Body>, ClientError> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            self.reader.get_ref().set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
            match self.reader.poll()? {
                Next::Frame(Frame::Json(json)) => {
                    let m: Message =
                        serde_json::from_slice(&json).map_err(|e| ClientError::Protocol(e.to_string()))?;
                    return Ok(Some(m.body));
                }
                Next::Frame(Frame::Data { .. }) | Next::Timeout => {}
                Next::Closed => {
                    return Err(ClientError::Io(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "the bridge closed the connection",
                    )));
                }
            }
        }
    }
}
