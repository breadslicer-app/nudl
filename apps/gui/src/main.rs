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
        if let Err(e) = nudl_gui::run_desktop(std::env::args().skip(1)) {
            eprintln!("nudl-gui: {e}");
            std::process::exit(1);
        }
    }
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
