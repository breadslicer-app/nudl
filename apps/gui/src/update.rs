//! A new version of nudl, from the app itself (Breadslicer's updater,
//! `apps/slicer-gui/src/update_check.rs`, adapted): one request to GitHub's
//! list of releases a few seconds after the window opens, or when the
//! person presses "Buscar actualizaciones", and nothing else unless they ask.
//!
//! A newer release shows a small button in the desktop's top bar (a banner
//! on the phone). A click downloads its installer in a thread (the
//! `*-windows-x64-setup.exe` on the desktop, the `*-android-arm64.apk` on the
//! phone) and checks its size and SHA-256 against the asset's `digest` from
//! GitHub; a second click, once nothing is slicing or sending, asks ("se va a
//! cerrar · Instalar ahora"); a third runs the installer and closes nudl (on
//! Android it opens the system installer, which replaces the app). A
//! portable copy (no `unins000.exe` beside the exe) opens the release page.
//!
//! Channels: a dev build (`X.Y.Z-dev.N`) hears only of dev builds, a release
//! only of releases; drafts never, GitHub's pre-releases only while running
//! one. The check is turned off with the switch, kept in `update.json` of
//! the app's folder (`%APPDATA%\nudl`).
//!
//! The releases are `breadslicer-app/nudl`'s; `NUDL_RELEASES_REPO=owner/repo`
//! at build time points elsewhere, and empty builds an app that never asks.
//! A debug build takes `NUDL_UPDATE_TEST_ENDPOINT=http://127.0.0.1:<port>`
//! (a local server with `/releases` and `/download/...`), and
//! `NUDL_UPDATE_DEMO=<version>` shows the button as if that version were out
//! (for screenshots; a click opens the release page).

use std::cell::RefCell;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest as _, Sha256};
use slint::ComponentHandle as _;

use crate::ui::Updater;
use crate::{MainWindow, Strings};

/// The version running (the workspace's, `X.Y.Z` or `X.Y.Z-dev.N`).
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where nudl's releases are published (`owner/repo`); empty: nowhere.
const REPO: &str = match option_env!("NUDL_RELEASES_REPO") {
    Some(repo) => repo,
    None => "breadslicer-app/nudl",
};

/// The largest installer taken.
const MAX_SETUP_BYTES: u64 = 512 << 20;

/// How a release names the installer for this platform.
#[cfg(not(target_os = "android"))]
const ASSET_SUFFIX: &str = "-windows-x64-setup.exe";
#[cfg(all(target_os = "android", target_arch = "aarch64"))]
const ASSET_SUFFIX: &str = "-android-arm64.apk";
#[cfg(all(target_os = "android", not(target_arch = "aarch64")))]
const ASSET_SUFFIX: &str = "-android-x86_64.apk";

/// Where releases are listed and where their files may come from.
#[derive(Clone, Debug)]
struct Endpoint {
    /// The list of releases, newest first.
    releases: String,
    /// What every installer's URL starts with.
    downloads: String,
    /// The releases page, and what a release's page starts with.
    page: String,
}

impl Endpoint {
    fn github(repo: &str) -> Self {
        Self {
            releases: format!("https://api.github.com/repos/{repo}/releases?per_page=20"),
            downloads: format!("https://github.com/{repo}/releases/download/"),
            page: format!("https://github.com/{repo}/releases"),
        }
    }

    /// A local server standing in for GitHub (tests, debug builds).
    #[cfg(any(test, debug_assertions))]
    fn local(base: &str) -> Self {
        let base = base.trim_end_matches('/');
        Self {
            releases: format!("{base}/releases"),
            downloads: format!("{base}/download/"),
            page: format!("{base}/releases"),
        }
    }

