//! nudl's app: open a model, set the few options that matter, see the
//! toolpaths, export for the printer.
//!
//! The desktop binary (`src/main.rs`) calls [`run_desktop`]; on Android this
//! library is the APK's `libnudl_gui.so` and `android::android_main` starts
//! it with the phone layout (`ui/phone.slint`). Both share the whole app
//! (`app.rs`): only `platform` (files, dialogs, where the state lives) and
//! `printer` (LAN sending, desktop only) differ. The phone's printers go
//! through the PC's bridge over iroh (`remote`, both builds: the desktop
//! runs it with `--phone`); the desktop pairs phones (`pairing`).

mod app;
mod camera;
mod catalog;
mod fonts;
mod guard;
mod geometry;
mod gizmo;
mod i18n;
mod link;
mod notices;
mod paint;
#[cfg(not(target_os = "android"))]
mod pairing;
mod pick;
mod platform;
#[cfg(not(target_os = "android"))]
mod printer;
#[cfg(target_os = "android")]
#[path = "printer_off.rs"]
mod printer;
mod remote;
mod render;
mod scan;
mod settings;
mod sliced;
mod slicer;
mod state;
mod update;

#[cfg(target_os = "android")]
mod android;

use std::error::Error;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

#[cfg(not(target_os = "android"))]
use slint::ComponentHandle as _;
use slint::wgpu_30::wgpu;

/// The Rust code Slint generates from `ui/main.slint`. Generated code does
/// not follow the workspace lints.
#[allow(
    unused_qualifications,
    unreachable_pub,
    missing_debug_implementations,
    clippy::all
)]
mod ui {
    slint::include_modules!();
}
use ui::{MainWindow, ObjectRow, OptionRow, PlateAction, PlateLabel, PlateRow, PrinterRow, SceneRow, SlotRow, Strings};

/// A phone's window in logical pixels (`--phone` on the desktop).
#[cfg(not(target_os = "android"))]
const PHONE_SIZE: (f32, f32) = (412.0, 892.0);

/// One wgpu device shared with Slint: Skia renders the window with it and
/// the 3D view is drawn on it (see Breadslicer's startup for why the backend
/// is pinned per platform: Skia accepts only that one).
struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

impl Gpu {
    fn new(started: Instant) -> Result<Self, Box<dyn Error>> {
        #[cfg(target_family = "windows")]
        let backends = wgpu::Backends::DX12;
        // Android too: Skia's wgpu surface takes Vulkan, Metal or DX12 only
        // (no GLES), and every 64-bit Android 10+ device has Vulkan 1.1.
        #[cfg(all(target_family = "unix", not(target_vendor = "apple")))]
        let backends = wgpu::Backends::VULKAN;
        #[cfg(target_vendor = "apple")]
        let backends = wgpu::Backends::METAL;
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..wgpu::RequestAdapterOptions::default()
        }))?;
        // Phone GPUs may sit below WebGPU's default limits; the 3D view
        // needs nothing beyond the downlevel ones.
        #[cfg(target_os = "android")]
        let required_limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
        #[cfg(not(target_os = "android"))]
        let required_limits = wgpu::Limits::default();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("nudl device"),
            required_features: wgpu::Features::empty(),
            required_limits,
            memory_hints: wgpu::MemoryHints::default(),
            experimental_features: wgpu::ExperimentalFeatures::default(),
            trace: wgpu::Trace::Off,
        }))?;
        let _ = device.poll(wgpu::PollType::Poll);
        let info = adapter.get_info();
        eprintln!(
            "[nudl-gui] gpu {} ({:?}) ready {:.0} ms after start",
            info.name,
            info.backend,
            started.elapsed().as_secs_f64() * 1000.0
        );
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
        })
    }

    /// Hands the device to Slint's Skia renderer (after the platform is set).
    fn select(&self, backend: Option<&str>) -> Result<(), Box<dyn Error>> {
        let mut selector = slint::BackendSelector::new();
        if let Some(name) = backend {
            selector = selector.backend_name(name.into());
        }
        selector
            .renderer_name("skia".into())
            .require_wgpu_30(slint::wgpu_30::WGPUConfiguration::Manual {
                instance: self.instance.clone(),
                adapter: self.adapter.clone(),
                device: self.device.clone(),
                queue: self.queue.clone(),
            })
            .select()?;
        Ok(())
    }
}

