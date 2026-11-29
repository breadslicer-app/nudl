//! The phone's printers (#24): the "Impresoras" tab reaches the printers of
//! the PC's bridge daemon (`nudl bridge`) over iroh, from anywhere
//! (`nudl_bridge::remote`, the bridge's `remote` feature).
//!
//! One worker thread owns the connection (a `RemoteClient` is blocking and
//! takes one request at a time): it pairs, connects and reconnects with
//! backoff (the client has none of its own), follows the printers' state
//! events, uploads what the phone sliced, sends pause/resume/stop and
//! control commands, lists the SD card and streams the camera. The UI thread
//! only sends it [`Cmd`]s and applies what it posts back ([`Post`]) to the
//! `Remote` global of `ui/remote.slint`; texts come from `strings.slint`.
//!
//! What the phone keeps (`remote-phone.json` in the app's folder, private
//! storage on Android): its device key, made once (whoever has it *is* this
//! phone), and the paired PC ([`PairedDaemon`]). A pairing ticket comes
//! pasted, from `--pair` on the desktop, read by "Leer QR" (`scan.rs`, the
//! app's own camera view), or from the system camera scanning the PC's QR
//! code: the `nudl://pair` link opens the app (`NudlActivity` writes it to
//! `files/pair-ticket`, which `android.rs` polls).
//!
//! The desktop runs the same code with `--phone` (it builds wherever the
//! bridge's client does); a screenshot run starts no worker and shows
//! made-up states instead ([`demo`]).

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nudl_bridge::ClientError;
use nudl_bridge::protocol::{
    Confirmation, ControlCommand, ErrorCode, Event, FileEntry, FilesOp, Link, PrintOptions, PrintStage, PrinterInfo,
    PrinterState,
};
use nudl_bridge::remote::{self, DeviceKey, PairedDaemon, RemoteClient, Ticket};
use slint::{ComponentHandle as _, Image, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString, VecModel, Weak};

use crate::ui::{MainWindow, Remote, RemoteFile, RemotePrinter, Strings};

/// How the phone says hello (the daemon's log shows it).
const CLIENT: &str = "nudl Android";
/// Reconnecting waits 1 s, doubling up to this.
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// How often the worker asks for the printers again: it refreshes the
/// list, the path (direct or relay) and finds a dead connection.
const PING: Duration = Duration::from_secs(15);
/// What the phone asks of the camera (the daemon caps a relayed one).
const CAMERA_FPS: f32 = 4.0;
/// The longest a connection attempt may take (iroh's connect, the stream,
/// the hello) before the worker gives up on it.
const CONNECT_LIMIT: Duration = Duration::from_secs(60);

/// What the UI asks the worker.
#[derive(Debug)]
enum Cmd {
    /// A pairing ticket (`nudl://pair?...`), pasted or scanned.
    Pair(String),
    Unpair,
    /// Try to connect now instead of waiting.
    Retry,
    Print {
        printer: String,
        file_name: String,
        bytes: Arc<Vec<u8>>,
        options: PrintOptions,
    },
    Pause(String),
    Resume(String),
    Stop(String),
    Control(String, ControlCommand),
    /// The camera of this printer, or none.
    Camera(Option<String>),
    Files(String),
    FilePrint(String, String, PrintOptions),
    FileDelete(String, String),
}

/// Why pairing failed.
#[derive(Debug)]
enum PairError {
    /// Not a nudl pairing code at all.
    NotACode,
    OtherVersion,
    Expired,
    /// Used already, or no code is open on the PC.
    Used,
    Wrong,
    /// This phone was revoked on the PC.
    Revoked,
    Unreachable(String),
}

/// The path to the PC.
#[derive(Debug)]
enum LinkState {
    Connecting,
    Up { relayed: bool, rtt_ms: Option<u128> },
    Down { retry_in: Duration },
}

/// How a send goes.
#[derive(Debug)]
enum SendState {
    /// To the PC, then to the printer: the share done (none: not known yet).
    Stage(PrintStage, Option<f32>),
    Sent(Confirmation),
    CheckFailed(String),
    Failed(String),
}

/// What a command was, for the line that says how it went.
#[derive(Clone, Copy, Debug)]
enum Action {
    Pause,
    Resume,
    Stop,
    Speed,
    Light,
    FilePrint,
    FileDelete,
    Camera,
}

/// What the worker posts to the UI thread.
#[derive(Debug)]
enum Post {
    /// Paired (the PC's name) or not.
    Paired(Option<String>),
    PairBusy,
    PairFailed(PairError),
    Link(LinkState),
    Printers(Vec<PrinterInfo>),
    Printer(Box<PrinterInfo>),
    Send(SendState),
    Frame(SharedPixelBuffer<Rgb8Pixel>),
    CameraStarted(f32),
    CameraStopped(String),
    Files(String, Vec<FileEntry>),
    FilesFailed(String),
    Done(Action),
    Failed(Action, String),
}

// ---------- The UI thread ----------

/// The UI thread's side: the window, the worker's channel and what the
/// rows were made from (callbacks get row indices).
struct Ui {
    window: Weak<MainWindow>,
    tx: Option<Sender<Cmd>>,
    printers: Vec<PrinterInfo>,
    selected: Option<String>,
    files: Vec<FileEntry>,
    relayed: bool,
    /// The camera's cap while it streams.
    max_fps: Option<f32>,
    /// The camera is switched on and in sight (the tab shown, the panel open).
    camera_live: bool,
    /// The app is in front (Android: its window has the focus).
    foreground: bool,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|u| u.borrow_mut().as_mut().map(f))
}

fn with_ui<R>(f: impl FnOnce(&MainWindow) -> R) -> Option<R> {
    let w = with_state(|s| s.window.clone())?;
    w.upgrade().map(|ui| f(&ui))
}

fn send(cmd: Cmd) {
    with_state(|s| {
        if let Some(tx) = &s.tx {
            let _ = tx.send(cmd);
        }
    });
}

/// The selected printer's id.
fn selected() -> Option<String> {
    with_state(|s| s.selected.clone()).flatten()
}

/// A text of `strings.slint` with its `{}` filled in turn.
fn fill(text: SharedString, values: &[&dyn std::fmt::Display]) -> String {
    let mut out = text.to_string();
    for v in values {
        out = out.replacen("{}", &v.to_string(), 1);
    }
    out
}

