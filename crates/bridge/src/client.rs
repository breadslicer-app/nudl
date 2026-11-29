//! A blocking client of the daemon: `nudl remote` and the desktop app use it
//! over the local transport; the Android app over iroh
//! ([`crate::remote::connect`]), which is why it takes any reader and writer.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use crate::frame::{self, DATA_CHUNK, Frame, FrameReader, Next};
use crate::protocol::{
    Answer, Body, CameraOp, ControlCommand, DeviceInfo, Envelope, ErrorCode, Event, Failure, FileEntry, FilesOp,
    MAX_DOWNLOAD, Message, Outcome, PrintOptions, PrintStage, Printed, PrinterInfo, RemoteStatus, Request, SessionInfo,
    VERSION,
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

/// What came from the daemon.
enum Incoming {
    Body(Body),
    Data(u64, Vec<u8>),
}

/// A connected client.
#[derive(Debug)]
pub struct Client<R, W> {
    reader: FrameReader<R>,
    writer: W,
    next_id: u64,
    events: VecDeque<Event>,
    /// Data frames nobody asked for yet (camera frames).
    data: VecDeque<(u64, Vec<u8>)>,
    /// How long a request may go without hearing from the daemon.
    pub timeout: Duration,
}

/// Camera frames kept at most while the caller reads something else (the
/// oldest go first).
const MAX_QUEUED_FRAMES: usize = 8;

/// Over the local transport.
pub type LocalClient = Client<TcpStream, TcpStream>;

#[cfg(feature = "daemon")]
impl LocalClient {
    /// Connects to the daemon running on this PC (from `bridge.json`).
    ///
    /// # Errors
    ///
    /// [`ClientError::NotRunning`] when there is none.
    pub fn connect_local(client: &str) -> Result<Self, ClientError> {
        Self::connect_endpoint(&crate::local::default_endpoint_path(), client)
    }

    /// Connects with the endpoint file at `path`.
    ///
    /// # Errors
    ///
    /// [`ClientError::NotRunning`] when there is no daemon.
    pub fn connect_endpoint(path: &std::path::Path, client: &str) -> Result<Self, ClientError> {
        let Some(e) = crate::local::Endpoint::load(path)? else {
            return Err(ClientError::NotRunning);
        };
        Self::connect_tcp(SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, e.port)), &e.token, client)
    }
}

