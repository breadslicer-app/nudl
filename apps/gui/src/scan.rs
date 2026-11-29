//! "Leer QR": the phone reads the PC's pairing QR with its own camera
//! (`ui/scan.slint`), then pairs as a pasted code would
//! ([`crate::remote::ticket_arrived`]: `Ticket::parse`, `remote::pair` and
//! their errors).
//!
//! Android: `QrScanner.java` (Camera2, the back camera's YUV frames on a
//! thread of its own; the camera permission asked by `NudlActivity`) hands
//! each frame to [`camera_frame`] through JNI (`android.rs`). On that thread
//! a frame becomes a small upright colour preview at most [`PREVIEW_EVERY`],
//! and its Y plane goes to the decoding thread when that one is idle (at
//! most [`DECODE_EVERY`]): nothing heavy runs on the UI thread. The camera
//! is released when the scanner closes or the app goes to the background
//! (Java's `onPause`).
//!
//! The desktop (`--phone`) has no camera: the scanner asks for an image of
//! the QR and decodes it the same way. Decoding is `quircs` (quirc in pure Rust).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use slint::{ComponentHandle as _, Image, Rgb8Pixel, SharedPixelBuffer, SharedString, Weak};

use crate::ui::{MainWindow, Scan, Strings};

/// Live preview frames, at most this often (~15 fps).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const PREVIEW_EVERY: Duration = Duration::from_millis(66);
/// Decoding a frame, at most this often.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const DECODE_EVERY: Duration = Duration::from_millis(120);
/// The preview's longest side, in pixels.
const PREVIEW_SIDE: usize = 640;
/// How long the frame shows green after a code was read.
const FOUND_SHOWN: Duration = Duration::from_millis(350);

/// What the scanner shows (`Scan.state`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Opening = 0,
    Live = 1,
    Denied = 2,
    NoCamera = 3,
    Failed = 4,
    /// The desktop: no camera, an image of the QR instead.
    Desktop = 5,
}

impl State {
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) fn from_java(n: i32) -> Self {
        match n {
            0 => Self::Opening,
            1 => Self::Live,
            2 => Self::Denied,
            3 => Self::NoCamera,
            _ => Self::Failed,
        }
    }
}

/// Bumped each time the scanner opens or closes: what a thread posts for an
/// older one is dropped.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// Frames are wanted (the scanner is open and no code was read yet).
static LIVE: AtomicBool = AtomicBool::new(false);

thread_local! {
    static WINDOW: RefCell<Option<Weak<MainWindow>>> = const { RefCell::new(None) };
}

fn with_ui<R>(f: impl FnOnce(&MainWindow) -> R) -> Option<R> {
    let w = WINDOW.with(|w| w.borrow().clone())?;
    w.upgrade().map(|ui| f(&ui))
}

/// Wires the `Scan` global.
pub(crate) fn install(ui: &MainWindow) {
    WINDOW.with(|w| *w.borrow_mut() = Some(ui.as_weak()));
    let s = ui.global::<Scan>();
    s.on_start(start);
    s.on_cancel(|| close(false));
    s.on_settings(|| {
        #[cfg(target_os = "android")]
        crate::android::open_app_settings();
    });
    s.on_pick_image(|| {
        #[cfg(not(target_os = "android"))]
        pick_image();
    });
}

/// "Leer QR": shows the scanner and opens the camera (Android asks for the
/// permission the first time).
fn start() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    let state = if cfg!(target_os = "android") { State::Opening } else { State::Desktop };
    with_ui(|ui| {
        let s = ui.global::<Scan>();
        s.set_state(state as i32);
        s.set_failed_why(SharedString::new());
        s.set_note(SharedString::new());
        s.set_found(false);
        s.set_has_preview(false);
        s.set_open(true);
    });
    LIVE.store(true, Ordering::SeqCst);
    #[cfg(target_os = "android")]
    crate::android::scan_start();
}

