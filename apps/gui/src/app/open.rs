//! Opening files: one or many at once (the picker, a drop, `--open`, the
//! phone's inbox), as Bambu imports them. Every file of a batch loads in
//! parallel on one thread; the batch then lands on the UI thread as one
//! load: one undo step, one arrange of what it brought, the first plate
//! cleared first when it replaces it. Batches land in the order they were
//! asked for, whichever finishes first, so an "Open" then an "Add" never
//! swap (each file racing to the plate on its own, the first one clearing
//! it whenever it came, left a single model of many).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::{App, LoadedProject, Opened, open_file_as, with_app};
use crate::i18n::{fill, tr};
use crate::notices::Level;

/// A batch asked for, waiting for its files or for those asked before it.
pub(super) struct PendingLoad {
    id: u64,
    replace: bool,
    /// Its files go into the recent files once they land (not a backup's).
    note: bool,
    done: Option<(Batch, f64)>,
}

/// The loads in flight, in the order they were asked for.
#[derive(Default)]
pub(super) struct Loads {
    queue: VecDeque<PendingLoad>,
    next: u64,
}

impl Loads {
    /// Whether nothing is loading.
    pub(super) fn idle(&self) -> bool {
        self.queue.is_empty()
    }
}

/// Where a load's objects came from.
#[derive(Debug)]
pub(super) struct Source {
    /// The first file (the one file, mostly).
    pub(super) first: PathBuf,
    /// How many files brought objects.
    pub(super) files: usize,
    /// One of them is a 3MF project.
    pub(super) project_file: bool,
    /// The project's name: the file's stem, or the folder the files share,
    /// or how many files they are.
    pub(super) name: String,
}

/// What the files of a batch opened as.
#[derive(Default)]
pub(super) struct Batch {
    /// Every model's objects, merged (in the order the files were given).
    model: Option<(Source, LoadedProject)>,
    /// A sliced package, opened alone.
    sliced: Option<(PathBuf, Box<crate::sliced::SlicedFile>)>,
    /// What could not be opened, and why.
    errors: Vec<String>,
    /// Sliced packages left out of a batch of models (a sliced file opens
    /// alone).
    left_out: Vec<String>,
    /// The files that came onto the plate, in the order given (the recent
    /// files).
    opened: Vec<PathBuf>,
}

impl Batch {
    /// Gathers what each of `paths` opened as (`opened`, in the same order).
    pub(super) fn gather(paths: &[PathBuf], opened: Vec<Result<Opened, String>>) -> Self {
        let mut batch = Batch::default();
        let mut models: Vec<(&Path, LoadedProject)> = Vec::new();
        for (path, result) in paths.iter().zip(opened) {
            match result {
                Ok(Opened::Model(p)) => models.push((path, *p)),
                // A sliced package opens as it is, alone: with models, it
                // is left out (and told).
                Ok(Opened::Sliced(f)) => {
                    if batch.sliced.is_none() {
                        batch.sliced = Some((path.clone(), f));
                    } else {
                        batch.left_out.push(file_name(path));
                    }
                }
                Err(e) => batch.errors.push(e),
            }
        }
        if !models.is_empty()
            && let Some((path, _)) = batch.sliced.take()
        {
            batch.left_out.push(file_name(&path));
        }
        let files = models.len();
        let mut merged: Option<LoadedProject> = None;
        let mut project_file = false;
        let mut first: Option<PathBuf> = None;
        let model_paths: Vec<PathBuf> = models.iter().map(|(path, _)| path.to_path_buf()).collect();
        for (path, p) in models {
            project_file |= nudl_model::is_project_file(path);
            first.get_or_insert_with(|| path.to_path_buf());
            match &mut merged {
                None => merged = Some(p),
                Some(m) => {
                    m.objects.extend(p.objects);
                    m.world.extend(p.world);
                    m.notes.extend(p.notes);
                    // Several files: each goes where there is room.
                    m.placed = false;
                    m.colours = merge_colours(m.colours.take(), p.colours);
                }
            }
        }
        if files > 1
            && let Some(m) = merged.as_mut()
        {
            // A file's G-code by layer is for its own plate: with other
            // files' objects on it, none applies.
            for p in &mut m.plates {
                p.custom_gcodes = nudl_model::custom_gcode::Info::default();
            }
            if let Some(c) = m.colours.as_mut() {
                c.codes.clear();
            }
        }
        batch.opened = match (&merged, &batch.sliced) {
            (Some(_), _) => model_paths,
            (None, Some((path, _))) => vec![path.clone()],
            (None, None) => Vec::new(),
        };
        if let (Some(m), Some(first)) = (merged, first) {
            let paths_with_objects: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
            let name = project_name(&first, files, &paths_with_objects);
            batch.model = Some((Source { first, files, project_file, name }, m));
        }
        batch
    }
}

