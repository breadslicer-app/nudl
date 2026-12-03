//! The start dialog: what nudl offers when it opens with no file to open.
//! Reopen the last file, open a recent one, open a project, import a model,
//! or start an empty plate. Breadslicer's `start_dialog.rs` (#381, #397),
//! ported:
//!
//! - it shows once the backup question (#87, `backup.rs`) has been
//!   answered and the window is up, when the scene is empty: a file given
//!   at launch, a link downloading, a backup restoring hold it until they
//!   land, and it shows if they leave the scene empty (they failed). Whether
//!   the recent files are still there, and their pictures, are read on a
//!   worker after that, so the launch does not wait for a slow or missing
//!   drive;
//! - it comes back whenever the scene goes from something to nothing,
//!   whichever way (Delete, Delete all, a plate deleted, an undo or redo,
//!   a sliced file left with nothing): `start_scene_changed`, called where
//!   the window learns whether it has a model. Never while a job, a
//!   download or a question runs: it waits for them (`start_settle`, again
//!   every 300 ms meanwhile) and shows if the scene is still empty;
//! - nudl's own rule, not Breadslicer's (Damian's): it is modal. Escape, a
//!   click outside and the phone's back button leave it up; only what is in
//!   it closes it (a file opened, the empty plate, its ×). Files dropped on
//!   the window open as on the plate (winit's drop never reaches the layer);
//! - the dialog itself (`ui/start.slint`) hides while a file loads and
//!   closes once the plate holds objects again, whichever way they got
//!   there.
//!
//! The list is `recent.rs`'s, kept in `state.json` (`state::Saved`).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use slint::{ComponentHandle as _, Image, ModelRc, SharedPixelBuffer, VecModel};

use super::{App, with_app};
use crate::recent::{self, RecentFile};
use crate::ui::{RecentFileRow, Start, StartOpen};

/// What runs that the start dialog must not cover: it waits for them. A
/// file loading (given at launch, the phone's inbox, a backup restoring)
/// and a MakerWorld link downloading (the phone's link arrives by the inbox
/// poll, before the backup check) are among them: they may bring a model.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Jobs {
    pub(crate) arranging: bool,
    pub(crate) filling: bool,
    pub(crate) packing: bool,
    pub(crate) loading: bool,
    pub(crate) exporting_all: bool,
    pub(crate) saving: bool,
    /// A MakerWorld link's model downloading (`link.rs`).
    pub(crate) downloading: bool,
}

impl Jobs {
    pub(crate) fn any(self) -> bool {
        let Self { arranging, filling, packing, loading, exporting_all, saving, downloading } = self;
        arranging || filling || packing || loading || exporting_all || saving || downloading
    }
}

/// Whether the dialog is wanted once the scene went from `had` (a model or
/// a sliced file on it) to `has`: a scene that empties wants it, one that
/// holds something never does, an empty one stays as it was (the launch's,
/// or the empty plate the person chose).
pub(crate) fn wanted_after(wanted: bool, had: bool, has: bool) -> bool {
    if has { false } else { had || wanted }
}

/// Whether the dialog goes up now: wanted, the scene empty, "Don't show at
/// startup" not ticked, and nothing it must not cover (a job, a download,
/// a question).
pub(crate) fn shows_now(wanted: bool, scene_empty: bool, show_at_startup: bool, jobs: Jobs, question_open: bool) -> bool {
    wanted && scene_empty && show_at_startup && !jobs.any() && !question_open
}

/// How often a wanted dialog that waits for a job or a question looks
/// again.
const SETTLE_EVERY: std::time::Duration = std::time::Duration::from_millis(300);

/// The largest picture read, a side in pixels (Bambu's `plate_1.png` and
/// the `.bread` spec's limit).
const MAX_THUMBNAIL_SIDE: u32 = 512;
/// The most a picture's PNG may take in a 3MF.
const MAX_THUMBNAIL_BYTES: u64 = 4 << 20;

/// A picture decoded: width, height, RGBA.
type Pixels = (u32, u32, Vec<u8>);

/// What the worker found for 1 recent file.
#[derive(Debug)]
struct Scan {
    path: PathBuf,
    missing: bool,
    thumbnail: Option<Pixels>,
}

