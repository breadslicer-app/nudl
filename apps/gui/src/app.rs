//! The window's state and every UI callback.

mod all_plates;
mod all_plates_shots;
mod backup;
pub(crate) use backup::DEFAULT_INTERVAL as BACKUP_INTERVAL;
mod backup_shots;
mod below_shots;
mod box_select;
mod codes_shots;
mod bread_save;
mod gizmo_input;
mod fuzzy_shots;
mod highlight_shots;
mod lay_face;
mod history;
mod layer_codes;
mod layer_profile;
mod link;
mod notify;
mod object_settings;
pub(crate) use notify::notify_global;
mod open;
mod pack;
mod paint_mode;
mod paths_shots;
mod phone_edit;
mod plate_shots;
mod plates;
mod selection;
mod start;
mod start_shots;
#[cfg(not(target_os = "android"))]
mod titlebar_shots;
// The desktop's export dialog notes what it wrote (the phone saves to
// Downloads, which it cannot open again by path).
#[cfg(not(target_os = "android"))]
pub(crate) use start::note as note_recent;
mod transform;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::Vec3;
use nudl_model::plates::{MAX_PLATES, PlateInfo};
use nudl_model::{ArrangeParams, Object, OnPlate, PlateItem, PlatePlan, WorldMesh};
use nudl_profile::{BedType, ProfileSet, RawConfig};
use slint::{ComponentHandle as _, Model as _, ModelRc, SharedString, VecModel};

use crate::camera::OrbitCamera;
use crate::catalog::{Catalog, KINDS};
use crate::geometry::{FLAG_OTHER_PLATE, FLAG_OUTSIDE, FLAG_SELECTED};
use crate::i18n::{fill, tr};
use crate::notices::Level;
use crate::paint::{Brush, Geometry, History, PaintTarget};
use crate::printer::{self, SavedPrinter};
use crate::render::{Renderer, View};
use crate::settings::{self, Overrides};
use crate::slicer::{self, Job, Outcome, Slicer};
use crate::state::Saved;
use crate::{MainWindow, ObjectRow, OptionRow, PrinterRow, SlotRow};

const DEBOUNCE: Duration = Duration::from_millis(150);
/// Bambu's brim types, in the order of the Lite combo (`Strings.brims`).
const BRIMS: [&str; 5] = ["auto_brim", "no_brim", "outer_only", "inner_only", "outer_and_inner"];

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

/// Lets go of the app once its window has closed, so it ends (its window,
/// GPU device and swapchain) while the process still runs. Left in [`APP`],
/// it ended in the thread's destructors inside `ExitProcess`, after DXGI
/// had begun shutting down: DXGI raised an exception there and the process
/// exited with a stray code (2170, 122) instead of 0.
pub(crate) fn release() -> Option<Rc<App>> {
    APP.with(|a| a.borrow_mut().take())
}

/// nudl is about to close from elsewhere (an update's installer): asked
/// as the window's close is ([`App::confirm_close`]).
#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) fn confirm_close(then: Box<dyn FnOnce()>, cancelled: Box<dyn FnOnce()>) {
    let app = APP.with(|a| a.borrow().clone());
    match app {
        Some(app) => app.confirm_close(then, cancelled),
        None => then(),
    }
}

/// The project's backup now, if it changed (Android: nudl going to the
/// background, an update installing over it).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn backup_now() {
    with_app(|app| app.backup_now());
}

/// A close that did not happen after all: backups go on.
#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) fn backup_resume() {
    with_app(|app| app.backup_resume());
}

/// Runs `f` with the app, on the UI thread.
fn with_app(f: impl FnOnce(&Rc<App>)) {
    APP.with(|a| {
        if let Some(app) = a.borrow().as_ref() {
            f(app);
        }
    });
}

/// The project's name for its files: the file it was opened from, else its
/// objects', made safe for a file name.
fn project_stem(st: &State) -> String {
    let name = st.project.clone().unwrap_or_else(|| plate_name(&st.objects));
    plates::file_safe(Path::new(&name).file_stem().and_then(|s| s.to_str()).unwrap_or("model"))
}

/// The file name of an output: `<stem>.gcode.3mf` for a package, `<stem>.gcode`
/// for plain G-code (another vendor's printer).
fn output_name(bytes: &[u8], stem: &str) -> String {
    if bytes.starts_with(b"PK") { format!("{stem}.gcode.3mf") } else { format!("{stem}.gcode") }
}

/// What a row of the printer picker does.
#[derive(Clone, Debug, PartialEq)]
enum BrowseRow {
    /// Back to the list above.
    Back,
    /// Opens a vendor's models or a model's nozzles.
    Open(String),
    /// Chooses this machine preset.
    Pick(String),
}

/// The package to send and its name, when one is sliced and up to date
/// (the phone's Impresoras tab, `remote.rs`).
pub(crate) fn current_package() -> Option<(Arc<Vec<u8>>, String)> {
    APP.with(|a| a.borrow().as_ref().and_then(|app| app.current_package()))
}

/// The plate of the current package to print, when it holds several (a
/// `.gcode.3mf` of several plates open as it is: the plate shown).
pub(crate) fn send_plate() -> Option<u32> {
    APP.with(|a| {
        let a = a.borrow();
        let st = a.as_ref()?.st.borrow();
        (st.sliced.is_some() && st.sliced_plates.len() > 1)
            .then(|| st.sliced_plates.get(st.sliced_active).and_then(|p| u32::try_from(p.number).ok()))
            .flatten()
    })
}

/// Why the current package must not go to a printer of model `printer`
/// (`Bambu Lab A1 mini`), in Spanish; `None` when it may (or a side is not
/// known).
pub(crate) fn wrong_printer(printer: &str) -> Option<String> {
    APP.with(|a| a.borrow().as_ref().and_then(|app| app.wrong_printer(printer)))
}

/// The printer to send to is model `model` (code or name; empty: its
/// `serial` tells): picks that printer's machine profile when the current
/// one is for another (the phone's Impresoras tab).
pub(crate) fn follow_printer(model: &str, serial: &str) {
    with_app(|app| app.follow_printer(model, serial));
}

/// What a press in the 3D view started.
#[derive(Clone, Copy, Debug)]
enum Drag {
    /// Turning (left) or panning (middle, right) the view, pressed at
    /// `from`, last at `(x, y)`; `moved` once the pointer went further than
    /// a click's slack from `from` ([`view_drag_started`]). `tap`: on the
    /// phone, what a tap that never moved selects (the object under it, or
    /// nothing).
    View { button: i32, from: (f32, f32), x: f32, y: f32, moved: bool, tap: Option<Option<usize>> },
    /// A press on object `index`'s body at `(sx, sy)`: a tap, or once it
    /// moved, the gizmo's body drag of the selection (`State::gizmo`).
    Object { index: usize, moved: bool, sx: f32, sy: f32 },
    /// A gizmo handle being dragged (`State::gizmo`), pressed at `at` with
    /// `keys`: a Shift or Ctrl click that never drags goes through to the
    /// object under it.
    Gizmo { at: (f32, f32), keys: gizmo_input::Keys },
    /// Shift or Ctrl held at the press (desktop): a click adds or takes
    /// `toggle`, a drag draws a selection box from `(x0, y0)` to `(x, y)`.
    Box { x0: f32, y0: f32, x: f32, y: f32, toggle: Option<usize>, moved: bool },
}

/// How far (Manhattan, logical px) a press of the view may travel and
/// still be a click: a right click opens a menu, past it a right drag pans.
const CLICK_SLACK: f32 = 4.0;

/// Whether a press of the view at `from`, now at `at`, is a drag (turn or
/// pan) rather than a click.
fn view_drag_started(from: (f32, f32), at: (f32, f32)) -> bool {
    (at.0 - from.0).abs() + (at.1 - from.1).abs() > CLICK_SLACK
}

/// What a pointer move in the view does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MoveRoute {
    /// Drags what the press started (turn, pan, move, box, paint).
    Drag,
    /// The gizmo's hover or the brush's ring follow the mouse.
    Hover,
    Nothing,
}

/// Where a move of `kind` (2: from the view, which reports every move; 3: a
/// hover only) goes, with a press `held` (any button: the view's TouchArea
/// marks only the left one `pressed`, so the app keeps its own state) and the
/// toolpaths shown or not.
fn pointer_move_route(kind: i32, held: bool, paths: bool) -> MoveRoute {
    match (held, kind) {
        (true, 2) => MoveRoute::Drag,
        (true, _) => MoveRoute::Nothing,
        (false, 2) if paths => MoveRoute::Nothing,
        (false, _) => MoveRoute::Hover,
    }
}

/// Objects sliding to where an arrange or a fill put them: each object's
/// offset from its new place at the start (mm), eased to zero.
#[derive(Debug)]
struct Anim {
    started: Instant,
    offsets: Vec<(usize, [f32; 2])>,
}

/// How long arranged objects take to slide to their places.
const ANIM: Duration = Duration::from_millis(360);

struct State {
    objects: Vec<Object>,
    /// Bed-space meshes, parallel to `objects`.
    world: Vec<Arc<WorldMesh>>,
    /// The selected objects in the order they were picked; the last one is
    /// what the inspector and the phone's sheet show (`State::selected`).
    selection: Vec<usize>,
    /// The phone's multi-select mode (a double tap on an object starts it):
    /// a tap on an object adds or takes it, a tap off them ends the mode.
    multi: bool,
    /// Where a Shift+click in the object list ranges from (a file
    /// explorer's anchor).
    anchor: Option<usize>,
    /// Scene undo and redo (`app/history.rs`).
    history: history::SceneHistory,
    /// The plate when a gesture that may change it began (a twist): an undo
    /// step if it does.
    pending: Option<history::Snapshot>,
    /// A painting session already took its undo step.
    paint_logged: bool,
    /// A gizmo drag in flight, the handle under the mouse and the phone's
    /// gizmo tool (`app/gizmo_input.rs`).
    gizmo: Option<gizmo_input::GizmoDrag>,
    gizmo_hover: Option<crate::gizmo::entries::GizmoHover>,
    gizmo_tool: crate::gizmo::look::GizmoTool,
    /// Arranged objects sliding into place.
    anim: Option<Anim>,
    /// The phone's last tap, on what and when (a double tap is a second
    /// tap on the same object soon after).
    last_tap: Option<(Option<usize>, Instant)>,
    /// "Acomodar" is running in the background.
    arranging: bool,
    /// A slice was asked for while arranging: it goes out when the arrange
    /// ends, whatever it ends in.
    slice_held: bool,
    /// Counts the arranges started: only the last one's result applies.
    arrange_run: u64,
    /// The arrange of new objects in flight puts those from this index on:
    /// a load landing meanwhile arranges them with its own.
    arranging_new: Option<usize>,
    /// What the arrange in flight arranges (a manual one a load overtakes
    /// is told).
    arrange_scope: Option<ArrangeScope>,
    /// The pack in flight's stop flag (a newer load or Cancel sets it).
    pack_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// A load landed during a pack: pack again, with its objects, once the
    /// stopped one answers.
    repack_again: bool,
    /// The files loading, in the order they were asked for.
    loads: open::Loads,
    lay_mode: bool,
    /// Lay on face: the object whose faces show and the face under the
    /// mouse (`app/lay_face.rs`).
    lay_hover: Option<lay_face::LayHover>,
    /// Lay on face: the objects whose faces show, the hulls and faces made.
    lay_planes: lay_face::LayPlanes,
    names: [String; 3],
    profiles: [RawConfig; 3],
    overrides: Overrides,
    saved: Saved,
    bed: BedType,
    /// The plate types the machine takes (`BedType::supported_by`), as the
    /// plate type picker lists them.
    bed_types: Vec<BedType>,
    /// The project's plates and their slices (`app/plates.rs`).
    plates: plates::Plates,
    search: String,
    browse_kind: usize,
    /// The printer picker's place: the vendor, then the model (empty: the
    /// vendors).
    browse_path: Vec<String>,
    /// The printer picker's rows as listed (what a picked label does).
    browse_rows: Vec<(String, BrowseRow)>,
    drag: Option<Drag>,
    /// The `.gcode.3mf` open as it is (`sliced`): what is exported and sent.
    sliced_package: Option<Arc<Vec<u8>>>,
    /// The layers of the toolpaths shown.
    layer_z: Vec<f64>,
    printers: Vec<SavedPrinter>,
    /// Printers found on the LAN that are not saved yet (no access code).
    found: Vec<SavedPrinter>,
    printer: Option<usize>,
    /// When a model was opened, until its first preview (for the log).
    opened_at: Option<Instant>,
    /// AMS slots 2-4 (slot 1 is the Filamento profile above): their profile
    /// name, flattened profile and colour.
    extra_slots: Vec<(String, RawConfig, String)>,
    /// Slot 1's colour (empty: the profile's).
    slot1_colour: String,
    /// The preview colours paths by filament instead of by feature.
    by_filament: bool,
    /// The top Z of the layer the custom G-code editor writes to
    /// (`app/layer_codes.rs`).
    code_edit: Option<f64>,
    /// The prime tower of the shown plate's slice, as a box on it.
    tower: Option<Arc<sc_mesh_core::IndexedMesh>>,
    /// Support painting, while on (`app/paint_mode.rs`).
    paint: Option<paint_mode::PaintMode>,
    brush: Brush,
    /// What painting paints (supports or fuzzy skin), the last one chosen.
    paint_target: PaintTarget,
    /// Undo and redo of the support painting.
    paint_history: History,
    /// Undo and redo of the fuzzy skin painting.
    fuzzy_history: History,
    /// Each painted mesh's welded copy and BVH, built once per mesh.
    geometry_cache: Vec<(Arc<sc_mesh_core::IndexedMesh>, Arc<Geometry>)>,
    /// When the painting changed, until the slice it schedules (for the
    /// log).
    paint_changed_at: Option<Instant>,
    /// A two-finger twist on the phone is turning the selection about this
    /// point; `true` once it turned.
    twist: Option<([f64; 2], bool)>,
    /// Counts the plate's changes: a fill-bed arrange running in the
    /// background applies only to the plate it started from.
    plate_gen: u64,
    /// A fill-bed arrange is running.
    filling: bool,
    /// A `.gcode.3mf` is open as it is (its name without the extension):
    /// `sliced_package` is that file, the plate is empty and nothing slices.
    sliced: Option<String>,
    /// Its plates, and which is shown.
    sliced_plates: Vec<crate::sliced::SlicedPlate>,
    sliced_active: usize,
    /// The printer model that file was sliced for, when it says.
    sliced_model: Option<String>,
    /// The project's name: the file it was opened from (its stem).
    project: Option<String>,
    /// The `.bread` file the project was opened from: Save writes back
    /// into it, keeping what other programs keep there.
    bread: Option<Arc<nudl_model::bread::BreadOrigin>>,
    /// "Export all" waits for the plates to slice.
    export_all_pending: bool,
    /// "Export this plate" waits for the plate shown's slice.
    export_plate_pending: bool,
    /// Where "Export all" writes, without asking (`--screenshot`).
    export_all_path: Option<PathBuf>,
    /// "All plates" in the Toolpaths view (`app/all_plates.rs`).
    all: all_plates::AllPlates,
}

/// Screenshots taken in turn for `--screenshot <dir>`.
struct Shots {
    dir: PathBuf,
    step: u32,
    /// The last layer the toolpath shot shows (`--layer`).
    layer: Option<i32>,
    /// `--only paint`: the paint shots only.
    only_paint: bool,
    /// `--only plates`: the plate shots only.
    only_plates: bool,
    /// `--only priority`: the active plate's edits timed alone and during
    /// "Slice all" (`app/plate_shots.rs`).
    only_priority: bool,
    /// `--only pack`: what was opened, packed into fewest plates.
    only_pack: bool,
    /// `--only notices`: what opening tells, and a stack of every level.
    only_notices: bool,
    /// `--only link`: what a MakerWorld link opened (or told).
    only_link: bool,
    /// `--only settings`: Settings (the desktop's dialog, the phone's
    /// section of the Profiles tab).
    only_settings: bool,
    /// `--only below`: the plate from above and from under the bed
    /// (`app/below_shots.rs`).
    only_below: bool,
    /// `--only allplates`: every plate's toolpaths at once
    /// (`app/all_plates_shots.rs`).
    only_all: bool,
    /// `--only objects`: an object's own settings (`app/object_settings.rs`).
    only_objects: bool,
    only_layers: bool,
    only_codes: bool,
    /// `--only backup`: the close and restore prompts (`backup_shots.rs`).
    only_backup: bool,
    /// `--only paths`: the toolpaths whole and close up (`paths_shots.rs`).
    only_paths: bool,
    /// `--only start`: the start dialog (`start_shots.rs`).
    only_start: bool,
    /// `--only titlebar`: the app's own title bar (`titlebar_shots.rs`).
    only_titlebar: bool,
    /// `--only highlight`: the selection's outline (`highlight_shots.rs`).
    only_highlight: bool,
    /// `--only fuzzy`: fuzzy skin painting and its toolpaths
    /// (`fuzzy_shots.rs`).
    only_fuzzy: bool,
    /// Its Lay on face step: the face hovered and where.
    lay_face: Option<(usize, f32, f32)>,
    /// The next step waits for the active plate's preview.
    wait_preview: bool,
    /// The last preview's time from its change, ms.
    last_preview_ms: Option<f64>,
    /// `--only priority`: the edits' times alone, ms.
    alone_ms: Vec<f64>,
    /// The next step waits for every plate to be sliced.
    wait_all: bool,
    /// The next step waits for every plate's toolpaths ("All plates").
    wait_all_paths: bool,
    /// When "Slice all" was pressed (the log says how long every plate
    /// took).
    slice_all_at: Option<Instant>,
    /// The next step waits for the slice in flight to be exported.
    wait_slice: bool,
    /// A part of the step (a step that renders between its shots).
    sub: u32,
    /// `--only codes`: when a mark was added (timed to its export), and
    /// whether its preview was the one kept.
    codes_timed: Option<Instant>,
    codes_shared: bool,
}

/// The first step of the paint shots.
const PAINT_SHOTS: u32 = 9;
/// The first step of the plate shots (desktop, phone).
const PLATE_SHOTS: u32 = 100;
/// The first step of `--only priority`.
const PRIORITY_SHOTS: u32 = 200;
/// The first step of `--only pack`.
const PACK_SHOTS: u32 = 300;
/// The first step of `--only notices`.
const NOTICE_SHOTS: u32 = 400;
/// The first step of `--only link`.
const LINK_SHOTS: u32 = 500;
/// The first step of `--only settings`.
const SETTINGS_SHOTS: u32 = 600;
/// The first step of `--only below`.
const BELOW_SHOTS: u32 = 700;
/// The first step of `--only allplates`.
const ALL_SHOTS: u32 = 800;
/// The first step of `--only objects`.
const OBJECT_SHOTS: u32 = 900;
/// The first step of `--only layers`.
const LAYER_SHOTS: u32 = 1000;
/// The first step of `--only backup`.
const BACKUP_SHOTS: u32 = 1100;
/// The first step of `--only paths`.
const PATHS_SHOTS: u32 = 1200;
/// The first step of `--only start`.
const START_SHOTS: u32 = 1300;
/// The first step of `--only titlebar`.
const TITLEBAR_SHOTS: u32 = 1400;
/// The first step of `--only highlight`.
const HIGHLIGHT_SHOTS: u32 = 1500;
/// The first step of `--only codes`.
const CODE_SHOTS: u32 = 1600;
/// The first step of `--only fuzzy`.
const FUZZY_SHOTS: u32 = 1700;

pub(crate) struct App {
    ui: MainWindow,
    renderer: RefCell<Renderer>,
    camera: RefCell<OrbitCamera>,
    st: RefCell<State>,
    catalog: RefCell<Catalog>,
    slicer: Slicer,
    debounce: slint::Timer,
    shot_timer: slint::Timer,
    status_timer: slint::Timer,
    /// Clears a short hint ("Undone").
    hint_timer: slint::Timer,
    /// Drives `Anim`.
    anim_timer: slint::Timer,
    /// Screenshot runs: goes on when the slice a step waits for is kept
    /// already (a plate that looks as before is not sliced again).
    kick_timer: slint::Timer,
    /// Shows a pack's progress.
    pack_timer: slint::Timer,
    /// What the app told the user (`crate::notices`).
    notices: RefCell<crate::notices::Notices>,
    /// Closes the notices whose time is up.
    notice_timer: slint::Timer,
    render_pending: Cell<bool>,
    started: Instant,
    shots: RefCell<Option<Shots>>,
    /// `--export <file>`: where the first package goes before quitting.
    export_to: RefCell<Option<PathBuf>>,
    /// The plates' names over the 3D view, as last shown.
    plate_labels: RefCell<Vec<crate::PlateLabel>>,
    /// Files dropped on the window, opened together once the drop is over.
    dropped: RefCell<Vec<PathBuf>>,
    /// A variable layer height stroke on the card's graph, its repeat
    /// (Bambu's 100 ms timer) and the brush's band, mm (`layer_profile.rs`).
    layer_stroke: RefCell<Option<layer_profile::Stroke>>,
    layer_timer: slint::Timer,
    layer_band: Cell<f64>,
    /// The project's backup and the close prompt (`backup.rs`), and the
    /// backup's timer.
    backup: RefCell<backup::Backups>,
    backup_timer: slint::Timer,
    /// The start dialog and its recent files (`start.rs`).
    start: RefCell<start::StartDialog>,
}

impl App {
    pub(crate) fn install(
        ui: MainWindow,
        renderer: Renderer,
        catalog: Catalog,
        started: Instant,
        screenshot: Option<(PathBuf, Option<i32>, u8)>,
        export: Option<PathBuf>,
        sets: &[(String, String)],
    ) -> Rc<Self> {
        let screenshot_dir = screenshot.as_ref().map(|(d, _, _)| d.clone());
        let fresh = screenshot_dir.is_some() || export.is_some();
        // An `--export` run opens and writes files of its own: none is a
        // recent file.
        let notes = export.is_none();
        // Screenshot runs but `--only start` never see it: it would cover
        // their scripts.
        let start_off = screenshot.as_ref().is_some_and(|s| s.2 != 14);
        // `--only titlebar` begins the same way, once the window is up.
        let start_shots = screenshot.as_ref().is_some_and(|s| s.2 == 14 || s.2 == 15);
        // Backups go to nudl's folder; a screenshot run keeps its own beside
        // its shots (`--only backup`), the others and `--export` none.
        let backup_root = match (&screenshot_dir, &export) {
            (_, Some(_)) => None,
            (Some(dir), None) => screenshot.as_ref().is_some_and(|s| s.2 == 12).then(|| dir.join("backup")),
            (None, None) => crate::platform::data_dir().map(|d| d.join("backup")),
        };
        let slicer = Slicer::spawn(|outcome| {
            let _ = slint::invoke_from_event_loop(move || with_app(|app| app.on_outcome(outcome)));
        });
        let names: [String; 3] = catalog.used.clone().map(|l| l.first().cloned().unwrap_or_default());
        let profiles = [0, 1, 2].map(|i| catalog.profile(KINDS[i], &names[i]).unwrap_or_default());
        // A screenshot run starts from the defaults, whatever was saved.
        let saved = if fresh { Saved::default() } else { Saved::load() };
        let mut overrides = Overrides {
            map: saved.overrides.get(&names[1]).cloned().unwrap_or_default(),
        };
        for (k, v) in sets {
            overrides.set(k, v.clone());
        }
        // A screenshot of the Avanzado list shows the option set first.
        let search = if screenshot_dir.is_some() { sets.first().map(|(k, _)| k.clone()).unwrap_or_default() } else { String::new() };
        let printers = printer::load();
        let app = Rc::new(Self {
            ui,
            renderer: RefCell::new(renderer),
            camera: RefCell::new(OrbitCamera::framing(Vec3::new(0.0, 0.0, 0.0), Vec3::new(256.0, 256.0, 40.0))),
            st: RefCell::new(State {
                objects: Vec::new(),
                world: Vec::new(),
                selection: Vec::new(),
                multi: false,
                anchor: None,
                history: history::SceneHistory::default(),
                pending: None,
                paint_logged: false,
                gizmo: None,
                gizmo_hover: None,
                gizmo_tool: crate::gizmo::look::GizmoTool::Move,
                anim: None,
                last_tap: None,
                arranging: false,
                slice_held: false,
                arrange_run: 0,
                arranging_new: None,
                arrange_scope: None,
                pack_cancel: None,
                repack_again: false,
                loads: open::Loads::default(),
                lay_mode: false,
                lay_hover: None,
                lay_planes: lay_face::LayPlanes::default(),
                names,
                profiles,
                overrides,
                bed: BedType::ALL[saved.plate.min(3)],
                bed_types: BedType::ALL.to_vec(),
                plates: plates::Plates::new(),
                saved,
                search,
                browse_kind: 0,
                browse_path: Vec::new(),
                browse_rows: Vec::new(),
                drag: None,
                sliced_package: None,
                layer_z: Vec::new(),
                printer: (!printers.is_empty()).then_some(0),
                printers,
                found: Vec::new(),
                opened_at: None,
                extra_slots: Vec::new(),
                slot1_colour: String::new(),
                by_filament: false,
                code_edit: None,
                tower: None,
                paint: None,
                brush: Brush::default(),
                paint_target: PaintTarget::default(),
                paint_history: History::default(),
                fuzzy_history: History::default(),
                geometry_cache: Vec::new(),
                paint_changed_at: None,
                twist: None,
                plate_gen: 0,
                filling: false,
                sliced: None,
                sliced_plates: Vec::new(),
                sliced_active: 0,
                sliced_model: None,
                project: None,
                bread: None,
                export_all_pending: false,
                export_plate_pending: false,
                export_all_path: None,
                all: all_plates::AllPlates::default(),
            }),
            catalog: RefCell::new(catalog),
            slicer,
            debounce: slint::Timer::default(),
            shot_timer: slint::Timer::default(),
            status_timer: slint::Timer::default(),
            hint_timer: slint::Timer::default(),
            anim_timer: slint::Timer::default(),
            kick_timer: slint::Timer::default(),
            pack_timer: slint::Timer::default(),
            notices: RefCell::new(crate::notices::Notices::default()),
            notice_timer: slint::Timer::default(),
            layer_stroke: RefCell::new(None),
            layer_timer: slint::Timer::default(),
            layer_band: Cell::new(layer_profile::BAND_WIDTH),
            backup: RefCell::new(backup::Backups::default()),
            backup_timer: slint::Timer::default(),
            start: RefCell::new(start::StartDialog::default()),
            render_pending: Cell::new(false),
            started,
            shots: RefCell::new(screenshot.map(|(dir, layer, only)| Shots {
                dir,
                step: 0,
                layer,
                only_paint: only == 1,
                only_plates: only == 2,
                only_priority: only == 3,
                only_pack: only == 4,
                only_notices: only == 5,
                only_link: only == 6,
                only_settings: only == 7,
                only_below: only == 8,
                only_all: only == 9,
                only_objects: only == 10,
                only_layers: only == 11,
                only_codes: only == 17,
                only_backup: only == 12,
                only_paths: only == 13,
                only_start: only == 14,
                only_titlebar: only == 15,
                only_highlight: only == 16,
                only_fuzzy: only == 18,
                lay_face: None,
                wait_preview: false,
                last_preview_ms: None,
                alone_ms: Vec::new(),
                wait_all: false,
                wait_all_paths: false,
                slice_all_at: None,
                wait_slice: false,
                sub: 0,
                codes_timed: None,
                codes_shared: false,
            })),
            export_to: RefCell::new(export),
            plate_labels: RefCell::new(Vec::new()),
            dropped: RefCell::new(Vec::new()),
        });
        APP.with(|a| *a.borrow_mut() = Some(app.clone()));
        {
            let st = app.st.borrow();
            app.ui.set_advanced(st.saved.advanced);
            app.ui.global::<crate::ui::Project>().set_bambu(st.saved.bambu_compatible);
            app.ui.set_pack_turn(st.saved.pack_turn);
            app.ui.set_all_plates(st.saved.all_plates);
        }
        app.ui.set_send_available(printer::AVAILABLE);
        app.ui.set_max_plates(i32::try_from(MAX_PLATES).unwrap_or(36));
        app.ui.set_has_sample(crate::platform::sample_model().is_some());
        app.wire();
        app.start_install(notes, start_off);
        // `--only start` opens nothing: its shots begin once the window is up.
        if start_shots {
            let weak = Rc::downgrade(&app);
            slint::Timer::single_shot(Duration::from_millis(300), move || {
                if let Some(app) = weak.upgrade() {
                    app.maybe_start_screenshots();
                }
            });
        }
        app.restore_slots();
        app.refresh_profiles();
        app.refresh_settings();
        app.refresh_printers();
        app.refresh_bed();
        app.refresh_scene();
        app.start_status_polling();
        app.backup_install(backup_root, !fresh);
        // A new language: redo the texts Rust put in the window (a note
        // already shown stays as it was).
        crate::i18n::on_change(|| {
            with_app(|app| {
                app.refresh_profiles();
                app.refresh_settings();
                app.refresh_printers();
                app.refresh_scene();
                app.update_layer_label();
                app.start_refresh();
            });
        });
        app
    }

