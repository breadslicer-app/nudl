//! Android: the entry point and what only the phone has.
//!
//! The APK's activity is `NudlActivity` (`apps/gui/android/java`), a
//! `NativeActivity` that loads this library; `android_main` runs the same
//! app as the desktop with the phone layout. Java does what needs the
//! activity: the system file picker, "Abrir con"/"Compartir" from other apps
//! (both copy the model into `files/inbox`, which this side polls), saving to
//! Descargas/nudl (MediaStore) and the share sheet (its own content
//! provider over `files/share`). The PC's pairing QR, scanned with the
//! system camera, opens the app with a `nudl://pair` link: Java writes it to
//! `files/pair-ticket`, polled here like the inbox (`remote.rs` pairs). Try
//! it with `adb shell am start -a android.intent.action.VIEW -d '<ticket>'`. `adb` can drop a model into the inbox of a
//! debug build too: `adb push m.stl /data/local/tmp/ && adb shell run-as
//! com.synrgstudio.nudl cp /data/local/tmp/m.stl files/inbox/`.
//!
//! The APK's assets: `sample/*.stl` (the sample model) and, when the build
//! machine had Bambu Studio, `bbl-profiles.zip` (its `system/BBL` machine,
//! process and filament profiles: the catalog of "Ver todos…").

// The C entry point, JNI and the stderr pipe need unsafe calls; each says why
// it holds.
#![allow(unsafe_code)]

use std::error::Error;
use std::ffi::{CStr, CString};
use std::io::{BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use jni::objects::{JObject, JString, JValue};
use jni::{JavaVM, jni_sig, jni_str};
use nudl_profile::VendorDir;
use slint::ComponentHandle as _;
use slint::android::AndroidApp;

// mimalloc, as the desktop binary (the engine allocates many small polygons
// from many threads).
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

static FILES: OnceLock<PathBuf> = OnceLock::new();
static APP: OnceLock<AndroidApp> = OnceLock::new();

/// Called by android-activity's `NativeActivity` glue on its own thread.
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    log_to_logcat();
    let started = Instant::now();
    if let Err(e) = run(app, started) {
        eprintln!("[nudl-gui] {e}");
    }
}

fn run(app: AndroidApp, started: Instant) -> Result<(), Box<dyn Error>> {
    let files = app.internal_data_path().ok_or("no internal storage")?;
    let _ = FILES.set(files.clone());
    // Safe: the VM pointer android-activity hands over is the process's
    // JavaVM, valid for its whole life (Slint's helper does the same).
    let _ = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    let _ = APP.set(app.clone());
    let t = Instant::now();
    unpack_assets(&app, &files);
    eprintln!("[nudl-gui] assets ready in {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);

    let gpu = crate::Gpu::new(started)?;
    slint::android::init(app)?;
    gpu.select(None)?;
    let nudl = crate::launch(
        &gpu,
        crate::Launch {
            started,
            phone: true,
            screenshot: None,
            export: None,
            sets: Vec::new(),
            pair: None,
        },
    )?;

    // Models from the picker, other apps or adb: the first replaces the
    // plate. A pairing link from the PC's QR code: the Impresoras tab pairs.
    let inbox = files.join("inbox");
    let ticket = files.join("pair-ticket");
    let weak = Rc::downgrade(&nudl);
    let poll = slint::Timer::default();
    poll.start(slint::TimerMode::Repeated, Duration::from_millis(300), move || {
        let Some(nudl) = weak.upgrade() else { return };
        for (i, path) in take_inbox(&inbox).into_iter().enumerate() {
            nudl.open(path, i == 0);
        }
        if let Ok(text) = std::fs::read_to_string(&ticket) {
            let _ = std::fs::remove_file(&ticket);
            crate::remote::ticket_arrived(&text);
        }
        // In front or not: the printer's camera streams only while seen.
        if let Ok(front) = with_activity(|env, activity| {
            env.call_method(activity, jni_str!("hasWindowFocus"), jni_sig!("()Z"), &[])?.z()
        }) {
            crate::remote::set_foreground(front);
        }
    });
    nudl.request_render();
    nudl.ui().run()?;
    Ok(())
}

/// The app's internal storage (`Context.getFilesDir()`).
pub(crate) fn files_dir() -> Option<PathBuf> {
    FILES.get().cloned()
}

/// The Bambu system profiles the APK carries, unpacked; `None` when the
/// build had no Bambu Studio to take them from.
pub(crate) fn bundled_vendor() -> Option<VendorDir> {
    let root = files_dir()?.join("profiles").join("BBL");
    root.join("machine").is_dir().then(|| VendorDir::new(root))
}

/// The sample model, unpacked from the assets.
pub(crate) fn sample_model() -> Option<PathBuf> {
    let dir = files_dir()?.join("sample");
    let mut models: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("stl")))
        .collect();
    models.sort();
    models.into_iter().next()
}