/// How the app starts.
struct Launch {
    started: Instant,
    /// The phone layout (Android, or `--phone`).
    phone: bool,
    /// `--screenshot <dir>`, `--layer`, `--only paint`.
    screenshot: Option<(PathBuf, Option<i32>, u8)>,
    /// `--export <file>`: write the first package sliced there and quit.
    export: Option<PathBuf>,
    sets: Vec<(String, String)>,
    /// `--pair <ticket>`: the phone layout pairs with it first.
    pair: Option<String>,
    /// `--lang <en|es>` (else the one saved; a screenshot run takes English).
    lang: Option<String>,
}

/// Builds the window and the app on a Slint platform already selected.
fn launch(gpu: &Gpu, launch: Launch) -> Result<Rc<app::App>, Box<dyn Error>> {
    // Names in Chinese show (the fallback for Han, before any text lays out).
    let t = Instant::now();
    let han = fonts::prefer_chinese_for_han();
    eprintln!("[nudl-gui] Han falls back to {} ({:.1} ms)", han.as_deref().unwrap_or("the system's choice"), t.elapsed().as_secs_f64() * 1000.0);
    let catalog = catalog::Catalog::load()?;
    let ui = MainWindow::new()?;
    let lang = launch.lang.as_deref().or(launch.screenshot.is_some().then_some("en"));
    i18n::install(&ui, lang);
    ui.set_phone(launch.phone);
    // Screenshot runs never ask GitHub.
    update::install(&ui, launch.screenshot.is_none());
    // The phone's printers: a screenshot run shows made-up states instead.
    // `--pair` with screenshots shows the real thing (`remote::live_shot`).
    let live = launch.screenshot.is_none() || launch.pair.is_some();
    remote::install(&ui, launch.phone && live, launch.pair);
    scan::install(&ui);
    #[cfg(not(target_os = "android"))]
    pairing::install(&ui);
    #[cfg(windows)]
    link::install(&ui, launch.phone);
    let machine = catalog.used[0].first().and_then(|m| catalog.profile(nudl_profile::Kind::Machine, m).ok());
    let bed = machine.map(|m| m.points("printable_area")).unwrap_or_default();
    let renderer = render::Renderer::new(gpu.device.clone(), gpu.queue.clone(), &bed);
    Ok(app::App::install(ui, renderer, catalog, launch.started, launch.screenshot, launch.export, &launch.sets))
}

/// The desktop app: `nudl-gui [--open <model>]... [--set key=value]...
/// [--phone] [--pair <nudl://pair?...>] [--screenshot <dir> [--layer <n>]
/// [--only paint]] [--export <file.gcode.3mf>] [--lang en|es]
/// [bambustudio://open?file=<url> [--link-answer yes|no]]
/// [--makerworld-links on|off|status]`.
///
/// `--set` changes an option as the Avanzado list does. With `--screenshot`
/// the app opens the model, takes screenshots of the Lite panel, the
/// Avanzado list (filtered to the first `--set` option), the toolpath
/// preview (up to layer `n`, else half the layers), a plate of several
/// objects, the printer dialog and support painting (scripted strokes, the
/// smart fill, the supports sliced) into `<dir>`, and quits; `--only paint`
/// takes the painting shots only. `--phone` shows the Android layout in a
/// phone-sized window (with `--screenshot`: its own shots); `--pair` pairs
/// its Impresoras tab with a bridge's ticket (implies `--phone`). `--export`
/// slices the model as the app does (from the default profiles, whatever
/// was saved), writes the package and quits.
///
/// A MakerWorld link (`bambustudio://open?file=…`, `bambustudioopen://…`;
/// what Windows runs once "Open MakerWorld links in nudl" is on) downloads
/// its model and opens it in place of the plate (`app/link.rs`); each link
/// opens a window of its own, as a file opened from Explorer does.
/// `--link-answer` answers the "not from a trusted site" question (tests;
/// a screenshot run without it answers No). `--makerworld-links on|off|status`
/// turns the option on or off (or tells who gets the links) and quits,
/// with no window: the uninstaller runs `off`.
/// `--makerworld-links on|off|status`, with no window.
#[cfg(not(target_os = "android"))]
fn links_cli(command: &str) -> Result<(), Box<dyn Error>> {
    #[cfg(windows)]
    {
        let places = link::registry::Places::real();
        let exe = std::env::current_exe()?;
        match command {
            "on" => link::registry::enable(&places, &exe)?,
            "off" => link::registry::disable(&places)?,
            "status" => {}
            _ => return Err(format!("--makerworld-links takes on, off or status, got {command:?}").into()),
        }
        eprintln!(
            "MakerWorld links: option {}, open in {:?}",
            if link::registry::enabled(&places) { "on" } else { "off" },
            link::registry::owner(&places, &exe)
        );
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(format!("--makerworld-links {command}: Windows only").into())
    }
}