/// Wires the `Remote` global; `start`: run the worker (the phone layout,
/// not a screenshot run). `ticket`: pair with it first (`--pair`).
pub(crate) fn install(ui: &MainWindow, start: bool, ticket: Option<String>) {
    if ticket.is_some() {
        ui.set_phone_tab(2);
    }
    let tx = start.then(|| spawn_worker(ticket));
    UI.with(|u| {
        *u.borrow_mut() = Some(Ui {
            window: ui.as_weak(),
            tx,
            printers: Vec::new(),
            selected: None,
            files: Vec::new(),
            relayed: false,
            max_fps: None,
            camera_live: false,
            foreground: true,
        });
    });
    let r = ui.global::<Remote>();
    r.on_pair(|text| {
        let text = text.trim().to_owned();
        if !text.is_empty() {
            send(Cmd::Pair(text));
        }
    });
    #[cfg(target_os = "android")]
    {
        r.set_can_paste(true);
        r.on_paste(|| {
            if let Some(text) = crate::android::clipboard_text() {
                let text = text.trim().to_owned();
                with_ui(|ui| ui.global::<Remote>().set_pair_text(text.clone().into()));
                send(Cmd::Pair(text));
            }
        });
    }
    r.on_unpair(|| send(Cmd::Unpair));
    r.on_retry(|| send(Cmd::Retry));
    r.on_pick(|i| {
        let id = with_state(|s| usize::try_from(i).ok().and_then(|i| s.printers.get(i)).map(|p| p.id.clone())).flatten();
        if let Some(id) = id {
            with_state(|s| {
                s.selected = Some(id.clone());
                s.files.clear();
            });
            follow_selected();
            refresh_printers();
            refresh_files();
            // The camera follows the printer shown.
            if with_state(|s| s.camera_live).unwrap_or(false) {
                send(Cmd::Camera(Some(id)));
            }
        }
    });
    r.on_send(send_package);
    r.on_pause(|| {
        if let Some(id) = selected() {
            send(Cmd::Pause(id));
        }
    });
    r.on_resume(|| {
        if let Some(id) = selected() {
            send(Cmd::Resume(id));
        }
    });
    r.on_stop(|| {
        if let Some(id) = selected() {
            send(Cmd::Stop(id));
        }
    });
    r.on_speed(|level| {
        if let (Some(id), Ok(level)) = (selected(), u8::try_from(level)) {
            send(Cmd::Control(id, ControlCommand::Speed { level }));
        }
    });
    r.on_light(|on| {
        if let Some(id) = selected() {
            send(Cmd::Control(id, ControlCommand::Light { on }));
        }
    });
    r.on_camera(|live| {
        let front = with_state(|s| {
            s.camera_live = live;
            s.foreground
        });
        if !live {
            with_ui(|ui| ui.global::<Remote>().set_has_frame(false));
        }
        send(Cmd::Camera(if live && front.unwrap_or(true) { selected() } else { None }));
    });
    r.on_refresh_files(|| {
        if let Some(id) = selected() {
            with_ui(|ui| ui.global::<Remote>().set_files_busy(true));
            send(Cmd::Files(id));
        }
    });
    r.on_print_file(|i| {
        let path = with_state(|s| usize::try_from(i).ok().and_then(|i| s.files.get(i)).map(|f| f.path.clone())).flatten();
        if let (Some(id), Some(path)) = (selected(), path) {
            let options = with_ui(|ui| options(&ui.global::<Remote>())).unwrap_or_default();
            send(Cmd::FilePrint(id, path, options));
        }
    });
    r.on_delete_file(|i| {
        let path = with_state(|s| usize::try_from(i).ok().and_then(|i| s.files.get(i)).map(|f| f.path.clone())).flatten();
        if let (Some(id), Some(path)) = (selected(), path) {
            with_ui(|ui| ui.global::<Remote>().set_files_busy(true));
            send(Cmd::FileDelete(id, path));
        }
    });
    refresh_link(&LinkState::Connecting);
}

/// The app went to the background or came back (Android): the camera
/// streams only while it is seen, and a link the system cut meanwhile is
/// tried again at once.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn set_foreground(front: bool) {
    let Some(live) = with_state(|s| {
        let changed = s.foreground != front;
        s.foreground = front;
        changed.then_some(s.camera_live)
    })
    .flatten() else {
        return;
    };
    if live {
        send(Cmd::Camera(if front { selected() } else { None }));
    }
    if front {
        send(Cmd::Retry);
    }
}

/// A ticket that came from outside (the system camera's `nudl://` link, or
/// "Leer QR", `scan.rs`): pair with it and show the tab.
pub(crate) fn ticket_arrived(text: &str) {
    with_ui(|ui| {
        ui.set_phone_tab(2);
        ui.set_phone_panel_open(true);
    });
    send(Cmd::Pair(text.trim().to_owned()));
}

/// The send switches.
fn options(r: &Remote<'_>) -> PrintOptions {
    PrintOptions {
        bed_leveling: r.get_opt_leveling(),
        flow_calibration: r.get_opt_flow_cali(),
        vibration_calibration: r.get_opt_vibration(),
        timelapse: r.get_opt_timelapse(),
        task_name: None,
        plate: crate::app::send_plate(),
    }
}

/// "Enviar e imprimir" in the send sheet: what the phone sliced, to the
/// printer shown.
/// The machine profile follows the printer shown (an A1 mini picks the A1
/// mini's profile).
fn follow_selected() {
    let printer = with_state(|s| {
        let id = s.selected.as_ref()?;
        s.printers.iter().find(|p| &p.id == id).map(|p| (p.model_name.clone(), p.model.clone(), p.id.clone()))
    })
    .flatten();
    if let Some((name, code, serial)) = printer {
        crate::app::follow_printer(if name.is_empty() { &code } else { &name }, &serial);
    }
}

/// The model of the printer `id` (its name, else from its code or serial).
fn printer_model(id: &str) -> String {
    with_state(|s| {
        let p = s.printers.iter().find(|p| p.id == id)?;
        let named = (!p.model_name.is_empty()).then(|| p.model_name.clone());
        named.or_else(|| nudl_profile::printer_for_device(&p.model, &p.id).map(|q| q.model.to_owned()))
    })
    .flatten()
    .unwrap_or_default()
}

fn send_package() {
    let Some(id) = selected() else { return };
    let Some((bytes, stem)) = crate::app::current_package() else { return };
    if let Some(why) = crate::app::wrong_printer(&printer_model(&id)) {
        with_ui(|ui| ui.global::<Remote>().set_send_status(why.into()));
        return;
    }
    let Some(options) = with_ui(|ui| {
        let r = ui.global::<Remote>();
        r.set_send_busy(true);
        r.set_send_progress(0.0);
        r.set_send_status(SharedString::new());
        options(&r)
    }) else {
        return;
    };
    send(Cmd::Print {
        printer: id,
        file_name: format!("{stem}.gcode.3mf"),
        bytes,
        options,
    });
}