    pub(crate) fn ui(&self) -> &MainWindow {
        &self.ui
    }

    fn wire(self: &Rc<Self>) {
        let ui = &self.ui;
        macro_rules! cb {
            ($on:ident, |$app:ident $(, $arg:ident : $ty:ty)*| $body:expr) => {{
                let weak = Rc::downgrade(self);
                ui.$on(move |$($arg: $ty),*| {
                    if let Some($app) = weak.upgrade() {
                        $body
                    }
                });
            }};
        }
        cb!(on_open_model, |app| app.pick_model(true));
        cb!(on_open_sample, |app| {
            if let Some(path) = crate::platform::sample_model() {
                app.open(path, true);
            }
        });
        cb!(on_pinch, |app, factor: f32, degrees: f32, dx: f32, dy: f32| app.pinch(factor, degrees, dx, dy));
        cb!(on_twist_started, |app, x: f32, y: f32| app.twist_started(x, y));
        cb!(on_twist_ended, |app| app.twist_ended());
        cb!(on_gizmo_tool_picked, |app, tool: i32| app.set_gizmo_tool(tool));
        cb!(on_mirror, |app, axis: i32| app.mirror_selection(usize::try_from(axis).unwrap_or(0)));
        cb!(on_object_setting_edited, |app, key: SharedString, value: SharedString| app.object_setting_edited(&key, &value));
        cb!(on_object_setting_picked, |app, key: SharedString, index: i32| app.object_setting_picked(&key, index));
        cb!(on_object_setting_removed, |app, key: SharedString| app.object_setting_removed(&key));
        cb!(on_object_setting_added, |app, index: i32| app.object_setting_added(index));
        cb!(on_layer_profile_adaptive, |app, quality: f32| app.layer_profile_adaptive(quality));
        cb!(on_layer_profile_smooth, |app, radius: i32, keep_min: bool| app.layer_profile_smooth(radius, keep_min));
        cb!(on_layer_profile_reset, |app| app.layer_profile_reset());
        cb!(on_layer_paint_start, |app, right: bool, shift: bool, frac: f32| app.layer_paint_start(right, shift, frac));
        cb!(on_layer_paint_move, |app, right: bool, shift: bool, frac: f32| app.layer_paint_move(right, shift, frac));
        cb!(on_layer_paint_end, |app| app.layer_paint_end());
        cb!(on_layer_paint_hover, |app, frac: f32| app.layer_paint_hover(frac));
        cb!(on_layer_band_wheel, |app, delta: f32| app.layer_band_wheel(delta));
        cb!(on_layer_band_set, |app, mm: f32| app.layer_band_set(mm));
        cb!(on_scene_undo, |app| app.scene_undo(false));
        cb!(on_scene_redo, |app| app.scene_undo(true));
        cb!(on_select_all, |app| app.select_all());
        cb!(on_set_copies, |app, n: i32| app.set_copies(usize::try_from(n).unwrap_or(1)));
        cb!(on_fill_bed, |app| app.fill_bed());
        cb!(on_clear_plate, |app| app.clear_plate());
        cb!(on_add_model, |app| app.pick_model(false));
        cb!(on_export_package, |app| app.export());
        cb!(on_share_package, |app| app.share());
        cb!(on_profile_picked, |app, kind: i32, index: i32| app.profile_picked(kind, index));
        cb!(on_browse, |app, kind: i32| app.browse(kind));
        cb!(on_browse_filter, |app, q: SharedString| app.browse_filter(&q));
        cb!(on_browse_pick, |app, name: SharedString| app.browse_pick(&name));
        cb!(on_browse_delete, |app, name: SharedString| app.delete_imported(&name));
        cb!(on_import_profiles, |app| app.pick_profiles());
        cb!(on_plate_picked, |app, index: i32| {
            {
                let mut st = app.st.borrow_mut();
                let i = usize::try_from(index).unwrap_or(0).min(st.bed_types.len().saturating_sub(1));
                if let Some(&bed) = st.bed_types.get(i) {
                    st.bed = bed;
                    st.saved.plate = BedType::ALL.iter().position(|b| *b == bed).unwrap_or(0);
                }
            }
            app.put_other_changes();
            app.persist();
            app.settings_changed();
        });
        cb!(on_plate_clicked, |app, index: i32| {
            if let Ok(p) = usize::try_from(index) {
                app.plate_clicked(p);
            }
        });
        cb!(on_plate_add, |app| app.add_plate());
        cb!(on_plate_delete, |app, index: i32| app.delete_plate(usize::try_from(index).unwrap_or(usize::MAX)));
        cb!(on_plate_rename, |app, index: i32, name: SharedString| {
            app.rename_plate(usize::try_from(index).unwrap_or(usize::MAX), &name);
        });
        cb!(on_plate_arrange, |app, index: i32| {
            if let Ok(p) = usize::try_from(index) {
                app.set_active_plate(p);
                app.select(None);
                app.arrange_all();
            }
        });
        cb!(on_arrange_plates, |app| app.repack());
        cb!(on_pack_turn_changed, |app, on: bool| app.set_pack_turn(on));
        cb!(on_pack_cancel, |app| app.cancel_pack());
        cb!(on_plate_act, |app, index: i32, action: crate::PlateAction| {
            if let Ok(p) = usize::try_from(index) {
                app.plate_act(p, action);
            }
        });
        cb!(on_fit_view, |app, all: bool| app.frame_plates(all));
        cb!(on_slice_plate, |app| app.slice_active());
        cb!(on_slice_all, |app| app.slice_all());
        cb!(on_export_all, |app| app.export_all());
        self.install_notices();
        cb!(on_export_cancel, |app| {
            if std::mem::take(&mut app.st.borrow_mut().export_all_pending) {
                app.st.borrow_mut().export_all_path = None;
                app.show_export_waiting();
                app.notify(Level::Info, tr("Export all plates was cancelled."));
            }
        });
        cb!(on_send_plate_picked, |app, index: i32| {
            if let Ok(p) = usize::try_from(index) {
                app.set_active_plate(p);
            }
        });
        cb!(on_lite_edited, |app, which: SharedString, value: i32| app.lite_edited(&which, value));
        cb!(on_supports_toggled, |app, on: bool| {
            app.set_override("enable_support", if on { "1" } else { "0" });
        });
        cb!(on_brim_picked, |app, index: i32| {
            let v = BRIMS[usize::try_from(index).unwrap_or(0).min(BRIMS.len() - 1)];
            app.set_override("brim_type", v);
        });
        cb!(on_option_edited, |app, key: SharedString, value: SharedString| app.option_edited(&key, &value));
        cb!(on_option_picked, |app, key: SharedString, index: i32| {
            if let Some(v) = usize::try_from(index).ok().and_then(|i| settings::choice_value(&key, i)) {
                app.option_edited(&key, v);
            }
        });
        cb!(on_option_reset, |app, key: SharedString| {
            app.st.borrow_mut().overrides.reset(&key);
            app.overrides_changed();
        });
        cb!(on_search_options, |app, q: SharedString| {
            app.st.borrow_mut().search = q.to_string();
            app.refresh_settings();
        });
        cb!(on_mode_changed, |app| {
            app.st.borrow_mut().saved.advanced = app.ui.get_advanced();
            app.persist();
            app.refresh_settings();
        });
        cb!(on_preview_changed, |app| {
            app.all_paths_refresh();
            app.update_layer_label();
            app.request_render();
        });
        cb!(on_code_add, |app, kind: i32, slot: i32| app.code_add(kind, slot));
        cb!(on_code_delete, |app| app.code_delete());
        cb!(on_code_edit, |app| app.code_edit());
        cb!(on_code_to_pause, |app| app.code_to_pause());
        cb!(on_code_to_change, |app, slot: i32| app.code_to_change(slot));
        cb!(on_code_edit_done, |app, ok: bool| app.code_edit_done(ok));
        cb!(on_layers_changed, |app| {
            if app.all_on() {
                app.all_layers_moved();
            }
            app.update_layer_label();
            app.request_render();
        });
        cb!(on_all_plates_picked, |app, on: bool| app.all_plates_picked(on));
        cb!(on_viewport_changed, |app| app.request_render());
        cb!(on_pointer, |app, kind: i32, button: i32, x: f32, y: f32, shift: bool, ctrl: bool| {
            app.pointer(kind, button, x, y, gizmo_input::Keys { shift, ctrl });
        });
        cb!(on_scroll, |app, dy: f32, sized: bool| {
            if sized && app.painting() {
                app.paint_wheel(dy);
                return;
            }
            app.camera.borrow_mut().zoom(dy / 60.0);
            app.request_render();
        });
        cb!(on_paint_toggle, |app| app.paint_toggle());
        cb!(on_paint_changed, |app| app.paint_settings_changed());
        cb!(on_fuzzy_paint_toggle, |app| app.paint_toggle_target(PaintTarget::FuzzySkin));
        cb!(on_paint_clear, |app| app.paint_clear());
        cb!(on_undo, |app| app.undo_redo(false));
        cb!(on_redo, |app| app.undo_redo(true));
        cb!(on_paint_undo, |app| app.paint_undo(false));
        cb!(on_paint_redo, |app| app.paint_undo(true));
        cb!(on_save_project, |app| app.save_project());
        cb!(on_save_project_here, |app| {
            app.save_project_here();
        });
        {
            let weak = Rc::downgrade(self);
            self.ui.global::<crate::ui::Project>().on_bambu_toggled(move |on| {
                if let Some(app) = weak.upgrade() {
                    app.st.borrow_mut().saved.bambu_compatible = on;
                    app.st.borrow_mut().saved.save();
                }
            });
        }
        cb!(on_slot_add, |app| app.slot_add());
        cb!(on_slot_remove, |app, i: i32| app.slot_remove(usize::try_from(i).unwrap_or(0)));
        cb!(on_slot_colour, |app, i: i32, c: i32| {
            app.slot_colour(usize::try_from(i).unwrap_or(0), usize::try_from(c).unwrap_or(0));
        });
        cb!(on_slot_profile, |app, i: i32, p: i32| {
            app.slot_profile(usize::try_from(i).unwrap_or(0), usize::try_from(p).unwrap_or(0));
        });
        cb!(on_object_slot_cycle, |app, i: i32| {
            app.checkpoint();
            app.object_slot_cycle(usize::try_from(i).unwrap_or(0));
        });
        cb!(on_colour_mode_changed, |app| {
            // A view of the toolpaths kept (Bambu's Filament view): nothing
            // slices again.
            let by = app.ui.get_colour_by_filament();
            app.st.borrow_mut().by_filament = by;
            app.request_render();
        });
        cb!(on_object_clicked, |app, index: i32, shift: bool, ctrl: bool| {
            if let Ok(i) = usize::try_from(index) {
                app.list_click(i, shift, ctrl);
            }
        });
        cb!(on_delete_object, |app| app.delete_selected());
        cb!(on_duplicate_object, |app| app.duplicate_selected());
        cb!(on_arrange, |app| app.arrange_all());
        cb!(on_orient, |app| app.orient());
        cb!(on_center_object, |app| app.center_selection());
        cb!(on_drop_object, |app| {
            app.edit_selected(|o| {
                o.placement.rotation = nudl_model::rotation_from_euler_deg([0.0; 3]);
                o.placement.scale = [1.0; 3];
            });
        });
        cb!(on_transform_edited, |app, field: SharedString, value: f32| {
            app.transform_edited(&field, f64::from(value));
        });
        cb!(on_lay_mode_changed, |app| {
            let on = app.ui.get_lay_mode();
            app.st.borrow_mut().lay_mode = on;
            if on {
                app.lay_start();
            } else {
                app.lay_stop();
            }
        });
        cb!(on_escape, |app| {
            if app.gizmo_abort() {
                app.ui.set_hint(SharedString::new());
            } else if app.painting() {
                app.paint_leave();
            } else if app.st.borrow().lay_mode {
                app.st.borrow_mut().lay_mode = false;
                app.ui.set_lay_mode(false);
            } else if app.st.borrow().multi {
                app.end_multi();
            } else {
                app.select(None);
            }
        });
        cb!(on_printer_dialog_opened, |app| app.refresh_printers());
        cb!(on_printer_picked, |app, index: i32| app.printer_picked(index));
        cb!(on_printer_discover, |app| app.discover());
        cb!(on_printer_save, |app, name: SharedString, ip: SharedString, serial: SharedString, code: SharedString| {
            app.save_printer(&name, &ip, &serial, &code);
        });
        cb!(on_printer_forget, |app, index: i32| {
            let i = usize::try_from(index).unwrap_or(usize::MAX);
            {
                let mut st = app.st.borrow_mut();
                let saved = st.printers.len();
                if i < saved {
                    st.printers.remove(i);
                    printer::store(&st.printers);
                    st.printer = (!st.printers.is_empty()).then_some(0);
                } else if i - saved < st.found.len() {
                    st.found.remove(i - saved);
                }
            }
            app.refresh_printers();
        });
        cb!(on_send_to_printer, |app| app.send());
        cb!(on_send_to_connect, |app| app.send_connect());

        // Files dropped on the window open on the plate, next to what is
        // there; a new size keeps the title bar's maximise button in step
        // (a drag to the top of the screen maximises the window too).
        {
            let weak = Rc::downgrade(self);
            let resized = Rc::downgrade(self);
            crate::platform::on_window_events(
                ui.window(),
                move |path| {
                    if let Some(app) = weak.upgrade() {
                        app.dropped(path.to_path_buf());
                    }
                },
                move || {
                    #[cfg(not(target_os = "android"))]
                    if let Some(app) = resized.upgrade() {
                        crate::window_chrome::note_size(&app.ui);
                    }
                    #[cfg(target_os = "android")]
                    let _ = &resized;
                },
            );
        }

        // Startup time to the first frame on screen.
        let started = self.started;
        let first = Cell::new(true);
        let _ = ui.window().set_rendering_notifier(move |state, _| {
            if matches!(state, slint::RenderingState::AfterRendering) && first.replace(false) {
                eprintln!("[nudl-gui] first frame {:.0} ms after start", started.elapsed().as_secs_f64() * 1000.0);
            }
        });
    }

    /// Saves what the app remembers (mode, plate, overrides).
    fn persist(&self) {
        if self.shots.borrow().is_some() {
            return;
        }
        let mut st = self.st.borrow_mut();
        let process = st.names[1].clone();
        let map = st.overrides.map.clone();
        if map.is_empty() {
            st.saved.overrides.remove(&process);
        } else {
            st.saved.overrides.insert(process, map);
        }
        st.saved.save();
    }

    /// Remembers the window size (physical pixels), saved on exit (desktop).
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub(crate) fn remember_window(&self, size: (u32, u32)) {
        self.st.borrow_mut().saved.window = Some(size);
        self.persist();
    }

    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub(crate) fn saved_window(&self) -> Option<(u32, u32)> {
        self.st.borrow().saved.window
    }

    // ---------- Models ----------

    /// A `.gcode.3mf` opened as it is: the plate empties, its paths show
    /// (each plate's, with several) and it is what export and send take,
    /// until a model is opened.
    fn sliced_loaded(self: &Rc<Self>, path: &Path, file: crate::sliced::SlicedFile, load_ms: f64) {
        eprintln!(
            "[nudl-gui] opened sliced {} ({} plate(s); plate {}: {} layers, {} paths) in {load_ms:.0} ms",
            path.display(),
            file.plates.len(),
            file.plates.first().map_or(0, |p| p.number),
            file.first.as_ref().map_or(0, |f| f.layer_z.len()),
            file.paths,
        );
        self.paint_leave();
        self.paint_forget_history();
        self.forget_scene_history();
        self.debounce.stop();
        self.cancel_export_all();
        // Whatever slice is in flight no longer applies.
        self.slicer.submit(Vec::new());
        // Its plates show one at a time: "All plates" is off for it.
        self.all_forget();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file.gcode.3mf").to_owned();
        let stem = name
            .get(..name.len().saturating_sub(".gcode.3mf".len()))
            .filter(|s| !s.is_empty())
            .unwrap_or("file")
            .to_owned();
        {
            let mut st = self.st.borrow_mut();
            st.objects.clear();
            st.world.clear();
            st.selection.clear();
            st.multi = false;
            st.lay_mode = false;
            st.drag = None;
            st.gizmo = None;
            st.twist = None;
            st.tower = None;
            st.opened_at = None;
            st.plate_gen += 1;
            st.plates = plates::Plates::new();
            st.sliced = Some(stem);
            st.sliced_model.clone_from(&file.printer_model);
            st.sliced_package = Some(file.package.clone());
            st.sliced_plates = file.plates.clone();
            st.sliced_active = 0;
        }
        self.ui.set_lay_mode(false);
        self.ui.set_sliced_file(true);
        self.renderer.borrow_mut().forget_paths();
        self.refresh_scene();
        self.upload_model();
        if let Some(first) = file.first {
            self.show_sliced_preview(0, first);
        }
        self.ui.set_show_paths(true);
        self.notify_keyed("sliced", Level::Info, &self.ui.global::<crate::Strings>().get_sliced_note(), Vec::new());
        self.maybe_start_screenshots();
        self.shot_slice_done();
        self.maybe_export();
    }

    /// Shows plate `i` of the open sliced file: its preview (built on the
    /// loading thread) and what its header says.
    fn show_sliced_preview(self: &Rc<Self>, i: usize, preview: crate::sliced::PlatePreview) {
        let plate = {
            let mut st = self.st.borrow_mut();
            st.sliced_active = i;
            st.layer_z.clone_from(&preview.layer_z);
            st.sliced_plates.get(i).cloned()
        };
        let Some(plate) = plate else { return };
        let count = i32::try_from(preview.layer_starts.len().saturating_sub(1)).unwrap_or(0);
        self.renderer.borrow_mut().set_paths_offset([0.0, 0.0]);
        self.renderer
            .borrow_mut()
            .set_paths(SLICED_KEY + i as u64, &preview.segments, &preview.layer_starts);
        self.ui.set_layer_count(count);
        self.ui.set_layer_lo(0);
        self.ui.set_layer_hi((count - 1).max(0));
        self.ui.set_busy(false);
        self.ui.set_time_text(hms(plate.time_s).into());
        self.ui.set_weight_text(format!("{:.1} g", plate.grams).into());
        self.ui.set_layers_text(plate.layers.to_string().into());
        self.ui.set_changes_text(SharedString::new());
        self.ui.set_has_verdict(true);
        self.ui.set_verdict_ok(plate.ok);
        self.ui.set_verdict_detail(plate.finding.into());
        self.ui.set_can_export(true);
        let ((x0, y0, z0), (x1, y1, z1)) = preview.bounds;
        if x1 > x0 {
            *self.camera.borrow_mut() =
                OrbitCamera::framing(Vec3::new(x0 as f32, y0 as f32, z0 as f32), Vec3::new(x1 as f32, y1 as f32, z1 as f32));
        }
        self.refresh_scene();
        self.update_layer_label();
        self.request_render();
    }

