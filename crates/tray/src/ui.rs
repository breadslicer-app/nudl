//! The tray's thread: the icon and its menu (tray-icon), the status worker
//! that feeds the tooltip and the panel, and the panel (Slint, software
//! renderer), made when it opens and dropped when it closes.
//!
//! Everything here is a client of the daemon through its local API; a
//! failure ends this thread only (logged), never the daemon.

use std::cell::RefCell;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nudl_bridge::log::Log;
use nudl_bridge::pairing::{self, QrPixels, Update};
use nudl_bridge::protocol::{
    DeviceInfo, ErrorCode, Link, PrinterInfo, PrinterState, RemoteStatus, SessionInfo, SessionKind,
};
use nudl_bridge::{ClientError, Endpoint, LocalClient, autostart};
use slint::winit_030::{EventResult, WinitWindowAccessor as _, winit};
use slint::{ComponentHandle as _, Image, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString, VecModel};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::win;

/// The Rust code Slint generates from `ui/panel.slint`. Generated code does
/// not follow the workspace lints.
#[allow(
    unused_qualifications,
    unreachable_pub,
    missing_debug_implementations,
    clippy::all
)]
mod panel_ui {
    slint::include_modules!();
}

use panel_ui::{Device, Panel, Row, Strings};

/// How the tray says hello (its own sessions are left out of "Conectados").
const CLIENT: &str = "nudl-bridge (tray)";
/// The panel's width, logical pixels (its height follows its content).
const WIDTH: f32 = 360.0;
/// Between the panel and the taskbar or the screen's edge, logical pixels.
const MARGIN: f32 = 12.0;
/// The status, while the panel is closed (the tooltip) and open.
const SLOW: Duration = Duration::from_secs(5);
const FAST: Duration = Duration::from_secs(1);
/// nudl's icon, every size (`scripts/make_icon.py`).
const ICO: &[u8] = include_bytes!("../../../packaging/windows/nudl.ico");

/// The tray's thread, seen from the daemon's.
pub(crate) struct Handle {
    quit: Arc<AtomicBool>,
    done: Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handle").finish_non_exhaustive()
    }
}

impl Handle {
    pub(crate) fn stop(mut self) {
        self.quit.store(true, Ordering::SeqCst);
        let _ = slint::invoke_from_event_loop(|| {
            close_panel();
            let _ = slint::quit_event_loop();
        });
        // The icon goes when the thread drops it; a stuck thread does not
        // hold the daemon's exit.
        if self.done.recv_timeout(Duration::from_secs(2)).is_ok()
            && let Some(t) = self.thread.take()
        {
            let _ = t.join();
        }
    }
}

pub(crate) fn start(log: Arc<Log>) -> Option<Handle> {
    let quit = Arc::new(AtomicBool::new(false));
    let (done_tx, done) = mpsc::channel();
    let q = Arc::clone(&quit);
    let thread = std::thread::Builder::new()
        .name("nudl-tray".into())
        .spawn(move || {
            if wait_for_daemon(&q) {
                match std::panic::catch_unwind(AssertUnwindSafe(|| run(&log, &q))) {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => log.warn(&format!("tray: {e}; the bridge keeps running without it")),
                    Err(_) => log.warn("tray: it crashed; the bridge keeps running without it"),
                }
            }
            let _ = done_tx.send(());
        })
        .ok()?;
    Some(Handle {
        quit,
        done,
        thread: Some(thread),
    })
}

