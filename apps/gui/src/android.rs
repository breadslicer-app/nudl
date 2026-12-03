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
//! it with `adb shell am start -a android.intent.action.VIEW -d '<ticket>'`. A MakerWorld link
//! (`bambustudio://open?file=…`) comes the same way through `files/makerworld-link` (`app/link.rs`). "Leer QR" (`scan.rs`) is the app's own
//! camera view: `QrScanner.java` (Camera2) calls back into this library
//! through native methods registered at start ([`register_scanner`]). `adb` can drop a model into the inbox of a
//! debug build too: `adb push m.stl /data/local/tmp/ && adb shell run-as
//! com.synrgstudio.nudl cp /data/local/tmp/m.stl files/inbox/`.
//!
//! The APK's assets: `sample/*.stl` (the sample model). Bambu's profiles are
//! inside the library (`nudl_profile::system`), as on the desktop.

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

use jni::errors::LogErrorAndDefault;
use jni::objects::{JByteBuffer, JClass, JObject, JString, JValue};
use jni::sys::jint;
use jni::{EnvUnowned, JavaVM, NativeMethod, jni_sig, jni_str};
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
    if let Err(e) = register_scanner() {
        eprintln!("[nudl-gui] scan: no camera callbacks: {e}");
    }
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
            lang: None,
        },
    )?;

    // Models from the picker, other apps or adb: the first replaces the
    // plate. A pairing link from the PC's QR code: the Impresoras tab pairs.
    let inbox = files.join("inbox");
    let ticket = files.join("pair-ticket");
    let makerworld = files.join("makerworld-link");
    let weak = Rc::downgrade(&nudl);
    let poll = slint::Timer::default();
    // In front at the last poll: going to the background backs the project
    // up (Android may end nudl there without a word, `app/backup.rs`).
    let was_front = std::cell::Cell::new(true);
    poll.start(slint::TimerMode::Repeated, Duration::from_millis(300), move || {
        let Some(nudl) = weak.upgrade() else { return };
        // Everything picked or shared at once opens as one batch, in place
        // of the plate; what a crash left mid-pick is added to it instead.
        let (arrived, replace) = take_inbox(&inbox);
        if !arrived.is_empty() {
            nudl.open_many(arrived, replace);
        }
        if let Ok(text) = std::fs::read_to_string(&ticket) {
            let _ = std::fs::remove_file(&ticket);
            crate::remote::ticket_arrived(&text);
        }
        // A MakerWorld link: downloaded and opened in place of the plate
        // (an untrusted site is not asked on the phone: not opened).
        if let Ok(text) = std::fs::read_to_string(&makerworld) {
            let _ = std::fs::remove_file(&makerworld);
            nudl.open_link(text.trim(), None);
        }
        // In front or not: the printer's camera streams only while seen.
        if let Ok(front) = with_activity(|env, activity| {
            env.call_method(activity, jni_str!("hasWindowFocus"), jni_sig!("()Z"), &[])?.z()
        }) {
            crate::remote::set_foreground(front);
            if was_front.replace(front) && !front {
                nudl.backup_now();
            }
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

/// "Leer QR": the camera view opens (Java asks for the permission first).
pub(crate) fn scan_start() {
    if let Err(e) = with_activity(|env, activity| {
        env.call_method(activity, jni_str!("startScan"), jni_sig!("()V"), &[])?;
        Ok(())
    }) {
        eprintln!("[nudl-gui] scan: cannot open the camera: {e}");
        crate::scan::camera_state(crate::scan::State::Failed, e);
    }
}

/// The camera view closes and the camera is released; `found` vibrates.
pub(crate) fn scan_stop(found: bool) {
    if let Err(e) = with_activity(|env, activity| {
        env.call_method(activity, jni_str!("stopScan"), jni_sig!("(Z)V"), &[JValue::Bool(found)])?;
        Ok(())
    }) {
        eprintln!("[nudl-gui] scan: cannot close the camera: {e}");
    }
}

/// Android's settings page of nudl (to allow the camera).
pub(crate) fn open_app_settings() {
    if let Err(e) = with_activity(|env, activity| {
        env.call_method(activity, jni_str!("openAppSettings"), jni_sig!("()V"), &[])?;
        Ok(())
    }) {
        eprintln!("[nudl-gui] cannot open the app's settings: {e}");
    }
}

/// Binds `QrScanner`'s native methods to this library (NativeActivity
/// loads it with no `System.loadLibrary`, so the JVM cannot find them by
/// name). The class comes from the activity (`scannerClass()`): this
/// thread's `FindClass` would see only the system's classes.
fn register_scanner() -> Result<(), String> {
    with_activity(|env, activity| {
        let class = env
            .call_method(activity, jni_str!("scannerClass"), jni_sig!("()Ljava/lang/Class;"), &[])?
            .l()?;
        let class = env.cast_local::<JClass>(class)?;
        // Safe: each pointer is an `extern "system"` function whose
        // parameters match its signature (a static method: the class second).
        let methods = unsafe {
            [
                NativeMethod::from_raw_parts(
                    jni_str!("nativeFrame"),
                    jni_str!("(Ljava/nio/ByteBuffer;ILjava/nio/ByteBuffer;Ljava/nio/ByteBuffer;IIIII)V"),
                    native_frame as *mut std::ffi::c_void,
                ),
                NativeMethod::from_raw_parts(
                    jni_str!("nativeState"),
                    jni_str!("(ILjava/lang/String;)V"),
                    native_state as *mut std::ffi::c_void,
                ),
            ]
        };
        // Safe: both are static methods and the functions take the class.
        unsafe { env.register_native_methods(&class, &methods) }
    })
}

/// `QrScanner.nativeFrame`: one YUV_420_888 frame, on the camera's thread.
/// The buffers are the `Image`'s planes, valid until this returns.
#[allow(clippy::too_many_arguments)]
extern "system" fn native_frame<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    y: JByteBuffer<'local>,
    y_row: jint,
    u: JByteBuffer<'local>,
    v: JByteBuffer<'local>,
    uv_row: jint,
    uv_pixel: jint,
    w: jint,
    h: jint,
    rotation: jint,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let plane = |b: &JByteBuffer<'_>| -> jni::errors::Result<&[u8]> {
            let ptr = env.get_direct_buffer_address(b)?;
            let len = env.get_direct_buffer_capacity(b)?;
            // Safe: a direct buffer's memory, `len` bytes, which Java keeps
            // (the `Image` stays open) until this call returns; the slice
            // does not outlive it.
            Ok(unsafe { std::slice::from_raw_parts(ptr, len) })
        };
        let n = |i: jint| usize::try_from(i).unwrap_or(0);
        let frame = crate::scan::Yuv {
            y: plane(&y)?,
            y_row: n(y_row),
            u: plane(&u)?,
            v: plane(&v)?,
            uv_row: n(uv_row),
            uv_pixel: n(uv_pixel),
            w: n(w),
            h: n(h),
            rotation: u32::try_from(rotation).unwrap_or(0),
        };
        crate::scan::camera_frame(&frame);
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

/// `QrScanner.nativeState`: the camera opened, was refused or failed.
extern "system" fn native_state<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    state: jint,
    why: JString<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let why = if why.is_null() { String::new() } else { why.try_to_string(env)? };
        if !why.is_empty() {
            eprintln!("[nudl-gui] scan: camera {state}: {why}");
        }
        crate::scan::camera_state(crate::scan::State::from_java(state), why);
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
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
/// renames it when complete), moved to `files/models` so each opens once,
/// and whether they open in place of the plate (not when a crash left them
/// mid-pick: they are added to what is there).
fn take_inbox(inbox: &Path) -> (Vec<PathBuf>, bool) {
    let Ok(dir) = std::fs::read_dir(inbox) else {
        return (Vec::new(), true);
    };
    let all: Vec<PathBuf> = dir.filter_map(|e| Some(e.ok()?.path())).collect();
    let hidden = |p: &PathBuf| p.file_name().and_then(|n| n.to_str()).is_none_or(|n| n.starts_with('.'));
    // Java's pick or share still coming in: wait, so it opens as one batch.
    let entries = all.iter().filter_map(|p| {
        let name = p.file_name()?.to_str()?.to_owned();
        let age = std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).unwrap_or_default();
        Some((name, age))
    });
    let state = crate::platform::inbox_state(entries, std::process::id());
    if state.wait {
        return (Vec::new(), true);
    }
    for stale in &state.stale {
        let _ = std::fs::remove_file(inbox.join(stale));
    }
    let replace = state.stale.is_empty();
    let mut names: Vec<PathBuf> = all.into_iter().filter(|p| !hidden(p)).collect();
    names.sort();
    let Some(models) = inbox.parent().map(|p| p.join("models")) else {
        return (Vec::new(), true);
    };
    let _ = std::fs::create_dir_all(&models);
    let taken = names
        .into_iter()
        .filter_map(|p| {
            let to = models.join(p.file_name()?);
            std::fs::rename(&p, &to).ok()?;
            Some(to)
        })
        .collect();
    (taken, replace)
}

/// Unpacks the sample model from the APK when it is missing or changed.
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
    // Older APKs unpacked Bambu's profiles here; they are built in now.
    let _ = std::fs::remove_dir_all(files.join("profiles"));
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
