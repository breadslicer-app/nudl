//! What differs between the desktop and Android: where the app keeps its
//! files, how a model is picked and where the package goes.
//!
//! Desktop: `%APPDATA%\nudl`, `rfd` dialogs, dropped files. Android: the
//! app's internal storage, the system picker (its files arrive in the inbox,
//! `android.rs`), the package saved to Descargas/nudl or shared.

use std::path::{Path, PathBuf};

/// The folder of the app's own files (`state.json`, `used_profiles.json`).
#[cfg(not(target_os = "android"))]
pub(crate) fn data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("nudl"))
}

#[cfg(target_os = "android")]
pub(crate) fn data_dir() -> Option<PathBuf> {
    crate::android::files_dir().map(|d| d.join("nudl"))
}

/// nudl's own folder of imported presets (`%APPDATA%\nudl\presets`; the
/// app's files on Android).
pub(crate) fn presets_dir() -> Option<PathBuf> {
    data_dir().map(|d| d.join("presets"))
}

/// Whether `path` is a file of presets to import (a preset `.json`, Bambu's
/// `.bbscfg`/`.bbsflmt` bundles, a `.zip`), not a model.
pub(crate) fn is_profile_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["json", "bbscfg", "bbsflmt", "zip"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Asks `question` with Yes and No (a warning box); true for Yes.
#[cfg(not(target_os = "android"))]
pub(crate) fn ask_yes_no(question: &str) -> bool {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title("nudl")
        .set_description(question)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes
}

/// The phone has no box to ask with: the answer is No.
#[cfg(target_os = "android")]
pub(crate) fn ask_yes_no(_question: &str) -> bool {
    false
}

/// Asks for preset files to import. On Android the system picker opens and
/// its files arrive later through the inbox (`App::open` imports them).
#[cfg(not(target_os = "android"))]
pub(crate) fn pick_profiles() -> Vec<PathBuf> {
    rfd::FileDialog::new()
        .add_filter(crate::i18n::tr("Bambu Studio profiles"), &["json", "bbscfg", "bbsflmt", "zip"])
        .pick_files()
        .unwrap_or_default()
}

#[cfg(target_os = "android")]
pub(crate) fn pick_profiles() -> Vec<PathBuf> {
    crate::android::pick_models();
    Vec::new()
}

/// Asks for models to open. On Android the system picker opens and its
/// files arrive later through the inbox: this returns none.
#[cfg(not(target_os = "android"))]
pub(crate) fn pick_models() -> Vec<PathBuf> {
    rfd::FileDialog::new()
        .add_filter(crate::i18n::tr("3D models"), &["stl", "obj", "3mf", "bread"])
        .pick_files()
        .unwrap_or_default()
}

#[cfg(target_os = "android")]
pub(crate) fn pick_models() -> Vec<PathBuf> {
    crate::android::pick_models();
    Vec::new()
}

/// Asks for files to open, the dialog led by projects (`project`: 3MF and
/// `.bread` first, the start dialog's "Open project…") or by models (its
/// "Import model…"); every kind nudl opens is offered either way. Android:
/// the system picker, as [`pick_models`].
#[cfg(not(target_os = "android"))]
pub(crate) fn pick_models_led(project: bool) -> Vec<PathBuf> {
    let dialog = rfd::FileDialog::new();
    let dialog = if project { dialog.add_filter(crate::i18n::tr("Projects"), &["3mf", "bread"]) } else { dialog };
    dialog.add_filter(crate::i18n::tr("3D models"), &["stl", "obj", "3mf", "bread"]).pick_files().unwrap_or_default()
}

#[cfg(target_os = "android")]
pub(crate) fn pick_models_led(_project: bool) -> Vec<PathBuf> {
    pick_models()
}

/// Shows `path` in the system's file browser, selected (Breadslicer's
/// `show_in_folder::reveal`); its folder when the file is gone.
#[cfg(not(target_os = "android"))]
pub(crate) fn reveal(path: &Path) -> std::io::Result<()> {
    use std::process::Command;
    let folder = path.parent().filter(|f| f.is_dir());
    let mut command = if path.is_file() {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            let mut c = Command::new("explorer");
            c.raw_arg(format!("/select,\"{}\"", path.display()));
            c
        }
        #[cfg(target_os = "macos")]
        {
            let mut c = Command::new("open");
            c.arg("-R").arg(path);
            c
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let mut c = Command::new("xdg-open");
            c.arg(folder.unwrap_or(Path::new(".")));
            c
        }
    } else {
        let folder = folder.ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        let mut c = Command::new(if cfg!(windows) {
            "explorer"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        });
        c.arg(folder);
        c
    };
    command.spawn().map(drop)
}