    /// Plate `i` of the open sliced file, shown: its preview built on a
    /// thread from its G-code (a big plate takes a moment).
    fn sliced_plate_picked(self: &Rc<Self>, i: usize) {
        let (bytes, number) = {
            let st = self.st.borrow();
            let (Some(bytes), Some(p)) = (st.sliced_package.clone(), st.sliced_plates.get(i)) else { return };
            (bytes, p.number)
        };
        if self.renderer.borrow_mut().show_paths(SLICED_KEY + i as u64) {
            let layer_z = self.st.borrow().sliced_plates[i].layer_z.to_vec();
            {
                let mut st = self.st.borrow_mut();
                st.sliced_active = i;
                st.layer_z = layer_z;
            }
            let plate = self.st.borrow().sliced_plates[i].clone();
            let count = i32::try_from(self.st.borrow().layer_z.len()).unwrap_or(0);
            self.ui.set_layer_count(count);
            self.ui.set_layer_lo(0);
            self.ui.set_layer_hi((count - 1).max(0));
            self.ui.set_time_text(hms(plate.time_s).into());
            self.ui.set_weight_text(format!("{:.1} g", plate.grams).into());
            self.ui.set_layers_text(plate.layers.to_string().into());
            self.ui.set_verdict_ok(plate.ok);
            self.ui.set_verdict_detail(plate.finding.into());
            self.refresh_scene();
            self.update_layer_label();
            self.request_render();
            return;
        }
        self.ui.set_busy(true);
        std::thread::spawn(move || {
            let preview = crate::sliced::plate_preview(&bytes, number);
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| {
                    if app.st.borrow().sliced.is_none() {
                        return;
                    }
                    match preview {
                        Some(p) => app.show_sliced_preview(i, p),
                        None => app.ui.set_busy(false),
                    }
                });
            });
        });
    }

    /// Leaves the sliced-file mode (a model opened, the plate cleared).
    fn leave_sliced(&self) {
        let was = self.st.borrow_mut().sliced.take().is_some();
        if !was {
            return;
        }
        {
            let mut st = self.st.borrow_mut();
            st.sliced_package = None;
            st.sliced_plates.clear();
            st.sliced_active = 0;
        }
        self.ui.set_sliced_file(false);
        self.renderer.borrow_mut().forget_paths();
        self.ui.set_layer_count(0);
        self.ui.set_show_paths(false);
        self.ui.set_has_verdict(false);
        self.ui.set_can_export(false);
        self.ui.set_time_text(SharedString::new());
        self.ui.set_weight_text(SharedString::new());
        self.ui.set_layers_text(SharedString::new());
        self.forget_notice("sliced");
    }

    fn objects_loaded(self: &Rc<Self>, source: &open::Source, project: LoadedProject, replace: bool, load_ms: f64) {
        let on_ui = Instant::now();
        let LoadedProject { objects, world, plates: file_plates, notes, placed, colours } = project;
        let notes = &notes;
        let what = if source.files > 1 {
            format!("{} files from {}", source.files, source.first.parent().map_or_else(String::new, |d| d.display().to_string()))
        } else {
            source.first.display().to_string()
        };
        eprintln!("[nudl-gui] loaded {what} ({} object(s) on {} plate(s)) in {load_ms:.0} ms", objects.len(), file_plates.len());
        self.paint_leave();
        self.paint_forget_history();
        // A model ends the sliced file: it starts a fresh plate.
        let replace = replace || self.st.borrow().sliced.is_some();
        if replace {
            // The plate before goes: what was told of it, to the history.
            self.notices.borrow_mut().dismiss_project();
            self.refresh_notices();
            self.forget_scene_history();
            self.cancel_export_all();
        } else if !(self.st.borrow().arranging && self.st.borrow().arranging_new.is_some()) {
            // A load landing while the last one's objects are still being
            // arranged joins its undo step (undo never stops on objects not
            // in their places yet).
            self.checkpoint();
        }
        self.leave_sliced();
        // A project of several plates opened in place of the plate keeps
        // them, each object where it stood on its plate.
        let keep_plates = replace && placed && source.files == 1;
        // A `.bread` opened alone is what Save writes back into.
        let origin = (source.files == 1 && nudl_model::bread::is_bread_file(&source.first))
            .then(|| objects.iter().find_map(|o| o.bread.as_ref().map(|l| Arc::clone(&l.origin))))
            .flatten();
        let first_new;
        {
            let mut st = self.st.borrow_mut();
            if replace {
                st.objects.clear();
                st.world.clear();
                st.plates = plates::Plates::new();
                if keep_plates {
                    st.plates.list = file_plates;
                } else if let Some(p) = file_plates.into_iter().next() {
                    st.plates.list = vec![p];
                }
                st.project = Some(source.name.clone());
                st.bread = origin;
            } else if st.objects.is_empty() {
                // Added to an empty plate: named as if opened.
                st.project = Some(source.name.clone());
                st.bread = origin;
            }
            first_new = st.objects.len();
            st.objects.extend(objects);
            st.world.extend(world);
            st.selection.clear();
            st.multi = false;
        }
        // New objects go where there is room (on the arrange's thread, once
        // in place below); a fresh plate keeps the file's own layout when
        // it fits.
        let arrange = !keep_plates && (first_new > 0 || source.files > 1 || !self.all_on_bed(first_new));
        if replace {
            self.frame_plates(keep_plates);
        }
        let strings = self.ui.global::<crate::Strings>();
        if source.project_file {
            // Read on the loading thread (a 20-Benchy project is 44 MB).
            let colours = colours.unwrap_or_default();
            let count = self.st.borrow().plates.count();
            let plates = if keep_plates && count > 1 { vec![fill(tr("Its {} plates came with their objects and names."), &[&count])] } else { Vec::new() };
            self.notify_with(Level::Info, tr("Opened the 3MF's geometry only: your printer, filament and process stay as they were."), plates);
            if colours.painted {
                self.notify(Level::Warning, tr("Its painted colors do not print: nudl prints each object with its filament."));
            }
            if self.st.borrow().objects[first_new..].iter().any(Object::has_volumes) {
                self.notify(Level::Info, &strings.get_volumes_loaded());
            }
            let object_only = {
                let st = self.st.borrow();
                nudl_model::volumes::object_only_settings(
                    st.objects[first_new..].iter().map(|o| (o.name.as_str(), o.settings.as_slice(), o.layer_ranges.as_slice())),
                )
            };
            for (name, keys) in &object_only {
                self.gather(
                    "object-settings",
                    Level::Warning,
                    (
                        tr("1 object has settings of its own that nudl prints with the plate's (its other settings apply)"),
                        tr("{} objects have settings of their own that nudl prints with the plate's (their other settings apply)"),
                    ),
                    format!("{name}: {}", keys.join(", ")),
                );
            }
            // Its pauses, filament changes and G-code by layer (Bambu's
            // slider marks) came with its plates.
            let marks: usize = if replace { self.st.borrow().plates.list.iter().map(|p| p.custom_gcodes.items.len()).sum() } else { 0 };
            if marks > 0 {
                self.notify(Level::Info, &fill(tr("It has {} pauses, filament changes or G-code by layer: they are on the layer slider of Toolpaths."), &[&marks]));
            }
            // Filament changes by height that will not print (Bambu's rule,
            // `Info::tool_changes`), told as they were before #48.
            let skipped = if replace {
                let st = self.st.borrow();
                let filaments = st.extra_slots.len() + 1;
                st.plates
                    .list
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| i.custom_gcodes.items.iter().any(|c| c.kind == nudl_model::custom_gcode::Kind::ToolChange))
                    .find_map(|(p, i)| i.custom_gcodes.tool_changes_skipped(filaments, layer_codes::object_filaments(&st, &st.printed_on(p))))
            } else {
                None
            };
            match skipped {
                Some(nudl_model::custom_gcode::Skipped::OneFilament) => self.notify(
                    Level::Info,
                    tr("Its filament changes by height need several filaments: add them under Filaments, or it prints in one color."),
                ),
                Some(nudl_model::custom_gcode::Skipped::ObjectsOnSeveral) => {
                    self.notify(Level::Warning, tr("Its filament changes by height do not apply: its objects print with several filaments."));
                }
                Some(nudl_model::custom_gcode::Skipped::OtherMode) => {
                    self.notify(Level::Warning, tr("Its filament changes by height were made for objects on several filaments: they do not apply."));
                }
                None => {}
            }
        }
        if self.st.borrow().objects[first_new..].iter().any(Object::has_support_paint) {
            self.notify(Level::Info, &strings.get_paint_supports_loaded());
        }
        // What the loader left out (a .bread file's resin supports, for one).
        for n in notes {
            self.notify(Level::Warning, n);
        }
        // Meshes with errors Bambu would see were repaired as they loaded:
        // one notice, its details naming them.
        let repaired: Vec<(String, nudl_model::Repaired)> = self.st.borrow().objects[first_new..]
            .iter()
            .filter_map(|o| o.repaired.clone().filter(|r| !r.quiet).map(|r| (o.name.clone(), r)))
            .collect();
        for (name, r) in repaired {
            // Caliper's repairs and nudl's own gather apart: the title names
            // who repaired them.
            let (one, many) = repaired_titles(r.caliper.as_deref());
            let key = if r.caliper.is_some() { "repaired-caliper" } else { "repaired" };
            self.gather(key, Level::Warning, (&one, &many), repair_item(&name, &r));
        }
        self.ui.set_show_paths(false);
        self.plate_changed();
        if arrange {
            let packing = self.st.borrow().pack_cancel.clone();
            match (load_during_pack(packing.is_some(), replace), packing) {
                // A pack in flight would not know them: it stops, and packs
                // again with them.
                (LoadAction::Repack, Some(stop)) => {
                    stop.store(true, std::sync::atomic::Ordering::Relaxed);
                    self.st.borrow_mut().repack_again = true;
                }
                // Another project: the pack was the old one's; it stops,
                // and the new one is arranged as any opened project.
                (LoadAction::StopAndArrange, Some(stop)) => {
                    stop.store(true, std::sync::atomic::Ordering::Relaxed);
                    {
                        let mut st = self.st.borrow_mut();
                        st.pack_cancel = None;
                        st.repack_again = false;
                    }
                    self.end_pack_ui();
                    self.arrange_new(first_new);
                }
                _ => self.arrange_new(first_new),
            }
        } else {
            self.settle_bread();
        }
        self.show_bread_origin(replace || first_new == 0);
        self.project_landed(source, replace);
        // Nothing prints on the active plate: no first preview to time.
        if self.active_key().is_none() && !self.st.borrow().arranging {
            self.st.borrow_mut().opened_at = None;
        }
        eprintln!("[nudl-gui] model in place on the UI thread in {:.0} ms", on_ui.elapsed().as_secs_f64() * 1000.0);
    }

    /// The active plate's printable area (its bounding rectangle, where it
    /// lies): `(min, max)`. Plate 1's is the machine's own.
    fn bed_rect(&self) -> ([f64; 2], [f64; 2]) {
        let st = self.st.borrow();
        st.layout().rect(st.plates.active)
    }

    fn bed_center(&self) -> [f64; 2] {
        let (lo, hi) = self.bed_rect();
        [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]
    }

    /// Whether every object from `from` on prints where it is.
    fn all_on_bed(&self, from: usize) -> bool {
        let st = self.st.borrow();
        (from..st.objects.len()).all(|i| st.printable(i))
    }

    /// Says where a file went (success) or why it could not (error).
    /// Objects of a `.bread` file take where they stand now as where the
    /// file has them (once their load has landed and been arranged).
    pub(super) fn settle_bread(&self) {
        for o in &mut self.st.borrow_mut().objects {
            o.settle_bread();
        }
    }

    fn tell_saved(&self, saved: Result<String, String>) {
        match saved {
            Ok(text) => self.notify_lasting(Level::Success, &text),
            Err(text) => self.notify_lasting(Level::Error, &text),
        }
    }

    /// Tells which objects an arrange found no room for (in place of what
    /// the last one told), by name; `parked` when a pack put them in front
    /// of the plates (an arrange leaves them where they were).
    pub(super) fn tell_no_room(&self, which: impl Iterator<Item = usize>, parked: bool) {
        let names: Vec<String> = {
            let st = self.st.borrow();
            which.filter_map(|i| st.objects.get(i).map(|o| o.name.clone())).collect()
        };
        self.forget_notice("no-room");
        for name in names {
            self.gather("no-room", Level::Warning, no_room_titles(parked), name);
        }
    }

    /// The gap every arrange keeps between objects: Bambu's "auto" spacing
    /// (its arrange's default), the room supports take: 6 mm a side with
    /// normal supports, 12 with tree supports (their branches); without,
    /// Bambu lets objects touch and nudl keeps 2 mm (their brims may still
    /// meet, as in Bambu).
    pub(super) fn arrange_gap(&self) -> f64 {
        arrange_spacing(&self.effective()).0
    }

    /// The margin every arrange keeps from the bed's edge: Bambu shrinks the
    /// bed by half the room supports take (`get_shrink_bedpts`:
    /// `brim_skirt_distance / 2`), so their first layer stays on it: 3 mm
    /// with normal supports, 12 with tree supports, none without.
    pub(super) fn arrange_edge(&self) -> f64 {
        arrange_spacing(&self.effective()).1
    }

    /// A fill bed's bed (`lo`..`hi`) and gap: the arrange's gap, no margin
    /// at the bed's edge ([`fill_spacing`]).
    pub(super) fn fill_params(&self, lo: [f64; 2], hi: [f64; 2]) -> ArrangeParams {
        let (gap, edge) = fill_spacing(&self.effective());
        arrange_params(lo, hi, gap, edge)
    }

    /// The arrange's bed and gap on plate `p`.
    fn plate_params(&self, p: usize) -> ArrangeParams {
        let (lo, hi) = self.st.borrow().layout().rect(p);
        arrange_params(lo, hi, self.arrange_gap(), self.arrange_edge())
    }

    /// Every object as an arrange item: the `movable` ones go where the
    /// arrange puts them, the others stay, obstacles on their plate (none
    /// for an object on no plate); the prime tower of each plate in `on`.
    fn arrange_items(&self, movable: &dyn Fn(usize) -> bool, on: &[usize]) -> Vec<PlateItem> {
        // Bambu's align_to_y_axis on a bed slinger (the A1 is "i3").
        if self.st.borrow().profiles[0].str("printer_structure") == Some("i3") {
            let mut st = self.st.borrow_mut();
            for i in 0..st.objects.len() {
                if movable(i) && st.objects[i].align_to_y_axis() {
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                }
            }
        }
        let st = self.st.borrow();
        let mut items: Vec<PlateItem> = st
            .objects
            .iter()
            .enumerate()
            .map(|(i, o)| PlateItem {
                footprint: o.footprint(),
                fixed: (!movable(i)).then(|| st.plate_of(i).unwrap_or(usize::MAX)),
            })
            .collect();
        for &p in on {
            items.extend(self.tower_item_on(&st, p).map(|t| PlateItem {
                footprint: t.footprint,
                fixed: Some(p),
            }));
        }
        items
    }

    /// Puts the arrange's result on the first `count` objects (the rest are
    /// prime towers), adding the plates it filled; returns how many found
    /// no room.
    fn apply_arrange(&self, placed: &[OnPlate], count: usize) -> usize {
        let mut guard = self.st.borrow_mut();
        let st = &mut *guard;
        let mut no_room = 0;
        let mut last = 0;
        for (i, p) in placed.iter().enumerate().take(count) {
            match p {
                OnPlate::Moved { plate, by } => {
                    st.objects[i].placement.position[0] += by[0];
                    st.objects[i].placement.position[1] += by[1];
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                    last = last.max(*plate);
                }
                OnPlate::NoRoom => no_room += 1,
                OnPlate::Fixed => {}
            }
        }
        while st.plates.list.len() <= last && st.plates.list.len() < MAX_PLATES {
            st.plates.list.push(PlateInfo::default());
        }
        no_room
    }

    /// The objects from `from` on (opened, duplicated, copies) go where
    /// there is room, the others fixed: onto the active plate first, then
    /// the plates after it, then new plates (Bambu adds plates when nothing
    /// fits). On the arrange's thread (seconds with many objects on a
    /// phone); they slide from where they were put, in the undo step the
    /// caller took.
    fn arrange_new(self: &Rc<Self>, from: usize) {
        let (count, active, n) = {
            let st = self.st.borrow();
            (st.plates.count(), st.plates.active, st.objects.len())
        };
        if from >= n {
            return;
        }
        // Objects of an earlier load still waiting for their places (its
        // arrange is overtaken, the plate having changed) go with these.
        let from = match self.st.borrow().arranging_new {
            Some(earlier) if self.st.borrow().arranging => from.min(earlier),
            _ => from,
        };
        self.st.borrow_mut().arranging_new = Some(from);
        // An arrange the user asked for is overtaken: say so (its result
        // would no longer fit the plate).
        let overtaken = {
            let st = self.st.borrow();
            if st.arranging { overtaken_text(st.arrange_scope) } else { None }
        };
        if let Some(text) = overtaken {
            self.notify(Level::Info, text);
        }
        // Not onto a locked plate (Bambu's arrange leaves it alone).
        let order: Vec<usize> = {
            let st = self.st.borrow();
            (active..count).chain(0..active).filter(|&p| !st.plates.list.get(p).is_some_and(|i| i.locked)).collect()
        };
        let plan = PlatePlan { order, new_from: count, max_plates: MAX_PLATES };
        self.arrange_in_background(&|i| i >= from, plan, ArrangeScope::New);
    }

    /// "Arrange" (this plate): the selected objects around the others,
    /// which stay where they are, or every object of the active plate when
    /// none is selected; what does not fit stays where it was. The NFP
    /// arrange takes seconds on a phone with many objects (Android kills an
    /// app blocked ~5 s), so it runs on a thread and applies only to the
    /// plate it started from; the objects slide to their places, one undo
    /// step.
    fn arrange_all(self: &Rc<Self>) {
        let active = self.st.borrow().plates.active;
        if self.refuse_locked(active) {
            return;
        }
        let (active, chosen) = {
            let st = self.st.borrow();
            if st.objects.is_empty() || st.arranging || st.filling {
                return;
            }
            // A selection's objects on a locked plate stay (Bambu's).
            let chosen: Option<Vec<usize>> = if st.selection.is_empty() { Some(st.objects_on(active)) } else { st.unlocked_selection() };
            (active, chosen)
        };
        let Some(chosen) = chosen else {
            self.notify(Level::Info, tr("All the selected objects are on a locked plate: they cannot be arranged."));
            return;
        };
        if chosen.is_empty() {
            return;
        }
        let some = !self.st.borrow().selection.is_empty();
        let count = self.st.borrow().plates.count();
        let plan = PlatePlan { order: vec![active], new_from: count, max_plates: count };
        self.arrange_in_background(&|i| chosen.contains(&i), plan, if some { ArrangeScope::Selected } else { ArrangeScope::Plate });
    }

    /// An arrange on a thread: the objects' footprints, the turn along Y,
    /// the arrange and the moved objects' meshes all off the UI thread
    /// (seconds with 200 objects), which only takes the objects (their
    /// meshes are `Arc`s) and puts the result back.
    fn arrange_in_background(self: &Rc<Self>, movable: &dyn Fn(usize) -> bool, plan: PlatePlan, scope: ArrangeScope) {
        // New objects: the caller's undo step holds them already.
        let before = (scope != ArrangeScope::New).then(|| self.snapshot());
        let starts: Vec<[f64; 2]> = self.st.borrow().objects.iter().map(|o| o.placement.position).collect();
        let towers: Vec<PlateItem> = {
            let st = self.st.borrow();
            plan.order
                .iter()
                .filter_map(|&p| self.tower_item_on(&st, p).map(|t| PlateItem { footprint: t.footprint, fixed: Some(p) }))
                .collect()
        };
        let (objects, plate_of, count, generation) = {
            let mut st = self.st.borrow_mut();
            st.arranging = true;
            st.arrange_run += 1;
            st.arrange_scope = Some(scope);
            st.pending = before;
            let plate_of = st.members();
            (st.objects.clone(), plate_of, st.objects.len(), (st.plate_gen, st.arrange_run))
        };
        let movable: Vec<bool> = (0..count).map(movable).collect();
        let moving = movable.iter().filter(|m| **m).count();
        let align = self.st.borrow().profiles[0].str("printer_structure") == Some("i3");
        let params: Vec<ArrangeParams> = (0..MAX_PLATES).map(|p| self.plate_params(p)).collect();
        self.ui.set_busy(true);
        let t = Instant::now();
        let run = generation.1;
        std::thread::spawn(move || {
            use rayon::prelude::*;
            let mut answer = crate::guard::Answer::new(move || {
                let _ = slint::invoke_from_event_loop(move || with_app(|app| app.arrange_failed(run)));
            });
            let mut objects = objects;
            // Bambu's align_to_y_axis on a bed slinger (the A1 is "i3").
            let turned: Vec<bool> =
                objects.par_iter_mut().zip(&movable).map(|(o, &m)| m && align && o.align_to_y_axis()).collect();
            let items: Vec<PlateItem> = objects
                .par_iter()
                .zip(&movable)
                .zip(&plate_of)
                .map(|((o, &m), p)| PlateItem {
                    footprint: o.footprint(),
                    fixed: (!m).then(|| p.unwrap_or(usize::MAX)),
                })
                .chain(towers)
                .collect();
            let placed = nudl_model::arrange_plates(&items, |p| params[p.min(params.len() - 1)], &plan, true);
            // Each moved or turned object's new placement and mesh.
            let moved: Vec<(usize, nudl_model::Placement, Arc<WorldMesh>)> = objects
                .par_iter_mut()
                .enumerate()
                .filter_map(|(i, o)| {
                    let by = match placed.get(i) {
                        Some(OnPlate::Moved { by, .. }) => *by,
                        _ if turned[i] => [0.0, 0.0],
                        _ => return None,
                    };
                    o.placement.position[0] += by[0];
                    o.placement.position[1] += by[1];
                    Some((i, o.placement, Arc::new(o.world_mesh())))
                })
                .collect();
            answer.disarm();
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| app.arrange_all_done(generation, count, &placed, &moved, &starts, scope, moving, t));
            });
        });
    }

    /// An arrange is back: the objects move (sliding from where they were,
    /// `starts`), unless the plate changed.
    #[allow(clippy::too_many_arguments)]
    fn arrange_all_done(
        self: &Rc<Self>,
        generation: (u64, u64),
        count: usize,
        placed: &[OnPlate],
        moved: &[(usize, nudl_model::Placement, Arc<WorldMesh>)],
        starts: &[[f64; 2]],
        scope: ArrangeScope,
        moving: usize,
        t: Instant,
    ) {
        // A later arrange took over: its own result comes.
        if self.st.borrow().arrange_run != generation.1 {
            return;
        }
        let before = self.st.borrow_mut().pending.take();
        {
            let mut st = self.st.borrow_mut();
            st.arranging = false;
            st.arranging_new = None;
            st.arrange_scope = None;
            if st.plate_gen != generation.0 || st.objects.len() != count {
                drop(st);
                self.ui.set_busy(false);
                self.notify(Level::Info, tr("Not arranged: the plate changed while arranging."));
                self.settle_bread();
                self.arrange_ended();
                return;
            }
        }
        let t_apply = Instant::now();
        let plates_before = self.st.borrow().plates.count();
        let no_room = {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            for (i, placement, world) in moved {
                st.objects[*i].placement = *placement;
                st.world[*i] = world.clone();
            }
            // What a load brought now stands where its file is taken to
            // have it (`.bread`: later moves are edits to save).
            for o in &mut st.objects {
                o.settle_bread();
            }
            let last = placed.iter().take(count).filter_map(|p| if let OnPlate::Moved { plate, .. } = p { Some(*plate) } else { None }).max();
            while last.is_some_and(|l| st.plates.list.len() <= l) && st.plates.list.len() < MAX_PLATES {
                st.plates.list.push(PlateInfo::default());
            }
            placed.iter().take(count).filter(|p| **p == OnPlate::NoRoom).count()
        };
        let apply_ms = t_apply.elapsed().as_secs_f64() * 1000.0;
        let plates_now = self.st.borrow().plates.count();
        eprintln!(
            "[nudl-gui] arrange {moving} object(s) ({scope:?}) in {:.0} ms (background), {plates_now} plate(s); applied on the UI thread in {apply_ms:.1} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
        if let Some(before) = before {
            self.record_step(before);
        }
        self.tell_no_room(placed.iter().take(count).enumerate().filter(|(_, p)| **p == OnPlate::NoRoom).map(|(i, _)| i), false);
        let _ = no_room;
        let moved = self.slide_from(starts, None);
        if moved > 0 {
            let mut text = match scope {
                ArrangeScope::Selected => fill(tr("Arranged {} selected object(s) around the others"), &[&moving]),
                ArrangeScope::Plate => fill(tr("Arranged {} object(s)"), &[&moving]),
                ArrangeScope::New if plates_now > plates_before => String::new(),
                ArrangeScope::New | ArrangeScope::Orient => {
                    self.plate_changed();
                    return;
                }
            };
            if plates_now > plates_before {
                let more = fill(tr(" ({} new plate(s))"), &[&(plates_now - plates_before)]);
                text.push_str(if text.is_empty() { more.trim_start() } else { &more });
            }
            self.ui.set_hint(text.into());
            self.clear_hint_later();
        }
        self.plate_changed();
    }

    /// An arrange or an orient ended without changing the plate: a slice
    /// asked for meanwhile goes out now. (One that changed it slices
    /// through `plate_changed`.)
    pub(super) fn arrange_ended(self: &Rc<Self>) {
        if std::mem::take(&mut self.st.borrow_mut().slice_held) {
            self.submit_slices();
        } else {
            self.show_busy();
        }
    }

    /// Auto-orients the selected objects, or every object when none is.
    fn orient(self: &Rc<Self>) {
        let angle = self.effective().f64_or("support_threshold_angle", 30.0);
        let t = Instant::now();
        let before = self.snapshot();
        let which: Option<Vec<usize>> = {
            let st = self.st.borrow();
            if st.selection.is_empty() {
                // Every object, but a locked plate's (Bambu's orient all).
                Some(
                    (0..st.objects.len())
                        .filter(|&i| !st.plate_of(i).and_then(|p| st.plates.list.get(p)).is_some_and(|p| p.locked))
                        .collect(),
                )
            } else {
                // A selection's objects on a locked plate stay (Bambu's).
                st.unlocked_selection()
            }
        };
        let Some(which) = which else {
            self.notify(Level::Info, tr("All the selected objects are on a locked plate: they cannot be auto-oriented."));
            return;
        };
        let turned = {
            let mut st = self.st.borrow_mut();
            let mut n = 0;
            for i in which {
                if st.objects[i].auto_orient(angle) {
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                    n += 1;
                }
            }
            n
        };
        eprintln!(
            "[nudl-gui] orient: {turned} turned in {:.0} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
        if turned > 0 {
            self.record_step(before);
            self.plate_changed();
        } else {
            self.notify(Level::Info, tr("It was already in the best orientation."));
        }
    }

    /// Selects object `index` alone (or nothing), ending multi-select.
    fn select(self: &Rc<Self>, index: Option<usize>) {
        {
            let mut st = self.st.borrow_mut();
            st.multi = false;
            st.anchor = index;
        }
        self.set_selection(index.into_iter().collect());
    }

    /// The selection becomes `which` (its last one is the main one).
    fn set_selection(self: &Rc<Self>, which: Vec<usize>) {
        // Another selection: a variable layer height stroke under way is
        // dropped and the phone's paint action is back to none (the sheet
        // scrolls again).
        if self.st.borrow().selection != which {
            self.layer_paint_abort();
            self.ui.set_layer_paint_mode(0);
        }
        let changed = {
            let mut st = self.st.borrow_mut();
            let n = st.objects.len();
            let mut new: Vec<usize> = Vec::with_capacity(which.len());
            for i in which {
                if i < n && !new.contains(&i) {
                    new.push(i);
                }
            }
            let changed = st.selected() != new.last().copied();
            st.selection = new;
            changed
        };
        self.refresh_scene();
        // Painting follows the selection.
        if changed && self.painting() {
            self.paint_leave();
            self.paint_enter();
        }
        self.upload_model();
        self.request_render();
    }

    /// Deletes the selected objects.
    fn delete_selected(self: &Rc<Self>) {
        if self.st.borrow().selection.is_empty() {
            return;
        }
        self.checkpoint();
        let removed = {
            let mut st = self.st.borrow_mut();
            let mut which = std::mem::take(&mut st.selection);
            st.multi = false;
            which.sort_unstable();
            for &i in which.iter().rev() {
                st.objects.remove(i);
                st.world.remove(i);
            }
            !which.is_empty()
        };
        if removed {
            self.paint_forget_history();
            self.plate_changed();
        }
    }

    /// Duplicates the selected objects: the copies go where there is room
    /// and become the selection.
    fn duplicate_selected(self: &Rc<Self>) {
        if self.st.borrow().selection.is_empty() || self.st.borrow().filling {
            return;
        }
        self.checkpoint();
        let (first_new, n) = {
            let mut st = self.st.borrow_mut();
            let first_new = st.objects.len();
            for i in st.selection.clone() {
                let copy = st.objects[i].clone();
                let w = st.world[i].clone();
                st.objects.push(copy);
                st.world.push(w);
            }
            (first_new, st.objects.len())
        };
        self.paint_forget_history();
        self.st.borrow_mut().selection = (first_new..n).collect();
        self.plate_changed();
        self.arrange_new(first_new);
    }

    /// Applies `f` to each selected object and updates the plate.
    fn edit_selected(self: &Rc<Self>, f: impl Fn(&mut Object)) {
        if self.st.borrow().selection.is_empty() {
            return;
        }
        self.checkpoint();
        {
            let mut st = self.st.borrow_mut();
            for i in st.selection.clone() {
                f(&mut st.objects[i]);
                st.world[i] = Arc::new(st.objects[i].world_mesh());
            }
        }
        self.plate_changed();
    }

    /// Applies `f` to the main selected object and updates the plate.
    fn edit_main(self: &Rc<Self>, f: impl FnOnce(&mut Object)) {
        if self.st.borrow().selected().is_none() {
            return;
        }
        self.checkpoint();
        {
            let mut st = self.st.borrow_mut();
            let Some(i) = st.selected() else { return };
            f(&mut st.objects[i]);
            st.world[i] = Arc::new(st.objects[i].world_mesh());
        }
        self.plate_changed();
    }

    fn transform_edited(self: &Rc<Self>, field: &str, value: f64) {
        let lock = self.ui.get_scale_lock();
        // X and Y are on the object's plate.
        let at = {
            let st = self.st.borrow();
            st.selected().and_then(|i| st.plate_of(i)).map_or([0.0; 2], |p| st.layout().offset(p))
        };
        self.edit_main(|o| {
            let p = &mut o.placement;
            match field {
                "x" => p.position[0] = value + at[0],
                "y" => p.position[1] = value + at[1],
                "rx" | "ry" | "rz" => {
                    let mut e = nudl_model::euler_deg(&p.rotation);
                    let k = match field {
                        "rx" => 0,
                        "ry" => 1,
                        _ => 2,
                    };
                    e[k] = value;
                    p.rotation = nudl_model::rotation_from_euler_deg(e);
                }
                "scale" => {
                    let s = (value / 100.0).max(0.001);
                    p.scale = [s; 3];
                }
                "sx" | "sy" | "sz" => {
                    // Locked: the other sizes follow (Bambu's scale lock);
                    // unlocked only this one.
                    let k = match field {
                        "sx" => 0,
                        "sy" => 1,
                        _ => 2,
                    };
                    let now = o.size()[k];
                    if now > 1e-6 && value > 0.0 {
                        let f = value / now;
                        if lock {
                            o.placement.scale = o.placement.scale.map(|s| (s * f).max(0.001));
                        } else {
                            let j = crate::gizmo::drag::local_axis_along(&o.placement.rotation, k);
                            o.placement.scale[j] = (o.placement.scale[j] * f).max(0.001);
                        }
                    }
                }
                "px" | "py" | "pz" => {
                    // Scale along a world axis, %; locked: all three.
                    let k = match field {
                        "px" => 0,
                        "py" => 1,
                        _ => 2,
                    };
                    let now = transform::world_scale_pct(&o.placement, k);
                    if now > 1e-9 && value > 0.0 {
                        let f = value / now;
                        if lock {
                            o.placement.scale = o.placement.scale.map(|s| (s * f).max(0.001));
                        } else {
                            let j = crate::gizmo::drag::local_axis_along(&o.placement.rotation, k);
                            o.placement.scale[j] = (o.placement.scale[j] * f).max(0.001);
                        }
                    }
                }
                _ => {}
            }
        });
    }

    /// After objects moved, turned, came or went: the list, the 3D view, the
    /// active plate's slice (kept when its plate did not change) and a new
    /// one when it did.
    fn plate_changed(self: &Rc<Self>) {
        self.leave_sliced();
        self.st.borrow_mut().plate_gen += 1;
        self.prune_results();
        self.refresh_scene();
        self.paint_plate_changed();
        self.upload_model();
        self.show_active_result();
        self.schedule_slice();
        self.request_render();
    }

    /// A setting, the plate type or the filaments changed: every plate is
    /// another slice.
    fn settings_changed(self: &Rc<Self>) {
        self.prune_results();
        self.refresh_scene();
        self.show_active_result();
        self.schedule_slice();
    }

    /// The object list, the plates, the transform fields and the plate's
    /// name.
    fn refresh_scene(&self) {
        self.refresh_plate_rows();
        self.codes_refresh();
        let st = self.st.borrow();
        let mut outside_count = 0;
        let rows: Vec<ObjectRow> = st
            .objects
            .iter()
            .enumerate()
            .map(|(i, o)| {
                let out = !st.printable(i);
                outside_count += i32::from(out);
                ObjectRow {
                    name: o.name.clone().into(),
                    selected: st.selection.contains(&i),
                    outside: out,
                    slot: i32::try_from(o.slot()).unwrap_or(0) + 1,
                    colour: slint_colour(&slot_colour(&st, o.slot())),
                    multi_part: o.slots().len() > 1,
                    plate: st.plate_of(i).and_then(|p| i32::try_from(p).ok()).unwrap_or(-1),
                    own_settings: !o.settings.is_empty() || !o.layer_ranges.is_empty() || !o.layer_height_profile.is_empty(),
                }
            })
            .collect();
        self.ui.set_objects(ModelRc::new(VecModel::from(rows)));
        self.ui.set_outside_count(outside_count);
        self.ui.set_has_model(!st.objects.is_empty() || st.sliced.is_some());
        self.ui.set_model_name(match &st.sliced {
            Some(stem) => format!("{stem}.gcode.3mf").into(),
            // Several plates or objects: the project's name (the folder of
            // files opened together, the 3MF's), not its first object's.
            None => st.project.clone().filter(|_| st.plates.count() > 1 || st.objects.len() > 1).unwrap_or_else(|| plate_name(&st.objects)).into(),
        });
        // The open sliced file's plates, for the switcher.
        if st.sliced.is_some() {
            self.ui.set_active_plate(i32::try_from(st.sliced_active).unwrap_or(0));
            self.ui.set_plates(ModelRc::new(VecModel::from(plates::sliced_rows(&st))));
        }
        self.ui
            .set_selected_index(st.selected().and_then(|i| i32::try_from(i).ok()).unwrap_or(-1));
        self.ui.set_selected_count(i32::try_from(st.selection.len()).unwrap_or(0));
        self.ui.set_multi_mode(st.multi);
        let has_scene = !st.objects.is_empty() || st.sliced.is_some();
        drop(st);
        // Emptied, whichever way: the start dialog comes back (`start.rs`).
        self.start_scene_changed(has_scene);
        self.refresh_transform();
        self.refresh_object_settings();
        self.refresh_layer_profile();
    }

    /// The transform fields of the selection (what a drag changes on every
    /// move).
    fn refresh_transform(&self) {
        let st = self.st.borrow();
        if let Some(i) = st.selected() {
            let o = &st.objects[i];
            let e = nudl_model::euler_deg(&o.placement.rotation);
            // Several: the size of their bounding box.
            let (lo, hi) = selection::bounds(&st).unwrap_or((st.world[i].min, st.world[i].max));
            let size = [0, 1, 2].map(|k| hi[k] - lo[k]);
            let raw = o.raw_size();
            let scale = if raw.iter().all(|r| *r > 0.0) {
                (o.placement.scale.iter().sum::<f64>() / 3.0) * 100.0
            } else {
                100.0
            };
            // X and Y on the object's plate, as Bambu shows them.
            let at = st.plate_of(i).map_or([0.0; 2], |p| st.layout().offset(p));
            self.ui.set_pos_x((o.placement.position[0] - at[0]) as f32);
            self.ui.set_pos_y((o.placement.position[1] - at[1]) as f32);
            self.ui.set_rot_x(e[0] as f32);
            self.ui.set_rot_y(e[1] as f32);
            self.ui.set_rot_z(e[2] as f32);
            self.ui.set_size_x(size[0] as f32);
            self.ui.set_size_y(size[1] as f32);
            self.ui.set_size_z(size[2] as f32);
            self.ui.set_scale_pct(scale as f32);
            self.ui.set_scale_x(transform::world_scale_pct(&o.placement, 0) as f32);
            self.ui.set_scale_y(transform::world_scale_pct(&o.placement, 1) as f32);
            self.ui.set_scale_z(transform::world_scale_pct(&o.placement, 2) as f32);
            self.ui.set_copies(i32::try_from(phone_edit::group_of(&st.objects, i).len()).unwrap_or(1));
        }
    }

    /// Hands the plate's objects to the 3D view: their placements and
    /// flags (each mesh uploads once), the plates, the volumes.
    fn upload_model(&self) {
        let t = Instant::now();
        let st = self.st.borrow();
        let layout = st.layout();
        let pitch = layout.pitch();
        self.renderer.borrow_mut().set_plates(crate::render::PlateGrid {
            pitch: [pitch[0] as f32, pitch[1] as f32],
            count: u32::try_from(st.plates.count()).unwrap_or(1),
            active: u32::try_from(st.plates.active).unwrap_or(0),
            per_row: u32::try_from(nudl_model::plates::PLATES_PER_ROW).unwrap_or(4),
        });
        if st.world.is_empty() && st.tower.is_none() {
            self.renderer.borrow_mut().clear_model();
            return;
        }
        // Painting shows the paint, not the selection's wash.
        let painting = st.paint.is_some();
        let several = st.plates.count() > 1;
        let ease = st.anim.as_ref().map(|a| {
            let t = (a.started.elapsed().as_secs_f32() / ANIM.as_secs_f32()).min(1.0);
            1.0 - (1.0 - t).powi(3)
        });
        let offset = |i: usize| -> [f32; 3] {
            let (Some(e), Some(a)) = (ease, st.anim.as_ref()) else { return [0.0; 3] };
            a.offsets
                .iter()
                .find(|(j, _)| *j == i)
                .map_or([0.0; 3], |(_, d)| [d[0] * (1.0 - e), d[1] * (1.0 - e), 0.0])
        };
        let active = st.plates.active;
        let tower_offset = layout.offset(active);
        let tower_affine = [
            [1.0, 0.0, 0.0, tower_offset[0] as f32],
            [0.0, 1.0, 0.0, tower_offset[1] as f32],
            [0.0, 0.0, 1.0, 0.0],
        ];
        let instances: Vec<crate::render::Instance<'_>> = st
            .objects
            .iter()
            .zip(&st.world)
            .enumerate()
            .map(|(i, (o, w))| {
                let mut flags = 0;
                if !painting && st.selection.contains(&i) {
                    flags |= FLAG_SELECTED;
                }
                if !st.printable(i) {
                    flags |= FLAG_OUTSIDE;
                }
                if several && st.plate_of(i) != Some(active) {
                    flags |= FLAG_OTHER_PLATE;
                }
                crate::render::Instance {
                    mesh: &o.mesh,
                    affine: crate::geometry::instance_affine(o, w, offset(i)),
                    color: crate::geometry::model_color(flags),
                }
            })
            .chain(st.tower.iter().map(|t| crate::render::Instance {
                mesh: t,
                affine: tower_affine,
                color: crate::geometry::model_color(0),
            }))
            .collect();
        let uploaded = self.renderer.borrow_mut().set_objects(&instances);
        drop(instances);
        // Bambu's modifiers, negative and support volumes, see-through.
        let volumes: Vec<(sc_mesh_core::IndexedMesh, nudl_model::VolumeKind)> = st
            .objects
            .iter()
            .filter(|o| !o.volumes.is_empty())
            .flat_map(Object::bed_volumes)
            .filter_map(|v| match v.shape {
                nudl_model::BedShape::Mesh(m) => Some((m, v.kind)),
                nudl_model::BedShape::Prism { .. } => None,
            })
            .collect();
        let refs: Vec<(&sc_mesh_core::IndexedMesh, nudl_model::VolumeKind)> = volumes.iter().map(|(m, k)| (m, *k)).collect();
        let (vertices, indices) = crate::geometry::volumes_mesh(&refs);
        self.renderer.borrow_mut().set_volumes(&vertices, &indices);
        if uploaded > 0 || st.anim.is_none() && std::env::var_os("NUDL_UPLOAD_LOG").is_some() {
            eprintln!(
                "[nudl-gui] view: {} object(s), {uploaded} mesh(es) uploaded, {:.2} ms",
                st.objects.len(),
                t.elapsed().as_secs_f64() * 1000.0
            );
        }
    }

    /// The camera on the active plate's objects (on the plate when it has
    /// none).
    fn frame_plate(&self) {
        let st = self.st.borrow();
        let on = st.objects_on(st.plates.active);
        if on.is_empty() {
            drop(st);
            self.frame_plates(false);
            return;
        }
        let mut lo = [f64::MAX; 3];
        let mut hi = [f64::MIN; 3];
        for &i in &on {
            let w = &st.world[i];
            for k in 0..3 {
                lo[k] = lo[k].min(w.min[k]);
                hi[k] = hi[k].max(w.max[k]);
            }
        }
        let v = |a: [f64; 3]| Vec3::new(a[0] as f32, a[1] as f32, a[2] as f32);
        *self.camera.borrow_mut() = OrbitCamera::framing(v(lo), v(hi));
    }

    // ---------- Profiles ----------

    fn refresh_profiles(&self) {
        self.refresh_slots();
        let cat = self.catalog.borrow();
        let st = self.st.borrow();
        let see_all = self.ui.global::<crate::Strings>().get_see_all();
        let names = |i: usize| {
            let mut v: Vec<SharedString> = cat.used[i].iter().map(SharedString::from).collect();
            v.push(see_all.clone());
            ModelRc::new(VecModel::from(v))
        };
        let index = |i: usize| {
            cat.used[i]
                .iter()
                .position(|n| *n == st.names[i])
                .map_or(0, |p| i32::try_from(p).unwrap_or(0))
        };
        self.ui.set_machine_names(names(0));
        self.ui.set_process_names(names(1));
        self.ui.set_filament_names(names(2));
        self.ui.set_machine_index(index(0));
        self.ui.set_process_index(index(1));
        self.ui.set_filament_index(index(2));
    }

    /// The bed of the machine: its shape, the plates it takes and, with
    /// nothing on it, the camera on the whole bed.
    fn refresh_bed(&self) {
        self.ui.set_bambu_printer(nudl_profile::is_bambu_machine(&self.st.borrow().profiles[0]));
        let pts = self.st.borrow().profiles[0].points("printable_area");
        self.renderer.borrow_mut().set_bed(&pts);
        self.refresh_bed_types();
        if self.st.borrow().world.is_empty() {
            let (lo, hi) = self.bed_rect();
            *self.camera.borrow_mut() = OrbitCamera::framing(
                Vec3::new(lo[0] as f32, lo[1] as f32, 0.0),
                Vec3::new(hi[0] as f32, hi[1] as f32, 40.0),
            );
        }
    }

    /// The plate picker: the plates the machine takes (the A1 mini has no
    /// Cool or Engineering Plate). The saved plate comes back when the
    /// machine takes it, else the first (Textured PEI, Bambu's default).
    fn refresh_bed_types(&self) {
        let all = self.ui.global::<crate::Strings>().get_plates();
        let (names, index) = {
            let mut st = self.st.borrow_mut();
            let mut plates = BedType::supported_by(&st.profiles[0]);
            if plates.is_empty() {
                plates = BedType::ALL.to_vec();
            }
            let want = BedType::ALL[st.saved.plate.min(3)];
            st.bed = if plates.contains(&want) { want } else { plates[0] };
            let names: Vec<SharedString> = if nudl_profile::is_bambu_machine(&st.profiles[0]) {
                plates
                    .iter()
                    .filter_map(|b| all.row_data(BedType::ALL.iter().position(|a| a == b)?))
                    .collect()
            } else {
                // Another vendor's printer: its own bed.
                vec![self.ui.global::<crate::Strings>().get_plate_own()]
            };
            let index = plates.iter().position(|b| *b == st.bed).unwrap_or(0);
            st.bed_types = plates;
            (names, index)
        };
        self.ui.set_plate_names(ModelRc::new(VecModel::from(names)));
        self.ui.set_plate_index(i32::try_from(index).unwrap_or(0));
    }

    fn profile_picked(self: &Rc<Self>, kind: i32, index: i32) {
        let k = usize::try_from(kind).unwrap_or(0).min(2);
        let name = self
            .catalog
            .borrow()
            .used[k]
            .get(usize::try_from(index).unwrap_or(0))
            .cloned();
        if let Some(name) = name {
            self.choose_profile(Some(k), &name);
        }
    }

    fn browse(&self, kind: i32) {
        let k = usize::try_from(kind).unwrap_or(0).min(2);
        {
            let mut st = self.st.borrow_mut();
            st.browse_kind = k;
            st.browse_path.clear();
        }
        self.browse_filter("");
        // The combo box now shows "Ver todos…"; put the current profile back.
        self.refresh_profiles();
    }

    /// A row of the "Ver todos…" list picked: a profile is chosen; in the
    /// printer picker a vendor or a model opens its list (the list stays).
    fn browse_pick(self: &Rc<Self>, label: &str) {
        let row = {
            let st = self.st.borrow();
            if st.browse_kind == 0 {
                st.browse_rows.iter().find(|(l, _)| l == label).map(|(_, r)| r.clone())
            } else {
                None
            }
        };
        let stay = match row {
            Some(BrowseRow::Back) => {
                self.st.borrow_mut().browse_path.pop();
                true
            }
            Some(BrowseRow::Open(part)) => {
                self.st.borrow_mut().browse_path.push(part);
                true
            }
            Some(BrowseRow::Pick(name)) => {
                self.choose_profile(None, &name);
                false
            }
            None => {
                self.choose_profile(None, label);
                false
            }
        };
        self.ui.set_browse_stay(stay);
        if stay {
            self.browse_filter("");
        }
    }

    fn browse_filter(&self, query: &str) {
        let k = self.st.borrow().browse_kind;
        if k == 0 {
            self.browse_machines(query);
            return;
        }
        let title = [tr("Printers"), tr("Processes"), tr("Filaments")][k];
        self.ui.set_browse_title(fill(tr("{}: all compatible"), &[&title]).into());
        let machine = self.st.borrow().names[0].clone();
        let cat = self.catalog.borrow();
        let found = cat.browse(KINDS[k], &machine, query);
        let mine: Vec<bool> = found.iter().map(|n| cat.is_imported(KINDS[k], n)).collect();
        let names: Vec<SharedString> = found.into_iter().map(SharedString::from).collect();
        self.ui.set_browse_names(ModelRc::new(VecModel::from(names)));
        self.ui.set_browse_mine(ModelRc::new(VecModel::from(mine)));
    }

    /// The printer picker: vendors, a vendor's models, a model's nozzles (as
    /// Bambu Studio's "Seleccionar impresoras"); with a search, every
    /// printer whose name has it.
    fn browse_machines(&self, query: &str) {
        let entries = self.catalog.borrow().machines();
        let path = self.st.borrow().browse_path.clone();
        let q = query.trim().to_lowercase();
        let mut rows: Vec<(String, BrowseRow)> = Vec::new();
        let mut title = String::from(tr("Printers"));
        if !q.is_empty() {
            for e in entries.iter().filter(|e| e.name.to_lowercase().contains(&q) || e.vendor.to_lowercase().contains(&q)) {
                rows.push((e.name.clone(), BrowseRow::Pick(e.name.clone())));
            }
        } else {
            match path.as_slice() {
                [] => {
                    let mut vendors: Vec<(String, usize)> = Vec::new();
                    for e in &entries {
                        match vendors.last_mut() {
                            Some((v, n)) if *v == e.vendor => *n += 1,
                            _ => vendors.push((e.vendor.clone(), 1)),
                        }
                    }
                    for (v, n) in vendors {
                        rows.push((format!("{v}  ({n})  ›"), BrowseRow::Open(v)));
                    }
                }
                [vendor] => {
                    title = format!("{} › {vendor}", tr("Printers"));
                    rows.push((format!("‹ {}", tr("Back")), BrowseRow::Back));
                    let mut models: Vec<String> = Vec::new();
                    for e in entries.iter().filter(|e| e.vendor == *vendor) {
                        if models.last() != Some(&e.model) {
                            models.push(e.model.clone());
                        }
                    }
                    for m in models {
                        rows.push((format!("{m}  ›"), BrowseRow::Open(m)));
                    }
                }
                [vendor, model, ..] => {
                    title = fill(tr("{}: nozzle"), &[model]);
                    rows.push((format!("‹ {}", tr("Back")), BrowseRow::Back));
                    for e in entries.iter().filter(|e| e.vendor == *vendor && e.model == *model) {
                        rows.push((e.nozzle.clone(), BrowseRow::Pick(e.name.clone())));
                    }
                }
            }
        }
        self.ui.set_browse_title(title.into());
        let cat = self.catalog.borrow();
        let mine: Vec<bool> = rows
            .iter()
            .map(|(_, r)| matches!(r, BrowseRow::Pick(n) if cat.is_imported(nudl_profile::Kind::Machine, n)))
            .collect();
        let names: Vec<SharedString> = rows.iter().map(|(l, _)| SharedString::from(l.as_str())).collect();
        self.ui.set_browse_names(ModelRc::new(VecModel::from(names)));
        self.ui.set_browse_mine(ModelRc::new(VecModel::from(mine)));
        self.st.borrow_mut().browse_rows = rows;
    }

    // ---------- Imported presets ----------

    fn pick_profiles(self: &Rc<Self>) {
        for path in crate::platform::pick_profiles() {
            self.import_profiles(&path);
        }
    }

    /// Imports the presets in `path` ("Importar perfiles") and says what
    /// came in, what did not and why.
    fn import_profiles(self: &Rc<Self>, path: &Path) {
        let result = self.catalog.borrow_mut().import(path);
        let (level, note) = match result {
            Ok(report) => (Level::Success, self.import_note(&report)),
            Err(e) => (Level::Error, fill(tr("Could not import {}: {}"), &[&path.display(), &e])),
        };
        eprintln!("[nudl-gui] import {}: {note}", path.display());
        self.refresh_profiles();
        self.notify_lasting(level, &note);
    }

    fn import_note(&self, report: &nudl_profile::import::ImportReport) -> String {
        use nudl_profile::import::Skip;
        let t = self.ui.global::<crate::Strings>();
        let nouns: Vec<String> = t.get_import_kinds().iter().map(|s| s.to_string()).collect();
        let noun = |i: usize, n: usize| nouns.get(i * 2 + usize::from(n != 1)).cloned().unwrap_or_default();
        let counts: Vec<String> = KINDS
            .iter()
            .enumerate()
            .filter_map(|(i, k)| {
                let n = report.count(*k);
                (n > 0).then(|| format!("{n} {}", noun(i, n)))
            })
            .collect();
        let mut parts = vec![if counts.is_empty() {
            t.get_import_none().to_string()
        } else {
            t.get_import_done().to_string().replace("{}", &counts.join(", "))
        }];
        if !report.not_offered.is_empty() {
            let list: Vec<String> = report.not_offered.iter().map(|(n, p)| format!("{n} ({p})")).collect();
            parts.push(t.get_import_not_offered().to_string().replace("{}", &list.join(", ")));
        }
        if !report.skipped.is_empty() {
            let list: Vec<String> = report
                .skipped
                .iter()
                .map(|(n, why)| {
                    let why = match why {
                        Skip::NotAPreset => t.get_import_why_not_preset().to_string(),
                        Skip::SystemName => t.get_import_why_system().to_string(),
                        Skip::BadName => t.get_import_why_name().to_string(),
                        Skip::UnknownParent(p) => t.get_import_why_parent().to_string().replace("{}", p),
                        Skip::Io(e) => e.clone(),
                    };
                    format!("{n} ({why})")
                })
                .collect();
            parts.push(t.get_import_skipped().to_string().replace("{}", &list.join("; ")));
        }
        parts.join(" ")
    }

    /// Deletes an imported preset from the "Ver todos…" list; if it was in
    /// use, the first other one of its kind takes its place.
    fn delete_imported(self: &Rc<Self>, name: &str) {
        let k = self.st.borrow().browse_kind;
        if let Err(e) = self.catalog.borrow_mut().delete_imported(KINDS[k], name) {
            self.notify_lasting(Level::Error, &fill(tr("Could not delete {}: {}"), &[&name, &e]));
            return;
        }
        if self.st.borrow().names[k] == name {
            let next = self.catalog.borrow().used[k].first().cloned();
            if let Some(next) = next {
                self.choose_profile(Some(k), &next);
            }
        }
        self.notify_lasting(Level::Success, &self.ui.global::<crate::Strings>().get_import_deleted().to_string().replace("{}", name));
        self.refresh_profiles();
        self.browse_filter("");
    }

    /// Loads profile `name` of kind `k` into the state. The overrides follow
    /// the process: each process keeps its own.
    fn load_profile(&self, k: usize, name: &str) -> Result<(), String> {
        let raw = self.catalog.borrow().profile(KINDS[k], name).map_err(|e| e.to_string())?;
        self.catalog.borrow_mut().mark_used(KINDS[k], name);
        if k == 1 {
            self.persist();
        }
        let mut st = self.st.borrow_mut();
        st.names[k] = name.to_owned();
        st.profiles[k] = raw;
        if k == 0 {
            st.plates.members.forget_machine();
        }
        if k == 1 {
            st.overrides.map = st.saved.overrides.get(name).cloned().unwrap_or_default();
        }
        Ok(())
    }

    /// Switches profile `kind` (the one being browsed when `None`) to `name`.
    /// A new printer brings a process and a filament that fit it, if the
    /// ones in use do not (never on opening a model).
    fn choose_profile(self: &Rc<Self>, kind: Option<usize>, name: &str) {
        let k = kind.unwrap_or_else(|| self.st.borrow().browse_kind);
        let old_layout = self.st.borrow().layout();
        let old_plates: Vec<Option<usize>> = {
            let st = self.st.borrow();
            (0..st.objects.len()).map(|i| st.plate_of(i)).collect()
        };
        if let Err(e) = self.load_profile(k, name) {
            self.notify_lasting(Level::Error, &fill(tr("Could not load the profile {}: {}"), &[&name, &e]));
            self.refresh_profiles();
            return;
        }
        self.put_other_changes();
        if k == 0 {
            let mut switched = Vec::new();
            for j in [1, 2] {
                let current = self.st.borrow().names[j].clone();
                let pick = {
                    let cat = self.catalog.borrow();
                    if cat.compatible(KINDS[j], &current, name) {
                        None
                    } else {
                        cat.pick_compatible(KINDS[j], name, &current)
                    }
                };
                if let Some(p) = pick
                    && self.load_profile(j, &p).is_ok()
                {
                    switched.push(p);
                }
            }
            if !switched.is_empty() {
                self.notify_keyed("profiles", Level::Info, &fill(tr("For {}: {}."), &[&name, &switched.join(tr(" and "))]), Vec::new());
            }
            // A bed of another size (A1 <-> A1 mini): the objects keep their
            // place from their plate's centre (the plates move apart or
            // together with the bed).
            let layout = self.st.borrow().layout();
            if layout != old_layout {
                let mut guard = self.st.borrow_mut();
                let st = &mut *guard;
                for ((o, w), p) in st.objects.iter_mut().zip(st.world.iter_mut()).zip(&old_plates) {
                    let p = p.unwrap_or(0);
                    let (a, b) = (old_layout.centre(p), layout.centre(p));
                    o.placement.position[0] += b[0] - a[0];
                    o.placement.position[1] += b[1] - a[1];
                    *w = Arc::new(o.world_mesh());
                }
            }
            self.refresh_bed();
            self.refresh_scene();
            self.upload_model();
        }
        self.refresh_profiles();
        self.refresh_settings();
        self.settings_changed();
        self.request_render();
    }

    // ---------- Settings ----------

    fn profile_set(&self) -> ProfileSet {
        let st = self.st.borrow();
        ProfileSet {
            machine: st.profiles[0].clone(),
            process: st.profiles[1].clone(),
            filament: st.profiles[2].clone(),
        }
    }

    /// The profiles merged, with the user's overrides on top.
    fn effective(&self) -> RawConfig {
        let mut raw = self.profile_set().merged();
        self.st.borrow().overrides.apply(&mut raw);
        raw
    }

    fn refresh_settings(&self) {
        let raw = self.effective();
        let num = |k: &str| raw.f64_or(k, 0.0).round() as i32;
        let st = self.st.borrow();
        let ov = &st.overrides.map;
        self.ui.set_infill(num("sparse_infill_density"));
        self.ui.set_walls(num("wall_loops"));
        self.ui.set_top_layers(num("top_shell_layers"));
        self.ui.set_bottom_layers(num("bottom_shell_layers"));
        self.ui.set_supports(raw.bool_or("enable_support", false));
        let brim = raw.str("brim_type").unwrap_or("auto_brim");
        self.ui
            .set_brim_index(BRIMS.iter().position(|b| *b == brim).and_then(|p| i32::try_from(p).ok()).unwrap_or(0));
        self.ui.set_infill_changed(ov.contains_key("sparse_infill_density"));
        self.ui.set_walls_changed(ov.contains_key("wall_loops"));
        self.ui.set_top_changed(ov.contains_key("top_shell_layers"));
        self.ui.set_bottom_changed(ov.contains_key("bottom_shell_layers"));
        self.ui.set_supports_changed(ov.contains_key("enable_support"));
        self.ui.set_brim_changed(ov.contains_key("brim_type"));
        self.ui.set_hidden_changed(i32::try_from(st.overrides.hidden_count()).unwrap_or(0));

        if self.ui.get_advanced() {
            let q = st.search.to_lowercase();
            let rows: Vec<OptionRow> = settings::process_keys(&st.profiles[1])
                .into_iter()
                .filter(|k| q.is_empty() || k.to_lowercase().contains(&q) || settings::label(k).contains(&q))
                .filter(|k| settings::shown(k, &raw))
                .map(|k| {
                    let value = raw.get(&k).map(settings::display).unwrap_or_default();
                    OptionRow {
                        label: settings::label(&k).into(),
                        choice: settings::choice(&k, &value).and_then(|i| i32::try_from(i).ok()).unwrap_or(-1),
                        value: value.into(),
                        changed: ov.contains_key(&k),
                        key: k.into(),
                    }
                })
                .collect();
            self.ui.set_options(ModelRc::new(VecModel::from(rows)));
        }
    }

    /// The profile's own value of `key` (without overrides), as shown.
    fn profile_value(&self, key: &str) -> String {
        self.profile_set().merged().get(key).map(settings::display).unwrap_or_default()
    }

    fn overrides_changed(self: &Rc<Self>) {
        self.put_other_changes();
        self.persist();
        self.refresh_settings();
        self.settings_changed();
    }

    /// Sets `key` to `value`, or drops the override when that is the
    /// profile's own value (`default` when the profile has none).
    fn set_override(self: &Rc<Self>, key: &str, value: &str) {
        let original = self.profile_value(key);
        let default = match key {
            "brim_type" => "auto_brim",
            "enable_support" => "0",
            _ => "",
        };
        let original = if original.is_empty() { default.to_owned() } else { original };
        {
            let mut st = self.st.borrow_mut();
            if value == original {
                st.overrides.reset(key);
            } else {
                st.overrides.set(key, value.to_owned());
            }
        }
        self.overrides_changed();
    }

    fn lite_edited(self: &Rc<Self>, which: &str, value: i32) {
        let (key, text, companion) = match which {
            "infill" => ("sparse_infill_density", format!("{value}%"), None),
            "walls" => ("wall_loops", value.to_string(), None),
            // The shell thickness would add layers on top of the count; the
            // Lite panel means the number it shows.
            "top" => ("top_shell_layers", value.to_string(), Some("top_shell_thickness")),
            _ => ("bottom_shell_layers", value.to_string(), Some("bottom_shell_thickness")),
        };
        let original = self.profile_value(key);
        let same = original.trim_end_matches('%').parse::<f64>().ok() == Some(f64::from(value));
        {
            let mut st = self.st.borrow_mut();
            if same {
                st.overrides.reset(key);
                if let Some(c) = companion {
                    st.overrides.reset(c);
                }
            } else {
                st.overrides.set(key, text);
                if let Some(c) = companion {
                    st.overrides.set(c, "0".into());
                }
            }
        }
        self.overrides_changed();
    }

    fn option_edited(self: &Rc<Self>, key: &str, value: &str) {
        let original = self.profile_value(key);
        {
            let mut st = self.st.borrow_mut();
            if value.trim() == original {
                st.overrides.reset(key);
            } else {
                st.overrides.set(key, value.trim().to_owned());
            }
        }
        self.overrides_changed();
    }

    // ---------- Slicing ----------

    /// A change was made: after a short pause, the active plate slices
    /// again if it has no slice for how it is now (with the plates "Slice
    /// all" asked for).
    fn schedule_slice(self: &Rc<Self>) {
        if self.st.borrow().sliced.is_some() {
            return;
        }
        let changed_at = Instant::now();
        // A slice for a paint change (for the log); any other change takes
        // it over.
        let from_paint = self.st.borrow_mut().paint_changed_at.take().is_some();
        let waiting = self.active_key().is_some_and(|k| !self.st.borrow().plates.results.contains_key(&k));
        if waiting {
            self.ui.set_busy(true);
            self.ui.set_can_export(false);
        }
        let weak = Rc::downgrade(self);
        self.debounce.start(slint::TimerMode::SingleShot, DEBOUNCE, move || {
            if let Some(app) = weak.upgrade() {
                app.submit_slices_at(changed_at, from_paint);
            }
        });
    }

    /// Hands the slicer what to slice now, at once.
    fn submit_slices(self: &Rc<Self>) {
        self.submit_slices_at(Instant::now(), false);
    }

    /// The jobs: the active plate first when it has no slice, then the
    /// plates "Slice all" asked for that have none yet.
    fn submit_slices_at(self: &Rc<Self>, changed_at: Instant, from_paint: bool) {
        // Objects about to move (an arrange in flight): sliced once they
        // stand where it puts them, or where they were if it changes
        // nothing ([`App::arrange_ended`]).
        {
            let mut st = self.st.borrow_mut();
            st.slice_held = st.arranging;
            if st.arranging {
                return;
            }
        }
        let keys = self.plate_keys();
        let slice_keys = self.plate_slice_keys();
        // "Export all" waits, or every plate is shown: a plate edited
        // meanwhile slices again too.
        let all = self.all_on();
        if self.st.borrow().export_all_pending || all {
            let mut st = self.st.borrow_mut();
            let wanted = plates::export_wants(&keys, &st.plates.results, &st.plates.failed);
            st.plates.requested.extend(wanted);
        }
        let raw = self.effective();
        let gate = all.then(|| self.all_gate(&keys));
        let jobs: Vec<Job> = {
            let st = self.st.borrow();
            let active = st.plates.active;
            let layout = st.layout();
            let order = std::iter::once(active).chain((0..st.plates.count()).filter(|&p| p != active));
            order
                .filter_map(|p| {
                    let key = &keys.get(p).copied().flatten()?;
                    let wanted = (p == active && !st.plates.failed.contains_key(key)) || st.plates.requested.contains(key);
                    if !wanted || st.plates.results.contains_key(key) {
                        return None;
                    }
                    let on = st.printed_on(p);
                    let objects: Vec<Object> = on.iter().map(|&i| st.objects[i].clone()).collect();
                    Some(Job {
                        key: *key,
                        slice_key: slice_keys.get(p).copied().flatten().unwrap_or(*key),
                        plate: p,
                        plate_name: st.plates.list.get(p).map(|i| i.name.clone()).unwrap_or_default(),
                        multi: self.multi_job(&st, p, &on),
                        custom_gcodes: st.plates.list.get(p).map(|i| i.custom_gcodes.clone()).unwrap_or_default(),
                        meshes: on.iter().map(|&i| st.world[i].clone()).collect(),
                        name: plate_name(&objects),
                        objects,
                        offset: layout.offset(p),
                        raw: raw.clone(),
                        bed: st.bed,
                        preview: p == active,
                        paths: gate.clone(),
                        changed_at,
                        from_paint,
                    })
                })
                .collect()
        };
        let n = jobs.len();
        if n > 1 {
            eprintln!("[nudl-gui] slicing {n} plate(s)");
        }
        self.slicer.submit(jobs);
        self.refresh_plate_rows();
        self.show_busy();
        // An edit can leave "Export all" nothing more to wait for.
        self.export_all_when_ready();
    }

    /// The result card's "slicing" for the active plate.
    fn show_busy(&self) {
        let busy = self.st.borrow().arranging
            || self.st.borrow().filling
            || self.active_key().is_some_and(|k| self.slicer.has(k) && !self.st.borrow().plates.results.contains_key(&k));
        self.ui.set_busy(busy);
    }

    /// "Slice plate": the active plate again, after a failure, or now.
    fn slice_active(self: &Rc<Self>) {
        if let Some(k) = self.active_key() {
            self.st.borrow_mut().plates.failed.remove(&k);
        }
        self.submit_slices();
    }

    /// Shows the active plate's slice (time, weight, verdict, toolpaths)
    /// when it has one, else what is going on with it.
    fn show_active_result(self: &Rc<Self>) {
        if self.st.borrow().sliced.is_some() {
            return;
        }
        let key = self.active_key();
        let failed = key.and_then(|k| self.st.borrow().plates.failed.get(&k).cloned());
        let shown = key.and_then(|k| {
            let st = self.st.borrow();
            st.plates.results.get(&k).map(|r| {
                let o = &r.out;
                (o.time_s, o.grams, o.changes, o.slot_grams.clone(), o.layers, o.ok, o.finding.clone(), o.layer_z.clone(), o.tower, o.package.clone(), o.plate)
            })
        });
        // Its notes come with it (a kept slice's too). A plate whose slice
        // is not there yet (slicing) keeps what was told until it comes; one
        // with nothing to print has none.
        let told = key.and_then(|k| self.st.borrow().plates.results.get(&k).map(|r| r.out.told.clone()));
        match (key, told) {
            (_, Some(told)) => self.show_told(&told),
            (None, None) => self.forget_notice("plate-told"),
            (Some(_), None) => {}
        }
        let all = self.all_on();
        let Some((time_s, grams, changes, slot_grams, layers, ok, finding, layer_z, tower, package, number)) = shown else {
            self.renderer.borrow_mut().clear_paths();
            if !all {
                self.ui.set_layer_count(0);
            }
            self.ui.set_time_text(SharedString::new());
            self.ui.set_weight_text(SharedString::new());
            self.ui.set_layers_text(SharedString::new());
            self.ui.set_changes_text(SharedString::new());
            self.ui.set_can_export(false);
            match failed {
                Some(message) => {
                    self.ui.set_has_verdict(true);
                    self.ui.set_verdict_ok(false);
                    self.ui.set_verdict_detail(message.into());
                }
                None => self.ui.set_has_verdict(false),
            }
            let had_tower = self.st.borrow_mut().tower.take().is_some();
            self.st.borrow_mut().layer_z.clear();
            if had_tower {
                self.upload_model();
            }
            if key.is_none() && !all {
                self.ui.set_show_paths(false);
            }
            self.show_busy();
            self.all_paths_refresh();
            self.request_render();
            return;
        };
        let key = key.unwrap_or_default();
        self.ui.set_time_text(hms(time_s).into());
        self.ui.set_weight_text(format!("{grams:.1} g").into());
        self.ui.set_changes_text(if changes > 0 {
            let per: Vec<String> = slot_grams.iter().map(|(s, g)| format!("{}: {g:.1} g", s + 1)).collect();
            fill(tr("{} filament changes · {}"), &[&changes, &per.join(" · ")]).into()
        } else {
            SharedString::new()
        });
        self.ui.set_layers_text(layers.to_string().into());
        self.ui.set_has_verdict(true);
        self.ui.set_verdict_ok(ok);
        self.ui.set_verdict_detail(finding.into());
        self.ui.set_can_export(true);
        let tower = tower.map(|((x0, y0), (x1, y1), h)| Arc::new(crate::geometry::cuboid([x0, y0, 0.0], [x1, y1, h])));
        let tower_changed = tower.is_some() || self.st.borrow().tower.is_some();
        self.st.borrow_mut().tower = tower;
        if tower_changed {
            self.upload_model();
        }
        self.show_busy();
        let shown_layers = layer_z.len();
        self.st.borrow_mut().layer_z = layer_z;
        let offset = {
            let st = self.st.borrow();
            st.layout().offset(st.plates.active)
        };
        self.renderer.borrow_mut().set_paths_offset(offset);
        if all {
            // Every plate's: by height, their previews read back there.
            self.renderer.borrow_mut().show_paths(key);
            self.all_paths_refresh();
        } else if self.renderer.borrow_mut().show_paths(key) {
            self.set_layer_count(shown_layers);
        } else if package.starts_with(b"PK") {
            // Not on the GPU any more: rebuilt from its G-code, off the UI
            // thread.
            self.ui.set_layer_count(0);
            std::thread::spawn(move || {
                let t = Instant::now();
                let preview = crate::sliced::plate_preview(&package, number + 1);
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                let _ = slint::invoke_from_event_loop(move || {
                    with_app(|app| {
                        let Some(p) = preview else { return };
                        if app.active_key() != Some(key) || app.all_on() {
                            return;
                        }
                        eprintln!("[nudl-gui] preview of plate {} rebuilt from its G-code in {ms:.0} ms", number + 1);
                        app.renderer.borrow_mut().set_paths(key, &p.segments, &p.layer_starts);
                        app.set_layer_count(p.layer_starts.len().saturating_sub(1));
                        app.all_apply_left_range();
                        app.update_layer_label();
                        app.request_render();
                    });
                });
            });
        }
        self.update_layer_label();
        self.request_render();
    }

    /// The layer slider for a preview of `n` layers (the range resets when
    /// the count changes).
    fn set_layer_count(&self, n: usize) {
        let old = usize::try_from(self.ui.get_layer_count()).unwrap_or(0);
        let count = i32::try_from(n).unwrap_or(0);
        if old != n {
            self.ui.set_layer_lo(0);
            self.ui.set_layer_hi((count - 1).max(0));
        }
        self.ui.set_layer_count(count);
    }

    /// The notes the shown plate's slice brings (settings not applied,
    /// Bambu's warnings, painted supports with supports off...): they
    /// follow the plate shown, so another plate's notes go when it has none.
    /// What the plate shown prints differently from what it was asked
    /// (settings not applied, painted supports with supports off...): one
    /// notice, the latest plate's.
    fn show_told(&self, told: &slicer::Told) {
        let strings = self.ui.global::<crate::Strings>();
        let mut notes = told.notes.clone();
        if told.paint_supports_off {
            notes.push(strings.get_paint_supports_off().to_string());
        }
        if told.volume_supports_off {
            notes.push(strings.get_volume_supports_off().to_string());
        }
        if told.manual_unpainted {
            notes.push(strings.get_manual_unpainted().to_string());
        }
        match notes.len() {
            0 => self.forget_notice("plate-told"),
            1 => self.notify_sticky("plate-told", Level::Warning, &notes[0], Vec::new()),
            n => self.notify_sticky("plate-told", Level::Warning, &fill(tr("This plate prints {} things differently from its settings"), &[&n]), notes),
        }
    }

    fn on_outcome(self: &Rc<Self>, outcome: Outcome) {
        match outcome {
            Outcome::Preview(p) => {
                if self.active_key() != Some(p.key) {
                    // Another plate's: for "All plates".
                    self.all_preview_came(&p);
                    return;
                }
                if p.left_out.is_some() {
                    // Built in the background past the room, then picked:
                    // read back from its package once it is there.
                    return;
                }
                let t = Instant::now();
                let offset = {
                    let st = self.st.borrow();
                    st.layout().offset(st.plates.active)
                };
                self.renderer.borrow_mut().set_paths_offset(offset);
                let all = self.all_on();
                if let Some(from) = p.same_as {
                    if let Some(s) = self.shots.borrow_mut().as_mut() {
                        s.codes_shared = true;
                    }
                    // A mark edit that changes no path: the preview shown
                    // stays (Bambu keeps its viewer), now under this key.
                    // Not kept any more: its package's G-code rebuilds it.
                    if self.renderer.borrow_mut().share_paths(from, p.key) {
                        self.renderer.borrow_mut().show_paths(p.key);
                        if all {
                            self.st.borrow_mut().all.preview_z.insert(p.key, p.layer_z.clone());
                        } else {
                            self.set_layer_count(p.layer_z.len());
                        }
                    }
                } else if all {
                    // Whatever the cap: others give way.
                    self.all_upload(p.key, &p.segments, &p.layer_starts, p.layer_z.clone());
                    self.renderer.borrow_mut().show_paths(p.key);
                } else {
                    self.renderer
                        .borrow_mut()
                        .set_paths(p.key, &p.segments, &p.layer_starts);
                    self.set_layer_count(p.layer_starts.len().saturating_sub(1));
                }
                let tower = p.tower.map(|((x0, y0), (x1, y1), h)| Arc::new(crate::geometry::cuboid([x0, y0, 0.0], [x1, y1, h])));
                let tower_changed = tower.is_some() || self.st.borrow().tower.is_some();
                self.st.borrow_mut().tower = tower;
                if tower_changed {
                    self.upload_model();
                }
                if p.from_paint {
                    eprintln!(
                        "[nudl-gui] paint stroke → preview {:.0} ms (debounce {} ms, slice {:.0} ms)",
                        p.changed_at.elapsed().as_secs_f64() * 1000.0,
                        DEBOUNCE.as_millis(),
                        p.slice_ms
                    );
                }
                self.show_told(&p.told);
                self.st.borrow_mut().layer_z = p.layer_z;
                if all {
                    self.all_paths_refresh();
                } else {
                    // Left "All plates" while it sliced: its heights.
                    self.all_apply_left_range();
                }
                self.update_layer_label();
                self.request_render();
                let (n, bytes) = self.renderer.borrow().preview_memory();
                eprintln!(
                    "[nudl-gui] change → preview {:.0} ms (debounce {} ms, merge {:.0} ms, slice {:.0} ms, preview mesh {:.0} ms, upload {:.0} ms; {} segments; {n} preview(s) on the GPU, {:.0} MB)",
                    p.changed_at.elapsed().as_secs_f64() * 1000.0,
                    DEBOUNCE.as_millis(),
                    p.merge_ms,
                    p.slice_ms,
                    p.build_ms,
                    t.elapsed().as_secs_f64() * 1000.0,
                    p.segments.len(),
                    bytes as f64 / 1e6,
                );
                if let Some(t0) = self.st.borrow_mut().opened_at.take() {
                    eprintln!(
                        "[nudl-gui] open → first preview {:.0} ms",
                        t0.elapsed().as_secs_f64() * 1000.0
                    );
                }
                let waited = self.shots.borrow_mut().as_mut().is_some_and(|s| {
                    s.last_preview_ms = Some(p.changed_at.elapsed().as_secs_f64() * 1000.0);
                    std::mem::take(&mut s.wait_preview)
                });
                if waited {
                    self.next_shot(Duration::from_millis(50));
                }
            }
            Outcome::Exported(e) => {
                let active = self.active_key() == Some(e.key);
                eprintln!(
                    "[nudl-gui] plate {} sliced: slice {:.0} ms, export {:.0} ms, check {:.0} ms: {}",
                    e.plate + 1,
                    e.slice_ms,
                    e.export_ms,
                    e.check_ms,
                    if e.ok { "OK to print" } else { "DO NOT PRINT" }
                );
                if !active && !e.told.notes.is_empty() {
                    eprintln!("[nudl-gui] plate {}: {}", e.plate + 1, e.told.notes.join(" "));
                }
                if active
                    && let Some((t, shared)) = self.shots.borrow_mut().as_mut().and_then(|s| s.codes_timed.take().map(|t| (t, s.codes_shared)))
                {
                    eprintln!(
                        "[nudl-gui] codes shot: timing: mark edited -> G-code and time in {:.0} ms (slice {:.0} ms, export {:.0} ms, check {:.0} ms), preview kept {}, time {}",
                        t.elapsed().as_secs_f64() * 1000.0,
                        e.slice_ms,
                        e.export_ms,
                        e.check_ms,
                        if shared { "yes" } else { "no" },
                        hms(e.time_s),
                    );
                }
                self.keep_result(e);
                if active {
                    self.show_active_result();
                    self.maybe_start_screenshots();
                    self.shot_slice_done();
                    self.maybe_export();
                    if std::mem::take(&mut self.st.borrow_mut().export_plate_pending) {
                        self.export();
                    }
                }
                self.refresh_plate_rows();
                self.export_all_when_ready();
                self.show_busy();
                if !active {
                    self.all_paths_refresh();
                }
                self.shot_plates_done();
                self.shot_all_done();
            }
            Outcome::Failed { key, message } => {
                self.st.borrow_mut().plates.failed.insert(key, message.clone());
                self.st.borrow_mut().plates.requested.remove(&key);
                self.slicer.stored(key);
                if self.active_key() == Some(key) {
                    self.shot_slice_done();
                    self.ui.set_has_verdict(true);
                    self.ui.set_verdict_ok(false);
                    self.ui.set_verdict_detail(message.into());
                }
                self.refresh_plate_rows();
                self.export_all_when_ready();
                self.show_busy();
                self.all_paths_refresh();
                self.shot_all_done();
            }
        }
    }

    /// `--export`: writes the package just sliced and quits.
    fn maybe_export(&self) {
        let Some(path) = self.export_to.borrow_mut().take() else { return };
        let names = self.st.borrow().names.clone();
        eprintln!("[nudl-gui] export: profiles {names:?}");
        match self.current_output() {
            Some((bytes, _)) => match std::fs::write(&path, &*bytes) {
                Ok(()) => eprintln!("[nudl-gui] exported {}", path.display()),
                Err(e) => eprintln!("[nudl-gui] cannot write {}: {e}", path.display()),
            },
            None => eprintln!("[nudl-gui] export: no package"),
        }
        let _ = slint::quit_event_loop();
    }

    /// The printer model the current package is for: the opened file's, or
    /// the machine profile's.
    fn package_printer_model(&self) -> Option<String> {
        let st = self.st.borrow();
        if st.sliced.is_some() {
            st.sliced_model.clone()
        } else {
            st.profiles[0].str("printer_model").filter(|m| !m.is_empty()).map(str::to_owned)
        }
    }

    fn wrong_printer(&self, printer: &str) -> Option<String> {
        let sliced = self.package_printer_model()?;
        if printer.is_empty() || sliced == printer {
            return None;
        }
        let text = self.ui.global::<crate::Strings>().get_wrong_printer().to_string();
        Some(text.replacen("{}", &sliced, 1).replace("{}", printer))
    }

    /// Picks the machine profile of printer model `model` (code or name;
    /// empty: the `serial` tells) when the current machine is for another
    /// supported printer: the same nozzle, else the 0.4. A `.gcode.3mf` open
    /// as it is stays (it is not sliced again).
    fn follow_printer(self: &Rc<Self>, model: &str, serial: &str) {
        let Some(p) = nudl_profile::printer_for_device(model, serial) else { return };
        let (current, nozzle, sliced) = {
            let st = self.st.borrow();
            let m = &st.profiles[0];
            (m.str("printer_model").unwrap_or_default().to_owned(), m.str("nozzle_diameter").unwrap_or("0.4").to_owned(), st.sliced.is_some())
        };
        if current == p.model || sliced {
            return;
        }
        let offered = self.catalog.borrow().browse(nudl_profile::Kind::Machine, "", "");
        let same = format!("{} {nozzle} nozzle", p.model);
        let name = if offered.contains(&same) { same } else { format!("{} 0.4 nozzle", p.model) };
        self.choose_profile(Some(0), &name);
        let picked = self.st.borrow().names[0].clone();
        if picked == name {
            let text = self.ui.global::<crate::Strings>().get_printer_profile().to_string();
            let note = text.replacen("{}", p.model, 1).replacen("{}", &name, 1);
            self.notify(Level::Info, &note);
        }
    }

    /// The current package for a Bambu printer (a `.gcode.3mf`): what can be
    /// sent. A plain `.gcode` (another vendor's printer) is not.
    fn current_package(&self) -> Option<(Arc<Vec<u8>>, String)> {
        self.current_output().filter(|(b, _)| b.starts_with(b"PK"))
    }


    /// The active plate's output, a `.gcode.3mf` (laid out as Bambu exports
    /// one plate of a project: its files numbered as the plate, every plate
    /// listed) or, for another vendor's printer, a plain `.gcode`, and its
    /// stem, if it is up to date.
    fn current_output(&self) -> Option<(Arc<Vec<u8>>, String)> {
        {
            let st = self.st.borrow();
            if let (Some(stem), Some(bytes)) = (&st.sliced, &st.sliced_package) {
                return Some((bytes.clone(), stem.clone()));
            }
        }
        let (bytes, number, info) = {
            let r = self.active_result()?;
            (r.out.package.clone(), r.out.plate, r.out.info.clone())
        };
        let st = self.st.borrow();
        let active = st.plates.active;
        let on: Vec<Object> = st.objects_on(active).into_iter().map(|i| st.objects[i].clone()).collect();
        let several = st.plates.count() > 1;
        let base = if several { project_stem(&st) } else { String::new() };
        let objects_stem = Path::new(&plate_name(&on)).file_stem().and_then(|s| s.to_str()).unwrap_or("model").to_owned();
        let stem = if several {
            format!("{base} - {}", plates::file_labels(&st.plates.list)[active])
        } else {
            plates::file_safe(&objects_stem)
        };
        if !bytes.starts_with(b"PK") {
            return Some((bytes, stem));
        }
        let _ = number;
        // Its plate's number, name and the project's other plates as they
        // are now (a plate renamed or moved since its slice), as Bambu
        // exports plate n.
        let names: Vec<String> = st.plates.list.iter().map(|p| p.name.clone()).collect();
        match plates::plate_package(&bytes, &info, &names, active) {
            Ok(merged) => Some((Arc::new(merged), stem)),
            Err(e) => {
                eprintln!("[nudl-gui] cannot write the plate's package: {e}");
                Some((bytes, stem))
            }
        }
    }


    fn export(&self) {
        let Some((bytes, stem)) = self.current_output() else { return };
        if let Some(saved) = crate::platform::save_package(&bytes, &output_name(&bytes, &stem)) {
            self.tell_saved(saved);
        }
    }

    /// "Export all plates": one `.gcode.3mf` of every plate, as Bambu's
    /// export all (another vendor's printer: a `.gcode` per plate); the
    /// plates not sliced yet slice first, then it saves.
    fn export_all(self: &Rc<Self>) {
        if self.st.borrow().sliced.is_some() {
            self.export();
            return;
        }
        // Where it goes is asked now (desktop), not when the last plate is
        // sliced, in the middle of whatever comes next; meanwhile a banner
        // says which plates it waits for, with a way out. The phone saves
        // to Downloads, nothing to ask.
        #[cfg(not(target_os = "android"))]
        if self.st.borrow().export_all_path.is_none() {
            let stem = project_stem(&self.st.borrow());
            let target = if nudl_profile::is_bambu_machine(&self.effective()) {
                rfd::FileDialog::new().add_filter("Bambu .gcode.3mf", &["3mf"]).set_file_name(format!("{stem}.gcode.3mf")).save_file()
            } else {
                rfd::FileDialog::new().pick_folder()
            };
            let Some(target) = target else { return };
            self.st.borrow_mut().export_all_path = Some(target);
        }
        self.st.borrow_mut().export_all_pending = true;
        self.slice_all();
        self.export_all_when_ready();
    }

    /// The banner of "Export all" waiting: the plates it waits for.
    fn show_export_waiting(&self) {
        let text = if self.st.borrow().export_all_pending {
            let keys = self.plate_keys();
            let waiting: Vec<String> = self
                .plate_statuses(&keys)
                .iter()
                .enumerate()
                .filter(|(_, s)| matches!(s, plates::Status::Slicing | plates::Status::Stale))
                .map(|(p, _)| (p + 1).to_string())
                .collect();
            if waiting.is_empty() {
                String::new()
            } else {
                fill(&self.ui.global::<crate::Strings>().get_export_waiting(), &[&waiting.join(", ")])
            }
        } else {
            String::new()
        };
        if self.ui.get_export_waiting() != text.as_str() {
            self.ui.set_export_waiting(text.into());
        }
    }

    /// "Export all" waiting for its plates no longer applies (another
    /// project): it is dropped, and said.
    fn cancel_export_all(&self) {
        let was = std::mem::take(&mut self.st.borrow_mut().export_all_pending);
        if was {
            self.st.borrow_mut().export_all_path = None;
            self.show_export_waiting();
            self.notify(Level::Info, tr("Export all plates was cancelled: another project was opened before its plates were sliced."));
        }
    }

    /// Saves "Export all" once every plate with something to print is
    /// sliced (or failed: those are left out, and said). Plates edited
    /// while it waits slice again first (`submit_slices_at`).
    fn export_all_when_ready(self: &Rc<Self>) {
        if !self.st.borrow().export_all_pending {
            return;
        }
        let keys = self.plate_keys();
        let statuses = self.plate_statuses(&keys);
        if statuses.iter().any(|s| matches!(s, plates::Status::Slicing | plates::Status::Stale)) {
            self.show_export_waiting();
            return;
        }
        self.st.borrow_mut().export_all_pending = false;
        self.show_export_waiting();
        let target = self.st.borrow_mut().export_all_path.take();
        type Part = (usize, String, Option<(Arc<Vec<u8>>, nudl_gcode::export::SliceInfo)>);
        let parts: Vec<Part> = {
            let st = self.st.borrow();
            st.plates
                .list
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let r = keys.get(i).copied().flatten().and_then(|k| st.plates.results.get(&k));
                    (i, p.name.clone(), r.map(|r| (r.out.package.clone(), r.out.info.clone())))
                })
                .collect()
        };
        let failed = statuses.iter().filter(|s| **s == plates::Status::Failed).count();
        if parts.iter().all(|p| p.2.is_none()) {
            self.notify(Level::Info, tr("Nothing to export: no plate has anything to print."));
            return;
        }
        let stem = project_stem(&self.st.borrow());
        let bambu = parts.iter().filter_map(|p| p.2.as_ref()).all(|(b, _)| b.starts_with(b"PK"));
        let t = Instant::now();
        let note = if bambu {
            let plates: Vec<nudl_gcode::export::MergePlate<'_>> = parts
                .iter()
                .map(|(i, name, sliced)| nudl_gcode::export::MergePlate {
                    plate: i + 1,
                    name,
                    sliced: sliced.as_ref().map(|(b, info)| (b.as_slice(), info)),
                })
                .collect();
            match nudl_gcode::export::merge_packages(&plates) {
                Ok(bytes) => {
                    eprintln!(
                        "[nudl-gui] export all: {} plate(s) in one package, {} KB, merged in {:.0} ms",
                        plates.iter().filter(|p| p.sliced.is_some()).count(),
                        bytes.len() / 1024,
                        t.elapsed().as_secs_f64() * 1000.0
                    );
                    match target {
                        Some(path) => {
                            if self.shots.borrow().is_some() {
                                let check = nudl_check::check_bytes(&bytes).map(|r| (r.passes(), r.plates.len(), r.count(nudl_check::Severity::Error)));
                                eprintln!("[nudl-gui] export all: wrote {} ({check:?}: passes, plates checked, errors)", path.display());
                            }
                            Some(match std::fs::write(&path, &bytes) {
                                Ok(()) => Ok(fill(tr("Saved to {}"), &[&path.display()])),
                                Err(e) => Err(fill(tr("Could not save: {}"), &[&e])),
                            })
                        }
                        None => crate::platform::save_package(&bytes, &format!("{stem}.gcode.3mf")),
                    }
                }
                Err(e) => Some(Err(fill(tr("Could not save: {}"), &[&e]))),
            }
        } else {
            let labels = plates::file_labels(&self.st.borrow().plates.list);
            let files: Vec<(String, Arc<Vec<u8>>)> = parts
                .iter()
                .filter_map(|(i, _, sliced)| sliced.as_ref().map(|(b, _)| (format!("{stem} - {}.gcode", labels[*i]), b.clone())))
                .collect();
            match target.filter(|d| d.is_dir()) {
                Some(dir) => Some(match files.iter().try_for_each(|(name, bytes)| std::fs::write(dir.join(name), &***bytes)) {
                    Ok(()) => Ok(fill(tr("Saved to {}"), &[&dir.display()])),
                    Err(e) => Err(fill(tr("Could not save: {}"), &[&e])),
                }),
                None => crate::platform::save_files(&files),
            }
        };
        if let Some(saved) = note {
            self.tell_saved(saved);
            if failed > 0 {
                self.notify(Level::Warning, &fill(tr("{} plate(s) could not be sliced and were left out."), &[&failed]));
            }
        }
    }

    /// Hands the package to another app (the phone's share sheet).
    fn share(&self) {
        let Some((bytes, stem)) = self.current_output() else { return };
        if let Some(shared) = crate::platform::share_package(&bytes, &output_name(&bytes, &stem)) {
            self.tell_saved(shared);
        }
    }

    /// A plate picked in the list, the view's chips or the strip: it
    /// becomes the active one (of the open sliced file, its plate shows).
    fn plate_clicked(self: &Rc<Self>, p: usize) {
        if self.st.borrow().sliced.is_some() {
            if p != self.st.borrow().sliced_active {
                self.sliced_plate_picked(p);
            }
            return;
        }
        self.set_active_plate(p);
    }

    // ---------- The printer ----------

    fn refresh_printers(&self) {
        let st = self.st.borrow();
        let label = |p: &SavedPrinter| if p.name.is_empty() { p.serial.clone() } else { p.name.clone() };
        let mut rows: Vec<PrinterRow> = st
            .printers
            .iter()
            .map(|p| PrinterRow {
                name: label(p).into(),
                detail: format!("{} · {}", p.ip, p.serial).into(),
            })
            .collect();
        rows.extend(st.found.iter().map(|p| PrinterRow {
            name: label(p).into(),
            detail: fill(tr("{} · on the network, the access code is missing"), &[&p.ip]).into(),
        }));
        self.ui.set_printers(ModelRc::new(VecModel::from(rows)));
        self.ui
            .set_printer_index(st.printer.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1));
    }

    /// A saved printer becomes the one to send to; a printer found on the
    /// LAN fills the form, for its access code.
    fn printer_picked(self: &Rc<Self>, index: i32) {
        let i = usize::try_from(index).unwrap_or(usize::MAX);
        let found = {
            let mut st = self.st.borrow_mut();
            let saved = st.printers.len();
            if i < saved {
                st.printer = Some(i);
                None
            } else {
                st.found.get(i - saved).cloned()
            }
        };
        if let Some(p) = found {
            self.ui.set_form_name(p.name.into());
            self.ui.set_form_ip(p.ip.into());
            self.ui.set_form_serial(p.serial.into());
            self.refresh_printers();
            return;
        }
        self.follow_selected_printer();
        self.poll_status();
    }

    /// The machine profile follows the printer chosen to send to.
    fn follow_selected_printer(self: &Rc<Self>) {
        let p = self.st.borrow().printer.and_then(|i| self.st.borrow().printers.get(i).cloned());
        if let Some(p) = p {
            self.follow_printer(printer::model_code(&p), &p.serial);
        }
    }

    fn save_printer(self: &Rc<Self>, name: &str, ip: &str, serial: &str, code: &str) {
        {
            let mut st = self.st.borrow_mut();
            let mut p = printer::new_printer(name.trim(), ip.trim(), serial.trim(), code.trim());
            if let Some(f) = st.found.iter().find(|q| q.serial == p.serial) {
                printer::copy_model(&mut p, f);
            }
            st.printers.retain(|q| q.serial != p.serial);
            st.found.retain(|q| q.serial != p.serial);
            st.printers.insert(0, p);
            st.printer = Some(0);
            printer::store(&st.printers);
        }
        self.ui.set_form_name(SharedString::new());
        self.ui.set_form_ip(SharedString::new());
        self.ui.set_form_serial(SharedString::new());
        self.refresh_printers();
        self.follow_selected_printer();
        self.poll_status();
    }

    fn discover(&self) {
        self.ui.set_discovering(true);
        std::thread::spawn(|| {
            let found = printer::discover(Duration::from_secs(4));
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| {
                    app.ui.set_discovering(false);
                    match found {
                        Ok(list) => {
                            let (seen, new) = {
                                let mut st = app.st.borrow_mut();
                                let seen = list.len();
                                let fresh: Vec<SavedPrinter> = list
                                    .into_iter()
                                    .filter(|p| !st.printers.iter().any(|q| q.serial == p.serial))
                                    .collect();
                                st.found = fresh;
                                (seen, st.found.len())
                            };
                            app.ui.set_send_status(
                                if seen == 0 {
                                    tr("No printer found on the network.").to_owned()
                                } else {
                                    fill(tr("{} on the network, {} not saved: pick it and enter its access code."), &[&seen, &new])
                                }
                                .into(),
                            );
                            app.refresh_printers();
                        }
                        Err(e) => app.ui.set_send_status(e.into()),
                    }
                });
            });
        });
    }

    fn send(&self) {
        let Some((bytes, stem)) = self.current_package() else { return };
        let Some(p) = self.st.borrow().printer.and_then(|i| self.st.borrow().printers.get(i).cloned()) else {
            return;
        };
        if let Some(why) = printer::model_name(&p).and_then(|m| self.wrong_printer(m)) {
            self.ui.set_send_status(why.into());
            return;
        }
        let before = printer::Before {
            leveling: self.ui.get_opt_leveling(),
            flow_calibration: self.ui.get_opt_flow_cali(),
            vibration_calibration: self.ui.get_opt_vibration(),
            timelapse: self.ui.get_opt_timelapse(),
            plate: send_plate(),
        };
        self.ui.set_send_busy(true);
        self.ui.set_send_progress(0.0);
        self.ui.set_send_status(fill(tr("Sending to {}…"), &[&p.ip]).into());
        std::thread::spawn(move || {
            let progress = |f: f32| {
                let _ = slint::invoke_from_event_loop(move || with_app(|app| app.ui.set_send_progress(f)));
            };
            let t = Instant::now();
            let res = printer::send(&p, &bytes, &format!("{stem}.gcode.3mf"), before, &progress);
            let secs = t.elapsed().as_secs_f64();
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| {
                    app.ui.set_send_busy(false);
                    let text = match res {
                        Ok(updated) => {
                            // Flow calibration is for a new filament: once.
                            app.ui.set_opt_flow_cali(false);
                            // Keep the certificate pins seen.
                            let mut st = app.st.borrow_mut();
                            if let Some(q) = st.printers.iter_mut().find(|q| q.serial == updated.serial)
                                && q.pins != updated.pins
                            {
                                *q = updated;
                                printer::store(&st.printers);
                            }
                            fill(tr("Sent in {} s: the print started."), &[&format!("{secs:.0}")])
                        }
                        Err(e) => {
                            let text = fill(tr("Could not send: {}"), &[&e]);
                            app.notify_lasting(Level::Error, &text);
                            app.ui.set_send_status(text.into());
                            app.poll_status();
                            return;
                        }
                    };
                    app.notify_lasting(Level::Success, &text);
                    app.ui.set_send_status(text.into());
                    app.poll_status();
                });
            });
        });
    }

    /// Opens the current package in Bambu Connect, Bambu's own sender (for
    /// a printer that is not in Developer Mode): one click there prints it.
    fn send_connect(&self) {
        let Some((bytes, stem)) = self.current_package() else { return };
        self.ui.set_send_status(tr("Opening Bambu Connect…").into());
        std::thread::spawn(move || {
            let text = printer::open_in_connect(&bytes, &stem);
            let _ = slint::invoke_from_event_loop(move || with_app(|app| app.ui.set_send_status(text.into())));
        });
    }

    /// Asks the selected printer what it is doing, for the status bar.
    fn poll_status(&self) {
        if !printer::AVAILABLE {
            return;
        }
        let Some(p) = self.st.borrow().printer.and_then(|i| self.st.borrow().printers.get(i).cloned()) else {
            self.ui.set_printer_line(SharedString::new());
            return;
        };
        std::thread::spawn(move || {
            let line = match printer::status(&p) {
                Ok(s) => format!("{}: {s}", if p.name.is_empty() { &p.serial } else { &p.name }),
                Err(e) => format!("{}: {e}", p.ip),
            };
            let _ = slint::invoke_from_event_loop(move || with_app(|app| app.ui.set_printer_line(line.into())));
        });
    }

    fn start_status_polling(self: &Rc<Self>) {
        if !printer::AVAILABLE {
            return;
        }
        self.poll_status();
        let weak = Rc::downgrade(self);
        self.status_timer.start(slint::TimerMode::Repeated, Duration::from_secs(15), move || {
            if let Some(app) = weak.upgrade() {
                app.poll_status();
            }
        });
    }

    // ---------- 3D view ----------

    fn update_layer_label(&self) {
        self.codes_refresh();
        if let Some(text) = self.all_layer_label() {
            self.ui.set_layer_label(text.into());
            return;
        }
        let st = self.st.borrow();
        let n = st.layer_z.len();
        if n == 0 {
            self.ui.set_layer_label(SharedString::new());
            return;
        }
        let lo = usize::try_from(self.ui.get_layer_lo()).unwrap_or(0).min(n - 1);
        // What is drawn: on a pause or G-code mark, up to the layer below.
        let hi = self.codes_shown_top(usize::try_from(self.ui.get_layer_hi()).unwrap_or(0).min(n - 1)).max(lo);
        self.ui.set_layer_label(
            fill(tr("Layers {}–{} of 0–{} · Z {} mm"), &[&lo, &hi, &(n - 1), &format!("{:.2}", st.layer_z[hi])]).into(),
        );
    }

    fn view_ray(&self, x: f32, y: f32) -> crate::pick::Ray {
        crate::pick::ray(
            &self.camera.borrow(),
            x,
            y,
            self.ui.get_vp_width(),
            self.ui.get_vp_height(),
        )
    }

    /// The object under `(x, y)` and the hit.
    fn pick(&self, x: f32, y: f32) -> Option<(usize, crate::pick::Hit, crate::pick::Ray)> {
        let ray = self.view_ray(x, y);
        let st = self.st.borrow();
        st.world
            .iter()
            .enumerate()
            .filter_map(|(i, w)| crate::pick::hit_mesh(ray, &w.mesh, w.min, w.max).map(|h| (i, h)))
            .min_by(|a, b| a.1.t.total_cmp(&b.1.t))
            .map(|(i, h)| (i, h, ray))
    }

    /// `kind`: 0 down, 1 up, 2 moved while pressed, 3 moved with no button.
    fn pointer(self: &Rc<Self>, kind: i32, button: i32, x: f32, y: f32, keys: gizmo_input::Keys) {
        match kind {
            0 => self.pointer_down(button, x, y, keys),
            1 => self.pointer_up(),
            // A move: a drag while a button is held (whichever: the view's
            // TouchArea reports every move, since its `pressed` is the left
            // button's alone), else a hover.
            _ => {
                let held = self.st.borrow().drag.is_some() || self.st.borrow().paint.as_ref().is_some_and(paint_mode::PaintMode::stroking);
                match pointer_move_route(kind, held, self.ui.get_show_paths()) {
                    MoveRoute::Drag => return self.pointer_move(x, y, keys),
                    MoveRoute::Nothing => return,
                    MoveRoute::Hover => {}
                }
                if self.painting() {
                    self.paint_hover(x, y, keys.shift);
                } else if self.ui.get_phone() {
                    // No hover on a touch screen.
                } else if self.st.borrow().lay_mode {
                    self.lay_hover(x, y);
                } else {
                    self.gizmo_hover(x, y);
                }
            }
        }
    }

    fn pointer_down(self: &Rc<Self>, button: i32, x: f32, y: f32, keys: gizmo_input::Keys) {
        let paths = self.ui.get_show_paths();
        if self.painting() && !paths && self.paint_down(button, x, y, keys.shift) {
            return;
        }
        // On the phone a finger moves only the selected object; elsewhere it
        // turns the view, and a tap selects.
        let phone = self.ui.get_phone();
        if button == 0 && !paths && !self.painting() {
            // A gizmo handle takes the press first.
            if self.gizmo_press(x, y, keys) {
                self.request_render();
                return;
            }
            if self.st.borrow().lay_mode {
                // The face the hover shows: the same pick.
                self.lay_click(x, y);
                return;
            }
            let hit = self.pick(x, y);
            // Shift or Ctrl: a click adds or takes the object, a drag draws a
            // selection box.
            if !phone && (keys.shift || keys.ctrl) {
                self.st.borrow_mut().drag = Some(Drag::Box {
                    x0: x,
                    y0: y,
                    x,
                    y,
                    toggle: hit.map(|h| h.0),
                    moved: false,
                });
                return;
            }
            // A press on an object makes its plate the active one.
            if let Some((i, _, _)) = hit {
                let p = self.st.borrow().plate_of(i);
                if let Some(p) = p.filter(|&p| p != self.st.borrow().plates.active) {
                    self.set_active_plate(p);
                }
            }
            // A press on a selected object moves the whole selection; on
            // the desktop a press on another object selects it alone first.
            let on_selection = hit.is_some_and(|(i, _, _)| self.st.borrow().selection.contains(&i));
            if let Some((i, h, ray)) = hit
                && (!phone || on_selection)
            {
                if !on_selection {
                    self.select(Some(i));
                }
                self.gizmo_body_press(ray.origin + ray.dir * h.t, x, y, keys);
                self.st.borrow_mut().drag = Some(Drag::Object { index: i, moved: false, sx: x, sy: y });
                return;
            }
            if phone {
                self.st.borrow_mut().drag = Some(Drag::View {
                    button,
                    from: (x, y),
                    x,
                    y,
                    moved: false,
                    tap: Some(hit.map(|h| h.0)),
                });
                return;
            }
        }
        self.st.borrow_mut().drag = Some(Drag::View { button, from: (x, y), x, y, moved: false, tap: None });
    }

    fn pointer_up(self: &Rc<Self>) {
        if self.paint_up() {
            return;
        }
        let drag = self.st.borrow_mut().drag.take();
        match drag {
            Some(Drag::Gizmo { at, keys }) => {
                let dragged = self.st.borrow().gizmo.as_ref().is_some_and(|g| g.edit.is_some());
                self.gizmo_release();
                // A tap on a handle that never dragged: on the phone a tap on
                // what is under it (double taps, multi-select), on the
                // desktop a Shift/Ctrl click adds or takes that object.
                if !dragged {
                    let hit = self.pick(at.0, at.1).map(|h| h.0);
                    if self.ui.get_phone() {
                        self.phone_tap(hit);
                    } else if let (true, Some(i)) = (keys.shift || keys.ctrl, hit) {
                        self.toggle_selected(i);
                    }
                }
            }
            Some(Drag::Object { moved: true, .. }) => {
                self.gizmo_release();
            }
            // A tap on a selected object: on the phone a tap (double taps,
            // multi-select); on the desktop a click picks it alone.
            Some(Drag::Object { moved: false, index, .. }) => {
                self.st.borrow_mut().gizmo = None;
                if self.ui.get_phone() {
                    self.phone_tap(Some(index));
                } else if self.st.borrow().selection.len() > 1 {
                    self.select(Some(index));
                }
            }
            Some(Drag::Box { x0, y0, x, y, toggle, moved }) => {
                self.ui.set_box_visible(false);
                if moved {
                    self.box_select(box_select::ScreenRect::spanning([x0, y0], [x, y]));
                } else if let Some(i) = toggle {
                    self.toggle_selected(i);
                }
            }
            // Every plate's toolpaths: a click or tap on a plate makes it the
            // active one (what "Send" sends, the card's plate).
            Some(Drag::View { button: 0, moved: false, x, y, .. }) if self.all_on() => {
                if let Some(p) = self.plate_under(x, y) {
                    self.plate_clicked(p);
                }
            }
            // The phone: a tap selects what is under it, or nothing; a tap
            // on another plate's floor makes it the active one.
            Some(Drag::View { moved: false, tap: Some(hit), x, y, .. }) => {
                if hit.is_none()
                    && let Some(p) = self.plate_under(x, y)
                {
                    self.set_active_plate(p);
                }
                self.phone_tap(hit);
            }
            // A click on the empty plate drops the selection; on another
            // plate's floor it makes that plate the active one.
            Some(Drag::View { button: 0, moved: false, x, y, .. }) if !self.ui.get_show_paths() && !self.painting() => {
                if let Some(p) = self.plate_under(x, y) {
                    self.set_active_plate(p);
                }
                if !self.st.borrow().selection.is_empty() {
                    self.select(None);
                }
            }
            // A right click that never dragged, on a plate's floor: its
            // menu, where the pointer is (a right drag panned instead).
            Some(Drag::View { button: 2, moved: false, x, y, .. }) if !self.ui.get_show_paths() && !self.painting() => {
                if self.pick(x, y).is_none()
                    && let Some(p) = self.plate_under(x, y)
                {
                    self.show_plate_menu(p, x, y);
                }
            }
            _ => {}
        }
    }

    fn pointer_move(self: &Rc<Self>, x: f32, y: f32, keys: gizmo_input::Keys) {
        if self.st.borrow().paint.as_ref().is_some_and(paint_mode::PaintMode::stroking) {
            self.paint_drag(x, y);
            return;
        }
        let Some(drag) = self.st.borrow().drag else { return };
        match drag {
            Drag::View { button, from, x: lx, y: ly, moved, tap } => {
                let (dx, dy) = (x - lx, y - ly);
                let moved = moved || view_drag_started(from, (x, y));
                self.st.borrow_mut().drag = Some(Drag::View { button, from, x, y, moved, tap });
                let mut cam = self.camera.borrow_mut();
                if button == 0 {
                    cam.orbit(dx, dy);
                } else {
                    cam.pan(dx, dy, self.ui.get_vp_height());
                }
                drop(cam);
                self.request_render();
            }
            Drag::Gizmo { .. } => self.gizmo_move(x, y, keys),
            Drag::Object { index, moved, sx, sy } => {
                // A finger shakes: on the phone a tap on the selection must
                // not move it.
                let slack = if self.ui.get_phone() { 8.0 } else { 3.0 };
                if !moved && (x - sx).abs() + (y - sy).abs() < slack {
                    return;
                }
                self.st.borrow_mut().drag = Some(Drag::Object { index, moved: true, sx, sy });
                self.gizmo_move(x, y, keys);
            }
            Drag::Box { x0, y0, toggle, moved, .. } => {
                let moved = moved || (x - x0).abs() + (y - y0).abs() > 4.0;
                self.st.borrow_mut().drag = Some(Drag::Box { x0, y0, x, y, toggle, moved });
                if moved {
                    self.ui.set_box_visible(true);
                    self.ui.set_box_x(x0.min(x));
                    self.ui.set_box_y(y0.min(y));
                    self.ui.set_box_w((x - x0).abs());
                    self.ui.set_box_h((y - y0).abs());
                }
            }
        }
    }

    /// Two fingers on the phone's view: zoom by `factor`, move by `dx`,
    /// `dy`, or, when the twist began on the selected object, turn it by
    /// `degrees` (screen clockwise).
    fn pinch(self: &Rc<Self>, factor: f32, degrees: f32, dx: f32, dy: f32) {
        if self.twist_by(degrees) {
            return;
        }
        let mut cam = self.camera.borrow_mut();
        cam.zoom_by(factor);
        cam.pan(dx, dy, self.ui.get_vp_height());
        drop(cam);
        self.request_render();
    }

    /// Renders once the current event batch is done (many pointer moves
    /// make one frame).
    pub(crate) fn request_render(&self) {
        if self.render_pending.replace(true) {
            return;
        }
        slint::Timer::single_shot(Duration::ZERO, || with_app(|app| app.render_now()));
    }

    fn render_now(&self) {
        self.render_pending.set(false);
        let scale = self.ui.window().scale_factor();
        let w = (self.ui.get_vp_width() * scale).round();
        let h = (self.ui.get_vp_height() * scale).round();
        if w < 2.0 || h < 2.0 {
            return;
        }
        let paths = self.ui.get_show_paths() && self.ui.get_layer_count() > 0;
        {
            // By feature or by filament: a colouring of the kept toolpaths.
            let st = self.st.borrow();
            let colours: Vec<[u8; 4]> = (0..=st.extra_slots.len())
                .map(|s| {
                    let c = nudl_profile::flush::parse_colour(&slot_colour(&st, s)).unwrap_or([255, 255, 255]);
                    [c[0], c[1], c[2], 255]
                })
                .collect();
            self.renderer.borrow_mut().set_paths_colouring(st.by_filament && !st.extra_slots.is_empty(), &colours);
        }
        let lo = usize::try_from(self.ui.get_layer_lo()).unwrap_or(0);
        let hi = usize::try_from(self.ui.get_layer_hi()).unwrap_or(0);
        // On a pause or G-code mark: what is printed when it runs.
        let hi = if self.all_on() { hi } else { self.codes_shown_top(hi).max(lo) };
        let view = View {
            show_model: !paths,
            show_paths: paths,
            show_paint: self.painting() && !paths,
            layers: (lo, hi),
        };
        let gizmo = self.gizmo_frame();
        self.lay_frame();
        let all = self.all_shown();
        self.renderer.borrow_mut().set_all(all);
        self.renderer.borrow_mut().set_gizmo(gizmo);
        let texture = self
            .renderer
            .borrow_mut()
            .render(w as u32, h as u32, &self.camera.borrow(), view);
        match slint::Image::try_from(texture) {
            Ok(image) => self.ui.set_viewport(image),
            Err(e) => eprintln!("[nudl-gui] cannot show the 3D view: {e}"),
        }
        self.update_overlays();
        self.paint_frame_done();
    }

    // ---------- Screenshots (--screenshot) ----------

    fn maybe_start_screenshots(self: &Rc<Self>) {
        let start = self.shots.borrow().as_ref().is_some_and(|s| s.step == 0);
        if start {
            if let Some(s) = self.shots.borrow_mut().as_mut() {
                if s.only_paint {
                    s.step = PAINT_SHOTS;
                }
                if s.only_plates {
                    s.step = PLATE_SHOTS;
                }
                if s.only_priority {
                    s.step = PRIORITY_SHOTS;
                }
                if s.only_pack {
                    s.step = PACK_SHOTS;
                }
                if s.only_notices {
                    s.step = NOTICE_SHOTS;
                }
                if s.only_link {
                    s.step = LINK_SHOTS;
                }
                if s.only_settings {
                    s.step = SETTINGS_SHOTS;
                }
                if s.only_below {
                    s.step = BELOW_SHOTS;
                }
                if s.only_all {
                    s.step = ALL_SHOTS;
                }
                if s.only_objects {
                    s.step = OBJECT_SHOTS;
                }
                if s.only_layers {
                    s.step = LAYER_SHOTS;
                }
                if s.only_backup {
                    s.step = BACKUP_SHOTS;
                }
                if s.only_paths {
                    s.step = PATHS_SHOTS;
                }
                if s.only_start {
                    s.step = START_SHOTS;
                }
                if s.only_titlebar {
                    s.step = TITLEBAR_SHOTS;
                }
                if s.only_highlight {
                    s.step = HIGHLIGHT_SHOTS;
                }
                if s.only_codes {
                    s.step = CODE_SHOTS;
                }
                if s.only_fuzzy {
                    s.step = FUZZY_SHOTS;
                }
            }
            self.next_shot(Duration::from_millis(600));
        }
    }

    /// Writes the current package to `dir` and opens it as a sliced file
    /// (for the screenshots).
    fn shot_open_sliced(self: &Rc<Self>, dir: &Path) {
        let Some((bytes, _)) = self.current_package() else { return };
        let path = dir.join("sliced.gcode.3mf");
        let _ = std::fs::create_dir_all(dir);
        if std::fs::write(&path, &*bytes).is_ok() {
            self.open(path, true);
        }
    }

    /// A plate was sliced: a step waiting for every plate goes on once
    /// none is left.
    fn shot_plates_done(self: &Rc<Self>) {
        if !self.shots.borrow().as_ref().is_some_and(|s| s.wait_all) {
            return;
        }
        let keys = self.plate_keys();
        let left = self.plate_statuses(&keys).iter().any(|s| matches!(s, plates::Status::Slicing | plates::Status::Stale));
        if !left {
            if let Some(s) = self.shots.borrow_mut().as_mut() {
                s.wait_all = false;
                if let Some(t) = s.slice_all_at.take() {
                    let n = self.st.borrow().plates.count();
                    eprintln!("[nudl-gui] plates: all {n} plates sliced in {:.0} ms (slice all)", t.elapsed().as_secs_f64() * 1000.0);
                }
            }
            self.next_shot(Duration::from_millis(700));
        }
    }

    /// A step waits for a slice: when the active plate's slice is kept
    /// already and nothing is under way, it goes on without one.
    fn shot_kick(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.kick_timer.start(slint::TimerMode::Repeated, Duration::from_millis(400), move || {
            let Some(app) = weak.upgrade() else { return };
            let waiting = app.shots.borrow().as_ref().is_some_and(|s| s.wait_slice);
            if !waiting {
                app.kick_timer.stop();
                return;
            }
            let idle = {
                let st = app.st.borrow();
                !st.filling && !st.arranging && st.opened_at.is_none() && st.sliced.is_none()
            };
            // Nothing prints on the plate (no slice comes), or its slice is
            // kept.
            let done = match app.active_key() {
                None => true,
                Some(k) => !app.slicer.has(k) && app.active_result().is_some(),
            };
            if idle && !app.debounce.running() && done {
                app.kick_timer.stop();
                app.shot_slice_done();
            }
        });
    }

    /// A slice was exported: a step waiting for it goes on.
    fn shot_slice_done(self: &Rc<Self>) {
        let waiting = self.shots.borrow_mut().as_mut().is_some_and(|s| std::mem::take(&mut s.wait_slice));
        if waiting {
            self.next_shot(Duration::from_millis(600));
        }
    }

    /// The same step again after `after`, its next part.
    fn next_sub_shot(self: &Rc<Self>, after: Duration) {
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.sub += 1;
        }
        self.next_shot(after);
    }

    fn next_shot(self: &Rc<Self>, after: Duration) {
        let weak = Rc::downgrade(self);
        self.shot_timer.start(slint::TimerMode::SingleShot, after, move || {
            if let Some(app) = weak.upgrade() {
                app.shot_step();
            }
        });
    }

    /// Saves the window as `dir/name` (PNG).
    fn save_shot(&self, dir: &Path, name: &str) {
        match self.ui.window().take_snapshot() {
            Ok(buf) => {
                let img = nudl_gcode::thumbnail::Image {
                    width: buf.width(),
                    height: buf.height(),
                    rgba: buf.as_bytes().to_vec(),
                };
                let _ = std::fs::create_dir_all(dir);
                let path = dir.join(name);
                match std::fs::write(&path, nudl_gcode::thumbnail::encode_png(&img)) {
                    Ok(()) => eprintln!("[nudl-gui] screenshot {}", path.display()),
                    Err(e) => eprintln!("[nudl-gui] cannot write {}: {e}", path.display()),
                }
            }
            Err(e) => eprintln!("[nudl-gui] snapshot failed: {e}"),
        }
    }

    /// `--only link`: once the link's model is on the plate (or what it
    /// told is shown), `link.png` with the notices, then quits.
    /// `--only settings`: the desktop's Settings dialog (`settings.png`),
    /// then what closes it, as a hand would: a click on a switch (the focus
    /// in the dialog) and Escape (`settings-escape.png`), then one click
    /// outside (`settings-outside.png`), each logged (`settings shot:`). The
    /// phone: its Profiles tab scrolled to its settings, a page from the end
    /// (`phone-settings.png`) and the end (`phone-settings-end.png`).
    /// `--lang es` for Spanish.
    fn settings_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        use slint::platform::{Key, PointerEventButton, WindowEvent};
        let phone = self.ui.get_phone();
        let span = self.ui.get_phone_page_span();
        let win = self.ui.window();
        let size = win.size().to_logical(win.scale_factor());
        let click = |x: f32, y: f32| {
            let position = slint::LogicalPosition::new(x, y);
            win.dispatch_event(WindowEvent::PointerMoved { position });
            win.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
            win.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        };
        let open = |app: &Rc<Self>| if app.ui.get_settings_shown() { "STILL OPEN" } else { "closed" };
        match (phone, step) {
            (false, 0) => self.ui.invoke_show_settings(),
            (false, 1) => {
                save("settings.png");
                // "Check when nudl opens": the dialog's second section row
                // (a 520 x 765 px card a third down the window).
                let updater = self.ui.global::<crate::ui::Updater>();
                let before = updater.get_auto();
                let top = ((size.height - 765.0) / 3.0).max(48.0);
                click(size.width / 2.0 - 233.0, top + 173.0);
                let after = updater.get_auto();
                eprintln!(
                    "[nudl-gui] settings shot: a click on \"Check when nudl opens\" turned it {} ({})",
                    if after { "on" } else { "off" },
                    if after == before { "THE CLICK MISSED" } else { "the switch has the focus" }
                );
                // Put back.
                updater.set_auto(before);
                updater.invoke_auto_toggled(before);
            }
            (false, 2) => {
                let esc: SharedString = Key::Escape.into();
                win.dispatch_event(WindowEvent::KeyPressed { text: esc.clone() });
                win.dispatch_event(WindowEvent::KeyReleased { text: esc });
                eprintln!("[nudl-gui] settings shot: Escape with a switch focused: the dialog {}", open(self));
            }
            (false, 3) => {
                save("settings-escape.png");
                self.ui.invoke_show_settings();
            }
            (false, 4) => {
                click(24.0, size.height / 2.0);
                eprintln!("[nudl-gui] settings shot: one click outside: the dialog {}", open(self));
            }
            (false, _) => {
                save("settings-outside.png");
                let _ = slint::quit_event_loop();
                return;
            }
            (true, 0) => self.ui.set_phone_tab(1),
            (true, 1) => self.ui.set_phone_page_y(-(span - self.ui.get_phone_page_view()).max(0.0)),
            (true, 2) => {
                save("phone-settings.png");
                self.ui.set_phone_page_y(-span);
            }
            (true, _) => {
                save("phone-settings-end.png");
                let _ = slint::quit_event_loop();
                return;
            }
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
        }
        self.next_shot(Duration::from_millis(400));
    }

    fn link_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        if step == 0 {
            let busy = {
                let st = self.st.borrow();
                st.arranging || !st.loads.idle()
            };
            if let Some(s) = self.shots.borrow_mut().as_mut()
                && !busy
            {
                s.step += 1;
            }
            self.frame_plates(true);
            self.request_render();
            self.next_shot(Duration::from_millis(if busy { 200 } else { 1200 }));
            return;
        }
        let (objects, plates) = {
            let st = self.st.borrow();
            (st.objects.len(), st.plates.count())
        };
        let told: Vec<String> = self.notices.borrow().history().map(crate::notices::Notice::title).collect();
        eprintln!("[nudl-gui] link shot: {objects} object(s) on {plates} plate(s); told {told:?}");
        save("link.png");
        let _ = slint::quit_event_loop();
    }

    fn shot_step(self: &Rc<Self>) {
        let Some((dir, step, sub, shot_layer, only_paint)) =
            self.shots.borrow().as_ref().map(|s| (s.dir.clone(), s.step, s.sub, s.layer, s.only_paint))
        else {
            return;
        };
        let save = |name: &str| self.save_shot(&dir, name);
        let mut wait = Duration::from_millis(500);
        if step >= FUZZY_SHOTS {
            self.fuzzy_shot(step - FUZZY_SHOTS, &save);
            return;
        }
        if step >= CODE_SHOTS {
            self.codes_shot(step - CODE_SHOTS, &save);
            return;
        }
        if step >= HIGHLIGHT_SHOTS {
            self.highlight_shot(step - HIGHLIGHT_SHOTS, &save);
            return;
        }
        #[cfg(not(target_os = "android"))]
        if step >= TITLEBAR_SHOTS {
            self.titlebar_shot(step - TITLEBAR_SHOTS, &dir, &save);
            return;
        }
        if step >= START_SHOTS {
            self.start_shot(step - START_SHOTS, &dir, &save);
            return;
        }
        if step >= PATHS_SHOTS {
            self.paths_shot(step - PATHS_SHOTS, &save);
            return;
        }
        if step >= BACKUP_SHOTS {
            self.backup_shot(step - BACKUP_SHOTS, &save);
            return;
        }
        if step >= LAYER_SHOTS {
            self.layers_shot(step - LAYER_SHOTS, &save);
            return;
        }
        if step >= OBJECT_SHOTS {
            self.objects_shot(step - OBJECT_SHOTS, &save);
            return;
        }
        if step >= ALL_SHOTS {
            self.all_shot(step - ALL_SHOTS, &save);
            return;
        }
        if step >= BELOW_SHOTS {
            self.below_shot(step - BELOW_SHOTS, &save);
            return;
        }
        if step >= SETTINGS_SHOTS {
            self.settings_shot(step - SETTINGS_SHOTS, &save);
            return;
        }
        if step >= LINK_SHOTS {
            self.link_shot(step - LINK_SHOTS, &save);
            return;
        }
        if step >= NOTICE_SHOTS {
            self.notice_shot(step - NOTICE_SHOTS, &save);
            return;
        }
        if step >= PACK_SHOTS {
            self.pack_shot(step - PACK_SHOTS, &save);
            return;
        }
        if step >= PRIORITY_SHOTS {
            self.priority_shot(step - PRIORITY_SHOTS);
            return;
        }
        if self.ui.get_phone() {
            self.phone_shot(step, &save);
            return;
        }
        match step {
            0 => {
                save("lite.png");
                self.ui.set_advanced(true);
                self.refresh_settings();
                self.ui.invoke_show_settings();
            }
            1 => {
                save("settings.png");
                self.ui.invoke_close_popups();
                save("advanced.png");
                self.ui.set_advanced(false);
                self.refresh_settings();
                let n = self.ui.get_layer_count();
                self.ui.set_show_paths(true);
                self.ui.set_layer_lo(0);
                self.ui.set_layer_hi(shot_layer.map_or(n / 2, |l| l.clamp(0, (n - 1).max(0))).max(0));
                self.update_layer_label();
                self.request_render();
            }
            2 => {
                save("toolpaths.png");
                // Change a setting and time the round trip in the log.
                self.ui.set_layer_hi(self.ui.get_layer_count() - 1);
                self.update_layer_label();
                self.lite_edited("infill", 25);
                wait = Duration::from_millis(1500);
            }
            3 => {
                save("toolpaths-infill25.png");
                // The printer picker: vendors, then models and nozzles.
                self.browse(0);
                self.ui.invoke_show_browse();
            }
            4 => {
                save("browse.png");
                self.ui.invoke_close_popups();
                // A plate of several objects: two copies, arranged, one
                // turned and selected.
                self.ui.set_show_paths(false);
                self.select(Some(0));
                self.duplicate_selected();
                self.select(Some(0));
                self.duplicate_selected();
                self.transform_edited("rz", 45.0);
                self.select(None);
                self.arrange_all();
                self.frame_plate();
                self.request_render();
                wait = Duration::from_millis(2500);
            }
            5 if sub == 0 => {
                // Two of the three selected by mouse, the gizmo on them.
                self.shot_desktop_selection();
                self.request_render();
                self.next_sub_shot(wait);
                return;
            }
            5 if sub == 1 => {
                save("plate.png");
                // A rotate drag in progress: the Z ring 40° round, held.
                let held = self.ring_turn_keep(crate::gizmo::axis::Axis::Z, 40.0, true);
                eprintln!("[nudl-gui] gizmo: rotate held {held}, label {:?}", self.ui.get_gizmo_label());
                self.request_render();
                self.next_sub_shot(wait);
                return;
            }
            5 => {
                save("plate-rotate.png");
                self.gizmo_abort();
                self.st.borrow_mut().drag = None;
                self.ui.set_show_paths(true);
                self.update_layer_label();
                self.request_render();
            }
            6 => {
                save("plate-paths.png");
                self.ui.set_show_paths(false);
                self.request_render();
                // The dialog at its tallest: progress bar and status line.
                self.ui.set_send_busy(true);
                self.ui.set_send_progress(0.6);
                self.ui.set_send_status(fill(tr("Sending to {}…"), &[&"192.168.1.10"]).into());
                self.ui.invoke_show_printer();
            }
            7 => {
                save("printer.png");
                self.ui.set_send_busy(false);
                self.ui.set_send_status("".into());
                self.ui.invoke_close_popups();
                // "Vincular celular", made up; with `NUDL_PAIR_SHOT_LIVE` set,
                // the running bridge's real code and paired phones.
                #[cfg(not(target_os = "android"))]
                if std::env::var_os("NUDL_PAIR_SHOT_LIVE").is_some() {
                    self.ui.global::<crate::ui::PcPair>().invoke_start();
                } else {
                    crate::pairing::demo();
                }
                self.ui.invoke_show_pair();
                // AMS: a second filament in red, the middle object on it.
                self.slot_add();
                self.slot_colour(1, 2);
                self.object_slot_cycle(1);
                self.select(None);
                wait = Duration::from_millis(2500);
            }
            8 => {
                save("pair.png");
                self.ui.invoke_close_popups();
                save("ams-plate.png");
                self.ui.set_show_paths(true);
                self.ui.set_colour_by_filament(true);
                self.st.borrow_mut().by_filament = true;
                self.schedule_slice();
                self.update_layer_label();
                wait = Duration::from_millis(2500);
            }
            9 => {
                if !only_paint {
                    save("ams-paths.png");
                }
                // Support painting: the middle object (the whole plate
                // with --only paint), painted by script.
                self.paint_shots_begin(only_paint);
                wait = Duration::from_millis(1200);
            }
            10 => {
                self.paint_script();
                self.render_now();
                // The next shot once the stroke's slice is in.
                wait = Duration::ZERO;
            }
            11 => {
                save("paint.png");
                // The smart fill's hover mark.
                self.ui.set_paint_tool(2);
                self.paint_settings_changed();
                let (w, h) = (self.ui.get_vp_width(), self.ui.get_vp_height());
                self.pointer(3, 0, w * 0.5, h * 0.45, gizmo_input::Keys::default());
                wait = Duration::from_millis(600);
            }
            12 => {
                save("paint-fill.png");
                self.ui.set_paint_tool(0);
                self.paint_settings_changed();
                let objects = self.st.borrow().objects.clone();
                self.write_project(objects, dir.join("painted.3mf"));
                // Supports on: the painting in the toolpaths.
                self.set_override("enable_support", "1");
                wait = Duration::ZERO;
            }
            13 => {
                self.ui.set_show_paths(true);
                self.ui.set_layer_lo(0);
                self.ui.set_layer_hi((self.ui.get_layer_count() - 1).max(0));
                self.update_layer_label();
                self.request_render();
            }
            14 => {
                save("paint-supports.png");
                // The package opened as a sliced file (issue #3).
                self.shot_open_sliced(&dir);
                wait = Duration::ZERO;
            }
            15 => {
                save("sliced.png");
                // A model ends it: the project saved above, read back.
                self.open(dir.join("painted.3mf"), true);
                wait = Duration::ZERO;
            }
            16 => {
                save("sliced-left.png");
                if let Some(s) = self.shots.borrow_mut().as_mut() {
                    s.step = PLATE_SHOTS;
                }
                self.next_shot(Duration::from_millis(300));
                return;
            }
            PLATE_SHOTS.. => {
                self.plate_shot(step, &dir, &save);
                return;
            }
            _ => return,
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
            s.sub = 0;
            // Zero: wait for the slice in flight instead.
            s.wait_slice = wait.is_zero();
        }
        if wait.is_zero() {
            self.shot_kick();
        } else {
            self.next_shot(wait);
        }
    }
}