/// Waits until this process's daemon answers (`bridge.json` names it); false
/// when told to quit first (the daemon could not start: another one runs).
fn wait_for_daemon(quit: &AtomicBool) -> bool {
    let me = std::process::id();
    let path = nudl_bridge::default_endpoint_path();
    while !quit.load(Ordering::SeqCst) {
        if Endpoint::load(&path).ok().flatten().is_some_and(|e| e.pid == me) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// What the status worker reads from the daemon.
#[derive(Clone, Debug, Default)]
struct Snapshot {
    printers: Vec<PrinterInfo>,
    remote: RemoteStatus,
    sessions: Vec<SessionInfo>,
    devices: Vec<DeviceInfo>,
}

impl Snapshot {
    fn remote_devices(&self) -> usize {
        self.sessions.iter().filter(|s| s.kind == SessionKind::Remote).count()
    }
}

/// Orders for the status worker.
enum Cmd {
    /// Read now, then every `FAST` (panel open) or `SLOW`.
    Rate(Duration),
    Now,
}

/// The texts the icon and its menu need (the panel reads its own).
#[derive(Clone, Debug)]
struct Texts {
    tooltip: String,
    printers_one: String,
    printers_many: String,
    devices_one: String,
    devices_many: String,
    menu_panel: String,
    menu_app: String,
    menu_autostart: String,
    menu_quit: String,
}

impl Texts {
    fn load() -> Result<Self, String> {
        let p = Panel::new().map_err(|e| e.to_string())?;
        select_language();
        let s = p.global::<Strings>();
        Ok(Self {
            tooltip: s.get_tooltip().into(),
            printers_one: s.get_printers_one().into(),
            printers_many: s.get_printers_many().into(),
            devices_one: s.get_devices_one().into(),
            devices_many: s.get_devices_many().into(),
            menu_panel: s.get_menu_panel().into(),
            menu_app: s.get_menu_app().into(),
            menu_autostart: s.get_menu_autostart().into(),
            menu_quit: s.get_menu_quit().into(),
        })
    }

    fn tooltip(&self, s: &Snapshot) -> String {
        let count = |n: usize, one: &str, many: &str| if n == 1 { one.to_owned() } else { fill(many, n) };
        let printers = count(s.printers.len(), &self.printers_one, &self.printers_many);
        let devices = count(s.remote_devices(), &self.devices_one, &self.devices_many);
        fill(&fill(&self.tooltip, printers), devices)
    }
}

/// The app's language (`language.json` in `%APPDATA%\nudl`, which nudl-gui's
/// settings write), else English whatever the system's locale. Slint wants a
/// component made first: [`Texts::load`] calls it, the panels made later keep it.
fn select_language() {
    let code = std::env::var_os("APPDATA")
        .and_then(|d| std::fs::read_to_string(std::path::Path::new(&d).join("nudl").join("language.json")).ok())
        .and_then(|text| {
            // {"language":"es"}: the string after the key.
            let parts: Vec<&str> = text.split('"').collect();
            let at = parts.iter().position(|p| *p == "language")?;
            parts.get(at + 2).map(|s| (*s).to_owned())
        })
        .unwrap_or_default();
    if slint::select_bundled_translation(&code).is_err() {
        let _ = slint::select_bundled_translation("en");
    }
}

/// Fills the first `{}` of `text`.
fn fill(text: &str, value: impl std::fmt::Display) -> String {
    text.replacen("{}", &value.to_string(), 1)
}

/// The open panel.
struct Open {
    ui: Panel,
    monitor: win::Monitor,
    /// Stops the current pairing wait.
    cancel: Arc<AtomicBool>,
    /// When the code shown expires.
    deadline: Option<Instant>,
    countdown: slint::Timer,
    /// The devices as listed (the row's index → its key).
    devices: Vec<DeviceInfo>,
}

struct State {
    log: Arc<Log>,
    texts: Texts,
    tray: TrayIcon,
    autostart: CheckMenuItem,
    status: Sender<Cmd>,
    last: Snapshot,
    tooltip: String,
    panel: Option<Open>,
    /// When the panel last closed by losing the focus: a click on the icon
    /// right after (what took the focus) must not open it again.
    closed_at: Option<Instant>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// `NUDL_TRAY_SHOT` is set: the panel stays open without the focus.
static SHOT: AtomicBool = AtomicBool::new(false);

/// Pairing runs, numbered: an update of an older one is dropped.
static PAIR_RUN: AtomicU64 = AtomicU64::new(0);

/// Runs on the tray's thread until the daemon stops.
fn run(log: &Arc<Log>, quit: &AtomicBool) -> Result<(), String> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|a| {
            use winit::platform::windows::WindowAttributesExtWindows as _;
            // A flyout: no taskbar button, no Alt+Tab entry.
            a.with_skip_taskbar(true)
        })
        .select()
        .map_err(|e| format!("no window system: {e}"))?;
    let texts = Texts::load()?;
    win::menus_follow_system_theme();

    let menu = Menu::new();
    let open = MenuItem::with_id("panel", &texts.menu_panel, true, None);
    let app = MenuItem::with_id("app", &texts.menu_app, true, None);
    let auto = CheckMenuItem::with_id("autostart", &texts.menu_autostart, true, autostart_on(), None);
    let quit_item = MenuItem::with_id("quit", &texts.menu_quit, true, None);
    menu.append_items(&[
        &open,
        &app,
        &PredefinedMenuItem::separator(),
        &auto,
        &PredefinedMenuItem::separator(),
        &quit_item,
    ])
    .map_err(|e| e.to_string())?;
    let tooltip = fill(&fill(&texts.tooltip, texts.printers_many.replace("{}", "0")), "…");
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(&tooltip)
        .with_icon(tray_icon_image(win::system_scale())?)
        .build()
        .map_err(|e| format!("no tray icon: {e}"))?;

    TrayIconEvent::set_event_handler(Some(|e: TrayIconEvent| match e {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            rect,
            ..
        } => {
            let at = (
                rect.position.x as i32 + i32::try_from(rect.size.width / 2).unwrap_or(0),
                rect.position.y as i32 + i32::try_from(rect.size.height / 2).unwrap_or(0),
            );
            let _ = slint::invoke_from_event_loop(move || toggle_panel(Some(at)));
        }
        // The menu shows on the button's release: tick the checkbox as the
        // Run key is now (Task Manager can change it).
        TrayIconEvent::Click {
            button: MouseButton::Right,
            button_state: MouseButtonState::Down,
            ..
        } => {
            with_state(|s| s.autostart.set_checked(autostart_on()));
        }
        _ => {}
    }));
    MenuEvent::set_event_handler(Some(Arc::new(|e: MenuEvent| {
        let id = e.id().0.clone();
        let _ = slint::invoke_from_event_loop(move || menu_action(&id));
    })));

    let status = start_status_worker();
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            log: Arc::clone(log),
            texts,
            tray,
            autostart: auto,
            status,
            last: Snapshot::default(),
            tooltip,
            panel: None,
            closed_at: None,
        });
    });
    log.info("tray icon shown");
    if let Some(dir) = std::env::var_os("NUDL_TRAY_SHOT") {
        SHOT.store(true, Ordering::SeqCst);
        screenshot_run(std::path::PathBuf::from(dir));
    }
    let result = if quit.load(Ordering::SeqCst) {
        Ok(())
    } else {
        slint::run_event_loop_until_quit().map_err(|e| e.to_string())
    };
    close_panel();
    // Drops the icon (it leaves the tray) and the worker's channel (it ends).
    STATE.with(|s| s.borrow_mut().take());
    result
}

