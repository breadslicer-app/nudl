//! Taking MakerWorld's links over from Bambu Studio on Windows, and giving
//! them back.
//!
//! Bambu Studio's installer registers `bambustudio` for the machine
//! (`HKLM\Software\Classes\bambustudio`: `URL Protocol` = "", and
//! `shell\open\command` = `"…\bambu-studio.exe" "%1"`). The same key under
//! `HKCU\Software\Classes` wins for this user, needs no administrator and
//! leaves Bambu's alone: turning the option on writes it there, pointing at
//! nudl, turning it off deletes it, so the machine's key (Bambu Studio)
//! gets the links again. HKLM and Bambu's keys are never written.
//!
//! When another app already had its own `HKCU` key (OrcaSlicer's "associate
//! MakerWorld links", or Bambu Studio itself), it is copied under nudl's
//! state key first and copied back when the option goes off.
//!
//! The places are a parameter ([`Places`]) so tests run on a key of their
//! own, never the real `bambustudio`.

use std::path::{Path, PathBuf};

use windows_registry::{CLASSES_ROOT, CURRENT_USER, Key, Value};

/// Where the registration and nudl's state live, under `HKCU`.
#[derive(Clone, Debug)]
pub(crate) struct Places {
    /// The user's classes: `Software\Classes`.
    pub(crate) classes: String,
    /// The scheme: `bambustudio`.
    pub(crate) scheme: String,
    /// nudl's own key: whether the option is on, and what it replaced.
    pub(crate) state: String,
    /// Windows' per-scheme default app choice (`<this>\<scheme>\UserChoice`,
    /// `ProgId`), which outranks the classes key; only ever read.
    pub(crate) associations: String,
    /// Fall back on the merged `HKEY_CLASSES_ROOT` view to tell who gets the
    /// links when the user has no key (off in tests).
    pub(crate) machine: bool,
}

impl Places {
    /// The real ones.
    pub(crate) fn real() -> Self {
        Self {
            classes: r"Software\Classes".into(),
            scheme: "bambustudio".into(),
            state: r"Software\nudl\MakerWorldLinks".into(),
            associations: r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations".into(),
            machine: true,
        }
    }

    fn key(&self) -> String {
        format!(r"{}\{}", self.classes, self.scheme)
    }

    fn command(&self) -> String {
        format!(r"{}\shell\open\command", self.key())
    }

    fn saved(&self) -> String {
        format!(r"{}\Saved", self.state)
    }
}

/// Who gets the links now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Owner {
    /// This nudl.
    ThisNudl,
    /// Another copy of nudl (an older install, a portable copy).
    OtherNudl(PathBuf),
    /// Bambu Studio.
    Bambu,
    /// Another app (OrcaSlicer…): its exe.
    Other(PathBuf),
    /// Nobody.
    Nobody,
}

/// The exe a `shell\open\command` runs: its first token, quoted or not.
pub(crate) fn command_exe(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let exe = if let Some(rest) = command.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        command.split_whitespace().next()?
    };
    (!exe.is_empty()).then(|| PathBuf::from(exe))
}

/// Whether `exe` is a nudl app (`nudl-gui.exe`).
fn is_nudl(exe: &Path) -> bool {
    exe.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("nudl-gui.exe"))
}

fn same_file(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    norm(a) == norm(b) || a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

/// The command the user's own key runs, if it has one.
fn user_command(places: &Places) -> Option<String> {
    CURRENT_USER.open(places.command()).ok()?.get_string("").ok()
}

/// The command of a ProgId (or a scheme's own key): the user's classes,
/// then the machine's.
fn class_command(places: &Places, class: &str) -> Option<String> {
    CURRENT_USER
        .open(format!(r"{}\{class}\shell\open\command", places.classes))
        .ok()
        .and_then(|k| k.get_string("").ok())
        .or_else(|| {
            places
                .machine
                .then(|| CLASSES_ROOT.open(format!(r"{class}\shell\open\command")).ok()?.get_string("").ok())
                .flatten()
        })
}

/// The command Windows' default app choice for the scheme runs, if the user
/// made one (Settings > Default apps; a browser's "always open"): read only.
fn user_choice_command(places: &Places) -> Option<String> {
    let prog_id = CURRENT_USER
        .open(format!(r"{}\{}\UserChoice", places.associations, places.scheme))
        .ok()?
        .get_string("ProgId")
        .ok()
        .filter(|p| !p.trim().is_empty())?;
    class_command(places, &prog_id)
}

/// Who gets the links now: Windows' default app choice for the scheme
/// first (it outranks the classes key), then the user's key, then the
/// machine's.
pub(crate) fn owner(places: &Places, this_exe: &Path) -> Owner {
    let command = user_choice_command(places).or_else(|| class_command(places, &places.scheme));
    owner_of(command.as_deref(), this_exe)
}

/// What the user's own key (the one nudl writes) runs, whatever outranks it.
pub(crate) fn registered(places: &Places, this_exe: &Path) -> Owner {
    owner_of(user_command(places).as_deref(), this_exe)
}

fn owner_of(command: Option<&str>, this_exe: &Path) -> Owner {
    let Some(exe) = command.and_then(command_exe) else { return Owner::Nobody };
    if is_nudl(&exe) {
        if same_file(&exe, this_exe) { Owner::ThisNudl } else { Owner::OtherNudl(exe) }
    } else if exe.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("bambu-studio.exe")) {
        Owner::Bambu
    } else {
        Owner::Other(exe)
    }
}

