//! Changes not saved and the project's backup (issue #87), ported from
//! Bambu Studio 02.07.01.62:
//! - closing asks Save / Don't save / Cancel when the project has changes
//!   (`MainFrame.cpp`, `wxEVT_CLOSE_WINDOW` → `Plater::close_with_confirm`);
//!   so does installing an update, which closes nudl, as Bambu asks before
//!   the restarts it makes itself (`Preferences.cpp`, the language).
//!   Whether the project has changes is the scene history's
//!   (`history.rs`: Bambu's `up_to_date` on its undo stack).
//! - every `backup_interval` seconds while `backup_switch` is on, when the
//!   project changed since the last backup, it is written to this session's
//!   folder (`bbs_3mf.cpp` `_BBS_Backup_Manager`, the `MainFrame` backup
//!   callback: `up_to_date(false, true)` → `export_3mf(..,
//!   SaveStrategy::Backup)` → `up_to_date(true, true)`);
//! - at start a backup a session left behind (its process gone) is offered
//!   back (`Plater::priv`, `EVT_RESTORE_PROJECT` → `has_restore_data`):
//!   restoring opens it as a project with changes, declining deletes it;
//! - saving removes the backup's project (`Plater::save_project` →
//!   `remove_backup(model, false)`), a clean close the whole folder
//!   (`close_with_confirm` → `set_backup_path("")`).
//!
//! Where nudl differs (written in the issue): each session has its own
//! folder, `backup/<pid>-<start>` in nudl's data folder (Bambu's is in the
//! temp folder, the last one named in `AppConfig` `last_backup_path`), since
//! several nudl windows may run at once; a session is alive while it holds
//! its `lock.txt` open (Bambu reads the pid in it and compares process
//! names), so a reused pid is never taken for a live session; the backup is
//! nudl's own 3MF, written whole off the UI thread and renamed into place,
//! so a crash mid-write leaves the last one; what nudl's 3MF does not keep
//! (each object's filament slots, issue #73, its brim ears, its layer
//! height profile to the last digit: the file has Bambu's 6 decimals) rides
//! beside it in `backup.json`, with the project's name (Bambu's
//! `origin.txt` holds its file).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use nudl_model::Object;
use nudl_model::plates::{PlateInfo, PlateLayout, SavePlates};
use slint::ComponentHandle as _;

use super::history::Mark;
use super::{App, open, with_app};
use crate::i18n::tr;
use crate::notices::Level;

/// Bambu's defaults (`AppConfig::set_defaults`: `backup_switch` on,
/// `backup_interval` 10 seconds).
pub(crate) const DEFAULT_INTERVAL: u32 = 10;

/// The project, as Bambu's `<backup>/.3mf`.
const PROJECT: &str = "project.3mf";
/// A backup restored into this session, until its own backup replaces it.
const RESTORED: &str = "restore.3mf";
/// What the 3MF does not keep: the project's name, each object's filament
/// slots and brim ears ([`Side`]).
const SIDE: &str = "backup.json";
/// Held open while the session runs (Bambu's `lock.txt`, with the pid).
const LOCK: &str = "lock.txt";

/// This session's folder.
struct Own {
    dir: PathBuf,
    /// `lock.txt`, open for the session (Windows: shared with no one).
    lock: Option<std::fs::File>,
}

/// A backup a session left behind.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Found {
    /// Its session's folder.
    dir: PathBuf,
    /// The project in it.
    file: PathBuf,
    side: Side,
}

/// What a backup keeps beside its 3MF: the project's name, and each
/// object's filament runs, brim ears and layer height profile, in the 3MF's
/// object order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Side {
    name: String,
    objects: Vec<SideObject>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct SideObject {
    filaments: Vec<(usize, usize)>,
    brim_ears: bool,
    layer_profile: Vec<f64>,
}

impl Side {
    fn of(name: &str, objects: &[Object]) -> Self {
        let objects = objects
            .iter()
            .map(|o| SideObject { filaments: o.filaments.clone(), brim_ears: o.brim_ears, layer_profile: o.layer_height_profile.to_vec() })
            .collect();
        Self { name: name.to_owned(), objects }
    }

    fn to_json(&self) -> String {
        let objects: Vec<serde_json::Value> = self
            .objects
            .iter()
            .map(|o| {
                // As bits: a JSON number reads back an ulp off.
                let bits: Vec<u64> = o.layer_profile.iter().map(|v| v.to_bits()).collect();
                serde_json::json!({ "filaments": o.filaments, "brim_ears": o.brim_ears, "layer_profile": bits })
            })
            .collect();
        serde_json::json!({ "name": self.name, "objects": objects }).to_string()
    }

