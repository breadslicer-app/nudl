//! The app's side of its notices ([`crate::notices`]): what tells the user
//! something goes through here, at its level, and the UI follows.

use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{Model as _, ModelRc, SharedString, VecModel};

use super::App;
use crate::ui::NoticeRow;
use crate::i18n::{fill, tr};
use crate::notices::{Level, Notice};

impl App {
    /// Tells `title` at `level`.
    pub(crate) fn notify(&self, level: Level, title: &str) {
        self.notify_with(level, title, Vec::new());
    }

    /// Tells `title` at `level`, with detail lines shown on demand.
    pub(crate) fn notify_with(&self, level: Level, title: &str, details: Vec<String>) {
        eprintln!("[nudl-gui] notice ({level:?}): {title}{}", if details.is_empty() { String::new() } else { format!(" [{}]", details.join("; ")) });
        self.notices.borrow_mut().push(level, title, details, Instant::now());
        self.refresh_notices();
    }

    /// Tells what `key` holds now, in place of what it told before (the
    /// same again changes nothing).
    pub(crate) fn notify_keyed(&self, key: &str, level: Level, title: &str, details: Vec<String>) {
        self.notices.borrow_mut().replace(key, level, title, details, false, Instant::now());
        self.refresh_notices();
    }

    /// [`App::notify_keyed`] for what holds until it changes: it stays until
    /// closed or forgotten.
    pub(crate) fn notify_sticky(&self, key: &str, level: Level, title: &str, details: Vec<String>) {
        self.notices.borrow_mut().replace(key, level, title, details, true, Instant::now());
        self.refresh_notices();
    }

    /// Tells `title` at `level`, outliving the project (a send, an update,
    /// a preset, a save).
    pub(crate) fn notify_lasting(&self, level: Level, title: &str) {
        eprintln!("[nudl-gui] notice ({level:?}): {title}");
        self.notices.borrow_mut().push_with(level, title, Vec::new(), true, Instant::now());
        self.refresh_notices();
    }

    /// Adds `item` to the notice gathering `key`, titled `titles.0` with one
    /// item, else `titles.1` (`{}`: how many).
    pub(crate) fn gather(&self, key: &str, level: Level, titles: (&str, &str), item: String) {
        eprintln!("[nudl-gui] notice ({level:?}, {key}): {item}");
        self.notices.borrow_mut().gather(key, level, titles, item, Instant::now());
        self.refresh_notices();
    }

    /// What `key` told no longer holds.
    pub(crate) fn forget_notice(&self, key: &str) {
        if self.notices.borrow_mut().dismiss_key(key) {
            self.refresh_notices();
        }
    }

    pub(super) fn install_notices(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let with = move |f: &dyn Fn(&Rc<App>)| {
            if let Some(app) = weak.upgrade() {
                f(&app);
            }
        };
        let w = with.clone();
        self.ui.on_notice_dismiss(move |id| {
            w(&|app| {
                app.notices.borrow_mut().close(u64::try_from(id).unwrap_or(0));
                app.refresh_notices();
            });
        });
        let w = with.clone();
        self.ui.on_notice_toggle(move |id| {
            w(&|app| {
                app.notices.borrow_mut().toggle(u64::try_from(id).unwrap_or(0));
                app.refresh_notices();
            });
        });
        let w = with.clone();
        self.ui.on_notices_hover(move |on| w(&|app| app.notices.borrow_mut().hover(on, Instant::now())));
        let w = with.clone();
        self.ui.on_history_shown(move |open| {
            w(&|app| {
                if open {
                    app.notices.borrow_mut().unread = 0;
                }
                app.refresh_notices();
            });
        });
        self.ui.on_history_clear(move || {
            with(&|app| {
                app.notices.borrow_mut().clear_history();
                app.refresh_notices();
            });
        });
    }

    /// Puts the notices on the window, and keeps a timer while one has to
    /// go on its own.
    pub(super) fn refresh_notices(&self) {
        let (rows, more, history, unread, timed) = {
            let n = self.notices.borrow();
            // The phone: one notice, a band of the view; its details open
            // the Messages sheet instead of the card.
            let phone = self.ui.get_phone();
            let (shown, more) = n.visible_at_most(if phone { crate::notices::MAX_VISIBLE_PHONE } else { crate::notices::MAX_VISIBLE });
            let now = std::time::SystemTime::now();
            let rows: Vec<NoticeRow> = shown
                .iter()
                .map(|x| {
                    let mut r = capped(row(x, now), x);
                    r.expanded &= !phone;
                    r
                })
                .collect();
            let history: Vec<NoticeRow> = if self.ui.get_history_open() { n.history().map(|x| row(x, now)).collect() } else { Vec::new() };
            (rows, more, history, n.unread, n.timed())
        };
        let same = self.ui.get_notices().row_count() == rows.len()
            && (0..rows.len()).all(|k| self.ui.get_notices().row_data(k).is_some_and(|r| r == rows[k]));
        if rows.is_empty() {
            // The stack goes: no hover-exit will come (else a stack closed by
            // its last × kept every later notice for good). While it stays,
            // its hover area stays too and tells when the pointer leaves:
            // cards changing under the pointer do not let go of the hold.
            self.notices.borrow_mut().hover(false, Instant::now());
        }
        if !same {
            self.ui.set_notices(ModelRc::new(VecModel::from(rows)));
        }
        self.ui.set_notices_more(i32::try_from(more).unwrap_or(0));
        self.ui.set_notice_history(ModelRc::new(VecModel::from(history)));
        // Unseen only counts while the history is closed.
        self.ui.set_notices_unread(if self.ui.get_history_open() { 0 } else { i32::try_from(unread).unwrap_or(0) });
        if timed && !self.notice_timer.running() {
            self.notice_timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), || {
                super::with_app(|app| {
                    if app.notices.borrow_mut().tick(Instant::now()) {
                        app.refresh_notices();
                    }
                    if !app.notices.borrow().timed() {
                        app.notice_timer.stop();
                    }
                });
            });
        } else if !timed {
            self.notice_timer.stop();
        }
    }
}