/// `NUDL_TRAY_SHOT=<dir>` (tests, screenshots): logs where the icon is,
/// opens the panel, and once its code and status are in saves
/// `<dir>/tray-panel.png` (the window as Slint draws it). The panel stays
/// open, focus or not (Esc or × close it).
fn screenshot_run(dir: std::path::PathBuf) {
    with_state(|s| {
        if let Some(r) = s.tray.rect() {
            s.log.info(&format!(
                "tray: icon at {},{} {}x{}",
                r.position.x, r.position.y, r.size.width, r.size.height
            ));
        }
    });
    slint::Timer::single_shot(Duration::from_millis(500), || open_panel(None));
    slint::Timer::single_shot(Duration::from_secs(5), move || {
        let Some(Some(ui)) = with_state(|s| s.panel.as_ref().map(|p| p.ui.clone_strong())) else { return };
        let res = ui.window().take_snapshot().map_err(|e| e.to_string()).and_then(|shot| {
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("tray-panel.png");
            let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), shot.width(), shot.height());
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().map_err(|e| e.to_string())?;
            w.write_image_data(shot.as_bytes()).map_err(|e| e.to_string())?;
            Ok(path)
        });
        with_state(|s| match res {
            Ok(p) => s.log.info(&format!("tray: saved {}", p.display())),
            Err(e) => s.log.warn(&format!("tray: no screenshot: {e}")),
        });
    });
}

/// The icon for a scale: the .ico's image of the small-icon size (16 px at
/// 100 %), or the next bigger one.
fn tray_icon_image(scale: f32) -> Result<tray_icon::Icon, String> {
    let want = (16.0 * scale).round() as u32;
    let (rgba, side) = ico_image(ICO, want).ok_or("the icon does not read")?;
    tray_icon::Icon::from_rgba(rgba, side, side).map_err(|e| e.to_string())
}

/// The RGBA pixels of the .ico's PNG image closest to `want` px (the
/// smallest not under it, else the biggest), and its side.
fn ico_image(ico: &[u8], want: u32) -> Option<(Vec<u8>, u32)> {
    let u16_at = |i: usize| Some(u16::from_le_bytes([*ico.get(i)?, *ico.get(i + 1)?]));
    let u32_at = |i: usize| Some(u32::from_le_bytes(ico.get(i..i + 4)?.try_into().ok()?));
    let count = usize::from(u16_at(4)?);
    let mut entries: Vec<(u32, usize, usize)> = (0..count)
        .filter_map(|n| {
            let e = 6 + 16 * n;
            let side = match *ico.get(e)? {
                0 => 256,
                s => u32::from(s),
            };
            Some((side, usize::try_from(u32_at(e + 12)?).ok()?, usize::try_from(u32_at(e + 8)?).ok()?))
        })
        .collect();
    entries.sort_by_key(|e| e.0);
    let &(side, offset, len) = entries.iter().find(|e| e.0 >= want).or(entries.last())?;
    let png = ico.get(offset..offset + len)?;
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.width != side {
        return None;
    }
    buf.truncate(info.buffer_size());
    Some((buf, side))
}

