//! Names in any script. The UI's own font (Noto Sans) has Latin, Greek and
//! Cyrillic; any other character comes from the system's fallback for its
//! script. Without a language to go by, Windows falls back to a Japanese
//! font for Han, which lacks the simplified Chinese characters: a file named
//! `obj_14_短轴` showed `短` and a box. Han goes to a Chinese font first
//! (simplified Chinese fonts carry the traditional and Japanese characters
//! too), then whatever the system had; nothing is bundled or read ahead.

use slint::fontique_011::fontique;

/// The fonts Han characters try first, the first one installed taking them.
#[cfg(windows)]
const HAN: &[&str] = &["Microsoft YaHei UI", "Microsoft YaHei", "Microsoft JhengHei UI", "SimSun"];
#[cfg(target_os = "android")]
const HAN: &[&str] = &["Noto Sans CJK SC", "Noto Sans SC", "Noto Sans CJK JP"];
#[cfg(not(any(windows, target_os = "android")))]
const HAN: &[&str] = &["Noto Sans CJK SC", "Source Han Sans SC", "WenQuanYi Micro Hei", "PingFang SC"];

/// Puts a Chinese font first in the fallback for Han (and Bopomofo).
/// Called once the platform is set, before the window shows; returns the
/// font chosen.
pub(crate) fn prefer_chinese_for_han() -> Option<String> {
    let mut collection = slint::fontique_011::shared_collection();
    let (name, first) = HAN.iter().find_map(|n| Some((*n, collection.family_id(n)?)))?;
    for tag in [*b"Hani", *b"Bopo"] {
        let key = || fontique::FallbackKey::new(fontique::Script::from_bytes(tag), None);
        let rest: Vec<fontique::FamilyId> = collection.fallback_families(key()).filter(|&f| f != first).collect();
        collection.set_fallbacks(key(), std::iter::once(first).chain(rest));
    }
    Some(name.to_owned())
}
