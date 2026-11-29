//! The window's state and every UI callback.

mod box_select;
mod gizmo_input;
mod history;
mod paint_mode;
mod phone_edit;
mod selection;
mod transform;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use glam::Vec3;
use nudl_model::{ArrangeItem, ArrangeParams, Object, Placed, WorldMesh};
use nudl_profile::{BedType, ProfileSet, RawConfig};
use slint::{ComponentHandle as _, Model as _, ModelRc, SharedString, VecModel};

use crate::camera::OrbitCamera;
use crate::catalog::{Catalog, KINDS};
use crate::geometry::{FLAG_OUTSIDE, FLAG_SELECTED};
use crate::i18n::{fill, tr};
use crate::paint::{Brush, Geometry, History};
use crate::printer::{self, SavedPrinter};
use crate::render::{Renderer, View};
use crate::settings::{self, Overrides};
use crate::slicer::{self, Job, Outcome};
use crate::state::Saved;
use crate::{MainWindow, ObjectRow, OptionRow, PrinterRow, SlotRow};

const DEBOUNCE: Duration = Duration::from_millis(150);
/// Bambu's brim types, in the order of the Lite combo (`Strings.brims`).
const BRIMS: [&str; 5] = ["auto_brim", "no_brim", "outer_only", "inner_only", "outer_and_inner"];
/// Gap arrange keeps between objects, mm (Bambu's automatic spacing on a
/// plate without sequential printing).
const ARRANGE_GAP: f64 = 6.0;

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

/// Runs `f` with the app, on the UI thread.
fn with_app(f: impl FnOnce(&Rc<App>)) {
    APP.with(|a| {
        if let Some(app) = a.borrow().as_ref() {
            f(app);
        }
    });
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
    /// Turning (left) or panning (middle, right) the view; `moved` once the
    /// pointer went somewhere. `tap`: on the phone, what a tap that never
    /// moved selects (the object under it, or nothing).
    View { button: i32, x: f32, y: f32, moved: bool, tap: Option<Option<usize>> },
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
    lay_mode: bool,
    names: [String; 3],
    profiles: [RawConfig; 3],
    overrides: Overrides,
    saved: Saved,
    bed: BedType,
    /// The plates the machine takes (`BedType::supported_by`), as the plate
    /// picker lists them.
    plates: Vec<BedType>,
    search: String,
    browse_kind: usize,
    /// The printer picker's place: the vendor, then the model (empty: the
    /// vendors).
    browse_path: Vec<String>,
    /// The printer picker's rows as listed (what a picked label does).
    browse_rows: Vec<(String, BrowseRow)>,
    drag: Option<Drag>,
    package: Option<(u64, Arc<Vec<u8>>)>,
    layer_z: Vec<f64>,
    note: String,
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
    /// The opened project's filament changes by height, `(z, 1-based
    /// filament)` (Bambu's `ToolChange`, one filament per object).
    height_changes: Vec<(f64, usize)>,
    /// The prime tower of the last slice, as a box on the plate.
    tower: Option<sc_mesh_core::IndexedMesh>,
    /// Support painting, while on (`app/paint_mode.rs`).
    paint: Option<paint_mode::PaintMode>,
    brush: Brush,
    /// Undo and redo of the painting.
    paint_history: History,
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
    /// `package` is that file, the plate is empty and nothing slices.
    sliced: Option<String>,
    /// The printer model that file was sliced for, when it says.
    sliced_model: Option<String>,
}

/// Screenshots taken in turn for `--screenshot <dir>`.
struct Shots {
    dir: PathBuf,
    step: u32,
    /// The last layer the toolpath shot shows (`--layer`).
    layer: Option<i32>,
    /// `--only paint`: the paint shots only.
    only_paint: bool,
    /// The next step waits for the slice in flight to be exported.
    wait_slice: bool,
    /// A part of the step (a step that renders between its shots).
    sub: u32,
}

/// The first step of the paint shots.
const PAINT_SHOTS: u32 = 9;

pub(crate) struct App {
    ui: MainWindow,
    renderer: RefCell<Renderer>,
    camera: RefCell<OrbitCamera>,
    st: RefCell<State>,
    catalog: RefCell<Catalog>,
    jobs: Sender<Job>,
    latest: Arc<AtomicU64>,
    debounce: slint::Timer,
    shot_timer: slint::Timer,
    status_timer: slint::Timer,
    /// Clears a short hint ("Undone").
    hint_timer: slint::Timer,
    /// Drives `Anim`.
    anim_timer: slint::Timer,
    render_pending: Cell<bool>,
    started: Instant,
    shots: RefCell<Option<Shots>>,
    /// `--export <file>`: where the first package goes before quitting.
    export_to: RefCell<Option<PathBuf>>,
}

