//! A MakerWorld link given to the app (`nudl-gui "bambustudio://open?file=…"`,
//! what Windows runs once Settings' "Open MakerWorld links in
//! nudl" is on): asked first when the site is not trusted, downloaded off
//! the UI thread with its progress and Cancel over the 3D view, then opened
//! as File > Open does, in place of the plate (as Bambu Studio). The 3MF's
//! printer, filament and process are never loaded (issue #73): opening a
//! file does not change the user's setup.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use slint::ComponentHandle as _;

use super::App;
use crate::i18n::{fill, tr};
use crate::link::fetch::{self, Fail, Progress};
use crate::link::{self, Link, LinkError};
use crate::notices::Level;
use crate::ui::Download;

/// The download running.
struct Running {
    /// Which download: a result from another (one given up on) is dropped.
    id: u64,
    progress: Arc<Progress>,
    name: String,
    host: String,
    /// Shows the progress while it runs (stops when dropped).
    _timer: slint::Timer,
    /// The screenshot run took its `link-progress.png`.
    shot: bool,
}

thread_local! {
    static RUNNING: RefCell<Option<Running>> = const { RefCell::new(None) };
    static NEXT_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

/// Why a download is given up before it ends.
#[derive(Clone, Copy, Debug)]
enum GiveUp {
    Cancelled,
    Stalled,
}

/// Whether a link's model is downloading (the start dialog keeps away
/// meanwhile, `start.rs`).
pub(super) fn downloading() -> bool {
    RUNNING.with(|r| r.borrow().is_some())
}

/// Where downloads go: `%LOCALAPPDATA%\nudl\downloads` (the phone's files).
fn downloads_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    let base = crate::android::files_dir().unwrap_or_else(std::env::temp_dir);
    #[cfg(not(target_os = "android"))]
    let base = std::env::var_os("LOCALAPPDATA").map_or_else(|| std::env::temp_dir().join("nudl"), |d| PathBuf::from(d).join("nudl"));
    base.join("downloads")
}