/// Opens the system file picker; what is picked lands in the inbox.
pub(crate) fn pick_models() {
    if let Err(e) = with_activity(|env, activity| {
        env.call_method(activity, jni_str!("pickModels"), jni_sig!("()V"), &[])?;
        Ok(())
    }) {
        eprintln!("[nudl-gui] cannot open the file picker: {e}");
    }
}

/// Saves `bytes` as `name` in Descargas/nudl; where it went.
pub(crate) fn save_to_downloads(bytes: &[u8], name: &str) -> Result<String, String> {
    let path = stage(bytes, name)?;
    let answer = with_activity(|env, activity| {
        let arg = env.new_string(path.to_string_lossy())?;
        let r = env
            .call_method(
                activity,
                jni_str!("saveToDownloads"),
                jni_sig!("(Ljava/lang/String;)Ljava/lang/String;"),
                &[JValue::Object(&arg)],
            )?
            .l()?;
        let text = env.cast_local::<JString>(r)?;
        text.try_to_string(env)
    })?;
    // Java answers "!why" when it failed.
    match answer.strip_prefix('!') {
        Some(why) => Err(why.to_owned()),
        None => Ok(answer),
    }
}

/// Opens the share sheet with `bytes` as the file `name`.
pub(crate) fn share(bytes: &[u8], name: &str) -> Result<(), String> {
    let path = stage(bytes, name)?;
    with_activity(|env, activity| {
        let arg = env.new_string(path.to_string_lossy())?;
        env.call_method(
            activity,
            jni_str!("share"),
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&arg)],
        )?;
        Ok(())
    })
}

/// The phone's model (`ro.product.model`, "SM-A546E"): its name on the PC.
pub(crate) fn device_model() -> String {
    let mut buf = [0 as std::ffi::c_char; 92];
    // Safe: the name is NUL-terminated and the buffer has the room
    // `PROP_VALUE_MAX` (92) asks for.
    let n = unsafe { libc::__system_property_get(c"ro.product.model".as_ptr(), buf.as_mut_ptr()) };
    if n <= 0 {
        return "Android".to_owned();
    }
    // Safe: the call wrote a NUL-terminated string into `buf`.
    unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned()
}

/// The clipboard's text ("Pegar" on the pairing card).
pub(crate) fn clipboard_text() -> Option<String> {
    let text = with_activity(|env, activity| {
        let r = env
            .call_method(activity, jni_str!("clipboardText"), jni_sig!("()Ljava/lang/String;"), &[])?
            .l()?;
        let text = env.cast_local::<JString>(r)?;
        text.try_to_string(env)
    })
    .ok()?;
    Some(text).filter(|t| !t.trim().is_empty())
}