/// `open` for `path`, a panic in it (a mesh the loader trips on) becoming
/// that file's error.
fn open_guarded(path: &Path, open: impl FnOnce() -> Result<Opened, String>) -> Result<Opened, String> {
    crate::guard::catch(open).unwrap_or_else(|e| Err(fill(tr("{}: nudl could not read it ({})"), &[&file_name(path), &e])))
}

/// Two files' colours as one: painted if either is; the G-code by layer
/// is the first file's (only a project opened alone keeps its plates).
fn merge_colours(a: Option<nudl_model::filaments::ColourInfo>, b: Option<nudl_model::filaments::ColourInfo>) -> Option<nudl_model::filaments::ColourInfo> {
    match (a, b) {
        (Some(mut a), Some(b)) => {
            a.painted |= b.painted;
            if a.codes.is_empty() {
                a.codes = b.codes;
            }
            Some(a)
        }
        (a, b) => a.or(b),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// The name of what `files` files opened at once make: one file's stem
/// (only its extension dropped: `obj_1_轴.stl_1.stl` is `obj_1_轴.stl_1`),
/// else the folder they all come from, else how many they are.
pub(super) fn project_name(first: &Path, files: usize, paths: &[&Path]) -> String {
    if files <= 1 {
        return first.file_stem().map_or_else(|| file_name(first), |s| s.to_string_lossy().into_owned());
    }
    let folder = first.parent();
    let shared = folder.filter(|f| paths.iter().all(|p| p.parent() == Some(*f)));
    match shared.and_then(Path::file_name) {
        Some(name) => name.to_string_lossy().into_owned(),
        None => fill(tr("{} models"), &[&files]),
    }
}

impl App {
    /// "Open" (`replace`) or "Add" from the file picker: every file picked.
    pub(super) fn pick_model(self: &Rc<Self>, replace: bool) {
        self.open_many(crate::platform::pick_models(), replace);
    }

    /// Loads a model in the background and puts it on the plate when ready:
    /// `replace` clears the plate first, otherwise it is added where there
    /// is room.
    pub(crate) fn open(self: &Rc<Self>, path: PathBuf, replace: bool) {
        self.open_many(vec![path], replace);
    }

    /// Opens `paths` as one batch: presets are imported, the models load in
    /// parallel off the UI thread and land together (`replace`: in place of
    /// the plate), arranged once.
    pub(crate) fn open_many(self: &Rc<Self>, paths: Vec<PathBuf>, replace: bool) {
        self.open_batch(paths, replace, false);
    }

    /// Opens a project's backup in place of the plate, each object where
    /// the backup has it (`backup.rs`, which asked first): its batch.
    pub(super) fn open_backup(self: &Rc<Self>, path: PathBuf) -> u64 {
        self.open_models(vec![path], true, true)
    }

    /// [`open_many`](Self::open_many); `as_saved`: a project comes back
    /// exactly as written (a backup). Models opened in place of the plate,
    /// or a sliced file (which opens alone, in place of the plate), ask
    /// first when the project has changes not saved (`confirm_replace`,
    /// Bambu's `load_project`); models added do not.
    fn open_batch(self: &Rc<Self>, paths: Vec<PathBuf>, replace: bool, as_saved: bool) {
        // Presets, from the picker, a drop, "Abrir con" or "Compartir".
        // Absolute, so files named from the current folder still name it.
        let (profiles, models): (Vec<PathBuf>, Vec<PathBuf>) = paths
            .into_iter()
            .map(|p| std::path::absolute(&p).unwrap_or(p))
            .partition(|p| crate::platform::is_profile_file(p));
        for p in &profiles {
            self.import_profiles(p);
        }
        if models.is_empty() {
            return;
        }
        let replaces = replace || models.iter().all(|p| crate::sliced::is_sliced_name(p));
        if replaces {
            let weak = Rc::downgrade(self);
            self.confirm_replace(
                Box::new(move || {
                    if let Some(app) = weak.upgrade() {
                        app.open_models(models, replace, as_saved);
                    }
                }),
                Box::new(|| {}),
            );
            return;
        }
        self.open_models(models, replace, as_saved);
    }

    /// Loads `models` off the UI thread as one batch, landing in turn: its
    /// id.
    fn open_models(self: &Rc<Self>, models: Vec<PathBuf>, replace: bool, as_saved: bool) -> u64 {
        let center = self.bed_center();
        let layout = self.st.borrow().layout();
        let t = Instant::now();
        let id = {
            let mut st = self.st.borrow_mut();
            st.opened_at.get_or_insert(t);
            let id = st.loads.next;
            st.loads.next += 1;
            st.loads.queue.push_back(PendingLoad { id, replace, note: !as_saved, done: None });
            id
        };
        self.start_busy_changed();
        if models.len() > 1 {
            self.ui.set_hint(fill(tr("Opening {} files…"), &[&models.len()]).into());
        }
        std::thread::spawn(move || {
            use rayon::prelude::*;
            // Whatever happens here, the batch lands (else it would hold every
            // later one in the queue).
            let mut answer = crate::guard::Answer::new(move || {
                let failed = Batch { errors: vec![tr("Opening stopped unexpectedly.").to_owned()], ..Batch::default() };
                let _ = slint::invoke_from_event_loop(move || with_app(|app| app.load_done(id, failed, 0.0)));
            });
            let opened: Vec<Result<Opened, String>> =
                models.par_iter().map(|p| open_guarded(p, || open_file_as(p, &layout, center, as_saved))).collect();
            let batch = Batch::gather(&models, opened);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            answer.disarm();
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| app.load_done(id, batch, ms));
            });
        });
        id
    }

    /// Batch `id` is loaded: it and every batch after it that is ready land,
    /// in the order they were asked for.
    fn load_done(self: &Rc<Self>, id: u64, batch: Batch, ms: f64) {
        {
            let mut st = self.st.borrow_mut();
            if let Some(p) = st.loads.queue.iter_mut().find(|p| p.id == id) {
                p.done = Some((batch, ms));
            }
        }
        loop {
            let ready = {
                let mut st = self.st.borrow_mut();
                if st.loads.queue.front().is_some_and(|p| p.done.is_some()) { st.loads.queue.pop_front() } else { None }
            };
            let Some(PendingLoad { id, replace, note, done: Some((batch, ms)) }) = ready else { break };
            // Newest first: the batch's first file ends first in the list.
            let opened: Vec<PathBuf> = if note { batch.opened.iter().rev().cloned().collect() } else { Vec::new() };
            self.land(batch, replace, ms);
            for path in &opened {
                self.note_recent(path);
            }
            // A restore that did not land keeps its backup (`backup.rs`).
            self.restore_batch_done(id);
        }
        self.start_busy_changed();
    }

    /// Puts a loaded batch on the plate.
    fn land(self: &Rc<Self>, batch: Batch, replace: bool, ms: f64) {
        let Batch { model, sliced, errors, left_out, .. } = batch;
        if model.is_some() || sliced.is_some() {
            self.ui.set_hint(slint::SharedString::new());
        }
        match (model, sliced) {
            (Some((source, project)), _) => self.objects_loaded(&source, project, replace, ms),
            (None, Some((path, file))) => self.sliced_loaded(&path, *file, ms),
            (None, None) => {
                self.ui.set_hint(slint::SharedString::new());
                if self.st.borrow().loads.idle() {
                    self.st.borrow_mut().opened_at = None;
                }
            }
        }
        // One notice for what could not open, its details saying why.
        for e in errors {
            self.gather("open-failed", Level::Error, (tr("Could not open 1 file"), tr("Could not open {} files")), e);
        }
        for name in left_out {
            self.gather(
                "sliced-alone",
                Level::Warning,
                (tr("1 sliced file left out: a sliced file opens alone"), tr("{} sliced files left out: a sliced file opens alone")),
                name,
            );
        }
    }

    /// Files dropped on the window: winit hands them one event each, all in
    /// the same turn of the event loop; they open as one batch once the
    /// drop is over.
    pub(super) fn dropped(self: &Rc<Self>, path: PathBuf) {
        let first = {
            let mut dropped = self.dropped.borrow_mut();
            dropped.push(path);
            dropped.len() == 1
        };
        if first {
            let weak = Rc::downgrade(self);
            slint::Timer::single_shot(Duration::from_millis(30), move || {
                if let Some(app) = weak.upgrade() {
                    let paths = std::mem::take(&mut *app.dropped.borrow_mut());
                    app.open_many(paths, false);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::open_file;

    /// A binary STL of a cube of `size` mm.
    fn cube_stl(path: &Path, size: f32) {
        let mesh = crate::geometry::cuboid([0.0; 3], [f64::from(size); 3]);
        let mut bytes = vec![0u8; 80];
        bytes.extend((mesh.faces().len() as u32).to_le_bytes());
        for f in mesh.faces() {
            bytes.extend([0u8; 12]);
            for &v in &f.vertices {
                for c in mesh.vertices[usize::from(v)].as_array() {
                    bytes.extend(c.to_le_bytes());
                }
            }
            bytes.extend([0u8; 2]);
        }
        std::fs::write(path, bytes).expect("write");
    }

    /// Several files opened at once: every one's objects arrive in one
    /// batch, in the order given, named after their files (only the
    /// extension dropped, whatever the script), and the project is named
    /// after their folder.
    #[test]
    fn several_files_open_together_with_their_names() {
        let dir = std::env::temp_dir().join(format!("nudl-open-many-{}", std::process::id()));
        let folder = dir.join("仿真羽毛扇子_stls");
        std::fs::create_dir_all(&folder).unwrap();
        let names = ["obj_1_轴.stl_1.stl", "obj_14_短轴.stl", "obj_4_1.stl"];
        let paths: Vec<PathBuf> = names.iter().map(|n| folder.join(n)).collect();
        for (k, p) in paths.iter().enumerate() {
            cube_stl(p, 10.0 + k as f32);
        }
        let layout = nudl_model::plates::PlateLayout::new([0.0, 0.0], [256.0, 256.0]);
        let opened: Vec<Result<Opened, String>> = paths.iter().map(|p| open_file(p, &layout, [128.0, 128.0])).collect();
        let batch = Batch::gather(&paths, opened);
        let (source, project) = batch.model.expect("models");
        assert!(batch.errors.is_empty() && batch.left_out.is_empty(), "{:?}", batch.errors);
        assert_eq!(source.files, 3);
        assert!(!project.placed, "several files are arranged");
        let got: Vec<&str> = project.objects.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(got, ["obj_1_轴.stl_1", "obj_14_短轴", "obj_4_1"]);
        assert_eq!(project.world.len(), 3);
        assert_eq!(source.name, "仿真羽毛扇子_stls");
        assert_eq!(batch.opened, paths, "every file that brought objects is a recent file, in order");
        // One file: its stem.
        let one = Batch::gather(&paths[..1], vec![open_file(&paths[0], &layout, [128.0, 128.0])]);
        assert_eq!(one.model.expect("model").0.name, "obj_1_轴.stl_1");
        // A file that cannot open is told; the others still come.
        let missing = folder.join("missing.stl");
        let with_missing = vec![paths[0].clone(), missing.clone()];
        let opened = with_missing.iter().map(|p| open_file(p, &layout, [128.0, 128.0])).collect();
        let b = Batch::gather(&with_missing, opened);
        assert_eq!(b.opened, [paths[0].clone()], "a file that did not open is no recent file");
        assert_eq!(b.model.expect("model").1.objects.len(), 1);
        assert_eq!(b.errors.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file whose loader panics is that file's error; the others land.
    #[test]
    fn a_panicking_loader_is_one_files_error() {
        let layout = nudl_model::plates::PlateLayout::new([0.0, 0.0], [256.0, 256.0]);
        let dir = std::env::temp_dir().join(format!("nudl-open-panic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.stl");
        cube_stl(&good, 10.0);
        let bad = dir.join("bad.stl");
        let paths = vec![good.clone(), bad.clone()];
        let opened: Vec<Result<Opened, String>> = paths
            .iter()
            .map(|p| open_guarded(p, || if p == &bad { panic!("index out of bounds") } else { open_file(p, &layout, [128.0, 128.0]) }))
            .collect();
        let batch = Batch::gather(&paths, opened);
        assert_eq!(batch.model.expect("the good one").1.objects.len(), 1);
        assert_eq!(batch.errors.len(), 1);
        assert!(batch.errors[0].contains("bad.stl") && batch.errors[0].contains("index out of bounds"), "{:?}", batch.errors);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Several 3MFs opened at once: what each asks for is told (the second
    /// file's painted colours and pauses were lost).
    #[test]
    fn several_projects_tell_what_each_asks_for() {
        use nudl_model::filaments::ColourInfo;
        let pause = nudl_model::custom_gcode::Info {
            mode: nudl_model::custom_gcode::Mode::SingleExtruder,
            items: vec![nudl_model::custom_gcode::Item { print_z: 2.0, ..Default::default() }],
        };
        let a = ColourInfo { codes: Vec::new(), painted: false };
        let b = ColourInfo { codes: vec![(1, pause)], painted: true };
        let m = merge_colours(Some(a.clone()), Some(b)).unwrap();
        assert!(m.painted);
        assert_eq!(m.codes.len(), 1);
        assert_eq!(merge_colours(None, Some(a.clone())), Some(a.clone()));
        assert_eq!(merge_colours(Some(a.clone()), None), Some(a));
    }

    #[test]
    fn files_from_several_folders_are_counted() {
        let a = Path::new("a/x.stl");
        let b = Path::new("b/y.stl");
        assert_eq!(project_name(a, 2, &[a, b]), "2 models");
        assert_eq!(project_name(a, 1, &[a]), "x");
    }
}