/// Whether the option is on (nudl's state key says so).
pub(crate) fn enabled(places: &Places) -> bool {
    CURRENT_USER.open(&places.state).and_then(|k| k.get_u32("Enabled")).is_ok_and(|v| v == 1)
}

/// Turns the option on: the user's `bambustudio` key runs `exe` with the
/// link. Another app's key there is saved first (once).
///
/// # Errors
///
/// When the registry refuses a write.
pub(crate) fn enable(places: &Places, exe: &Path) -> windows_registry::Result<()> {
    let key = places.key();
    let had = user_command(places).or_else(|| CURRENT_USER.open(&key).ok().map(|_| String::new()));
    let theirs = had.as_deref().is_some_and(|c| !command_exe(c).is_some_and(|e| is_nudl(&e)));
    if theirs && CURRENT_USER.open(places.saved()).is_err() {
        let from = CURRENT_USER.open(&key)?;
        copy_tree(&from, &CURRENT_USER.create(places.saved())?)?;
    }
    if CURRENT_USER.open(&key).is_ok() {
        CURRENT_USER.remove_tree(&key)?;
    }
    // Bambu's shape, with the marker before the link.
    let root = CURRENT_USER.create(&key)?;
    root.set_string("URL Protocol", "")?;
    CURRENT_USER.create(places.command())?.set_string("", command_for(exe))?;
    CURRENT_USER.create(&places.state)?.set_u32("Enabled", 1)
}

/// The command nudl registers: `"<exe>" --makerworld-link "%1"`. The marker
/// makes the app take exactly one link and nothing else (`parse_args`), so a
/// link holding quotes cannot add options. Older nudl wrote `"<exe>" "%1"`;
/// both are nudl's (their exe is `nudl-gui.exe`).
pub(crate) fn command_for(exe: &Path) -> String {
    format!("\"{}\" {} \"%1\"", exe.display(), super::MARKER)
}

/// Turns the option off for `exe`: the key goes while it runs `exe` or a
/// nudl that is gone, and what it replaced comes back. Another nudl that
/// still exists (an install, a portable copy) keeps the links and its
/// setting: this copy changes nothing.
///
/// # Errors
///
/// When the registry refuses a write.
pub(crate) fn disable(places: &Places, exe: &Path) -> windows_registry::Result<()> {
    let key = places.key();
    if let Some(registered) = user_command(places).as_deref().and_then(command_exe).filter(|e| is_nudl(e)) {
        if !same_file(&registered, exe) && registered.exists() {
            return Ok(());
        }
        CURRENT_USER.remove_tree(&key)?;
    }
    if let Ok(saved) = CURRENT_USER.open(places.saved()) {
        // Only into an empty place: an app that took the links since keeps them.
        if CURRENT_USER.open(&key).is_err() {
            copy_tree(&saved, &CURRENT_USER.create(&key)?)?;
        }
        drop(saved);
        CURRENT_USER.remove_tree(places.saved())?;
    }
    if CURRENT_USER.open(&places.state).is_ok() {
        CURRENT_USER.remove_tree(&places.state)?;
    }
    // `Software\nudl` with nothing else in it goes too.
    if let Some((parent, _)) = places.state.rsplit_once('\\')
        && let Ok(key) = CURRENT_USER.open(parent)
        && key.keys()?.next().is_none()
        && key.values()?.next().is_none()
    {
        drop(key);
        CURRENT_USER.remove_tree(parent)?;
    }
    Ok(())
}