impl LocalClient {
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
            data: VecDeque::new(),
            timeout: Duration::from_secs(30),
        }
    }

    /// The transport's reading half (an iroh stream says whether it goes
    /// through the relay).
    pub fn transport(&self) -> &R {
        self.reader.get_ref()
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

    /// One of #18's commands, over the daemon's connection to the printer.
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn control(&mut self, printer: &str, command: ControlCommand) -> Result<(), ClientError> {
        self.request(Request::Control {
            printer: printer.to_owned(),
            command,
        })
        .map(drop)
    }

    /// The files in `dir` of the printer's SD card (`""`: the root).
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn list_files(&mut self, printer: &str, dir: &str) -> Result<Vec<FileEntry>, ClientError> {
        match self.files(printer, FilesOp::List { dir: dir.to_owned() })? {
            Answer::Files { entries, .. } => Ok(entries),
            other => Err(ClientError::Protocol(format!("{other:?}"))),
        }
    }

    /// Any [`FilesOp`] but `Download` (that is [`Client::download`]).
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn files(&mut self, printer: &str, op: FilesOp) -> Result<Answer, ClientError> {
        self.request(Request::Files {
            printer: printer.to_owned(),
            op,
        })
    }

    /// A file of the SD card. `progress(bytes so far)`.
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn download(&mut self, printer: &str, path: &str, mut progress: impl FnMut(u64)) -> Result<Vec<u8>, ClientError> {
        let id = self.send(Request::Files {
            printer: printer.to_owned(),
            op: FilesOp::Download { path: path.to_owned() },
        })?;
        let mut bytes = Vec::new();
        let timeout = self.timeout;
        loop {
            match self.read_any(timeout)? {
                Some(Incoming::Data(of, chunk)) if of == id => {
                    if (bytes.len() + chunk.len()) as u64 > MAX_DOWNLOAD {
                        return Err(ClientError::Protocol("the file is too large".into()));
                    }
                    bytes.extend_from_slice(&chunk);
                    progress(bytes.len() as u64);
                }
                Some(Incoming::Data(of, chunk)) => self.queue_data(of, chunk),
                Some(Incoming::Body(Body::Response(r))) if r.id == id => {
                    return match r.result {
                        Outcome::Ok(Answer::Downloaded { size, .. }) if size == bytes.len() as u64 => Ok(bytes),
                        Outcome::Ok(other) => Err(ClientError::Protocol(format!("{other:?}"))),
                        Outcome::Error(f) => Err(ClientError::Refused(Box::new(f))),
                    };
                }
                Some(Incoming::Body(Body::Event(e))) => self.events.push_back(e),
                Some(Incoming::Body(Body::Response(_))) => {}
                None => return Err(ClientError::Timeout),
            }
        }
    }

    /// Starts the camera of `printer`: frames come with
    /// [`Client::next_frame`], tagged with the returned id. The daemon may
    /// lower `max_fps` (it caps connections through a relay): the second
    /// value is the cap it applies.
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn camera_start(&mut self, printer: &str, max_fps: Option<f32>) -> Result<(u64, f32), ClientError> {
        let id = self.send(Request::Camera {
            printer: printer.to_owned(),
            op: CameraOp::Start { max_fps },
        })?;
        match self.wait(id, &mut |_| false)? {
            Answer::CameraStarted { max_fps } => Ok((id, max_fps)),
            other => Err(ClientError::Protocol(format!("{other:?}"))),
        }
    }

    /// Stops this client's camera stream of `printer`.
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn camera_stop(&mut self, printer: &str) -> Result<(), ClientError> {
        self.request(Request::Camera {
            printer: printer.to_owned(),
            op: CameraOp::Stop,
        })?;
        self.data.clear();
        Ok(())
    }

    /// The next camera frame (request id, JPEG), waiting up to `timeout`.
    /// Events that come meanwhile are kept for [`Client::next_event`].
    ///
    /// # Errors
    ///
    /// When the connection breaks.
    pub fn next_frame(&mut self, timeout: Duration) -> Result<Option<(u64, Vec<u8>)>, ClientError> {
        if let Some(d) = self.data.pop_front() {
            return Ok(Some(d));
        }
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            match self.read_any(left)? {
                Some(Incoming::Data(id, bytes)) => return Ok(Some((id, bytes))),
                Some(Incoming::Body(Body::Event(e))) => self.events.push_back(e),
                Some(Incoming::Body(Body::Response(_))) | None => {}
            }
        }
    }

    /// A pairing ticket for a phone (local transport only): put
    /// [`Answer::Pairing`]'s `ticket` in a QR code; [`Event::Paired`] comes
    /// when a device uses it.
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn pairing(&mut self) -> Result<(String, u64), ClientError> {
        match self.request(Request::Pairing)? {
            Answer::Pairing { ticket, expires_in_s } => Ok((ticket, expires_in_s)),
            other => Err(ClientError::Protocol(format!("{other:?}"))),
        }
    }

    /// The paired devices (local transport only).
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn devices(&mut self) -> Result<Vec<DeviceInfo>, ClientError> {
        match self.request(Request::Devices)? {
            Answer::Devices { devices } => Ok(devices),
            other => Err(ClientError::Protocol(format!("{other:?}"))),
        }
    }

    /// Who is connected now (local transport only).
    ///
    /// # Errors
    ///
    /// As [`Client::request`]; an older daemon answers `unknown_request`.
    pub fn sessions(&mut self) -> Result<Vec<SessionInfo>, ClientError> {
        match self.request(Request::Sessions)? {
            Answer::Sessions { sessions } => Ok(sessions),
            other => Err(ClientError::Protocol(format!("{other:?}"))),
        }
    }

    /// The remote transport (local transport only).
    ///
    /// # Errors
    ///
    /// See [`ClientError`].
    pub fn remote_status(&mut self) -> Result<RemoteStatus, ClientError> {
        match self.request(Request::RemoteStatus)? {
            Answer::Remote(r) => Ok(r),
            other => Err(ClientError::Protocol(format!("{other:?}"))),
        }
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
        // A plate of several: the package of that plate alone, which any
        // daemon prints right (`crate::plate`).
        let single;
        let package = match options.plate {
            Some(n) if crate::plate::plates_in(package).len() > 1 => {
                single = crate::plate::single_plate(package, n)
                    .map_err(|e| ClientError::Io(io::Error::new(io::ErrorKind::InvalidInput, e)))?;
                single.as_slice()
            }
            _ => package,
        };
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

    /// One message, or `None` after `timeout`; data frames are queued.
    fn read(&mut self, timeout: Duration) -> Result<Option<Body>, ClientError> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            match self.read_any(left)? {
                Some(Incoming::Body(b)) => return Ok(Some(b)),
                Some(Incoming::Data(id, bytes)) => self.queue_data(id, bytes),
                None => {}
            }
        }
    }

    /// Keeps a data frame for [`Client::next_frame`], dropping the oldest
    /// past [`MAX_QUEUED_FRAMES`].
    fn queue_data(&mut self, id: u64, bytes: Vec<u8>) {
        if self.data.len() >= MAX_QUEUED_FRAMES {
            self.data.pop_front();
        }
        self.data.push_back((id, bytes));
    }

    /// One message or data frame, or `None` after `timeout`.
    fn read_any(&mut self, timeout: Duration) -> Result<Option<Incoming>, ClientError> {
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
                    return Ok(Some(Incoming::Body(m.body)));
                }
                Next::Frame(Frame::Data { id, bytes }) => return Ok(Some(Incoming::Data(id, bytes))),
                Next::Timeout => {}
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