impl App {
    /// The plate shots, desktop or phone (see `app/plate_shots.rs`).
    fn plate_shot(self: &Rc<Self>, step: u32, dir: &Path, save: &dyn Fn(&str)) {
        let phone = self.ui.get_phone();
        // `None`: wait for every plate to be sliced.
        let mut wait = Some(Duration::from_millis(700));
        match step - PLATE_SHOTS {
            0 => {
                // From a model view of one plate: three plates of it.
                self.paint_leave();
                self.ui.set_show_paths(false);
                self.ui.set_phone_object_sheet(false);
                self.shot_three_plates();
                wait = None;
            }
            1 => {
                // A locked plate shows its lock (the phone: the active one,
                // for its sheet).
                let p = if phone { self.st.borrow().plates.active } else { 1 };
                if self.st.borrow().plates.count() > p {
                    self.toggle_lock(p);
                }
                self.frame_plates(true);
                self.request_render();
            }
            2 => {
                save(if phone { "phone-plates.png" } else { "plates.png" });
                if phone {
                    self.ui.set_phone_plate_sheet(true);
                } else {
                    // Four filaments: the inspector scrolls, the result and
                    // its buttons stay.
                    for _ in 0..3 {
                        self.slot_add();
                    }
                }
            }
            3 => {
                if phone {
                    save("phone-plate-sheet.png");
                    self.ui.set_phone_plate_sheet(false);
                } else {
                    save("plates-panel.png");
                    for _ in 0..3 {
                        let last = self.st.borrow().extra_slots.len();
                        self.slot_remove(last);
                    }
                    self.shot_move_across();
                }
                // The toolpaths of the active plate, with the switcher.
                self.ui.set_show_paths(true);
                self.ui.set_layer_lo(0);
                self.ui.set_layer_hi((self.ui.get_layer_count() - 1).max(0));
                self.update_layer_label();
                self.frame_plate();
                self.request_render();
            }
            4 => {
                save(if phone { "phone-plates-paths.png" } else { "plates-paths.png" });
                // Another plate's toolpaths: kept on the GPU or rebuilt from
                // its G-code.
                let t = Instant::now();
                self.plate_clicked(2);
                eprintln!("[nudl-gui] plates: plate 3's toolpaths asked for in {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
                self.frame_plate();
                wait = Some(Duration::from_millis(1500));
            }
            5 => {
                save(if phone { "phone-plates-paths-3.png" } else { "plates-paths-3.png" });
                let (n, bytes) = self.renderer.borrow().preview_memory();
                let packages: usize = self.st.borrow().plates.results.values().map(|r| r.out.package.len()).sum();
                eprintln!(
                    "[nudl-gui] plates: {n} preview(s) on the GPU ({:.1} MB), {} slice(s) kept ({:.1} MB of packages)",
                    bytes as f64 / 1e6,
                    self.st.borrow().plates.results.len(),
                    packages as f64 / 1e6
                );
                // The last plate shown: its chip scrolled into view.
                let last = self.st.borrow().plates.count() - 1;
                self.ui.set_show_paths(false);
                self.set_active_plate(last);
                if !phone {
                    self.shot_export_all(&dir.join("plates.gcode.3mf"));
                    self.shot_save_plates(dir.join("plates.3mf"));
                    self.shot_save_bread(&dir.join("plates.bread"));
                }
            }
            6 => {
                save(if phone { "phone-plates-last.png" } else { "plates-last.png" });
                // The save panel ("Bambu Studio compatible").
                self.ui.invoke_ask_save();
                save(if phone { "phone-save-project.png" } else { "save-project.png" });
                // As .bread: a new file, or back into the one it came from.
                let project = self.ui.global::<crate::ui::Project>();
                let (was, from) = (project.get_as_bread(), project.get_from_bread());
                project.set_as_bread(true);
                save(if phone { "phone-save-project-bread.png" } else { "save-project-bread.png" });
                project.set_from_bread(!phone);
                save(if phone { "phone-save-project-bread-back.png" } else { "save-project-bread-back.png" });
                project.set_as_bread(was);
                project.set_from_bread(from);
                self.ui.invoke_close_save();
                // Export all's banner while it waits (its layout; the plates
                // here are made up).
                let waiting = fill(&self.ui.global::<crate::Strings>().get_export_waiting(), &[&"3, 7"]);
                self.ui.set_export_waiting(waiting.into());
                save(if phone { "phone-export-waiting.png" } else { "export-waiting.png" });
                self.ui.set_export_waiting(SharedString::new());
                if phone {
                    let _ = slint::quit_event_loop();
                    return;
                }
                // Frame time from 1 to 32 plates of 10 objects.
                self.shot_bench_view(1, 10);
                self.shot_pan();
                self.shot_close_menu();
                self.shot_bench_view(32, 10);
                self.shot_pan();
                save("plates-view-menu.png");
                self.shot_close_menu();
                self.shot_bench_drag(120);
                // The same objects on one plate: what plates cost apart from
                // what stands on them.
                self.shot_bench_view(1, 320);
                // 200 of them arranged over the plates, in the background.
                {
                    let mut st = self.st.borrow_mut();
                    st.objects.truncate(200);
                    st.world.truncate(200);
                }
                self.refresh_scene();
                let t = Instant::now();
                self.repack();
                eprintln!("[nudl-gui] plates: arrange all plates of 200 objects started, the UI thread back in {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
                wait = Some(Duration::from_millis(8000));
            }
            7 => {
                // The package of several plates, opened as it is.
                self.open(dir.join("plates.gcode.3mf"), true);
                wait = Some(Duration::from_millis(2500));
            }
            8 => {
                save("plates-sliced.png");
                self.plate_clicked(1);
                wait = Some(Duration::from_millis(1500));
            }
            9 => {
                save("plates-sliced-2.png");
                let _ = slint::quit_event_loop();
                return;
            }
            _ => return,
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
            s.wait_all = wait.is_none();
        }
        match wait {
            Some(w) => self.next_shot(w),
            None => self.shot_plates_done(),
        }
    }

    /// The phone layout's screenshots (`--phone --screenshot <dir>`): its
    /// Ajustes tab, the toolpaths, Perfiles, Impresoras, then editing the
    /// plate by touch: an object selected (handle, actions, the bed's
    /// front), its sheet, 4 copies, the bed filled, the panel folded.
    fn phone_shot(self: &Rc<Self>, step: u32, save: &dyn Fn(&str)) {
        if crate::remote::running() {
            match crate::remote::live_shot(step, save) {
                Some((next, wait)) => {
                    if let Some(s) = self.shots.borrow_mut().as_mut() {
                        s.step = next;
                    }
                    self.next_shot(wait);
                }
                None => {
                    let _ = slint::quit_event_loop();
                }
            }
            return;
        }
        let mut wait = Duration::from_millis(500);
        match step {
            0 => {
                save("phone-lite.png");
                let n = self.ui.get_layer_count();
                self.ui.set_show_paths(true);
                self.ui.set_layer_lo(0);
                self.ui.set_layer_hi((n / 2).max(0));
                self.update_layer_label();
                self.request_render();
            }
            1 => {
                save("phone-paths.png");
                self.ui.set_phone_tab(1);
            }
            2 => {
                save("phone-profiles.png");
                self.ui.set_phone_tab(2);
            }
            3 => {
                save("phone-printers.png");
                self.ui.set_phone_tab(0);
                self.ui.set_show_paths(false);
                self.select(Some(0));
                self.request_render();
                wait = Duration::from_millis(800);
            }
            4 => {
                save("phone-selected.png");
                // The handle and the twist, driven as a finger would.
                self.shot_touch_checks();
                self.ui.set_phone_object_sheet(true);
                wait = Duration::ZERO;
            }
            5 => {
                save("phone-object-sheet.png");
                self.ui.set_phone_object_sheet(false);
                self.set_copies(4);
                wait = Duration::ZERO;
            }
            6 => {
                save("phone-copies4.png");
                // Several selected by taps, moved by the handle, turned and
                // centred as a group.
                self.shot_multi_checks();
                self.frame_plate();
                self.request_render();
                wait = Duration::from_millis(1500);
            }
            7 => {
                save("phone-multi.png");
                self.select_all();
                self.request_render();
            }
            8 => {
                save("phone-all.png");
                self.ui.set_phone_object_sheet(true);
            }
            9 => {
                save("phone-all-sheet.png");
                self.ui.set_phone_object_sheet(false);
                self.select(Some(0));
                self.set_copies(1);
                wait = Duration::ZERO;
            }
            10 => {
                // Its slice comes once the fill (on a thread) is in.
                self.fill_bed();
                wait = Duration::ZERO;
            }
            11 => {
                save("phone-filled.png");
                self.ui.set_phone_panel_open(false);
                wait = Duration::from_millis(900);
            }
            12 => {
                save("phone-collapsed.png");
                self.ui.set_phone_panel_open(true);
                self.shot_open_sliced(&self.shots.borrow().as_ref().map(|s| s.dir.clone()).unwrap_or_default());
                wait = Duration::ZERO;
            }
            13 => {
                save("phone-sliced.png");
                // The Impresoras tab with made-up states of the PC's bridge
                // (`remote::demo`): paired with a printer idle, printing,
                // its camera, the send sheet, a refused pairing.
                self.ui.set_phone_tab(2);
                crate::remote::demo(1);
            }
            14 => {
                save("phone-remote-idle.png");
                crate::remote::demo(2);
            }
            15 => {
                save("phone-remote-printing.png");
                crate::remote::demo(3);
                // Down to the camera.
                self.ui.set_phone_page_y(-420.0);
                wait = Duration::from_millis(800);
            }
            16 => {
                save("phone-remote-camera.png");
                self.ui.set_phone_page_y(0.0);
                crate::remote::demo(4);
            }
            17 => {
                save("phone-remote-send.png");
                crate::remote::demo(5);
            }
            18 => {
                save("phone-remote-pair-error.png");
                // "Leer QR" (`scan::demo`): live on a nudl code, a QR that
                // is not nudl's, the desktop's image picker, the camera refused.
                crate::scan::demo(0);
            }
            19 => {
                save("phone-scan-live.png");
                crate::scan::demo(1);
            }
            20 => {
                save("phone-scan-not-nudl.png");
                crate::scan::demo(2);
            }
            21 => {
                save("phone-scan-desktop.png");
                crate::scan::demo(3);
            }
            22 => {
                save("phone-scan-denied.png");
                crate::scan::demo(4);
                if let Some(s) = self.shots.borrow_mut().as_mut() {
                    s.step = PLATE_SHOTS;
                }
                self.ui.set_phone_tab(0);
                self.next_shot(Duration::from_millis(300));
                return;
            }
            PLATE_SHOTS.. => {
                let dir = self.shots.borrow().as_ref().map(|s| s.dir.clone()).unwrap_or_default();
                self.plate_shot(step, &dir, save);
                return;
            }
            _ => return,
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
            s.wait_slice = wait.is_zero();
        }
        if wait.is_zero() {
            self.shot_kick();
        } else {
            self.next_shot(wait);
        }
    }
}

/// A model opened on the loading thread: its objects with their meshes in
/// bed space, its plates.
struct LoadedProject {
    objects: Vec<Object>,
    world: Vec<Arc<WorldMesh>>,
    plates: Vec<PlateInfo>,
    /// What the loader tells about what it left out.
    notes: Vec<String>,
    /// Each object stands where the file has it, on its plate.
    placed: bool,
    /// A 3MF's filament changes by height and painted colours.
    colours: Option<nudl_model::filaments::ColourInfo>,
}

/// What a file opened as.
enum Opened {
    /// A model's objects, and what the loader tells about them.
    Model(Box<LoadedProject>),
    /// A sliced package (`.gcode.3mf`), opened as it is.
    Sliced(Box<crate::sliced::SlicedFile>),
}

/// [`open_file_as`] as a file the person opens.
#[cfg(test)]
fn open_file(path: &Path, layout: &nudl_model::plates::PlateLayout, center: [f64; 2]) -> Result<Opened, String> {
    open_file_as(path, layout, center, false)
}

/// Opens `path` off the UI thread: a model's objects (a project's plates
/// with them; one plate's objects centred on `center`, unless `as_saved`:
/// a backup's stand where it has them, `load_project_as_saved`), or a
/// sliced package (by its name, or a 3MF with no model that holds a plate
/// G-code). Errors are in the interface's language, for the note.
fn open_file_as(path: &Path, layout: &nudl_model::plates::PlateLayout, center: [f64; 2], as_saved: bool) -> Result<Opened, String> {
    // A mesh with errors goes to Caliper first when it is installed (as in
    // Breadslicer; nothing on Android).
    nudl_model::use_caliper(true);
    let sliced = |bytes: Vec<u8>| crate::sliced::read(bytes).map(|f| Opened::Sliced(Box::new(f)));
    if crate::sliced::is_sliced_name(path) {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        return sliced(bytes);
    }
    // A project's filament changes and painted colours, read beside it.
    let (loaded, colours) = rayon::join(
        || {
            if as_saved {
                nudl_model::plates::load_project_as_saved(path, layout)
            } else {
                nudl_model::plates::load_project(path, layout)
            }
        },
        || nudl_model::is_project_file(path).then(|| nudl_model::filaments::read_3mf_colours(path)),
    );
    match loaded {
        Ok(p) => {
            let mut objects = p.objects;
            // One plate's objects, centred on the active plate.
            if !p.placed {
                let c = layout.centre(0);
                for o in &mut objects {
                    o.placement.position[0] += center[0] - c[0];
                    o.placement.position[1] += center[1] - c[1];
                }
            }
            // The bed-space meshes here, not on the UI thread.
            use rayon::prelude::*;
            let world: Vec<Arc<WorldMesh>> = objects.par_iter().map(|o| Arc::new(o.world_mesh())).collect();
            Ok(Opened::Model(Box::new(LoadedProject {
                objects,
                world,
                plates: p.plates,
                notes: p.notes,
                placed: p.placed,
                colours,
            })))
        }
        Err(e) => {
            if nudl_model::is_project_file(path)
                && let Ok(bytes) = std::fs::read(path)
                && crate::sliced::has_plate_gcode(&bytes)
            {
                return sliced(bytes);
            }
            let text = e.to_string();
            if text.contains("no mesh leaves") || text.ends_with("no triangles") {
                return Err(fill(tr("{}: it has no part to slice."), &[&path.display()]));
            }
            Err(text)
        }
    }
}

/// The "did not fit" notice's titles (one object, several): left where
/// they were (an arrange), or parked in front of the plates (a pack).
fn no_room_titles(parked: bool) -> (&'static str, &'static str) {
    if parked {
        (
            tr("1 object fits on no plate: it is parked in front of the plates (in yellow)"),
            tr("{} objects fit on no plate: they are parked in front of the plates (in yellow)"),
        )
    } else {
        (
            tr("1 object did not fit on any plate: it stays where it was (in yellow)"),
            tr("{} objects did not fit on any plate: they stay where they were (in yellow)"),
        )
    }
}

/// The "Repaired" notice's titles, one model and several (`{}`: how many),
/// with the Caliper version that repaired them.
fn repaired_titles(caliper: Option<&str>) -> (String, String) {
    match caliper {
        Some(v) => (fill(tr("Repaired 1 model (Caliper {})"), &[&v]), fill(tr("Repaired {} models (Caliper {})"), &[&"{}", &v])),
        None => (tr("Repaired 1 model").to_owned(), tr("Repaired {} models").to_owned()),
    }
}

/// What the repair on opening changed in an object's mesh: its line in the
/// "Repaired" notice's details.
fn repair_item(name: &str, r: &nudl_model::Repaired) -> String {
    let mut done = Vec::new();
    if r.flipped_faces > 0 {
        done.push(fill(tr("flipped faces: {}"), &[&r.flipped_faces]));
    }
    if r.holes_filled > 0 {
        done.push(fill(tr("filled holes: {}"), &[&r.holes_filled]));
    }
    if r.faces_removed > 0 {
        done.push(fill(tr("removed bad faces: {}"), &[&r.faces_removed]));
    }
    if r.vertices_welded > 0 {
        done.push(fill(tr("closed cracks: {}"), &[&r.vertices_welded]));
    }
    if r.edges_split > 0 {
        done.push(fill(tr("separated touching parts: {}"), &[&r.edges_split]));
    }
    if done.is_empty() { name.to_owned() } else { format!("{name}: {}", done.join(", ")) }
}

/// Bambu's arrange spacing for supports: the gap between objects and the
/// margin from the bed's edge, mm. Its `ArrangePolygon::brim_width` is 6 mm
/// with normal supports, 24 with tree supports (twice the branch radius);
/// each object grows by it (normal) or by half of it (tree,
/// `update_selected_items_inflation`), and the bed shrinks by half of it
/// (`get_shrink_bedpts`). Without supports Bambu lets objects touch; nudl
/// keeps 2 mm, and no margin.
fn arrange_spacing(raw: &RawConfig) -> (f64, f64) {
    if !raw.bool_or("enable_support", false) {
        return (2.0, 0.0);
    }
    if raw.str("support_type").is_some_and(|t| t.starts_with("tree")) { (24.0, 12.0) } else { (12.0, 3.0) }
}

/// A fill bed's gap and margin at the bed's edge: Bambu's `FillBedJob`
/// shrinks the bed (`get_shrink_bedpts`) before the supports' room is
/// known, by the per-object skirt alone (`get_real_skirt_dist`), and nudl
/// prints one skirt round everything (no `skirt_per_object`): no margin.
fn fill_spacing(raw: &RawConfig) -> (f64, f64) {
    (arrange_spacing(raw).0, 0.0)
}

/// The arrange's bed and gap.
fn arrange_params(lo: [f64; 2], hi: [f64; 2], gap: f64, edge: f64) -> ArrangeParams {
    ArrangeParams {
        bed_min: lo,
        bed_max: hi,
        spacing: gap,
        edge,
    }
}

/// What an arrange takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArrangeScope {
    /// New objects (opened, duplicated, copies) where there is room.
    New,
    /// The selection, onto the active plate around the rest.
    Selected,
    /// The active plate's objects.
    Plate,
    /// The active plate's objects turned best side down ("Orient this
    /// plate").
    Orient,
}

/// What to tell when a load overtakes the arrange or orient in flight
/// (`scope`): one the user asked for no longer applies; new objects' own
/// go with the load's.
fn overtaken_text(scope: Option<ArrangeScope>) -> Option<&'static str> {
    match scope? {
        ArrangeScope::Plate | ArrangeScope::Selected => Some(tr("The arrange stopped: files were opened meanwhile. Press A again to arrange.")),
        ArrangeScope::Orient => Some(tr("Orienting the plate stopped: files were opened meanwhile. Orient it again.")),
        ArrangeScope::New => None,
    }
}

