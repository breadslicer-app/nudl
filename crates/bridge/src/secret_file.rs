//! Files only this user may read: the daemon's iroh secret key, the paired
//! devices. Written whole (temporary file, then rename), then restricted:
//! on Windows `icacls` drops the inherited entries and grants the user
//! alone (no unsafe code, as `autostart` with `reg.exe`); elsewhere mode 600.

use std::io;
use std::path::Path;

/// Writes `bytes` to `path`, readable and writable by this user only.
///
/// # Errors
///
/// When the file cannot be written or restricted.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    std::fs::write(&tmp, bytes)?;
    restrict(&tmp)?;
    std::fs::rename(&tmp, path)
}

#[cfg(windows)]
fn restrict(path: &Path) -> io::Result<()> {
    use std::process::Command;
    // The user's SID (`whoami /user /fo csv /nh` → "pc\name","S-1-5-..."):
    // a name with spaces or another language's "Users" cannot go wrong.
    let who = Command::new("whoami").args(["/user", "/fo", "csv", "/nh"]).output()?;
    let text = String::from_utf8_lossy(&who.stdout);
    let sid = text
        .trim()
        .rsplit(',')
        .next()
        .map(|s| s.trim_matches('"').to_owned())
        .filter(|s| s.starts_with("S-1-"))
        .ok_or_else(|| io::Error::other("cannot tell this user's SID (whoami)"))?;
    let out = Command::new("icacls")
        .arg(path)
        .args(["/inheritance:r", "/grant:r"])
        .arg(format!("*{sid}:F"))
        .output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "icacls failed: {}",
            String::from_utf8_lossy(&out.stdout).trim()
        )))
    }
}

#[cfg(unix)]
fn restrict(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(any(windows, unix)))]
fn restrict(_: &Path) -> io::Result<()> {
    Ok(())
}
