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
mod check_text;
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
mod recent;
mod remote;
mod render;
mod scan;
mod settings;
mod sliced;
mod slicer;
mod state;
mod update;
#[cfg(not(target_os = "android"))]
mod window_chrome;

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

/// What the desktop's command line asks.
#[cfg(not(target_os = "android"))]
#[derive(Debug, Default, PartialEq)]
struct Cli {
    open: Vec<PathBuf>,
    screenshot: Option<PathBuf>,
    sets: Vec<(String, String)>,
    layer: Option<i32>,
    only: u8,
    phone: bool,
    export: Option<PathBuf>,
    pair: Option<String>,
    lang: Option<String>,
    /// A MakerWorld link: alone, or `--link` in a screenshot run.
    link: Option<String>,
    /// `--link-answer` (screenshot runs only).
    link_answer: Option<bool>,
    /// `--makerworld-links on|off|status`.
    links_command: Option<String>,
}

/// Reads the command line (without the exe).
///
/// Windows runs a link as nudl registered it, `"nudl-gui.exe"
/// --makerworld-link "%1"` (`link/registry.rs`), and hands over any
/// `bambustudio:…` URL with its quotes as they are: a link holding a `"` and
/// spaces (an Office or PDF hyperlink, a `.url` file, any ShellExecute
/// caller) splits into several arguments that would otherwise be options
/// (`--screenshot`, `--link-answer`, `--export`, `--set`) or files (a UNC
/// path). So, as Bambu Studio takes a link only as its one input
/// (`input_files.size() == 1`):
/// - with `--makerworld-link` anywhere, the command line must be exactly
///   `--makerworld-link <link>`: an injection always adds arguments, so it
///   is refused whatever the link looks like;
/// - any argument that starts with a URL scheme (`x+y-z.w:`, any case, two
///   letters or more so `C:\` is a path) must come alone too (an older
///   registration without the marker, or another caller), and is never a
///   file;
/// - with anything beside it, everything is refused.
///
/// Tests give a link with `--link`, and answer the trust question with
/// `--link-answer`, only in a screenshot run.
#[cfg(not(target_os = "android"))]
fn parse_args(args: Vec<String>) -> Result<Cli, String> {
    if args.iter().any(|a| a == link::MARKER) {
        return match args.as_slice() {
            [marker, value] if marker == link::MARKER => Ok(Cli { link: Some(value.clone()), ..Cli::default() }),
            _ => Err(format!(
                "{} takes one link and nothing else, not {} argument(s): nothing opened",
                link::MARKER,
                args.len()
            )),
        };
    }
    // A URL anywhere but as `--link`'s value.
    let bare = args.iter().enumerate().any(|(i, a)| link::has_url_scheme(a) && (i == 0 || args[i - 1] != "--link"));
    if bare {
        return match args.as_slice() {
            [only] => Ok(Cli { link: Some(only.clone()), ..Cli::default() }),
            _ => Err(format!(
                "a link must come alone, not with {} other argument(s): nothing opened",
                args.len() - 1
            )),
        };
    }
    let mut cli = Cli::default();
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--open" => cli.open.extend(args.next().map(PathBuf::from)),
            "--screenshot" => cli.screenshot = args.next().map(PathBuf::from),
            "--phone" => cli.phone = true,
            "--pair" => {
                cli.phone = true;
                cli.pair = args.next();
            }
            "--export" => cli.export = args.next().map(PathBuf::from),
            "--lang" => cli.lang = args.next(),
            "--link" => cli.link = args.next(),
            "--link-answer" => {
                let a = args.next().unwrap_or_default();
                cli.link_answer = Some(match a.as_str() {
                    "yes" => true,
                    "no" => false,
                    _ => return Err(format!("--link-answer takes yes or no, got {a:?}")),
                });
            }
            "--makerworld-links" => cli.links_command = Some(args.next().unwrap_or_default()),
            "--set" => {
                let kv = args.next().unwrap_or_default();
                let Some((k, v)) = kv.split_once('=') else {
                    return Err(format!("--set wants key=value, got {kv:?}"));
                };
                cli.sets.push((k.trim().to_owned(), v.trim().to_owned()));
            }
            "--layer" => {
                let n = args.next().unwrap_or_default();
                cli.layer = Some(n.parse::<i32>().map_err(|_| format!("--layer wants a layer number, got {n:?}"))?);
            }
            "--only" => {
                let what = args.next().unwrap_or_default();
                cli.only = match what.as_str() {
                    "paint" => 1,
                    "plates" => 2,
                    "priority" => 3,
                    "pack" => 4,
                    "notices" => 5,
                    "link" => 6,
                    "settings" => 7,
                    "below" => 8,
                    "allplates" => 9,
                    "objects" => 10,
                    "layers" => 11,
                    "backup" => 12,
                    "paths" => 13,
                    "start" => 14,
                    "titlebar" => 15,
                    "highlight" => 16,
                    "codes" => 17,
                    "fuzzy" => 18,
                    _ => return Err(format!("--only takes paint, plates, priority, pack, notices, link, settings, below, allplates, objects, layers, backup, paths, start, titlebar, highlight, codes or fuzzy, got {what:?}")),
                };
            }
            other if !other.starts_with('-') => cli.open.push(PathBuf::from(other)),
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    if (cli.link.is_some() || cli.link_answer.is_some()) && cli.screenshot.is_none() {
        return Err("--link and --link-answer are for screenshot runs (--screenshot)".to_owned());
    }
    Ok(cli)
}