/// What to tell when the arrange or orient in flight (`scope`) failed.
fn failed_text(scope: Option<ArrangeScope>) -> &'static str {
    if scope == Some(ArrangeScope::Orient) {
        tr("Orienting stopped unexpectedly: nothing was turned.")
    } else {
        tr("Arranging stopped unexpectedly: nothing was moved.")
    }
}

/// What a load landing does with a pack in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoadAction {
    /// No pack: its objects are arranged.
    Arrange,
    /// Added to the plates: the pack stops and packs again with them.
    Repack,
    /// Another project in place of the plates: the old one's pack stops,
    /// the new one is arranged (never packed unasked).
    StopAndArrange,
}

fn load_during_pack(packing: bool, replace: bool) -> LoadAction {
    match (packing, replace) {
        (false, _) => LoadAction::Arrange,
        (true, false) => LoadAction::Repack,
        (true, true) => LoadAction::StopAndArrange,
    }
}

/// The preview keys of an open sliced file's plates (plate keys are hashes
/// of what plates hold: these stay clear of them).
const SLICED_KEY: u64 = 0xF000_0000_0000_0000;

use crate::slicer::plate_name;

fn hms(s: f64) -> String {
    let s = s.round() as u64;
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    } else {
        format!("{}m {:02}s", s / 60, s % 60)
    }
}