/// Closes the scanner and releases the camera; `found`: a code was read
/// (the phone vibrates).
fn close(found: bool) {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    LIVE.store(false, Ordering::SeqCst);
    #[cfg(target_os = "android")]
    crate::android::scan_stop(found);
    let _ = found;
    with_ui(|ui| {
        let s = ui.global::<Scan>();
        s.set_open(false);
        s.set_has_preview(false);
        s.set_preview(Image::default());
    });
}

/// A pairing code of nudl's (`nudl://pair?...`; a broken or other-version
/// one still goes to pairing, which says what is wrong with it).
pub(crate) fn is_ticket(text: &str) -> bool {
    text.trim().get(..7).is_some_and(|p| p.eq_ignore_ascii_case("nudl://"))
}

/// What a QR said: nudl's code closes the scanner and pairs; another one is
/// said so and the scanning goes on. True when it paired.
fn read(text: &str) -> bool {
    if !is_ticket(text) {
        with_ui(|ui| {
            let note = ui.global::<Strings>().get_scan_not_nudl();
            ui.global::<Scan>().set_note(note);
        });
        return false;
    }
    // The code holds a secret: never log it.
    eprintln!("[nudl-gui] scan: read a pairing code");
    LIVE.store(false, Ordering::SeqCst);
    #[cfg(target_os = "android")]
    crate::android::scan_stop(true);
    with_ui(|ui| {
        let s = ui.global::<Scan>();
        s.set_found(true);
        s.set_note(SharedString::new());
    });
    let generation = GENERATION.load(Ordering::SeqCst);
    slint::Timer::single_shot(FOUND_SHOWN, move || {
        if GENERATION.load(Ordering::SeqCst) == generation {
            close(false);
        }
    });
    crate::remote::ticket_arrived(text);
    true
}

/// The texts of the QR codes in a grayscale image (`w` × `h`, one byte a
/// pixel, rows packed), nudl's codes first.
pub(crate) fn decode(gray: &[u8], w: usize, h: usize) -> Vec<String> {
    if w == 0 || h == 0 || gray.len() < w * h {
        return Vec::new();
    }
    let mut quirc = quircs::Quirc::default();
    let mut texts: Vec<String> = quirc
        .identify(w, h, &gray[..w * h])
        .filter_map(|code| code.ok()?.decode().ok())
        .filter_map(|data| String::from_utf8(data.payload).ok())
        .collect();
    texts.sort_by_key(|t| !is_ticket(t));
    texts
}

/// Posts what the decoding thread read, for the scanner opened as `generation`.
fn post_read(generation: u64, text: String) {
    let _ = slint::invoke_from_event_loop(move || {
        let open = with_ui(|ui| ui.global::<Scan>().get_open()).unwrap_or(false);
        if open && GENERATION.load(Ordering::SeqCst) == generation && LIVE.load(Ordering::SeqCst) {
            read(&text);
        }
    });
}

fn post_preview(generation: u64, frame: SharedPixelBuffer<Rgb8Pixel>) {
    let _ = slint::invoke_from_event_loop(move || {
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        with_ui(|ui| {
            let s = ui.global::<Scan>();
            s.set_preview(Image::from_rgb8(frame));
            s.set_has_preview(true);
        });
    });
}

// ---------- Android: the camera's frames ----------

/// One camera frame (`ImageFormat.YUV_420_888`): its planes as Java's
/// `Image` has them, and how far it must turn clockwise to stand upright.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
#[derive(Debug)]
pub(crate) struct Yuv<'a> {
    pub(crate) y: &'a [u8],
    pub(crate) y_row: usize,
    pub(crate) u: &'a [u8],
    pub(crate) v: &'a [u8],
    pub(crate) uv_row: usize,
    pub(crate) uv_pixel: usize,
    pub(crate) w: usize,
    pub(crate) h: usize,
    /// 0, 90, 180 or 270.
    pub(crate) rotation: u32,
}