/// What the dialog knows of 1 recent file once the worker has looked.
struct Seen {
    path: PathBuf,
    missing: bool,
    thumbnail: Option<Image>,
}

/// The start dialog's side of the app.
#[derive(Default)]
pub(super) struct StartDialog {
    /// What the worker found; empty until it reports.
    seen: Vec<Seen>,
    /// The files of the list as shown, in its order.
    shown: Vec<PathBuf>,
    /// The backup question was answered (or there was none): the dialog
    /// may show from now on.
    launched: bool,
    /// It should go up as soon as nothing holds it (the launch, the scene
    /// emptied); cleared when it shows or the scene holds something.
    wanted: bool,
    /// The scene held a model or a sliced file when last seen.
    had_scene: bool,
    /// Looks again while a wanted dialog waits ([`SETTLE_EVERY`]).
    settle_timer: slint::Timer,
    /// Opens and saves are not noted (an `--export` run).
    no_notes: bool,
    /// The folder written `~` (the screenshot run's own).
    home: Option<PathBuf>,
    /// Never offered on its own (a screenshot run other than
    /// `--only start`: its script must not be covered).
    off: bool,
}

impl App {
    /// Wires the dialog and Settings' switch; `notes`: opens and saves go
    /// into the list (not in an `--export` run); `off`: it is never offered
    /// on its own (screenshot runs but its own).
    pub(super) fn start_install(self: &Rc<Self>, notes: bool, off: bool) {
        {
            let mut s = self.start.borrow_mut();
            s.no_notes = !notes;
            s.off = off;
            s.home = recent::home_dir();
        }
        let g = self.ui.global::<Start>();
        g.set_version(format!("v{}", env!("CARGO_PKG_VERSION")).into());
        g.set_show_at_startup(self.st.borrow().saved.start_dialog);
        macro_rules! on {
            ($on:ident, |$app:ident $(, $arg:ident : $ty:ty)*| $body:expr) => {{
                let weak = Rc::downgrade(self);
                g.$on(move |$($arg: $ty),*| {
                    if let Some($app) = weak.upgrade() {
                        $body
                    }
                });
            }};
        }
        on!(on_open_recent, |app, row: i32| app.start_open_row(row));
        on!(on_reopen_last, |app| app.start_open_row(0));
        on!(on_remove_recent, |app, row: i32| app.start_remove_row(row));
        on!(on_show_in_folder, |app, row: i32| app.start_show_row_in_folder(row));
        on!(on_open_file, |app, kind: StartOpen| app.start_open_file(kind));
        on!(on_dont_show_changed, |app, dont_show: bool| app.set_start_dialog(!dont_show));
        on!(on_show_at_startup_toggled, |app, on: bool| app.set_start_dialog(on));
    }

    /// The backup question was answered (a restore under way, if any), or
    /// there was none to ask: the dialog shows once nothing holds it, if the
    /// scene is still empty then.
    pub(super) fn start_at_launch(&self) {
        {
            let mut s = self.start.borrow_mut();
            if s.off || s.launched {
                return;
            }
            s.launched = true;
            s.wanted = true;
        }
        self.start_settle();
    }

    /// The window learned whether the scene holds something (`has`: objects
    /// or a sliced file; `refresh_scene`, which every change of the plate
    /// goes through): emptied, the dialog is wanted again.
    pub(super) fn start_scene_changed(&self, has: bool) {
        // Something on it, however it came: the dialog ends (Slint's
        // `changed has-model` does too, but misses an empty scene filled
        // again before it looks).
        if has && self.start_open() {
            self.ui.global::<Start>().set_open(false);
        }
        let changed = {
            let mut s = self.start.borrow_mut();
            let wanted = wanted_after(s.wanted, s.had_scene, has);
            let changed = wanted != s.wanted || s.had_scene != has;
            s.wanted = wanted;
            s.had_scene = has;
            changed
        };
        if changed {
            self.start_settle();
        }
    }