/// Applies what the worker posted.
fn apply(post: Post) {
    match post {
        Post::Paired(name) => {
            with_ui(|ui| {
                let r = ui.global::<Remote>();
                r.set_pairing_busy(false);
                r.set_paired(name.is_some());
                r.set_pc_name(name.unwrap_or_default().into());
                if r.get_paired() {
                    r.set_pair_error(SharedString::new());
                    r.set_pair_text(SharedString::new());
                }
            });
            with_state(|s| {
                s.printers.clear();
                s.files.clear();
            });
            refresh_printers();
            refresh_files();
        }
        Post::PairBusy => {
            with_ui(|ui| {
                let r = ui.global::<Remote>();
                r.set_pairing_busy(true);
                r.set_pair_error(SharedString::new());
            });
        }
        Post::PairFailed(e) => {
            with_ui(|ui| {
                let t = ui.global::<Strings>();
                let text = match e {
                    PairError::NotACode => t.get_pair_not_a_code().to_string(),
                    PairError::OtherVersion => t.get_pair_other_version().to_string(),
                    PairError::Expired => t.get_pair_expired().to_string(),
                    PairError::Used => t.get_pair_used().to_string(),
                    PairError::Wrong => t.get_pair_wrong().to_string(),
                    PairError::Revoked => t.get_pair_revoked().to_string(),
                    PairError::Unreachable(why) => fill(t.get_pair_unreachable(), &[&why]),
                };
                let r = ui.global::<Remote>();
                r.set_pairing_busy(false);
                r.set_pair_error(text.into());
            });
        }
        Post::Link(l) => refresh_link(&l),
        Post::Printers(list) => {
            let newly = with_state(|s| {
                let newly = s.selected.as_ref().is_none_or(|id| !list.iter().any(|p| &p.id == id));
                if newly {
                    s.selected = list.first().map(|p| p.id.clone());
                }
                s.printers = list;
                newly
            });
            refresh_printers();
            if newly == Some(true) {
                follow_selected();
            }
        }
        Post::Printer(p) => {
            with_state(|s| match s.printers.iter_mut().find(|q| q.id == p.id) {
                Some(q) => *q = *p,
                None => s.printers.push(*p),
            });
            refresh_printers();
        }
        Post::Send(state) => with_ui(|ui| {
            let t = ui.global::<Strings>();
            let r = ui.global::<Remote>();
            match state {
                SendState::Stage(stage, share) => {
                    // To the PC is the first half of the bar, to the printer the second.
                    let (text, base) = match stage {
                        PrintStage::Receiving => (t.get_send_to_pc(), 0.0),
                        PrintStage::Checking => (t.get_send_checking(), 0.5),
                        PrintStage::Uploading => (t.get_send_to_printer(), 0.5),
                        PrintStage::Starting | PrintStage::Unknown => (t.get_send_starting(), 0.95),
                    };
                    r.set_send_busy(true);
                    r.set_send_status(text);
                    if let Some(f) = share {
                        let span = if base < 0.9 { 0.5 } else { 0.05 };
                        r.set_send_progress(base + span * f.clamp(0.0, 1.0));
                    } else {
                        r.set_send_progress(base);
                    }
                }
                SendState::Sent(c) => {
                    r.set_send_busy(false);
                    // Flow calibration is for a new filament: once.
                    r.set_opt_flow_cali(false);
                    r.set_send_status(match c {
                        Confirmation::Started { .. } => t.get_send_started(),
                        Confirmation::Accepted => t.get_send_accepted(),
                        Confirmation::Unconfirmed | Confirmation::Unknown => t.get_send_unconfirmed(),
                    });
                }
                SendState::CheckFailed(why) => {
                    r.set_send_busy(false);
                    r.set_send_status(fill(t.get_send_check_failed(), &[&why]).into());
                }
                SendState::Failed(why) => {
                    r.set_send_busy(false);
                    r.set_send_status(fill(t.get_send_failed(), &[&why]).into());
                }
            }
        })
        .unwrap_or(()),
        Post::Frame(buffer) => {
            with_ui(|ui| {
                if with_state(|s| s.camera_live).unwrap_or(false) {
                    let r = ui.global::<Remote>();
                    r.set_frame(Image::from_rgb8(buffer));
                    r.set_has_frame(true);
                }
            });
        }
        Post::CameraStarted(fps) => {
            with_state(|s| s.max_fps = Some(fps));
            refresh_camera_note(None);
        }
        Post::CameraStopped(why) => {
            with_state(|s| s.max_fps = None);
            with_ui(|ui| ui.global::<Remote>().set_has_frame(false));
            refresh_camera_note(Some(why));
        }
        Post::Files(printer, entries) => {
            let mine = with_state(|s| {
                let mine = s.selected.as_deref() == Some(printer.as_str());
                if mine {
                    s.files = entries.into_iter().filter(|e| !e.is_dir).collect();
                }
                mine
            })
            .unwrap_or(false);
            with_ui(|ui| {
                let r = ui.global::<Remote>();
                r.set_files_busy(false);
                r.set_files_listed(mine);
                r.set_files_status(SharedString::new());
            });
            refresh_files();
        }
        Post::FilesFailed(why) => {
            with_ui(|ui| {
                let r = ui.global::<Remote>();
                r.set_files_busy(false);
                r.set_files_status(fill(ui.global::<Strings>().get_files_failed(), &[&why]).into());
            });
        }
        Post::Done(Action::Camera) => {}
        Post::Failed(Action::Camera, why) => refresh_camera_note(Some(why)),
        Post::Done(a) => with_ui(|ui| {
            let t = ui.global::<Strings>();
            let text = match a {
                Action::Pause => t.get_ctl_paused(),
                Action::Resume => t.get_ctl_resumed(),
                Action::Stop => t.get_ctl_stopped(),
                Action::Speed => t.get_ctl_speed_set(),
                Action::Light => t.get_ctl_light_set(),
                Action::FilePrint => t.get_files_printing(),
                Action::FileDelete => t.get_files_deleted(),
                Action::Camera => return,
            };
            ui.global::<Remote>().set_note(text);
        })
        .unwrap_or(()),
        Post::Failed(_, why) => with_ui(|ui| {
            let text = fill(ui.global::<Strings>().get_ctl_failed(), &[&why]);
            let r = ui.global::<Remote>();
            r.set_files_busy(false);
            r.set_note(text.into());
        })
        .unwrap_or(()),
    }
}

fn refresh_link(l: &LinkState) {
    let relayed = matches!(l, LinkState::Up { relayed: true, .. });
    with_state(|s| s.relayed = relayed);
    with_ui(|ui| {
        let t = ui.global::<Strings>();
        let r = ui.global::<Remote>();
        let text = match l {
            LinkState::Connecting => t.get_link_connecting().to_string(),
            LinkState::Up { relayed, rtt_ms } => {
                let base = if *relayed { t.get_link_relay() } else { t.get_link_direct() };
                match rtt_ms {
                    Some(ms) => fill(t.get_link_rtt(), &[&base, ms]),
                    None => base.to_string(),
                }
            }
            LinkState::Down { retry_in } => fill(t.get_link_down(), &[&retry_in.as_secs().max(1)]),
        };
        r.set_connected(matches!(l, LinkState::Up { .. }));
        r.set_relayed(relayed);
        r.set_link_text(text.into());
    });
    refresh_camera_note(None);
}

