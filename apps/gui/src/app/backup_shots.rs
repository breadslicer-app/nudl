//! `--screenshot <dir> --only backup --open <model>` (issue #87; also
//! `--phone`, `--lang es`): every kind of edit marks the project changed
//! and a save clears it, the backup is written, the session "crashes"
//! beside a newer one whose backup does not open (offered, kept when it
//! fails, offered again, discarded), the real one is offered
//! (`backup-restore.png`), restored and compared with the scene it was;
//! opening a project in place asks (Cancel, Don't save) and adding does
//! not; then the close prompt (`backup-close.png`) answered Cancel, Don't
//! save (also while a save is under way) and Save (with an older save
//! ending first). The run's backups are in `<dir>/backup`. `backup shot:`
//! lines say ok or WRONG.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use nudl_model::Object;
use nudl_model::plates::PlateInfo;

use super::App;

/// What the restore must bring back, and where the crash left it.
struct Expect {
    objects: Vec<Object>,
    plates: Vec<PlateInfo>,
    name: Option<String>,
    crashed: PathBuf,
    /// A newer session's backup that does not open.
    corrupt: PathBuf,
}

thread_local! {
    static EXPECT: RefCell<Option<Expect>> = const { RefCell::new(None) };
    /// How the last close went: 1 closed, 2 stayed.
    static CLOSED: Rc<Cell<u8>> = Rc::new(Cell::new(0));
    /// Polls of the step waiting for something.
    static TRIES: Cell<u32> = const { Cell::new(0) };
    /// A save under way (as Ctrl+S's): what it holds and its token.
    static SAVE: Cell<Option<(super::history::Mark, u64)>> = const { Cell::new(None) };
}

/// Whether to poll again: `waiting` and fewer than 100 polls (20 s) so far.
fn again(waiting: bool) -> bool {
    let n = TRIES.with(|t| t.get());
    let more = waiting && n < 100;
    TRIES.with(|t| t.set(if more { n + 1 } else { 0 }));
    more
}

fn ok(b: bool) -> &'static str {
    if b { "ok" } else { "WRONG" }
}

/// What closing runs once answered.
type Then = Box<dyn FnOnce()>;

/// Closing that only says how it went (the run goes on).
fn close_probe() -> (Then, Then) {
    let flag = CLOSED.with(Rc::clone);
    flag.set(0);
    let f2 = Rc::clone(&flag);
    (Box::new(move || flag.set(1)), Box::new(move || f2.set(2)))
}

fn closed() -> u8 {
    CLOSED.with(|c| c.get())
}

impl App {
    fn shot_mark_saved(&self) {
        let mut st = self.st.borrow_mut();
        let at = st.history.mark();
        st.history.saved(at);
    }

    /// Each kind of edit, from unchanged: the project has changes after it.
    fn backup_shot_edits(self: &Rc<Self>) -> Vec<String> {
        let mut out = Vec::new();
        let mut check = |name: &str, edit: &dyn Fn(&Rc<App>)| {
            self.shot_mark_saved();
            let before = self.project_changed();
            edit(self);
            out.push(format!("{name} {}", ok(!before && self.project_changed())));
        };
        check("add", &|app| {
            app.select(Some(0));
            app.duplicate_selected();
        });
        check("delete", &|app| {
            let last = app.st.borrow().objects.len() - 1;
            app.select(Some(last));
            app.delete_selected();
        });
        check("move", &|app| {
            app.select(Some(0));
            app.transform_edited("x", 33.0);
        });
        check("rotate", &|app| app.transform_edited("rz", 30.0));
        check("scale", &|app| app.transform_edited("scale", 110.0));
        check("settings", &|app| app.option_edited("sparse_infill_density", "33%"));
        check("object settings", &|app| app.object_setting_edited("layer_height", "0.16"));
        check("layer profile", &|app| app.layer_profile_adaptive(0.5));
        check("painting", &|app| {
            app.paint_shots_begin(false);
            app.paint_script();
        });
        // A later change of the same painting session (no step of its own).
        check("painting again", &|app| app.paint_clear());
        self.paint_leave();
        out
    }

