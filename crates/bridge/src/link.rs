//! One printer: a thread that keeps its MQTT connection ([`Monitor`]),
//! merges its reports into the live state, sends every command over it and
//! reconnects with backoff.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nudl_send::{Confirmation, Control, Monitor, MonitorOptions, Printer, StartWatch, Status, Uploaded};

use crate::daemon::Shared;
use crate::protocol::{Link, PrinterInfo, PrinterState};

/// How links connect and retry.
#[derive(Clone, Debug)]
pub struct LinkTiming {
    /// The monitor's connect timeout, ping and silence limit.
    pub monitor: MonitorOptions,
    /// First wait after a failure; doubles up to `max_backoff`.
    pub min_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for LinkTiming {
    fn default() -> Self {
        Self {
            monitor: MonitorOptions::default(),
            min_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(60),
        }
    }
}

/// A command for the printer, answered on its reply channel.
#[derive(Debug)]
pub(crate) enum Command {
    Pause,
    Resume,
    Stop,
    /// One of #18's commands.
    Control(Control),
    /// Start an uploaded package on this connection; the reply comes once
    /// the printer confirms it (or the time is up).
    Start(Box<Uploaded>),
}

/// `Some` for a start: how far the printer confirmed it.
type Reply = Sender<Result<Option<Confirmation>, String>>;

/// A printer and what the daemon knows about it.
#[derive(Debug)]
pub(crate) struct PrinterLink {
    printer: Mutex<Printer>,
    snapshot: Mutex<Snapshot>,
    commands: Mutex<Sender<(Command, Reply)>>,
    /// An upload to this printer is going on.
    pub(crate) sending: Mutex<()>,
    stop: AtomicBool,
    thread: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Debug)]