/// Whether the Run key starts the bridge.
fn autostart_on() -> bool {
    autostart::installed().ok().flatten().is_some()
}

/// `nudl-bridge.exe`: what the Run key starts (this process, or the one
/// beside `nudl.exe` when the console `nudl bridge` runs the tray).
fn bridge_exe() -> Option<std::path::PathBuf> {
    let me = std::env::current_exe().ok()?;
    let exe = me.with_file_name("nudl-bridge.exe");
    Some(if exe.exists() { exe } else { me })
}

fn menu_action(id: &str) {
    match id {
        "panel" => open_panel(win::cursor()),
        "app" => open_app(),
        "autostart" => {
            let want = with_state(|s| s.autostart.is_checked()).unwrap_or(false);
            let res = if want {
                bridge_exe().map_or_else(|| Err(std::io::Error::other("no executable")), |e| autostart::install(&e))
            } else {
                autostart::uninstall()
            };
            with_state(|s| {
                match &res {
                    Ok(()) => s.log.info(if want {
                        "tray: starts at login now"
                    } else {
                        "tray: no longer starts at login"
                    }),
                    Err(e) => s.log.warn(&format!("tray: cannot change the start at login: {e}")),
                }
                s.autostart.set_checked(autostart_on());
            });
        }
        "quit" => quit_bridge(),
        _ => {}
    }
}

/// "Quit": the daemon stops as with `nudl bridge stop`; this thread ends
/// when it has (the daemon's thread stops the tray).
fn quit_bridge() {
    close_panel();
    let log = with_state(|s| Arc::clone(&s.log));
    let _ = std::thread::Builder::new().name("nudl-tray-quit".into()).spawn(move || {
        if let Some(l) = &log {
            l.info("tray: Quit");
        }
        let res = LocalClient::connect_local(CLIENT).and_then(|mut c| c.shutdown());
        if let Err(e) = res
            && let Some(l) = &log
        {
            l.warn(&format!("tray: the bridge did not take the stop: {e}"));
        }
        // A daemon that does not stop in time is ended.
        std::thread::sleep(Duration::from_secs(15));
        if let Some(l) = &log {
            l.warn("tray: the bridge did not stop in 15 s: ending it");
        }
        std::process::exit(0);
    });
}

/// "Abrir nudl": `nudl-gui.exe` beside this executable.
fn open_app() {
    close_panel();
    let Some(gui) = std::env::current_exe().ok().map(|e| e.with_file_name("nudl-gui.exe")) else {
        return;
    };
    if let Err(e) = std::process::Command::new(&gui).spawn() {
        with_state(|s| s.log.warn(&format!("tray: cannot open {}: {e}", gui.display())));
    }
}

// ---------------------------------------------------------------------------
// The status worker.

fn start_status_worker() -> Sender<Cmd> {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("nudl-tray-status".into())
        .spawn(move || status_worker(&rx));
    tx
}

