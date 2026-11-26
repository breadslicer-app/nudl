//! The daemon's core, independent of any transport: the printers' links,
//! the subscribers, and what each request does.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use nudl_send::{Pins, Printer, PrinterStore};

use crate::link::{Command, LinkTiming, PrinterLink};
use crate::log::Log;
use crate::protocol::{
    Answer, Body, CheckIssue, CheckSummary, Confirmation, ErrorCode, Event, Failure, PrintOptions, PrintStage, Printed,
    PrinterInfo,
};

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
}

impl Default for Config {
    fn default() -> Self {
        Self {
            store: nudl_send::store::default_path(),
            store_poll: Duration::from_secs(2),
            timing: LinkTiming::default(),
            check: nudl_check_summary,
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
    tx: SyncSender<Body>,
}

/// What the links and sessions share.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) config: Config,
    pub(crate) log: Arc<Log>,
    subscribers: Mutex<Vec<Subscriber>>,
    next_subscriber: AtomicU64,
    store_lock: Mutex<()>,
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
            match s.tx.try_send(Body::Event(Event::State {
                printer: Box::new(info.clone()),
            })) {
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
    stop: AtomicBool,
    /// When the store was last read (modification time, length).
    store_seen: Mutex<Option<(SystemTime, u64)>>,
    watcher: Mutex<Option<JoinHandle<()>>>,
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
        });
        let bridge = Self {
            inner: Arc::new(Inner {
                shared,
                links: Mutex::default(),
                stop: AtomicBool::new(false),
                store_seen: Mutex::default(),
                watcher: Mutex::default(),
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

    #[must_use]
    pub fn stopped(&self) -> bool {
        self.inner.stop.load(Ordering::SeqCst)
    }

    /// Stops every link (transports see [`Bridge::stopped`]).
    pub fn shutdown(&self) {
        if self.inner.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        self.log().info("stopping");
        if let Some(w) = lock(&self.inner.watcher).take() {
            let _ = w.join();
        }
        let links: Vec<_> = lock(&self.inner.links).drain(..).collect();
        for l in links {
            l.shutdown();
        }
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
    pub(crate) fn subscribe(&self, printers: Vec<String>, tx: SyncSender<Body>) -> u64 {
        let id = self.inner.shared.next_subscriber.fetch_add(1, Ordering::SeqCst);
        // Under the subscribers' lock: no state change slips in between the
        // snapshot and the registration.
        let mut subs = lock(&self.inner.shared.subscribers);
        for info in self.printers() {
            if printers.is_empty() || printers.contains(&info.id) {
                let _ = tx.try_send(Body::Event(Event::State {
                    printer: Box::new(info),
                }));
            }
        }
        subs.push(Subscriber { id, printers, tx });
        id
    }

    pub(crate) fn unsubscribe(&self, id: u64) {
        lock(&self.inner.shared.subscribers).retain(|s| s.id != id);
    }

    /// Pause, resume or stop.
    pub(crate) fn command(&self, printer: &str, cmd: Command) -> Result<Answer, Failure> {
        let link = self.link(printer)?;
        if !link.online() {
            return Err(Failure::new(ErrorCode::PrinterOffline, "the printer is not connected"));
        }
        self.log().info(&format!("{}: {cmd:?}", link.printer().name));
        link.command(cmd, Duration::from_secs(10))
            .map(|()| Answer::Done)
            .map_err(|e| Failure::new(ErrorCode::PrinterError, e))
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
        let mut started = false;
        let sent = nudl_send::send(&p, package, file_name, &opts, |done, total| {
            progress(PrintStage::Uploading, done, total);
            if done == total && !started {
                started = true;
                progress(PrintStage::Starting, 0, 0);
            }
        })
        .map_err(|e| {
            let msg = self.log().redact(&e.to_string());
            self.log().warn(&format!("{}: send failed: {msg}", p.name));
            Failure::new(ErrorCode::PrinterError, msg)
        })?;
        if sent.pins != p.pins {
            link.set_pins(&sent.pins);
            self.inner.shared.save_pins(&p.serial, &sent.pins);
        }
        let confirmation = match &sent.confirmation {
            nudl_send::Confirmation::Started(state) => Confirmation::Started {
                state: format!("{state:?}").to_ascii_uppercase(),
            },
            nudl_send::Confirmation::Accepted => Confirmation::Accepted,
            nudl_send::Confirmation::Unconfirmed => Confirmation::Unconfirmed,
        };
        self.log().info(&format!("{}: sent {} ({confirmation:?})", p.name, sent.file));
        Ok(Answer::Printed(Printed {
            file: sent.file,
            plate: sent.plate,
            bed_type: sent.bed_type,
            confirmation,
            forced: !check.passes,
            check,
            upload_ms: u64::try_from(sent.upload_time.as_millis()).unwrap_or(u64::MAX),
        }))
    }
}

/// Same address, ports and code: the open connection still fits.
fn same_connection(a: &Printer, b: &Printer) -> bool {
    a.ip == b.ip
        && a.access_code == b.access_code
        && a.mqtt_port == b.mqtt_port
        && a.ftps_port == b.ftps_port
        && a.name == b.name
}