/// How many of its items a notice in the stack lists (the history has
/// them all).
const LISTED: usize = 12;

/// `r` listing at most [`LISTED`] of `n`'s items, then how many more.
fn capped(mut r: NoticeRow, n: &Notice) -> NoticeRow {
    if n.items.len() > LISTED {
        let mut lines = n.items[..LISTED].to_vec();
        lines.push(fill(tr("…and {} more (all in Messages)"), &[&(n.items.len() - LISTED)]));
        r.details = lines.join("\n").into();
    }
    r
}

/// A notice as the UI shows it.
fn row(n: &Notice, now: std::time::SystemTime) -> NoticeRow {
    let ago = now.duration_since(n.at).unwrap_or_default().as_secs();
    let when = if ago < 60 {
        tr("now").to_owned()
    } else if ago < 3600 {
        fill(tr("{} min"), &[&(ago / 60)])
    } else {
        fill(tr("{} h"), &[&(ago / 3600)])
    };
    NoticeRow {
        id: i32::try_from(n.id).unwrap_or(0),
        level: n.level.index(),
        title: SharedString::from(n.title()),
        details: SharedString::from(n.items.join("\n")),
        expanded: n.expanded,
        when: when.into(),
    }
}

/// Tells `title` at `level` from code without the app at hand (the
/// updater).
pub(crate) fn notify_global(level: Level, title: &str) {
    super::with_app(|app| app.notify_lasting(level, title));
}

impl App {
    /// `--only notices`: what opening `--open`'s files tells (`notices-open.png`),
    /// then one notice of each level with a gathered "Repaired" on top,
    /// expanded (`notices-stack.png`), and the history (`notices-history.png`).
    /// The phone's are `phone-notices-*.png`.
    pub(super) fn notice_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        let name = |n: &str| if self.ui.get_phone() { format!("phone-{n}") } else { n.to_owned() };
        let next = |app: &Rc<Self>, ms: u64| {
            if let Some(s) = app.shots.borrow_mut().as_mut() {
                s.step += 1;
            }
            app.next_shot(Duration::from_millis(ms));
        };
        match step {
            0 => {
                let busy = {
                    let st = self.st.borrow();
                    st.arranging || !st.loads.idle() || st.objects.is_empty()
                };
                if busy {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                self.frame_plates(true);
                self.request_render();
                next(self, 700);
            }
            1 => {
                // The redo toast with what opening told (the phone's must
                // not meet).
                self.ui.set_hint(tr("Redone").into());
                self.request_render();
                next(self, 150);
            }
            2 => {
                save(&name("notices-open.png"));
                let told: Vec<String> = self.notices.borrow().history().map(Notice::title).collect();
                eprintln!("[nudl-gui] notice shot: opening told {} notice(s): {told:?}", told.len());
                let names: Vec<String> = self.st.borrow().objects.iter().take(10).map(|o| o.name.clone()).collect();
                self.notify(Level::Info, tr("Opened the 3MF's geometry only: your printer, filament and process stay as they were."));
                self.notify(Level::Success, &fill(tr("Saved to {}"), &[&"C:\\Users\\me\\Desktop\\fan - Plate 1.gcode.3mf"]));
                self.notify(Level::Error, &fill(tr("Could not send: {}"), &[&"the printer did not answer (192.168.1.10)"]));
                for n in names.iter().skip(8) {
                    self.gather("no-room", Level::Warning, super::no_room_titles(false), n.clone());
                }
                let (one, many) = super::repaired_titles(Some("0.9.11"));
                for n in &names {
                    self.gather("repaired-caliper", Level::Warning, (&one, &many), n.clone());
                }
                let top = self.notices.borrow().visible().0.first().map(|n| n.id);
                if let Some(id) = top {
                    self.notices.borrow_mut().toggle(id);
                }
                self.refresh_notices();
                let (shown, more) = {
                    let n = self.notices.borrow();
                    (n.visible().0.iter().map(Notice::title).collect::<Vec<_>>(), n.visible().1)
                };
                eprintln!("[nudl-gui] notice shot: showing {shown:?}, +{more} more");
                self.request_render();
                next(self, 600);
            }
            3 => {
                save(&name("notices-stack.png"));
                self.ui.set_history_open(true);
                self.notices.borrow_mut().unread = 0;
                self.refresh_notices();
                next(self, 500);
            }
            _ => {
                save(&name("notices-history.png"));
                let _ = slint::quit_event_loop();
            }
        }
    }
}