/// Bambu PLA Basic colours offered for a slot.
const PALETTE: [&str; 16] = [
    "#FFFFFF", "#000000", "#C12E1F", "#F4EE2A", "#00AE42", "#0A2989", "#5E43B7", "#FF6A13", "#8E9089",
    "#545454", "#D1D3D5", "#9D432C", "#E4BD68", "#F55A74", "#0086D6", "#5B6579",
];

/// The colour of slot `slot` (0-based) as a `#RRGGBB` string.
fn slot_colour(st: &State, slot: usize) -> String {
    let profile_colour = |raw: &RawConfig| raw.str("filament_colour").unwrap_or("#FFFFFF").to_owned();
    if slot == 0 {
        if st.slot1_colour.is_empty() { profile_colour(&st.profiles[2]) } else { st.slot1_colour.clone() }
    } else {
        st.extra_slots.get(slot - 1).map_or_else(|| "#FFFFFF".to_owned(), |(_, raw, c)| {
            if c.is_empty() { profile_colour(raw) } else { c.clone() }
        })
    }
}

fn slint_colour(hex: &str) -> slint::Color {
    let c = nudl_profile::flush::parse_colour(hex).unwrap_or([255, 255, 255]);
    slint::Color::from_rgb_u8(c[0], c[1], c[2])
}

