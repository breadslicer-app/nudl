//! The bridge daemon in the Windows tray (`nudl-bridge.exe`, `nudl bridge`).
//!
//! [`start`] runs the tray on a thread of its own, beside the daemon: an
//! icon with a tooltip ("nudl · puente activo · N impresoras · M
//! dispositivos"), a menu (Abrir panel, Abrir nudl, Iniciar con Windows,
//! Salir) and, on a click, a flyout panel above the taskbar with the pairing
//! QR, the printers, the relay, who is connected and the paired devices.
//!
//! The tray is only a client of the daemon, through its local API (as
//! `nudl bridge status|pair|stop`), so the daemon's core knows nothing of
//! it: if the tray fails (no shell, a panic), it logs why and the daemon
//! keeps running. "Salir" asks the daemon to stop, as `nudl bridge stop`.
//!
//! Idle cost: an event loop with no window and one status request every
//! few seconds (the tooltip). The panel's window, its renderer's buffers
//! and its pairing code exist only while it is open.
//!
//! Elsewhere than Windows, [`start`] returns `None`.

#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod win;

use std::sync::Arc;

use nudl_bridge::log::Log;

/// The running tray.
#[derive(Debug)]
pub struct Tray {
    #[cfg(windows)]
    inner: ui::Handle,
}

impl Tray {
    /// Removes the icon and ends the tray's thread (waits up to 2 s).
    pub fn stop(self) {
        #[cfg(windows)]
        self.inner.stop();
    }
}

/// Starts the tray for the daemon this process runs: its icon shows once
/// that daemon answers (`bridge.json` names this process). `None` where
/// there is no tray (not Windows, or the thread cannot start).
#[must_use]
pub fn start(log: Arc<Log>) -> Option<Tray> {
    #[cfg(windows)]
    {
        ui::start(log).map(|inner| Tray { inner })
    }
    #[cfg(not(windows))]
    {
        let _ = log;
        None
    }
}