fn refresh_camera_note(error: Option<String>) {
    let (relayed, fps) = with_state(|s| (s.relayed, s.max_fps)).unwrap_or((false, None));
    with_ui(|ui| {
        let t = ui.global::<Strings>();
        let text = match (error, fps) {
            (Some(why), _) if !why.is_empty() => fill(t.get_camera_stopped(), &[&why]),
            (_, Some(fps)) if relayed => fill(t.get_camera_relay(), &[&format!("{fps:.0}")]),
            _ => String::new(),
        };
        ui.global::<Remote>().set_camera_note(text.into());
    });
}

/// The printer rows and the selected one's index.
fn refresh_printers() {
    let Some((printers, selected)) = with_state(|s| (s.printers.clone(), s.selected.clone())) else {
        return;
    };
    with_ui(|ui| {
        let t = ui.global::<Strings>();
        let rows: Vec<RemotePrinter> = printers.iter().map(|p| row(&t, p)).collect();
        let index = selected
            .and_then(|id| printers.iter().position(|p| p.id == id))
            .and_then(|i| i32::try_from(i).ok())
            .unwrap_or(-1);
        let r = ui.global::<Remote>();
        r.set_printers(ModelRc::new(VecModel::from(rows)));
        r.set_selected(index);
    });
}

fn refresh_files() {
    let Some(files) = with_state(|s| s.files.clone()) else { return };
    with_ui(|ui| {
        let rows: Vec<RemoteFile> = files
            .iter()
            .map(|f| {
                let lower = f.name.to_ascii_lowercase();
                RemoteFile {
                    name: f.name.clone().into(),
                    detail: format!("{} · {}", size_text(f.size), f.modified).trim_end_matches(" · ").to_owned().into(),
                    printable: lower.ends_with(".gcode.3mf"),
                }
            })
            .collect();
        let r = ui.global::<Remote>();
        if files.is_empty() {
            r.set_files_listed(r.get_files_listed() && !r.get_files_busy());
        }
        r.set_files(ModelRc::new(VecModel::from(rows)));
    });
}

fn size_text(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

/// One printer as the tab shows it.
fn row(t: &Strings<'_>, p: &PrinterInfo) -> RemotePrinter {
    let name = if p.name.is_empty() { p.id.clone() } else { p.name.clone() };
    let mut r = RemotePrinter {
        name: name.into(),
        model: p.model_name.clone().into(),
        percent: -1,
        ..RemotePrinter::default()
    };
    match &p.link {
        Link::Online => r.online = true,
        Link::Connecting | Link::Unknown => {
            r.state = t.get_state_connecting();
        }
        Link::Offline { error, .. } => {
            r.state = t.get_state_offline();
            r.offline_why = error.clone().into();
        }
    }
    let Some(s) = &p.state else {
        if r.online {
            r.state = t.get_state_connecting();
        }
        return r;
    };
    if r.online {
        r.state = state_text(t, s);
    }
    r.active = s.is_active();
    r.paused = s.gcode_state.eq_ignore_ascii_case("PAUSE");
    if r.active {
        r.percent = s.percent.and_then(|p| i32::try_from(p).ok()).unwrap_or(-1);
        if let Some(m) = s.remaining_minutes {
            r.remaining = fill(t.get_remaining(), &[&minutes_text(m)]).into();
        }
        let mut detail = Vec::new();
        if let (Some(l), Some(n)) = (s.layer, s.total_layers)
            && n > 0
        {
            detail.push(fill(t.get_layer_of(), &[&l, &n]));
        }
        if let Some(task) = s.task_name.as_ref().filter(|n| !n.is_empty()) {
            detail.push(task.clone());
        }
        r.detail = detail.join(" · ").into();
    }
    r.nozzle = temp_text(t.get_nozzle(), s.nozzle_temp, s.nozzle_target).into();
    r.bed = temp_text(t.get_bed(), s.bed_temp, s.bed_target).into();
    let mut warnings: Vec<String> = Vec::new();
    if let Some(e) = s.print_error.as_ref().filter(|e| !e.is_empty()) {
        warnings.push(fill(t.get_print_error(), &[e]));
    }
    warnings.extend(s.hms.iter().map(|h| fill(t.get_hms_warning(), &[h])));
    r.warnings = warnings.join("\n").into();
    r
}

fn state_text(t: &Strings<'_>, s: &PrinterState) -> SharedString {
    match s.gcode_state.to_ascii_uppercase().as_str() {
        "IDLE" | "INIT" | "" => t.get_state_idle(),
        "FINISH" => t.get_state_finished(),
        "PREPARE" => t.get_state_preparing(),
        "RUNNING" => t.get_state_printing(),
        "PAUSE" => t.get_state_paused(),
        "FAILED" => t.get_state_failed(),
        "SLICING" => t.get_state_slicing(),
        _ => t.get_state_online(),
    }
}

fn minutes_text(m: u32) -> String {
    if m >= 60 { format!("{} h {:02} min", m / 60, m % 60) } else { format!("{m} min") }
}

fn temp_text(label: SharedString, now: Option<f64>, target: Option<f64>) -> String {
    match (now, target) {
        (Some(n), Some(t)) if t > 0.0 => format!("{label} {n:.0} / {t:.0} °C"),
        (Some(n), _) => format!("{label} {n:.0} °C"),
        _ => String::new(),
    }
}

// ---------- The worker ----------

fn spawn_worker(ticket: Option<String>) -> Sender<Cmd> {
    let (tx, rx) = mpsc::channel();
    if let Some(t) = ticket {
        let _ = tx.send(Cmd::Pair(t));
    }
    let spawned = std::thread::Builder::new().name("nudl-remote".into()).spawn(move || {
        let post = |p: Post| {
            let _ = slint::invoke_from_event_loop(move || apply(p));
        };
        Worker::new(rx, &post).run();
    });
    if let Err(e) = spawned {
        eprintln!("[nudl-gui] remote: cannot start its thread: {e}");
    }
    tx
}

/// The key and the PC, as kept on the phone.
#[derive(Debug)]
struct Store {
    key: DeviceKey,
    daemon: Option<PairedDaemon>,
}

impl Store {
    fn path() -> Option<PathBuf> {
        crate::platform::data_dir().map(|d| d.join("remote-phone.json"))
    }

    /// The saved key, or a new one saved now (the phone's identity is made once).
    fn load() -> Self {
        let saved = Self::path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        if let Some(v) = saved
            && let Some(key) = v["key"].as_str().and_then(|k| DeviceKey::from_hex(k).ok())
        {
            let daemon = serde_json::from_value(v["daemon"].clone()).ok();
            return Self { key, daemon };
        }
        let s = Self {
            key: DeviceKey::generate(),
            daemon: None,
        };
        s.save();
        s
    }

    fn save(&self) {
        let Some(path) = Self::path() else { return };
        let json = serde_json::json!({ "key": self.key.to_hex(), "daemon": self.daemon });
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let bytes = json.to_string().into_bytes();
        // The app's storage is private on Android; on the desktop the file
        // is made readable by this user only, as the bridge's own keys.
        #[cfg(not(target_os = "android"))]
        let res = nudl_bridge::secret_file::write_private(&path, &bytes);
        #[cfg(target_os = "android")]
        let res = std::fs::write(&path, &bytes);
        if let Err(e) = res {
            eprintln!("[nudl-gui] remote: cannot save the pairing: {e}");
        }
    }
}

/// How a connection ended.
#[derive(Debug)]
enum End {
    Quit,
    /// Unpaired or paired anew: start over.
    Again,
    Revoked,
    Lost(String),
}

/// What this phone calls itself on the PC (`nudl bridge devices`).
fn device_name() -> String {
    #[cfg(target_os = "android")]
    let model = crate::android::device_model();
    #[cfg(not(target_os = "android"))]
    let model = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into());
    format!("nudl on {model}")
}

