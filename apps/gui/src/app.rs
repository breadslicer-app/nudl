//! The window's state and every UI callback.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use glam::Vec3;
use nudl_profile::{BedType, ProfileSet, RawConfig};
use sc_mesh_core::IndexedMesh;
use slint::{ComponentHandle as _, Model as _, ModelRc, SharedString, VecModel};

use crate::camera::OrbitCamera;
use crate::catalog::{Catalog, KINDS};
use crate::render::{Renderer, View};
use crate::settings::{self, Overrides};
use crate::slicer::{self, Job, Outcome};
use crate::{MainWindow, OptionRow};

const DEBOUNCE: Duration = Duration::from_millis(150);
const PLATES: [BedType; 4] = [
    BedType::TexturedPei,
    BedType::SmoothPei,
    BedType::CoolPlate,
    BedType::EngineeringPlate,
];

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

struct State {
    mesh: Option<Arc<IndexedMesh>>,
    model_name: String,
    selected: [String; 3],
    profiles: [RawConfig; 3],
    overrides: Overrides,
    bed: BedType,
    search: String,
    browse_kind: usize,
    drag: Option<(i32, f32, f32)>,
    package: Option<(u64, Arc<Vec<u8>>)>,
    layer_z: Vec<f64>,
    note: String,
}

/// Screenshots taken in turn for `--screenshot <dir>`.
struct Shots {
    dir: PathBuf,
    step: u32,
}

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
    render_pending: Cell<bool>,
    started: Instant,
    shots: RefCell<Option<Shots>>,
}

impl App {
    pub(crate) fn install(
        ui: MainWindow,
        renderer: Renderer,
        catalog: Catalog,
        started: Instant,
        screenshot_dir: Option<PathBuf>,
    ) -> Rc<Self> {
        let latest = Arc::new(AtomicU64::new(0));
        let jobs = slicer::spawn(latest.clone(), |outcome| {
            let _ = slint::invoke_from_event_loop(move || with_app(|app| app.on_outcome(outcome)));
        });
        let selected: [String; 3] = catalog.used.clone().map(|l| l.first().cloned().unwrap_or_default());
        let profiles = [0, 1, 2].map(|i| catalog.profile(KINDS[i], &selected[i]).unwrap_or_default());
        let app = Rc::new(Self {
            ui,
            renderer: RefCell::new(renderer),
            camera: RefCell::new(OrbitCamera::framing(Vec3::new(0.0, 0.0, 0.0), Vec3::new(256.0, 256.0, 40.0))),
            st: RefCell::new(State {
                mesh: None,
                model_name: String::new(),
                selected,
                profiles,
                overrides: Overrides::default(),
                bed: BedType::TexturedPei,
                search: String::new(),
                browse_kind: 0,
                drag: None,
                package: None,
                layer_z: Vec::new(),
                note: String::new(),
            }),
            catalog: RefCell::new(catalog),
            jobs,
            latest,
            debounce: slint::Timer::default(),
            shot_timer: slint::Timer::default(),
            render_pending: Cell::new(false),
            started,
            shots: RefCell::new(screenshot_dir.map(|dir| Shots { dir, step: 0 })),
        });
        APP.with(|a| *a.borrow_mut() = Some(app.clone()));
        app.wire();
        app.refresh_profiles();
        app.refresh_settings();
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
        cb!(on_open_model, |app| app.pick_model());
        cb!(on_export_package, |app| app.export());
        cb!(on_profile_picked, |app, kind: i32, index: i32| app.profile_picked(kind, index));
        cb!(on_browse, |app, kind: i32| app.browse(kind));
        cb!(on_browse_filter, |app, q: SharedString| app.browse_filter(&q));
        cb!(on_browse_pick, |app, name: SharedString| app.choose_profile(None, &name));
        cb!(on_plate_picked, |app, index: i32| {
            app.st.borrow_mut().bed = PLATES[usize::try_from(index).unwrap_or(0).min(3)];
            app.schedule_slice();
        });
        cb!(on_lite_edited, |app, which: SharedString, value: i32| app.lite_edited(&which, value));
        cb!(on_option_edited, |app, key: SharedString, value: SharedString| app.option_edited(&key, &value));
        cb!(on_option_reset, |app, key: SharedString| {
            app.st.borrow_mut().overrides.reset(&key);
            app.refresh_settings();
            app.schedule_slice();
        });
        cb!(on_search_options, |app, q: SharedString| {
            app.st.borrow_mut().search = q.to_string();
            app.refresh_settings();
        });
        cb!(on_mode_changed, |app| app.refresh_settings());
        cb!(on_preview_changed, |app| {
            app.update_layer_label();
            app.request_render();
        });
        cb!(on_layers_changed, |app| {
            app.update_layer_label();
            app.request_render();
        });
        cb!(on_viewport_changed, |app| app.request_render());
        cb!(on_pointer, |app, kind: i32, button: i32, x: f32, y: f32| app.pointer(kind, button, x, y));
        cb!(on_scroll, |app, dy: f32| {
            app.camera.borrow_mut().zoom(dy / 60.0);
            app.request_render();
        });
        cb!(on_dismiss_note, |app| {
            app.st.borrow_mut().note.clear();
            app.ui.set_note(SharedString::new());
        });

        // Startup time to the first frame on screen.
        let started = self.started;
        let first = Cell::new(true);
        let _ = ui.window().set_rendering_notifier(move |state, _| {
            if matches!(state, slint::RenderingState::AfterRendering) && first.replace(false) {
                eprintln!("[nudl-gui] first frame {:.0} ms after start", started.elapsed().as_secs_f64() * 1000.0);
            }
        });
    }