    /// The one in force; `None` when this build never asks.
    fn current() -> Option<Self> {
        #[cfg(debug_assertions)]
        if let Some(base) = std::env::var("NUDL_UPDATE_TEST_ENDPOINT").ok().filter(|b| !b.is_empty()) {
            return Some(Self::local(&base));
        }
        let repo = REPO.trim();
        (!repo.is_empty()).then(|| Self::github(repo))
    }
}

/// A release newer than the one running.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Newer {
    /// As the tag names it, `v` taken off.
    version: String,
    /// Its page.
    url: String,
    /// Its installer for this platform, when the release has one with its
    /// size and SHA-256.
    setup: Option<Setup>,
}

/// A release's installer as GitHub lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Setup {
    name: String,
    url: String,
    size: u64,
    /// Lowercase hex.
    sha256: String,
}

/// Where the update stands.
enum Stage {
    /// Nothing to show.
    Idle,
    /// A newer release is out.
    Offered(Newer),
    /// Its installer coming down: the percent, and a flag that stops it.
    Downloading(Newer, Arc<AtomicU32>, Arc<AtomicBool>),
    /// Its installer down and checked.
    Ready(Newer, PathBuf),
    /// Asked once to install: the next click installs.
    Confirm(Newer, PathBuf),
    /// Android: nudl may not install apps yet; a click opens the setting.
    #[cfg(target_os = "android")]
    Permission(Newer, PathBuf),
    /// A line said for a moment (up to date, no answer, wait), then the
    /// stage before it.
    Saying(String, Box<Stage>),
}

struct State {
    window: Option<slint::Weak<MainWindow>>,
    stage: Stage,
    /// Shows the download's progress, or ends a line said for a moment.
    timer: Option<slint::Timer>,
    /// Starts the check a few seconds after the window opens.
    delay: Option<slint::Timer>,
    /// Android: watches for the install permission while it is asked.
    #[cfg(target_os = "android")]
    permission: Option<slint::Timer>,
}

thread_local! {
    static STATE: RefCell<State> = const {
        RefCell::new(State {
            window: None,
            stage: Stage::Idle,
            timer: None,
            delay: None,
            #[cfg(target_os = "android")]
            permission: None,
        })
    };
}

/// Whether a check is running.
static CHECKING: AtomicBool = AtomicBool::new(false);

/// Wires the updater into `ui`; with `auto` (not a screenshot run) and the
/// switch on, checks once a few seconds later.
pub(crate) fn install(ui: &MainWindow, auto: bool) {
    let updater = ui.global::<Updater>();
    updater.set_version(VERSION.into());
    let on = Prefs::load().auto;
    updater.set_auto(on);
    updater.on_clicked(clicked);
    updater.on_check(|| check(true));
    updater.on_auto_toggled(|on| {
        Prefs { auto: on }.save();
        eprintln!("[nudl-gui] update: automatic check {}", if on { "on" } else { "off" });
    });
    STATE.with(|s| s.borrow_mut().window = Some(ui.as_weak()));
    // The installer that installed this version is done with (still open
    // right after an update: then the next start takes it).
    if auto {
        let _ = std::fs::remove_dir_all(version_dir(VERSION));
    }
    if let Some(version) = std::env::var("NUDL_UPDATE_DEMO").ok().filter(|v| !v.is_empty()) {
        let page = Endpoint::current().map(|e| e.page).unwrap_or_default();
        set_stage(Stage::Offered(Newer { version, url: page, setup: None }));
        return;
    }
    if auto && on {
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::SingleShot, Duration::from_secs(4), || check(false));
        STATE.with(|s| s.borrow_mut().delay = Some(timer));
    }
}

/// The switch, in `update.json` of the app's folder.
#[derive(Debug)]
struct Prefs {
    auto: bool,
}

impl Prefs {
    fn file() -> Option<PathBuf> {
        crate::platform::data_dir().map(|d| d.join("update.json"))
    }

    fn load() -> Self {
        let auto = Self::file()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["auto"].as_bool())
            .unwrap_or(true);
        Self { auto }
    }

    fn save(&self) {
        let Some(path) = Self::file() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, serde_json::json!({ "auto": self.auto }).to_string());
    }
}