    /// Shows the dialog if it is wanted and nothing holds it; while a job, a
    /// download or a question holds it, looks again every
    /// [`SETTLE_EVERY`].
    pub(super) fn start_settle(&self) {
        let (off, launched, wanted) = {
            let s = self.start.borrow();
            (s.off, s.launched, s.wanted)
        };
        if off || !launched || !wanted || self.start_open() {
            self.start.borrow().settle_timer.stop();
            return;
        }
        let empty = {
            let st = self.st.borrow();
            st.objects.is_empty() && st.sliced.is_none()
        };
        let on = self.st.borrow().saved.start_dialog;
        if !empty || !on {
            let mut s = self.start.borrow_mut();
            s.wanted = false;
            s.settle_timer.stop();
            return;
        }
        if shows_now(true, empty, on, self.start_jobs(), self.backup_asking()) {
            {
                let mut s = self.start.borrow_mut();
                s.wanted = false;
                s.settle_timer.stop();
            }
            self.start_show();
            return;
        }
        let s = self.start.borrow();
        if !s.settle_timer.running() {
            s.settle_timer.start(slint::TimerMode::Repeated, SETTLE_EVERY, || with_app(|app| app.start_settle()));
        }
    }

    /// Shows the dialog with the list as saved, unless a file or an object
    /// got there first, and starts the worker that checks the files.
    pub(super) fn start_show(&self) {
        {
            let st = self.st.borrow();
            if !st.objects.is_empty() || st.sliced.is_some() || !st.loads.idle() || super::link::downloading() {
                return;
            }
        }
        self.start_refresh();
        let g = self.ui.global::<Start>();
        g.set_dont_show(false);
        g.set_open(true);
        eprintln!("[nudl-gui] start: dialog shown with {} recent file(s)", self.start.borrow().shown.len());
        self.start_scan();
    }

    /// Whether the dialog is open (the screenshot run's checks).
    pub(super) fn start_open(&self) -> bool {
        self.ui.global::<Start>().get_open()
    }

    /// What runs now that the dialog must not come over.
    fn start_jobs(&self) -> Jobs {
        let st = self.st.borrow();
        Jobs {
            arranging: st.arranging,
            filling: st.filling,
            packing: st.pack_cancel.is_some(),
            loading: !st.loads.idle(),
            exporting_all: st.export_all_pending,
            saving: self.backup_saving(),
            downloading: super::link::downloading(),
        }
    }

    /// A file began or ended loading, a link's download began or ended: the
    /// dialog hides while either runs, and shows again (if still open) once
    /// both are done.
    pub(super) fn start_busy_changed(&self) {
        let busy = !self.st.borrow().loads.idle() || super::link::downloading();
        self.ui.global::<Start>().set_loading(busy);
        // A load or a download that ended with the scene empty (it failed,
        // was cancelled): the dialog, if it waited for it.
        if !busy {
            self.start_settle();
        }
    }

    /// Checks the listed files on a worker, then shows what it found.
    fn start_scan(&self) {
        let paths = self.start.borrow().shown.clone();
        if paths.is_empty() {
            return;
        }
        let spawned = std::thread::Builder::new().name("recent-files".into()).spawn(move || {
            let found: Vec<Scan> = paths.into_iter().map(scan_file).collect();
            let _ = slint::invoke_from_event_loop(move || with_app(|app| app.start_take_scan(found)));
        });
        if let Err(e) = spawned {
            eprintln!("[nudl-gui] start: no worker for the recent files ({e})");
        }
    }