impl Yuv<'_> {
    fn luma(&self, x: usize, y: usize) -> u8 {
        self.y.get(y * self.y_row + x).copied().unwrap_or(0)
    }

    fn rgb(&self, x: usize, y: usize) -> Rgb8Pixel {
        let i = (y / 2) * self.uv_row + (x / 2) * self.uv_pixel;
        let l = i32::from(self.luma(x, y));
        let u = i32::from(self.u.get(i).copied().unwrap_or(128)) - 128;
        let v = i32::from(self.v.get(i).copied().unwrap_or(128)) - 128;
        // BT.601 full range (the camera's JFIF), in 1/1024ths.
        let c = |n: i32| u8::try_from(n.clamp(0, 255)).unwrap_or(0);
        Rgb8Pixel {
            r: c(l + ((1436 * v) >> 10)),
            g: c(l - ((352 * u + 731 * v) >> 10)),
            b: c(l + ((1815 * u) >> 10)),
        }
    }

    /// The Y plane with its rows packed (what the decoder takes).
    fn gray(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.w * self.h);
        for y in 0..self.h {
            let start = y * self.y_row;
            match self.y.get(start..start + self.w) {
                Some(row) => out.extend_from_slice(row),
                None => out.resize(out.len() + self.w, 0),
            }
        }
        out
    }
}

/// A frame turned upright and scaled down to about [`PREVIEW_SIDE`];
/// `pixel(x, y)` reads the source at full size.
fn upright(
    w: usize,
    h: usize,
    rotation: u32,
    pixel: impl Fn(usize, usize) -> Rgb8Pixel,
) -> SharedPixelBuffer<Rgb8Pixel> {
    let step = w.max(h).div_ceil(PREVIEW_SIDE).max(1);
    let (sw, sh) = (w / step, h / step);
    let (ow, oh) = if rotation % 180 == 90 { (sh, sw) } else { (sw, sh) };
    let mut out = SharedPixelBuffer::<Rgb8Pixel>::new(u32::try_from(ow).unwrap_or(0), u32::try_from(oh).unwrap_or(0));
    let dst = out.make_mut_slice();
    for oy in 0..oh {
        for ox in 0..ow {
            // Where the output pixel comes from, on the small grid.
            let (sx, sy) = match rotation {
                90 => (oy, sh - 1 - ox),
                180 => (sw - 1 - ox, sh - 1 - oy),
                270 => (sw - 1 - oy, ox),
                _ => (ox, oy),
            };
            dst[oy * ow + ox] = pixel(sx * step, sy * step);
        }
    }
    out
}

/// Called on the camera's thread for each frame (Java's `QrScanner`).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn camera_frame(f: &Yuv<'_>) {
    use std::sync::Mutex;
    use std::time::Instant;
    static LAST_PREVIEW: Mutex<Option<Instant>> = Mutex::new(None);
    static LAST_DECODE: Mutex<Option<Instant>> = Mutex::new(None);
    let due = |last: &Mutex<Option<Instant>>, every: Duration| {
        let mut last = last.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        if last.is_some_and(|t| now.duration_since(t) < every) {
            return false;
        }
        *last = Some(now);
        true
    };
    if !LIVE.load(Ordering::SeqCst) || f.w == 0 || f.h == 0 {
        return;
    }
    let generation = GENERATION.load(Ordering::SeqCst);
    if due(&LAST_PREVIEW, PREVIEW_EVERY) {
        post_preview(generation, upright(f.w, f.h, f.rotation, |x, y| f.rgb(x, y)));
    }
    if due(&LAST_DECODE, DECODE_EVERY) {
        decoder::offer(generation, f);
    }
}

/// The decoding thread: one frame at a time, the ones that come while it
/// works are skipped.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod decoder {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Sender};

    use super::Yuv;

    struct Job {
        generation: u64,
        gray: Vec<u8>,
        w: usize,
        h: usize,
    }

    static IDLE: AtomicBool = AtomicBool::new(true);
    static TX: OnceLock<Option<Sender<Job>>> = OnceLock::new();

    fn thread() -> Option<&'static Sender<Job>> {
        TX.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<Job>();
            std::thread::Builder::new()
                .name("nudl-qr".into())
                .spawn(move || {
                    for job in rx {
                        let texts = super::decode(&job.gray, job.w, job.h);
                        IDLE.store(true, Ordering::SeqCst);
                        if let Some(text) = texts.into_iter().next() {
                            super::post_read(job.generation, text);
                        }
                    }
                })
                .map_err(|e| eprintln!("[nudl-gui] scan: cannot start the decoder: {e}"))
                .ok()?;
            Some(tx)
        })
        .as_ref()
    }

    pub(super) fn offer(generation: u64, f: &Yuv<'_>) {
        if !IDLE.swap(false, Ordering::SeqCst) {
            return;
        }
        let sent = thread().is_some_and(|tx| {
            tx.send(Job {
                generation,
                gray: f.gray(),
                w: f.w,
                h: f.h,
            })
            .is_ok()
        });
        if !sent {
            IDLE.store(true, Ordering::SeqCst);
        }
    }
}