fn status_worker(rx: &Receiver<Cmd>) {
    let mut client: Option<LocalClient> = None;
    let mut every = SLOW;
    loop {
        if client.is_none() {
            client = LocalClient::connect_local(CLIENT).ok();
        }
        if let Some(c) = client.as_mut() {
            match read_status(c) {
                Ok(snap) => {
                    let _ = slint::invoke_from_event_loop(move || apply_status(snap));
                }
                Err(_) => client = None,
            }
        }
        match rx.recv_timeout(every) {
            Ok(Cmd::Rate(d)) => every = d,
            Ok(Cmd::Now) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn read_status(c: &mut LocalClient) -> Result<Snapshot, ClientError> {
    let printers = c.printers()?;
    let remote = c.remote_status()?;
    let sessions = match c.sessions() {
        Ok(s) => s,
        Err(e) if e.code() == Some(ErrorCode::UnknownRequest) => Vec::new(),
        Err(e) => return Err(e),
    };
    let devices = match c.devices() {
        Ok(d) => d,
        Err(e) if e.code().is_some() => pairing::paired_from_file(),
        Err(e) => return Err(e),
    };
    Ok(Snapshot {
        printers,
        remote,
        sessions,
        devices,
    })
}

fn apply_status(snap: Snapshot) {
    let panel = with_state(|s| {
        let tip = s.texts.tooltip(&snap);
        if tip != s.tooltip {
            let _ = s.tray.set_tooltip(Some(&tip));
            s.tooltip = tip;
        }
        s.last = snap.clone();
        s.panel.as_ref().map(|p| p.ui.as_weak())
    })
    .flatten();
    if let Some(ui) = panel.and_then(|w| w.upgrade()) {
        fill_status(&ui, &snap);
    }
}

// ---------------------------------------------------------------------------
// The panel.

fn toggle_panel(at: Option<(i32, i32)>) {
    let (open, just_closed) = with_state(|s| {
        (
            s.panel.is_some(),
            s.closed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(400)),
        )
    })
    .unwrap_or((false, false));
    if open {
        close_panel();
    } else if !just_closed {
        open_panel(at);
    }
}

fn open_panel(at: Option<(i32, i32)>) {
    if with_state(|s| s.panel.is_some()).unwrap_or(true) {
        // Already open: to the front.
        with_state(|s| {
            if let Some(p) = &s.panel {
                focus(&p.ui);
            }
        });
        return;
    }
    let ui = match Panel::new() {
        Ok(ui) => ui,
        Err(e) => {
            with_state(|s| s.log.warn(&format!("tray: no panel: {e}")));
            return;
        }
    };
    let (x, y) = at.or_else(win::cursor).unwrap_or((0, 0));
    let Some(monitor) = win::monitor_at(x, y) else { return };
    ui.set_version(fill(&ui.global::<Strings>().get_version(), env!("CARGO_PKG_VERSION")).into());
    ui.on_dismiss(|| defer(close_panel));
    ui.on_new_code(start_pairing);
    ui.on_open_app(|| defer(open_app));
    ui.on_resized(|| defer(place_panel));
    ui.on_ask_revoke(ask_revoke);
    ui.on_revoke(|i| {
        if let Ok(i) = usize::try_from(i) {
            revoke(i);
        }
    });
    // The winit window comes after `show` returns: its first event sets it up.
    let mut fresh = true;
    ui.window().on_winit_window_event(move |_, e| {
        if std::mem::take(&mut fresh) {
            defer(window_created);
        }
        match e {
            winit::event::WindowEvent::Focused(false) if !SHOT.load(Ordering::SeqCst) => defer(|| {
                close_panel();
                with_state(|s| s.closed_at = Some(Instant::now()));
            }),
            winit::event::WindowEvent::ScaleFactorChanged { .. } => defer(place_panel),
            _ => {}
        }
        EventResult::Propagate
    });
    let last = with_state(|s| s.last.clone()).unwrap_or_default();
    fill_status(&ui, &last);
    with_state(|s| {
        s.panel = Some(Open {
            ui: ui.clone_strong(),
            monitor,
            cancel: Arc::new(AtomicBool::new(false)),
            deadline: None,
            countdown: slint::Timer::default(),
            devices: last.devices.clone(),
        });
        let _ = s.status.send(Cmd::Rate(FAST));
    });
    // Where it goes, before the window exists (no jump), then again with
    // the size it really has.
    place_panel();
    if let Err(e) = ui.show() {
        with_state(|s| s.log.warn(&format!("tray: cannot show the panel: {e}")));
        close_panel();
        return;
    }
    start_pairing();
}

/// The panel's window exists: Windows 11's corners (else a border of our
/// own), its place at its real scale, the focus (so it closes when it loses
/// it, as the system's flyouts).
fn window_created() {
    let Some(Some(ui)) = with_state(|s| s.panel.as_ref().map(|p| p.ui.clone_strong())) else { return };
    let rounded = ui
        .window()
        .with_winit_window(|w| hwnd(w).is_some_and(|h| win::round_corners(h, (0x3c, 0x45, 0x4d))))
        .unwrap_or(false);
    ui.set_draw_border(!rounded);
    place_panel();
    focus(&ui);
}

/// Runs `f` on the event loop after the current event (never drop the
/// panel from inside its own callbacks).
fn defer(f: impl FnOnce() + 'static) {
    slint::Timer::single_shot(Duration::ZERO, f);
}

fn hwnd(w: &winit::window::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    match w.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

fn focus(ui: &Panel) {
    ui.window().with_winit_window(|w| {
        if let Some(h) = hwnd(w) {
            win::foreground(h);
        }
        w.focus_window();
    });
}

/// Puts the panel in the work area's corner by the taskbar: bottom right
/// (taskbar at the bottom or on the right), top right (at the top), bottom
/// left (on the left).
fn place_panel() {
    let Some(Some((ui, monitor))) = with_state(|s| s.panel.as_ref().map(|p| (p.ui.clone_strong(), p.monitor))) else {
        return;
    };
    let (work, bounds) = (monitor.work, monitor.bounds);
    // The window's own scale once it exists, else the monitor's.
    let scale = if ui.window().is_visible() { ui.window().scale_factor() } else { monitor.scale };
    let margin = (MARGIN * scale).round() as i32;
    let room = (work.bottom - work.top - 2 * margin) as f32 / scale;
    let height = ui.get_natural_height().min(room).max(100.0);
    let (w, h) = ((WIDTH * scale).round() as i32, (height * scale).round() as i32);
    // Physical: what Slint draws at its scale is what the window gets.
    ui.window().set_size(slint::PhysicalSize::new(w.unsigned_abs(), h.unsigned_abs()));
    let x = if work.left > bounds.left { work.left + margin } else { work.right - w - margin };
    let y = if work.top > bounds.top { work.top + margin } else { work.bottom - h - margin };
    ui.window().set_position(slint::PhysicalPosition::new(x, y));
}

fn close_panel() {
    let open = with_state(|s| {
        let _ = s.status.send(Cmd::Rate(SLOW));
        s.panel.take()
    })
    .flatten();
    if let Some(p) = open {
        p.cancel.store(true, Ordering::SeqCst);
        p.countdown.stop();
        let _ = p.ui.hide();
        // `p` drops here: the window, its buffers, the code's image.
    }
}

fn fill_status(ui: &Panel, snap: &Snapshot) {
    let t = ui.global::<Strings>();
    let printers: Vec<Row> = snap.printers.iter().map(|p| printer_row(&t, p)).collect();
    if !same(&ui.get_printers(), &printers) {
        ui.set_printers(ModelRc::new(VecModel::from(printers)));
    }
    let remote = remote_row(&t, &snap.remote);
    if ui.get_remote() != remote {
        ui.set_remote(remote);
    }
    let sessions = session_rows(&t, &snap.sessions);
    if !same(&ui.get_sessions(), &sessions) {
        ui.set_sessions(ModelRc::new(VecModel::from(sessions)));
    }
    // Leave the list alone while a "Revocar" waits for its yes.
    if ui.get_confirm() < 0 {
        set_devices(ui, &snap.devices);
    }
}

/// The model shows these rows already (then leave it: no relayout, no
/// redraw, a click in progress keeps its target).
fn same<T: Clone + PartialEq + 'static>(model: &ModelRc<T>, rows: &[T]) -> bool {
    use slint::Model as _;
    model.row_count() == rows.len() && model.iter().zip(rows).all(|(a, b)| a == *b)
}

fn set_devices(ui: &Panel, list: &[DeviceInfo]) {
    let t = ui.global::<Strings>();
    let rows: Vec<Device> = list
        .iter()
        .map(|d| {
            let day = d.paired_at.split_whitespace().next().unwrap_or_default();
            let mut detail = fill(&t.get_paired_at(), day);
            if d.connected {
                detail.push_str(&t.get_device_online());
            }
            Device {
                name: d.name.clone().into(),
                detail: detail.into(),
                connected: d.connected,
            }
        })
        .collect();
    if !same(&ui.get_devices(), &rows) {
        ui.set_devices(ModelRc::new(VecModel::from(rows)));
    }
    with_state(|s| {
        if let Some(p) = s.panel.as_mut() {
            p.devices = list.to_vec();
        }
    });
}

fn printer_row(t: &Strings<'_>, p: &PrinterInfo) -> Row {
    let (detail, tint) = match (&p.link, &p.state) {
        (Link::Offline { error, .. }, _) => (fill(&t.get_st_offline(), error), 3),
        (Link::Connecting, _) | (_, None) => (t.get_st_connecting().into(), 1),
        (_, Some(s)) => (state_line(t, s), if s.print_error.is_some() { 3 } else { 0 }),
    };
    Row {
        name: p.name.clone().into(),
        detail: detail.into(),
        tint,
    }
}

/// The printer's state as the app's printer dialog says it.
fn state_line(t: &Strings<'_>, s: &PrinterState) -> String {
    let state: SharedString = match s.gcode_state.to_ascii_uppercase().as_str() {
        "IDLE" | "FINISH" | "INIT" => t.get_st_ready(),
        "PREPARE" => t.get_st_preparing(),
        "RUNNING" => t.get_st_printing(),
        "PAUSE" => t.get_st_paused(),
        "FAILED" => t.get_st_failed(),
        _ => t.get_st_online(),
    };
    let mut line = state.to_string();
    if s.is_active() {
        if let Some(p) = s.percent {
            line += &format!(" {p}%");
        }
        if let Some(m) = s.remaining_minutes {
            line += " · ";
            line += &fill(&t.get_st_left(), format!("{}h {:02}m", m / 60, m % 60));
        }
    }
    if !s.hms.is_empty() {
        line += " · ";
        line += &fill(&t.get_st_warnings(), s.hms.len());
    }
    line
}

fn remote_row(t: &Strings<'_>, r: &RemoteStatus) -> Row {
    let (name, detail, tint) = if !r.enabled {
        (t.get_remote_off(), r.error.clone().unwrap_or_default().into(), 2)
    } else if r.relay.is_none() {
        (t.get_relay_down(), t.get_relay_none(), 1)
    } else if r.relay_connected {
        let host = r.relay.as_deref().map(relay_host).unwrap_or_default();
        (t.get_relay_ok(), host.into(), 0)
    } else {
        (t.get_relay_down(), t.get_relay_down_detail(), 1)
    };
    Row { name, detail, tint }
}

/// `https://use1-1.relay.n0.iroh-canary.iroh.link./` → its host.
fn relay_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split('/').next().unwrap_or(rest).trim_end_matches('.').to_owned()
}

fn since(t: &Strings<'_>, secs: u64) -> String {
    match secs {
        0..60 => t.get_since_now().into(),
        60..3600 => fill(&t.get_since_min(), secs / 60),
        _ => fill(&t.get_since_hours(), secs / 3600),
    }
}

/// Who is connected: the programs on this PC (the tray itself left out, one
/// line per program) and each device, with its path and round trip.
fn session_rows(t: &Strings<'_>, sessions: &[SessionInfo]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for s in sessions {
        let row = match s.kind {
            SessionKind::Local => {
                if s.client.starts_with(CLIENT) {
                    continue;
                }
                let program = if s.client.starts_with("nudl-gui") {
                    t.get_app_name().to_string()
                } else if s.client.starts_with("nudl-cli") {
                    t.get_cli_name().to_string()
                } else {
                    s.client.clone()
                };
                Row {
                    name: fill(&t.get_this_pc(), program).into(),
                    detail: since(t, s.connected_s).into(),
                    tint: 0,
                }
            }
            _ => {
                let mut parts = Vec::new();
                match s.relayed {
                    Some(true) => parts.push(t.get_relayed().to_string()),
                    Some(false) => parts.push(t.get_direct().to_string()),
                    None => {}
                }
                if let Some(ms) = s.rtt_ms {
                    parts.push(fill(&t.get_rtt(), ms));
                }
                parts.push(since(t, s.connected_s));
                Row {
                    name: s.device.clone().unwrap_or_else(|| s.client.clone()).into(),
                    detail: parts.join(" · ").into(),
                    tint: if s.relayed == Some(true) { 1 } else { 0 },
                }
            }
        };
        // One line per program: the GUI may have two sessions open.
        if !rows.iter().any(|r| r.name == row.name) {
            rows.push(row);
        }
    }
    rows
}