struct Snapshot {
    link: Link,
    status: Option<Status>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PrinterLink {
    /// Starts the link's thread.
    pub(crate) fn start(printer: Printer, shared: &Arc<Shared>) -> Arc<Self> {
        let (tx, rx) = mpsc::channel();
        let link = Arc::new(Self {
            printer: Mutex::new(printer),
            snapshot: Mutex::new(Snapshot {
                link: Link::Connecting,
                status: None,
            }),
            commands: Mutex::new(tx),
            sending: Mutex::new(()),
            stop: AtomicBool::new(false),
            thread: Mutex::new(None),
        });
        let (l, s) = (Arc::clone(&link), Arc::clone(shared));
        let name = format!("nudl-bridge-{}", lock(&link.printer).serial);
        let handle = std::thread::Builder::new().name(name).spawn(move || run(&l, &s, &rx));
        match handle {
            Ok(h) => *lock(&link.thread) = Some(h),
            Err(e) => shared.log.warn(&format!("cannot start the printer thread: {e}")),
        }
        link
    }

    /// A copy of the printer (with its access code: never log it whole).
    pub(crate) fn printer(&self) -> Printer {
        lock(&self.printer).clone()
    }

    pub(crate) fn serial(&self) -> String {
        lock(&self.printer).serial.clone()
    }

    pub(crate) fn set_pins(&self, pins: &nudl_send::Pins) {
        let mut p = lock(&self.printer);
        let held = &mut p.pins;
        for (slot, new) in [
            (&mut held.ftps, &pins.ftps),
            (&mut held.mqtt, &pins.mqtt),
            (&mut held.camera, &pins.camera),
        ] {
            if new.is_some() {
                slot.clone_from(new);
            }
        }
    }

    /// What clients see.
    pub(crate) fn info(&self) -> PrinterInfo {
        let p = lock(&self.printer);
        let snap = lock(&self.snapshot);
        PrinterInfo {
            id: p.serial.clone(),
            name: if p.name.is_empty() { p.serial.clone() } else { p.name.clone() },
            model: p.model.clone(),
            // Without a model code, the serial tells the A1 from the A1 mini.
            model_name: p.model_name().unwrap_or_default().to_owned(),
            link: snap.link.clone(),
            state: snap.status.as_ref().map(PrinterState::from_status),
        }
    }

    /// The last state is a print (preparing, printing, paused).
    pub(crate) fn printing(&self) -> bool {
        lock(&self.snapshot).status.as_ref().is_some_and(|s| s.state.is_active())
    }

    pub(crate) fn online(&self) -> bool {
        lock(&self.snapshot).link == Link::Online
    }

    /// Sends `cmd` through the open connection and waits for it to go out
    /// (for a start: for the printer to confirm it).
    pub(crate) fn command(&self, cmd: Command, timeout: Duration) -> Result<Option<Confirmation>, String> {
        let (tx, rx) = mpsc::channel();
        if lock(&self.commands).send((cmd, tx)).is_err() {
            return Err("the printer's connection is closed".into());
        }
        rx.recv_timeout(timeout).unwrap_or_else(|_| Err("no answer from the printer's connection".into()))
    }

    /// Stops the thread and waits for it.
    pub(crate) fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = lock(&self.thread).take() {
            let _ = t.join();
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn set(&self, shared: &Shared, link: Link, status: Option<Option<Status>>) {
        {
            let mut snap = lock(&self.snapshot);
            if snap.link == link && status.is_none() {
                return;
            }
            snap.link = link;
            if let Some(s) = status {
                snap.status = s;
            }
        }
        shared.publish(&self.info());
    }
}

/// The link's thread.
fn run(link: &PrinterLink, shared: &Shared, commands: &Receiver<(Command, Reply)>) {
    let timing = shared.config.timing.clone();
    let mut backoff = timing.min_backoff;
    while !link.stopped() {
        link.set(shared, Link::Connecting, None);
        let printer = link.printer();
        let error = match Monitor::connect_with(&printer, &timing.monitor) {
            Ok(mut m) => {
                backoff = timing.min_backoff;
                shared.log.info(&format!("{}: connected ({})", printer.name, printer.ip));
                if printer.pins.mqtt.is_none() {
                    link.set_pins(m.pins());
                    shared.save_pins(&printer.serial, m.pins());
                }
                link.set(shared, Link::Online, None);
                watch(link, shared, &mut m, commands)
            }
            Err(e) => e.to_string(),
        };
        if link.stopped() {
            break;
        }
        let error = shared.log.redact(&error);
        shared.log.warn(&format!(
            "{}: {error}; retrying in {:.0} s",
            printer.name,
            backoff.as_secs_f64()
        ));
        link.set(
            shared,
            Link::Offline {
                error,
                retry_in_ms: u64::try_from(backoff.as_millis()).unwrap_or(u64::MAX),
            },
            None,
        );
        let until = Instant::now() + backoff;
        while Instant::now() < until && !link.stopped() {
            refuse_commands(commands);
            std::thread::sleep(Duration::from_millis(20));
        }
        backoff = (backoff * 2).min(timing.max_backoff);
    }
}

/// Follows the printer until the connection breaks; returns why.
fn watch(link: &PrinterLink, shared: &Shared, m: &mut Monitor, commands: &Receiver<(Command, Reply)>) -> String {
    let mut starting: Option<(StartWatch, Reply)> = None;
    let fail = |reply: &Reply, e: &nudl_send::Error| {
        let _ = reply.send(Err(shared.log.redact(&e.to_string())));
    };
    loop {
        if link.stopped() {
            return String::new();
        }
        while let Ok((cmd, reply)) = commands.try_recv() {
            let res = match cmd {
                Command::Pause => m.pause(),
                Command::Resume => m.resume(),
                Command::Stop => m.stop(),
                Command::Control(c) => m.control(&c),
                Command::Start(up) => {
                    if starting.is_some() {
                        let _ = reply.send(Err("another print is starting".into()));
                        continue;
                    }
                    match m.start_print(&up) {
                        Ok(w) => {
                            starting = Some((w, reply));
                            continue;
                        }
                        Err(e) => Err(e),
                    }
                }
            };
            match res {
                Ok(()) => {
                    let _ = reply.send(Ok(None));
                }
                Err(e) => fail(&reply, &e),
            }
        }
        let reports = m.take_reports();
        if let Some((w, _)) = &mut starting {
            let mut settled = reports.iter().find_map(|r| w.feed(r));
            if settled.is_none() && w.expired() {
                settled = Some(Ok(w.timed_out()));
            }
            if let Some(res) = settled
                && let Some((_, reply)) = starting.take()
            {
                match res {
                    Ok(c) => {
                        let _ = reply.send(Ok(Some(c)));
                    }
                    Err(e) => fail(&reply, &e),
                }
            }
        }
        match m.wait(Duration::from_millis(50)) {
            Ok(Some(s)) => {
                let s = s.clone();
                link.set(shared, Link::Online, Some(Some(s)));
            }
            Ok(None) => {}
            Err(e) => {
                if let Some((_, reply)) = starting.take() {
                    fail(&reply, &e);
                }
                return e.to_string();
            }
        }
    }
}

fn refuse_commands(commands: &Receiver<(Command, Reply)>) {
    while let Ok((_, reply)) = commands.try_recv() {
        let _ = reply.send(Err("the printer is offline".into()));
    }
}
