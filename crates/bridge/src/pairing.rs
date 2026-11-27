//! Pairing a phone from this PC's own windows (the desktop app's "Vincular
//! celular", the tray's panel), as `nudl bridge pair` does: a ticket from
//! the running daemon (`LocalClient::pairing`, local transport only), drawn
//! as a QR code, then the wait for the phone (`Event::Paired`). Revoking
//! edits `bridge-peers.json` as `nudl bridge revoke` (the daemon watches the
//! file and closes that phone at once).
//!
//! The ticket holds a secret: it lives only in the QR pixels handed to the
//! window and is dropped right after; it is never logged.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::peers::{self, Peers};
use crate::protocol::{DeviceInfo, ErrorCode, Event};
use crate::{ClientError, LocalClient};

/// A QR code as RGB pixels (black on white, with its quiet zone).
#[derive(Clone, PartialEq, Eq)]
pub struct QrPixels {
    /// Width and height in pixels.
    pub side: u32,
    /// `side * side * 3` bytes, row by row.
    pub rgb: Vec<u8>,
}

impl std::fmt::Debug for QrPixels {
    // The pixels are the secret: never print them.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "QrPixels({0}x{0})", self.side)
    }
}

/// What [`run`] reports, in order: maybe the devices, then a code (or why
/// not), then how the wait ended.
#[derive(Debug)]
pub enum Update {
    /// No daemon answers on this PC.
    NotRunning,
    /// The daemon runs without remote access; why.
    RemoteOff(String),
    Failed(String),
    /// The paired devices, from the daemon (who is connected, too).
    Devices(Vec<DeviceInfo>),
    /// The code to show and for how many seconds it is good.
    Code(QrPixels, u64),
    /// A phone used it.
    Paired(DeviceInfo),
    /// It expired, or the connection to the daemon broke.
    Over,
}

/// Asks the daemon for a ticket and waits for a phone to use it, until it
/// expires or `cancel` is set (then nothing more is reported). Blocking:
/// run it on a thread of its own. `client`: the name given in `hello`.
pub fn run(client: &str, cancel: &AtomicBool, mut report: impl FnMut(Update)) {
    let mut c = match LocalClient::connect_local(client) {
        Ok(c) => c,
        Err(ClientError::NotRunning) => return report(Update::NotRunning),
        Err(e) => return report(Update::Failed(e.to_string())),
    };
    if let Ok(d) = c.devices() {
        report(Update::Devices(d));
    }
    let (ticket, ttl) = match c.pairing() {
        Ok(t) => t,
        Err(e) if e.code() == Some(ErrorCode::Unavailable) => return report(Update::RemoteOff(e.to_string())),
        Err(e) => return report(Update::Failed(e.to_string())),
    };
    match qr_pixels(&ticket, 8, 4) {
        Some(qr) => report(Update::Code(qr, ttl)),
        None => return report(Update::Failed("QR".into())),
    }
    drop(ticket);
    let deadline = Instant::now() + Duration::from_secs(ttl);
    while Instant::now() < deadline && !cancel.load(Ordering::SeqCst) {
        match c.next_event(Duration::from_secs(1)) {
            Ok(Some(Event::Paired { device })) => {
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                report(Update::Paired(device));
                if let Ok(d) = c.devices() {
                    report(Update::Devices(d));
                }
                return;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    if !cancel.load(Ordering::SeqCst) {
        report(Update::Over);
    }
}

/// `text` as a QR code, `scale` pixels a module, with a quiet zone of
/// `quiet` modules.
#[must_use]
pub fn qr_pixels(text: &str, scale: usize, quiet: usize) -> Option<QrPixels> {
    let (side, dark) = crate::qr::modules(text).ok()?;
    let px = (side + 2 * quiet) * scale;
    let mut rgb = vec![255_u8; px * px * 3];
    for (i, p) in rgb.as_chunks_mut::<3>().0.iter_mut().enumerate() {
        let (x, y) = ((i % px) / scale, (i / px) / scale);
        if x >= quiet && y >= quiet && x < quiet + side && y < quiet + side && dark[(y - quiet) * side + x - quiet] {
            p.fill(0);
        }
    }
    Some(QrPixels {
        side: u32::try_from(px).ok()?,
        rgb,
    })
}

/// The paired devices from `bridge-peers.json` (none connected): what to
/// show when the daemon is not running.
#[must_use]
pub fn paired_from_file() -> Vec<DeviceInfo> {
    Peers::load(&peers::default_path())
        .map(|p| p.devices.iter().map(|d| d.info(false)).collect())
        .unwrap_or_default()
}

/// Unpairs the device with `key`; the devices left.
///
/// # Errors
///
/// When there is no such device or the file cannot be written.
pub fn revoke(key: &str) -> Result<Peers, String> {
    let path = peers::default_path();
    let mut p = Peers::load(&path).map_err(|e| e.to_string())?;
    p.remove(key)?;
    p.save(&path).map_err(|e| e.to_string())?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_the_code_with_a_quiet_zone() {
        let text = "nudl://pair?v=1&id=0000&s=00000000000000000000000000000000&e=0";
        let (side, _) = crate::qr::modules(text).unwrap();
        let qr = qr_pixels(text, 8, 4).unwrap();
        assert_eq!(qr.side as usize, (side + 8) * 8);
        assert_eq!(qr.rgb.len(), (qr.side * qr.side * 3) as usize);
        // White around, the finder pattern's black corner inside it.
        assert_eq!(&qr.rgb[..3], &[255, 255, 255]);
        let corner = (4 * 8 * qr.side as usize + 4 * 8) * 3;
        assert_eq!(&qr.rgb[corner..corner + 3], &[0, 0, 0]);
        assert_eq!(format!("{qr:?}"), format!("QrPixels({0}x{0})", qr.side));
    }
}
