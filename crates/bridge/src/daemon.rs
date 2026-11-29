//! The daemon's core, independent of any transport: the printers' links,
//! the subscribers, and what each request does.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use nudl_send::sd::Sd;
use nudl_send::{Pins, Printer, PrinterStore};

use crate::camera::CameraHub;
use crate::link::{Command, LinkTiming, PrinterLink};
use crate::log::Log;
use crate::protocol::{
    Answer, Axis, Body, CheckIssue, CheckSummary, Confirmation, ControlCommand, ErrorCode, Event, Failure, Fan,
    FileEntry, PrintOptions, PrintStage, Printed, PrinterInfo, RemoteStatus, SessionInfo, SessionKind,
};
use crate::remote::server::RemoteShared;
use crate::session::{Out, Peer, Relayed};

/// Runs `nudl check` on a package (replaceable in tests).
pub type Checker = fn(&[u8]) -> Result<CheckSummary, String>;

/// How the daemon runs.
#[derive(Clone, Debug)]
pub struct Config {
    /// The saved printers (`%APPDATA%\nudl\printers.json`); re-read when it
    /// changes.
    pub store: PathBuf,
    /// How often to look at the store for changes.
    pub store_poll: Duration,
    pub timing: LinkTiming,
    pub check: Checker,
    /// Start prints over the daemon's own MQTT connection (one client on
    /// the printer). Off: a short second session, as `nudl send`.
    pub start_on_link: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            store: nudl_send::store::default_path(),
            store_poll: Duration::from_secs(2),
            timing: LinkTiming::default(),
            check: nudl_check_summary,
            start_on_link: true,
        }
    }
}

/// `nudl check`, as a summary.
///
/// # Errors
///
/// When the file is not a package at all.
pub fn nudl_check_summary(bytes: &[u8]) -> Result<CheckSummary, String> {
    let report = nudl_check::check_bytes(bytes).map_err(|e| e.to_string())?;
    Ok(CheckSummary {
        passes: report.passes(),
        errors: report.count(nudl_check::Severity::Error),
        warnings: report.count(nudl_check::Severity::Warning),
        issues: report
            .issues
            .iter()
            .map(|i| CheckIssue {
                severity: i.severity.to_string(),
                code: i.code.to_owned(),
                message: i.message.clone(),
            })
            .collect(),
        text: nudl_check::compare::render_check("package", &report),
    })
}

/// A subscriber: where its events go, and which printers it wants.
#[derive(Debug)]
struct Subscriber {
    id: u64,
    printers: Vec<String>,
    tx: SyncSender<Out>,
}

/// What the links and sessions share.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) config: Config,
    pub(crate) log: Arc<Log>,
    subscribers: Mutex<Vec<Subscriber>>,
    next_subscriber: AtomicU64,
    store_lock: Mutex<()>,
    stop: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// Sends a printer's new state to its subscribers. A subscriber that
    /// does not keep up loses events (its queue is full), never blocks a
    /// printer.
    pub(crate) fn publish(&self, info: &PrinterInfo) {
        let mut subs = lock(&self.subscribers);
        subs.retain(|s| {
            if !s.printers.is_empty() && !s.printers.contains(&info.id) {
                return true;
            }
            match s.tx.try_send(Out::Body(Body::Event(Event::State {
                printer: Box::new(info.clone()),
            }))) {
                Ok(()) | Err(TrySendError::Full(_)) => true,
                Err(TrySendError::Disconnected(_)) => false,
            }
        });
    }

    /// Records certificate pins seen for `serial` in the store.
    pub(crate) fn save_pins(&self, serial: &str, pins: &Pins) {
        let _guard = lock(&self.store_lock);
        let path = &self.config.store;
        match PrinterStore::load(path) {
            Ok(mut store) => {
                if store.update_pins(serial, pins)
                    && let Err(e) = store.save(path)
                {
                    self.log.warn(&format!("cannot save the certificate pins: {e}"));
                }
            }
            Err(e) => self.log.warn(&format!("cannot read the printers: {e}")),
        }
    }

    pub(crate) fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

