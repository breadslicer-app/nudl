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
        let code = match nudl_gui::run_desktop(std::env::args().skip(1)) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("nudl-gui: {e}");
                1
            }
        };
        end(code);
    }
}

/// Ends the process with `code`, all done (the window closed, the app
/// dropped, what it saves written). On Windows without the UI thread's
/// thread-local destructors: Slint keeps its backend there, with the wgpu
/// instance nudl shares with it, and dropped inside `ExitProcess` (after
/// DXGI has begun shutting down) its DX12 surface made DXGI raise an
/// exception: the process exited with a stray code (2170, 122), not 0.
/// Other threads end as `ExitProcess` would end them.
#[cfg(not(target_os = "android"))]
fn end(code: u32) -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    #[cfg(windows)]
    {
        // Safe: plain Win32 calls on this process; TerminateProcess on the
        // current process does not return.
        #[allow(unsafe_code)]
        unsafe {
            unsafe extern "system" {
                fn GetCurrentProcess() -> isize;
                fn TerminateProcess(process: isize, code: u32) -> i32;
            }
            TerminateProcess(GetCurrentProcess(), code);
        }
    }
    std::process::exit(i32::try_from(code).unwrap_or(1))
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