fn with_ui<R>(f: impl FnOnce(&MainWindow) -> R) -> Option<R> {
    let weak = STATE.with(|s| s.borrow().window.clone())?;
    weak.upgrade().map(|ui| f(&ui))
}

/// A text of `strings.slint` with its `{}` filled.
fn fill(text: slint::SharedString, value: impl std::fmt::Display) -> String {
    text.replacen("{}", &value.to_string(), 1)
}

/// The button's text for `stage`; empty hides it.
fn label(ui: &MainWindow, stage: &Stage) -> String {
    let t = ui.global::<Strings>();
    match stage {
        Stage::Idle => String::new(),
        Stage::Offered(n) => fill(t.get_update_available(), &n.version),
        Stage::Downloading(_, percent, _) => fill(t.get_update_downloading(), percent.load(Ordering::Relaxed)),
        Stage::Ready(n, _) => fill(t.get_update_ready(), &n.version),
        Stage::Confirm(..) => {
            if ui.get_has_model() {
                t.get_update_confirm_plate().into()
            } else {
                t.get_update_confirm().into()
            }
        }
        #[cfg(target_os = "android")]
        Stage::Permission(..) => t.get_update_permission().into(),
        Stage::Saying(line, _) => line.clone(),
    }
}

/// Puts the stage's text on the window.
fn refresh() {
    let Some(weak) = STATE.with(|s| s.borrow().window.clone()) else { return };
    let Some(ui) = weak.upgrade() else { return };
    let text = STATE.with(|s| label(&ui, &s.borrow().stage));
    ui.global::<Updater>().set_label(text.into());
}

fn set_stage(stage: Stage) {
    STATE.with(|s| s.borrow_mut().stage = stage);
    refresh();
}

/// Says `line` on the button for a few seconds, then goes back.
fn say(line: String) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let before = match std::mem::replace(&mut s.stage, Stage::Idle) {
            Stage::Saying(_, before) => *before,
            other => other,
        };
        s.stage = Stage::Saying(line, Box::new(before));
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::SingleShot, Duration::from_secs(5), || {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                if let Stage::Saying(_, before) = std::mem::replace(&mut s.stage, Stage::Idle) {
                    s.stage = *before;
                }
            });
            refresh();
        });
        s.timer = Some(timer);
    });
    refresh();
}