impl App {
    /// Opens the model `arg` links to. `answer` stands in for the "not
    /// from a trusted site" question (`--link-answer`; a screenshot run
    /// without it answers No).
    pub(crate) fn open_link(self: &Rc<Self>, arg: &str, answer: Option<bool>) {
        let link = match link::parse(arg) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[nudl-gui] link: {e:?}");
                let text = match e {
                    LinkError::NoFile => tr("Could not open the MakerWorld link: it names no file.").to_owned(),
                    LinkError::NotWeb(url) => fill(tr("Could not open the MakerWorld link: {} is not a web address."), &[&url]),
                };
                self.notify(Level::Error, &text);
                self.link_ended();
                return;
            }
        };
        let host = link::host(&link.url).unwrap_or_default();
        eprintln!("[nudl-gui] link: {} ({})", host, if link.trusted { "trusted" } else { "not trusted" });
        if !link.trusted {
            let yes = answer.unwrap_or_else(|| {
                if self.shots.borrow().is_some() {
                    false
                } else {
                    crate::platform::ask_yes_no(&fill(
                        tr("This file is not from a trusted site, do you want to open it anyway?\n\n{}"),
                        &[&link.url],
                    ))
                }
            });
            eprintln!("[nudl-gui] link: not trusted, answered {}", if yes { "yes" } else { "no" });
            if !yes {
                self.notify(Level::Info, &fill(tr("Not opened: {} is not a site nudl trusts."), &[&host]));
                self.link_ended();
                return;
            }
        }
        self.download(link);
    }

    fn download(self: &Rc<Self>, link: Link) {
        if RUNNING.with(|r| r.borrow().is_some()) {
            self.notify(Level::Warning, tr("A model is already downloading: wait for it or cancel it."));
            return;
        }
        let progress = Arc::new(Progress::default());
        let name = link::file_name(&link, None);
        let host = link::host(&link.url).unwrap_or_default();
        let id = NEXT_ID.with(|n| n.replace(n.get() + 1));
        // Cancel lets go at once: a read blocked on a silent server cannot
        // be woken, so its thread's late result is dropped (`downloaded`).
        self.ui.global::<Download>().on_cancel(|| super::with_app(|app| app.give_up(GiveUp::Cancelled)));
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(200), || {
            super::with_app(|app| app.show_download());
        });
        RUNNING.with(|r| *r.borrow_mut() = Some(Running { id, progress: progress.clone(), name, host, _timer: timer, shot: false }));
        self.start_busy_changed();
        self.show_download();
        let dir = downloads_dir();
        let spawned = std::thread::Builder::new().name("link-download".into()).spawn(move || {
            fetch::forget_old(&dir);
            let started = std::time::Instant::now();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fetch::fetch(&link, &dir, &progress)))
                .unwrap_or_else(|_| Err(Fail::Network(String::new(), "the download stopped".into())));
            eprintln!(
                "[nudl-gui] link: download {} in {:.0} ms ({} bytes)",
                match &result {
                    Ok(p) => format!("saved to {}", p.display()),
                    Err(e) => format!("failed: {e:?}"),
                },
                started.elapsed().as_secs_f64() * 1000.0,
                progress.got.load(Ordering::Relaxed)
            );
            let _ = slint::invoke_from_event_loop(move || super::with_app(|app| app.downloaded(id, result)));
        });
        if spawned.is_err() {
            self.downloaded(id, Err(Fail::Network(String::new(), "no thread".into())));
        }
    }

    /// Lets the running download go now (Cancel, or nothing came for a
    /// minute): the bar goes, the user is told, and whatever its thread
    /// brings later is dropped.
    fn give_up(self: &Rc<Self>, why: GiveUp) {
        let Some(run) = RUNNING.with(|r| r.borrow_mut().take()) else { return };
        run.progress.cancel.store(true, Ordering::SeqCst);
        self.start_busy_changed();
        eprintln!("[nudl-gui] link: download {} given up ({why:?})", run.id);
        self.ui.global::<Download>().set_text("".into());
        match why {
            GiveUp::Cancelled => self.notify(Level::Info, &fill(tr("Download of {} cancelled."), &[&run.name])),
            GiveUp::Stalled => self.notify_with(
                Level::Error,
                &fill(tr("Could not download the model: {} stopped sending it."), &[&run.host]),
                vec![tr("Open it again from MakerWorld, or download the 3MF from the page and open it.").to_owned()],
            ),
        }
        self.link_ended();
    }

    /// The progress line over the 3D view.
    fn show_download(self: &Rc<Self>) {
        if RUNNING.with(|r| r.borrow().as_ref().is_some_and(|run| run.progress.stalled())) {
            self.give_up(GiveUp::Stalled);
            return;
        }
        let (text, shoot) = RUNNING.with(|r| {
            let mut r = r.borrow_mut();
            let Some(run) = r.as_mut() else { return (String::new(), false) };
            let got = run.progress.got.load(Ordering::Relaxed);
            let total = run.progress.total.load(Ordering::Relaxed);
            let text = match (got * 100).checked_div(total) {
                Some(percent) => fill(tr("Downloading {}… {}%"), &[&run.name, &percent]),
                None => fill(tr("Downloading {}… {} MB"), &[&run.name, &format!("{:.1}", got as f64 / 1_048_576.0)]),
            };
            let shoot = got > 0 && !run.shot && self.shots.borrow().is_some();
            run.shot |= shoot;
            (text, shoot)
        });
        self.ui.global::<Download>().set_text(text.into());
        if shoot {
            let dir = self.shots.borrow().as_ref().map(|s| s.dir.clone());
            if let Some(dir) = dir {
                self.save_shot(&dir, "link-progress.png");
            }
        }
    }

    fn downloaded(self: &Rc<Self>, id: u64, result: Result<PathBuf, Fail>) {
        let current = RUNNING.with(|r| r.borrow().as_ref().is_some_and(|run| run.id == id));
        if !current {
            // Given up on (Cancel, a stall): what it brought goes.
            eprintln!("[nudl-gui] link: late result of download {id} dropped");
            if let Ok(path) = result {
                fetch::forget_download(&path);
            }
            return;
        }
        let name = RUNNING.with(|r| r.borrow_mut().take()).map(|run| run.name).unwrap_or_default();
        self.ui.global::<Download>().set_text("".into());
        self.start_busy_changed();
        match result {
            Ok(path) => {
                // File > Open: one batch, in place of the plate.
                self.open_many(vec![path], true);
            }
            Err(Fail::Cancelled) => {
                self.notify(Level::Info, &fill(tr("Download of {} cancelled."), &[&name]));
                self.link_ended();
            }
            Err(fail) => {
                let (title, details) = failure(&fail);
                self.notify_with(Level::Error, &title, details);
                self.link_ended();
            }
        }
    }

    /// The link led to nothing to slice: a `--only link` screenshot run
    /// starts now (else the first slice starts it).
    fn link_ended(self: &Rc<Self>) {
        if self.shots.borrow().as_ref().is_some_and(|s| s.only_link) {
            self.maybe_start_screenshots();
        }
    }
}

