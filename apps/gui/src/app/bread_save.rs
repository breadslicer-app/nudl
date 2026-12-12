//! Saving the project as a `.bread` file (`nudl_model::bread::save_bread`).
//!
//! A project opened from a `.bread` file saves back into it ("Save", no
//! dialog on the desktop): what other programs keep there stays as it was,
//! and nudl's edits go to the chunks that hold them. "Save as…" offers
//! `.bread` beside 3MF; a project from elsewhere saved as `.bread` is a new
//! file of nudl's data. The phone saves to its projects folder and shares
//! the file, as it does a 3MF. After a save the objects (and the undo
//! steps) point at the file written, so the next save starts from it.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use nudl_model::Object;
use nudl_model::bread::{BreadOrigin, BreadSaveError, Relinker, SaveInput, SaveNote, SavedBread, save_bread};
use slint::ComponentHandle as _;

use super::{App, with_app};
use crate::i18n::{fill, tr};
use crate::notices::Level;

impl App {
    /// "Save" for a project opened from a `.bread` file: back into it.
    /// Its save's token, if one began.
    pub(super) fn save_project_here(&self) -> Option<u64> {
        let (objects, path) = {
            let st = self.st.borrow();
            let path = st.bread.as_ref().and_then(|o| o.path.clone())?;
            if st.objects.is_empty() {
                return None;
            }
            (st.objects.clone(), path)
        };
        Some(self.write_bread(objects, path))
    }

    /// The screenshot run's check (`--only plates`): the plates saved as a
    /// `.bread` file at `path` through the app's own steps and read back;
    /// then the first object moved 5 mm and saved back into it, and read
    /// back again. Logs whether nudl gets its plates and places back.
    pub(super) fn shot_save_bread(&self, path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        for round in 0..2 {
            if round == 1 {
                self.checkpoint();
                let mut st = self.st.borrow_mut();
                st.objects[0].placement.position[0] += 5.0;
                st.world[0] = Arc::new(st.objects[0].world_mesh());
            }
            let (objects, plates, from, layout) = {
                let st = self.st.borrow();
                (st.objects.clone(), st.plates.list.clone(), st.bread.clone(), st.layout())
            };
            let t = Instant::now();
            let at = self.st.borrow().history.mark();
            let token = self.save_begin();
            let res = save_bread(&SaveInput { objects: &objects, plates: &plates, origin: from.as_ref() }, path);
            let took = t.elapsed().as_secs_f64() * 1000.0;
            let ok = res.is_ok();
            self.bread_saved(&objects, from.as_ref(), path.to_path_buf(), res, took, (at, token));
            let back = ok.then(|| nudl_model::plates::load_project(path, &layout).ok()).flatten();
            let same = back.as_ref().is_some_and(|b| {
                b.placed
                    && b.plates == plates
                    && b.objects.len() == objects.len()
                    && b.objects.iter().zip(&objects).all(|(x, y)| {
                        let (a, c) = (x.world_bounds(), y.world_bounds());
                        (0..3).all(|k| (a.0[k] - c.0[k]).abs() < 1e-3 && (a.1[k] - c.1[k]).abs() < 1e-3)
                    })
            });
            eprintln!(
                "[nudl-gui] plates: .bread {} in {took:.0} ms, read back: {}",
                if round == 0 { "saved" } else { "saved back after a move" },
                if same { "same plates, names and places" } else { "DIFFERS" }
            );
        }
    }