/// The running daemon. Cheap to clone; transports hold one each.
#[derive(Clone, Debug)]
pub struct Bridge {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    shared: Arc<Shared>,
    links: Mutex<Vec<Arc<PrinterLink>>>,
    cameras: Mutex<HashMap<String, Arc<CameraHub>>>,
    /// When the store was last read (modification time, length).
    store_seen: Mutex<Option<(SystemTime, u64)>>,
    watcher: Mutex<Option<JoinHandle<()>>>,
    remote: Mutex<Option<Arc<RemoteShared>>>,
    remote_error: Mutex<Option<String>>,
    /// The sessions past `hello`, by id: who, what it said, since when.
    sessions: Mutex<HashMap<u64, (Peer, String, Instant)>>,
}

impl Bridge {
    /// Reads the saved printers and connects to each.
    #[must_use]
    pub fn start(config: Config, log: Arc<Log>) -> Self {
        let shared = Arc::new(Shared {
            config,
            log,
            subscribers: Mutex::default(),
            next_subscriber: AtomicU64::new(1),
            store_lock: Mutex::default(),
            stop: AtomicBool::new(false),
        });
        let bridge = Self {
            inner: Arc::new(Inner {
                shared,
                links: Mutex::default(),
                cameras: Mutex::default(),
                store_seen: Mutex::default(),
                watcher: Mutex::default(),
                remote: Mutex::default(),
                remote_error: Mutex::default(),
                sessions: Mutex::default(),
            }),
        };
        bridge.reload();
        let b = bridge.clone();
        let watcher = std::thread::Builder::new()
            .name("nudl-bridge-store".into())
            .spawn(move || {
                while !b.stopped() {
                    let until = Instant::now() + b.inner.shared.config.store_poll;
                    while Instant::now() < until && !b.stopped() {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    if !b.stopped() {
                        b.reload_if_changed();
                    }
                }
            });
        if let Ok(w) = watcher {
            *lock(&bridge.inner.watcher) = Some(w);
        }
        bridge
    }

    pub(crate) fn log(&self) -> &Log {
        &self.inner.shared.log
    }

    pub(crate) fn log_arc(&self) -> Arc<Log> {
        Arc::clone(&self.inner.shared.log)
    }

    #[must_use]
    pub fn stopped(&self) -> bool {
        self.inner.shared.stopping()
    }

    /// Stops every link (transports see [`Bridge::stopped`]).
    pub fn shutdown(&self) {
        if self.inner.shared.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        self.log().info("stopping");
        if let Some(w) = lock(&self.inner.watcher).take() {
            let _ = w.join();
        }
        let cams: Vec<_> = lock(&self.inner.cameras).drain().map(|(_, c)| c).collect();
        for c in cams {
            c.shutdown();
        }
        let links: Vec<_> = lock(&self.inner.links).drain(..).collect();
        for l in links {
            l.shutdown();
        }
    }

    /// A fresh id (subscriptions, camera viewers).
    pub(crate) fn next_id(&self) -> u64 {
        self.inner.shared.next_subscriber.fetch_add(1, Ordering::SeqCst)
    }

    fn reload_if_changed(&self) {
        let seen = std::fs::metadata(&self.inner.shared.config.store)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        if seen != *lock(&self.inner.store_seen) {
            self.reload();
        }
    }

    /// Re-reads the store: links for new printers, none for removed ones,
    /// a fresh one for a printer whose address or code changed.
    fn reload(&self) {
        let path = &self.inner.shared.config.store;
        let seen = std::fs::metadata(path)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        let store = match PrinterStore::load(path) {
            Ok(s) => s,
            Err(e) => {
                self.log().warn(&format!("cannot read the printers: {e}"));
                return;
            }
        };
        *lock(&self.inner.store_seen) = seen;
        self.log().set_secrets(store.printers.iter().map(|p| p.access_code.clone()));
        let mut links = lock(&self.inner.links);
        let mut keep = Vec::new();
        let mut gone = Vec::new();
        for l in links.drain(..) {
            let old = l.printer();
            match store.printers.iter().find(|p| p.serial == old.serial) {
                Some(p) if same_connection(p, &old) => keep.push(l),
                _ => gone.push(l),
            }
        }
        for p in &store.printers {
            if !keep.iter().any(|l| l.serial() == p.serial) {
                self.log().info(&format!("printer {} ({}, serial {})", p.name, p.ip, p.serial));
                keep.push(PrinterLink::start(p.clone(), &self.inner.shared));
            }
        }
        *links = keep;
        drop(links);
        for l in gone {
            if let Some(c) = lock(&self.inner.cameras).remove(&l.serial()) {
                c.shutdown();
            }
            l.shutdown();
        }
        if store.printers.is_empty() {
            self.log().info("no printers saved yet (nudl printers add ...)");
        }
    }

    /// The printers and their state.
    #[must_use]
    pub fn printers(&self) -> Vec<PrinterInfo> {
        lock(&self.inner.links).iter().map(|l| l.info()).collect()
    }

    fn link(&self, id: &str) -> Result<Arc<PrinterLink>, Failure> {
        lock(&self.inner.links)
            .iter()
            .find(|l| {
                let p = l.printer();
                p.serial == id || p.name.eq_ignore_ascii_case(id)
            })
            .cloned()
            .ok_or_else(|| Failure::new(ErrorCode::NoSuchPrinter, format!("no saved printer {id:?}")))
    }

    /// Registers a subscriber; it gets the current state of each printer
    /// first. Returns its id for [`Bridge::unsubscribe`].
    pub(crate) fn subscribe(&self, printers: Vec<String>, tx: SyncSender<Out>) -> u64 {
        let id = self.next_id();
        // Under the subscribers' lock: no state change slips in between the
        // snapshot and the registration.
        let mut subs = lock(&self.inner.shared.subscribers);
        for info in self.printers() {
            if printers.is_empty() || printers.contains(&info.id) {
                let _ = tx.try_send(Out::Body(Body::Event(Event::State {
                    printer: Box::new(info),
                })));
            }
        }
        subs.push(Subscriber { id, printers, tx });
        id
    }

    pub(crate) fn unsubscribe(&self, id: u64) {
        lock(&self.inner.shared.subscribers).retain(|s| s.id != id);
    }

    fn online_link(&self, printer: &str) -> Result<Arc<PrinterLink>, Failure> {
        let link = self.link(printer)?;
        if !link.online() {
            return Err(Failure::new(ErrorCode::PrinterOffline, "the printer is not connected"));
        }
        Ok(link)
    }

    /// Pause, resume or stop.
    pub(crate) fn command(&self, printer: &str, cmd: Command) -> Result<Answer, Failure> {
        let link = self.online_link(printer)?;
        self.log().info(&format!("{}: {cmd:?}", link.printer().name));
        link.command(cmd, Duration::from_secs(10))
            .map(|_| Answer::Done)
            .map_err(|e| Failure::new(ErrorCode::PrinterError, e))
    }

    /// One of #18's commands, over the printer's link.
    pub(crate) fn control(&self, printer: &str, command: &ControlCommand) -> Result<Answer, Failure> {
        let link = self.online_link(printer)?;
        let moves = matches!(
            command,
            ControlCommand::Home
                | ControlCommand::Move { .. }
                | ControlCommand::LoadFilament { .. }
                | ControlCommand::UnloadFilament { .. }
        );
        if moves && link.printing() {
            return Err(Failure::new(ErrorCode::Busy, "the printer is printing: no moves or filament changes now"));
        }
        let c = to_control(command)?;
        // The log says what, never the G-code's text in full.
        let what = match &c {
            nudl_send::Control::Gcode(g) => format!("G-code ({} lines)", g.lines().count()),
            other => format!("{other:?}"),
        };
        self.log().info(&format!("{}: {what}", link.printer().name));
        link.command(Command::Control(c), Duration::from_secs(10))
            .map(|_| Answer::Done)
            .map_err(|e| Failure::new(ErrorCode::PrinterError, e))
    }

    /// An SD card session with `printer` (its FTPS pin saved on first use).
    fn sd(&self, printer: &str) -> Result<(Arc<PrinterLink>, Sd), Failure> {
        let link = self.link(printer)?;
        let p = link.printer();
        let sd = Sd::open(&p).map_err(|e| self.printer_error(&p, &e))?;
        if p.pins.ftps.is_none()
            && let Some(f) = sd.fingerprint()
        {
            let pins = Pins {
                ftps: Some(f),
                ..Pins::default()
            };
            link.set_pins(&pins);
            self.inner.shared.save_pins(&p.serial, &pins);
        }
        Ok((link, sd))
    }

    fn printer_error(&self, p: &Printer, e: &nudl_send::Error) -> Failure {
        let msg = self.log().redact(&e.to_string());
        self.log().warn(&format!("{}: {msg}", p.name));
        Failure::new(ErrorCode::PrinterError, msg)
    }

    /// What is in `dir` of the SD card.
    pub(crate) fn list_files(&self, printer: &str, dir: &str) -> Result<Answer, Failure> {
        let (link, mut sd) = self.sd(printer)?;
        let entries = sd.list(dir).map_err(|e| self.printer_error(&link.printer(), &e));
        sd.close();
        let dir = dir.trim_matches(['/', '\\']).to_owned();
        Ok(Answer::Files {
            entries: entries?
                .into_iter()
                .map(|e| FileEntry {
                    path: if dir.is_empty() { e.name.clone() } else { format!("{dir}/{}", e.name) },
                    name: e.name,
                    is_dir: e.is_dir,
                    size: e.size,
                    modified: e.modified,
                })
                .collect(),
            dir,
        })
    }

    pub(crate) fn delete_file(&self, printer: &str, path: &str) -> Result<Answer, Failure> {
        let (link, mut sd) = self.sd(printer)?;
        let p = link.printer();
        if link.printing()
            && link
                .info()
                .state
                .and_then(|s| s.task_name)
                .is_some_and(|t| path.contains(&t))
        {
            sd.close();
            return Err(Failure::new(ErrorCode::Busy, "the printer is printing that file"));
        }
        let res = sd.delete(path).map_err(|e| self.printer_error(&p, &e));
        sd.close();
        res?;
        self.log().info(&format!("{}: deleted {path} from the SD card", p.name));
        Ok(Answer::Done)
    }

    /// Streams `path` from the SD card into `sink`; returns its size.
    pub(crate) fn download(
        &self,
        printer: &str,
        path: &str,
        sink: &mut dyn FnMut(&[u8]) -> std::io::Result<()>,
    ) -> Result<u64, Failure> {
        let (link, mut sd) = self.sd(printer)?;
        let res = sd.retrieve(path, sink).map_err(|e| self.printer_error(&link.printer(), &e));
        sd.close();
        res
    }

    /// Starts a package already on the SD card.
    pub(crate) fn print_sd(&self, printer: &str, path: &str, options: &PrintOptions) -> Result<Answer, Failure> {
        let link = self.online_link(printer)?;
        let p = link.printer();
        if link.printing() {
            return Err(Failure::new(ErrorCode::Busy, "the printer is printing"));
        }
        let up = nudl_send::prepare_sd_print(&p, path, &options.to_job_options())
            .map_err(|e| self.printer_error(&p, &e))?;
        self.log().info(&format!("{}: printing {path} from the SD card", p.name));
        let confirmation = self.start_job(&link, &p, &up)?;
        Ok(Answer::Printed(Printed {
            file: up.file,
            plate: up.plate,
            bed_type: up.bed_type,
            confirmation,
            check: CheckSummary::default(),
            forced: false,
            upload_ms: 0,
        }))
    }

    /// Starts an uploaded package: over the link, or on a session of its
    /// own (`start_on_link` off).
    fn start_job(
        &self,
        link: &Arc<PrinterLink>,
        p: &Printer,
        up: &nudl_send::Uploaded,
    ) -> Result<Confirmation, Failure> {
        let confirmation = if self.inner.shared.config.start_on_link && link.online() {
            let wait = up.opts.confirm_timeout + Duration::from_secs(10);
            match link.command(Command::Start(Box::new(up.clone())), wait) {
                Ok(Some(c)) => c,
                Ok(None) => nudl_send::Confirmation::Unconfirmed,
                Err(e) => {
                    self.log().warn(&format!("{}: start failed: {e}", p.name));
                    return Err(Failure::new(ErrorCode::PrinterError, e));
                }
            }
        } else {
            let sent = nudl_send::start(p, up).map_err(|e| self.printer_error(p, &e))?;
            if sent.pins.mqtt.is_some() && sent.pins.mqtt != p.pins.mqtt {
                link.set_pins(&sent.pins);
                self.inner.shared.save_pins(&p.serial, &sent.pins);
            }
            sent.confirmation
        };
        Ok(match confirmation {
            nudl_send::Confirmation::Started(state) => Confirmation::Started {
                state: format!("{state:?}").to_ascii_uppercase(),
            },
            nudl_send::Confirmation::Accepted => Confirmation::Accepted,
            nudl_send::Confirmation::Unconfirmed => Confirmation::Unconfirmed,
        })
    }

    /// Checks, uploads and starts `package`. `progress(stage, done, total)`.
    pub(crate) fn print(
        &self,
        printer: &str,
        file_name: &str,
        package: &[u8],
        options: &PrintOptions,
        force: bool,
        progress: &mut dyn FnMut(PrintStage, u64, u64),
    ) -> Result<Answer, Failure> {
        let link = self.link(printer)?;
        let p = link.printer();
        progress(PrintStage::Checking, 0, 0);
        let check = (self.inner.shared.config.check)(package).map_err(|e| Failure {
            check: None,
            ..Failure::new(ErrorCode::CheckFailed, format!("cannot check the file: {e}"))
        })?;
        if !check.passes && !force {
            self.log().warn(&format!("{}: refused {file_name}: it fails the check", p.name));
            return Err(Failure {
                check: Some(Box::new(check)),
                ..Failure::new(ErrorCode::CheckFailed, "the file fails nudl check (force to send it anyway)")
            });
        }
        if link.printing() {
            return Err(Failure::new(ErrorCode::Busy, "the printer is printing"));
        }
        let Ok(_sending) = link.sending.try_lock() else {
            return Err(Failure::new(ErrorCode::Busy, "another upload to this printer is going on"));
        };
        self.log().info(&format!(
            "{}: sending {file_name} ({} bytes){}",
            p.name,
            package.len(),
            if check.passes { "" } else { ", failing the check (forced)" }
        ));
        let opts = options.to_job_options();
        let up = nudl_send::upload(&p, package, file_name, &opts, |done, total| {
            progress(PrintStage::Uploading, done, total);
        })
        .map_err(|e| self.printer_error(&p, &e))?;
        if up.pins.ftps.is_some() && up.pins.ftps != p.pins.ftps {
            link.set_pins(&up.pins);
            self.inner.shared.save_pins(&p.serial, &up.pins);
        }
        progress(PrintStage::Starting, 0, 0);
        std::thread::sleep(up.opts.after_upload);
        let confirmation = self.start_job(&link, &p, &up)?;
        self.log().info(&format!("{}: sent {} ({confirmation:?})", p.name, up.file));
        Ok(Answer::Printed(Printed {
            file: up.file,
            plate: up.plate,
            bed_type: up.bed_type,
            confirmation,
            forced: !check.passes,
            check,
            upload_ms: u64::try_from(up.upload_time.as_millis()).unwrap_or(u64::MAX),
        }))
    }

    /// Adds a camera viewer; returns its token and the fps cap applied.
    pub(crate) fn camera_start(
        &self,
        printer: &str,
        id: u64,
        tx: SyncSender<Out>,
        max_fps: Option<f32>,
        relayed: Option<Relayed>,
    ) -> Result<(String, u64, f32), Failure> {
        let link = self.online_link(printer)?;
        let p = link.printer();
        if !p.jpeg_camera() {
            return Err(Failure::new(
                ErrorCode::Unavailable,
                format!(
                    "no camera: nudl can't read the camera of {}",
                    p.model_name().map_or("this printer".to_owned(), |m| format!("the {m}"))
                ),
            ));
        }
        let hub = Arc::clone(lock(&self.inner.cameras).entry(p.serial.clone()).or_insert_with(CameraHub::new));
        let token = self.next_id();
        let cap = hub.add(p.clone(), &self.inner.shared, token, id, tx, max_fps, relayed);
        Ok((p.serial, token, cap))
    }

    pub(crate) fn camera_stop(&self, serial: &str, token: u64) {
        if let Some(hub) = lock(&self.inner.cameras).get(serial) {
            hub.remove(token);
        }
    }

    /// The printer's serial (requests may name it by name).
    pub(crate) fn serial_of(&self, printer: &str) -> Result<String, Failure> {
        Ok(self.link(printer)?.serial())
    }

    pub(crate) fn set_remote(&self, remote: Option<Arc<RemoteShared>>) {
        *lock(&self.inner.remote) = remote;
    }

    /// Why the remote transport is off (`nudl bridge status` shows it).
    pub fn set_remote_error(&self, error: String) {
        *lock(&self.inner.remote_error) = Some(error);
    }

    pub(crate) fn remote(&self) -> Option<Arc<RemoteShared>> {
        lock(&self.inner.remote).clone()
    }

    /// A session said `hello`: it counts as connected until
    /// [`Bridge::session_closed`] with the id this returns.
    pub(crate) fn session_opened(&self, peer: &Peer, client: &str) -> u64 {
        let id = self.next_id();
        lock(&self.inner.sessions).insert(id, (peer.clone(), client.to_owned(), Instant::now()));
        id
    }

    pub(crate) fn session_closed(&self, id: u64) {
        lock(&self.inner.sessions).remove(&id);
    }

    /// Who is connected now: each local session, and each device's iroh
    /// connection (with the client of its latest session), oldest first.
    pub(crate) fn sessions(&self) -> Vec<SessionInfo> {
        let open: Vec<(Peer, String, Instant)> = lock(&self.inner.sessions).values().cloned().collect();
        let mut out: Vec<(Instant, SessionInfo)> = open
            .iter()
            .filter(|(peer, ..)| *peer == Peer::Local)
            .map(|(_, client, since)| {
                (
                    *since,
                    SessionInfo {
                        kind: SessionKind::Local,
                        client: client.clone(),
                        connected_s: since.elapsed().as_secs(),
                        ..SessionInfo::default()
                    },
                )
            })
            .collect();
        if let Some(r) = self.remote() {
            for c in r.connections() {
                let client = open
                    .iter()
                    .filter(|(peer, ..)| matches!(peer, Peer::Remote { id } if *id == c.name))
                    .max_by_key(|(.., since)| *since)
                    .map(|(_, client, _)| client.clone())
                    .unwrap_or_default();
                out.push((
                    c.since,
                    SessionInfo {
                        kind: SessionKind::Remote,
                        client,
                        device: Some(c.name),
                        key: Some(c.key),
                        relayed: Some(c.relayed),
                        rtt_ms: c.rtt.map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
                        connected_s: c.since.elapsed().as_secs(),
                    },
                ));
            }
        }
        out.sort_by_key(|(since, _)| *since);
        out.into_iter().map(|(_, s)| s).collect()
    }

    pub(crate) fn remote_status(&self) -> RemoteStatus {
        match self.remote() {
            Some(r) => r.status(),
            None => RemoteStatus {
                enabled: false,
                error: lock(&self.inner.remote_error).clone(),
                ..RemoteStatus::default()
            },
        }
    }
}

/// The protocol's command as `nudl-send`'s.
fn to_control(c: &ControlCommand) -> Result<nudl_send::Control, Failure> {
    use nudl_send::Control as C;
    Ok(match c {
        ControlCommand::Speed { level } => C::Speed(*level),
        ControlCommand::Light { on } => C::Light(*on),
        ControlCommand::Fan { fan, percent } => C::Fan {
            fan: match fan {
                Fan::Part => 1,
                Fan::Aux => 2,
                Fan::Chamber => 3,
            },
            percent: *percent,
        },
        ControlCommand::NozzleTemp { celsius } => C::NozzleTemp(*celsius),
        ControlCommand::BedTemp { celsius } => C::BedTemp(*celsius),
        ControlCommand::Home => C::Home,
        ControlCommand::Move { axis, mm, speed } => C::Jog {
            axis: match axis {
                Axis::X => 'X',
                Axis::Y => 'Y',
                Axis::Z => 'Z',
                Axis::E => 'E',
            },
            mm: *mm,
            speed: *speed,
        },
        ControlCommand::LoadFilament { ams, slot, temp } => C::LoadFilament {
            ams: *ams,
            slot: *slot,
            temp: *temp,
        },
        ControlCommand::UnloadFilament { ams } => C::UnloadFilament { ams: *ams },
        ControlCommand::GcodeLine { line } => {
            if line.len() > 64 * 1024 {
                return Err(Failure::new(ErrorCode::BadRequest, "G-code over 64 KB: send a file instead"));
            }
            C::Gcode(line.clone())
        }
    })
}

/// Same address, ports and code: the open connection still fits.
fn same_connection(a: &Printer, b: &Printer) -> bool {
    a.ip == b.ip
        && a.access_code == b.access_code
        && a.mqtt_port == b.mqtt_port
        && a.ftps_port == b.ftps_port
        && a.camera_port == b.camera_port
        && a.name == b.name
}
