//! The desktop's "Vincular celular" (#24): the window side of
//! [`nudl_bridge::pairing`] (the tray's panel uses it too): a QR code from
//! the running bridge with its 10-minute countdown, the wait for the phone,
//! the paired phones and "Revocar".
//!
//! The ticket holds a secret: it lives only in the QR image and goes when
//! the code is used, expires or the panel closes; it is never logged.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nudl_bridge::pairing::{self, QrPixels, Update};
use nudl_bridge::protocol::DeviceInfo;
use slint::{ComponentHandle as _, Image, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString, VecModel, Weak};

use crate::ui::{MainWindow, PairedDevice, PcPair, Strings};

const CLIENT: &str = "nudl-gui (vincular celular)";

struct State {
    window: Weak<MainWindow>,
    /// When the shown code expires.
    deadline: Option<Instant>,
    timer: slint::Timer,
    /// Tells the thread waiting for the phone to give up.
    cancel: Arc<AtomicBool>,
    devices: Vec<DeviceInfo>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

fn with_ui<R>(f: impl FnOnce(&MainWindow) -> R) -> Option<R> {
    let w = with_state(|s| s.window.clone())?;
    w.upgrade().map(|ui| f(&ui))
}

fn fill(text: SharedString, value: impl std::fmt::Display) -> String {
    text.replacen("{}", &value.to_string(), 1)
}

pub(crate) fn install(ui: &MainWindow) {
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            window: ui.as_weak(),
            deadline: None,
            timer: slint::Timer::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            devices: Vec::new(),
        });
    });
    let g = ui.global::<PcPair>();
    g.on_start(start);
    g.on_closed(closed);
    g.on_revoke(|i| {
        if let Ok(i) = usize::try_from(i) {
            revoke(i);
        }
    });
}

fn post(m: Update) {
    let _ = slint::invoke_from_event_loop(move || apply(m));
}

/// Asks for a new code (the panel opened, or "Código nuevo").
fn start() {
    let cancel = Arc::new(AtomicBool::new(false));
    let old = with_state(|s| {
        s.deadline = None;
        s.timer.stop();
        std::mem::replace(&mut s.cancel, Arc::clone(&cancel))
    });
    if let Some(old) = old {
        old.store(true, Ordering::SeqCst);
    }
    with_ui(|ui| {
        let g = ui.global::<PcPair>();
        g.set_busy(true);
        g.set_has_qr(false);
        g.set_qr(Image::default());
        g.set_countdown(SharedString::new());
        g.set_status(ui.global::<Strings>().get_pc_pair_asking());
    });
    let spawned = std::thread::Builder::new()
        .name("pair-phone".into())
        .spawn(move || pairing::run(CLIENT, &cancel, post));
    if let Err(e) = spawned {
        post(Update::Failed(e.to_string()));
    }
}

/// The QR code as a Slint image.
fn qr_image(qr: QrPixels) -> SharedPixelBuffer<Rgb8Pixel> {
    SharedPixelBuffer::clone_from_slice(&qr.rgb, qr.side, qr.side)
}

fn apply(m: Update) {
    with_ui(|ui| {
        let t = ui.global::<Strings>();
        let g = ui.global::<PcPair>();
        match m {
            Update::NotRunning => {
                g.set_busy(false);
                g.set_status(t.get_pc_pair_not_running());
                // Who is paired, from the file.
                set_devices(ui, pairing::paired_from_file());
            }
            Update::RemoteOff(why) => {
                g.set_busy(false);
                g.set_status(fill(t.get_pc_pair_remote_off(), why).into());
            }
            Update::Failed(why) => {
                g.set_busy(false);
                g.set_status(fill(t.get_pc_pair_failed(), why).into());
            }
            Update::Devices(list) => set_devices(ui, list),
            Update::Code(qr, ttl) => {
                g.set_busy(false);
                g.set_qr(Image::from_rgb8(qr_image(qr)));
                g.set_has_qr(true);
                g.set_status(SharedString::new());
                with_state(|s| s.deadline = Some(Instant::now() + Duration::from_secs(ttl)));
                tick();
                with_state(|s| s.timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), tick));
            }
            Update::Paired(device) => {
                hide_code(ui);
                g.set_status(fill(t.get_pc_pair_done(), &device.name).into());
            }
            Update::Over => {
                hide_code(ui);
                g.set_status(t.get_pc_pair_expired());
            }
        }
    });
}