/// A text of `strings.slint`, said on the button.
/// [`say_string`], and a notice at `level` (it stays in the history).
fn say_notice(level: crate::notices::Level, pick: impl FnOnce(&Strings<'_>) -> slint::SharedString) {
    if let Some(line) = with_ui(|ui| pick(&ui.global::<Strings>()).to_string()) {
        crate::app::notify_global(level, &line);
        say(line);
    }
}

fn say_string(pick: impl FnOnce(&Strings<'_>) -> slint::SharedString) {
    if let Some(line) = with_ui(|ui| pick(&ui.global::<Strings>()).to_string()) {
        say(line);
    }
}

/// Asks GitHub in a thread of its own. An automatic check says nothing when
/// there is nothing new or GitHub cannot be reached; one asked for says so.
fn check(asked: bool) {
    let Some(endpoint) = Endpoint::current() else {
        if asked {
            say_string(|t| t.get_update_off());
        }
        return;
    };
    if CHECKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new().name("update-check".into()).spawn(move || {
        let found = find(&endpoint, VERSION);
        CHECKING.store(false, Ordering::SeqCst);
        match &found {
            Ok(Some(n)) => eprintln!("[nudl-gui] update: {} is out", n.version),
            Ok(None) => eprintln!("[nudl-gui] update: up to date ({VERSION})"),
            Err(e) => eprintln!("[nudl-gui] update: no answer ({e})"),
        }
        let _ = slint::invoke_from_event_loop(move || match found {
            Ok(Some(newer)) => {
                // A download under way or done stays as it is.
                let busy = STATE.with(|s| match &s.borrow().stage {
                    Stage::Saying(_, before) => !matches!(**before, Stage::Idle | Stage::Offered(_)),
                    stage => !matches!(stage, Stage::Idle | Stage::Offered(_)),
                });
                if !busy {
                    set_stage(Stage::Offered(newer));
                }
            }
            Ok(None) if asked => say_string(|t| t.get_update_latest()),
            Err(_) if asked => say_notice(crate::notices::Level::Warning, |t| t.get_update_unreachable()),
            _ => {}
        });
    });
    if spawned.is_err() {
        CHECKING.store(false, Ordering::SeqCst);
    }
}

/// The button: download, cancel, ask, install.
fn clicked() {
    let stage = STATE.with(|s| std::mem::replace(&mut s.borrow_mut().stage, Stage::Idle));
    match stage {
        Stage::Idle => {}
        Stage::Saying(line, before) => set_stage(Stage::Saying(line, before)),
        Stage::Offered(newer) => match (&newer.setup, installed_here()) {
            (Some(setup), true) => {
                let setup = setup.clone();
                download(newer, setup);
            }
            _ => {
                // A portable copy, or a release with no installer: its page.
                open_page(&newer.url);
                set_stage(Stage::Offered(newer));
            }
        },
        Stage::Downloading(newer, _, cancel) => {
            cancel.store(true, Ordering::SeqCst);
            set_stage(Stage::Offered(newer));
        }
        Stage::Ready(newer, path) => {
            if safe() {
                set_stage(Stage::Confirm(newer, path));
            } else {
                set_stage(Stage::Ready(newer, path));
                say_string(|t| t.get_update_wait());
            }
        }
        #[cfg(target_os = "android")]
        Stage::Permission(newer, path) => {
            if phone::can_install_packages() {
                set_stage(Stage::Confirm(newer, path));
            } else {
                phone::open_install_settings();
                set_stage(Stage::Permission(newer, path));
            }
        }
        Stage::Confirm(newer, path) => {
            if !safe() {
                set_stage(Stage::Ready(newer, path));
                say_string(|t| t.get_update_wait());
                return;
            }
            run_installer(newer, path);
        }
    }
}

/// Desktop: the installer starts and nudl closes (the installer closes what
/// is still running and stops the bridge itself). Closing asks first when
/// the project has changes not saved, as the window's close does
/// (`app/backup.rs`); Cancel keeps nudl and the button.
#[cfg(not(target_os = "android"))]
fn run_installer(newer: Newer, path: PathBuf) {
    let back = (newer.clone(), path.clone());
    crate::app::confirm_close(
        Box::new(move || start_installer(newer, path)),
        Box::new(move || set_stage(Stage::Ready(back.0, back.1))),
    );
}

#[cfg(not(target_os = "android"))]
fn start_installer(newer: Newer, path: PathBuf) {
    eprintln!("[nudl-gui] update: installing {} ({})", newer.version, path.display());
    match std::process::Command::new(&path).spawn() {
        Ok(_) => {
            let _ = slint::quit_event_loop();
        }
        Err(e) => {
            eprintln!("[nudl-gui] update: the installer did not start ({e})");
            // nudl stays: its backups go on.
            crate::app::backup_resume();
            set_stage(Stage::Ready(newer, path));
            say_notice(crate::notices::Level::Error, |t| t.get_update_no_start());
        }
    }
}

/// Android: the system installer opens over nudl and replaces it; until the
/// person installs, the button stays (they may cancel). Without the "install
/// unknown apps" permission the button says why and opens the setting.
#[cfg(target_os = "android")]
fn run_installer(newer: Newer, path: PathBuf) {
    if !phone::can_install_packages() {
        eprintln!("[nudl-gui] update: nudl may not install apps yet");
        phone::open_install_settings();
        set_stage(Stage::Permission(newer, path));
        watch_permission();
        return;
    }
    eprintln!("[nudl-gui] update: installing {} ({})", newer.version, path.display());
    // The new version replaces this process without a close: the project's
    // backup first, offered back at the next start (`app/backup.rs`).
    crate::app::backup_now();
    match phone::install_apk(&path) {
        Ok(()) => set_stage(Stage::Ready(newer, path)),
        Err(e) => {
            eprintln!("[nudl-gui] update: the installer did not open ({e})");
            set_stage(Stage::Ready(newer, path));
            say_notice(crate::notices::Level::Error, |t| t.get_update_no_start());
        }
    }
}

/// Android: once the permission is given (the person comes back from the
/// settings), the button offers to install again.
#[cfg(target_os = "android")]
fn watch_permission() {
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), || {
        if !phone::can_install_packages() {
            return;
        }
        let stage = STATE.with(|s| std::mem::replace(&mut s.borrow_mut().stage, Stage::Idle));
        match stage {
            Stage::Permission(newer, path) => set_stage(Stage::Ready(newer, path)),
            other => STATE.with(|s| s.borrow_mut().stage = other),
        }
        STATE.with(|s| s.borrow_mut().permission = None);
    });
    STATE.with(|s| s.borrow_mut().permission = Some(timer));
}

