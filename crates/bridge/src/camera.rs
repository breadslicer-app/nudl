//! The camera (#20): one connection per printer, opened when the first
//! client asks and closed when the last one leaves, its frames shared by
//! every client. Each client gets at most its `max_fps`, at most
//! [`RELAY_MAX_FPS`] while its connection goes through a relay, and never
//! more than [`IN_FLIGHT`] frames queued: a slow link gets fewer frames,
//! not a growing backlog.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nudl_send::Printer;
use nudl_send::camera::Camera;

use crate::daemon::Shared;
use crate::protocol::{Body, Event};
use crate::session::{Out, Relayed};

/// Frames a second through a relay (n0's public relays are rate-limited;
/// one A1 frame is ~100 KB at 720p).
pub const RELAY_MAX_FPS: f32 = 2.0;
/// Frames queued for one client at most.
const IN_FLIGHT: usize = 2;

/// One client's stream.
struct Viewer {
    token: u64,
    /// The `Start` request's id: its frames carry it.
    id: u64,
    tx: SyncSender<Out>,
    interval: Duration,
    relayed: Option<Relayed>,
    last: Option<Instant>,
    in_flight: Arc<AtomicUsize>,
}

/// A printer's camera.
pub(crate) struct CameraHub {
    viewers: Mutex<Vec<Viewer>>,
    running: AtomicBool,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for CameraHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CameraHub")
            .field("viewers", &lock(&self.viewers).len())
            .field("running", &self.running.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl CameraHub {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            viewers: Mutex::default(),
            running: AtomicBool::new(false),
            thread: Mutex::default(),
        })
    }

    /// Adds a viewer and opens the camera if it is closed. Returns the cap
    /// applied now.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add(
        self: &Arc<Self>,
        printer: Printer,
        shared: &Arc<Shared>,
        token: u64,
        id: u64,
        tx: SyncSender<Out>,
        max_fps: Option<f32>,
        relayed: Option<Relayed>,
    ) -> f32 {
        let fps = max_fps.filter(|f| f.is_finite() && *f > 0.0).unwrap_or(30.0).min(30.0);
        let through_relay = relayed.as_ref().is_some_and(|r| r());
        let cap = if through_relay { fps.min(RELAY_MAX_FPS) } else { fps };
        let mut viewers = lock(&self.viewers);
        viewers.push(Viewer {
            token,
            id,
            tx,
            interval: Duration::from_secs_f32(1.0 / fps),
            relayed,
            last: None,
            in_flight: Arc::new(AtomicUsize::new(0)),
        });
        // Under the viewers' lock: the thread decides to stop under it too,
        // so a viewer never joins a camera that is closing.
        let start = !self.running.swap(true, Ordering::SeqCst);
        drop(viewers);
        if start {
            if let Some(old) = lock(&self.thread).take() {
                let _ = old.join();
            }
            let (hub, shared) = (Arc::clone(self), Arc::clone(shared));
            let name = format!("nudl-bridge-camera-{}", printer.serial);
            match std::thread::Builder::new().name(name).spawn(move || hub.run(&printer, &shared)) {
                Ok(h) => *lock(&self.thread) = Some(h),
                Err(_) => self.running.store(false, Ordering::SeqCst),
            }
        }
        cap
    }

    /// Removes a viewer (the camera closes with the last one).
    pub(crate) fn remove(&self, token: u64) {
        lock(&self.viewers).retain(|v| v.token != token);
    }

    /// Closes the camera.
    pub(crate) fn shutdown(&self) {
        lock(&self.viewers).clear();
        if let Some(t) = lock(&self.thread).take() {
            let _ = t.join();
        }
    }

    fn run(&self, printer: &Printer, shared: &Shared) {
        let Err(e) = self.stream(printer, shared) else {
            // No viewers left: `stream` cleared `running` under the lock.
            return;
        };
        let error = shared.log.redact(&e);
        shared.log.warn(&format!("{}: camera: {error}", printer.name));
        let mut viewers = lock(&self.viewers);
        self.running.store(false, Ordering::SeqCst);
        for v in viewers.drain(..) {
            let _ = v.tx.try_send(Out::Body(Body::Event(Event::CameraStopped {
                id: v.id,
                error: error.clone(),
            })));
        }
    }

    fn stream(&self, printer: &Printer, shared: &Shared) -> Result<(), String> {
        let mut cam = Camera::connect(printer, Duration::from_secs(10)).map_err(|e| e.to_string())?;
        if printer.pins.camera.is_none()
            && let Some(f) = cam.fingerprint()
        {
            let pins = nudl_send::Pins {
                camera: Some(f.to_owned()),
                ..nudl_send::Pins::default()
            };
            shared.save_pins(&printer.serial, &pins);
        }
        shared.log.info(&format!("{}: camera on", printer.name));
        let mut quiet_since = Instant::now();
        loop {
            let gone = {
                let viewers = lock(&self.viewers);
                let gone = viewers.is_empty() || shared.stopping();
                if gone {
                    self.running.store(false, Ordering::SeqCst);
                }
                gone
            };
            if gone {
                cam.close();
                shared.log.info(&format!("{}: camera off", printer.name));
                return Ok(());
            }
            match cam.next_frame(Duration::from_millis(500)).map_err(|e| e.to_string())? {
                Some(jpeg) => {
                    quiet_since = Instant::now();
                    self.share(jpeg);
                }
                None if quiet_since.elapsed() > Duration::from_secs(15) => {
                    cam.close();
                    return Err("no frames for 15 s (is LAN liveview on?)".into());
                }
                None => {}
            }
        }
    }

    /// Hands a frame to every viewer that is due one.
    fn share(&self, jpeg: Vec<u8>) {
        let bytes: Arc<[u8]> = jpeg.into();
        let now = Instant::now();
        lock(&self.viewers).retain_mut(|v| {
            let mut interval = v.interval;
            if v.relayed.as_ref().is_some_and(|r| r()) {
                interval = interval.max(Duration::from_secs_f32(1.0 / RELAY_MAX_FPS));
            }
            // A little early is fine: the printer's own rate jitters.
            let due = v.last.is_none_or(|t| now.duration_since(t) + interval / 10 >= interval);
            if !due || v.in_flight.load(Ordering::SeqCst) >= IN_FLIGHT {
                return true;
            }
            v.in_flight.fetch_add(1, Ordering::SeqCst);
            match v.tx.try_send(Out::Data {
                id: v.id,
                bytes: Arc::clone(&bytes),
                in_flight: Some(Arc::clone(&v.in_flight)),
            }) {
                Ok(()) => {
                    v.last = Some(now);
                    true
                }
                Err(TrySendError::Full(_)) => {
                    v.in_flight.fetch_sub(1, Ordering::SeqCst);
                    true
                }
                Err(TrySendError::Disconnected(_)) => false,
            }
        });
    }
}
