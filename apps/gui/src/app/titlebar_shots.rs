//! `--only titlebar [--open <model>] [--lang es]`: the app's own title bar
//! (#90, Windows) as the window narrows, maximised and restored by its
//! button and by Windows (`ShowWindow`, as Win+Up/Down and a drag do),
//! minimised, and closed from its own button. Shots: `titlebar-bar-<width>.png`
//! (the bar's strip at each width of [`WIDTHS`], the last the window's
//! minimum), `titlebar-bar-long-<width>.png` (the same with a 45-character
//! update label, [`LONG_LABEL`]), `titlebar-wide.png`, `titlebar-compact.png`,
//! `titlebar-narrow.png`, `titlebar-min.png` (the whole window),
//! `titlebar-maximized.png`, `titlebar-restored.png` (restored by Windows:
//! the edges back) and, with a model, `titlebar-close.png` (the close prompt
//! the bar's Close brings). `titlebar shot:` lines say what each step checked
//! (ok/WRONG): the bar's content fits the room left of the caption buttons,
//! the gear is inside it, right of the tabs and in the bar's middle, Close is drawn at the right
//! edge, the maximise button follows the window whoever changed it, Close
//! asks first. The run ends through the bar's Close.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle as _;

use super::App;
use crate::ui::Updater;

/// The widths tried, logical px, widest first; 0 is the window's minimum.
/// Around each fold: `bar-compact` under 1000, `bar-narrow` under 940
/// (`main.slint`). `NUDL_UPDATE_DEMO=<version>` shows the update button in
/// the first sweep too.
const WIDTHS: &[u32] = &[1920, 1600, 1280, 1000, 999, 960, 940, 939, 880, 0];

/// The second sweep's update label: the longest the app shows (Spanish,
/// a download under way), whatever the run's language.
const LONG_LABEL: &str = "Descargando la actualización · 45% · Cancelar";

/// The window's height through the sweep, logical px.
const HEIGHT: f32 = 760.0;

/// The whole window is saved at these widths too, in the first sweep
/// (name, width).
const WHOLE: &[(&str, u32)] = &[("wide", 1600), ("compact", 960), ("narrow", 880), ("min", 0)];

/// The sweeps' steps: two per width, two sweeps.
const SWEEP: u32 = 2 * WIDTHS.len() as u32;

/// The steps after the sweeps.
const AFTER: u32 = 1 + 2 * SWEEP;