/// Whether closing now loses no work in progress: nothing slicing, nothing
/// being sent to the printer.
fn safe() -> bool {
    with_ui(|ui| !ui.get_busy() && !ui.get_send_busy()).unwrap_or(true)
}

/// Whether this copy came from the installer: its uninstaller is beside it.
/// On Android the app is always installed.
fn installed_here() -> bool {
    if cfg!(target_os = "android") {
        return true;
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("unins000.exe")))
        .is_some_and(|u| u.is_file())
}

#[cfg(not(target_os = "android"))]
fn open_page(url: &str) {
    if !url.starts_with("https://") && !url.starts_with("http://127.0.0.1") {
        return;
    }
    if let Err(e) = std::process::Command::new("explorer").arg(url).spawn() {
        eprintln!("[nudl-gui] update: cannot open {url} ({e})");
    }
}

#[cfg(target_os = "android")]
fn open_page(url: &str) {
    eprintln!("[nudl-gui] update: no installer for this phone in the release ({url})");
}

/// Where downloaded installers go, one folder per version.
fn updates_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    let base = crate::android::files_dir().unwrap_or_else(std::env::temp_dir);
    #[cfg(not(target_os = "android"))]
    let base = std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("nudl"))
        .unwrap_or_else(|| std::env::temp_dir().join("nudl"));
    base.join("updates")
}

fn version_dir(version: &str) -> PathBuf {
    updates_dir().join(version.replace(['/', '\\', ':', '.'], "_"))
}

/// Brings `setup` down in a thread, showing the progress, and checks it.
fn download(newer: Newer, setup: Setup) {
    let percent = Arc::new(AtomicU32::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    set_stage(Stage::Downloading(newer.clone(), percent.clone(), cancel.clone()));
    // The button's percent, a few times a second.
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), refresh);
    STATE.with(|s| s.borrow_mut().timer = Some(timer));
    let dir = version_dir(&newer.version);
    let spawned = std::thread::Builder::new().name("update-download".into()).spawn({
        let cancel = cancel.clone();
        let newer = newer.clone();
        move || {
            forget_others(&dir);
            let result = fetch_setup(&setup, &dir, &percent, &cancel);
            match &result {
                Ok(path) => eprintln!("[nudl-gui] update: {} downloaded and checked ({})", newer.version, path.display()),
                Err(e) => eprintln!("[nudl-gui] update: download failed ({e})"),
            }
            let _ = slint::invoke_from_event_loop(move || {
                STATE.with(|s| s.borrow_mut().timer = None);
                // Cancelled: the button already went back.
                if cancel.load(Ordering::SeqCst) {
                    refresh();
                    return;
                }
                match result {
                    Ok(path) => set_stage(Stage::Ready(newer, path)),
                    Err(_) => {
                        set_stage(Stage::Offered(newer));
                        say_notice(crate::notices::Level::Error, |t| t.get_update_failed());
                    }
                }
            });
        }
    });
    if spawned.is_err() {
        STATE.with(|s| s.borrow_mut().timer = None);
        set_stage(Stage::Offered(newer));
        say_notice(crate::notices::Level::Error, |t| t.get_update_failed());
    }
}