/// What a failed download tells: a title, and what to do in the details.
fn failure(fail: &Fail) -> (String, Vec<String>) {
    let again = || vec![tr("Open it again from MakerWorld, or download the 3MF from the page and open it.").to_owned()];
    match fail {
        Fail::Network(host, why) => (fill(tr("Could not download the model: no connection to {} ({})."), &[host, why]), Vec::new()),
        // MakerWorld's download links are signed for 5 minutes (exp = at +
        // 300): a 403 is almost always one that expired.
        Fail::Status(403) => (
            tr("Could not download the model: the link has expired (403).").to_owned(),
            vec![tr("MakerWorld's links last 5 minutes: click \"Open in Bambu Studio\" on the model's page again.").to_owned()],
        ),
        Fail::Status(404) => (tr("Could not download the model: it is not there any more (404).").to_owned(), again()),
        Fail::Status(code) => (fill(tr("Could not download the model: the site answered {}."), &[code]), again()),
        Fail::TooBig => (fill(tr("Could not download the model: it is bigger than {} MB."), &[&(link::MAX_BYTES / 1_048_576)]), Vec::new()),
        Fail::NotModel => (tr("Could not download the model: what came is not a model.").to_owned(), again()),
        Fail::TooBigUnpacked(bytes) => (
            fill(tr("Not opened: the file unpacks to {} GB, more than nudl opens ({} GB)."), &[&(bytes >> 30), &(link::MAX_UNPACKED >> 30)]),
            Vec::new(),
        ),
        Fail::Disk(why) => (fill(tr("Could not save the downloaded model: {}"), &[why]), Vec::new()),
        Fail::Cancelled => (String::new(), Vec::new()),
        Fail::Redirected(to) => (fill(tr("Not downloaded: the site sent it on to {}, a site nudl does not trust."), &[to]), again()),
        Fail::Downgraded => (tr("Not downloaded: the site sent it on to an unencrypted (http) address.").to_owned(), again()),
        Fail::TooManyRedirects => (tr("Could not download the model: the site sent it on too many times.").to_owned(), again()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A download running is what the start dialog keeps away from
    /// (`start::opened_at_launch`, `start::Jobs`): it counts from the start
    /// of the download to its end.
    #[test]
    fn a_running_download_is_seen() {
        assert!(!downloading());
        let run = Running {
            id: 1,
            progress: Arc::new(Progress::default()),
            name: "a.3mf".into(),
            host: "makerworld.com".into(),
            _timer: slint::Timer::default(),
            shot: false,
        };
        RUNNING.with(|r| *r.borrow_mut() = Some(run));
        assert!(downloading());
        RUNNING.with(|r| r.borrow_mut().take());
        assert!(!downloading());
    }

    #[test]
    fn an_expired_link_says_to_click_again() {
        let (title, details) = failure(&Fail::Status(403));
        assert!(title.contains("expired"), "{title}");
        assert!(details.iter().any(|d| d.contains("5 minutes") && d.contains("Open in Bambu Studio")), "{details:?}");
        // Other statuses keep their plain reason.
        assert!(failure(&Fail::Status(404)).0.contains("404"));
    }
}