fn ask_revoke(i: i32) {
    let Some(Some((ui, name))) = with_state(|s| {
        let p = s.panel.as_ref()?;
        let d = p.devices.get(usize::try_from(i).ok()?)?;
        Some((p.ui.clone_strong(), d.name.clone()))
    }) else {
        return;
    };
    ui.set_confirm_text(fill(&ui.global::<Strings>().get_revoke_ask(), name).into());
    ui.set_confirm(i);
}

fn revoke(i: usize) {
    let Some(Some((ui, d))) = with_state(|s| {
        let p = s.panel.as_ref()?;
        Some((p.ui.clone_strong(), p.devices.get(i)?.clone()))
    }) else {
        return;
    };
    let t = ui.global::<Strings>();
    ui.set_confirm(-1);
    match pairing::revoke(&d.key) {
        Ok(left) => {
            with_state(|s| s.log.info(&format!("tray: revoked {}", d.name)));
            ui.set_note(fill(&t.get_revoked(), &d.name).into());
            let list: Vec<DeviceInfo> = with_state(|s| s.panel.as_ref().map(|p| p.devices.clone()))
                .flatten()
                .unwrap_or_default()
                .into_iter()
                .filter(|x| left.contains(&x.key))
                .collect();
            set_devices(&ui, &list);
        }
        Err(e) => ui.set_note(fill(&t.get_revoke_failed(), e).into()),
    }
    with_state(|s| {
        let _ = s.status.send(Cmd::Now);
    });
}