/// The phone has no file browser for nudl's own files (the dialog offers
/// no button for it).
#[cfg(target_os = "android")]
pub(crate) fn reveal(_path: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// Saves the sliced package as `file_name`: where it went, or why it could
/// not; `None` when the user cancelled.
#[cfg(not(target_os = "android"))]
pub(crate) fn save_package(bytes: &[u8], file_name: &str) -> Option<Result<String, String>> {
    let dialog = if file_name.ends_with(".gcode") {
        rfd::FileDialog::new().add_filter("G-code", &["gcode"])
    } else {
        rfd::FileDialog::new().add_filter("Bambu .gcode.3mf", &["3mf"])
    };
    let path = dialog.set_file_name(file_name).save_file()?;
    Some(match std::fs::write(&path, bytes) {
        Ok(()) => {
            // A package nudl opens again (a `.gcode.3mf`): a recent file.
            crate::app::note_recent(&path);
            Ok(crate::i18n::fill(crate::i18n::tr("Saved to {}"), &[&path.display()]))
        }
        Err(e) => Err(crate::i18n::fill(crate::i18n::tr("Could not save: {}"), &[&e])),
    })
}

#[cfg(target_os = "android")]
pub(crate) fn save_package(bytes: &[u8], file_name: &str) -> Option<Result<String, String>> {
    Some(match crate::android::save_to_downloads(bytes, file_name) {
        Ok(place) => Ok(crate::i18n::fill(crate::i18n::tr("Saved to {}"), &[&place])),
        Err(e) => Err(crate::i18n::fill(crate::i18n::tr("Could not save: {}"), &[&e])),
    })
}

/// Saves several outputs (another vendor's printer: a `.gcode` per plate)
/// into a folder the user picks; the note to show, `None` when cancelled.
#[cfg(not(target_os = "android"))]
pub(crate) fn save_files(files: &[(String, std::sync::Arc<Vec<u8>>)]) -> Option<Result<String, String>> {
    let dir = rfd::FileDialog::new().pick_folder()?;
    for (name, bytes) in files {
        if let Err(e) = std::fs::write(dir.join(name), &**bytes) {
            return Some(Err(crate::i18n::fill(crate::i18n::tr("Could not save: {}"), &[&e])));
        }
    }
    Some(Ok(crate::i18n::fill(crate::i18n::tr("Saved to {}"), &[&dir.display()])))
}

#[cfg(target_os = "android")]
pub(crate) fn save_files(files: &[(String, std::sync::Arc<Vec<u8>>)]) -> Option<Result<String, String>> {
    let mut place = String::new();
    for (name, bytes) in files {
        match crate::android::save_to_downloads(bytes, name) {
            Ok(p) => place = p,
            Err(e) => return Some(Err(crate::i18n::fill(crate::i18n::tr("Could not save: {}"), &[&e]))),
        }
    }
    Some(Ok(crate::i18n::fill(crate::i18n::tr("Saved to {}"), &[&place])))
}

/// Hands the package to another app (Android's share sheet): what to tell,
/// `None` for nothing (shared, or cancelled). The desktop saves it instead.
#[cfg(not(target_os = "android"))]
pub(crate) fn share_package(bytes: &[u8], file_name: &str) -> Option<Result<String, String>> {
    save_package(bytes, file_name)
}

#[cfg(target_os = "android")]
pub(crate) fn share_package(bytes: &[u8], file_name: &str) -> Option<Result<String, String>> {
    crate::android::share(bytes, file_name).err().map(|e| Err(crate::i18n::fill(crate::i18n::tr("Could not share: {}"), &[&e])))
}

/// Where to save a project named `file_name`, as one of `kinds` (the name
/// the dialog shows and the extension; the first is offered first). A name
/// typed without one of their extensions gets the first's. Android has no
/// dialog: the app's projects folder.
#[cfg(not(target_os = "android"))]
pub(crate) fn project_path(file_name: &str, kinds: &[(&str, &str)]) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_file_name(file_name);
    for (name, ext) in kinds {
        dialog = dialog.add_filter(*name, &[*ext]);
    }
    let mut path = dialog.save_file()?;
    let known = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| kinds.iter().any(|(_, k)| e.eq_ignore_ascii_case(k)));
    if !known && let Some((_, ext)) = kinds.first() {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{ext}"));
        path.set_file_name(name);
    }
    Some(path)
}