/// Java says how the camera goes (`QrScanner.nativeState`), from any thread.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn camera_state(state: State, why: String) {
    let _ = slint::invoke_from_event_loop(move || {
        with_ui(|ui| {
            let s = ui.global::<Scan>();
            if !s.get_open() || s.get_found() {
                return;
            }
            s.set_state(state as i32);
            s.set_failed_why(why.into());
            if state != State::Live {
                s.set_has_preview(false);
            }
        });
    });
}

// ---------- The desktop: an image of the QR ----------

/// An image file as grayscale, and its preview.
#[cfg(not(target_os = "android"))]
fn load_image(path: &std::path::Path) -> Option<(Vec<u8>, usize, usize, SharedPixelBuffer<Rgb8Pixel>)> {
    let rgba = Image::load_from_path(path).ok()?.to_rgba8()?;
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    let px = rgba.as_slice();
    // Transparent pixels read as white (a QR saved without a background).
    let gray: Vec<u8> = px
        .iter()
        .map(|p| {
            let l = (u32::from(p.r) * 299 + u32::from(p.g) * 587 + u32::from(p.b) * 114) / 1000;
            let a = u32::from(p.a);
            u8::try_from((l * a + 255 * (255 - a)) / 255).unwrap_or(255)
        })
        .collect();
    let preview = upright(w, h, 0, |x, y| {
        let p = px[y * w + x];
        Rgb8Pixel { r: p.r, g: p.g, b: p.b }
    });
    Some((gray, w, h, preview))
}

/// "Pick an image…": a picture of the QR, decoded off the UI thread.
#[cfg(not(target_os = "android"))]
fn pick_image() {
    let Some(path) = rfd::FileDialog::new()
        .add_filter(crate::i18n::tr("QR image"), &["png", "jpg", "jpeg"])
        .pick_file()
    else {
        return;
    };
    scan_file(path);
}

/// Decodes an image file as a camera frame would be (`pick_image`, the
/// screenshot run).
#[cfg(not(target_os = "android"))]
pub(crate) fn scan_file(path: std::path::PathBuf) {
    let generation = GENERATION.load(Ordering::SeqCst);
    let spawned = std::thread::Builder::new().name("nudl-qr".into()).spawn(move || {
        let loaded = load_image(&path);
        let text = loaded.as_ref().and_then(|(gray, w, h, _)| decode(gray, *w, *h).into_iter().next());
        let preview = loaded.map(|(.., p)| p);
        let _ = slint::invoke_from_event_loop(move || {
            if GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            with_ui(|ui| {
                let s = ui.global::<Scan>();
                if let Some(p) = preview {
                    s.set_preview(Image::from_rgb8(p));
                    s.set_has_preview(true);
                }
            });
            match text {
                Some(text) => {
                    read(&text);
                }
                None => {
                    with_ui(|ui| {
                        let note = ui.global::<Strings>().get_scan_no_qr();
                        ui.global::<Scan>().set_note(note);
                    });
                }
            }
        });
    });
    if let Err(e) = spawned {
        eprintln!("[nudl-gui] scan: cannot start the decoder: {e}");
    }
}

// ---------- Screenshots ----------