    // ---------- Model ----------

    fn pick_model(self: &Rc<Self>) {
        let file = rfd::FileDialog::new()
            .add_filter("Modelos 3D", &["stl", "obj", "3mf"])
            .pick_file();
        if let Some(path) = file {
            self.open(path);
        }
    }

    /// Loads a model in the background and shows it when ready.
    pub(crate) fn open(self: &Rc<Self>, path: PathBuf) {
        let center = nudl_model::bed_center(&self.st.borrow().profiles[0].points("printable_area"));
        let t = Instant::now();
        std::thread::spawn(move || {
            let loaded = nudl_model::load_on_bed(&path, center);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| match loaded {
                    Ok(mesh) => app.model_loaded(&path, mesh, ms),
                    Err(e) => app.set_note(format!("No se pudo abrir: {e}")),
                });
            });
        });
    }

    fn model_loaded(self: &Rc<Self>, path: &Path, mesh: IndexedMesh, load_ms: f64) {
        eprintln!("[nudl-gui] loaded {} in {load_ms:.0} ms", path.display());
        let (vertices, indices) = crate::geometry::model_mesh(&mesh);
        self.renderer.borrow_mut().set_model(&vertices, &indices);
        self.renderer.borrow_mut().clear_paths();
        let (lo, hi) = nudl_model::bounds(&mesh);
        *self.camera.borrow_mut() = OrbitCamera::framing(Vec3::from(lo), Vec3::from(hi));
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("modelo").to_owned();
        {
            let mut st = self.st.borrow_mut();
            st.mesh = Some(Arc::new(mesh));
            st.model_name.clone_from(&name);
            st.package = None;
            st.layer_z.clear();
        }
        self.ui.set_has_model(true);
        self.ui.set_model_name(name.into());
        self.ui.set_layer_count(0);
        self.ui.set_show_paths(false);
        if nudl_model::is_project_file(path) {
            self.set_note(
                "Se abrió solo la geometría del 3MF: tu impresora, filamento y proceso no cambiaron.".into(),
            );
        }
        self.schedule_slice();
        self.request_render();
    }

    fn set_note(&self, note: String) {
        self.ui.set_note(note.clone().into());
        self.st.borrow_mut().note = note;
    }

    // ---------- Profiles ----------

    fn refresh_profiles(&self) {
        let cat = self.catalog.borrow();
        let st = self.st.borrow();
        let see_all = SharedString::from("Ver todos…");
        let names = |i: usize| {
            let mut v: Vec<SharedString> = cat.used[i].iter().map(SharedString::from).collect();
            v.push(see_all.clone());
            ModelRc::new(VecModel::from(v))
        };
        let index = |i: usize| {
            cat.used[i]
                .iter()
                .position(|n| *n == st.selected[i])
                .map_or(0, |p| i32::try_from(p).unwrap_or(0))
        };
        self.ui.set_machine_names(names(0));
        self.ui.set_process_names(names(1));
        self.ui.set_filament_names(names(2));
        self.ui.set_machine_index(index(0));
        self.ui.set_process_index(index(1));
        self.ui.set_filament_index(index(2));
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
        self.st.borrow_mut().browse_kind = k;
        let title = ["Impresoras", "Procesos", "Filamentos"][k];
        self.ui.set_browse_title(format!("{title}: todos los compatibles").into());
        self.ui.set_browse_has_catalog(self.catalog.borrow().has_vendor());
        self.browse_filter("");
        // The combo box now shows "Ver todos…"; put the current profile back.
        self.refresh_profiles();
    }

    fn browse_filter(&self, query: &str) {
        let k = self.st.borrow().browse_kind;
        let machine = self.st.borrow().selected[0].clone();
        let names: Vec<SharedString> = self
            .catalog
            .borrow()
            .browse(KINDS[k], &machine, query)
            .into_iter()
            .map(SharedString::from)
            .collect();
        self.ui.set_browse_names(ModelRc::new(VecModel::from(names)));
    }

    /// Switches profile `kind` (the one being browsed when `None`) to `name`.
    fn choose_profile(self: &Rc<Self>, kind: Option<usize>, name: &str) {
        let k = kind.unwrap_or_else(|| self.st.borrow().browse_kind);
        let loaded = self.catalog.borrow().profile(KINDS[k], name);
        match loaded {
            Ok(raw) => {
                self.catalog.borrow_mut().mark_used(KINDS[k], name);
                {
                    let mut st = self.st.borrow_mut();
                    st.selected[k] = name.to_owned();
                    st.profiles[k] = raw;
                }
                self.refresh_profiles();
                self.refresh_settings();
                self.schedule_slice();
            }
            Err(e) => {
                self.set_note(format!("No se pudo cargar el perfil {name}: {e}"));
                self.refresh_profiles();
            }
        }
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
        self.ui.set_infill_changed(ov.contains_key("sparse_infill_density"));
        self.ui.set_walls_changed(ov.contains_key("wall_loops"));
        self.ui.set_top_changed(ov.contains_key("top_shell_layers"));
        self.ui.set_bottom_changed(ov.contains_key("bottom_shell_layers"));
        self.ui.set_hidden_changed(i32::try_from(st.overrides.hidden_count()).unwrap_or(0));

        if self.ui.get_advanced() {
            let q = st.search.to_lowercase();
            let rows: Vec<OptionRow> = settings::process_keys(&st.profiles[1])
                .into_iter()
                .filter(|k| q.is_empty() || k.to_lowercase().contains(&q) || settings::label(k).contains(&q))
                .map(|k| OptionRow {
                    label: settings::label(&k).into(),
                    value: raw.get(&k).map(settings::display).unwrap_or_default().into(),
                    changed: ov.contains_key(&k),
                    key: k.into(),
                })
                .collect();
            self.ui.set_options(ModelRc::new(VecModel::from(rows)));
        }
    }

    /// The profile's own value of `key` (without overrides), as shown.
    fn profile_value(&self, key: &str) -> String {
        self.profile_set().merged().get(key).map(settings::display).unwrap_or_default()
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
        self.refresh_settings();
        self.schedule_slice();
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
        self.refresh_settings();
        self.schedule_slice();
    }

    // ---------- Slicing ----------

    fn schedule_slice(self: &Rc<Self>) {
        if self.st.borrow().mesh.is_none() {
            return;
        }
        let generation = self.latest.fetch_add(1, Ordering::AcqRel) + 1;
        let changed_at = Instant::now();
        self.ui.set_busy(true);
        self.ui.set_can_export(false);
        let weak = Rc::downgrade(self);
        self.debounce.start(slint::TimerMode::SingleShot, DEBOUNCE, move || {
            let Some(app) = weak.upgrade() else { return };
            let job = {
                let st = app.st.borrow();
                let Some(mesh) = st.mesh.clone() else { return };
                Job {
                    generation,
                    mesh,
                    raw: app.effective(),
                    bed: st.bed,
                    name: st.model_name.clone(),
                    changed_at,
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
                self.st.borrow_mut().layer_z = p.layer_z;
                self.update_layer_label();
                self.request_render();
                eprintln!(
                    "[nudl-gui] change → preview {:.0} ms (debounce {} ms, slice {:.0} ms, preview mesh {:.0} ms, upload {:.0} ms; {} segments)",
                    p.changed_at.elapsed().as_secs_f64() * 1000.0,
                    DEBOUNCE.as_millis(),
                    p.slice_ms,
                    p.build_ms,
                    t.elapsed().as_secs_f64() * 1000.0,
                    p.indices.len() / 18,
                );
            }
            Outcome::Exported(e) if e.generation == latest => {
                self.ui.set_busy(false);
                self.ui.set_time_text(hms(e.time_s).into());
                self.ui.set_weight_text(format!("{:.1} g", e.grams).into());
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
            }
            Outcome::Failed { generation, message } if generation == latest => {
                self.ui.set_busy(false);
                self.ui.set_has_verdict(true);
                self.ui.set_verdict_ok(false);
                self.ui.set_verdict_detail(message.into());
            }
            _ => {}
        }
    }

    fn export(&self) {
        let package = self.st.borrow().package.clone();
        let Some((generation, bytes)) = package else { return };
        if generation != self.latest.load(Ordering::Acquire) {
            return;
        }
        let stem = Path::new(&self.st.borrow().model_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("modelo")
            .to_owned();
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Bambu .gcode.3mf", &["3mf"])
            .set_file_name(format!("{stem}.gcode.3mf"))
            .save_file()
        else {
            return;
        };
        match std::fs::write(&path, bytes.as_slice()) {
            Ok(()) => self.set_note(format!("Guardado en {}", path.display())),
            Err(e) => self.set_note(format!("No se pudo guardar: {e}")),
        }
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
            format!("Capas {}–{} de {n} · Z {:.2} mm", lo + 1, hi + 1, st.layer_z[hi]).into(),
        );
    }

    fn pointer(&self, kind: i32, button: i32, x: f32, y: f32) {
        let mut st = self.st.borrow_mut();
        match kind {
            0 => st.drag = Some((button, x, y)),
            1 => st.drag = None,
            _ => {
                let Some((b, lx, ly)) = st.drag else { return };
                let (dx, dy) = (x - lx, y - ly);
                st.drag = Some((b, x, y));
                drop(st);
                let mut cam = self.camera.borrow_mut();
                if b == 0 {
                    cam.orbit(dx, dy);
                } else {
                    cam.pan(dx, dy, self.ui.get_vp_height());
                }
                drop(cam);
                self.request_render();
            }
        }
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
            layers: (
                usize::try_from(self.ui.get_layer_lo()).unwrap_or(0),
                usize::try_from(self.ui.get_layer_hi()).unwrap_or(0),
            ),
        };
        let texture = self
            .renderer
            .borrow_mut()
            .render(w as u32, h as u32, &self.camera.borrow(), view);
        match slint::Image::try_from(texture) {
            Ok(image) => self.ui.set_viewport(image),
            Err(e) => eprintln!("[nudl-gui] cannot show the 3D view: {e}"),
        }
    }

    // ---------- Screenshots (--screenshot) ----------

    fn maybe_start_screenshots(self: &Rc<Self>) {
        let start = self.shots.borrow().as_ref().is_some_and(|s| s.step == 0);
        if start {
            self.next_shot(Duration::from_millis(600));
        }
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
        let Some((dir, step)) = self.shots.borrow().as_ref().map(|s| (s.dir.clone(), s.step)) else {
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
        let wait = Duration::from_millis(500);
        match step {
            0 => {
                save("lite.png");
                self.ui.set_advanced(true);
                self.refresh_settings();
            }
            1 => {
                save("advanced.png");
                self.ui.set_advanced(false);
                self.refresh_settings();
                let n = self.ui.get_layer_count();
                self.ui.set_show_paths(true);
                self.ui.set_layer_lo(0);
                self.ui.set_layer_hi((n / 2).max(0));
                self.update_layer_label();
                self.request_render();
            }
            2 => {
                save("toolpaths.png");
                // Change a setting and time the round trip in the log.
                self.ui.set_layer_hi(self.ui.get_layer_count() - 1);
                self.update_layer_label();
                self.lite_edited("infill", 25);
            }
            3 => {
                save("toolpaths-infill25.png");
                self.browse(1);
                self.ui.invoke_show_browse();
            }
            4 => {
                save("browse.png");
                let _ = slint::quit_event_loop();
                return;
            }
            _ => return,
        }
        if let Some(s) = self.shots.borrow_mut().as_mut() {
            s.step += 1;
        }
        // Step 2 → 3 waits for the re-slice too.
        self.next_shot(if step == 2 { Duration::from_millis(1500) } else { wait });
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

/// Makes the generated model trait usable for `browse-names` lookups.
#[allow(dead_code)]
fn _model_len(m: &ModelRc<SharedString>) -> usize {
    m.row_count()
}