// ---------------------------------------------------------------------------
// The pairing code.

/// A new code (the panel opened, the last one was used or expired, or
/// "Código nuevo").
fn start_pairing() {
    let cancel = Arc::new(AtomicBool::new(false));
    let Some(Some(ui)) = with_state(|s| {
        let p = s.panel.as_mut()?;
        p.cancel.store(true, Ordering::SeqCst);
        p.cancel = Arc::clone(&cancel);
        p.deadline = None;
        p.countdown.stop();
        Some(p.ui.clone_strong())
    }) else {
        return;
    };
    ui.set_busy(true);
    ui.set_has_qr(false);
    ui.set_qr(Image::default());
    ui.set_countdown(SharedString::new());
    ui.set_pair_status(SharedString::new());
    let run = PAIR_RUN.fetch_add(1, Ordering::SeqCst) + 1;
    // The thread's updates, in order, onto the event loop.
    let post = Mutex::new(());
    let spawned = std::thread::Builder::new().name("nudl-tray-pair".into()).spawn(move || {
        pairing::run(CLIENT, &cancel, |u| {
            let _g = post.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = slint::invoke_from_event_loop(move || apply_pairing(run, u));
        });
    });
    if let Err(e) = spawned {
        apply_pairing(run, Update::Failed(e.to_string()));
    }
}

