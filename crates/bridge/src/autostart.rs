//! Starting the daemon at Windows login: a value in the user's
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` key, written with
//! `reg.exe` (no admin rights, no unsafe code).
//!
//! Why the Run key and not a Task Scheduler task: it is per user and needs
//! no elevation, it has no hidden defaults that stop a daemon (a task is
//! killed after 72 h and does not start on battery unless told otherwise),
//! and the user sees and can switch it off in Task Manager's "Startup apps".
//! What it lacks, restarting after a crash, the daemon does not need: its
//! printer links and sessions recover on their own threads.
//!
//! The value runs `nudl-bridge.exe`, a GUI-subsystem build of the daemon,
//! so no console window opens at login.

use std::io;
use std::path::Path;
use std::process::Command;

const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "nudl-bridge";

/// Runs `exe` at every login of this user.
///
/// # Errors
///
/// When `reg.exe` fails.
pub fn install(exe: &Path) -> io::Result<()> {
    let data = format!("\"{}\"", exe.display());
    reg(&["add", KEY, "/v", VALUE, "/t", "REG_SZ", "/d", &data, "/f"])
}

/// Removes the login entry; fine when there is none.
///
/// # Errors
///
/// When `reg.exe` fails for another reason.
pub fn uninstall() -> io::Result<()> {
    if installed()?.is_none() {
        return Ok(());
    }
    reg(&["delete", KEY, "/v", VALUE, "/f"])
}

/// The command registered at login, if any.
///
/// # Errors
///
/// When `reg.exe` cannot run.
pub fn installed() -> io::Result<Option<String>> {
    let out = Command::new("reg").args(["query", KEY, "/v", VALUE]).output()?;
    if !out.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text
        .lines()
        .find(|l| l.trim_start().starts_with(VALUE))
        .and_then(|l| l.split_once("REG_SZ"))
        .map(|(_, v)| v.trim().to_owned()))
}

fn reg(args: &[&str]) -> io::Result<()> {
    let out = Command::new("reg").args(args).output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "reg {} failed: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}