/// A made-up camera frame: a QR code of `text` on a desk, upright.
#[cfg(not(target_os = "android"))]
fn demo_frame(text: &str) -> Option<(Vec<u8>, usize, usize)> {
    let (n, modules) = nudl_bridge::qr::modules(text).ok()?;
    let (w, h) = (480_usize, 854_usize);
    let scale = (w * 6 / 10) / n.max(1);
    let (x0, y0) = ((w - n * scale) / 2, (h - n * scale) / 2 - 30);
    let quiet = 3 * scale;
    let mut gray = vec![0_u8; w * h];
    for y in 0..h {
        for x in 0..w {
            // A grey desk, lit from the top; the screen white around the code.
            let mut v = u8::try_from(70 + (y * 40 / h)).unwrap_or(90);
            if (x0 - quiet..x0 + n * scale + quiet).contains(&x) && (y0 - quiet..y0 + n * scale + quiet).contains(&y) {
                v = 232;
                let (mx, my) = (x.wrapping_sub(x0) / scale, y.wrapping_sub(y0) / scale);
                if x >= x0 && y >= y0 && mx < n && my < n && modules[my * n + mx] {
                    v = 24;
                }
            }
            gray[y * w + x] = v;
        }
    }
    Some((gray, w, h))
}

/// The scanner for the screenshot run (`--phone --screenshot`): 0 live on a
/// nudl code, 1 a QR that is not nudl's (decoded as a frame would be), 2 the
/// desktop's image picker, 3 the camera refused; anything else closes it.
#[cfg(not(target_os = "android"))]
pub(crate) fn demo(step: u32) {
    let show = |gray: &[u8], w: usize, h: usize| {
        let frame = upright(w, h, 0, |x, y| {
            let v = gray[y * w + x];
            Rgb8Pixel { r: v, g: v, b: v.saturating_add(4) }
        });
        with_ui(|ui| {
            let s = ui.global::<Scan>();
            s.set_preview(Image::from_rgb8(frame));
            s.set_has_preview(true);
        });
    };
    let set_state = |state: State| with_ui(|ui| ui.global::<Scan>().set_state(state as i32));
    match step {
        0 => {
            start();
            set_state(State::Live);
            let ticket = "nudl://pair?v=1&id=5866666666666666666666666666666666666666666666666666666666666666&r=https%3A%2F%2Fuse1-1.relay.n0.iroh-canary.iroh.link.&s=00000000000000000000000000000000&e=1767225600&n=PC%20de%20casa";
            if let Some((gray, w, h)) = demo_frame(ticket) {
                show(&gray, w, h);
            }
        }
        1 => {
            set_state(State::Live);
            if let Some((gray, w, h)) = demo_frame("https://example.com/menu") {
                show(&gray, w, h);
                if let Some(text) = decode(&gray, w, h).into_iter().next() {
                    read(&text);
                }
            }
        }
        2 => {
            close(false);
            start();
        }
        3 => {
            set_state(State::Denied);
            with_ui(|ui| ui.global::<Scan>().set_has_preview(false));
        }
        _ => close(false),
    }
}

