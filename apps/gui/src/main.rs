//! nudl's desktop app; the app itself is the `nudl_gui` library (see
//! `nudl_gui::run_desktop` for the command line). On Android the library is
//! the app (`scripts/build_android.sh`) and this binary does nothing.

#![windows_subsystem = "windows"]

// mimalloc: the engine allocates many small polygons from many threads; the
// system allocator costs ~15% of slice time there.
#[cfg(not(target_os = "android"))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    #[cfg(not(target_os = "android"))]
    {
        attach_console();
        stay_known_to_the_bridge();
        if let Err(e) = nudl_gui::run_desktop(std::env::args().skip(1)) {
            eprintln!("nudl-gui: {e}");
            std::process::exit(1);
        }
    }
}

/// The bridge lists who is connected (its tray panel's "Conectados
/// ahora"): while the app runs it keeps one idle connection to it, and
/// comes back when the bridge restarts. Everything else the app asks opens
/// its own.
#[cfg(not(target_os = "android"))]
fn stay_known_to_the_bridge() {
    let _ = std::thread::Builder::new().name("bridge-presence".into()).spawn(|| {
        loop {
            if let Ok(mut c) = nudl_bridge::LocalClient::connect_local("nudl-gui") {
                // Nothing subscribed: no events, only the end of the connection.
                while c.next_event(std::time::Duration::from_secs(60)).is_ok() {}
            }
            std::thread::sleep(std::time::Duration::from_secs(10));
        }
    });
}

/// A `windows` subsystem app has no console; reuse the one it was started
/// from, if any, so `eprintln!` timings show up there.
#[cfg(not(target_os = "android"))]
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