/// Deletes the installers of other versions (a phone's storage counts).
fn forget_others(keep: &Path) {
    let Some(parent) = keep.parent() else { return };
    let Ok(entries) = std::fs::read_dir(parent) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path != keep && path.is_dir() {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

fn agent(timeout: Duration, whole: bool) -> ureq::Agent {
    let config = ureq::Agent::config_builder();
    let config = if whole {
        config.timeout_global(Some(timeout))
    } else {
        config.timeout_connect(Some(timeout))
    };
    config.build().new_agent()
}

/// Downloads `setup` into `dir` and checks its size and SHA-256 against
/// GitHub's; a file that does not match is deleted. A file already there
/// and whole is taken as it is.
fn fetch_setup(setup: &Setup, dir: &Path, percent: &AtomicU32, cancel: &AtomicBool) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let target = dir.join(&setup.name);
    if let Ok(bytes) = std::fs::read(&target) {
        if bytes.len() as u64 == setup.size && hex(&Sha256::digest(&bytes)) == setup.sha256 {
            percent.store(100, Ordering::Relaxed);
            return Ok(target);
        }
        let _ = std::fs::remove_file(&target);
    }
    let part = dir.join(format!("{}.part", setup.name));
    let mut answer = agent(Duration::from_secs(20), false)
        .get(&setup.url)
        .header("User-Agent", format!("nudl/{VERSION}"))
        .call()
        .map_err(|e| e.to_string())?;
    let mut reader = answer.body_mut().with_config().limit(MAX_SETUP_BYTES).reader();
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut got: u64 = 0;
    let mut buffer = vec![0u8; 1 << 16];
    let outcome = loop {
        if cancel.load(Ordering::SeqCst) {
            break Err("cancelled".to_owned());
        }
        let n = match reader.read(&mut buffer) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(e) => break Err(e.to_string()),
        };
        got += n as u64;
        if got > setup.size {
            break Err("larger than GitHub says".to_owned());
        }
        hasher.update(&buffer[..n]);
        if let Err(e) = file.write_all(&buffer[..n]) {
            break Err(e.to_string());
        }
        percent.store(u32::try_from(got * 100 / setup.size.max(1)).unwrap_or(100), Ordering::Relaxed);
    };
    drop(file);
    let checked = outcome.and_then(|()| {
        if got != setup.size {
            return Err(format!("{got} bytes, GitHub says {}", setup.size));
        }
        if hex(&hasher.finalize()) != setup.sha256 {
            return Err("its SHA-256 is not GitHub's".to_owned());
        }
        Ok(())
    });
    match checked {
        Ok(()) => {
            std::fs::rename(&part, &target).map_err(|e| e.to_string())?;
            Ok(target)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The newest release at `endpoint` after `current`, of its channel.
fn find(endpoint: &Endpoint, current: &str) -> Result<Option<Newer>, String> {
    fetch(endpoint).map(|releases| newest(current, &releases, endpoint))
}

fn fetch(endpoint: &Endpoint) -> Result<Value, String> {
    let mut answer = agent(Duration::from_secs(15), true)
        .get(&endpoint.releases)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", format!("nudl/{VERSION}"))
        .call()
        .map_err(|e| e.to_string())?;
    answer.body_mut().read_json::<Value>().map_err(|e| e.to_string())
}

/// This platform's installer among a release's assets: from the endpoint's
/// downloads, with the size and SHA-256 GitHub gives.
fn setup_of(release: &Value, endpoint: &Endpoint) -> Option<Setup> {
    release["assets"].as_array()?.iter().find_map(|asset| {
        let name = asset["name"].as_str()?;
        if !name.ends_with(ASSET_SUFFIX) || name.contains(['/', '\\']) || name.starts_with('.') {
            return None;
        }
        let url = asset["browser_download_url"].as_str()?;
        if !url.starts_with(&endpoint.downloads) {
            return None;
        }
        let size = asset["size"].as_u64().filter(|s| *s > 0 && *s <= MAX_SETUP_BYTES)?;
        let sha256 = asset["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
        (sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit())).then(|| Setup {
            name: name.to_owned(),
            url: url.to_owned(),
            size,
            sha256,
        })
    })
}

/// The newest release in `releases` (GitHub's list) newer than `current`,
/// of its channel: a dev build (`X.Y.Z-dev.N`) hears only of dev builds, a
/// release only of releases. Drafts never; GitHub's pre-releases only while
/// `current` is one. A release without this platform's installer (a
/// Windows-only release, for the phone) is no update here: the button would
/// have nothing to download.
fn newest(current: &str, releases: &Value, endpoint: &Endpoint) -> Option<Newer> {
    let running = Version::parse(current)?;
    let mut best: Option<(Version, Newer)> = None;
    for release in releases.as_array()? {
        if release["draft"].as_bool().unwrap_or(false) {
            continue;
        }
        if release["prerelease"].as_bool().unwrap_or(false) && running.pre.is_empty() {
            continue;
        }
        let Some(tag) = release["tag_name"].as_str() else {
            continue;
        };
        let name = tag.trim_start_matches('v');
        let Some(version) = Version::parse(name) else {
            continue;
        };
        if version.is_dev() != running.is_dev() {
            continue;
        }
        if version <= running || best.as_ref().is_some_and(|(b, _)| version <= *b) {
            continue;
        }
        let Some(setup) = setup_of(release, endpoint) else {
            continue;
        };
        let url = release["html_url"]
            .as_str()
            .filter(|u| u.starts_with(&endpoint.page))
            .unwrap_or(&endpoint.page)
            .to_owned();
        best = Some((
            version,
            Newer {
                version: name.to_owned(),
                url,
                setup: Some(setup),
            },
        ));
    }
    best.map(|(_, n)| n)
}

/// A version as semver orders it: numbers, then a release before which
/// every pre-release of it comes.
#[derive(Debug, PartialEq, Eq)]
struct Version {
    core: [u64; 3],
    pre: Vec<Part>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    // Numbers before words, as semver has it.
    Number(u64),
    Word(String),
}

impl Version {
    fn parse(text: &str) -> Option<Self> {
        let text = text.split('+').next()?;
        let (core, pre) = match text.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (text, None),
        };
        let mut numbers = core.split('.').map(|n| n.parse::<u64>().ok());
        let core = [numbers.next()??, numbers.next()??, numbers.next()??];
        if numbers.next().is_some() {
            return None;
        }
        let pre = pre
            .map(|p| {
                p.split('.')
                    .map(|part| match part.parse::<u64>() {
                        Ok(n) => Part::Number(n),
                        Err(_) => Part::Word(part.to_owned()),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self { core, pre })
    }

    /// Whether it is a build of `dev`, not a release.
    fn is_dev(&self) -> bool {
        matches!(self.pre.first(), Some(Part::Word(w)) if w == "dev")
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.core.cmp(&other.core).then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => self.pre.cmp(&other.pre),
        })
    }
}

#[cfg(target_os = "android")]
mod phone;
#[cfg(test)]
mod tests;