fn hide_code(ui: &MainWindow) {
    with_state(|s| {
        s.deadline = None;
        s.timer.stop();
    });
    let g = ui.global::<PcPair>();
    g.set_has_qr(false);
    g.set_qr(Image::default());
    g.set_countdown(SharedString::new());
}

/// The countdown, once a second; the code goes when it expires.
fn tick() {
    let Some(Some(deadline)) = with_state(|s| s.deadline) else { return };
    with_ui(|ui| {
        let left = deadline.saturating_duration_since(Instant::now()).as_secs();
        if left == 0 {
            hide_code(ui);
            ui.global::<PcPair>().set_status(ui.global::<Strings>().get_pc_pair_expired());
            return;
        }
        let text = fill(ui.global::<Strings>().get_pc_pair_expires(), format!("{}:{:02}", left / 60, left % 60));
        ui.global::<PcPair>().set_countdown(text.into());
    });
}

fn set_devices(ui: &MainWindow, list: Vec<DeviceInfo>) {
    let t = ui.global::<Strings>();
    let rows: Vec<PairedDevice> = list
        .iter()
        .map(|d| {
            let mut detail = fill(t.get_pc_device_detail(), d.paired_at.trim_end_matches('Z'));
            if d.connected {
                detail.push_str(&t.get_pc_device_connected());
            }
            PairedDevice {
                name: d.name.clone().into(),
                detail: detail.into(),
            }
        })
        .collect();
    ui.global::<PcPair>().set_devices(ModelRc::new(VecModel::from(rows)));
    with_state(|s| s.devices = list);
}

/// Removes phone `i` from the paired ones.
fn revoke(i: usize) {
    let Some(Some(d)) = with_state(|s| s.devices.get(i).cloned()) else { return };
    let res = pairing::revoke(&d.key);
    with_ui(|ui| {
        let t = ui.global::<Strings>();
        match res {
            Ok(p) => {
                ui.global::<PcPair>().set_status(fill(t.get_pc_revoked(), &d.name).into());
                let left = with_state(|s| s.devices.clone()).unwrap_or_default();
                let list = left
                    .into_iter()
                    .filter(|x| p.contains(&x.key))
                    .map(|x| DeviceInfo { connected: false, ..x })
                    .collect();
                set_devices(ui, list);
            }
            Err(e) => ui.global::<PcPair>().set_status(fill(t.get_pc_pair_failed(), e).into()),
        }
    });
}

/// The panel closed: stop waiting and drop the code.
fn closed() {
    if let Some(c) = with_state(|s| Arc::clone(&s.cancel)) {
        c.store(true, Ordering::SeqCst);
    }
    with_ui(|ui| {
        hide_code(ui);
        ui.global::<PcPair>().set_status(SharedString::new());
    });
}

/// A made-up panel for the screenshot run: a code (of no daemon), its
/// countdown and two phones.
pub(crate) fn demo() {
    let ticket = "nudl://pair?v=1&id=0000000000000000000000000000000000000000000000000000000000000000&s=00000000000000000000000000000000&e=0&n=PC";
    with_ui(|ui| {
        let g = ui.global::<PcPair>();
        if let Some(qr) = pairing::qr_pixels(ticket, 8, 4) {
            g.set_qr(Image::from_rgb8(qr_image(qr)));
            g.set_has_qr(true);
        }
        g.set_busy(false);
        g.set_countdown(fill(ui.global::<Strings>().get_pc_pair_expires(), "9:41").into());
        g.set_status(SharedString::new());
        set_devices(
            ui,
            vec![
                DeviceInfo {
                    name: "nudl en SM-A546E".into(),
                    key: "a".repeat(64),
                    paired_at: "2026-11-26 14:03:12Z".into(),
                    connected: true,
                },
                DeviceInfo {
                    name: "nudl en Pixel 8".into(),
                    key: "b".repeat(64),
                    paired_at: "2026-11-20 09:12:40Z".into(),
                    connected: false,
                },
            ],
        );
    });
}