/// Writes a file to hand to Java in `files/share` (what the app's content
/// provider serves), keeping only the latest.
fn stage(bytes: &[u8], name: &str) -> Result<PathBuf, String> {
    let dir = files_dir().ok_or("no internal storage")?.join("share");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Runs `f` with the JNI environment of this thread and the activity.
pub(crate) fn with_activity<R>(
    f: impl FnOnce(&mut jni::Env, &JObject) -> jni::errors::Result<R>,
) -> Result<R, String> {
    let app = APP.get().ok_or("the app is not running")?;
    let vm = JavaVM::singleton().map_err(|e| e.to_string())?;
    vm.attach_current_thread(|env| -> jni::errors::Result<R> {
        // Safe: the activity pointer is NativeActivity's global reference to
        // the activity, valid while the app runs; this `JObject` does not
        // own it (nothing deletes it on drop).
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr().cast()) };
        let r = f(env, &activity);
        if r.is_err() && env.exception_check() {
            env.exception_describe();
            env.exception_clear();
        }
        r
    })
    .map_err(|e| e.to_string())
}

/// The models waiting in the inbox (Java writes a file as `.name` and
/// renames it when complete), moved to `files/models` so each opens once.
fn take_inbox(inbox: &Path) -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir(inbox) else {
        return Vec::new();
    };
    let mut names: Vec<PathBuf> = dir
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| !n.starts_with('.')))
        .collect();
    names.sort();
    let Some(models) = inbox.parent().map(|p| p.join("models")) else {
        return Vec::new();
    };
    let _ = std::fs::create_dir_all(&models);
    names
        .into_iter()
        .filter_map(|p| {
            let to = models.join(p.file_name()?);
            std::fs::rename(&p, &to).ok()?;
            Some(to)
        })
        .collect()
}

/// Unpacks the sample model and the Bambu profiles from the APK when they
/// are missing or the APK changed.
fn unpack_assets(app: &AndroidApp, files: &Path) {
    let assets = app.asset_manager();
    let read = |name: &CStr| -> Option<Vec<u8>> {
        let mut asset = assets.open(name)?;
        let mut bytes = Vec::new();
        asset.read_to_end(&mut bytes).ok()?;
        Some(bytes)
    };
    if let Some(bytes) = read(c"sample/nudl-sample.stl") {
        let dir = files.join("sample");
        let path = dir.join("nudl-sample.stl");
        if std::fs::metadata(&path).map(|m| m.len()).ok() != Some(bytes.len() as u64) {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(&path, &bytes);
        }
    }
    if let Some(bytes) = read(c"bbl-profiles.zip") {
        let dir = files.join("profiles");
        let stamp = dir.join("stamp");
        let mark = format!("{} {:016x}", bytes.len(), fnv1a(&bytes));
        if std::fs::read_to_string(&stamp).ok().as_deref() != Some(mark.as_str()) {
            let _ = std::fs::remove_dir_all(&dir);
            match zip::ZipArchive::new(std::io::Cursor::new(bytes)).and_then(|mut z| z.extract(&dir)) {
                Ok(()) => {
                    let _ = std::fs::write(&stamp, mark);
                }
                Err(e) => eprintln!("[nudl-gui] cannot unpack the Bambu profiles: {e}"),
            }
        }
    }
}

/// FNV-1a: tells one APK's profiles from the next.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(prio: i32, tag: *const std::ffi::c_char, text: *const std::ffi::c_char) -> i32;
}

/// Sends stdout and stderr (the app's `eprintln!` timings, panics) to
/// logcat with the tag `nudl`: `adb logcat -s nudl`.
fn log_to_logcat() {
    let mut fds = [0; 2];
    // Safe: plain POSIX calls on descriptors this function owns; 1 and 2
    // are replaced by the pipe's write end for the whole process.
    let read = unsafe {
        if libc::pipe(fds.as_mut_ptr()) != 0 {
            return;
        }
        libc::dup2(fds[1], 1);
        libc::dup2(fds[1], 2);
        <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(fds[0])
    };
    std::thread::spawn(move || {
        for line in BufReader::new(read).lines().map_while(Result::ok) {
            let Ok(text) = CString::new(line) else { continue };
            // Safe: both strings are NUL-terminated and outlive the call.
            unsafe {
                __android_log_write(4, c"nudl".as_ptr(), text.as_ptr());
            }
        }
    });
}
