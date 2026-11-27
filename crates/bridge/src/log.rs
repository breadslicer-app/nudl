//! The daemon's log: `%APPDATA%\nudl\bridge.log`, rotated at
//! [`Log::MAX_BYTES`] into `bridge.log.1`, `.2`, `.3`.
//!
//! Nothing logged here ever names an access code, and as a second line of
//! defence every line has the saved printers' codes replaced by `<hidden>`
//! (an error text from the printer or the OS could carry one).

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug)]
pub struct Log {
    path: Option<PathBuf>,
    echo: bool,
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    file: Option<File>,
    size: u64,
    secrets: Vec<String>,
}

impl Log {
    /// Rotate past this size.
    pub const MAX_BYTES: u64 = 1024 * 1024;
    /// Old files kept.
    pub const KEEP: u32 = 3;

    /// Logs to `path` (none: no file) and, with `echo`, to stderr too.
    #[must_use]
    pub fn new(path: Option<PathBuf>, echo: bool) -> Self {
        Self {
            path,
            echo,
            inner: Mutex::default(),
        }
    }

    /// A log that writes nowhere.
    #[must_use]
    pub fn none() -> Self {
        Self::new(None, false)
    }

    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Strings never to write (the access codes).
    pub fn set_secrets(&self, secrets: impl IntoIterator<Item = String>) {
        let mut inner = self.lock();
        // Codes shorter than 4 would blank out ordinary text.
        inner.secrets = secrets.into_iter().filter(|s| s.len() >= 4).collect();
    }

    /// Hides the secrets in `text`.
    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        redact(text, &self.lock().secrets)
    }

    pub fn info(&self, msg: &str) {
        self.write("INFO", msg);
    }

    pub fn warn(&self, msg: &str) {
        self.write("WARN", msg);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self, level: &str, msg: &str) {
        let mut inner = self.lock();
        let line = format!("{} {level} {}\n", timestamp(), redact(msg, &inner.secrets));
        if self.echo {
            eprint!("{line}");
        }
        let Some(path) = &self.path else { return };
        if inner.file.is_none() || inner.size + line.len() as u64 > Self::MAX_BYTES {
            if inner.file.take().is_some() || file_size(path) + line.len() as u64 > Self::MAX_BYTES {
                rotate(path);
            }
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            inner.file = OpenOptions::new().create(true).append(true).open(path).ok();
            inner.size = file_size(path);
        }
        if let Some(f) = &mut inner.file
            && f.write_all(line.as_bytes()).is_ok()
        {
            inner.size += line.len() as u64;
        }
    }
}

fn redact(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_owned();
    for s in secrets {
        if out.contains(s.as_str()) {
            out = out.replace(s.as_str(), "<hidden>");
        }
    }
    out
}

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

/// `bridge.log` → `.1` → `.2` → `.3` (the oldest goes).
fn rotate(path: &Path) {
    let numbered = |n: u32| {
        let mut p = path.as_os_str().to_owned();
        p.push(format!(".{n}"));
        PathBuf::from(p)
    };
    let _ = std::fs::remove_file(numbered(Log::KEEP));
    for n in (1..Log::KEEP).rev() {
        let _ = std::fs::rename(numbered(n), numbered(n + 1));
    }
    let _ = std::fs::rename(path, numbered(1));
}

/// UTC, `2026-11-26 14:03:12Z`.
pub(crate) fn timestamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_codes_and_rotates() {
        let dir = std::env::temp_dir().join(format!("nudl-bridge-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("bridge.log");
        let log = Log::new(Some(path.clone()), false);
        log.set_secrets(["12345678".to_owned(), "x".to_owned()]);
        log.info("login with 12345678 failed");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("login with <hidden> failed"), "{text}");
        assert!(!text.contains("12345678"));
        let long = "y".repeat(100_000);
        for _ in 0..25 {
            log.info(&long);
        }
        assert!(file_size(&path) <= Log::MAX_BYTES);
        assert!(dir.join("bridge.log.1").exists());
        assert!(dir.join("bridge.log.2").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timestamps_are_utc_dates() {
        let t = timestamp();
        assert_eq!(t.len(), 20, "{t}");
        assert!(t.starts_with("20"), "{t}");
    }
}