impl App {
    pub(super) fn titlebar_shot(self: &Rc<Self>, step: u32, dir: &Path, save: &dyn Fn(&str)) {
        let win = self.ui.window();
        let ok = |good: bool| if good { "ok" } else { "WRONG" };
        let mut wait = Duration::from_millis(500);
        if !self.ui.get_custom_chrome() {
            eprintln!("[nudl-gui] titlebar shot: the app's own title bar is off here (not Windows, or the phone layout)");
            let _ = slint::quit_event_loop();
            return;
        }
        // The button's state as the window is: maximised shows Restore and
        // no edges, restored shows Maximize and the edges.
        let follows = |maximized: bool| {
            let shown = self.ui.get_window_maximized();
            format!("window maximised {maximized}, button shows {} {}", if shown { "Restore" } else { "Maximize" }, ok(shown == maximized))
        };
        match step {
            0 => {
                // What `--open` brought, on the plate first.
                if !self.st.borrow().loads.idle() || self.st.borrow().arranging {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                if win.is_maximized() {
                    win.set_maximized(false);
                }
                eprintln!(
                    "[nudl-gui] titlebar shot: model {:?}, the window's minimum width {:.0} px",
                    self.ui.get_model_name(),
                    self.ui.get_desktop_min_width()
                );
            }
            s if s < AFTER => {
                let sweep = (s - 1) / SWEEP;
                let i = (((s - 1) % SWEEP) / 2) as usize;
                let want = WIDTHS[i];
                if (s - 1) % 2 == 0 {
                    let updater = self.ui.global::<Updater>();
                    if sweep == 1 && i == 0 {
                        updater.set_label(LONG_LABEL.into());
                        eprintln!("[nudl-gui] titlebar shot: the update label is now {LONG_LABEL:?} ({} characters)", LONG_LABEL.chars().count());
                    }
                    // The minimum: the desktop layout's own (a size asked of
                    // the window is not held to it).
                    let w = if want == 0 { self.ui.get_desktop_min_width().ceil() } else { want as f32 };
                    win.set_size(slint::LogicalSize::new(w, HEIGHT));
                    wait = Duration::from_millis(700);
                } else {
                    self.titlebar_check(want, sweep == 1, dir, save);
                    if sweep == 1 && i == WIDTHS.len() - 1 {
                        // Back to what the run had (`NUDL_UPDATE_DEMO` or
                        // nothing).
                        let label = match std::env::var("NUDL_UPDATE_DEMO") {
                            Ok(v) if !v.is_empty() => self.ui.global::<crate::ui::Strings>().get_update_available().replacen("{}", &v, 1),
                            _ => String::new(),
                        };
                        self.ui.global::<Updater>().set_label(label.into());
                    }
                }
            }
            s if s == AFTER => {
                win.set_size(slint::LogicalSize::new(1600.0, HEIGHT));
                // The maximise button.
                self.ui.invoke_window_maximize_toggle();
                wait = Duration::from_millis(900);
            }
            s if s == AFTER + 1 => {
                eprintln!("[nudl-gui] titlebar shot: maximise button: {}", follows(win.is_maximized()));
                save("titlebar-maximized.png");
                self.titlebar_check_close(win.size().to_logical(win.scale_factor()).width as u32, "maximized");
                // Restored by Windows (Win+Down, a drag off the top): not
                // through Slint.
                show_window(win, false);
                wait = Duration::from_millis(900);
            }
            s if s == AFTER + 2 => {
                eprintln!("[nudl-gui] titlebar shot: restored by Windows: {}", follows(win.is_maximized()));
                save("titlebar-restored.png");
                // Maximised by Windows (Win+Up, a drag to the top).
                show_window(win, true);
                wait = Duration::from_millis(900);
            }
            s if s == AFTER + 3 => {
                eprintln!("[nudl-gui] titlebar shot: maximised by Windows: {}", follows(win.is_maximized()));
                // Minimised while maximised: it comes back maximised.
                self.ui.invoke_window_minimize();
                wait = Duration::from_millis(700);
            }
            s if s == AFTER + 4 => {
                eprintln!(
                    "[nudl-gui] titlebar shot: minimise button: window minimised {}, the button still shows Restore {}",
                    ok(win.is_minimized()),
                    ok(self.ui.get_window_maximized())
                );
                show_window(win, false);
                wait = Duration::from_millis(900);
            }
            s if s == AFTER + 5 => {
                eprintln!("[nudl-gui] titlebar shot: back from the taskbar, maximised: {}", follows(win.is_maximized()));
                // The button restores it.
                self.ui.invoke_window_maximize_toggle();
                wait = Duration::from_millis(900);
            }
            s if s == AFTER + 6 => {
                eprintln!("[nudl-gui] titlebar shot: Restore button: {}", follows(win.is_maximized()));
                let restored = !win.is_maximized() && !self.ui.get_window_maximized();
                eprintln!("[nudl-gui] titlebar shot: the edges resize again {}", ok(restored));
            }
            s if s == AFTER + 7 => {
                // Close from the bar, the project changed: the close prompt
                // (#87) asks, Cancel keeps the window.
                if self.st.borrow().objects.is_empty() {
                    eprintln!("[nudl-gui] titlebar shot: no model (--open one): the close prompt is not tried");
                } else {
                    self.select(Some(0));
                    self.transform_edited("x", 60.0);
                    self.ui.invoke_window_close();
                    let asked = self.backup_shot_asking().0;
                    eprintln!("[nudl-gui] titlebar shot: Close with changes asks first {}", ok(asked));
                    wait = Duration::from_millis(600);
                }
            }
            s if s == AFTER + 8 => {
                if !self.st.borrow().objects.is_empty() {
                    save("titlebar-close.png");
                    self.close_answer(2);
                    eprintln!("[nudl-gui] titlebar shot: Cancel keeps the window {}", ok(!self.backup_shot_asking().0));
                }
            }
            s if s == AFTER + 9 => {
                // The bar's Close again, answered "Don't save" (or nothing
                // to ask): the app ends, as with the system's button.
                eprintln!("[nudl-gui] titlebar shot: Close, then Don't save: the run ends here");
                self.ui.invoke_window_close();
                if self.backup_shot_asking().0 {
                    self.close_answer(1);
                }
                wait = Duration::from_millis(3000);
            }
            _ => {
                eprintln!("[nudl-gui] titlebar shot: the bar's Close did not end the app (WRONG)");
                let _ = slint::quit_event_loop();
                return;
            }
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
        }
        self.next_shot(wait);
    }

    /// At width `want` (0: the minimum): the bar's strip, whether its
    /// content fits, the gear is inside the bar's room right of the tabs,
    /// and Close is at the right edge. `long`: the second sweep.
    fn titlebar_check(&self, want: u32, long: bool, dir: &Path, save: &dyn Fn(&str)) {
        let win = self.ui.window();
        let width = win.size().to_logical(win.scale_factor()).width.round() as u32;
        let (need, room, like) = (self.ui.get_bar_need(), self.ui.get_bar_room(), self.ui.get_bar_want());
        let fold = if self.ui.get_bar_narrow() {
            "narrow"
        } else if self.ui.get_bar_compact() {
            "compact"
        } else {
            "wide"
        };
        let asked = if want == 0 { "min".to_owned() } else { want.to_string() };
        let label = if long { ", long update label" } else { "" };
        eprintln!(
            "[nudl-gui] titlebar shot: asked {asked}, got {width} px ({fold}{label}): the bar needs {need:.0} of {room:.0} px {} (would like {like:.0}{})",
            if need <= room + 0.5 { "ok" } else { "WRONG" },
            if like <= room + 0.5 { "" } else { ": the names elide" }
        );
        let (gear_left, gear_right, tabs) = (self.ui.get_gear_left(), self.ui.get_gear_right(), self.ui.get_tabs_right());
        eprintln!(
            "[nudl-gui] titlebar shot: {asked}{label}: the gear at {gear_left:.0}..{gear_right:.0}, inside the bar's {room:.0} px {}, right of the tabs ({tabs:.0}) {}",
            if gear_right <= room + 0.5 { "ok" } else { "WRONG" },
            if gear_left >= tabs { "ok" } else { "WRONG" }
        );
        // In the bar's middle (40 px high), as the tabs are.
        let (top, high) = (self.ui.get_gear_top(), self.ui.get_gear_height());
        let off = (top + high / 2.0 - 20.0).abs();
        eprintln!("[nudl-gui] titlebar shot: {asked}{label}: the gear centred in the bar {} ({:.1} px off)", if off <= 1.0 { "ok" } else { "WRONG" }, off);
        self.titlebar_check_close(width, &asked);
        let strip = if long { format!("titlebar-bar-long-{asked}.png") } else { format!("titlebar-bar-{asked}.png") };
        self.save_bar(dir, &strip);
        if !long && let Some((name, _)) = WHOLE.iter().find(|(_, w)| *w == want) {
            save(&format!("titlebar-{name}.png"));
        }
    }

    /// Close's cross drawn in the last 46 px of the bar (Breadslicer's
    /// `the_close_button_stays_in_reach_at_any_width`).
    fn titlebar_check_close(&self, width: u32, what: &str) {
        let Ok(shot) = self.ui.window().take_snapshot() else {
            eprintln!("[nudl-gui] titlebar shot: {what}: snapshot failed (WRONG)");
            return;
        };
        let scale = self.ui.window().scale_factor();
        let (w, h) = (shot.width(), shot.height());
        let bar = ((40.0 * scale).round() as u32).min(h);
        let button = ((46.0 * scale).round() as u32).min(w);
        let px = shot.as_bytes();
        let lit = (w - button..w)
            .flat_map(|x| (0..bar).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let i = ((y * w + x) * 4) as usize;
                u32::from(px[i]) + u32::from(px[i + 1]) + u32::from(px[i + 2]) > 450
            })
            .count();
        eprintln!(
            "[nudl-gui] titlebar shot: {what} ({width} px): Close drawn at the right edge {} ({lit} px lit)",
            if lit > 6 { "ok" } else { "WRONG" }
        );
    }

