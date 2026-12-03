/*
 * SPDX-FileCopyrightText: 2026 SynrgStudio
 * SPDX-License-Identifier: AGPL-3.0-only
 */

//! The app's own title bar (#90; Breadslicer's `window_chrome.rs`, #507,
//! copied). On Windows the main window drops the system's frame: the top
//! bar carries the caption buttons and is where the window is dragged from,
//! and the window's edges are where it is resized. Elsewhere (Linux, macOS)
//! and in the phone layout the system's frame stays.
//!
//! Breadslicer's `wire_framed!` (the kit's `FramedWindow`, for its other
//! windows) is left out: nudl has one window, its dialogs are drawn inside.

use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::window::ResizeDirection;

use crate::ui::MainWindow;

/// Whether this platform gets the app's own title bar.
pub(crate) const ON: bool = cfg!(target_os = "windows");

/// Turns the app's title bar on for `ui` and wires its buttons. Before the
/// window is shown.
pub(crate) fn wire(ui: &MainWindow) {
    if !ON {
        return;
    }
    ui.set_custom_chrome(true);
    let weak = ui.as_weak();
    ui.on_window_drag(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().with_winit_window(|w| {
                let _ = w.drag_window();
            });
        }
    });
    let weak = ui.as_weak();
    ui.on_window_minimize(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().set_minimized(true);
        }
    });
    let weak = ui.as_weak();
    ui.on_window_maximize_toggle(move || {
        if let Some(ui) = weak.upgrade() {
            let maximized = !maximized(ui.window()).unwrap_or_else(|| ui.window().is_maximized());
            ui.window().set_maximized(maximized);
            ui.set_window_maximized(maximized);
        }
    });
    let weak = ui.as_weak();
    ui.on_window_close(move || {
        if let Some(ui) = weak.upgrade() {
            // The same way as the system's close button: the window's close
            // handler asks about unsaved changes (#87, `confirm_close`).
            ui.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
        }
    });
    let weak = ui.as_weak();
    ui.on_window_resize(move |side| {
        let Some(direction) = direction(side) else {
            return;
        };
        if let Some(ui) = weak.upgrade() {
            ui.window().with_winit_window(|w| {
                let _ = w.drag_resize_window(direction);
            });
        }
    });
}

/// After the window is shown: the shadow a framed window has.
pub(crate) fn after_show(ui: &MainWindow) {
    if !ui.get_custom_chrome() {
        return;
    }
    #[cfg(target_os = "windows")]
    ui.window().with_winit_window(|w| {
        use slint::winit_030::winit::platform::windows::WindowExtWindows;
        w.set_undecorated_shadow(true);
    });
    note_size(ui);
}

/// Keeps the maximise button in step with the window: a drag to the top of
/// the screen, Win+Up/Down or a double click maximises or restores it
/// outside the button. Called from winit's `Resized`, which Slint 1.18
/// hands over before it updates its own flag: `Window::is_maximized` would
/// still say the state before, so winit's own is read (set from
/// `WM_SIZE` before the event goes out).
pub(crate) fn note_size(ui: &MainWindow) {
    if !ui.get_custom_chrome() {
        return;
    }
    if let Some(maximized) = maximized(ui.window()) {
        ui.set_window_maximized(maximized);
    }
}

/// Whether winit has `window` maximised; `None` while it is minimised (a
/// maximised window that is minimised comes back maximised: its button
/// keeps showing Restore) or before it exists.
fn maximized(window: &slint::Window) -> Option<bool> {
    window
        .with_winit_window(|w| (w.is_minimized() != Some(true)).then(|| w.is_maximized()))
        .flatten()
}

/// The edge `side` names, as the window's resize callback numbers them.
pub(crate) fn direction(side: i32) -> Option<ResizeDirection> {
    Some(match side {
        0 => ResizeDirection::North,
        1 => ResizeDirection::South,
        2 => ResizeDirection::East,
        3 => ResizeDirection::West,
        4 => ResizeDirection::NorthEast,
        5 => ResizeDirection::NorthWest,
        6 => ResizeDirection::SouthEast,
        7 => ResizeDirection::SouthWest,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_edge_names_a_direction_and_nothing_else_does() {
        for side in 0..8 {
            assert!(direction(side).is_some(), "{side}");
        }
        assert!(direction(8).is_none());
        assert!(direction(-1).is_none());
    }

    /// The numbers are the ones `main.slint`'s frame sends for each edge
    /// and corner (its comment on `window-resize`): N, S, E, W, NE, NW, SE,
    /// SW.
    #[test]
    fn each_edge_resizes_its_own_way() {
        use ResizeDirection as D;
        let want = [D::North, D::South, D::East, D::West, D::NorthEast, D::NorthWest, D::SouthEast, D::SouthWest];
        for (side, want) in want.into_iter().enumerate() {
            assert_eq!(direction(i32::try_from(side).unwrap_or(-1)), Some(want), "{side}");
        }
    }
}