impl App {
    pub(crate) fn install(
        ui: MainWindow,
        renderer: Renderer,
        catalog: Catalog,
        started: Instant,
        screenshot: Option<(PathBuf, Option<i32>, bool)>,
        export: Option<PathBuf>,
        sets: &[(String, String)],
    ) -> Rc<Self> {
        let screenshot_dir = screenshot.as_ref().map(|(d, _, _)| d.clone());
        let fresh = screenshot_dir.is_some() || export.is_some();
        let latest = Arc::new(AtomicU64::new(0));
        let jobs = slicer::spawn(latest.clone(), |outcome| {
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
                lay_mode: false,
                names,
                profiles,
                overrides,
                bed: BedType::ALL[saved.plate.min(3)],
                plates: BedType::ALL.to_vec(),
                saved,
                search,
                browse_kind: 0,
                browse_path: Vec::new(),
                browse_rows: Vec::new(),
                drag: None,
                package: None,
                layer_z: Vec::new(),
                note: String::new(),
                printer: (!printers.is_empty()).then_some(0),
                printers,
                found: Vec::new(),
                opened_at: None,
                extra_slots: Vec::new(),
                slot1_colour: String::new(),
                by_filament: false,
                height_changes: Vec::new(),
                tower: None,
                paint: None,
                brush: Brush::default(),
                paint_history: History::default(),
                geometry_cache: Vec::new(),
                paint_changed_at: None,
                twist: None,
                plate_gen: 0,
                filling: false,
                sliced: None,
                sliced_model: None,
            }),
            catalog: RefCell::new(catalog),
            jobs,
            latest,
            debounce: slint::Timer::default(),
            shot_timer: slint::Timer::default(),
            status_timer: slint::Timer::default(),
            hint_timer: slint::Timer::default(),
            anim_timer: slint::Timer::default(),
            render_pending: Cell::new(false),
            started,
            shots: RefCell::new(screenshot.map(|(dir, layer, only_paint)| Shots {
                dir,
                step: 0,
                layer,
                only_paint,
                wait_slice: false,
                sub: 0,
            })),
            export_to: RefCell::new(export),
        });
        APP.with(|a| *a.borrow_mut() = Some(app.clone()));
        {
            let st = app.st.borrow();
            app.ui.set_advanced(st.saved.advanced);
        }
        app.ui.set_send_available(printer::AVAILABLE);
        app.ui.set_has_sample(crate::platform::sample_model().is_some());
        app.wire();
        app.restore_slots();
        app.refresh_profiles();
        app.refresh_settings();
        app.refresh_printers();
        app.refresh_bed();
        app.refresh_scene();
        app.start_status_polling();
        // A new language: redo the texts Rust put in the window (a note
        // already shown stays as it was).
        crate::i18n::on_change(|| {
            with_app(|app| {
                app.refresh_profiles();
                app.refresh_settings();
                app.refresh_printers();
                app.refresh_scene();
                app.update_layer_label();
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
                let i = usize::try_from(index).unwrap_or(0).min(st.plates.len().saturating_sub(1));
                if let Some(&bed) = st.plates.get(i) {
                    st.bed = bed;
                    st.saved.plate = BedType::ALL.iter().position(|b| *b == bed).unwrap_or(0);
                }
            }
            app.persist();
            app.schedule_slice();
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
            app.update_layer_label();
            app.request_render();
        });
        cb!(on_layers_changed, |app| {
            app.update_layer_label();
            app.request_render();
        });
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
        cb!(on_paint_clear, |app| app.paint_clear());
        cb!(on_undo, |app| app.undo_redo(false));
        cb!(on_redo, |app| app.undo_redo(true));
        cb!(on_paint_undo, |app| app.paint_undo(false));
        cb!(on_paint_redo, |app| app.paint_undo(true));
        cb!(on_save_project, |app| app.save_project());
        cb!(on_dismiss_note, |app| {
            app.st.borrow_mut().note.clear();
            app.ui.set_note(SharedString::new());
        });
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
            let by = app.ui.get_colour_by_filament();
            app.st.borrow_mut().by_filament = by;
            app.schedule_slice();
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
        // there.
        {
            let weak = Rc::downgrade(self);
            crate::platform::on_dropped_files(ui.window(), move |path| {
                if let Some(app) = weak.upgrade() {
                    app.open(path.to_path_buf(), false);
                }
            });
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

    fn pick_model(self: &Rc<Self>, replace: bool) {
        for (i, path) in crate::platform::pick_models().into_iter().enumerate() {
            self.open(path, replace && i == 0);
        }
    }

    /// Loads a model in the background and puts it on the plate when ready:
    /// `replace` clears the plate first, otherwise it is added where there
    /// is room.
    pub(crate) fn open(self: &Rc<Self>, path: PathBuf, replace: bool) {
        // Presets, from the picker, a drop, "Abrir con" or "Compartir".
        if crate::platform::is_profile_file(&path) {
            self.import_profiles(&path);
            return;
        }
        let center = self.bed_center();
        let t = Instant::now();
        self.st.borrow_mut().opened_at.get_or_insert(t);
        std::thread::spawn(move || {
            let loaded = open_file(&path, center);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| match loaded {
                    Ok(Opened::Model(objects, notes)) => app.objects_loaded(&path, objects, &notes, replace, ms),
                    Ok(Opened::Sliced(file)) => app.sliced_loaded(&path, *file, ms),
                    Err(e) => {
                        app.st.borrow_mut().opened_at = None;
                        app.set_note(fill(tr("Could not open it: {}"), &[&e]));
                    }
                });
            });
        });
    }

    /// A `.gcode.3mf` opened as it is: the plate empties, its paths show
    /// and it is what export and send take, until a model is opened.
    fn sliced_loaded(self: &Rc<Self>, path: &Path, file: crate::sliced::SlicedFile, load_ms: f64) {
        eprintln!(
            "[nudl-gui] opened sliced {} ({} layers, {} paths) in {load_ms:.0} ms",
            path.display(),
            file.print.layers.len(),
            file.print.layers.iter().map(|l| l.paths.len()).sum::<usize>()
        );
        self.paint_leave();
        self.paint_forget_history();
        self.forget_scene_history();
        self.debounce.stop();
        // Whatever slice is in flight no longer applies.
        let generation = self.latest.fetch_add(1, Ordering::AcqRel) + 1;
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
            st.height_changes.clear();
            st.opened_at = None;
            st.plate_gen += 1;
            st.sliced = Some(stem);
            st.sliced_model.clone_from(&file.printer_model);
            st.package = Some((generation, file.package.clone()));
            st.layer_z = file.print.layers.iter().map(|l| l.print_z).collect();
        }
        self.ui.set_lay_mode(false);
        self.ui.set_sliced_file(true);
        self.refresh_scene();
        self.upload_model();
        let (vertices, indices, starts) = crate::geometry::toolpath_mesh(&file.print, None, None);
        let count = i32::try_from(starts.len().saturating_sub(1)).unwrap_or(0);
        self.renderer.borrow_mut().set_paths(&vertices, &indices, starts);
        self.ui.set_layer_count(count);
        self.ui.set_layer_lo(0);
        self.ui.set_layer_hi((count - 1).max(0));
        self.ui.set_show_paths(true);
        self.ui.set_busy(false);
        self.ui.set_time_text(hms(file.time_s).into());
        self.ui.set_weight_text(format!("{:.1} g", file.grams).into());
        self.ui.set_layers_text(file.layers.to_string().into());
        self.ui.set_changes_text(SharedString::new());
        self.ui.set_has_verdict(true);
        self.ui.set_verdict_ok(file.ok);
        self.ui.set_verdict_detail(file.finding.into());
        self.ui.set_can_export(true);
        let ((x0, y0, z0), (x1, y1, z1)) = file.print.bounds;
        if x1 > x0 {
            *self.camera.borrow_mut() =
                OrbitCamera::framing(Vec3::new(x0 as f32, y0 as f32, z0 as f32), Vec3::new(x1 as f32, y1 as f32, z1 as f32));
        }
        self.set_note(self.ui.global::<crate::Strings>().get_sliced_note().to_string());
        self.update_layer_label();
        self.request_render();
        self.maybe_start_screenshots();
        self.shot_slice_done();
        self.maybe_export();
    }

    /// Leaves the sliced-file mode (a model opened, the plate cleared).
    fn leave_sliced(&self) {
        let was = self.st.borrow_mut().sliced.take().is_some();
        if !was {
            return;
        }
        self.st.borrow_mut().package = None;
        self.ui.set_sliced_file(false);
        self.renderer.borrow_mut().clear_paths();
        self.ui.set_layer_count(0);
        self.ui.set_show_paths(false);
        self.ui.set_has_verdict(false);
        self.ui.set_can_export(false);
        self.ui.set_time_text(SharedString::new());
        self.ui.set_weight_text(SharedString::new());
        self.ui.set_layers_text(SharedString::new());
        let sliced_note = self.ui.global::<crate::Strings>().get_sliced_note().to_string();
        if self.st.borrow().note == sliced_note {
            self.set_note(String::new());
        }
    }

    fn objects_loaded(self: &Rc<Self>, path: &Path, objects: Vec<Object>, notes: &[String], replace: bool, load_ms: f64) {
        eprintln!(
            "[nudl-gui] loaded {} ({} object(s)) in {load_ms:.0} ms",
            path.display(),
            objects.len()
        );
        self.paint_leave();
        self.paint_forget_history();
        // A model ends the sliced file: it starts a fresh plate.
        let replace = replace || self.st.borrow().sliced.is_some();
        if replace {
            self.forget_scene_history();
        } else {
            self.checkpoint();
        }
        self.leave_sliced();
        let first_new;
        {
            let mut st = self.st.borrow_mut();
            if replace {
                st.objects.clear();
                st.world.clear();
            }
            first_new = st.objects.len();
            for o in objects {
                st.world.push(Arc::new(o.world_mesh()));
                st.objects.push(o);
            }
            st.selection.clear();
            st.multi = false;
        }
        // New objects go where there is room; a fresh plate keeps the
        // file's own layout when it fits.
        let fits = self.all_on_bed(first_new);
        if first_new > 0 || !fits {
            self.arrange(first_new);
        }
        if replace {
            self.frame_plate();
        }
        if nudl_model::is_project_file(path) {
            let colours = nudl_model::filaments::read_3mf_colours(path);
            let mut note = String::from(tr("Only the 3MF's geometry was opened: your printer, filament and process did not change."));
            if colours.painted {
                note.push_str(tr(" It has painted colors: nudl does not print color painting yet; each object prints with its filament."));
            }
            if self.st.borrow().objects[first_new..].iter().any(Object::has_support_paint) {
                note.push(' ');
                note.push_str(&self.ui.global::<crate::Strings>().get_paint_supports_loaded());
            }
            if self.st.borrow().objects[first_new..].iter().any(Object::has_volumes) {
                note.push(' ');
                note.push_str(&self.ui.global::<crate::Strings>().get_volumes_loaded());
            }
            let object_only = {
                let st = self.st.borrow();
                nudl_model::volumes::object_only_settings(
                    st.objects[first_new..].iter().map(|o| (o.name.as_str(), o.settings.as_slice(), o.layer_ranges.as_slice())),
                )
            };
            for (name, keys) in &object_only {
                note.push_str(&fill(
                    tr(" {}: its own settings ({}) do not apply (nudl slices the plate with one set; region settings do)."),
                    &[name, &keys.join(", ")],
                ));
            }
            if !colours.tool_changes.is_empty() {
                if colours.multi_as_single {
                    note.push_str(&fill(
                        tr(" It changes filament at {} heights: your filaments 1 to {} of FILAMENTS are used (with one, it prints in one color)."),
                        &[&colours.tool_changes.len(), &colours.tool_changes.iter().map(|c| c.1).max().unwrap_or(1)],
                    ));
                } else {
                    note.push_str(tr(" Its filament changes by height do not apply with several filaments per object."));
                }
            }
            if colours.other > 0 {
                note.push_str(&fill(tr(" {} color changes, pauses or G-code by height are not printed."), &[&colours.other]));
            }
            if replace {
                self.st.borrow_mut().height_changes =
                    if colours.multi_as_single { colours.tool_changes } else { Vec::new() };
            }
            self.set_note(note);
        } else if replace {
            self.st.borrow_mut().height_changes.clear();
        }
        // What the loader left out (a .bread file's resin supports, for one).
        if !notes.is_empty() {
            let mut note = notes.join(" ");
            if self.st.borrow().objects[first_new..].iter().any(Object::has_support_paint) {
                note.push(' ');
                note.push_str(&self.ui.global::<crate::Strings>().get_paint_supports_loaded());
            }
            self.set_note(note);
        }
        // Meshes with errors were repaired as they loaded, as Bambu does.
        let repaired: Vec<String> = self.st.borrow().objects[first_new..]
            .iter()
            .filter_map(|o| o.repaired.as_ref().map(|r| repair_text(&o.name, r)))
            .collect();
        if !repaired.is_empty() {
            let mut note = if nudl_model::is_project_file(path) || !notes.is_empty() { self.st.borrow().note.clone() } else { String::new() };
            for r in repaired {
                if !note.is_empty() {
                    note.push(' ');
                }
                note.push_str(&r);
            }
            self.set_note(note);
        }
        self.ui.set_show_paths(false);
        self.plate_changed();
    }

    fn set_note(&self, note: String) {
        self.ui.set_note(note.clone().into());
        self.st.borrow_mut().note = note;
    }

    /// The printable area's bounding rectangle: `(min, max)`.
    fn bed_rect(&self) -> ([f64; 2], [f64; 2]) {
        let pts = self.st.borrow().profiles[0].points("printable_area");
        if pts.len() < 3 {
            return ([0.0, 0.0], [256.0, 256.0]);
        }
        let mut lo = [f64::MAX; 2];
        let mut hi = [f64::MIN; 2];
        for (x, y) in pts {
            lo = [lo[0].min(x), lo[1].min(y)];
            hi = [hi[0].max(x), hi[1].max(y)];
        }
        (lo, hi)
    }

    fn bed_center(&self) -> [f64; 2] {
        let (lo, hi) = self.bed_rect();
        [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]
    }

    fn max_height(&self) -> f64 {
        self.st.borrow().profiles[0].f64_or("printable_height", 250.0)
    }

    /// Whether every object from `from` on is on the printable area.
    fn all_on_bed(&self, from: usize) -> bool {
        let st = self.st.borrow();
        let (lo, hi) = self.bed_rect();
        let top = self.max_height();
        st.world[from..].iter().all(|w| !outside(w, lo, hi, top))
    }

    /// Arranges the objects from `from` on, the others fixed (all of them
    /// when `from` is 0). Returns how many found no room.
    fn arrange(&self, from: usize) -> usize {
        let placed = self.arrange_where(|i| i < from, true);
        let no_room = placed.iter().filter(|p| **p == Placed::NoRoom).count();
        if no_room > 0 {
            self.set_note(fill(tr("{} object(s) do not fit on the bed: they stayed where they were (in yellow)."), &[&no_room]));
        }
        no_room
    }

    /// Arranges the objects that are not `fixed` around those that are,
    /// with or without the final centring (Bambu's `do_final_align`), and
    /// moves them; returns where each object went.
    fn arrange_where(&self, fixed: impl Fn(usize) -> bool, final_align: bool) -> Vec<Placed> {
        let (lo, hi) = self.bed_rect();
        // Bambu's align_to_y_axis on a bed slinger (the A1 is "i3").
        if self.st.borrow().profiles[0].str("printer_structure") == Some("i3") {
            let mut st = self.st.borrow_mut();
            for i in 0..st.objects.len() {
                if !fixed(i) && st.objects[i].align_to_y_axis() {
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                }
            }
        }
        let items: Vec<ArrangeItem> = {
            let st = self.st.borrow();
            st.objects
                .iter()
                .enumerate()
                .map(|(i, o)| ArrangeItem {
                    footprint: o.footprint(),
                    fixed: fixed(i),
                })
                .chain(self.tower_item(&st))
                .collect()
        };
        let t = Instant::now();
        let mut placed = nudl_model::arrange_with(&items, &arrange_params(lo, hi), final_align);
        {
            let mut st = self.st.borrow_mut();
            placed.truncate(st.objects.len());
            for (i, p) in placed.iter().enumerate() {
                if let Placed::Moved(d) = p {
                    st.objects[i].placement.position[0] += d[0];
                    st.objects[i].placement.position[1] += d[1];
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                }
            }
        }
        eprintln!(
            "[nudl-gui] arrange {} object(s) in {:.0} ms",
            items.len(),
            t.elapsed().as_secs_f64() * 1000.0
        );
        placed
    }

    /// "Acomodar": arranges the selected objects around the others, which
    /// stay where they are, or every object when none is selected. The NFP
    /// arrange takes seconds on a phone with many objects (Android kills an
    /// app blocked ~5 s), so it runs on a thread and applies only to the
    /// plate it started from; the objects slide to their places, one undo
    /// step.
    fn arrange_all(self: &Rc<Self>) {
        {
            let st = self.st.borrow();
            if st.objects.is_empty() || st.arranging || st.filling {
                return;
            }
        }
        let (lo, hi) = self.bed_rect();
        let before = self.snapshot();
        let chosen: Vec<usize> = {
            let st = self.st.borrow();
            if st.selection.is_empty() { (0..st.objects.len()).collect() } else { st.selection.clone() }
        };
        let fixed = |i: usize| !chosen.contains(&i);
        let starts: Vec<[f64; 2]> = self.st.borrow().objects.iter().map(|o| o.placement.position).collect();
        // Bambu's align_to_y_axis on a bed slinger (the A1 is "i3").
        if self.st.borrow().profiles[0].str("printer_structure") == Some("i3") {
            let mut st = self.st.borrow_mut();
            for i in 0..st.objects.len() {
                if !fixed(i) && st.objects[i].align_to_y_axis() {
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                }
            }
        }
        let (items, count, generation) = {
            let mut st = self.st.borrow_mut();
            st.arranging = true;
            let items: Vec<ArrangeItem> = st
                .objects
                .iter()
                .enumerate()
                .map(|(i, o)| ArrangeItem {
                    footprint: o.footprint(),
                    fixed: fixed(i),
                })
                .chain(self.tower_item(&st))
                .collect();
            (items, st.objects.len(), st.plate_gen)
        };
        let some = chosen.len() < count;
        self.st.borrow_mut().pending = Some(before);
        self.ui.set_busy(true);
        let params = arrange_params(lo, hi);
        let t = Instant::now();
        std::thread::spawn(move || {
            let placed = nudl_model::arrange_with(&items, &params, true);
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| app.arrange_all_done(generation, count, &placed, &starts, some, t));
            });
        });
    }

    /// "Acomodar" is back: the objects move (sliding from where they were,
    /// `starts`), unless the plate changed. `some`: only the selected ones
    /// were arranged.
    fn arrange_all_done(
        self: &Rc<Self>,
        generation: u64,
        count: usize,
        placed: &[Placed],
        starts: &[[f64; 2]],
        some: bool,
        t: Instant,
    ) {
        let before = self.st.borrow_mut().pending.take();
        let no_room = {
            let mut st = self.st.borrow_mut();
            st.arranging = false;
            if st.plate_gen != generation || st.objects.len() != count {
                drop(st);
                self.ui.set_busy(false);
                self.set_note(tr("Not arranged: the plate changed while arranging.").into());
                return;
            }
            let mut no_room = 0;
            for (i, p) in placed.iter().enumerate().take(count) {
                if let Placed::Moved(d) = p {
                    st.objects[i].placement.position[0] += d[0];
                    st.objects[i].placement.position[1] += d[1];
                    st.world[i] = Arc::new(st.objects[i].world_mesh());
                } else if *p == Placed::NoRoom {
                    no_room += 1;
                }
            }
            no_room
        };
        eprintln!(
            "[nudl-gui] arrange {} of {count} object(s) in {:.0} ms (background)",
            if some { "the selected" } else { "all" },
            t.elapsed().as_secs_f64() * 1000.0
        );
        if let Some(before) = before {
            self.record_step(before);
        }
        if no_room > 0 {
            self.set_note(fill(tr("{} object(s) do not fit on the bed: they stayed where they were (in yellow)."), &[&no_room]));
        }
        let moved = self.slide_from(starts, None);
        if moved > 0 {
            let n = self.st.borrow().selection.len();
            self.ui.set_hint(
                if some {
                    fill(tr("Arranged {} selected object(s) around the others"), &[&n])
                } else {
                    fill(tr("Arranged {} object(s)"), &[&count])
                }
                .into(),
            );
            self.clear_hint_later();
        }
        self.plate_changed();
    }

    /// Auto-orients the selected objects, or every object when none is.
    fn orient(self: &Rc<Self>) {
        let angle = self.effective().f64_or("support_threshold_angle", 30.0);
        let t = Instant::now();
        let before = self.snapshot();
        let turned = {
            let mut st = self.st.borrow_mut();
            let which: Vec<usize> = if st.selection.is_empty() {
                (0..st.objects.len()).collect()
            } else {
                st.selection.clone()
            };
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
            self.set_note(tr("It was already in the best orientation.").into());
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
        if self.st.borrow().selection.is_empty() {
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
        self.arrange(first_new);
        self.st.borrow_mut().selection = (first_new..n).collect();
        self.plate_changed();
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
        self.edit_main(|o| {
            let p = &mut o.placement;
            match field {
                "x" => p.position[0] = value,
                "y" => p.position[1] = value,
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

    /// After objects moved, turned, came or went: the list, the 3D view and
    /// a new slice.
    fn plate_changed(self: &Rc<Self>) {
        self.leave_sliced();
        self.st.borrow_mut().plate_gen += 1;
        self.refresh_scene();
        self.paint_plate_changed();
        self.upload_model();
        {
            let mut st = self.st.borrow_mut();
            st.package = None;
            st.layer_z.clear();
        }
        self.renderer.borrow_mut().clear_paths();
        self.ui.set_layer_count(0);
        if self.st.borrow().objects.is_empty() {
            self.ui.set_show_paths(false);
            self.ui.set_has_verdict(false);
            self.ui.set_can_export(false);
            self.ui.set_busy(false);
            self.ui.set_time_text(SharedString::new());
            self.ui.set_weight_text(SharedString::new());
            self.ui.set_layers_text(SharedString::new());
            self.latest.fetch_add(1, Ordering::AcqRel);
        } else {
            self.schedule_slice();
        }
        self.request_render();
    }

    /// The object list, the transform fields and the plate's name.
    fn refresh_scene(&self) {
        let (lo, hi) = self.bed_rect();
        let top = self.max_height();
        let st = self.st.borrow();
        let mut outside_count = 0;
        let rows: Vec<ObjectRow> = st
            .objects
            .iter()
            .zip(&st.world)
            .enumerate()
            .map(|(i, (o, w))| {
                let out = outside(w, lo, hi, top);
                outside_count += i32::from(out);
                ObjectRow {
                    name: o.name.clone().into(),
                    selected: st.selection.contains(&i),
                    outside: out,
                    slot: i32::try_from(o.slot()).unwrap_or(0) + 1,
                    colour: slint_colour(&slot_colour(&st, o.slot())),
                    multi_part: o.slots().len() > 1,
                }
            })
            .collect();
        self.ui.set_objects(ModelRc::new(VecModel::from(rows)));
        self.ui.set_outside_count(outside_count);
        self.ui.set_has_model(!st.objects.is_empty() || st.sliced.is_some());
        self.ui.set_model_name(match &st.sliced {
            Some(stem) => format!("{stem}.gcode.3mf").into(),
            None => plate_name(&st.objects).into(),
        });
        self.ui
            .set_selected_index(st.selected().and_then(|i| i32::try_from(i).ok()).unwrap_or(-1));
        self.ui.set_selected_count(i32::try_from(st.selection.len()).unwrap_or(0));
        self.ui.set_multi_mode(st.multi);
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
            self.ui.set_pos_x(o.placement.position[0] as f32);
            self.ui.set_pos_y(o.placement.position[1] as f32);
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

    /// Uploads the plate's objects to the 3D view, with their flags.
    fn upload_model(&self) {
        let (lo, hi) = self.bed_rect();
        let top = self.max_height();
        let st = self.st.borrow();
        if st.world.is_empty() {
            self.renderer.borrow_mut().clear_model();
            return;
        }
        // Painting shows the paint, not the selection's wash.
        let painting = st.paint.is_some();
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
        let parts: Vec<(&sc_mesh_core::IndexedMesh, u8, [f32; 3])> = st
            .world
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let mut flags = 0;
                if !painting && st.selection.contains(&i) {
                    flags |= FLAG_SELECTED;
                }
                if outside(w, lo, hi, top) {
                    flags |= FLAG_OUTSIDE;
                }
                (&w.mesh, flags, offset(i))
            })
            .chain(st.tower.iter().map(|t| (t, 0, [0.0; 3])))
            .collect();
        let (vertices, indices) = crate::geometry::plate_mesh(&parts);
        self.renderer.borrow_mut().set_model(&vertices, &indices);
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
    }

    fn frame_plate(&self) {
        let st = self.st.borrow();
        if st.world.is_empty() {
            return;
        }
        let mut lo = [f64::MAX; 3];
        let mut hi = [f64::MIN; 3];
        for w in &st.world {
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
        self.refresh_plates();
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
    fn refresh_plates(&self) {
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
            st.plates = plates;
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
        let note = match result {
            Ok(report) => self.import_note(&report),
            Err(e) => fill(tr("Could not import {}: {}"), &[&path.display(), &e]),
        };
        eprintln!("[nudl-gui] import {}: {note}", path.display());
        self.refresh_profiles();
        self.set_note(note);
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
            self.set_note(fill(tr("Could not delete {}: {}"), &[&name, &e]));
            return;
        }
        if self.st.borrow().names[k] == name {
            let next = self.catalog.borrow().used[k].first().cloned();
            if let Some(next) = next {
                self.choose_profile(Some(k), &next);
            }
        }
        self.set_note(self.ui.global::<crate::Strings>().get_import_deleted().to_string().replace("{}", name));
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
        let old_center = self.bed_center();
        if let Err(e) = self.load_profile(k, name) {
            self.set_note(fill(tr("Could not load the profile {}: {}"), &[&name, &e]));
            self.refresh_profiles();
            return;
        }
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
                self.set_note(fill(tr("For {}: {}."), &[&name, &switched.join(tr(" and "))]));
            }
            // A bed of another size (A1 <-> A1 mini): the objects keep their
            // place from the bed's centre.
            let center = self.bed_center();
            if center != old_center {
                let mut guard = self.st.borrow_mut();
                let st = &mut *guard;
                for (o, w) in st.objects.iter_mut().zip(st.world.iter_mut()) {
                    o.placement.position[0] += center[0] - old_center[0];
                    o.placement.position[1] += center[1] - old_center[1];
                    *w = Arc::new(o.world_mesh());
                }
            }
            self.refresh_bed();
            self.refresh_scene();
            self.upload_model();
        }
        self.refresh_profiles();
        self.refresh_settings();
        self.schedule_slice();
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
        self.persist();
        self.refresh_settings();
        self.schedule_slice();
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

    fn schedule_slice(self: &Rc<Self>) {
        if self.st.borrow().objects.is_empty() {
            return;
        }
        let generation = self.latest.fetch_add(1, Ordering::AcqRel) + 1;
        let changed_at = Instant::now();
        // A slice for a paint change (for the log); any other change takes
        // it over.
        let from_paint = self.st.borrow_mut().paint_changed_at.take().is_some();
        self.ui.set_busy(true);
        self.ui.set_can_export(false);
        let weak = Rc::downgrade(self);
        self.debounce.start(slint::TimerMode::SingleShot, DEBOUNCE, move || {
            let Some(app) = weak.upgrade() else { return };
            let job = {
                let st = app.st.borrow();
                if st.world.is_empty() {
                    return;
                }
                Job {
                    generation,
                    multi: app.multi_job(&st),
                    meshes: st.world.clone(),
                    support_paint: st.objects.iter().map(|o| o.support_paint.clone()).collect(),
                    objects: st.objects.clone(),
                    raw: app.effective(),
                    bed: st.bed,
                    name: plate_name(&st.objects),
                    changed_at,
                    from_paint,
                }
            };
            let _ = app.jobs.send(job);
        });
    }

    fn on_outcome(self: &Rc<Self>, outcome: Outcome) {
        let latest = self.latest.load(Ordering::Acquire);
        match outcome {
            Outcome::Preview(p) if p.generation == latest => {
                let t = Instant::now();
                let tower = p.tower.map(|((x0, y0), (x1, y1), h)| crate::geometry::cuboid([x0, y0, 0.0], [x1, y1, h]));
                let tower_changed = tower.is_some() != self.st.borrow().tower.is_some() || tower.is_some();
                self.st.borrow_mut().tower = tower;
                if tower_changed {
                    self.upload_model();
                }
                let n = p.layer_starts.len().saturating_sub(1);
                self.renderer
                    .borrow_mut()
                    .set_paths(&p.vertices, &p.indices, p.layer_starts.clone());
                let old = usize::try_from(self.ui.get_layer_count()).unwrap_or(0);
                let count = i32::try_from(n).unwrap_or(0);
                if old != n {
                    self.ui.set_layer_lo(0);
                    self.ui.set_layer_hi((count - 1).max(0));
                }
                self.ui.set_layer_count(count);
                let mut notes = p.notes.clone();
                if p.paint_supports_off {
                    notes.push(self.ui.global::<crate::Strings>().get_paint_supports_off().to_string());
                }
                if p.volume_supports_off {
                    notes.push(self.ui.global::<crate::Strings>().get_volume_supports_off().to_string());
                }
                let manual = self.ui.global::<crate::Strings>().get_manual_unpainted().to_string();
                if p.manual_unpainted {
                    notes.push(manual);
                } else if self.st.borrow().note == manual {
                    // Painted since: the note no longer holds.
                    self.st.borrow_mut().note.clear();
                    self.ui.set_note(SharedString::new());
                }
                if p.from_paint {
                    eprintln!(
                        "[nudl-gui] paint stroke → preview {:.0} ms (debounce {} ms, slice {:.0} ms)",
                        p.changed_at.elapsed().as_secs_f64() * 1000.0,
                        DEBOUNCE.as_millis(),
                        p.slice_ms
                    );
                }
                if !notes.is_empty() {
                    self.set_note(notes.join(" "));
                }
                self.st.borrow_mut().layer_z = p.layer_z;
                self.update_layer_label();
                self.request_render();
                eprintln!(
                    "[nudl-gui] change → preview {:.0} ms (debounce {} ms, merge {:.0} ms, slice {:.0} ms, preview mesh {:.0} ms, upload {:.0} ms; {} segments)",
                    p.changed_at.elapsed().as_secs_f64() * 1000.0,
                    DEBOUNCE.as_millis(),
                    p.merge_ms,
                    p.slice_ms,
                    p.build_ms,
                    t.elapsed().as_secs_f64() * 1000.0,
                    p.indices.len() / 18,
                );
                if let Some(t0) = self.st.borrow_mut().opened_at.take() {
                    eprintln!(
                        "[nudl-gui] open → first preview {:.0} ms",
                        t0.elapsed().as_secs_f64() * 1000.0
                    );
                }
            }
            Outcome::Exported(e) if e.generation == latest => {
                self.ui.set_busy(false);
                self.ui.set_time_text(hms(e.time_s).into());
                self.ui.set_weight_text(format!("{:.1} g", e.grams).into());
                self.ui.set_changes_text(if e.changes > 0 {
                    let per: Vec<String> = e.slot_grams.iter().map(|(s, g)| format!("{}: {g:.1} g", s + 1)).collect();
                    fill(tr("{} filament changes · {}"), &[&e.changes, &per.join(" · ")]).into()
                } else {
                    SharedString::new()
                });
                self.ui.set_layers_text(e.layers.to_string().into());
                self.ui.set_has_verdict(true);
                self.ui.set_verdict_ok(e.ok);
                self.ui.set_verdict_detail(e.finding.clone().into());
                self.ui.set_can_export(true);
                self.st.borrow_mut().package = Some((e.generation, e.package.clone()));
                eprintln!(
                    "[nudl-gui] export {:.0} ms, check {:.0} ms: {}",
                    e.export_ms,
                    e.check_ms,
                    if e.ok { "OK to print" } else { "DO NOT PRINT" }
                );
                self.maybe_start_screenshots();
                self.shot_slice_done();
                self.maybe_export();
            }
            Outcome::Failed { generation, message } if generation == latest => {
                self.shot_slice_done();
                self.ui.set_busy(false);
                self.ui.set_has_verdict(true);
                self.ui.set_verdict_ok(false);
                self.ui.set_verdict_detail(message.into());
            }
            _ => {}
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

    /// The current package and the name to give it, if it is up to date.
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
            let more = self.st.borrow().note.clone();
            let for_printer = tr("For {}: {}.").split("{}").next().unwrap_or_default();
            self.set_note(if more.starts_with(for_printer) { format!("{note} {more}") } else { note });
        }
    }

    /// The current package for a Bambu printer (a `.gcode.3mf`): what can be
    /// sent. A plain `.gcode` (another vendor's printer) is not.
    fn current_package(&self) -> Option<(Arc<Vec<u8>>, String)> {
        self.current_output().filter(|(b, _)| b.starts_with(b"PK"))
    }

    /// The current output, a `.gcode.3mf` or (another vendor's printer) a
    /// plain `.gcode`, and its stem, if it is up to date.
    fn current_output(&self) -> Option<(Arc<Vec<u8>>, String)> {
        let st = self.st.borrow();
        let (generation, bytes) = st.package.clone()?;
        if generation != self.latest.load(Ordering::Acquire) {
            return None;
        }
        if let Some(stem) = &st.sliced {
            return Some((bytes, stem.clone()));
        }
        let stem = Path::new(&plate_name(&st.objects))
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("model")
            .to_owned();
        Some((bytes, stem))
    }

    fn export(&self) {
        let Some((bytes, stem)) = self.current_output() else { return };
        if let Some(note) = crate::platform::save_package(&bytes, &output_name(&bytes, &stem)) {
            self.set_note(note);
        }
    }

    /// Hands the package to another app (the phone's share sheet).
    fn share(&self) {
        let Some((bytes, stem)) = self.current_output() else { return };
        if let Some(note) = crate::platform::share_package(&bytes, &output_name(&bytes, &stem)) {
            self.set_note(note);
        }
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
                        Err(e) => fill(tr("Could not send: {}"), &[&e]),
                    };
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
        let st = self.st.borrow();
        let n = st.layer_z.len();
        if n == 0 {
            return;
        }
        let lo = usize::try_from(self.ui.get_layer_lo()).unwrap_or(0).min(n - 1);
        let hi = usize::try_from(self.ui.get_layer_hi()).unwrap_or(0).min(n - 1);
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
            2 => self.pointer_move(x, y, keys),
            _ => {
                if self.st.borrow().drag.is_some() {
                    return;
                }
                if self.painting() {
                    self.paint_hover(x, y, keys.shift);
                } else if !self.ui.get_phone() {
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
            let lay = self.st.borrow().lay_mode;
            let hit = self.pick(x, y);
            if lay {
                if let Some((i, h, _)) = hit {
                    {
                        let mut st = self.st.borrow_mut();
                        st.lay_mode = false;
                        st.multi = false;
                        st.selection = vec![i];
                    }
                    self.ui.set_lay_mode(false);
                    let n = h.normal;
                    self.edit_main(|o| o.lay_on_face([f64::from(n.x), f64::from(n.y), f64::from(n.z)]));
                }
                return;
            }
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
                    x,
                    y,
                    moved: false,
                    tap: Some(hit.map(|h| h.0)),
                });
                return;
            }
        }
        self.st.borrow_mut().drag = Some(Drag::View { button, x, y, moved: false, tap: None });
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
            // The phone: a tap selects what is under it, or nothing.
            Some(Drag::View { moved: false, tap: Some(hit), .. }) => self.phone_tap(hit),
            // A click on the empty plate drops the selection.
            Some(Drag::View { button: 0, moved: false, .. })
                if !self.ui.get_show_paths() && !self.painting() && !self.st.borrow().selection.is_empty() =>
            {
                self.select(None);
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
            Drag::View { button, x: lx, y: ly, moved, tap } => {
                let (dx, dy) = (x - lx, y - ly);
                let moved = moved || dx.abs() + dy.abs() > 2.0;
                self.st.borrow_mut().drag = Some(Drag::View { button, x, y, moved, tap });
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
        let view = View {
            show_model: !paths,
            show_paths: paths,
            show_paint: self.painting() && !paths,
            layers: (
                usize::try_from(self.ui.get_layer_lo()).unwrap_or(0),
                usize::try_from(self.ui.get_layer_hi()).unwrap_or(0),
            ),
        };
        let gizmo = self.gizmo_frame();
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
            if let Some(s) = self.shots.borrow_mut().as_mut()
                && s.only_paint
            {
                s.step = PAINT_SHOTS;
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

    fn shot_step(self: &Rc<Self>) {
        let Some((dir, step, sub, shot_layer, only_paint)) =
            self.shots.borrow().as_ref().map(|s| (s.dir.clone(), s.step, s.sub, s.layer, s.only_paint))
        else {
            return;
        };
        let save = |name: &str| match self.ui.window().take_snapshot() {
            Ok(buf) => {
                let img = nudl_gcode::thumbnail::Image {
                    width: buf.width(),
                    height: buf.height(),
                    rgba: buf.as_bytes().to_vec(),
                };
                let _ = std::fs::create_dir_all(&dir);
                let path = dir.join(name);
                match std::fs::write(&path, nudl_gcode::thumbnail::encode_png(&img)) {
                    Ok(()) => eprintln!("[nudl-gui] screenshot {}", path.display()),
                    Err(e) => eprintln!("[nudl-gui] cannot write {}: {e}", path.display()),
                }
            }
            Err(e) => eprintln!("[nudl-gui] snapshot failed: {e}"),
        };
        let mut wait = Duration::from_millis(500);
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
                let _ = slint::quit_event_loop();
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
        if !wait.is_zero() {
            self.next_shot(wait);
        }
    }
}

impl App {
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
                let _ = slint::quit_event_loop();
                return;
            }
            _ => return,
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
            s.wait_slice = wait.is_zero();
        }
        if !wait.is_zero() {
            self.next_shot(wait);
        }
    }
}

/// What a file opened as.
enum Opened {
    /// A model's objects, and what the loader tells about them.
    Model(Vec<Object>, Vec<String>),
    /// A sliced package (`.gcode.3mf`), opened as it is.
    Sliced(Box<crate::sliced::SlicedFile>),
}

/// Opens `path` off the UI thread: a model's objects, or a sliced package
/// (by its name, or a 3MF with no model that holds a plate G-code). Errors
/// are in Spanish, for the note.
fn open_file(path: &Path, center: [f64; 2]) -> Result<Opened, String> {
    // A mesh with errors goes to Caliper first when it is installed (as in
    // Breadslicer; nothing on Android).
    nudl_model::use_caliper(true);
    let sliced = |bytes: Vec<u8>| crate::sliced::read(bytes).map(|f| Opened::Sliced(Box::new(f)));
    if crate::sliced::is_sliced_name(path) {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        return sliced(bytes);
    }
    match nudl_model::load_objects_noted(path, center) {
        Ok((objects, notes)) => Ok(Opened::Model(objects, notes)),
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

/// What the repair on opening changed in an object's mesh, for the note.
fn repair_text(name: &str, r: &nudl_model::Repaired) -> String {
    let mut done = Vec::new();
    if let Some(version) = &r.caliper {
        done.push(fill(tr("with Caliper {}"), &[version]));
    }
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
    fill(tr("{}: its mesh had errors, repaired on opening ({})."), &[&name, &done.join(", ")])
}

/// The arrange's bed and gap.
fn arrange_params(lo: [f64; 2], hi: [f64; 2]) -> ArrangeParams {
    ArrangeParams {
        bed_min: lo,
        bed_max: hi,
        spacing: ARRANGE_GAP,
        edge: 0.0,
    }
}

/// Whether an object is off the printable area or too tall.
fn outside(w: &WorldMesh, lo: [f64; 2], hi: [f64; 2], top: f64) -> bool {
    let tol = 0.01;
    w.min[0] < lo[0] - tol || w.min[1] < lo[1] - tol || w.max[0] > hi[0] + tol || w.max[1] > hi[1] + tol || w.max[2] > top + tol
}

/// The plate's name: its object's, or the first one's with the count.
fn plate_name(objects: &[Object]) -> String {
    match objects {
        [] => String::new(),
        [o] => o.name.clone(),
        [o, rest @ ..] => format!("{} +{}", o.name, rest.len()),
    }
}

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

    /// The worker's multi-filament part: `None` with one slot.
    fn multi_job(&self, st: &State) -> Option<slicer::MultiJob> {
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
        let colours = slots
            .iter()
            .map(|s| {
                let c = nudl_profile::flush::parse_colour(&s.colour()).unwrap_or([255, 255, 255]);
                [c[0], c[1], c[2], 255]
            })
            .collect();
        Some(slicer::MultiJob {
            slot_raws,
            flush: set.flush_matrix(&slots),
            runs: st.objects.iter().map(|o| o.filaments.clone()).collect(),
            colours,
            by_filament: st.by_filament,
            height_changes: st
                .height_changes
                .iter()
                .map(|&(z, n)| (z, (n.max(1) - 1).min(slots.len().max(1) - 1)))
                .collect(),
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
        self.refresh_scene();
        self.schedule_slice();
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
                self.set_note(fill(tr("Could not load the profile {}: {}"), &[&name, &e]));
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
        self.refresh_scene();
        self.schedule_slice();
    }

    /// With several filaments, the prime tower's place as a fixed item for
    /// arrange (Bambu keeps objects off it): at `wipe_tower_x/y`, its width
    /// at most `prime_tower_width` plus its brim.
    fn tower_item(&self, st: &State) -> Option<ArrangeItem> {
        if st.extra_slots.is_empty() {
            return None;
        }
        let raw = self.effective();
        if !raw.bool_or("enable_prime_tower", true) {
            return None;
        }
        let (x, y) = (raw.f64_or("wipe_tower_x", 15.0), raw.f64_or("wipe_tower_y", 220.0));
        let w = raw.f64_or("prime_tower_width", 35.0) + 2.0 * raw.f64_or("prime_tower_brim_width", 3.0);
        Some(ArrangeItem {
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