/// The daemon no longer knows this phone (revoked, or paired elsewhere).
fn revoked(e: &ClientError) -> bool {
    let text = e.to_string();
    text.contains("removed from the bridge") || text.contains("not paired with the bridge")
}

/// The connection itself failed (not a refusal).
fn broken(e: &ClientError) -> bool {
    matches!(e, ClientError::Io(_) | ClientError::Timeout | ClientError::NotRunning)
}

struct Worker<'a> {
    rx: Receiver<Cmd>,
    post: &'a dyn Fn(Post),
    store: Store,
    /// The camera the UI wants on, kept across reconnections.
    want_camera: Option<String>,
    /// A connection attempt that outlived [`CONNECT_LIMIT`]: the next
    /// attempt waits for it instead of starting another.
    pending: Option<Receiver<Result<RemoteClient, ClientError>>>,
}

impl std::fmt::Debug for Worker<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker").field("store", &self.store).finish_non_exhaustive()
    }
}

impl<'a> Worker<'a> {
    fn new(rx: Receiver<Cmd>, post: &'a dyn Fn(Post)) -> Self {
        Self {
            rx,
            post,
            store: Store::load(),
            want_camera: None,
            pending: None,
        }
    }

    fn post(&self, p: Post) {
        (self.post)(p);
    }