fn apply_pairing(run: u64, u: Update) {
    if run != PAIR_RUN.load(Ordering::SeqCst) {
        return;
    }
    let Some(Some(ui)) = with_state(|s| s.panel.as_ref().map(|p| p.ui.clone_strong())) else {
        return;
    };
    let t = ui.global::<Strings>();
    match u {
        Update::NotRunning => {
            ui.set_busy(false);
            ui.set_pair_status(fill(&t.get_pair_failed(), "-").into());
        }
        Update::RemoteOff(why) => {
            ui.set_busy(false);
            ui.set_pair_status(fill(&t.get_pair_remote_off(), why).into());
        }
        Update::Failed(why) => {
            ui.set_busy(false);
            ui.set_pair_status(fill(&t.get_pair_failed(), why).into());
        }
        Update::Devices(list) => {
            if ui.get_confirm() < 0 {
                set_devices(&ui, &list);
            }
        }
        Update::Code(qr, ttl) => {
            ui.set_busy(false);
            ui.set_qr_size(qr_size(&qr));
            ui.set_qr(Image::from_rgb8(SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
                &qr.rgb, qr.side, qr.side,
            )));
            ui.set_has_qr(true);
            with_state(|s| {
                if let Some(p) = s.panel.as_mut() {
                    p.deadline = Some(Instant::now() + Duration::from_secs(ttl));
                    p.countdown.start(slint::TimerMode::Repeated, Duration::from_secs(1), tick);
                }
            });
            tick();
        }
        Update::Paired(device) => {
            ui.set_note(fill(&t.get_pair_done(), &device.name).into());
            with_state(|s| {
                s.log.info(&format!("tray: paired {}", device.name));
                let _ = s.status.send(Cmd::Now);
            });
            // Single use: a fresh code for the next phone.
            start_pairing();
        }
        Update::Over => {
            let expired = with_state(|s| s.panel.as_ref().and_then(|p| p.deadline))
                .flatten()
                .is_none_or(|d| Instant::now() + Duration::from_secs(3) >= d);
            if expired {
                start_pairing();
            } else {
                // The daemon went away mid-wait: no loop of retries.
                ui.set_has_qr(false);
                ui.set_qr(Image::default());
                ui.set_countdown(SharedString::new());
                ui.set_pair_status(fill(&t.get_pair_failed(), "-").into());
            }
        }
    }
}

/// The code's size on screen: a whole number of logical pixels per module,
/// about 200 px (the image is 8 px a module, quiet zone included).
fn qr_size(qr: &QrPixels) -> f32 {
    let modules = (qr.side / 8).max(1) as f32;
    let per = (200.0 / modules).floor().max(3.0);
    modules * per
}

/// The countdown, once a second.
fn tick() {
    let Some(Some((ui, deadline))) = with_state(|s| s.panel.as_ref().map(|p| (p.ui.clone_strong(), p.deadline)))
    else {
        return;
    };
    let Some(deadline) = deadline else { return };
    let left = deadline.saturating_duration_since(Instant::now()).as_secs();
    let text = fill(&ui.global::<Strings>().get_pair_expires(), format!("{}:{:02}", left / 60, left % 60));
    ui.set_countdown(text.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ico_has_every_tray_size() {
        for (want, got) in [(16, 16), (20, 20), (24, 24), (28, 32), (32, 32), (48, 48), (300, 256)] {
            let (rgba, side) = ico_image(ICO, want).unwrap();
            assert_eq!(side, got, "for {want}");
            assert_eq!(rgba.len(), (side * side * 4) as usize);
        }
    }

    #[test]
    fn relay_hosts() {
        assert_eq!(relay_host("https://use1-1.relay.n0.iroh-canary.iroh.link./"), "use1-1.relay.n0.iroh-canary.iroh.link");
        assert_eq!(relay_host("https://r.example.com"), "r.example.com");
    }
}
