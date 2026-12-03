//! The start dialog: what nudl offers when it opens with no file to open.
//! Reopen the last file, open a recent one, open a project, import a model,
//! or start an empty plate. Breadslicer's `start_dialog.rs` (#381, #397),
//! ported:
//!
//! - it never stands in the way: it shows only after the backup question
//!   (#87, `backup.rs`) has been answered, and not when the person restored
//!   the backup; never when nudl opened with a file (or a MakerWorld link),
//!   and only once the window is up. Whether the recent files are still
//!   there, and their pictures, are read on a worker after that, so the
//!   launch does not wait for a slow or missing drive;
//! - it comes back when the person empties the plate (deletes its last
//!   object, "Delete all", a plate deleted with the last objects), unless
//!   they turned it off, a job runs or a question is open;
//! - the dialog itself (`ui/start.slint`) hides while a file loads and
//!   closes once the plate holds objects again, whichever way they got
//!   there (an undo of that delete too).
//!
//! The list is `recent.rs`'s, kept in `state.json` (`state::Saved`).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use slint::{ComponentHandle as _, Image, ModelRc, SharedPixelBuffer, VecModel};

use super::{App, with_app};
use crate::recent::{self, RecentFile};
use crate::ui::{RecentFileRow, Start, StartOpen};

/// How the backup question (#87) went at this launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Recovery {
    /// There was nothing to restore, so nothing was asked.
    NothingAsked,
    /// The person answered it: restored (`true`) or discarded.
    Answered { restored: bool },
}

/// Whether the start dialog shows at this launch: not when nudl opened with
/// a file, not when the person turned it off, and not when the backup was
/// restored.
pub(crate) fn shows_at_launch(opened_with_files: bool, show_at_startup: bool, recovery: Recovery) -> bool {
    !opened_with_files && show_at_startup && recovery != Recovery::Answered { restored: true }
}

/// Whether this launch opened something already: files or a link given on
/// the command line, a file loading (the phone's inbox), a MakerWorld link
/// downloading (the phone's link arrives by the inbox poll, before the
/// backup check: the dialog must not cover its progress and Cancel).
pub(crate) fn opened_at_launch(given: bool, loading: bool, downloading: bool) -> bool {
    given || loading || downloading
}

/// What runs that the start dialog must not cover.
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

/// Whether the start dialog shows again once the person emptied the plate:
/// it is the same dialog, so "Don't show at startup" keeps it away here too,
/// and it never covers a job still running or a question.
pub(crate) fn shows_when_emptied(show_at_startup: bool, job_running: bool, question_open: bool) -> bool {
    show_at_startup && !job_running && !question_open
}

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
    /// nudl opened with files (or a link): no dialog at this launch.
    launched_with_files: bool,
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

    /// nudl opened with files or a link: no dialog at this launch (the
    /// desktop's command line; the phone's inbox is a load under way).
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub(crate) fn launched_with_files(&self) {
        self.start.borrow_mut().launched_with_files = true;
    }

    /// The backup question was answered, or there was none to ask: the
    /// dialog shows when this launch calls for it (`shows_at_launch`).
    pub(super) fn start_at_launch(self: &Rc<Self>, recovery: Recovery) {
        if self.start.borrow().off {
            return;
        }
        let opened = opened_at_launch(self.start.borrow().launched_with_files, !self.st.borrow().loads.idle(), super::link::downloading());
        if shows_at_launch(opened, self.st.borrow().saved.start_dialog, recovery) {
            self.start_show();
        }
    }

    /// The person emptied the plate: the dialog shows again when
    /// `shows_when_emptied` lets it.
    pub(super) fn start_when_emptied(self: &Rc<Self>) {
        if self.start.borrow().off || !self.st.borrow().objects.is_empty() {
            return;
        }
        let job = self.start_jobs().any();
        if shows_when_emptied(self.st.borrow().saved.start_dialog, job, self.backup_asking()) {
            self.start_show();
        }
    }

    /// Shows the dialog with the list as saved, unless a file or an object
    /// got there first, and starts the worker that checks the files.
    pub(super) fn start_show(self: &Rc<Self>) {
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

    #[test]
    fn a_launch_with_a_file_skips_the_dialog() {
        assert!(!shows_at_launch(true, true, Recovery::NothingAsked));
        assert!(shows_at_launch(false, true, Recovery::NothingAsked));
    }

    #[test]
    fn the_dialog_turned_off_stays_off() {
        assert!(!shows_at_launch(false, false, Recovery::NothingAsked));
        assert!(!shows_at_launch(false, false, Recovery::Answered { restored: false }));
    }

    #[test]
    fn a_backup_restored_skips_the_dialog_and_one_discarded_does_not() {
        assert!(!shows_at_launch(false, true, Recovery::Answered { restored: true }));
        assert!(shows_at_launch(false, true, Recovery::Answered { restored: false }));
    }

    /// A MakerWorld link downloading at start (the phone's inbox) is a file
    /// opened: no dialog over its progress; nor when the plate empties
    /// while it downloads.
    #[test]
    fn a_link_downloading_keeps_the_dialog_away() {
        let opened = opened_at_launch(false, false, true);
        assert!(opened);
        assert!(!shows_at_launch(opened, true, Recovery::NothingAsked));
        assert!(!shows_at_launch(opened_at_launch(false, true, false), true, Recovery::NothingAsked));
        assert!(shows_at_launch(opened_at_launch(false, false, false), true, Recovery::NothingAsked));
        let jobs = Jobs { downloading: true, ..Jobs::default() };
        assert!(jobs.any());
        assert!(!shows_when_emptied(true, jobs.any(), false));
        assert!(!Jobs::default().any());
    }

    #[test]
    fn an_emptied_plate_shows_the_dialog_unless_turned_off_busy_or_asked() {
        assert!(shows_when_emptied(true, false, false));
        assert!(!shows_when_emptied(false, false, false));
        assert!(!shows_when_emptied(true, true, false));
        assert!(!shows_when_emptied(true, false, true));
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
