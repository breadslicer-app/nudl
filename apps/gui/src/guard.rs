//! Worker threads that always answer. A panic in a file's loader or in a
//! pack must not leave the UI waiting for an answer that never comes (a
//! load stuck at the front of the queue blocked every later open; a pack
//! left `arranging` set, which blocks undo and arrange).

use std::any::Any;

/// Writes every panic (message, place, thread; a backtrace when
/// `RUST_BACKTRACE` asks for one) to `%APPDATA%\nudl\panic.log`, then runs
/// the default hook: the windowed app has no console, so a crash would
/// otherwise leave no cause. The log starts afresh past 64 KB.
#[cfg(not(target_os = "android"))]
pub(crate) fn log_panics() {
    let Some(dir) = crate::platform::data_dir() else { return };
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = write_panic(&dir, info);
        default(info);
    }));
}

#[cfg(not(target_os = "android"))]
fn write_panic(dir: &std::path::Path, info: &std::panic::PanicHookInfo<'_>) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let path = dir.join("panic.log");
    let mut f = if std::fs::metadata(&path).is_ok_and(|m| m.len() > 64 * 1024) {
        std::fs::File::create(&path)?
    } else {
        std::fs::OpenOptions::new().create(true).append(true).open(&path)?
    };
    let place = info.location().map_or_else(String::new, |l| format!(" at {}:{}", l.file(), l.line()));
    let thread = std::thread::current();
    writeln!(
        f,
        "{} nudl {} thread '{}' panicked{place}: {}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        env!("CARGO_PKG_VERSION"),
        thread.name().unwrap_or("?"),
        panic_text(info.payload())
    )?;
    let trace = std::backtrace::Backtrace::capture();
    if trace.status() == std::backtrace::BacktraceStatus::Captured {
        writeln!(f, "{trace}")?;
    }
    Ok(())
}

/// Runs `f`; a panic in it comes back as `Err` with its message.
pub(crate) fn catch<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|p| panic_text(p.as_ref()))
}

/// A panic's message.
pub(crate) fn panic_text(p: &(dyn Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown error".to_owned())
}

/// Runs its callback when dropped, unless [`Answer::disarm`]ed first: a
/// worker that ends any way but the normal one (a panic unwinding) still
/// answers the UI thread.
pub(crate) struct Answer<F: FnOnce()> {
    f: Option<F>,
}

impl<F: FnOnce()> Answer<F> {
    pub(crate) fn new(f: F) -> Self {
        Self { f: Some(f) }
    }

    /// The work answered on its own: nothing to do when dropped.
    pub(crate) fn disarm(&mut self) {
        self.f = None;
    }
}

impl<F: FnOnce()> Drop for Answer<F> {
    fn drop(&mut self) {
        if let Some(f) = self.f.take() {
            f();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_panic_becomes_an_error_and_the_answer_still_comes() {
        assert_eq!(catch(|| 2 + 2), Ok(4));
        let e = catch(|| -> u32 { panic!("bad mesh {}", 7) }).unwrap_err();
        assert_eq!(e, "bad mesh 7");
        assert_eq!(catch(|| -> u32 { std::panic::panic_any(5u8) }).unwrap_err(), "unknown error");
        // Dropped armed (as by an unwinding panic): it answers.
        let answered = Cell::new(0);
        let r = catch(|| {
            let _answer = Answer::new(|| answered.set(answered.get() + 1));
            panic!("in the worker");
        });
        assert!(r.is_err());
        assert_eq!(answered.get(), 1);
        // Disarmed: the worker answered on its own.
        {
            let mut a = Answer::new(|| answered.set(answered.get() + 10));
            a.disarm();
        }
        assert_eq!(answered.get(), 1);
    }
}