    fn run(&mut self) {
        eprintln!("[nudl-gui] remote: this phone is {}", short(&self.store.key.id()));
        self.post(Post::Paired(self.store.daemon.as_ref().map(|d| d.name.clone())));
        let mut backoff = Duration::from_secs(1);
        loop {
            let Some(daemon) = self.store.daemon.clone() else {
                // Not paired: wait for a ticket.
                match self.rx.recv() {
                    Ok(Cmd::Pair(text)) => {
                        self.pair(&text);
                    }
                    Ok(_) => {}
                    Err(_) => return,
                }
                continue;
            };
            self.post(Post::Link(LinkState::Connecting));
            let t = Instant::now();
            let end = match self.connect(&daemon) {
                Ok(mut c) => {
                    eprintln!(
                        "[nudl-gui] remote: connected to {} in {} ms ({})",
                        daemon.name,
                        t.elapsed().as_millis(),
                        if c.transport().relayed() { "relay" } else { "direct" }
                    );
                    backoff = Duration::from_secs(1);
                    // Keep the relay the daemon reports (it may change).
                    if let Ok(w) = c.hello(CLIENT, None) {
                        let mut d = daemon.clone();
                        d.update_from(&w);
                        if d != daemon {
                            self.store.daemon = Some(d);
                            self.store.save();
                        }
                    }
                    self.session(&mut c)
                }
                Err(e) if revoked(&e) => End::Revoked,
                Err(e) => End::Lost(e.to_string()),
            };
            match end {
                End::Quit => return,
                End::Again => continue,
                End::Revoked => {
                    eprintln!("[nudl-gui] remote: the PC no longer knows this phone");
                    self.store.daemon = None;
                    self.store.save();
                    self.post(Post::Paired(None));
                    self.post(Post::PairFailed(PairError::Revoked));
                    continue;
                }
                End::Lost(why) => {
                    eprintln!("[nudl-gui] remote: no connection ({why}); again in {} s", backoff.as_secs());
                }
            }
            // Wait, still taking commands.
            self.post(Post::Link(LinkState::Down { retry_in: backoff }));
            let until = Instant::now() + backoff;
            backoff = (backoff * 2).min(MAX_BACKOFF);
            loop {
                match self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    Ok(Cmd::Retry) => break,
                    Ok(Cmd::Pair(text)) => {
                        self.pair(&text);
                        break;
                    }
                    Ok(Cmd::Unpair) => {
                        self.unpair();
                        break;
                    }
                    Ok(Cmd::Print { .. }) => self.post(Post::Send(SendState::Failed(no_link().into()))),
                    Ok(Cmd::Camera(want)) => self.want_camera = want,
                    Ok(Cmd::Files(_)) => self.post(Post::FilesFailed(no_link().into())),
                    Ok(cmd) => self.post(Post::Failed(action_of(&cmd), no_link().into())),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    }

    /// Connects on a thread of its own: iroh has timeouts of its own, but a
    /// call can still block in the network stack (a phone dozing), and the
    /// worker must go on.
    fn connect(&mut self, daemon: &PairedDaemon) -> Result<RemoteClient, ClientError> {
        let rx = match self.pending.take() {
            Some(rx) => rx,
            None => {
                let (tx, rx) = mpsc::channel();
                let (key, daemon) = (self.store.key.clone(), daemon.clone());
                std::thread::Builder::new()
                    .name("nudl-remote-connect".into())
                    .spawn(move || {
                        let _ = tx.send(remote::connect(&key, &daemon, CLIENT));
                    })?;
                rx
            }
        };
        match rx.recv_timeout(CONNECT_LIMIT) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => {
                self.pending = Some(rx);
                Err(ClientError::Timeout)
            }
            Err(RecvTimeoutError::Disconnected) => Err(ClientError::Protocol("the connecting thread ended".into())),
        }
    }

    fn pair(&mut self, text: &str) -> bool {
        // An attempt still out was for the PC before.
        self.pending = None;
        self.post(Post::PairBusy);
        let ticket = match Ticket::parse(text) {
            Ok(t) => t,
            Err(e) => {
                let kind = if e.contains("another nudl version") { PairError::OtherVersion } else { PairError::NotACode };
                self.post(Post::PairFailed(kind));
                return false;
            }
        };
        let t = Instant::now();
        match remote::pair(&self.store.key, &ticket, &device_name()) {
            Ok(d) => {
                eprintln!("[nudl-gui] remote: paired with {} in {} ms", d.name, t.elapsed().as_millis());
                let name = d.name.clone();
                self.store.daemon = Some(d);
                self.store.save();
                self.post(Post::Paired(Some(name)));
                true
            }
            Err(e) => {
                eprintln!("[nudl-gui] remote: pairing failed: {e}");
                let text = e.to_string();
                let kind = match &e {
                    ClientError::Refused(_) if text.contains("expired") => PairError::Expired,
                    ClientError::Refused(_) if text.contains("no pairing code is open") => PairError::Used,
                    ClientError::Refused(_) if text.contains("wrong pairing code") => PairError::Wrong,
                    ClientError::Refused(_) if text.contains("another nudl version") => PairError::OtherVersion,
                    _ => PairError::Unreachable(text),
                };
                self.post(Post::PairFailed(kind));
                false
            }
        }
    }

    fn unpair(&mut self) {
        self.pending = None;
        self.store.daemon = None;
        self.store.save();
        self.post(Post::Paired(None));
    }

    /// One connection, until it ends.
    fn session(&mut self, c: &mut RemoteClient) -> End {
        c.timeout = Duration::from_secs(20);
        if let Err(e) = c.subscribe(&[]) {
            return self.lost(&e);
        }
        match c.printers() {
            Ok(list) => self.post(Post::Printers(list)),
            Err(e) => return self.lost(&e),
        }
        self.post_link(c);
        let mut camera: Option<String> = None;
        if let Some(p) = self.want_camera.clone()
            && let Some(end) = self.handle(c, Cmd::Camera(Some(p)), &mut camera)
        {
            return end;
        }
        let mut last_ping = Instant::now();
        loop {
            loop {
                match self.rx.try_recv() {
                    Ok(cmd) => {
                        if let Some(end) = self.handle(c, cmd, &mut camera) {
                            return end;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return End::Quit,
                }
            }
            if camera.is_some() {
                match c.next_frame(Duration::from_millis(150)) {
                    Ok(Some((_, jpeg))) => {
                        if let Some(frame) = decode_jpeg(&jpeg) {
                            self.post(Post::Frame(frame));
                        }
                    }
                    Ok(None) => {}
                    Err(e) => return self.lost(&e),
                }
            } else {
                match c.next_event(Duration::from_millis(200)) {
                    Ok(Some(e)) => self.event(e, &mut camera),
                    Ok(None) => {}
                    Err(e) => return self.lost(&e),
                }
            }
            // Events that came meanwhile.
            loop {
                match c.next_event(Duration::ZERO) {
                    Ok(Some(e)) => self.event(e, &mut camera),
                    Ok(None) => break,
                    Err(e) => return self.lost(&e),
                }
            }
            if last_ping.elapsed() >= PING {
                last_ping = Instant::now();
                match c.printers() {
                    Ok(list) => self.post(Post::Printers(list)),
                    Err(e) => return self.lost(&e),
                }
                self.post_link(c);
            }
        }
    }

    fn lost(&self, e: &ClientError) -> End {
        if revoked(e) { End::Revoked } else { End::Lost(e.to_string()) }
    }

    fn post_link(&self, c: &RemoteClient) {
        let t = c.transport();
        self.post(Post::Link(LinkState::Up {
            relayed: t.relayed(),
            rtt_ms: t.rtt().map(|d| d.as_millis()),
        }));
    }

    fn event(&self, e: Event, camera: &mut Option<String>) {
        match e {
            Event::State { printer } => self.post(Post::Printer(printer)),
            Event::CameraStopped { error, .. } => {
                *camera = None;
                self.post(Post::CameraStopped(error));
            }
            _ => {}
        }
    }

    /// One command; `Some` ends the session.
    fn handle(&mut self, c: &mut RemoteClient, cmd: Cmd, camera: &mut Option<String>) -> Option<End> {
        let action = action_of(&cmd);
        let res = match cmd {
            Cmd::Pair(text) => {
                return self.pair(&text).then_some(End::Again);
            }
            Cmd::Unpair => {
                self.unpair();
                return Some(End::Again);
            }
            Cmd::Retry => return None,
            Cmd::Print {
                printer,
                file_name,
                bytes,
                options,
            } => return self.print(c, &printer, &file_name, &bytes, &options),
            Cmd::Pause(p) => c.pause(&p),
            Cmd::Resume(p) => c.resume(&p),
            Cmd::Stop(p) => c.stop(&p),
            Cmd::Control(p, command) => c.control(&p, command),
            Cmd::Camera(want) => {
                self.want_camera.clone_from(&want);
                if camera.is_some() && camera != &want {
                    let old = camera.take().unwrap_or_default();
                    if let Err(e) = c.camera_stop(&old)
                        && broken(&e)
                    {
                        return Some(self.lost(&e));
                    }
                    self.post(Post::CameraStopped(String::new()));
                }
                match want {
                    Some(p) if camera.is_none() => match c.camera_start(&p, Some(CAMERA_FPS)) {
                        Ok((_, fps)) => {
                            *camera = Some(p);
                            self.post(Post::CameraStarted(fps));
                            Ok(())
                        }
                        Err(e) => Err(e),
                    },
                    _ => Ok(()),
                }
            }
            Cmd::Files(p) => {
                return match c.list_files(&p, "") {
                    Ok(entries) => {
                        self.post(Post::Files(p, entries));
                        None
                    }
                    Err(e) => {
                        self.post(Post::FilesFailed(e.to_string()));
                        broken(&e).then(|| self.lost(&e))
                    }
                };
            }
            Cmd::FilePrint(p, path, options) => c.files(&p, FilesOp::Print { path, options }).map(drop),
            Cmd::FileDelete(p, path) => {
                let res = c.files(&p, FilesOp::Delete { path }).map(drop);
                if res.is_ok() {
                    // The list without it.
                    match c.list_files(&p, "") {
                        Ok(entries) => self.post(Post::Files(p, entries)),
                        Err(e) => self.post(Post::FilesFailed(e.to_string())),
                    }
                }
                res
            }
        };
        match res {
            Ok(()) => {
                self.post(Post::Done(action));
                None
            }
            Err(e) => {
                eprintln!("[nudl-gui] remote: {action:?} failed: {e}");
                self.post(Post::Failed(action, e.to_string()));
                broken(&e).then(|| self.lost(&e))
            }
        }
    }

    fn print(
        &self,
        c: &mut RemoteClient,
        printer: &str,
        file_name: &str,
        bytes: &[u8],
        options: &PrintOptions,
    ) -> Option<End> {
        let t = Instant::now();
        self.post(Post::Send(SendState::Stage(PrintStage::Receiving, None)));
        // A big package over the relay may take a while: the timeout restarts
        // with every progress event.
        c.timeout = Duration::from_secs(60);
        let res = c.print(printer, file_name, bytes, options, false, |stage, done, total| {
            let share = (total > 0).then(|| (done as f64 / total as f64) as f32);
            self.post(Post::Send(SendState::Stage(stage, share)));
        });
        c.timeout = Duration::from_secs(20);
        match res {
            Ok(p) => {
                eprintln!(
                    "[nudl-gui] remote: sent {file_name} ({} KB) in {} ms: {:?}",
                    bytes.len() / 1024,
                    t.elapsed().as_millis(),
                    p.confirmation
                );
                self.post(Post::Send(SendState::Sent(p.confirmation)));
                None
            }
            Err(ClientError::Refused(f)) if f.code == ErrorCode::CheckFailed => {
                // As the desktop: the first error of `nudl check`.
                let first = f.check.as_ref().and_then(|c| c.issues.iter().find(|i| i.severity == "ERROR"));
                let why = match first {
                    Some(i) => format!("{}: {}", i.code, i.message),
                    None => f.message.clone(),
                };
                self.post(Post::Send(SendState::CheckFailed(why)));
                None
            }
            Err(e) => {
                eprintln!("[nudl-gui] remote: send failed: {e}");
                let why = match e.code() {
                    Some(ErrorCode::Busy) => busy().to_owned(),
                    Some(ErrorCode::PrinterOffline) => offline().to_owned(),
                    _ => e.to_string(),
                };
                self.post(Post::Send(SendState::Failed(why)));
                broken(&e).then(|| self.lost(&e))
            }
        }
    }
}

// Details the worker writes (the sentence around them is in `strings.slint`).
fn no_link() -> &'static str {
    crate::i18n::tr("no connection to the PC")
}

fn busy() -> &'static str {
    crate::i18n::tr("the printer is busy (printing, or receiving another file)")
}

fn offline() -> &'static str {
    crate::i18n::tr("the PC has no connection to the printer now")
}