impl App {
    /// The slots in force, slot 1 first.
    fn slots(&self, st: &State) -> Vec<nudl_profile::Slot> {
        let mut v = vec![nudl_profile::Slot {
            filament: st.profiles[2].clone(),
            colour: slot_colour(st, 0),
        }];
        for (i, (_, raw, _)) in st.extra_slots.iter().enumerate() {
            v.push(nudl_profile::Slot {
                filament: raw.clone(),
                colour: slot_colour(st, i + 1),
            });
        }
        v
    }

    /// The worker's multi-filament part for objects `on` (a plate's): `None`
    /// with one slot.
    fn multi_job(&self, st: &State, plate: usize, on: &[usize]) -> Option<slicer::MultiJob> {
        // Filament changes (the AMS, colour by height) are Bambu's: another
        // vendor's printer prints the first filament.
        if st.extra_slots.is_empty() || !nudl_profile::is_bambu_machine(&st.profiles[0]) {
            return None;
        }
        let set = ProfileSet {
            machine: st.profiles[0].clone(),
            process: st.profiles[1].clone(),
            filament: st.profiles[2].clone(),
        };
        let slots = self.slots(st);
        let slot_raws = slots
            .iter()
            .map(|s| {
                let mut r = set.merged_with(&s.filament);
                st.overrides.apply(&mut r);
                r
            })
            .collect();
        Some(slicer::MultiJob {
            slot_raws,
            flush: set.flush_matrix(&slots),
            runs: on.iter().map(|&i| st.objects[i].filaments.clone()).collect(),
            // The plate's filament changes by height (Bambu's `ToolChange`
            // marks, applied when its objects print with one filament).
            height_changes: st
                .plates
                .list
                .get(plate)
                .map(|p| p.custom_gcodes.tool_changes(slots.len(), layer_codes::object_filaments(st, on)))
                .unwrap_or_default(),
        })
    }