    pub(super) fn backup_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        let phone = self.ui.get_phone();
        let prefix = if phone { "phone-backup" } else { "backup" };
        let dir = self.shots.borrow().as_ref().map(|s| s.dir.clone()).unwrap_or_default();
        let mut wait = Duration::from_millis(500);
        let busy = {
            let st = self.st.borrow();
            st.arranging || !st.loads.idle()
        };
        match step {
            0 => {
                if busy || self.st.borrow().objects.is_empty() {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                // A model imported has changes; a project opened in place none.
                let first = self.st.borrow().project.clone().unwrap_or_default();
                eprintln!("[nudl-gui] backup shot: opened {first}, changes {}", if self.project_changed() { "yes" } else { "no" });
                let edits = self.backup_shot_edits();
                eprintln!("[nudl-gui] backup shot: changes after each edit: {}", edits.join(", "));
            }
            1 => {
                // The copy's arrange is over (an undo waits for it).
                if again(busy) {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                // Undo back to the save: unchanged; redo: changed.
                self.shot_mark_saved();
                self.select(Some(0));
                self.transform_edited("x", 50.0);
                let edited = self.project_changed();
                self.scene_undo(false);
                let undone = !self.project_changed();
                self.scene_undo(true);
                let redone = self.project_changed();
                eprintln!("[nudl-gui] backup shot: edit {}, undone to the save unchanged {}, redone {}", ok(edited), ok(undone), ok(redone));
                // A save through the app's own path clears it.
                let objects = self.st.borrow().objects.clone();
                self.write_project(objects, dir.join("saved.3mf"));
            }
            2 => {
                // Saving: its answer is still on its way.
                if again(self.project_changed()) {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                eprintln!("[nudl-gui] backup shot: saved, unchanged {}", ok(!self.project_changed()));
                self.select(Some(0));
                self.transform_edited("x", 40.0);
                self.backup_now();
                eprintln!("[nudl-gui] backup shot: a backup under way {}", ok(self.backup_writing()));
            }
            3 => {
                if again(self.backup_writing()) {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                let own = self.backup_dir();
                let written = own.as_ref().is_some_and(|d| d.join("project.3mf").is_file());
                let needs = {
                    let st = self.st.borrow();
                    st.history.needs_backup(st.objects.is_empty())
                };
                eprintln!("[nudl-gui] backup shot: written {} ({}), nothing more to back up {}", ok(written), own.as_ref().map_or_else(String::new, |d| d.display().to_string()), ok(!needs));
                // The crash: the folder left as a killed process leaves it.
                let expect = {
                    let st = self.st.borrow();
                    (st.objects.clone(), st.plates.list.clone(), st.project.clone())
                };
                let Some(crashed) = self.backup_shot_crash() else {
                    eprintln!("[nudl-gui] backup shot: crash WRONG (no folder)");
                    let _ = slint::quit_event_loop();
                    return;
                };
                // And a newer one whose project does not open.
                let corrupt = crashed.with_file_name("1-corrupt");
                let _ = std::fs::create_dir_all(&corrupt);
                let _ = std::fs::write(corrupt.join("project.3mf"), b"not a 3MF");
                let _ = std::fs::write(corrupt.join("backup.json"), r#"{"name":"corrupt"}"#);
                EXPECT.with(|e| *e.borrow_mut() = Some(Expect { objects: expect.0, plates: expect.1, name: expect.2, crashed, corrupt }));
                // A new start: an empty plate, then the check at start.
                {
                    let mut st = self.st.borrow_mut();
                    st.objects.clear();
                    st.world.clear();
                    st.selection.clear();
                    st.plates = super::plates::Plates::new();
                    st.project = None;
                }
                self.forget_scene_history();
                self.plate_changed();
                self.restore_check();
                wait = Duration::from_millis(300);
            }
            4 => {
                // The newest, the one that does not open: restored.
                let offered = self.ui.get_restore_name().to_string();
                self.restore_answer(true);
                let kept = EXPECT.with(|e| e.borrow().as_ref().is_some_and(|x| x.corrupt.join("project.3mf").is_file()));
                eprintln!("[nudl-gui] backup shot: offered the newest {}, kept until it lands {}", ok(offered == "corrupt"), ok(kept && self.backup_shot_restoring()));
            }
            5 => {
                if again(busy || self.backup_shot_restoring()) {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                let corrupt = EXPECT.with(|e| e.borrow().as_ref().map(|x| x.corrupt.clone())).unwrap_or_default();
                let told = self.notices.borrow().history().any(|n| n.title() == super::backup::restore_failed_text());
                eprintln!(
                    "[nudl-gui] backup shot: a restore that does not open keeps its backup {}, told {}, plate empty {}",
                    ok(corrupt.join("project.3mf").is_file()),
                    ok(told),
                    ok(self.st.borrow().objects.is_empty())
                );
                // Offered again; discarded; then the real one.
                self.restore_check();
                let again_offered = self.ui.get_restore_name() == "corrupt" && self.backup_shot_asking().1;
                self.restore_answer(false);
                eprintln!("[nudl-gui] backup shot: offered again {}, discarded {}", ok(again_offered), ok(!corrupt.exists()));
                self.restore_check();
                wait = Duration::from_millis(800);
            }
            6 => {
                save(&format!("{prefix}-restore.png"));
                eprintln!("[nudl-gui] backup shot: restore prompt up {}", ok(self.backup_shot_asking().1));
                self.restore_answer(true);
                wait = Duration::from_millis(300);
            }
            7 => {
                if again(busy || self.st.borrow().objects.is_empty()) {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                let Some(expect) = EXPECT.with(|e| e.borrow_mut().take()) else { return };
                let (same, why) = self.backup_shot_same(&expect);
                eprintln!(
                    "[nudl-gui] backup shot: restored the same scene {}{why}, as a project with changes {}, crashed folder gone {}",
                    ok(same),
                    ok(self.project_changed()),
                    ok(!expect.crashed.exists())
                );
            }
            8 => {
                if again(self.backup_writing()) {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                let own = self.backup_dir().unwrap_or_default();
                let backup = own.join("project.3mf");
                let replaced = backup.is_file() && !own.join("restore.3mf").exists();
                eprintln!("[nudl-gui] backup shot: restored, backed up again {}", ok(replaced));
                // Opening a project in place of one with changes asks first.
                let n = self.st.borrow().objects.len();
                self.open_many(vec![dir.join("saved.3mf")], true);
                let asked = self.backup_shot_asking().0;
                self.close_answer(2);
                let kept = self.st.borrow().loads.idle() && self.st.borrow().objects.len() == n && backup.is_file();
                eprintln!("[nudl-gui] backup shot: open in place asks {}, Cancel keeps the plate and its backup {}", ok(asked), ok(kept));
                // Adding a model is no replace: not asked.
                self.open_many(vec![dir.join("saved.3mf")], false);
                eprintln!("[nudl-gui] backup shot: adding does not ask {}", ok(!self.backup_shot_asking().0 && !self.st.borrow().loads.idle()));
            }
            9 => {
                if again(busy) {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                let added = self.st.borrow().objects.len();
                self.open_many(vec![dir.join("saved.3mf")], true);
                let asked = self.backup_shot_asking().0;
                self.close_answer(1);
                let gone = self.backup_dir().is_some_and(|d| !d.join("project.3mf").exists());
                eprintln!("[nudl-gui] backup shot: asked again ({added} objects) {}, Don't save drops the old backup at once {}", ok(asked), ok(gone));
            }
            10 => {
                if again(busy || self.st.borrow().objects.len() != 1) {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                eprintln!("[nudl-gui] backup shot: the project opened in its place, unchanged {}", ok(!self.project_changed()));
                self.select(Some(0));
                self.transform_edited("x", 60.0);
                let (then, cancelled) = close_probe();
                self.confirm_close(then, cancelled);
                wait = Duration::from_millis(800);
            }
            11 => {
                save(&format!("{prefix}-close.png"));
                let up = self.backup_shot_asking().0;
                self.close_answer(2);
                eprintln!("[nudl-gui] backup shot: close prompt up {}, Cancel stays {}", ok(up), ok(closed() == 2));
                self.backup_now();
                let (then, cancelled) = close_probe();
                self.confirm_close(then, cancelled);
                let own = self.backup_dir();
                self.close_answer(1);
                let gone = own.as_ref().is_some_and(|d| !d.exists());
                eprintln!("[nudl-gui] backup shot: Don't save closes {}, backup removed {}", ok(closed() == 1), ok(gone));
                // Unchanged: closes without asking.
                self.backup_resume();
                self.shot_mark_saved();
                let (then, cancelled) = close_probe();
                self.confirm_close(then, cancelled);
                eprintln!("[nudl-gui] backup shot: unchanged closes without asking {}", ok(closed() == 1 && !self.backup_shot_asking().0));
                // Don't save while a save (Ctrl+S) is under way: closes once it is done.
                self.backup_resume();
                self.transform_edited("x", 70.0);
                let (at, token) = (self.st.borrow().history.mark(), self.save_begin());
                let (then, cancelled) = close_probe();
                self.confirm_close(then, cancelled);
                self.close_answer(1);
                let waits = closed() == 0 && self.backup_shot_asking().2;
                self.project_saved(at, token);
                eprintln!("[nudl-gui] backup shot: Don't save waits for a save under way {}, then closes {}", ok(waits), ok(closed() == 1));
                // A save (Ctrl+S), an edit after it, then the prompt's Save:
                // the first save's end neither closes nor drops the backup.
                self.backup_resume();
                self.transform_edited("x", 80.0);
                let first = (self.st.borrow().history.mark(), self.save_begin());
                SAVE.with(|s| s.set(Some(first)));
                self.transform_edited("x", 90.0);
                self.backup_now();
            }
            12 => {
                if again(self.backup_writing()) {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                let backup = self.backup_dir().map(|d| d.join("project.3mf")).unwrap_or_default();
                let (then, cancelled) = close_probe();
                self.confirm_close(then, cancelled);
                self.backup_shot_save_close(dir.join("close-saved.3mf"));
                if let Some((at, token)) = SAVE.with(Cell::take) {
                    self.project_saved(at, token);
                }
                eprintln!(
                    "[nudl-gui] backup shot: an older save ends: still open {}, changes kept {}, backup kept {}",
                    ok(closed() == 0),
                    ok(self.project_changed()),
                    ok(backup.is_file())
                );
            }
            13 => {
                if again(closed() == 0) {
                    self.next_shot(Duration::from_millis(200));
                    return;
                }
                eprintln!(
                    "[nudl-gui] backup shot: Save saved and closed {}, unchanged {}, backup removed {}",
                    ok(closed() == 1 && dir.join("close-saved.3mf").is_file()),
                    ok(!self.project_changed()),
                    ok(self.backup_dir().is_none())
                );
                let _ = slint::quit_event_loop();
                return;
            }
            _ => {
                let _ = slint::quit_event_loop();
                return;
            }
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
        }
        self.next_shot(wait);
    }

    /// Whether the plate is the scene `expect` holds, and if not, why.
    fn backup_shot_same(&self, expect: &Expect) -> (bool, String) {
        let st = self.st.borrow();
        let mut why = Vec::new();
        if st.objects.len() != expect.objects.len() {
            why.push(format!("{} objects, not {}", st.objects.len(), expect.objects.len()));
        }
        for (b, o) in st.objects.iter().zip(&expect.objects) {
            let (x, y) = (b.world_bounds(), o.world_bounds());
            let near = (0..3).all(|k| (x.0[k] - y.0[k]).abs() < 1e-3 && (x.1[k] - y.1[k]).abs() < 1e-3);
            let checks = [
                ("name", b.name == o.name),
                ("place", near),
                ("faces", b.mesh.faces().len() == o.mesh.faces().len()),
                ("settings", b.settings == o.settings),
                ("ranges", b.layer_ranges == o.layer_ranges),
                ("layer profile", b.layer_height_profile == o.layer_height_profile),
                ("paint", b.support_paint.strings() == o.support_paint.strings()),
                ("volumes", b.volumes.len() == o.volumes.len()),
                ("filaments", b.slots() == o.slots()),
            ];
            for (what, same) in checks {
                if !same {
                    why.push(format!("{}: {what}", o.name));
                }
            }
            if !near || b.layer_height_profile != o.layer_height_profile {
                let place = (0..3).map(|k| (x.0[k] - y.0[k]).abs().max((x.1[k] - y.1[k]).abs())).fold(0.0, f64::max);
                let prof = b.layer_height_profile.iter().zip(o.layer_height_profile.iter()).map(|(p, q)| (p - q).abs()).fold(0.0, f64::max);
                why.push(format!("off by {place:e} mm, profile {prof:e} mm; placement {:?} vs {:?}", b.placement, o.placement));
            }
        }
        let names = |p: &[PlateInfo]| p.iter().map(|p| (p.name.clone(), p.locked)).collect::<Vec<_>>();
        if names(&st.plates.list) != names(&expect.plates) {
            why.push("plates".into());
        }
        if st.project != expect.name {
            why.push(format!("name {:?}, not {:?}", st.project, expect.name));
        }
        (why.is_empty(), if why.is_empty() { String::new() } else { format!(" ({})", why.join("; ")) })
    }
}