/// No screenshot run on Android.
#[cfg(target_os = "android")]
pub(crate) fn demo(_step: u32) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// A QR code of `text` drawn as `qr::modules` gives it, `scale` pixels a
    /// module, with a white border.
    fn drawn(text: &str, scale: usize) -> (Vec<u8>, usize) {
        let (n, modules) = nudl_bridge::qr::modules(text).expect("fits");
        let side = (n + 8) * scale;
        let mut gray = vec![255_u8; side * side];
        for y in 0..side {
            for x in 0..side {
                let (mx, my) = ((x / scale).wrapping_sub(4), (y / scale).wrapping_sub(4));
                if mx < n && my < n && modules[my * n + mx] {
                    gray[y * side + x] = 0;
                }
            }
        }
        (gray, side)
    }

    const TICKET: &str = "nudl://pair?v=1&id=5866666666666666666666666666666666666666666666666666666666666666&r=https%3A%2F%2Fuse1-1.relay.n0.iroh-canary.iroh.link.&s=0123456789abcdef0123456789abcdef&e=1767225600&n=PC%20de%20casa";

    #[test]
    fn reads_the_bridges_qr_back() {
        let (gray, side) = drawn(TICKET, 4);
        assert_eq!(decode(&gray, side, side), vec![TICKET.to_owned()]);
        assert!(is_ticket(&decode(&gray, side, side)[0]));
        assert!(nudl_bridge::remote::Ticket::parse(TICKET).is_ok());
    }

    #[test]
    fn reads_the_bridges_png_back() {
        let dir = std::env::temp_dir().join(format!("nudl-scan-test-{}", std::process::id()));
        let path = dir.join("ticket.png");
        nudl_bridge::qr::png(TICKET, &path, 6).expect("png written");
        let (gray, w, h, preview) = load_image(&path).expect("png read");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(decode(&gray, w, h), vec![TICKET.to_owned()]);
        assert!(preview.width() as usize <= PREVIEW_SIDE && preview.height() > 0);
    }

    #[test]
    fn reads_a_camera_like_frame() {
        let (gray, w, h) = demo_frame(TICKET).expect("frame");
        assert_eq!(decode(&gray, w, h), vec![TICKET.to_owned()]);
        // Soft and dim, as a phone sees a screen: a 3×3 blur, half the contrast, grain.
        let mut soft = gray.clone();
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let sum: u32 = (0..9).map(|k| u32::from(gray[(y + k / 3 - 1) * w + x + k % 3 - 1])).sum();
                let grain = ((x * 7 + y * 13) % 17) as u32;
                soft[y * w + x] = u8::try_from(60 + sum / 9 / 2 + grain).unwrap_or(255);
            }
        }
        assert_eq!(decode(&soft, w, h), vec![TICKET.to_owned()]);
        assert!(decode(&vec![128; 64 * 64], 64, 64).is_empty());
        assert!(decode(&[], 0, 0).is_empty());
    }

    #[test]
    fn tells_nudls_codes() {
        assert!(is_ticket("  NUDL://pair?v=1"));
        assert!(is_ticket("nudl://pair?v=9&x=1"));
        assert!(!is_ticket("https://example.com"));
        assert!(!is_ticket("nudl"));
    }

    #[test]
    fn turns_frames_upright() {
        // 4 × 2, each pixel its own red value: x + 10 y.
        let px = |x: usize, y: usize| Rgb8Pixel {
            r: u8::try_from(x + 10 * y).unwrap_or(0),
            g: 0,
            b: 0,
        };
        let reds = |b: &SharedPixelBuffer<Rgb8Pixel>| b.as_slice().iter().map(|p| p.r).collect::<Vec<_>>();
        let r0 = upright(4, 2, 0, px);
        assert_eq!((r0.width(), r0.height()), (4, 2));
        assert_eq!(reds(&r0), [0, 1, 2, 3, 10, 11, 12, 13]);
        // Clockwise: the left column, bottom up, becomes the top row.
        let r90 = upright(4, 2, 90, px);
        assert_eq!((r90.width(), r90.height()), (2, 4));
        assert_eq!(reds(&r90), [10, 0, 11, 1, 12, 2, 13, 3]);
        let r180 = upright(4, 2, 180, px);
        assert_eq!(reds(&r180), [13, 12, 11, 10, 3, 2, 1, 0]);
        let r270 = upright(4, 2, 270, px);
        assert_eq!(reds(&r270), [3, 13, 2, 12, 1, 11, 0, 10]);
    }

    #[test]
    fn converts_the_cameras_colours() {
        let y = [16_u8, 235, 128, 128];
        let (u, v) = ([128_u8], [128_u8]);
        let f = Yuv {
            y: &y,
            y_row: 2,
            u: &u,
            v: &v,
            uv_row: 2,
            uv_pixel: 2,
            w: 2,
            h: 2,
            rotation: 0,
        };
        assert_eq!(f.rgb(1, 0), Rgb8Pixel { r: 235, g: 235, b: 235 });
        assert_eq!(f.gray(), y.to_vec());
        let red = Yuv { u: &[85], v: &[255], ..f };
        let p = red.rgb(0, 1);
        assert!(p.r > 200 && p.g < 80 && p.b < 80, "{p:?}");
    }
}
