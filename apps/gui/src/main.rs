//! nudl's desktop app.
//!
//! `nudl-gui [--open <model>]... [--set key=value]... [--screenshot <dir>
//! [--layer <n>] [--only paint]]`: `--set` changes an option as the Avanzado
//! list does. With `--screenshot` the app opens the model, takes screenshots
//! of the Lite panel, the Avanzado list (filtered to the first `--set`
//! option), the toolpath preview (up to layer `n`, else half the layers), a
//! plate of several objects, the printer dialog and support painting
//! (scripted strokes, the smart fill, the supports sliced) into `<dir>`, and
//! quits; `--only paint` takes the painting shots only.

#![windows_subsystem = "windows"]


// mimalloc: the engine allocates many small polygons from many threads; the
// system allocator costs ~15% of slice time there.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod app;
mod camera;
mod catalog;
mod geometry;
mod paint;
mod pick;
mod printer;
mod render;
mod settings;
mod slicer;
mod state;

use std::error::Error;
use std::path::PathBuf;
use std::time::Instant;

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
use ui::{MainWindow, ObjectRow, OptionRow, PrinterRow, SlotRow, Strings};

fn main() {
    attach_console();
    if let Err(e) = run() {
        eprintln!("nudl-gui: {e}");
        std::process::exit(1);
    }
}

/// A `windows` subsystem app has no console; reuse the one it was started
/// from, if any, so `eprintln!` timings show up there.
fn attach_console() {
    #[cfg(windows)]
    {
        // Safe: a plain Win32 call with a constant argument.
        #[allow(unsafe_code)]
        unsafe {
            unsafe extern "system" {
                fn AttachConsole(process: u32) -> i32;
            }
            let _ = AttachConsole(u32::MAX);
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let started = Instant::now();
    let mut open = Vec::new();
    let mut screenshot = None;
    let mut sets: Vec<(String, String)> = Vec::new();
    let mut shot_layer = None;
    let mut only_paint = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--open" => open.extend(args.next().map(PathBuf::from)),
            "--screenshot" => screenshot = args.next().map(PathBuf::from),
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
                if what != "paint" {
                    return Err(format!("--only takes paint, got {what:?}").into());
                }
                only_paint = true;
            }
            other if !other.starts_with('-') => open.push(PathBuf::from(other)),
            other => return Err(format!("unknown option {other:?}").into()),
        }
    }

    // One wgpu device shared with Slint (see Breadslicer's startup for why
    // the backend is pinned per platform: Skia accepts only that one).
    #[cfg(target_family = "windows")]
    let backends = wgpu::Backends::DX12;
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
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("nudl device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        memory_hints: wgpu::MemoryHints::default(),
        experimental_features: wgpu::ExperimentalFeatures::default(),
        trace: wgpu::Trace::Off,
    }))?;
    let _ = device.poll(wgpu::PollType::Poll);
    eprintln!(
        "[nudl-gui] gpu {} ready {:.0} ms after start",
        adapter.get_info().name,
        started.elapsed().as_secs_f64() * 1000.0
    );

    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("skia".into())
        .require_wgpu_30(slint::wgpu_30::WGPUConfiguration::Manual {
            instance,
            adapter,
            device: device.clone(),
            queue: queue.clone(),
        })
        .select()?;

    let catalog = catalog::Catalog::load()?;
    let ui = MainWindow::new()?;
    let bed = nudl_profile::bundled::a1_standard_pla()?.machine.points("printable_area");
    let renderer = render::Renderer::new(device, queue, &bed);
    let shots = screenshot.is_some();
    let app = app::App::install(ui, renderer, catalog, started, screenshot.map(|dir| (dir, shot_layer, only_paint)), &sets);
    if !shots && let Some((w, h)) = app.saved_window() {
        app.ui().window().set_size(slint::PhysicalSize::new(w, h));
    }
    for (i, path) in open.into_iter().enumerate() {
        app.open(path, i == 0);
    }
    app.request_render();
    app.ui().run()?;
    if !shots {
        let size = app.ui().window().size();
        app.remember_window((size.width, size.height));
    }
    Ok(())
}