#[cfg(not(target_os = "android"))]
pub fn run_desktop(args: impl Iterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let started = Instant::now();
    // Context menus drawn by Slint in the app's dark style, not as Windows'
    // light native menus (`SLINT_NO_MUDA`, read when a menu opens).
    if std::env::var_os("SLINT_NO_MUDA").is_none() {
        // Safe: set on the main thread before the app starts any thread.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("SLINT_NO_MUDA", "1");
        }
    }
    let mut open = Vec::new();
    let mut screenshot = None;
    let mut sets: Vec<(String, String)> = Vec::new();
    let mut shot_layer = None;
    let mut only = 0u8;
    let mut phone = false;
    let mut export = None;
    let mut pair = None;
    let mut lang = None;
    let mut link = None;
    let mut link_answer = None;
    let mut links_command = None;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--open" => open.extend(args.next().map(PathBuf::from)),
            "--screenshot" => screenshot = args.next().map(PathBuf::from),
            "--phone" => phone = true,
            "--pair" => {
                phone = true;
                pair = args.next();
            }
            "--export" => export = args.next().map(PathBuf::from),
            "--lang" => lang = args.next(),
            "--link-answer" => {
                let a = args.next().unwrap_or_default();
                link_answer = Some(match a.as_str() {
                    "yes" => true,
                    "no" => false,
                    _ => return Err(format!("--link-answer takes yes or no, got {a:?}").into()),
                });
            }
            "--makerworld-links" => links_command = Some(args.next().unwrap_or_default()),
            "--set" => {
                let kv = args.next().unwrap_or_default();
                let Some((k, v)) = kv.split_once('=') else {
                    return Err(format!("--set wants key=value, got {kv:?}").into());
                };
                sets.push((k.trim().to_owned(), v.trim().to_owned()));
            }
            "--layer" => {
                let n = args.next().unwrap_or_default();
                shot_layer = Some(n.parse::<i32>().map_err(|_| format!("--layer wants a layer number, got {n:?}"))?);
            }
            "--only" => {
                let what = args.next().unwrap_or_default();
                only = match what.as_str() {
                    "paint" => 1,
                    "plates" => 2,
                    "priority" => 3,
                    "pack" => 4,
                    "notices" => 5,
                    "link" => 6,
                    _ => return Err(format!("--only takes paint, plates, priority, pack, notices or link, got {what:?}").into()),
                };
            }
            other if link::is_link(other) => link = Some(other.to_owned()),
            other if !other.starts_with('-') => open.push(PathBuf::from(other)),
            other => return Err(format!("unknown option {other:?}").into()),
        }
    }

    if let Some(command) = links_command {
        return links_cli(&command);
    }
    let shots = screenshot.is_some() || export.is_some();
    // The option on and nudl moved (an update, a reinstall): the links
    // follow this exe. Never from a test run.
    #[cfg(windows)]
    if !shots && let Ok(exe) = std::env::current_exe() {
        let done = link::registry::refresh(&link::registry::Places::real(), &exe);
        eprintln!("[nudl-gui] MakerWorld links: {done:?}");
    }
    let gpu = Gpu::new(started)?;
    gpu.select(Some("winit"))?;
    let app = launch(
        &gpu,
        Launch {
            started,
            phone,
            screenshot: screenshot.map(|dir| (dir, shot_layer, only)),
            export,
            sets,
            pair,
            lang,
        },
    )?;
    if phone {
        app.ui().window().set_size(slint::LogicalSize::new(PHONE_SIZE.0, PHONE_SIZE.1));
    } else if !shots && let Some((w, h)) = app.saved_window() {
        app.ui().window().set_size(slint::PhysicalSize::new(w, h));
    }
    if !open.is_empty() {
        app.open_many(open, true);
    }
    if let Some(link) = link {
        // Once the window is up: the question, if any, comes over it.
        let app2 = app.clone();
        slint::Timer::single_shot(std::time::Duration::from_millis(300), move || app2.open_link(&link, link_answer));
    }
    app.request_render();
    let ran = app.ui().run();
    if ran.is_ok() && !shots && !phone {
        let size = app.ui().window().size();
        app.remember_window((size.width, size.height));
    }
    drop(app::release());
    drop(app);
    ran?;
    Ok(())
}