fn action_of(cmd: &Cmd) -> Action {
    match cmd {
        Cmd::Pause(_) => Action::Pause,
        Cmd::Resume(_) => Action::Resume,
        Cmd::Stop(_) => Action::Stop,
        Cmd::Control(_, ControlCommand::Speed { .. }) => Action::Speed,
        Cmd::Control(..) => Action::Light,
        Cmd::FilePrint(..) => Action::FilePrint,
        Cmd::FileDelete(..) => Action::FileDelete,
        _ => Action::Camera,
    }
}

fn short(key: &str) -> &str {
    key.get(..10).unwrap_or(key)
}

/// A camera frame for Slint: the A1's 1536×1080 JPEG at half size (what a
/// phone shows, a quarter of the memory).
fn decode_jpeg(jpeg: &[u8]) -> Option<SharedPixelBuffer<Rgb8Pixel>> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(jpeg), opts);
    let pixels = d.decode().ok()?;
    let (w, h) = d.dimensions()?;
    if pixels.len() < w * h * 3 {
        return None;
    }
    let step = if w > 1000 { 2 } else { 1 };
    let (ow, oh) = (w / step, h / step);
    let mut out = SharedPixelBuffer::<Rgb8Pixel>::new(u32::try_from(ow).ok()?, u32::try_from(oh).ok()?);
    let dst = out.make_mut_slice();
    for y in 0..oh {
        for x in 0..ow {
            // The average of each step×step block.
            let mut sum = [0_u32; 3];
            for dy in 0..step {
                for dx in 0..step {
                    let i = ((y * step + dy) * w + x * step + dx) * 3;
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += u32::from(pixels[i + c]);
                    }
                }
            }
            let n = u32::try_from(step * step).unwrap_or(1);
            let px = &mut dst[y * ow + x];
            px.r = u8::try_from(sum[0] / n).unwrap_or(255);
            px.g = u8::try_from(sum[1] / n).unwrap_or(255);
            px.b = u8::try_from(sum[2] / n).unwrap_or(255);
        }
    }
    Some(out)
}

// ---------- Screenshots ----------

/// The worker runs (the phone layout, or `--phone --pair` with screenshots).
pub(crate) fn running() -> bool {
    with_state(|s| s.tx.is_some()).unwrap_or(false)
}

/// `--phone --pair <ticket> --screenshot <dir>`: shots of a real bridge,
/// driven through the `Remote` global as the buttons would: the printers,
/// the camera, the SD card listed (all read-only); a send, a pause and a
/// stop only when `NUDL_REMOTE_SHOT_SEND` names the printer's serial (the
/// stand-in's: `cargo run -p nudl-bridge --example standin_bridge`). `step`
/// is the phase times 1000 plus the polls in it; returns the next step and
/// when, or none when done.
pub(crate) fn live_shot(step: u32, save: &dyn Fn(&str)) -> Option<(u32, Duration)> {
    use slint::Model as _;
    const POLL: Duration = Duration::from_millis(500);
    let (phase, polls) = (step / 1000, step % 1000);
    let ui = with_state(|s| s.window.clone())?.upgrade()?;
    let r = ui.global::<Remote>();
    let next = |phase: u32| Some((phase * 1000, POLL));
    let again = |limit: u32, name: &str, then: u32| {
        if polls < limit {
            Some((step + 1, POLL))
        } else {
            eprintln!("[nudl-gui] remote shots: gave up waiting for {name}");
            save(&format!("phone-live-{name}-timeout.png"));
            if then == u32::MAX { None } else { next(then) }
        }
    };
    match phase {
        0 => {
            ui.set_phone_tab(2);
            ui.set_phone_page_y(0.0);
            if !(r.get_connected() && r.get_printers().row_count() > 0) {
                return again(120, "printers", u32::MAX);
            }
            save("phone-live-printers.png");
            r.set_camera_on(true);
            next(1)
        }
        1 => {
            if !r.get_has_frame() {
                return again(60, "camera", 2);
            }
            ui.set_phone_page_y(-230.0);
            save("phone-live-camera.png");
            next(2)
        }
        2 => {
            if polls == 0 {
                r.set_camera_on(false);
                ui.set_phone_page_y(0.0);
                r.invoke_refresh_files();
            }
            if !(r.get_files_listed() || r.get_files_status() != "") || r.get_files_busy() {
                return again(60, "files", 3);
            }
            ui.set_phone_page_y(-200.0);
            save("phone-live-files.png");
            ui.set_phone_page_y(0.0);
            next(3)
        }
        3 => {
            let serial = std::env::var("NUDL_REMOTE_SHOT_SEND").unwrap_or_default();
            if serial.is_empty() || selected().as_deref() != Some(serial.as_str()) {
                return None;
            }
            if !ui.get_can_export() {
                return again(120, "slice", u32::MAX);
            }
            r.set_send_sheet(true);
            r.invoke_send();
            next(4)
        }
        4 => {
            if r.get_send_busy() || r.get_send_status() == "" {
                return again(240, "send", u32::MAX);
            }
            save("phone-live-send.png");
            r.set_send_sheet(false);
            r.set_note(SharedString::new());
            r.invoke_pause();
            next(5)
        }
        5 => {
            if r.get_note() == "" {
                return again(40, "pause", u32::MAX);
            }
            save("phone-live-paused.png");
            r.set_note(SharedString::new());
            // As the confirmation's button does.
            r.invoke_stop();
            next(6)
        }
        6 => {
            if r.get_note() == "" {
                return again(40, "stop", u32::MAX);
            }
            save("phone-live-stopped.png");
            None
        }
        _ => None,
    }
}