    /// `dir`'s, or the file's name alone when it has none.
    fn read(dir: &Path, file: &Path) -> Self {
        let v = std::fs::read_to_string(dir.join(SIDE)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
        let name = v
            .as_ref()
            .and_then(|v| v["name"].as_str().map(str::to_owned))
            .unwrap_or_else(|| file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
        let run = |r: &serde_json::Value| Some((usize::try_from(r[0].as_u64()?).ok()?, usize::try_from(r[1].as_u64()?).ok()?));
        let objects = v
            .as_ref()
            .and_then(|v| v["objects"].as_array())
            .map(|a| {
                a.iter()
                    .map(|o| SideObject {
                        filaments: o["filaments"].as_array().map(|r| r.iter().filter_map(run).collect()).unwrap_or_default(),
                        brim_ears: o["brim_ears"].as_bool().unwrap_or(false),
                        layer_profile: o["layer_profile"]
                            .as_array()
                            .map(|a| a.iter().filter_map(serde_json::Value::as_u64).map(f64::from_bits).collect())
                            .unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self { name, objects }
    }

    /// Puts each object's filaments, brim ears and exact layer profile
    /// back (the objects as the 3MF brought them, in its order); none when
    /// the counts differ, a profile only over the file's own (the same
    /// length).
    fn apply(&self, objects: &mut [Object], slots: usize) {
        if self.objects.len() != objects.len() {
            return;
        }
        for (o, s) in objects.iter_mut().zip(&self.objects) {
            if !s.filaments.is_empty() {
                o.filaments.clone_from(&s.filaments);
                o.clamp_slots(slots);
            }
            o.brim_ears = s.brim_ears;
            if s.layer_profile.len() == o.layer_height_profile.len() {
                o.layer_height_profile = std::sync::Arc::new(s.layer_profile.clone());
            }
        }
    }
}

/// What the prompt is asked for: closing nudl, or putting another project
/// in place of this one (Bambu asks the same in `close_with_confirm`
/// before `load_project` and `new_project`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ends {
    Quit,
    Replace,
}

/// What the answer goes on with: `then`, or `cancelled` when the person
/// stays.
pub(crate) struct Close {
    then: Box<dyn FnOnce()>,
    cancelled: Box<dyn FnOnce()>,
    ends: Ends,
}

/// A backup being restored, until it lands.
struct Restoring {
    /// Its copy in this session's folder, the file opening.
    file: PathBuf,
    side: Side,
    /// The folder it came from: deleted once the restore landed.
    from: PathBuf,
    /// The open's batch.
    batch: u64,
}

/// The session's backups and the prompts.
#[derive(Default)]
pub(super) struct Backups {
    /// Where every session's folder is (`None`: no backups, a screenshot
    /// or export run).
    root: Option<PathBuf>,
    own: Option<Own>,
    /// A backup being written.
    writing: Option<std::thread::JoinHandle<()>>,
    /// Bumped when the backup is deleted: a write begun before is not this
    /// project's.
    epoch: u64,
    /// The saves under way (their tokens), and the next token.
    saving: Vec<u64>,
    next_save: u64,
    /// The prompt is up.
    closing: Option<Close>,
    /// The prompt's Save under way: its token. It goes on once that save
    /// is done and the project has no changes left.
    after_save: Option<(u64, Close)>,
    /// nudl closes once the saves under way are done.
    quitting: Option<Close>,
    /// The backup the restore prompt offers.
    offered: Option<Found>,
    restoring: Option<Restoring>,
    /// Closed cleanly: nothing more is written.
    ended: bool,
}

impl App {
    /// Starts the session's backups in `root` (`None`: none): the
    /// settings' switch and interval, the timer, the window's close; with
    /// `offer`, what a session left behind is offered back once the window
    /// is up.
    pub(super) fn backup_install(self: &Rc<Self>, root: Option<PathBuf>, offer: bool) {
        self.backup.borrow_mut().root = root;
        let g = self.ui.global::<crate::ui::Backup>();
        let weak = Rc::downgrade(self);
        g.on_toggled(move |on| {
            if let Some(app) = weak.upgrade() {
                app.st.borrow_mut().saved.backup = on;
                app.persist();
                app.backup_settings_changed();
            }
        });
        let weak = Rc::downgrade(self);
        g.on_interval_edited(move |secs| {
            if let Some(app) = weak.upgrade() {
                app.st.borrow_mut().saved.backup_interval = secs.round().clamp(0.0, 86_400.0) as u32;
                app.persist();
                app.backup_settings_changed();
            }
        });
        let weak = Rc::downgrade(self);
        self.ui.on_close_answer(move |answer| {
            if let Some(app) = weak.upgrade() {
                app.close_answer(answer);
            }
        });
        let weak = Rc::downgrade(self);
        self.ui.on_restore_answer(move |restore| {
            if let Some(app) = weak.upgrade() {
                app.restore_answer(restore);
            }
        });
        // The window's close button (and Alt+F4): asked first.
        let weak = Rc::downgrade(self);
        self.ui.window().on_close_requested(move || {
            if let Some(app) = weak.upgrade() {
                app.confirm_close(
                    Box::new(|| {
                        let _ = slint::quit_event_loop();
                    }),
                    Box::new(|| {}),
                );
            }
            slint::CloseRequestResponse::KeepWindowShown
        });
        self.backup_settings_changed();
        if offer {
            let weak = Rc::downgrade(self);
            slint::Timer::single_shot(Duration::from_millis(500), move || {
                if let Some(app) = weak.upgrade() {
                    app.restore_check();
                }
            });
        }
    }

    /// The switch or the interval changed: the settings show them and the
    /// timer follows (Bambu's `set_backup_interval`, 0 when off).
    pub(super) fn backup_settings_changed(self: &Rc<Self>) {
        let (on, secs) = {
            let st = self.st.borrow();
            (st.saved.backup, st.saved.backup_interval)
        };
        let g = self.ui.global::<crate::ui::Backup>();
        g.set_on(on);
        g.set_interval(i32::try_from(secs).unwrap_or(i32::MAX));
        let runs = on && secs > 0 && self.backup.borrow().root.is_some();
        if runs {
            let weak = Rc::downgrade(self);
            self.backup_timer.start(slint::TimerMode::Repeated, Duration::from_secs(u64::from(secs)), move || {
                if let Some(app) = weak.upgrade() {
                    app.backup_now();
                }
            });
        } else {
            self.backup_timer.stop();
        }
    }

    /// Writes the backup now if the project changed since the last one
    /// (the timer; Android when nudl goes to the background or installs an
    /// update; Bambu's `backup_soon` after a restore).
    pub(crate) fn backup_now(self: &Rc<Self>) {
        {
            let b = self.backup.borrow();
            if b.ended || b.writing.is_some() || b.root.is_none() || b.closing.is_some() {
                return;
            }
        }
        let (objects, plates, plate_of, layout, name, at) = {
            let st = self.st.borrow();
            if !st.saved.backup || st.sliced.is_some() || !st.history.needs_backup(st.objects.is_empty()) {
                return;
            }
            // Objects on their way to their places (an open's arrange, which
            // is no step of its own; fill bed; a pack): the next tick.
            if st.arranging || st.filling || st.pack_cancel.is_some() || !st.loads.idle() {
                return;
            }
            (
                st.objects.clone(),
                st.plates.list.clone(),
                (0..st.objects.len()).map(|i| st.plate_of(i)).collect::<Vec<_>>(),
                st.layout(),
                st.project.clone().unwrap_or_else(|| super::plate_name(&st.objects)),
                st.history.mark(),
            )
        };
        let Some(dir) = self.own_dir() else { return };
        let epoch = self.backup.borrow().epoch;
        let spawned = std::thread::Builder::new().name("backup".into()).spawn(move || {
            let t = Instant::now();
            let res = write_backup(&dir, &objects, &plates, &plate_of, layout, &name).map(|()| (objects.len(), t.elapsed().as_secs_f64() * 1000.0));
            let _ = slint::invoke_from_event_loop(move || with_app(|app| app.backup_written(at, epoch, res)));
        });
        match spawned {
            Ok(h) => self.backup.borrow_mut().writing = Some(h),
            Err(e) => eprintln!("[nudl-gui] backup: no thread ({e})"),
        }
    }

    /// A backup was written (or not).
    fn backup_written(&self, at: Mark, epoch: u64, res: Result<(usize, f64), String>) {
        let changed = self.project_changed();
        let mut b = self.backup.borrow_mut();
        if let Some(h) = b.writing.take() {
            let _ = h.join();
        }
        // Ended, or the backup deleted since it began: not this project's
        // (its file went with it).
        if b.ended || epoch != b.epoch {
            return;
        }
        match res {
            // Saved meanwhile with everything: the save holds the project.
            Ok(_) if !changed => {
                if let Some(own) = &b.own {
                    remove_project(&own.dir);
                }
            }
            Ok((n, ms)) => {
                self.st.borrow_mut().history.backed_up(at);
                eprintln!("[nudl-gui] backup: {n} object(s) written in {ms:.0} ms");
            }
            Err(e) => eprintln!("[nudl-gui] backup: not written ({e})"),
        }
    }

    /// This session's folder, made with its lock the first time.
    fn own_dir(&self) -> Option<PathBuf> {
        let mut b = self.backup.borrow_mut();
        if let Some(own) = &b.own {
            return Some(own.dir.clone());
        }
        let root = b.root.clone()?;
        let start = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let dir = std::path::absolute(root.join(format!("{}-{start}", std::process::id()))).ok()?;
        match lock_session(&dir) {
            Ok(lock) => {
                b.own = Some(Own { dir: dir.clone(), lock: Some(lock) });
                Some(dir)
            }
            Err(e) => {
                eprintln!("[nudl-gui] backup: cannot make {} ({e})", dir.display());
                None
            }
        }
    }

    /// A save begins: its token, for [`project_saved`](Self::project_saved)
    /// or [`save_failed`](Self::save_failed). Closing waits for it.
    pub(super) fn save_begin(&self) -> u64 {
        let mut b = self.backup.borrow_mut();
        b.next_save += 1;
        let token = b.next_save;
        b.saving.push(token);
        token
    }

    /// Save `token` wrote the project as it was at `at` (a 3MF or a
    /// `.bread`). With nothing changed since, the backup's project goes
    /// (Bambu's `save_project`: `remove_backup(model, false)`); a prompt
    /// waiting for this save goes on, or stays if the project changed while
    /// it saved.
    pub(super) fn project_saved(&self, at: Mark, token: u64) {
        self.st.borrow_mut().history.saved(at);
        let changed = self.project_changed();
        let mine = {
            let mut b = self.backup.borrow_mut();
            b.saving.retain(|&t| t != token);
            if !changed && let Some(own) = &b.own {
                remove_project(&own.dir);
            }
            if b.after_save.as_ref().is_some_and(|(t, _)| *t == token) { b.after_save.take().map(|(_, c)| c) } else { None }
        };
        if let Some(close) = mine {
            if changed {
                (close.cancelled)();
            } else {
                self.finish(close);
            }
        }
        self.saves_settled(true);
    }

    /// Save `token` failed (or was not made): a prompt waiting for it does
    /// not go on (Bambu's `close_with_confirm`: `save_project` → cancel),
    /// nor does a close waiting for the saves.
    pub(super) fn save_failed(&self, token: u64) {
        let mine = {
            let mut b = self.backup.borrow_mut();
            b.saving.retain(|&t| t != token);
            if b.after_save.as_ref().is_some_and(|(t, _)| *t == token) { b.after_save.take().map(|(_, c)| c) } else { None }
        };
        if let Some(close) = mine {
            (close.cancelled)();
        }
        self.saves_settled(false);
    }

    /// A save ended: a close waiting for the saves goes on when none is left
    /// (`ok`), or stays when one failed (what it failed to save is still on
    /// the plate, and its error is told).
    fn saves_settled(&self, ok: bool) {
        let close = {
            let mut b = self.backup.borrow_mut();
            if !b.saving.is_empty() && ok {
                return;
            }
            b.quitting.take()
        };
        let Some(close) = close else { return };
        self.ui.set_hint(slint::SharedString::new());
        if ok {
            self.close_clean();
            (close.then)();
        } else {
            (close.cancelled)();
        }
    }

    /// nudl is about to close (the window, an update's installer): with
    /// changes not saved, asks first (Bambu's `close_with_confirm`); then
    /// `then`, once every save under way is done, or `cancelled` when the
    /// person stays.
    pub(crate) fn confirm_close(self: &Rc<Self>, then: Box<dyn FnOnce()>, cancelled: Box<dyn FnOnce()>) {
        self.confirm(Close { then, cancelled, ends: Ends::Quit });
    }

    /// Another project is about to take this one's place (opened in place,
    /// a restore): with changes not saved, asks first, as Bambu's
    /// `load_project` and `new_project` do (`close_with_confirm`); then the
    /// backup goes (`set_backup_path("")`) and `then` opens it.
    pub(super) fn confirm_replace(self: &Rc<Self>, then: Box<dyn FnOnce()>, cancelled: Box<dyn FnOnce()>) {
        // Screenshot runs other than the backup's open files on edited
        // plates as part of their script: never asked.
        let script = self.shots.borrow().as_ref().is_some_and(|s| !s.only_backup);
        let close = Close { then, cancelled, ends: Ends::Replace };
        if script {
            self.finish(close);
            return;
        }
        self.confirm(close);
    }

    fn confirm(self: &Rc<Self>, close: Close) {
        {
            let b = self.backup.borrow();
            // Asked already, or saving or closing for it: that one decides.
            if b.closing.is_some() || b.after_save.is_some() || b.quitting.is_some() {
                drop(b);
                (close.cancelled)();
                return;
            }
        }
        if !self.project_changed() {
            self.finish(close);
            return;
        }
        self.backup.borrow_mut().closing = Some(close);
        self.ui.invoke_show_close_ask();
    }

    /// The prompt's answer: 0 Save, 1 Don't save, else Cancel.
    pub(super) fn close_answer(self: &Rc<Self>, answer: i32) {
        self.ui.invoke_hide_close_ask();
        let Some(close) = self.backup.borrow_mut().closing.take() else { return };
        match answer {
            0 => self.close_save(close),
            1 => self.finish(close),
            _ => (close.cancelled)(),
        }
    }

    /// Goes on with what was asked: closing waits for the saves under way
    /// (the window stays and says so), then the session's backup goes; a
    /// replace deletes the backup and opens.
    fn finish(&self, close: Close) {
        match close.ends {
            Ends::Replace => {
                self.drop_backup();
                (close.then)();
            }
            Ends::Quit => {
                if self.backup.borrow().saving.is_empty() {
                    self.close_clean();
                    (close.then)();
                } else {
                    self.backup.borrow_mut().quitting = Some(close);
                    self.ui.set_hint(tr("Saving the project before closing…").into());
                    eprintln!("[nudl-gui] backup: closing once the saves under way are done");
                }
            }
        }
    }

    /// Save, then go on: back into the `.bread` the project came from
    /// (desktop), else where the person says (Bambu's `save_project` with
    /// no file yet: "Save as"); no file picked, nothing goes on.
    fn close_save(self: &Rc<Self>, close: Close) {
        let here = !cfg!(target_os = "android") && self.st.borrow().bread.as_ref().is_some_and(|o| o.path.is_some());
        let token = if here {
            self.save_project_here()
        } else {
            self.pick_project_path().map(|(objects, path)| self.write_picked(objects, path))
        };
        match token {
            Some(t) => self.backup.borrow_mut().after_save = Some((t, close)),
            None => (close.cancelled)(),
        }
    }

    /// The project's backup goes (another project takes its place): the
    /// folder and its lock stay for the next one.
    fn drop_backup(&self) {
        let dir = {
            let mut b = self.backup.borrow_mut();
            if let Some(h) = b.writing.take() {
                let _ = h.join();
            }
            b.epoch += 1;
            b.own.as_ref().map(|o| o.dir.clone())
        };
        if let Some(dir) = dir {
            remove_project(&dir);
        }
        self.st.borrow_mut().history.backup_dropped();
    }

    /// Closing for good: this session's backup goes (Bambu's
    /// `set_backup_path("")`), and nothing more is written.
    fn close_clean(&self) {
        self.backup_timer.stop();
        let own = {
            let mut b = self.backup.borrow_mut();
            b.ended = true;
            if let Some(h) = b.writing.take() {
                let _ = h.join();
            }
            b.own.take()
        };
        if let Some(mut own) = own {
            drop(own.lock.take());
            let _ = std::fs::remove_dir_all(&own.dir);
            eprintln!("[nudl-gui] backup: removed (closed cleanly)");
        }
    }

    /// A close that did not happen after all (an installer that did not
    /// start): backups go on.
    pub(crate) fn backup_resume(self: &Rc<Self>) {
        self.backup.borrow_mut().ended = false;
        self.backup_settings_changed();
    }

    /// At start: a backup a session left behind is offered back (Bambu's
    /// `EVT_RESTORE_PROJECT`); folders of ended sessions with nothing in
    /// them go.
    pub(super) fn restore_check(self: &Rc<Self>) {
        let (root, own) = {
            let b = self.backup.borrow();
            (b.root.clone(), b.own.as_ref().map(|o| o.dir.clone()))
        };
        // Nothing to ask: the start dialog goes on at once (`start.rs`).
        let Some(root) = root else {
            self.start_at_launch();
            return;
        };
        let (found, empty) = find_restore(&root, own.as_deref());
        for dir in empty {
            let _ = std::fs::remove_dir_all(dir);
        }
        let Some(found) = found else {
            self.start_at_launch();
            return;
        };
        eprintln!("[nudl-gui] backup: found {} ({})", found.file.display(), found.side.name);
        self.ui.set_restore_name(found.side.name.clone().into());
        self.backup.borrow_mut().offered = Some(found);
        self.ui.invoke_show_restore_ask();
    }

    /// The restore prompt's answer: Restore opens the backup in place of
    /// the plate (asked first when the plate has changes), as a project
    /// with changes; Discard deletes it.
    pub(super) fn restore_answer(self: &Rc<Self>, restore: bool) {
        self.ui.invoke_hide_restore_ask();
        let Some(found) = self.backup.borrow_mut().offered.take() else { return };
        if !restore {
            let _ = std::fs::remove_dir_all(&found.dir);
            eprintln!("[nudl-gui] backup: discarded {}", found.dir.display());
            // Answered: the start dialog (`start.rs`).
            self.start_at_launch();
            return;
        }
        let weak = Rc::downgrade(self);
        // Cancelled: the backup stays where it is, offered at the next start.
        self.confirm_replace(
            Box::new(move || {
                if let Some(app) = weak.upgrade() {
                    app.restore_open(found);
                }
            }),
            Box::new(|| {}),
        );
        // Answered, the restore under way: the start dialog waits for it,
        // and shows if it leaves the scene empty (it did not open).
        self.start_at_launch();
    }

    /// Opens a copy of the backup from this session's folder: the session
    /// it came from keeps its own until the restore has landed.
    fn restore_open(self: &Rc<Self>, found: Found) {
        let Some(dir) = self.own_dir() else { return };
        let to = dir.join(RESTORED);
        if let Err(e) = std::fs::copy(&found.file, &to) {
            eprintln!("[nudl-gui] backup: cannot take {} ({e})", found.file.display());
            self.restore_failed();
            return;
        }
        let batch = self.open_backup(to.clone());
        self.backup.borrow_mut().restoring = Some(Restoring { file: to, side: found.side, from: found.dir, batch });
    }

    /// A batch of files was opened: the restore it was, if it did not land,
    /// failed. Its backup stays where it was, offered at the next start.
    pub(super) fn restore_batch_done(&self, batch: u64) {
        let failed = {
            let mut b = self.backup.borrow_mut();
            if b.restoring.as_ref().is_some_and(|r| r.batch == batch) { b.restoring.take() } else { None }
        };
        if let Some(r) = failed {
            let _ = std::fs::remove_file(&r.file);
            eprintln!("[nudl-gui] backup: the restore did not open; {} kept", r.from.display());
            self.restore_failed();
        }
    }

    fn restore_failed(&self) {
        self.notify(Level::Error, restore_failed_text());
    }

    /// A model landed: a backup restored is the project it was, with
    /// changes (Bambu's `load_project(..., load_restore)`), backed up again
    /// soon (`backup_soon`), and the session it came from lets it go; a
    /// project opened alone in place has none (`up_to_date(true, false)`);
    /// models imported or added are changes.
    pub(super) fn project_landed(self: &Rc<Self>, source: &open::Source, replace: bool) {
        let restored = {
            let mut b = self.backup.borrow_mut();
            if b.restoring.as_ref().is_some_and(|r| r.file == source.first) { b.restoring.take() } else { None }
        };
        if let Some(r) = restored {
            {
                let mut guard = self.st.borrow_mut();
                let st = &mut *guard;
                let slots = st.extra_slots.len() + 1;
                r.side.apply(&mut st.objects, slots);
                st.project = Some(r.side.name);
            }
            let _ = std::fs::remove_dir_all(&r.from);
            eprintln!("[nudl-gui] backup: restored {} object(s)", self.st.borrow().objects.len());
            self.plate_changed();
            self.backup_now();
            return;
        }
        let project = nudl_model::is_project_file(&source.first) || nudl_model::bread::is_bread_file(&source.first);
        if replace && source.files == 1 && project {
            let mut st = self.st.borrow_mut();
            let at = st.history.mark();
            st.history.saved(at);
        }
    }

    /// A save is under way (the start dialog does not cover it).
    pub(super) fn backup_saving(&self) -> bool {
        let b = self.backup.borrow();
        !b.saving.is_empty() || b.quitting.is_some()
    }

    /// A question of this file is open: Save / Don't save, or Restore /
    /// Discard (the start dialog does not cover it).
    pub(super) fn backup_asking(&self) -> bool {
        let b = self.backup.borrow();
        b.closing.is_some() || b.offered.is_some() || b.after_save.is_some()
    }

    // ---------- Screenshots (--only backup) ----------

    /// This session's folder (the screenshot run's checks).
    pub(super) fn backup_dir(&self) -> Option<PathBuf> {
        self.backup.borrow().own.as_ref().map(|o| o.dir.clone())
    }

    /// Whether a backup is being written.
    pub(super) fn backup_writing(&self) -> bool {
        self.backup.borrow().writing.is_some()
    }

    /// Whether the prompt and the restore prompt are up, and whether a
    /// close waits for saves.
    pub(super) fn backup_shot_asking(&self) -> (bool, bool, bool) {
        let b = self.backup.borrow();
        (b.closing.is_some(), b.offered.is_some(), b.quitting.is_some())
    }

    /// Whether a restore is loading.
    pub(super) fn backup_shot_restoring(&self) -> bool {
        self.backup.borrow().restoring.is_some()
    }

    /// The prompt's Save with `path` as the file picked.
    pub(super) fn backup_shot_save_close(&self, path: PathBuf) {
        self.ui.invoke_hide_close_ask();
        let close = self.backup.borrow_mut().closing.take();
        let Some(close) = close else { return };
        let objects = self.st.borrow().objects.clone();
        let token = self.write_picked(objects, path);
        self.backup.borrow_mut().after_save = Some((token, close));
    }

    /// The screenshot run's crash: the session lets its folder go as a
    /// killed process would (the lock released, the files left) and moves
    /// it aside as another session's; the next backup makes a new one.
    pub(super) fn backup_shot_crash(&self) -> Option<PathBuf> {
        let mut own = self.backup.borrow_mut().own.take()?;
        drop(own.lock.take());
        let to = own.dir.with_file_name("0-crashed");
        let _ = std::fs::remove_dir_all(&to);
        std::fs::rename(&own.dir, &to).ok()?;
        Some(to)
    }
}

/// What a restore that did not open tells.
pub(super) fn restore_failed_text() -> &'static str {
    tr("Could not restore the project: its backup is kept and offered again the next time nudl opens.")
}

/// Makes `dir` with `lock.txt` held open in it (the pid in it, as
/// Bambu's): while it is held the session is alive.
fn lock_session(dir: &Path) -> std::io::Result<std::fs::File> {
    use std::io::Write as _;
    std::fs::create_dir_all(dir)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        // No sharing: another process can neither open nor delete it.
        opts.share_mode(0);
    }
    let mut f = opts.open(dir.join(LOCK))?;
    write!(f, "{}", std::process::id())?;
    f.flush()?;
    Ok(f)
}

/// Whether the session of `dir` still runs: its lock is held (Windows).
/// Android runs one nudl process: any other session's folder is a dead
/// one's.
fn alive(dir: &Path) -> bool {
    #[cfg(windows)]
    {
        match std::fs::File::open(dir.join(LOCK)) {
            Ok(_) => false,
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        false
    }
}

/// The project's backup in `dir`: written beside, then renamed over the
/// last, so a crash mid-write leaves the last one whole.
fn write_backup(dir: &Path, objects: &[Object], plates: &[PlateInfo], plate_of: &[Option<usize>], layout: PlateLayout, name: &str) -> Result<(), String> {
    let tmp = dir.join(format!("{PROJECT}.tmp"));
    let save = SavePlates { layout, plates, plate_of, machine_gcodes: ("", "") };
    super::paint_mode::save_project_file(objects, &save, None, &tmp).map_err(|e| e.to_string())?;
    let side_tmp = dir.join(format!("{SIDE}.tmp"));
    std::fs::write(&side_tmp, Side::of(name, objects).to_json()).map_err(|e| e.to_string())?;
    std::fs::rename(&side_tmp, dir.join(SIDE)).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join(PROJECT)).map_err(|e| e.to_string())?;
    // Its own backup replaces a restored one.
    let _ = std::fs::remove_file(dir.join(RESTORED));
    Ok(())
}

/// The backup's project goes (saved, or saved since it began); the folder
/// and its lock stay.
fn remove_project(dir: &Path) {
    for name in [PROJECT, RESTORED, SIDE] {
        let _ = std::fs::remove_file(dir.join(name));
    }
}

/// Bambu's `has_restore_data` over every session's folder in `root` but
/// `own`: the newest backup of a session no longer running, and the
/// folders of ended sessions with nothing to restore (to delete).
pub(super) fn find_restore(root: &Path, own: Option<&Path>) -> (Option<Found>, Vec<PathBuf>) {
    let mut best: Option<(SystemTime, Found)> = None;
    let mut empty = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else { return (None, empty) };
    for e in entries.flatten() {
        let dir = e.path();
        if !dir.is_dir() || own.is_some_and(|o| o == dir) || alive(&dir) {
            continue;
        }
        let Some(file) = [PROJECT, RESTORED].into_iter().map(|n| dir.join(n)).find(|f| f.is_file()) else {
            empty.push(dir);
            continue;
        };
        let when = std::fs::metadata(&file).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(t, _)| when > *t) {
            let side = Side::read(&dir, &file);
            best = Some((when, Found { dir, file, side }));
        }
    }
    (best.map(|(_, f)| f), empty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nudl-backup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Three objects with everything a project keeps: per-object settings
    /// and layer ranges, a layer height profile, painted supports, a
    /// modifier, a turn and a scale, two filaments, on two plates and off
    /// them.
    fn scene() -> (Vec<Object>, Vec<PlateInfo>, PlateLayout) {
        let layout = PlateLayout::new([0.0, 0.0], [256.0, 256.0]);
        let cube = crate::geometry::cuboid([0.0; 3], [20.0, 20.0, 20.0]);
        let mut a = Object::new("Cube A".into(), cube.clone(), [60.0, 70.0]);
        a.settings = Arc::new(vec![("wall_loops".into(), "4".into()), ("sparse_infill_density".into(), "35%".into())]);
        a.layer_ranges = Arc::new(vec![nudl_model::volumes::LayerRange {
            min_z: 5.0,
            max_z: 10.0,
            settings: vec![("sparse_infill_density".into(), "60%".into())],
        }]);
        // Not round (an adaptive profile's): the file has 6 decimals.
        a.layer_height_profile = Arc::new(vec![0.0, 0.2, 10.000_000_37, 0.123_456_789, 20.0, 0.28]);
        let faces = a.mesh.faces().len() as u32;
        a.support_paint = Arc::new(nudl_model::nudl_paint::PaintData::from_strings([(0, "4"), (3, "8"), (faces - 1, "4")]));
        a.brim_ears = true;
        let mut b = Object::new("Cube B".into(), crate::geometry::cuboid([0.0; 3], [10.0, 30.0, 15.0]), [150.0, 90.0]);
        b.placement.rotation = nudl_model::rotation_from_euler_deg([0.0, 0.0, 30.0]);
        b.placement.scale = [1.5, 1.0, 0.8];
        b.filaments = vec![(0, 1)];
        b.volumes = Arc::new(vec![nudl_model::volumes::Volume {
            kind: nudl_model::volumes::VolumeKind::Modifier,
            mesh: Arc::new(crate::geometry::cuboid([-2.0; 3], [2.0; 3])),
            settings: Arc::new(vec![("wall_loops".into(), "6".into())]),
            name: "Modifier".into(),
        }]);
        // On plate 2, and one off every plate.
        let c2 = layout.centre(1);
        let c = Object::new("On plate 2".into(), cube.clone(), [c2[0] + 15.0, c2[1] - 20.0]);
        let parked = Object::new("Parked".into(), cube, [-80.0, 40.0]);
        let plates = vec![
            PlateInfo { name: "First".into(), locked: false, settings: Vec::new(), ..PlateInfo::default() },
            PlateInfo { name: "Second".into(), locked: true, settings: Vec::new(), ..PlateInfo::default() },
        ];
        (vec![a, b, c, parked], plates, layout)
    }

    fn plate_of(objects: &[Object], layout: &PlateLayout, plates: usize) -> Vec<Option<usize>> {
        objects
            .iter()
            .map(|o| {
                let (lo, hi) = o.world_bounds();
                layout.plate_of(plates, lo, hi)
            })
            .collect()
    }

    /// The backup written as the app writes it, then read back as a restore
    /// reads it: the same scene (meshes, places, settings, ranges, layer
    /// profile, paint, volumes, filaments, plates and which plate each
    /// object is on).
    #[test]
    fn a_backup_restores_the_scene_it_was() {
        let dir = temp("roundtrip");
        let (objects, plates, layout) = scene();
        let on = plate_of(&objects, &layout, plates.len());
        assert_eq!(on, vec![Some(0), Some(0), Some(1), None], "the scene's plates");
        write_backup(&dir, &objects, &plates, &on, layout, "My project").unwrap();
        let (found, empty) = find_restore(&dir.parent().unwrap().join(dir.file_name().unwrap()), None);
        // `dir` itself is the root here: no session folders under it.
        assert!(found.is_none() && empty.is_empty());
        let mut back = nudl_model::plates::load_project_as_saved(&dir.join(PROJECT), &layout).unwrap();
        let side = Side::read(&dir, &dir.join(PROJECT));
        assert_eq!(side.name, "My project");
        side.apply(&mut back.objects, 4);
        assert!(back.placed, "a backup keeps its places");
        assert_eq!(back.plates.len(), 2);
        assert_eq!((back.plates[0].name.as_str(), back.plates[1].name.as_str(), back.plates[1].locked), ("First", "Second", true));
        assert_eq!(back.objects.len(), objects.len());
        for (b, o) in back.objects.iter().zip(&objects) {
            assert_eq!(b.name, o.name);
            assert_eq!(b.mesh.faces().len(), o.mesh.faces().len(), "{}", o.name);
            let (x, y) = (b.world_bounds(), o.world_bounds());
            for k in 0..3 {
                assert!((x.0[k] - y.0[k]).abs() < 1e-4 && (x.1[k] - y.1[k]).abs() < 1e-4, "{}: {x:?} vs {y:?}", o.name);
            }
            assert_eq!(*b.settings, *o.settings, "{}", o.name);
            assert_eq!(*b.layer_ranges, *o.layer_ranges, "{}", o.name);
            assert_eq!(*b.layer_height_profile, *o.layer_height_profile, "{}", o.name);
            assert_eq!(b.support_paint.strings(), o.support_paint.strings(), "{}", o.name);
            assert_eq!((&b.filaments, b.brim_ears), (&o.filaments, o.brim_ears), "{}", o.name);
            assert_eq!(b.volumes.len(), o.volumes.len(), "{}", o.name);
            for (v, w) in b.volumes.iter().zip(o.volumes.iter()) {
                assert_eq!((v.kind, &*v.settings, v.mesh.faces().len()), (w.kind, &*w.settings, w.mesh.faces().len()));
            }
        }
        assert_eq!(plate_of(&back.objects, &layout, back.plates.len()), on);
        // One plain plate (nothing in the file says it): still where it stood.
        let one = vec![objects[0].clone(), objects[1].clone()];
        write_backup(&dir, &one, &[PlateInfo::default()], &[Some(0), Some(0)], layout, "One").unwrap();
        let back = nudl_model::plates::load_project_as_saved(&dir.join(PROJECT), &layout).unwrap();
        assert!(back.placed && back.plates.len() == 1);
        for (b, o) in back.objects.iter().zip(&one) {
            let (x, y) = (b.world_bounds(), o.world_bounds());
            for k in 0..3 {
                assert!((x.0[k] - y.0[k]).abs() < 1e-4 && (x.1[k] - y.1[k]).abs() < 1e-4, "{}: {x:?} vs {y:?}", o.name);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A session's folder is offered only once its session is gone: a live
    /// one (its lock held) is left alone, an ended one with nothing in it
    /// goes, the newest backup is offered, and one restored but not yet
    /// backed up again is offered too.
    #[test]
    fn only_a_dead_sessions_backup_is_offered() {
        let root = temp("find");
        let (objects, plates, layout) = scene();
        let on = plate_of(&objects, &layout, plates.len());
        // A live session (this process holds its lock).
        let live = root.join("1-1");
        let _lock = lock_session(&live).unwrap();
        write_backup(&live, &objects, &plates, &on, layout, "live").unwrap();
        // Two dead ones with backups, the second newer; one dead and empty.
        let old = root.join("2-2");
        std::fs::create_dir_all(&old).unwrap();
        write_backup(&old, &objects, &plates, &on, layout, "old").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let new = root.join("3-3");
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join(LOCK), "3").unwrap();
        // Written now (a copy keeps the old file's time).
        std::fs::write(new.join(RESTORED), std::fs::read(old.join(PROJECT)).unwrap()).unwrap();
        let empty_dir = root.join("4-4");
        std::fs::create_dir_all(&empty_dir).unwrap();
        std::fs::write(empty_dir.join(LOCK), "4").unwrap();
        let (found, empty) = find_restore(&root, None);
        let found = found.expect("a backup to offer");
        #[cfg(windows)]
        assert_eq!(found.dir, new, "the newest dead one, not the live one");
        assert_eq!(found.file, new.join(RESTORED));
        assert_eq!(found.side.name, RESTORED.trim_end_matches(".3mf"), "no side file: the file's name");
        assert_eq!(empty, vec![empty_dir.clone()]);
        // Its own folder is never offered.
        let (found, _) = find_restore(&root, Some(&new));
        #[cfg(windows)]
        assert_eq!(found.map(|f| (f.dir, f.side.name)), Some((old.clone(), "old".to_owned())));
        // The project saved: nothing left to offer there.
        remove_project(&old);
        remove_project(&new);
        let (found, empty) = find_restore(&root, None);
        #[cfg(windows)]
        assert!(found.is_none(), "{found:?}");
        assert!(empty.contains(&old) && empty.contains(&new));
        drop(_lock);
        let _ = std::fs::remove_dir_all(&root);
    }
}