    fn start_take_scan(&self, found: Vec<Scan>) {
        let missing = found.iter().filter(|s| s.missing).count();
        let pictures = found.iter().filter(|s| s.thumbnail.is_some()).count();
        eprintln!("[nudl-gui] start: {} recent file(s) checked, {missing} missing, {pictures} with a picture", found.len());
        self.start.borrow_mut().seen = found
            .into_iter()
            .map(|scan| Seen {
                path: scan.path,
                missing: scan.missing,
                thumbnail: scan.thumbnail.map(|(w, h, rgba)| Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&rgba, w, h))),
            })
            .collect();
        self.start_refresh();
    }

    /// Whether the worker has reported (the screenshot run waits for it).
    pub(super) fn start_scanned(&self) -> bool {
        !self.start.borrow().seen.is_empty()
    }

    /// Pushes the list to the window again, from the saved list and what the
    /// worker found (also when the language changes).
    pub(super) fn start_refresh(&self) {
        let files = self.st.borrow().saved.recent.clone();
        let now = SystemTime::now();
        let rows: Vec<RecentFileRow> = {
            let s = self.start.borrow();
            files
                .iter()
                .map(|file| row(file, s.seen.iter().find(|seen| recent::same_path(&seen.path, &file.path)), s.home.as_deref(), now))
                .collect()
        };
        let last = rows.first().filter(|row| !row.missing).map(|row| row.name.clone()).unwrap_or_default();
        self.start.borrow_mut().shown = files.into_iter().map(|file| file.path).collect();
        let g = self.ui.global::<Start>();
        g.set_recent(ModelRc::new(VecModel::from(rows)));
        g.set_last_name(last);
    }

    /// Opens the file of row `row` in place of the plate (asked first when
    /// it has changes), unless the worker found it missing.
    fn start_open_row(self: &Rc<Self>, row: i32) {
        let Some(path) = self.start_path_of(row) else { return };
        if self.start_is_missing(&path) {
            return;
        }
        eprintln!("[nudl-gui] start: recent file opened");
        self.open(path, true);
    }

    /// Shows the file of row `row` in its folder.
    fn start_show_row_in_folder(&self, row: i32) {
        if let Some(path) = self.start_path_of(row)
            && let Err(e) = crate::platform::reveal(&path)
        {
            eprintln!("[nudl-gui] start: the file browser did not open ({e})");
        }
    }

    /// Takes the file of row `row` off the list.
    fn start_remove_row(&self, row: i32) {
        let Some(path) = self.start_path_of(row) else { return };
        if recent::forget(&mut self.st.borrow_mut().saved.recent, &path) {
            self.persist();
        }
        self.start_refresh();
    }

    /// Open project (in place of the plate) or Import model (added to it):
    /// the picker, led by that kind.
    fn start_open_file(self: &Rc<Self>, kind: StartOpen) {
        let project = kind == StartOpen::Project;
        self.open_many(crate::platform::pick_models_led(project), project);
    }

    /// The checkbox or Settings' switch: whether the dialog shows at
    /// startup (and when the plate empties).
    fn set_start_dialog(&self, on: bool) {
        self.st.borrow_mut().saved.start_dialog = on;
        let g = self.ui.global::<Start>();
        g.set_show_at_startup(on);
        g.set_dont_show(!on);
        self.persist();
    }

    fn start_path_of(&self, row: i32) -> Option<PathBuf> {
        let row = usize::try_from(row).ok()?;
        self.start.borrow().shown.get(row).cloned()
    }

    fn start_is_missing(&self, path: &Path) -> bool {
        self.start.borrow().seen.iter().any(|seen| recent::same_path(&seen.path, path) && seen.missing)
    }

    /// `path` was just opened or saved: first in the list, when it is a file
    /// nudl opens. A relative path is made absolute first.
    pub(super) fn note_recent(&self, path: &Path) {
        if self.start.borrow().no_notes || !recent::is_listed_kind(path) {
            return;
        }
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        recent::remember(&mut self.st.borrow_mut().saved.recent, path, recent::unix_seconds(SystemTime::now()));
        self.persist();
        if self.start_open() {
            self.start_refresh();
        }
    }

    // ---------- Screenshots (--only start) ----------

    /// The screenshot run's list and home folder.
    pub(super) fn start_shot_list(&self, list: Vec<RecentFile>, home: PathBuf) {
        self.st.borrow_mut().saved.recent = list;
        let mut s = self.start.borrow_mut();
        s.home = Some(home);
        s.seen.clear();
    }
}

/// `path` was just opened or saved (from outside the app: the desktop's
/// export dialog).
#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) fn note(path: &Path) {
    with_app(|app| app.note_recent(path));
}