/// Made-up states for the screenshot run (`--phone --screenshot`), applied
/// as the worker's posts would be: 0 not paired, 1 a printer idle, 2 one
/// printing, 3 its camera, 4 the send sheet, 5 a refused pairing.
pub(crate) fn demo(step: u32) {
    let printer = |state: &str, active: bool| PrinterInfo {
        id: "03919C000000000".into(),
        name: "Workshop A1".into(),
        model: "N2S".into(),
        model_name: "A1".into(),
        link: Link::Online,
        state: Some(PrinterState {
            gcode_state: state.into(),
            percent: active.then_some(42),
            remaining_minutes: active.then_some(83),
            layer: active.then_some(57),
            total_layers: active.then_some(140),
            nozzle_temp: Some(if active { 219.6 } else { 27.0 }),
            nozzle_target: Some(if active { 220.0 } else { 0.0 }),
            bed_temp: Some(if active { 64.8 } else { 25.0 }),
            bed_target: Some(if active { 65.0 } else { 0.0 }),
            task_name: active.then(|| "benchy".into()),
            hms: if active { vec!["0300_0100_0001_0007".into()] } else { Vec::new() },
            ..PrinterState::default()
        }),
    };
    match step {
        0 => apply(Post::Paired(None)),
        1 => {
            apply(Post::Paired(Some("Home PC".into())));
            apply(Post::Link(LinkState::Up {
                relayed: false,
                rtt_ms: Some(38),
            }));
            apply(Post::Printers(vec![printer("IDLE", false)]));
            apply(Post::Files(
                "03919C000000000".into(),
                vec![
                    FileEntry {
                        name: "benchy.gcode.3mf".into(),
                        path: "benchy.gcode.3mf".into(),
                        is_dir: false,
                        size: 3_400_000,
                        modified: "Nov 26 14:03".into(),
                    },
                    FileEntry {
                        name: "phone-stand.gcode.3mf".into(),
                        path: "phone-stand.gcode.3mf".into(),
                        is_dir: false,
                        size: 812_000,
                        modified: "Nov 25 09:41".into(),
                    },
                ],
            ));
        }
        2 => {
            apply(Post::Link(LinkState::Up {
                relayed: true,
                rtt_ms: Some(182),
            }));
            apply(Post::Printers(vec![printer("RUNNING", true)]));
        }
        3 => {
            with_ui(|ui| ui.global::<Remote>().set_camera_on(true));
            with_state(|s| s.camera_live = true);
            apply(Post::CameraStarted(2.0));
            apply(Post::Frame(demo_frame()));
        }
        4 => {
            with_ui(|ui| {
                let r = ui.global::<Remote>();
                r.set_camera_on(false);
                r.set_send_sheet(true);
            });
            apply(Post::Printers(vec![printer("IDLE", false)]));
            apply(Post::Send(SendState::Stage(PrintStage::Uploading, Some(0.6))));
        }
        5 => {
            with_ui(|ui| ui.global::<Remote>().set_send_sheet(false));
            apply(Post::Paired(None));
            apply(Post::PairFailed(PairError::Expired));
        }
        _ => {}
    }
}

/// A stand-in camera frame: a bed and a print, in the A1's proportions.
fn demo_frame() -> SharedPixelBuffer<Rgb8Pixel> {
    let (w, h) = (384_u32, 270_u32);
    let mut out = SharedPixelBuffer::<Rgb8Pixel>::new(w, h);
    let dst = out.make_mut_slice();
    for y in 0..h {
        for x in 0..w {
            let bed = y > h * 3 / 5;
            let part = (150..234).contains(&x) && (100..h * 3 / 5 + 10).contains(&y);
            let v = u8::try_from(30 + y * 60 / h).unwrap_or(90);
            dst[(y * w + x) as usize] = if part {
                Rgb8Pixel { r: 220, g: 150, b: 60 }
            } else if bed {
                Rgb8Pixel { r: 55, g: 58, b: 62 }
            } else {
                Rgb8Pixel { r: v, g: v, b: v + 8 }
            };
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_for_the_tab() {
        assert_eq!(minutes_text(42), "42 min");
        assert_eq!(minutes_text(83), "1 h 23 min");
        assert_eq!(size_text(812_000), "793 KB");
        assert_eq!(size_text(3_400_000), "3.2 MB");
        assert_eq!(temp_text("Bed".into(), Some(64.8), Some(65.0)), "Bed 65 / 65 °C");
        assert_eq!(temp_text("Bed".into(), Some(25.0), Some(0.0)), "Bed 25 °C");
        assert_eq!(temp_text("Bed".into(), None, Some(65.0)), "");
    }

    #[test]
    fn tells_a_revoked_phone_from_a_lost_link() {
        use nudl_bridge::protocol::Failure;
        let refused = |m: &str| ClientError::Refused(Box::new(Failure::new(ErrorCode::Unauthorized, m)));
        // What `remote::connect` says (`refusal` in the bridge's remote module).
        assert!(revoked(&refused(
            "this device was removed from the bridge (pair it again with `nudl bridge pair`)"
        )));
        assert!(revoked(&refused(
            "this device is not paired with the bridge (pair it again with `nudl bridge pair`)"
        )));
        // A session cut by revoking: the stream's error carries the same words.
        let cut = std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "this device was removed from the bridge (pair it again with `nudl bridge pair`)",
        );
        assert!(revoked(&ClientError::Io(cut)));
        assert!(!revoked(&refused("the bridge is stopping")));
        assert!(!revoked(&ClientError::Timeout));
        assert!(broken(&ClientError::Timeout));
    }

    #[test]
    fn decodes_only_jpegs() {
        assert!(decode_jpeg(b"not a jpeg").is_none());
        let fake = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0xFF, 0xD9];
        assert!(decode_jpeg(&fake).is_none());
    }
}
