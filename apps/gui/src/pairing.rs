//! The desktop's "Vincular celular" (#24): asks the running bridge for a
//! pairing ticket as `nudl bridge pair` does (`LocalClient::pairing`, local
//! transport only), shows it as a QR code with its 10-minute countdown,
//! waits for the phone (`Event::Paired`), lists the paired phones and
//! revokes one (`bridge-peers.json`, as `nudl bridge revoke`; the daemon
//! watches the file and closes that phone at once).
//!
//! The ticket holds a secret: it lives only in the QR image and goes when
//! the code is used, expires or the panel closes; it is never logged.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nudl_bridge::peers::{self, Peers};
use nudl_bridge::protocol::{DeviceInfo, ErrorCode, Event};
use nudl_bridge::{ClientError, LocalClient};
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

/// What the thread posts.
#[derive(Debug)]
enum Msg {
    NotRunning,
    RemoteOff(String),
    Failed(String),
    Devices(Vec<DeviceInfo>),
    /// The QR code and how long it is good for.
    Code(SharedPixelBuffer<Rgb8Pixel>, u64),
    Paired(DeviceInfo),
    /// The wait ended without a phone (the panel closed, the link broke).
    Over,
}

fn post(m: Msg) {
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
    let spawned = std::thread::Builder::new().name("pair-phone".into()).spawn(move || ask(&cancel));
    if let Err(e) = spawned {
        post(Msg::Failed(e.to_string()));
    }
}

/// On its thread: the ticket, then the wait for the phone.
fn ask(cancel: &AtomicBool) {
    let mut c = match LocalClient::connect_local(CLIENT) {
        Ok(c) => c,
        Err(ClientError::NotRunning) => return post(Msg::NotRunning),
        Err(e) => return post(Msg::Failed(e.to_string())),
    };
    if let Ok(d) = c.devices() {
        post(Msg::Devices(d));
    }
    let (ticket, ttl) = match c.pairing() {
        Ok(t) => t,
        Err(e) if e.code() == Some(ErrorCode::Unavailable) => return post(Msg::RemoteOff(e.to_string())),
        Err(e) => return post(Msg::Failed(e.to_string())),
    };
    match qr_image(&ticket) {
        Some(qr) => post(Msg::Code(qr, ttl)),
        None => return post(Msg::Failed("QR".into())),
    }
    drop(ticket);
    let deadline = Instant::now() + Duration::from_secs(ttl);
    while Instant::now() < deadline && !cancel.load(Ordering::SeqCst) {
        match c.next_event(Duration::from_secs(1)) {
            Ok(Some(Event::Paired { device })) => {
                post(Msg::Paired(device));
                if let Ok(d) = c.devices() {
                    post(Msg::Devices(d));
                }
                return;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    if !cancel.load(Ordering::SeqCst) {
        post(Msg::Over);
    }
}

/// The ticket as a QR code, 8 pixels a module with a quiet zone of 4.
fn qr_image(text: &str) -> Option<SharedPixelBuffer<Rgb8Pixel>> {
    let (side, dark) = nudl_bridge::qr::modules(text).ok()?;
    let (scale, quiet) = (8, 4);
    let px = (side + 2 * quiet) * scale;
    let mut buf = SharedPixelBuffer::<Rgb8Pixel>::new(u32::try_from(px).ok()?, u32::try_from(px).ok()?);
    let white = Rgb8Pixel { r: 255, g: 255, b: 255 };
    let black = Rgb8Pixel { r: 0, g: 0, b: 0 };
    for (i, p) in buf.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = ((i % px) / scale, (i / px) / scale);
        let on = x >= quiet && y >= quiet && x < quiet + side && y < quiet + side && dark[(y - quiet) * side + x - quiet];
        *p = if on { black } else { white };
    }
    Some(buf)
}

fn apply(m: Msg) {
    with_ui(|ui| {
        let t = ui.global::<Strings>();
        let g = ui.global::<PcPair>();
        match m {
            Msg::NotRunning => {
                g.set_busy(false);
                g.set_status(t.get_pc_pair_not_running());
                // Who is paired, from the file.
                let list = Peers::load(&peers::default_path())
                    .map(|p| p.devices.iter().map(|d| d.info(false)).collect())
                    .unwrap_or_default();
                set_devices(ui, list);
            }
            Msg::RemoteOff(why) => {
                g.set_busy(false);
                g.set_status(fill(t.get_pc_pair_remote_off(), why).into());
            }
            Msg::Failed(why) => {
                g.set_busy(false);
                g.set_status(fill(t.get_pc_pair_failed(), why).into());
            }
            Msg::Devices(list) => set_devices(ui, list),
            Msg::Code(qr, ttl) => {
                g.set_busy(false);
                g.set_qr(Image::from_rgb8(qr));
                g.set_has_qr(true);
                g.set_status(SharedString::new());
                with_state(|s| s.deadline = Some(Instant::now() + Duration::from_secs(ttl)));
                tick();
                with_state(|s| s.timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), tick));
            }
            Msg::Paired(device) => {
                hide_code(ui);
                g.set_status(fill(t.get_pc_pair_done(), &device.name).into());
            }
            Msg::Over => {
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
    let path = peers::default_path();
    let res = Peers::load(&path).map_err(|e| e.to_string()).and_then(|mut p| {
        p.remove(&d.key)?;
        p.save(&path).map_err(|e| e.to_string())?;
        Ok(p)
    });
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
        if let Some(qr) = qr_image(ticket) {
            g.set_qr(Image::from_rgb8(qr));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_the_code_with_a_quiet_zone() {
        let text = "nudl://pair?v=1&id=0000&s=00000000000000000000000000000000&e=0";
        let (side, _) = nudl_bridge::qr::modules(text).unwrap();
        let qr = qr_image(text).unwrap();
        assert_eq!(qr.width() as usize, (side + 8) * 8);
        let px = qr.as_slice();
        // White around, the finder pattern's black corner inside it.
        assert_eq!(px[0], Rgb8Pixel { r: 255, g: 255, b: 255 });
        let corner = 4 * 8 * qr.width() as usize + 4 * 8;
        assert_eq!(px[corner], Rgb8Pixel { r: 0, g: 0, b: 0 });
    }
}