/// The row that the list shows for `file`, with what the worker found, if it
/// has reported.
fn row(file: &RecentFile, seen: Option<&Seen>, home: Option<&Path>, now: SystemTime) -> RecentFileRow {
    let path = &file.path;
    let thumbnail = seen.and_then(|seen| seen.thumbnail.clone());
    RecentFileRow {
        name: recent::name_label(path).into(),
        folder: recent::folder_label(path, home).into(),
        when: recent::when_label(file.opened, now).into(),
        kind: recent::kind_label(path).into(),
        project: recent::is_project(path),
        missing: seen.is_some_and(|seen| seen.missing),
        has_thumbnail: thumbnail.is_some(),
        thumbnail: thumbnail.unwrap_or_default(),
    }
}

/// Whether the file at `path` is still there, and its picture when it is a
/// project that has one.
fn scan_file(path: PathBuf) -> Scan {
    let missing = !path.is_file();
    let thumbnail = if missing || !recent::is_project(&path) { None } else { read_thumbnail(&path) };
    Scan { path, missing, thumbnail }
}

/// The picture of the project at `path`, decoded: a `.bread`'s thumbnail
/// chunk, a 3MF's first plate (`Metadata/plate_1.png`, what Bambu Studio
/// and a sliced package carry) or the 3MF core's `Metadata/thumbnail.png`.
/// `None` when it has none, or one that is not a PNG or is larger than
/// [`MAX_THUMBNAIL_SIDE`].
fn read_thumbnail(path: &Path) -> Option<Pixels> {
    if nudl_model::bread::is_bread_file(path) {
        return decode_thumbnail(&nudl_model::bread::read_thumbnail(path)?);
    }
    let file = std::fs::File::open(path).ok()?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).ok()?;
    let mut budget = nudl_zip::Budget::new(MAX_THUMBNAIL_BYTES * 2);
    ["Metadata/plate_1.png", "Metadata/thumbnail.png"]
        .iter()
        .find_map(|name| nudl_zip::bytes(&mut zip, name, MAX_THUMBNAIL_BYTES, &mut budget).ok())
        .and_then(|png| decode_thumbnail(&png))
}