    /// Writes the project as a `.bread` file at `path` in the background,
    /// from the file it came from when it came from one, and says how it
    /// went.
    /// Its save's token ([`App::save_begin`]).
    pub(super) fn write_bread(&self, objects: Vec<Object>, path: PathBuf) -> u64 {
        let (plates, from, at) = {
            let st = self.st.borrow();
            (st.plates.list.clone(), st.bread.clone(), st.history.mark())
        };
        let token = self.save_begin();
        std::thread::spawn(move || {
            let t = Instant::now();
            let input = SaveInput { objects: &objects, plates: &plates, origin: from.as_ref() };
            let res = save_bread(&input, &path);
            let took = t.elapsed().as_secs_f64() * 1000.0;
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| app.bread_saved(&objects, from.as_ref(), path, res, took, (at, token)));
            });
        });
        token
    }

    /// A `.bread` save ended; `at`: the project it holds.
    fn bread_saved(
        &self,
        objects: &[Object],
        from: Option<&Arc<BreadOrigin>>,
        path: PathBuf,
        res: Result<SavedBread, BreadSaveError>,
        took: f64,
        (at, token): (super::history::Mark, u64),
    ) {
        let saved = match res {
            Ok(saved) => saved,
            Err(e) => {
                self.save_failed(token);
                eprintln!("[nudl-gui] .bread not saved: {e}");
                let (text, details) = save_error_text(&e);
                let title = format!("{}{text}", self.ui.global::<crate::Strings>().get_project_not_saved());
                self.notify_with(Level::Error, &title, details);
                return;
            }
        };
        eprintln!("[nudl-gui] project saved: {} ({} bytes) in {took:.0} ms", path.display(), saved.bytes.len());
        for note in &saved.notes {
            let (key, one, many, name) = save_note_text(note);
            self.gather(key, Level::Warning, (one, many), name.to_owned());
        }
        // The file written is the project's now: its objects, and those of
        // the undo steps, point at it.
        let origin = Arc::new(BreadOrigin { path: Some(path.clone()), bytes: saved.bytes.clone() });
        let relinker = Relinker::new(from, objects, &saved, &origin);
        {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            if !relinker.relink_saved(&mut st.objects) {
                for o in &mut st.objects {
                    relinker.relink(o);
                }
            }
            for o in st.history.objects_mut() {
                relinker.relink(o);
            }
            if let Some(p) = st.pending.as_mut() {
                for o in &mut p.objects {
                    relinker.relink(o);
                }
            }
            st.bread = Some(origin);
        }
        self.show_bread_origin(false);
        self.project_saved(at, token);
        self.note_recent(&path);
        // No file dialog on Android: the file is shared from the app's folder.
        #[cfg(target_os = "android")]
        if let Some(note) = crate::platform::share_package(&saved.bytes, path.file_name().and_then(|n| n.to_str()).unwrap_or("project.bread")) {
            self.tell_saved(note);
            return;
        }
        self.tell_saved(Ok(fill(tr("Project saved to {}"), &[&path.display()])));
    }

    /// What the save panel says about `.bread`: whether the project came
    /// from one (Save writes back into it) and what saving does.
    /// `opened`: a project was just opened, which also picks the format the
    /// panel offers first.
    pub(super) fn show_bread_origin(&self, opened: bool) {
        let name = {
            let st = self.st.borrow();
            st.bread.as_ref().and_then(|o| o.path.as_ref()).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned())
        };
        let project = self.ui.global::<crate::ui::Project>();
        if opened {
            project.set_as_bread(name.is_some());
        }
        // The phone has no file to save over: it shares a copy.
        project.set_from_bread(name.is_some() && !cfg!(target_os = "android"));
        let note = match &name {
            Some(n) => fill(tr("Saves {} with your changes, keeping what other programs keep in it."), &[n]),
            None => tr("A new .bread file with nudl's data: Breadslicer and other programs open its models.").to_owned(),
        };
        project.set_bread_note(note.into());
    }
}

/// A failed save's text (after "Could not save the project: ") and its
/// detail lines.
fn save_error_text(e: &BreadSaveError) -> (String, Vec<String>) {
    match e {
        BreadSaveError::ChangedOnDisk => (
            tr("the file changed on disk since nudl opened it (another program saved it?). Save as… keeps both.").to_owned(),
            Vec::new(),
        ),
        BreadSaveError::NegativeVolumes(names) => (
            fill(tr("nudl cannot cut negative volumes into a .bread model yet ({}). Save the project as 3MF."), &[&names.join(", ")]),
            Vec::new(),
        ),
        BreadSaveError::SharedCopies(names) => (
            fill(
                tr("copies that share one part of the file were moved apart or deleted one by one ({}): the file has one place for them all."),
                &[&names.join(", ")],
            ),
            Vec::new(),
        ),
        BreadSaveError::MeshChanged(name) => (fill(tr("the mesh of {} changed beyond a move, turn or mirror."), &[name]), Vec::new()),
        BreadSaveError::DraftChunks => (
            tr("the file holds Breadslicer supports from a draft version of .bread, which deleting objects would break. Save as… a 3MF, or open and save the file in Breadslicer first.").to_owned(),
            Vec::new(),
        ),
        BreadSaveError::Violation(v) => (
            tr("saving would change data another program keeps in the file, so nothing was written. This is a bug in nudl: please report it.").to_owned(),
            v.clone(),
        ),
        BreadSaveError::Unreadable(e) => (fill(tr("the .bread file it came from no longer reads ({})."), &[e]), Vec::new()),
        BreadSaveError::Encode(e) | BreadSaveError::Io(e) => (e.clone(), Vec::new()),
    }
}

/// A save note's gathering key, its titles (one, several) and the object.
fn save_note_text(note: &SaveNote) -> (&'static str, &'static str, &'static str, &str) {
    match note {
        SaveNote::PaintOnHollow(n) => (
            "bread-paint-hollow",
            tr("The support paint of 1 hollowed model was not saved: the file paints the hollow, nudl the solid original"),
            tr("The support paint of {} hollowed models was not saved: the file paints the hollow, nudl the solid original"),
            n,
        ),
        SaveNote::RebuiltMesh(n) => (
            "bread-rebuilt",
            tr("The support paint or filaments of 1 model were not saved: its mesh was rebuilt when it opened"),
            tr("The support paint or filaments of {} models were not saved: their meshes were rebuilt when they opened"),
            n,
        ),
        SaveNote::FuzzyPaintNotSaved(n) => (
            "bread-fuzzy-paint",
            tr("The fuzzy skin paint of 1 model was not saved: .bread has no place for it yet (save as a 3MF to keep it)"),
            tr("The fuzzy skin paint of {} models was not saved: .bread has no place for it yet (save as a 3MF to keep it)"),
            n,
        ),
        SaveNote::SharedCopy(n) => (
            "bread-shared-copy",
            tr("1 copy shares a part of the file: it keeps the first copy's paint, volumes and settings"),
            tr("{} copies share a part of the file: they keep the first copy's paint, volumes and settings"),
            n,
        ),
    }
}