    /// Saves the top of the window (the bar and a little under it) as
    /// `dir/name`.
    fn save_bar(&self, dir: &Path, name: &str) {
        let Ok(shot) = self.ui.window().take_snapshot() else { return };
        let scale = self.ui.window().scale_factor();
        let rows = ((64.0 * scale).round() as u32).min(shot.height());
        let len = (shot.width() * rows * 4) as usize;
        let img = nudl_gcode::thumbnail::Image { width: shot.width(), height: rows, rgba: shot.as_bytes()[..len].to_vec() };
        let _ = std::fs::create_dir_all(dir);
        let path = dir.join(name);
        match std::fs::write(&path, nudl_gcode::thumbnail::encode_png(&img)) {
            Ok(()) => eprintln!("[nudl-gui] screenshot {}", path.display()),
            Err(e) => eprintln!("[nudl-gui] cannot write {}: {e}", path.display()),
        }
    }
}

/// Maximises or restores `window` the way Windows does it (Win+Up/Down, a
/// drag to or off the top of the screen): `ShowWindow` on its handle, past
/// Slint and winit, which only hear of it from `WM_SIZE`.
#[cfg(windows)]
#[allow(unsafe_code)]
fn show_window(window: &slint::Window, maximize: bool) {
    use slint::winit_030::WinitWindowAccessor as _;
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    #[link(name = "user32")]
    unsafe extern "system" {
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    }
    const SW_MAXIMIZE: i32 = 3;
    const SW_RESTORE: i32 = 9;
    let hwnd = window
        .with_winit_window(|w| match w.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get()),
            _ => None,
        })
        .flatten();
    match hwnd {
        // SAFETY: the window's own live handle, on the thread that owns it.
        Some(hwnd) => unsafe {
            ShowWindow(hwnd, if maximize { SW_MAXIMIZE } else { SW_RESTORE });
        },
        None => eprintln!("[nudl-gui] titlebar shot: no window handle for ShowWindow (WRONG)"),
    }
}

/// Elsewhere there is no title bar of the app's own: the run ends first.
#[cfg(not(windows))]
fn show_window(window: &slint::Window, maximize: bool) {
    window.set_maximized(maximize);
}