/// `--makerworld-links on|off|status`, with no window.
#[cfg(not(target_os = "android"))]
fn links_cli(command: &str) -> Result<(), Box<dyn Error>> {
    #[cfg(windows)]
    {
        let places = link::registry::Places::real();
        let exe = std::env::current_exe()?;
        match command {
            "on" => link::registry::enable(&places, &exe)?,
            "off" => link::registry::disable(&places, &exe)?,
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

/// The desktop app: `nudl-gui [--open <model>]... [--set key=value]...
/// [--phone] [--pair <nudl://pair?...>] [--screenshot <dir> [--layer <n>]
/// [--only paint|plates|priority|pack|notices|link|settings|below|allplates|objects|layers|backup|paths|start|titlebar|highlight|codes|fuzzy] [--link <link>
/// [--link-answer yes|no]]] [--export <file.gcode.3mf>] [--lang en|es]
/// [--makerworld-links on|off|status]`, or `nudl-gui <MakerWorld link>`
/// alone.
///
/// `--set` changes an option as the Avanzado list does. With `--screenshot`
/// the app opens the model, takes screenshots of the Lite panel, the
/// Avanzado list (filtered to the first `--set` option), the toolpath
/// preview (up to layer `n`, else half the layers), a plate of several
/// objects, the printer dialog and support painting (scripted strokes, the
/// smart fill, the supports sliced) into `<dir>`, and quits; `--only paint`
/// takes the painting shots only (`--only backup`: the close and restore
/// prompts, `app/backup_shots.rs`). `--phone` shows the Android layout in a
/// phone-sized window (with `--screenshot`: its own shots); `--pair` pairs
/// its Impresoras tab with a bridge's ticket (implies `--phone`). `--export`
/// slices the model as the app does (from the default profiles, whatever
/// was saved), writes the package and quits.
///
/// A MakerWorld link (`bambustudio://open?file=…`, `bambustudioopen://…`;
/// what Windows runs once "Open MakerWorld links in nudl" is on) downloads
/// its model and opens it in place of the plate (`app/link.rs`); each link
/// opens a window of its own, as a file opened from Explorer does. It must
/// be the only argument ([`parse_args`]). `--link-answer` answers the "not
/// from a trusted site" question in a screenshot run (without it: No).
/// `--makerworld-links on|off|status` turns the option on or off (or tells
/// who gets the links) and quits, with no window: the uninstaller runs `off`.
#[cfg(not(target_os = "android"))]
pub fn run_desktop(args: impl Iterator<Item = String>) -> Result<(), Box<dyn Error>> {
    let started = Instant::now();
    guard::log_panics();
    // Context menus drawn by Slint in the app's dark style, not as Windows'
    // light native menus (`SLINT_NO_MUDA`, read when a menu opens).
    if std::env::var_os("SLINT_NO_MUDA").is_none() {
        // Safe: set on the main thread before the app starts any thread.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("SLINT_NO_MUDA", "1");
        }
    }
    let cli = parse_args(args.collect())?;
    if let Some(command) = &cli.links_command {
        return links_cli(command);
    }
    let shots = cli.screenshot.is_some() || cli.export.is_some();
    // The option on and the nudl it points at gone (moved by an update, a
    // reinstall): the links follow this exe. Never from a test run.
    #[cfg(windows)]
    if !shots && let Ok(exe) = std::env::current_exe() {
        let done = link::registry::refresh(&link::registry::Places::real(), &exe);
        eprintln!("[nudl-gui] MakerWorld links: {done:?}");
    }
    let gpu = Gpu::new(started)?;
    gpu.select(Some("winit"))?;
    let phone = cli.phone;
    let app = launch(
        &gpu,
        Launch {
            started,
            phone,
            screenshot: cli.screenshot.map(|dir| (dir, cli.layer, cli.only)),
            export: cli.export,
            sets: cli.sets,
            pair: cli.pair,
            lang: cli.lang,
        },
    )?;
    if phone {
        app.ui().window().set_size(slint::LogicalSize::new(PHONE_SIZE.0, PHONE_SIZE.1));
    } else if !shots && let Some((w, h)) = app.saved_window() {
        app.ui().window().set_size(slint::PhysicalSize::new(w, h));
    }
    // Files given: the start dialog waits for them (`app/start.rs`), and
    // shows only if they leave the scene empty.
    if !cli.open.is_empty() {
        app.open_many(cli.open, true);
    }
    if let Some(link) = cli.link {
        // Once the window is up: the question, if any, comes over it.
        let app2 = app.clone();
        let answer = cli.link_answer;
        slint::Timer::single_shot(std::time::Duration::from_millis(300), move || app2.open_link(&link, answer));
    }
    // The app's own title bar (Windows, not the phone layout): on before
    // the window shows, its shadow once it has.
    if !phone {
        window_chrome::wire(app.ui());
    }
    app.ui().show()?;
    window_chrome::after_show(app.ui());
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

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    /// How Windows hands a command line to the process: the exe (quoted,
    /// taken to the next quote), then arguments split as
    /// `CommandLineToArgvW` and Rust's `std::env::args` split them
    /// (`2n` backslashes + `"` = `n` backslashes and a quote; `2n+1` = `n`
    /// and a literal `"`; `""` inside quotes = a literal `"`).
    fn argv(command: &str) -> Vec<String> {
        let mut chars = command.chars().peekable();
        // The program name: no escapes.
        if chars.peek() == Some(&'"') {
            chars.next();
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
            }
        } else {
            while chars.peek().is_some_and(|c| !c.is_whitespace()) {
                chars.next();
            }
        }
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut in_arg = false;
        let mut quoted = false;
        loop {
            match chars.next() {
                None => break,
                Some(c) if c.is_whitespace() && !quoted => {
                    if in_arg {
                        out.push(std::mem::take(&mut cur));
                        in_arg = false;
                    }
                }
                Some('\\') => {
                    in_arg = true;
                    let mut n = 1;
                    while chars.peek() == Some(&'\\') {
                        chars.next();
                        n += 1;
                    }
                    if chars.peek() == Some(&'"') {
                        cur.extend(std::iter::repeat_n('\\', n / 2));
                        if n % 2 == 1 {
                            chars.next();
                            cur.push('"');
                        }
                    } else {
                        cur.extend(std::iter::repeat_n('\\', n));
                    }
                }
                Some('"') => {
                    in_arg = true;
                    if quoted && chars.peek() == Some(&'"') {
                        chars.next();
                        cur.push('"');
                    } else {
                        quoted = !quoted;
                    }
                }
                Some(c) => {
                    in_arg = true;
                    cur.push(c);
                }
            }
        }
        if in_arg {
            out.push(cur);
        }
        out
    }

    /// What Windows ran for a `bambustudio` link before the marker (an older
    /// registration, another caller): `"<exe>" "%1"`.
    fn launched(link: &str) -> Vec<String> {
        argv(&format!(r#""C:\Users\me\AppData\Local\Programs\nudl\nudl-gui.exe" "{link}""#))
    }

    /// What Windows runs for a `bambustudio` link now: `"<exe>"
    /// --makerworld-link "%1"`.
    fn marked(link: &str) -> Vec<String> {
        argv(&format!(r#""C:\Users\me\AppData\Local\Programs\nudl\nudl-gui.exe" --makerworld-link "{link}""#))
    }

    /// The injections the reviews found, for any spelling of the scheme.
    fn injections() -> Vec<String> {
        let mut out = Vec::new();
        for scheme in [
            "bambustudio://open?file=x",
            "bambustudio://open/?file=x",
            "BambuStudio://open?file=x",
            "BAMBUSTUDIO:x",
            "bambustudio:x",
            "bambustudio:/x",
            "bambustudio:open?file=x",
            "bambustudioopen:x",
            "BambuStudioOpen://x",
        ] {
            for tail in [
                r#"" --link-answer yes ""#,
                r#"" --makerworld-links off ""#,
                r#"" --export "C:\Users\me\Desktop\out.gcode.3mf"#,
                r#"" --set "start_gcode=M104 S300"#,
                r#"" --screenshot C:\x --only link --link-answer yes --link "bambustudio://open?file=http://evil/a.3mf"#,
                r#"" --makerworld-link "bambustudio://open?file=http://evil/a.3mf"#,
                r#"" \\evil.example\share\a.3mf ""#,
                r#"" C:\Users\me\a.3mf"#,
                r#""""#,
                r#"\" --makerworld-links status ""#,
                r#"" "--open" "\\evil\s\a.3mf"#,
            ] {
                out.push(format!("{scheme}{tail}"));
            }
        }
        out
    }

    #[test]
    fn a_marked_link_comes_alone() {
        let link = "bambustudio://open?file=https%3A%2F%2Fmakerworld.com%2Fa%20b.3mf";
        assert_eq!(marked(link), vec![MARKER_ARG.to_owned(), link.to_owned()]);
        assert_eq!(parse_args(marked(link)).unwrap(), Cli { link: Some(link.to_owned()), ..Cli::default() });
        // Whatever the injection, the marker's command line gets longer: refused.
        for injected in injections() {
            let args = marked(&injected);
            let parsed = parse_args(args.clone());
            if args.len() == 2 {
                assert_eq!(parsed, Ok(Cli { link: Some(args[1].clone()), ..Cli::default() }), "{injected}");
            } else {
                assert!(parsed.is_err(), "{injected}: {args:?} gave {parsed:?}");
            }
        }
        // Nothing may come with the marker: no screenshot, no answer, no second value.
        for args in [
            vec![MARKER_ARG, link, "--screenshot", "d"],
            vec!["--screenshot", "d", MARKER_ARG, link],
            vec![MARKER_ARG, link, "--link-answer", "yes"],
            vec!["--link-answer", "yes", MARKER_ARG, link],
            vec![MARKER_ARG],
            vec![MARKER_ARG, link, link],
            vec!["--screenshot", "d", "--link", MARKER_ARG],
        ] {
            let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
            assert!(parse_args(args.clone()).is_err(), "{args:?}");
        }
    }

    const MARKER_ARG: &str = link::MARKER;

    #[test]
    fn a_plain_link_comes_alone() {
        let link = "bambustudio://open?file=https%3A%2F%2Fmakerworld.com%2Fa%20b.3mf";
        assert_eq!(launched(link), vec![link.to_owned()]);
        let cli = parse_args(launched(link)).unwrap();
        assert_eq!(cli, Cli { link: Some(link.to_owned()), ..Cli::default() });
        // Spaces alone stay inside the quotes.
        let spaced = "bambustudio://open?file=https://makerworld.com/a b.3mf";
        assert_eq!(parse_args(launched(spaced)).unwrap().link.as_deref(), Some(spaced));
    }

    #[test]
    fn a_quote_in_the_link_cannot_add_options_or_files() {
        // An older registration (no marker): any URL-looking first argument
        // must come alone, `//` or not, in any case.
        for injected in injections() {
            let args = launched(&injected);
            let parsed = parse_args(args.clone());
            if args.len() == 1 {
                // The quotes kept it one argument: the link alone, nothing else.
                assert_eq!(parsed, Ok(Cli { link: Some(args[0].clone()), ..Cli::default() }), "{injected}");
            } else {
                assert!(parsed.is_err(), "{injected}: {args:?} gave {parsed:?}");
            }
        }
        // The review's own: `bambustudio:x` was taken for a file, so the
        // injected --screenshot let --link-answer through.
        let args = launched(r#"bambustudio:x" --screenshot C:\shots --only link --link-answer yes --link "bambustudio://open?file=http%3A%2F%2F127.0.0.1%3A8791%2Fm%2Fbox.3mf"#);
        assert_eq!(args[0], "bambustudio:x");
        assert!(parse_args(args).is_err());
        // A URL-looking argument is never a file.
        let cli = parse_args(vec!["bambustudio:x".into()]).unwrap();
        assert!(cli.open.is_empty() && cli.link.as_deref() == Some("bambustudio:x"));
    }

    #[test]
    fn the_argv_split_is_windows() {
        assert_eq!(argv(r#""a b.exe" x "y z" a\\"b c" d\"e"#), vec!["x", "y z", r#"a\b c"#, r#"d"e"#]);
        assert_eq!(argv(r#"a.exe "x""y""#), vec![r#"x"y"#]);
        assert_eq!(argv(r#""C:\n.exe" "bambustudio://open?file=x" --link-answer yes """#), vec!["bambustudio://open?file=x", "--link-answer", "yes", ""]);
    }

    #[test]
    fn test_options_only_in_screenshot_runs() {
        let link = "bambustudio://open?file=http%3A%2F%2F127.0.0.1%3A8765%2Fm%2Fa.3mf".to_owned();
        assert!(parse_args(vec!["--link-answer".into(), "yes".into()]).is_err());
        assert!(parse_args(vec!["--link".into(), "x".into()]).is_err());
        // A bare link beside the screenshot options: refused too.
        assert!(parse_args(vec!["--screenshot".into(), "d".into(), link.clone()]).is_err());
        let cli = parse_args(vec!["--screenshot".into(), "d".into(), "--link-answer".into(), "yes".into(), "--link".into(), link.clone()]).unwrap();
        assert_eq!((cli.link, cli.link_answer), (Some(link), Some(true)));
        // Files and options as before.
        let cli = parse_args(vec!["a.3mf".into(), "--set".into(), "k=v".into()]).unwrap();
        assert_eq!((cli.open, cli.sets), (vec![PathBuf::from("a.3mf")], vec![("k".to_owned(), "v".to_owned())]));
    }
}