#[cfg(target_os = "android")]
pub(crate) fn project_path(file_name: &str, _kinds: &[(&str, &str)]) -> Option<PathBuf> {
    let dir = data_dir()?.join("projects");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(file_name))
}

/// The sample model shipped with the app (Android: a Benchy-free test
/// piece from the APK's assets); none on the desktop.
#[cfg(not(target_os = "android"))]
pub(crate) fn sample_model() -> Option<PathBuf> {
    None
}

#[cfg(target_os = "android")]
pub(crate) fn sample_model() -> Option<PathBuf> {
    crate::android::sample_model()
}

/// Calls `open` with each file dropped on the window and `resized` after
/// each change of its size (desktop only: a window has one such handler).
#[cfg(not(target_os = "android"))]
pub(crate) fn on_window_events(window: &slint::Window, open: impl Fn(&Path) + 'static, resized: impl Fn() + 'static) {
    use slint::winit_030::{EventResult, WinitWindowAccessor as _, winit};
    window.on_winit_window_event(move |_, event| {
        match event {
            winit::event::WindowEvent::DroppedFile(path) => open(path),
            winit::event::WindowEvent::Resized(_) => resized(),
            _ => {}
        }
        EventResult::Propagate
    });
}

#[cfg(target_os = "android")]
pub(crate) fn on_window_events(_window: &slint::Window, _open: impl Fn(&Path) + 'static, _resized: impl Fn() + 'static) {}

/// What the phone's inbox holds now (each entry's name and age).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Inbox {
    /// A pick is still coming in: its mark (this process's) stands, or a
    /// file is still copying (`.<name>`, a minute at most).
    pub(crate) wait: bool,
    /// Marks a crash left (another process's): to delete. The files they
    /// came with open without replacing anything (they may be part of a
    /// pick, and what is on the plate now is the user's work).
    pub(crate) stale: Vec<String>,
}

/// The inbox as `pid` (this process) finds it. Java marks each pick
/// `.batch-<pid>-<n>` from before its first copy to after its last,
/// touching it after each file: a mark of this process stands as long as
/// it is touched within ten minutes; another process's is a crash's.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn inbox_state(entries: impl Iterator<Item = (String, std::time::Duration)>, pid: u32) -> Inbox {
    let mine = format!(".batch-{pid}-");
    let mut inbox = Inbox { wait: false, stale: Vec::new() };
    for (name, age) in entries {
        if name.starts_with(".batch") {
            if name.starts_with(&mine) && age.as_secs() < 600 {
                inbox.wait = true;
            } else {
                inbox.stale.push(name);
            }
        } else if name.starts_with('.') && age.as_secs() < 60 {
            inbox.wait = true;
        }
    }
    inbox
}

#[cfg(test)]
mod tests {
    use super::{Inbox, inbox_state};
    use std::time::Duration;

    fn e(v: &[(&str, u64)]) -> impl Iterator<Item = (String, Duration)> {
        v.iter().map(|(n, a)| ((*n).to_owned(), Duration::from_secs(*a))).collect::<Vec<_>>().into_iter()
    }

    #[test]
    fn the_inbox_waits_for_the_whole_pick() {
        let wait = |v: &[(&str, u64)]| inbox_state(e(v), 42).wait;
        // Two files copied, the third not begun: the pick's mark stands.
        assert!(wait(&[(".batch-42-1", 5), ("a.stl", 4), ("b.stl", 2)]));
        // Two picks in a row: the first's mark gone, the second's stands.
        assert!(wait(&[(".batch-42-2", 1), ("a.stl", 4)]));
        // A copy under way.
        assert!(wait(&[("a.stl", 4), (".b.stl", 1)]));
        // All in: open.
        assert!(!wait(&[("a.stl", 4), ("b.stl", 2)]));
        // A long pick, touched after each file, still waits.
        assert!(wait(&[(".batch-42-3", 30), ("a.stl", 900)]));
        assert!(!wait(&[(".b.stl", 120), ("a.stl", 100)]));
    }

    /// A crash mid-copy leaves its mark: it is stale at once for the next
    /// process (no ten-minute trap), and its files open without replacing.
    #[test]
    fn a_mark_a_crash_left_is_stale() {
        assert_eq!(
            inbox_state(e(&[(".batch-7-1", 5), ("a.stl", 4)]), 42),
            Inbox { wait: false, stale: vec![".batch-7-1".to_owned()] }
        );
        // This process's own, untouched for ten minutes: stale too.
        assert_eq!(inbox_state(e(&[(".batch-42-1", 700)]), 42).stale.len(), 1);
    }
}