/// Decodes a picture's PNG to RGBA, checking its size in the header first.
fn decode_thumbnail(png: &[u8]) -> Option<Pixels> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = (reader.info().width, reader.info().height);
    if width == 0 || height == 0 || width > MAX_THUMBNAIL_SIDE || height > MAX_THUMBNAIL_SIDE {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..frame.buffer_size()];
    let rgba: Vec<u8> = match frame.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => bytes.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => bytes.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => bytes.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    (rgba.len() == width as usize * height as usize * 4).then_some((width, height, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file given at launch, a backup restoring, a link downloading: the
    /// dialog waits for them, and shows if they leave the scene empty.
    #[test]
    fn a_launch_waits_for_what_it_opens_and_shows_if_it_fails() {
        let loading = Jobs { loading: true, ..Jobs::default() };
        let downloading = Jobs { downloading: true, ..Jobs::default() };
        assert!(!shows_now(true, true, true, loading, false));
        assert!(!shows_now(true, true, true, downloading, false));
        // It landed: the scene holds it, nothing wanted any more.
        assert!(!wanted_after(true, false, true));
        assert!(!shows_now(false, false, true, Jobs::default(), false));
        // It failed: still wanted, nothing holds it now.
        assert!(wanted_after(true, false, false));
        assert!(shows_now(true, true, true, Jobs::default(), false));
    }

    #[test]
    fn the_dialog_turned_off_stays_off() {
        assert!(!shows_now(true, true, false, Jobs::default(), false));
    }

    /// Every way the scene goes from something to nothing wants it back;
    /// an empty scene that stays empty keeps what it was (the person's
    /// empty plate is not undone).
    #[test]
    fn a_scene_that_empties_wants_the_dialog_back() {
        assert!(wanted_after(false, true, false));
        assert!(!wanted_after(true, true, true));
        assert!(!wanted_after(false, false, false));
        assert!(wanted_after(true, false, false));
    }

    #[test]
    fn an_emptied_plate_waits_for_jobs_downloads_and_questions() {
        assert!(shows_now(true, true, true, Jobs::default(), false));
        for jobs in [
            Jobs { arranging: true, ..Jobs::default() },
            Jobs { filling: true, ..Jobs::default() },
            Jobs { packing: true, ..Jobs::default() },
            Jobs { loading: true, ..Jobs::default() },
            Jobs { exporting_all: true, ..Jobs::default() },
            Jobs { saving: true, ..Jobs::default() },
            Jobs { downloading: true, ..Jobs::default() },
        ] {
            assert!(jobs.any());
            assert!(!shows_now(true, true, true, jobs, false), "{jobs:?}");
        }
        assert!(!shows_now(true, true, true, Jobs::default(), true));
        assert!(!shows_now(true, false, true, Jobs::default(), false));
    }

    fn png(width: u32, height: u32, colour: png::ColorType) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut e = png::Encoder::new(&mut bytes, width, height);
            e.set_color(colour);
            e.set_depth(png::BitDepth::Eight);
            let channels = match colour {
                png::ColorType::Rgb => 3,
                png::ColorType::Grayscale => 1,
                _ => 4,
            };
            let mut w = e.write_header().unwrap();
            w.write_image_data(&vec![200; (width * height * channels) as usize]).unwrap();
        }
        bytes
    }

    #[test]
    fn a_thumbnail_decodes_and_an_oversized_one_is_none() {
        let (w, h, rgba) = decode_thumbnail(&png(8, 6, png::ColorType::Rgba)).expect("a small PNG decodes");
        assert_eq!((w, h, rgba.len()), (8, 6, 8 * 6 * 4));
        let (_, _, rgb) = decode_thumbnail(&png(4, 4, png::ColorType::Rgb)).expect("an RGB PNG decodes");
        assert_eq!(&rgb[..4], &[200, 200, 200, 255]);
        assert!(decode_thumbnail(&png(4, 4, png::ColorType::Grayscale)).is_some());
        assert!(decode_thumbnail(&png(513, 4, png::ColorType::Rgba)).is_none());
        assert!(decode_thumbnail(b"not a png").is_none());
    }

    /// A 3MF at `path` holding `entries`.
    fn write_3mf(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, bytes) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn a_project_s_picture_is_read_from_its_file_and_a_missing_file_is_told() {
        let dir = std::env::temp_dir().join(format!("nudl-start-scan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Bambu's first plate, else the 3MF core's thumbnail.
        let bambu = dir.join("bambu.3mf");
        write_3mf(&bambu, &[("3D/3dmodel.model", b"<model/>"), ("Metadata/plate_1.png", &png(16, 16, png::ColorType::Rgba))]);
        let core = dir.join("core.3mf");
        write_3mf(&core, &[("Metadata/thumbnail.png", &png(12, 10, png::ColorType::Rgb))]);
        let none = dir.join("none.3mf");
        write_3mf(&none, &[("3D/3dmodel.model", b"<model/>")]);
        let stl = dir.join("cube.stl");
        std::fs::write(&stl, b"solid x\nendsolid x\n").unwrap();
        let scan = scan_file(bambu);
        assert!(!scan.missing);
        assert_eq!(scan.thumbnail.as_ref().map(|t| (t.0, t.1)), Some((16, 16)));
        assert_eq!(scan_file(core).thumbnail.map(|t| (t.0, t.1)), Some((12, 10)));
        assert!(scan_file(none).thumbnail.is_none());
        let model = scan_file(stl);
        assert!(!model.missing && model.thumbnail.is_none());
        let gone = scan_file(dir.join("gone.3mf"));
        assert!(gone.missing && gone.thumbnail.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_row_shows_the_file_and_what_the_worker_found() {
        let home = Path::new("/home/dana");
        let file = RecentFile { path: PathBuf::from("/home/dana/minis/benchy.3mf"), opened: recent::unix_seconds(SystemTime::now()) };
        let before = row(&file, None, Some(home), SystemTime::now());
        assert_eq!(before.name, "benchy.3mf");
        assert_eq!(before.folder, format!("~{}minis", std::path::MAIN_SEPARATOR));
        assert_eq!(before.kind, "3MF");
        assert!(before.project && !before.missing && !before.has_thumbnail);
        assert!(before.when.starts_with("Today, "), "{}", before.when);
        let gone = Seen { path: file.path.clone(), missing: true, thumbnail: None };
        assert!(row(&file, Some(&gone), Some(home), SystemTime::now()).missing);
    }
}
