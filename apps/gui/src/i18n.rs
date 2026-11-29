//! The interface's language. The texts are written in English; a
//! translation is a gettext file, `translations/<lang>/LC_MESSAGES/nudl-gui.po`
//! (kept in step by `scripts/translations.py`). Slint bundles it for the
//! `@tr()` texts of `ui/strings.slint`, and [`tr`] reads the same file for the
//! texts made in Rust. English is the default whatever the system's locale;
//! the choice (top bar menu, the phone's Profiles tab) is kept in
//! `language.json` of the app's folder.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use slint::ComponentHandle as _;

use crate::ui::{Language, MainWindow};

/// Code, name shown in the picker, its `.po` (empty for English, the source).
const LANGUAGES: &[(&str, &str, &str)] = &[
    ("en", "English", ""),
    ("es", "Español", include_str!("../translations/es/LC_MESSAGES/nudl-gui.po")),
];

/// Index into [`LANGUAGES`].
static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// `msgid -> msgstr` per language, parsed on first use.
static CATALOGS: OnceLock<Vec<HashMap<String, String>>> = OnceLock::new();

thread_local! {
    /// Called after the language changes, to redo texts Rust put in the window.
    static ON_CHANGE: std::cell::RefCell<Vec<Box<dyn Fn()>>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn catalogs() -> &'static [HashMap<String, String>] {
    CATALOGS.get_or_init(|| LANGUAGES.iter().map(|(_, _, po)| parse_po(po)).collect())
}

/// `text` in the current language (itself in English, or while untranslated).
pub(crate) fn tr(text: &'static str) -> &'static str {
    let i = CURRENT.load(Ordering::Relaxed);
    if i == 0 {
        return text;
    }
    catalogs()[i].get(text).map_or(text, String::as_str)
}

/// `text` with each `{}` replaced by the next value.
pub(crate) fn fill(text: &str, values: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    let mut values = values.iter();
    while let Some(at) = rest.find("{}") {
        out.push_str(&rest[..at]);
        match values.next() {
            Some(v) => out.push_str(&v.to_string()),
            None => out.push_str("{}"),
        }
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

fn file() -> Option<std::path::PathBuf> {
    crate::platform::data_dir().map(|d| d.join("language.json"))
}

fn saved() -> Option<String> {
    let text = std::fs::read_to_string(file()?).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v["language"].as_str().map(str::to_owned)
}

fn save(code: &str) {
    let Some(path) = file() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, serde_json::json!({ "language": code }).to_string());
}

/// Picks the language: `forced` (`--lang`), else the one saved, else
/// English. Call it right after the window is made, before any text is read.
pub(crate) fn install(ui: &MainWindow, forced: Option<&str>) {
    let code = forced.map(str::to_owned).or_else(saved).unwrap_or_default();
    let index = LANGUAGES.iter().position(|(c, _, _)| *c == code).unwrap_or(0);
    apply(index);
    let g = ui.global::<Language>();
    let names: Vec<slint::SharedString> = LANGUAGES.iter().map(|(_, name, _)| (*name).into()).collect();
    g.set_names(std::rc::Rc::new(slint::VecModel::from(names)).into());
    g.set_current(i32::try_from(index).unwrap_or(0));
    let weak = ui.as_weak();
    g.on_picked(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let i = usize::try_from(i).unwrap_or(0).min(LANGUAGES.len() - 1);
        if i == CURRENT.load(Ordering::Relaxed) {
            return;
        }
        apply(i);
        save(LANGUAGES[i].0);
        ui.global::<Language>().set_current(i32::try_from(i).unwrap_or(0));
        ON_CHANGE.with(|hooks| hooks.borrow().iter().for_each(|f| f()));
    });
}

/// Runs `f` after each change of language (on the UI thread).
pub(crate) fn on_change(f: impl Fn() + 'static) {
    ON_CHANGE.with(|hooks| hooks.borrow_mut().push(Box::new(f)));
}

fn apply(index: usize) {
    CURRENT.store(index, Ordering::Relaxed);
    if let Err(e) = slint::select_bundled_translation(LANGUAGES[index].0) {
        eprintln!("[nudl-gui] language {}: {e:?}", LANGUAGES[index].0);
    }
}

/// The `msgid`/`msgstr` pairs of a `.po` (no plurals or contexts: nudl
/// uses neither), untranslated entries left out.
fn parse_po(po: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let (mut id, mut text) = (None::<String>, None::<String>);
    let mut field = 0; // 1: msgid, 2: msgstr
    let mut flush = |id: &mut Option<String>, text: &mut Option<String>| {
        if let (Some(i), Some(t)) = (id.take(), text.take())
            && !i.is_empty()
            && !t.is_empty()
        {
            map.insert(i, t);
        }
    };
    for line in po.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("msgid ") {
            flush(&mut id, &mut text);
            id = Some(unquote(rest));
            field = 1;
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            text = Some(unquote(rest));
            field = 2;
        } else if line.starts_with('"') {
            let target = if field == 1 { &mut id } else { &mut text };
            if let Some(t) = target {
                t.push_str(&unquote(line));
            }
        } else if line.is_empty() {
            flush(&mut id, &mut text);
            field = 0;
        }
    }
    flush(&mut id, &mut text);
    map
}