    /// The slot rows of the FILAMENTOS section.
    fn refresh_slots(&self) {
        let st = self.st.borrow();
        let used = self.catalog.borrow().used[2].clone();
        let mut rows = vec![SlotRow {
            name: st.names[2].clone().into(),
            colour: slint_colour(&slot_colour(&st, 0)),
            profile_index: -1,
        }];
        for (i, (name, _, _)) in st.extra_slots.iter().enumerate() {
            rows.push(SlotRow {
                name: name.clone().into(),
                colour: slint_colour(&slot_colour(&st, i + 1)),
                profile_index: used.iter().position(|n| n == name).and_then(|p| i32::try_from(p).ok()).unwrap_or(-1),
            });
        }
        let names: Vec<SharedString> = used.iter().map(|n| SharedString::from(n.as_str())).collect();
        self.ui.set_slot_profiles(ModelRc::new(VecModel::from(names)));
        self.ui.set_slots(ModelRc::new(VecModel::from(rows)));
        let palette: Vec<slint::Color> = PALETTE.iter().map(|c| slint_colour(c)).collect();
        self.ui.set_palette(ModelRc::new(VecModel::from(palette)));
    }

    fn slots_changed(self: &Rc<Self>) {
        self.put_other_changes();
        {
            let mut guard = self.st.borrow_mut();
            let st = &mut *guard;
            let n = st.extra_slots.len() + 1;
            for o in &mut st.objects {
                o.clamp_slots(n);
            }
            st.saved.slots = st.extra_slots.iter().map(|(n, _, c)| (n.clone(), c.clone())).collect();
            st.saved.slot1_colour.clone_from(&st.slot1_colour);
            if st.extra_slots.is_empty() {
                st.by_filament = false;
            }
        }
        self.ui.set_colour_by_filament(self.st.borrow().by_filament);
        self.persist();
        self.refresh_slots();
        self.settings_changed();
    }

    /// Adds a slot with the same filament as slot 1, in the next palette
    /// colour not in use.
    fn slot_add(self: &Rc<Self>) {
        {
            let mut st = self.st.borrow_mut();
            if st.extra_slots.len() + 1 >= nudl_profile::MAX_SLOTS {
                return;
            }
            let taken: Vec<String> = (0..=st.extra_slots.len()).map(|i| slot_colour(&st, i).to_uppercase()).collect();
            let colour = PALETTE
                .iter()
                .find(|c| !taken.iter().any(|t| t.as_str() == **c))
                .copied()
                .unwrap_or("#C12E1F");
            let entry = (st.names[2].clone(), st.profiles[2].clone(), colour.to_owned());
            st.extra_slots.push(entry);
        }
        self.slots_changed();
    }

    fn slot_remove(self: &Rc<Self>, slot: usize) {
        {
            let mut st = self.st.borrow_mut();
            if slot == 0 || slot > st.extra_slots.len() {
                return;
            }
            st.extra_slots.remove(slot - 1);
            // Objects on a later slot move down one; on this one, to slot 1.
            for o in &mut st.objects {
                for r in &mut o.filaments {
                    if r.1 == slot {
                        r.1 = 0;
                    } else if r.1 > slot {
                        r.1 -= 1;
                    }
                }
            }
        }
        self.slots_changed();
    }

    fn slot_colour(self: &Rc<Self>, slot: usize, palette: usize) {
        let Some(c) = PALETTE.get(palette) else { return };
        {
            let mut st = self.st.borrow_mut();
            if slot == 0 {
                st.slot1_colour = (*c).to_owned();
            } else if let Some(s) = st.extra_slots.get_mut(slot - 1) {
                s.2 = (*c).to_owned();
            }
        }
        self.slots_changed();
    }

    fn slot_profile(self: &Rc<Self>, slot: usize, index: usize) {
        let Some(name) = self.catalog.borrow().used[2].get(index).cloned() else { return };
        let raw = match self.catalog.borrow().profile(KINDS[2], &name) {
            Ok(r) => r,
            Err(e) => {
                self.notify_lasting(Level::Error, &fill(tr("Could not load the profile {}: {}"), &[&name, &e]));
                return;
            }
        };
        if let Some(s) = self.st.borrow_mut().extra_slots.get_mut(slot.wrapping_sub(1)) {
            s.0 = name;
            s.1 = raw;
        }
        self.slots_changed();
    }

    /// The object's filament goes to the next slot.
    fn object_slot_cycle(self: &Rc<Self>, index: usize) {
        {
            let mut st = self.st.borrow_mut();
            let n = st.extra_slots.len() + 1;
            let Some(o) = st.objects.get_mut(index) else { return };
            let next = (o.slot() + 1) % n;
            o.set_filament(next);
        }
        self.plate_changed();
    }

    /// With several filaments, the active plate's prime tower as a fixed
    /// item for arrange (Bambu keeps objects off it).
    fn tower_item(&self, st: &State) -> Option<nudl_model::ArrangeItem> {
        self.tower_item_on(st, st.plates.active)
    }

    /// Plate `p`'s prime tower, with several filaments: at `wipe_tower_x/y`
    /// on the plate, its width at most `prime_tower_width` plus its brim.
    fn tower_item_on(&self, st: &State, p: usize) -> Option<nudl_model::ArrangeItem> {
        if st.extra_slots.is_empty() {
            return None;
        }
        let raw = self.effective();
        if !raw.bool_or("enable_prime_tower", true) {
            return None;
        }
        let o = st.layout().offset(p);
        let (x, y) = (raw.f64_or("wipe_tower_x", 15.0) + o[0], raw.f64_or("wipe_tower_y", 220.0) + o[1]);
        let w = raw.f64_or("prime_tower_width", 35.0) + 2.0 * raw.f64_or("prime_tower_brim_width", 3.0);
        Some(nudl_model::ArrangeItem {
            footprint: vec![[x, y], [x + w, y], [x + w, y + w], [x, y + w]],
            fixed: true,
        })
    }

    /// The saved slots, back from last session.
    fn restore_slots(&self) {
        let (saved, c1) = {
            let st = self.st.borrow();
            (st.saved.slots.clone(), st.saved.slot1_colour.clone())
        };
        let mut extra = Vec::new();
        for (name, colour) in saved.into_iter().take(nudl_profile::MAX_SLOTS - 1) {
            if let Ok(raw) = self.catalog.borrow().profile(KINDS[2], &name) {
                extra.push((name, raw, colour));
            }
        }
        let mut st = self.st.borrow_mut();
        st.extra_slots = extra;
        st.slot1_colour = c1;
        drop(st);
        self.refresh_slots();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A right (or middle) drag pans: every move of a held press drags,
    /// whichever the button, and a press that stays within the slack is a
    /// click (a right click opens the plate's menu).
    #[test]
    fn a_held_press_drags_whatever_the_button_and_a_short_one_clicks() {
        // Moves while held drag, with or without the toolpaths shown.
        assert_eq!(pointer_move_route(2, true, false), MoveRoute::Drag);
        assert_eq!(pointer_move_route(2, true, true), MoveRoute::Drag);
        // Without a press: a hover, but not over the toolpaths.
        assert_eq!(pointer_move_route(2, false, false), MoveRoute::Hover);
        assert_eq!(pointer_move_route(2, false, true), MoveRoute::Nothing);
        // A hover asked by the app never moves a drag on.
        assert_eq!(pointer_move_route(3, true, false), MoveRoute::Nothing);
        assert_eq!(pointer_move_route(3, false, true), MoveRoute::Hover);
        // Click or drag: the travel from the press, not the last step.
        assert!(!view_drag_started((100.0, 100.0), (101.0, 102.0)));
        assert!(!view_drag_started((100.0, 100.0), (104.0, 100.0)));
        assert!(view_drag_started((100.0, 100.0), (103.0, 102.0)));
        // Slow steps of 1 px add up to a drag.
        let mut moved = false;
        let from = (50.0, 50.0);
        for k in 1..=10 {
            moved = moved || view_drag_started(from, (50.0 + k as f32, 50.0));
        }
        assert!(moved);
    }

    /// Bambu's spacing for supports: the gap and the bed's margin.
    #[test]
    fn supports_take_bambus_room_between_objects_and_at_the_edge() {
        let mut raw = RawConfig::default();
        assert_eq!(arrange_spacing(&raw), (2.0, 0.0));
        raw.set_text("enable_support", "1");
        raw.set_text("support_type", "normal(auto)");
        assert_eq!(arrange_spacing(&raw), (12.0, 3.0));
        raw.set_text("support_type", "tree(auto)");
        assert_eq!(arrange_spacing(&raw), (24.0, 12.0));
        // A fill bed keeps the gap, not the margin.
        assert_eq!(fill_spacing(&raw), (24.0, 0.0));
    }

    /// A load overtaking a manual arrange or orient says so; one of new
    /// objects goes on with the load's. A failed orient says what failed.
    #[test]
    fn what_a_load_overtakes_is_told() {
        assert!(overtaken_text(Some(ArrangeScope::Plate)).is_some());
        assert!(overtaken_text(Some(ArrangeScope::Selected)).is_some());
        assert!(overtaken_text(Some(ArrangeScope::Orient)).is_some_and(|t| t.starts_with("Orienting")));
        assert_eq!(overtaken_text(Some(ArrangeScope::New)), None);
        assert_eq!(overtaken_text(None), None);
        assert!(failed_text(Some(ArrangeScope::Orient)).starts_with("Orienting"));
        assert!(failed_text(Some(ArrangeScope::Plate)).starts_with("Arranging"));
    }

    /// Files added during a pack join it; a project opened in its place is
    /// arranged, not packed (the pack was the old project's).
    #[test]
    fn a_new_project_during_a_pack_is_not_packed() {
        assert_eq!(load_during_pack(false, true), LoadAction::Arrange);
        assert_eq!(load_during_pack(false, false), LoadAction::Arrange);
        assert_eq!(load_during_pack(true, false), LoadAction::Repack);
        assert_eq!(load_during_pack(true, true), LoadAction::StopAndArrange);
    }
}