/// On start, with the option on: the registration follows this exe when
/// the nudl it runs is gone (moved by an update, a reinstall elsewhere) or
/// the key went. Another nudl that still exists (an install, a portable
/// copy, a dev build) keeps the links: the last copy started does not take
/// them. When another app took the links since, it keeps them and the
/// option is off. This exe's own key from an older nudl (`"<exe>" "%1"`,
/// without `--makerworld-link`) is written again in today's form. What
/// happened, for the log.
///
/// # Errors
///
/// When the registry refuses a write.
pub(crate) fn refresh(places: &Places, exe: &Path) -> windows_registry::Result<&'static str> {
    if !enabled(places) {
        return Ok("off");
    }
    match registered(places, exe) {
        Owner::ThisNudl if user_command(places).as_deref() != Some(command_for(exe).as_str()) => {
            enable(places, exe).map(|()| "rewritten with --makerworld-link")
        }
        Owner::ThisNudl => Ok("current"),
        Owner::OtherNudl(other) if other.exists() => Ok("another copy of nudl has them"),
        Owner::OtherNudl(_) | Owner::Nobody => enable(places, exe).map(|()| "pointed here"),
        Owner::Bambu | Owner::Other(_) => {
            // Another app's key now: keep it, and forget what nudl saved
            // (it is older than what the user chose since).
            if CURRENT_USER.open(&places.state).is_ok() {
                CURRENT_USER.remove_tree(&places.state)?;
            }
            Ok("taken by another app: option off")
        }
    }
}