/// A `.po` string's content, as the source wrote it: the same escapes as in
/// Rust and Slint literals, so `\"` and `\\` are undone here.
fn unquote(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(s);
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_replaces_in_order() {
        assert_eq!(fill("{} of {}", &[&3, &"ten"]), "3 of ten");
        assert_eq!(fill("{} and {}", &[&1]), "1 and {}");
    }

    #[test]
    fn po_reads_escapes_and_continuations() {
        let po = "msgid \"\"\nmsgstr \"Language: es\\n\"\n\n#: x\nmsgid \"Say \\\"hi\\\"\"\nmsgstr \"\"\n\"Decí \\\"hola\\\"\"\n\nmsgid \"Untranslated\"\nmsgstr \"\"\n";
        let map = parse_po(po);
        assert_eq!(map.get("Say \"hi\"").map(String::as_str), Some("Decí \"hola\""));
        assert!(!map.contains_key("Untranslated"));
        assert_eq!(map.len(), 1);
    }

    /// Every `tr("...")` in the Rust sources and `@tr("...")` in the Slint
    /// files has a translation in each `.po`, with the same `{}`s.
    #[test]
    fn every_text_is_translated() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut texts = Vec::new();
        let mut files = Vec::new();
        collect(&root.join("src"), "rs", &mut files);
        collect(&root.join("ui"), "slint", &mut files);
        for path in files {
            let source = std::fs::read_to_string(&path).unwrap();
            let marker = if path.extension().is_some_and(|e| e == "rs") { "tr(\"" } else { "@tr(\"" };
            let mut rest = source.as_str();
            while let Some(at) = rest.find(marker) {
                let before = rest[..at].chars().next_back();
                rest = &rest[at + marker.len()..];
                if marker == "tr(\"" && before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '@') {
                    continue;
                }
                let end = literal_end(rest);
                texts.push(unquote(&format!("\"{}\"", &rest[..end])));
            }
        }
        assert!(texts.len() > 300, "found only {} texts", texts.len());
        for (code, _, po) in &LANGUAGES[1..] {
            let map = parse_po(po);
            for t in &texts {
                let Some(done) = map.get(t) else {
                    panic!("{code}: no translation for {t:?} (python -I scripts/translations.py)");
                };
                assert_eq!(t.matches("{}").count(), done.matches("{}").count(), "{code}: the {{}}s of {t:?}");
            }
        }
    }

    fn collect(dir: &std::path::Path, ext: &str, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n != "kit") {
                    collect(&p, ext, out);
                }
            } else if p.extension().is_some_and(|x| x == ext) && p.file_name().is_some_and(|n| n != "i18n.rs") {
                out.push(p);
            }
        }
    }

    /// Where the string literal that `s` starts inside ends (its closing quote).
    fn literal_end(s: &str) -> usize {
        let mut escaped = false;
        for (i, c) in s.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => return i,
                _ => {}
            }
        }
        s.len()
    }
}