/// Copies `from`'s values and subkeys into `to`.
fn copy_tree(from: &Key, to: &Key) -> windows_registry::Result<()> {
    for (name, value) in from.values()? {
        let value: Value = value;
        to.set_value(&name, &value)?;
    }
    for name in from.keys()? {
        copy_tree(&from.open(&name)?, &to.create(&name)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A place of the test's own, `HKCU\Software\nudl-test-<pid>-<name>`
    /// (no shared parent), deleted after.
    struct Sandbox(Places, String);

    impl Sandbox {
        fn new(name: &str) -> Self {
            let root = format!(r"Software\nudl-test-{}-{name}", std::process::id());
            let _ = CURRENT_USER.remove_tree(&root);
            Self(
                Places {
                    classes: format!(r"{root}\Classes"),
                    scheme: "bambustudio-test".into(),
                    state: format!(r"{root}\State"),
                    associations: format!(r"{root}\UrlAssociations"),
                    machine: false,
                },
                root,
            )
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = CURRENT_USER.remove_tree(&self.1);
        }
    }

    fn exe(path: &str) -> PathBuf {
        PathBuf::from(path)
    }

    #[test]
    fn on_and_off_with_nothing_before() {
        let s = Sandbox::new("plain");
        let p = &s.0;
        let me = exe(r"C:\Apps\nudl\nudl-gui.exe");
        assert_eq!(owner(p, &me), Owner::Nobody);
        enable(p, &me).unwrap();
        assert!(enabled(p));
        assert_eq!(owner(p, &me), Owner::ThisNudl);
        let key = CURRENT_USER.open(p.key()).unwrap();
        assert_eq!(key.get_string("URL Protocol").unwrap(), "");
        assert_eq!(user_command(p).unwrap(), r#""C:\Apps\nudl\nudl-gui.exe" --makerworld-link "%1""#);
        disable(p, &me).unwrap();
        assert!(!enabled(p));
        assert!(CURRENT_USER.open(p.key()).is_err());
        assert_eq!(owner(p, &me), Owner::Nobody);
    }

    #[test]
    fn another_apps_user_key_is_saved_and_restored() {
        let s = Sandbox::new("saved");
        let p = &s.0;
        // OrcaSlicer's (or Bambu's) own HKCU registration, with an extra value.
        let theirs = CURRENT_USER.create(p.key()).unwrap();
        theirs.set_string("URL Protocol", "").unwrap();
        theirs.set_string("", "URL:Bambu Studio").unwrap();
        CURRENT_USER.create(p.command()).unwrap().set_string("", r#""C:\Program Files\Bambu Studio\bambu-studio.exe" "%1""#).unwrap();
        CURRENT_USER.create(format!(r"{}\DefaultIcon", p.key())).unwrap().set_string("", "bambu.ico").unwrap();
        drop(theirs);
        let me = exe(r"C:\Apps\nudl\nudl-gui.exe");
        assert_eq!(owner(p, &me), Owner::Bambu);

        enable(p, &me).unwrap();
        assert_eq!(owner(p, &me), Owner::ThisNudl);
        // nudl's key is Bambu's shape alone.
        assert!(CURRENT_USER.open(format!(r"{}\DefaultIcon", p.key())).is_err());
        // Enabling again (an update) does not save nudl's own key over theirs.
        enable(p, &exe(r"D:\nudl2\nudl-gui.exe")).unwrap();

        disable(p, &me).unwrap();
        assert_eq!(owner(p, &me), Owner::Bambu);
        let back = CURRENT_USER.open(p.key()).unwrap();
        assert_eq!(back.get_string("").unwrap(), "URL:Bambu Studio");
        assert_eq!(back.get_string("URL Protocol").unwrap(), "");
        assert_eq!(CURRENT_USER.open(format!(r"{}\DefaultIcon", p.key())).unwrap().get_string("").unwrap(), "bambu.ico");
        assert!(CURRENT_USER.open(&p.state).is_err());
    }

    #[test]
    fn off_leaves_a_key_another_app_wrote_since() {
        let s = Sandbox::new("since");
        let p = &s.0;
        let me = exe(r"C:\Apps\nudl\nudl-gui.exe");
        enable(p, &me).unwrap();
        CURRENT_USER.create(p.command()).unwrap().set_string("", r#""C:\Orca\orca-slicer.exe" "%1""#).unwrap();
        assert_eq!(owner(p, &me), Owner::Other(exe(r"C:\Orca\orca-slicer.exe")));
        disable(p, &me).unwrap();
        assert_eq!(owner(p, &me), Owner::Other(exe(r"C:\Orca\orca-slicer.exe")));
    }

    /// A `nudl-gui.exe` that exists, in a temp folder of its own.
    struct RealExe(PathBuf);

    impl RealExe {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("nudl-reg-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let exe = dir.join("nudl-gui.exe");
            std::fs::write(&exe, b"MZ").unwrap();
            Self(exe)
        }
    }

    impl Drop for RealExe {
        fn drop(&mut self) {
            if let Some(dir) = self.0.parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    #[test]
    fn another_nudl_that_exists_keeps_the_links() {
        let s = Sandbox::new("other");
        let p = &s.0;
        // The installed nudl has the links; a portable copy or a dev build starts.
        let installed = RealExe::new("installed");
        let portable = exe(r"C:\Users\me\Downloads\nudl\nudl-gui.exe");
        enable(p, &installed.0).unwrap();
        assert_eq!(refresh(p, &portable).unwrap(), "another copy of nudl has them");
        assert_eq!(owner(p, &portable), Owner::OtherNudl(installed.0.clone()));
        // Its "off" (the CLI, an uninstaller of another copy) changes nothing.
        disable(p, &portable).unwrap();
        assert!(enabled(p));
        assert_eq!(owner(p, &installed.0), Owner::ThisNudl);
        // The installed copy's own "off" does.
        disable(p, &installed.0).unwrap();
        assert!(!enabled(p));
        assert_eq!(owner(p, &installed.0), Owner::Nobody);
    }

    #[test]
    fn refresh_follows_the_exe() {
        let s = Sandbox::new("refresh");
        let p = &s.0;
        // The nudl the key runs still exists: it keeps the links.
        let kept = RealExe::new("kept");
        let new = exe(r"C:\New\nudl-gui.exe");
        assert_eq!(refresh(p, &new).unwrap(), "off");
        enable(p, &kept.0).unwrap();
        assert_eq!(refresh(p, &new).unwrap(), "another copy of nudl has them");
        assert_eq!(owner(p, &new), Owner::OtherNudl(kept.0.clone()));
        // Gone (an update moved it): the links follow this exe.
        let old = exe(r"C:\Old\nudl-gui.exe");
        enable(p, &old).unwrap();
        assert_eq!(owner(p, &new), Owner::OtherNudl(old.clone()));
        assert_eq!(refresh(p, &new).unwrap(), "pointed here");
        assert_eq!(owner(p, &new), Owner::ThisNudl);
        assert_eq!(refresh(p, &new).unwrap(), "current");
        // The key deleted by hand: written again.
        CURRENT_USER.remove_tree(p.key()).unwrap();
        assert_eq!(refresh(p, &new).unwrap(), "pointed here");
        // Another app took it: it keeps it, the option goes off.
        CURRENT_USER.create(p.command()).unwrap().set_string("", r#""C:\Orca\orca-slicer.exe" "%1""#).unwrap();
        assert_eq!(refresh(p, &new).unwrap(), "taken by another app: option off");
        assert!(!enabled(p));
        assert_eq!(owner(p, &new), Owner::Other(exe(r"C:\Orca\orca-slicer.exe")));
    }

    #[test]
    fn windows_default_app_choice_comes_first() {
        let s = Sandbox::new("choice");
        let p = &s.0;
        let me = exe(r"C:\Apps\nudl\nudl-gui.exe");
        enable(p, &me).unwrap();
        // The user picked OrcaSlicer for the scheme in Windows' Default apps.
        CURRENT_USER
            .create(format!(r"{}\Orca.Link\shell\open\command", p.classes))
            .unwrap()
            .set_string("", r#""C:\Orca\orca-slicer.exe" "%1""#)
            .unwrap();
        let choice = CURRENT_USER.create(format!(r"{}\{}\UserChoice", p.associations, p.scheme)).unwrap();
        choice.set_string("ProgId", "Orca.Link").unwrap();
        drop(choice);
        assert_eq!(owner(p, &me), Owner::Other(exe(r"C:\Orca\orca-slicer.exe")));
        // nudl's own key is still there, and the option stays on.
        assert_eq!(registered(p, &me), Owner::ThisNudl);
        assert_eq!(refresh(p, &me).unwrap(), "current");
        // A choice naming the scheme's own key follows it; an empty one is ignored.
        CURRENT_USER.create(format!(r"{}\{}\UserChoice", p.associations, p.scheme)).unwrap().set_string("ProgId", &p.scheme).unwrap();
        assert_eq!(owner(p, &me), Owner::ThisNudl);
        CURRENT_USER.create(format!(r"{}\{}\UserChoice", p.associations, p.scheme)).unwrap().set_string("ProgId", "").unwrap();
        assert_eq!(owner(p, &me), Owner::ThisNudl);
        // The choice is only read: off leaves it.
        disable(p, &me).unwrap();
        assert!(CURRENT_USER.open(format!(r"{}\{}\UserChoice", p.associations, p.scheme)).is_ok());
    }

    #[test]
    fn commands() {
        assert_eq!(command_exe(r#""C:\Program Files\Bambu Studio\bambu-studio.exe"  "%1""#), Some(exe(r"C:\Program Files\Bambu Studio\bambu-studio.exe")));
        assert_eq!(command_exe(r"C:\x\nudl-gui.exe %1"), Some(exe(r"C:\x\nudl-gui.exe")));
        assert_eq!(command_exe("  "), None);
        // Both of nudl's forms name nudl-gui.exe.
        let me = exe(r"C:\Apps\nudl\nudl-gui.exe");
        assert_eq!(command_for(&me), r#""C:\Apps\nudl\nudl-gui.exe" --makerworld-link "%1""#);
        assert_eq!(command_exe(&command_for(&me)), Some(me.clone()));
        assert_eq!(command_exe(r#""C:\Apps\nudl\nudl-gui.exe" "%1""#), Some(me));
    }

    #[test]
    fn an_older_registration_is_written_again_with_the_marker() {
        let s = Sandbox::new("marker");
        let p = &s.0;
        let me = exe(r"C:\Apps\nudl\nudl-gui.exe");
        enable(p, &me).unwrap();
        // What nudl before the marker wrote.
        CURRENT_USER.create(p.command()).unwrap().set_string("", r#""C:\Apps\nudl\nudl-gui.exe" "%1""#).unwrap();
        assert_eq!(registered(p, &me), Owner::ThisNudl);
        assert_eq!(refresh(p, &me).unwrap(), "rewritten with --makerworld-link");
        assert_eq!(user_command(p).unwrap(), command_for(&me));
        assert_eq!(refresh(p, &me).unwrap(), "current");
        // "off" knows the old form as nudl's too.
        CURRENT_USER.create(p.command()).unwrap().set_string("", r#""C:\Apps\nudl\nudl-gui.exe" "%1""#).unwrap();
        disable(p, &me).unwrap();
        assert!(CURRENT_USER.open(p.key()).is_err());
    }
}
