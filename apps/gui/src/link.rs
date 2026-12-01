//! MakerWorld's "Open in Bambu Studio" button: the link it starts, what it
//! names and whether nudl downloads it without asking (Bambu Studio's rules,
//! `GUI_App.cpp`: `on_init_inner`'s `bambustudio://open`, `MacOpenURL`,
//! `sanitize_download_url`; `Plater::import_model_id`).
//!
//! - Windows: `bambustudio://open?file=<URL-encoded download URL>`, the whole
//!   link decoded, then what follows `file=`.
//! - macOS: `bambustudioopen://<URL-encoded download URL>` (taken too).
//! - Trusted: MakerWorld's own hosts and the clouds its files sit on
//!   ([`TRUSTED_DOMAINS`]); anything else is asked first ("This file is not
//!   from a trusted site"). Bambu tests the start of the whole URL
//!   (`https://makerworld…`, `https://public-cdn.bblmw.com`) or a substring
//!   for the clouds; nudl tests whole domain names against the URL's host, so
//!   `https://evil.example/?x=amazonaws.com`, `https://makerworld@evil.example/`,
//!   `makerworld.evil.example` and `makerworldfree.com` are not trusted. Any
//!   bucket on `amazonaws.com` / `aliyuncs.com` is, as in Bambu. Each
//!   redirect is checked again, never down to http (`fetch::next_hop`).
//! - The download URL may carry `&name=<file name>` (what Bambu saves it as);
//!   else the server's `Content-Disposition`, else the URL's last path part.
//!
//! The download and the open are `app/link.rs`; taking the links over from
//! Bambu Studio on Windows is [`registry`].

pub(crate) mod fetch;
#[cfg(windows)]
pub(crate) mod registry;

/// The biggest file a link downloads (Bambu: "The maximum size of a 3mf file
/// is 500mb").
pub(crate) const MAX_BYTES: u64 = 500 * 1024 * 1024;

/// What a link asks to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Link {
    /// The file's http(s) URL, without Bambu's `&name=`.
    pub(crate) url: String,
    /// The file name the link gives (`&name=`), as it came.
    pub(crate) name: Option<String>,
    /// From a host Bambu trusts: downloaded without asking.
    pub(crate) trusted: bool,
}

/// Why a link cannot be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkError {
    /// No `file=` (Windows) or nothing after the scheme (macOS).
    NoFile,
    /// The file is not an http(s) address.
    NotWeb(String),
}

/// The settings menu's "Open MakerWorld links in nudl" (desktop Windows):
/// its state is the registry's, and under it who gets the links now.
#[cfg(windows)]
pub(crate) fn install(ui: &crate::ui::MainWindow, phone: bool) {
    use slint::ComponentHandle as _;
    let g = ui.global::<crate::ui::MakerWorld>();
    g.set_available(!phone);
    if phone {
        return;
    }
    show_owner(ui);
    let weak = ui.as_weak();
    g.on_toggled(move |on| {
        let places = registry::Places::real();
        let done = match std::env::current_exe() {
            Ok(exe) if on => registry::enable(&places, &exe).map_err(|e| e.to_string()),
            Ok(exe) => registry::disable(&places, &exe).map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        eprintln!("[nudl-gui] MakerWorld links {}: {done:?}", if on { "on" } else { "off" });
        if let Err(e) = done {
            crate::app::notify_global(crate::notices::Level::Error, &crate::i18n::fill(crate::i18n::tr("Could not change which app opens MakerWorld links: {}"), &[&e]));
        }
        if let Some(ui) = weak.upgrade() {
            show_owner(&ui);
        }
    });
}

/// The switch and the line under it, from the registry.
#[cfg(windows)]
fn show_owner(ui: &crate::ui::MainWindow) {
    use crate::i18n::{fill, tr};
    use registry::Owner;
    use slint::ComponentHandle as _;
    let exe = std::env::current_exe().unwrap_or_default();
    let places = registry::Places::real();
    // The switch: nudl's own key runs this exe. The line: who really gets
    // them (Windows' default app choice outranks that key).
    let mine = registry::registered(&places, &exe) == Owner::ThisNudl;
    let owner = registry::owner(&places, &exe);
    let name = match &owner {
        Owner::ThisNudl => "nudl".to_owned(),
        Owner::OtherNudl(path) => fill(tr("another copy of nudl ({})"), &[&path.display()]),
        Owner::Bambu => "Bambu Studio".to_owned(),
        Owner::Other(path) => path.file_stem().map_or_else(|| path.display().to_string(), |s| s.to_string_lossy().into_owned()),
        Owner::Nobody => tr("no app").to_owned(),
    };
    let g = ui.global::<crate::ui::MakerWorld>();
    g.set_on(mine);
    let line = if mine && owner != Owner::ThisNudl {
        fill(tr("MakerWorld links open in: {} (the app chosen for them in Windows' Default apps comes first)"), &[&name])
    } else {
        fill(tr("MakerWorld links open in: {}"), &[&name])
    };
    g.set_owner(line.into());
}

/// What the registered command puts before the link: `"nudl-gui.exe"
/// --makerworld-link "%1"` (`registry.rs`); `parse_args` then takes exactly
/// that and nothing else. The phone has no command line (its links come
/// through Java).
#[cfg(any(test, not(target_os = "android")))]
pub(crate) const MARKER: &str = "--makerworld-link";

/// Whether a command-line argument starts with a URL scheme
/// (`^[A-Za-z][A-Za-z0-9+.-]+:`, any case): `bambustudio://…`, but also
/// `bambustudio:x` or `BambuStudioOpen:/x`, which Windows hands to the
/// handler as well. A drive letter (`C:\…`) has one letter only, so it is a
/// path. Such an argument is never a file.
#[cfg(any(test, not(target_os = "android")))]
pub(crate) fn has_url_scheme(arg: &str) -> bool {
    let Some((scheme, _)) = arg.split_once(':') else { return false };
    let mut chars = scheme.chars();
    scheme.len() >= 2
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

/// The file a link asks to open.
///
/// # Errors
///
/// When it names no file, or not a web address.
pub(crate) fn parse(arg: &str) -> Result<Link, LinkError> {
    let candidates: Vec<String> = if starts_with_ignore_case(arg, "bambustudioopen://") {
        // macOS: the rest is the encoded URL.
        let rest = &arg["bambustudioopen://".len()..];
        vec![url_decode(rest)]
    } else {
        // Windows: the whole link decoded, split at each `file=`; what came
        // before the first one is not a file.
        let decoded = url_decode(arg);
        decoded.split("file=").skip(1).map(str::to_owned).collect()
    };
    // Bambu keeps the last one it accepts (in practice there is one).
    let Some(raw) = candidates.into_iter().rev().find(|c| !c.is_empty()) else {
        return Err(LinkError::NoFile);
    };
    let url = sanitize_download_url(&raw);
    let (url, name) = match url.find("&name=") {
        // Decoded once more: MakerWorld encodes the name inside the encoded URL.
        Some(at) => (url[..at].to_owned(), Some(url_decode(&url[at + "&name=".len()..])).filter(|n| !n.is_empty())),
        None => (url, None),
    };
    if !(starts_with_ignore_case(&url, "http://") || starts_with_ignore_case(&url, "https://")) || host(&url).is_none() {
        return Err(LinkError::NotWeb(url));
    }
    let trusted = is_trusted(&url);
    Ok(Link { url, name, trusted })
}

/// `curl_easy_unescape`, as Bambu's `Http::url_decode`: each `%XX` is its
/// byte, nothing else changes (a `+` stays).
pub(crate) fn url_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(h), Some(l)) = (bytes.get(i + 1).and_then(|b| hex(*b)), bytes.get(i + 2).and_then(|b| hex(*b)))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Bambu's `sanitize_download_url`: removes every match of
/// `\.\.[\/\\]|\.\.[\/\\][\/\\]|\.\/[\/\\]|\.[\/\\]`, left to right, the
/// first alternative that matches winning (ECMAScript's alternation).
pub(crate) fn sanitize_download_url(url: &str) -> String {
    let sep = |c: Option<&u8>| matches!(c, Some(b'/' | b'\\'));
    let b = url.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let cut = if b[i] != b'.' {
            0
        } else if b.get(i + 1) == Some(&b'.') && sep(b.get(i + 2)) {
            // `..` + separator (the longer `..//` is never reached).
            3
        } else if b.get(i + 1) == Some(&b'/') && sep(b.get(i + 2)) {
            3
        } else if sep(b.get(i + 1)) {
            2
        } else {
            0
        };
        if cut == 0 {
            out.push(b[i]);
            i += 1;
        } else {
            i += cut;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A redirect's `Location` against the URL it came from (RFC 3986's forms
/// a server sends: absolute, `//host/…`, `/path`, `?query`, a relative
/// path); `None` when `base` is not absolute.
pub(crate) fn resolve(base: &str, location: &str) -> Option<String> {
    let (scheme, rest) = base.split_once("://")?;
    let has_scheme = location
        .split_once(':')
        .is_some_and(|(s, _)| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)));
    if has_scheme {
        return Some(location.to_owned());
    }
    if let Some(net) = location.strip_prefix("//") {
        return Some(format!("{scheme}://{net}"));
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let origin = format!("{scheme}://{}", &rest[..authority_end]);
    let path_and_more = &rest[authority_end..];
    let path = path_and_more.split(['?', '#']).next().unwrap_or("");
    Some(if location.starts_with('/') {
        format!("{origin}{location}")
    } else if location.starts_with('?') {
        format!("{origin}{path}{location}")
    } else if location.is_empty() || location.starts_with('#') {
        base.to_owned()
    } else {
        let dir = path.rfind('/').map_or("/", |at| &path[..=at]);
        format!("{origin}{dir}{location}")
    })
}

/// A URL's host, lower case, without user info or port.
pub(crate) fn host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#', '\\']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next()?
    } else {
        authority.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The domains whose hosts (the domain or any subdomain) are downloaded
/// without asking: MakerWorld's own (`makerworld.com`, `makerworld.com.cn`),
/// its CDN (`bblmw.com`: `public-cdn.`, `makerworld.`), and, as Bambu, the
/// clouds its files sit on, where any bucket is trusted.
pub(crate) const TRUSTED_DOMAINS: &[&str] = &["makerworld.com", "makerworld.com.cn", "bblmw.com", "amazonaws.com", "aliyuncs.com"];

/// Bambu's trusted sites, applied to the URL's host as whole domain names
/// ([`TRUSTED_DOMAINS`]): Bambu's `starts_with("https://makerworld")` would
/// trust `makerworld.evil.example` or `makerworldfree.com`.
pub(crate) fn is_trusted(url: &str) -> bool {
    let Some(host) = host(url) else { return false };
    let host = host.trim_end_matches('.');
    TRUSTED_DOMAINS
        .iter()
        .any(|domain| host == *domain || host.strip_suffix(domain).is_some_and(|sub| sub.ends_with('.')))
}

/// The name a download is saved under: the link's `&name=`, else the
/// server's `Content-Disposition`, else the URL's last path part; made safe
/// for a Windows or Android file name, ending in `.3mf` when it has no
/// model extension.
pub(crate) fn file_name(link: &Link, content_disposition: Option<&str>) -> String {
    let from_url = || {
        let path = link.url.split(['?', '#']).next().unwrap_or("");
        let path = path.split_once("://").map_or(path, |(_, p)| p);
        let last = path.split_once('/').map_or("", |(_, p)| p).rsplit('/').next().unwrap_or("");
        Some(url_decode(last)).filter(|n| !n.is_empty())
    };
    let raw = link
        .name
        .clone()
        .or_else(|| content_disposition.and_then(disposition_name))
        .or_else(from_url)
        .unwrap_or_default();
    let mut name = sanitize_file_name(&raw);
    let known = [".3mf", ".stl", ".obj", ".bread"];
    if !known.iter().any(|e| name.to_ascii_lowercase().ends_with(e)) {
        name.push_str(".3mf");
    }
    name
}

/// A header's bytes as text: UTF-8 when they are (what servers send and
/// browsers read), else ISO-8859-1 (HTTP's own charset).
pub(crate) fn header_text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap_or_else(|_| bytes.iter().map(|&b| char::from(b)).collect())
}

/// A header's `; key=value` parameters (RFC 6266 / 7230): keys in lower
/// case, values unquoted, a quoted-string's `\x` read as `x`, a `;` inside
/// quotes kept.
fn header_params(header: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut chars = header.chars().peekable();
    // The disposition type.
    while chars.next_if(|&c| c != ';').is_some() {}
    while chars.next().is_some() {
        let key: String = std::iter::from_fn(|| chars.next_if(|&c| c != '=' && c != ';')).collect();
        if chars.next_if_eq(&'=').is_none() {
            continue;
        }
        while chars.next_if(|&c| c == ' ' || c == '\t').is_some() {}
        let mut value = String::new();
        if chars.next_if_eq(&'"').is_some() {
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => value.extend(chars.next()),
                    c => value.push(c),
                }
            }
            while chars.next_if(|&c| c != ';').is_some() {}
        } else {
            value = std::iter::from_fn(|| chars.next_if(|&c| c != ';')).collect::<String>().trim().to_owned();
        }
        out.push((key.trim().to_ascii_lowercase(), value));
    }
    out
}

/// An RFC 5987 `ext-value` (`charset'language'pct-encoded`): UTF-8 or
/// ISO-8859-1, the charsets RFC 6266 asks for; `None` for another charset
/// or bytes that are not UTF-8.
fn ext_value(value: &str) -> Option<String> {
    let mut parts = value.splitn(3, '\'');
    let (charset, _language, encoded) = (parts.next()?, parts.next()?, parts.next()?);
    let raw = encoded.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%'
            && let (Some(h), Some(l)) = (raw.get(i + 1).and_then(|b| hex(*b)), raw.get(i + 2).and_then(|b| hex(*b)))
        {
            bytes.push(h << 4 | l);
            i += 3;
            continue;
        }
        bytes.push(raw[i]);
        i += 1;
    }
    if charset.eq_ignore_ascii_case("utf-8") {
        String::from_utf8(bytes).ok()
    } else if charset.eq_ignore_ascii_case("iso-8859-1") {
        Some(bytes.iter().map(|&b| char::from(b)).collect())
    } else {
        None
    }
}

/// The file name of a `Content-Disposition` header (RFC 6266): `filename*`
/// (RFC 5987, UTF-8 or ISO-8859-1) before the plain `filename`, whose
/// quoted-string may hold raw UTF-8, `;` and `\"`.
pub(crate) fn disposition_name(header: &str) -> Option<String> {
    let params = header_params(header);
    let extended = params.iter().filter(|(k, _)| k == "filename*").find_map(|(_, v)| ext_value(v)).filter(|n| !n.is_empty());
    extended.or_else(|| params.into_iter().find(|(k, v)| k == "filename" && !v.is_empty()).map(|(_, v)| v))
}

/// `name` as a file name: its last path part, without characters Windows
/// refuses, not a device name, at most 120 characters; "model" when
/// nothing is left.
pub(crate) fn sanitize_file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = last
        .chars()
        .map(|c| if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    let mut cleaned = cleaned.trim().trim_matches('.').trim().to_owned();
    if cleaned.chars().count() > 120 {
        // Keep the extension.
        let ext = cleaned.rfind('.').map(|at| cleaned[at..].to_owned()).filter(|e| e.len() <= 8).unwrap_or_default();
        let keep: String = cleaned.chars().take(120 - ext.chars().count()).collect();
        cleaned = format!("{keep}{ext}");
    }
    if is_device_name(&cleaned) {
        cleaned.insert(0, '_');
    }
    if cleaned.is_empty() || cleaned.starts_with('.') {
        cleaned.insert_str(0, "model");
    }
    cleaned
}

/// Whether Windows takes `name` for a device whatever its extension: the
/// part before the first dot, without the spaces and dots Windows drops at
/// its end (`CON .3mf`), is `CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`,
/// or `COM`/`LPT` and a digit or a superscript 1, 2 or 3.
pub(crate) fn is_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches([' ', '.']).to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        return true;
    }
    let chars: Vec<char> = stem.chars().collect();
    let prefix: String = chars.iter().take(3).collect();
    (prefix == "COM" || prefix == "LPT") && chars.len() == 4 && (chars[3].is_ascii_digit() || matches!(chars[3], '¹' | '²' | '³'))
}

/// The most a downloaded 3MF's entries may unpack to, as their sizes are
/// declared: the mesh reader's own ceiling for a whole package (4 GiB,
/// `nudl_zip::MAX_TOTAL`). MakerWorld's biggest projects (500 MB packed,
/// models deflating ~3-5x) stay under it.
pub(crate) const MAX_UNPACKED: u64 = nudl_zip::MAX_TOTAL;

/// What the entries of the ZIP at `path` declare they unpack to; `None`
/// when it is not a ZIP.
///
/// Only a guard against files whose declared sizes are honest (a plain
/// oversized project): the sizes are the file's own claims, and `zip`
/// does not hold Deflate output to them, so an entry can say 8 bytes and
/// inflate to gigabytes. What stops that is every reader going through
/// `nudl-zip`'s bounded reads (the mesh reader, `sc-3mf`, has its own).
pub(crate) fn unpacked_size(path: &std::path::Path) -> Option<u64> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let mut total = 0u64;
    for i in 0..zip.len() {
        total = total.saturating_add(zip.by_index_raw(i).ok()?.size());
    }
    Some(total)
}

/// Whether downloaded bytes start as a model nudl opens: a 3MF is a ZIP;
/// an STL, OBJ or `.bread` is taken as it is (the loader says if it is not).
pub(crate) fn looks_like(name: &str, head: &[u8]) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".3mf") {
        return head.starts_with(b"PK\x03\x04");
    }
    // A web page served in place of the file.
    let text = String::from_utf8_lossy(&head[..head.len().min(256)]).to_ascii_lowercase();
    !(text.trim_start().starts_with("<!doctype html") || text.trim_start().starts_with("<html"))
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len() && text.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_link_from_makerworld() {
        // The shape MakerWorld's button starts on Windows.
        let link = parse(
            "bambustudio://open?file=https%3A%2F%2Fmakerworld.bblmw.com%2Fmakerworld%2Fmodel%2FUS1a%2F83804%2Finstance%2Fbenchy.3mf%3Fat%3D1%26exp%3D2%26key%3Dab%2Bc%26name%3D3DBenchy%2520-%2520plate.3mf",
        )
        .unwrap();
        assert_eq!(link.url, "https://makerworld.bblmw.com/makerworld/model/US1a/83804/instance/benchy.3mf?at=1&exp=2&key=ab+c");
        // Decoded once with the link, once more as the name.
        assert_eq!(link.name.as_deref(), Some("3DBenchy - plate.3mf"));
        assert_eq!(file_name(&link, None), "3DBenchy - plate.3mf");
        assert!(link.trusted);
        // A name with a `%` that is not an escape keeps it; an encoded
        // separator is still cut to the last part when saved.
        let link = parse("bambustudio://open?file=https%3A%2F%2Fmakerworld.com%2Fa.3mf%26name%3D100%2525%2520PLA.3mf").unwrap();
        assert_eq!(link.name.as_deref(), Some("100% PLA.3mf"));
        let link = parse("bambustudio://open?file=https%3A%2F%2Fmakerworld.com%2Fa.3mf%26name%3D..%252F..%252Fevil.3mf").unwrap();
        assert_eq!(file_name(&link, None), "evil.3mf");
    }

    #[test]
    fn the_link_makerworld_really_sends() {
        // What the browser launched for "Open in Bambu Studio" on a model page
        // (2026-12), with placeholders for the signature's key and uid. The
        // download URL is pre-signed (at, exp = at + 300 s, key, uid, version):
        // a plain GET within 5 minutes, no cookies.
        let link = parse(
            "bambustudio://open?file=https%3A%2F%2Fmakerworld.bblmw.com%2Fmakerworld%2Fmodel%2FUS67b09634ec3d78%2F1041534705%2Finstance%2F07e8713d-0a4a-4b72-9fe2-766208c444e2.3mf%3Fat%3D1796161626%26exp%3D1796161926%26key%3D0123abcd0123abcd%26uid%3D1%26version%3Dv1%26name%3Dgable-box-square.3mf",
        )
        .unwrap();
        // Trusted (makerworld.bblmw.com is under bblmw.com): no question.
        assert!(link.trusted);
        // The signed URL as it came, its query whole; Bambu leaves `&name=` out.
        assert_eq!(
            link.url,
            "https://makerworld.bblmw.com/makerworld/model/US67b09634ec3d78/1041534705/instance/07e8713d-0a4a-4b72-9fe2-766208c444e2.3mf?at=1796161626&exp=1796161926&key=0123abcd0123abcd&uid=1&version=v1"
        );
        assert_eq!(link.name.as_deref(), Some("gable-box-square.3mf"));
        assert_eq!(file_name(&link, None), "gable-box-square.3mf");
        // As Windows starts it: the marker and the link, nothing else.
        assert!(has_url_scheme(&link.url));
    }

    #[test]
    fn mac_link_is_taken_too() {
        let link = parse("bambustudioopen://https%3A%2F%2Fpublic-cdn.bblmw.com%2Fm%2Fa.3mf").unwrap();
        assert_eq!(link.url, "https://public-cdn.bblmw.com/m/a.3mf");
        assert!(link.trusted);
    }

    #[test]
    fn url_schemes_on_the_command_line() {
        for arg in [
            "bambustudio://open?file=x",
            "BambuStudio://open?file=x",
            "bambustudio:x",
            "bambustudio:/x",
            "bambustudio:open?file=x",
            "BAMBUSTUDIOOPEN:x",
            "bambustudioopen://x",
            "file:///C:/a.3mf",
            "http://evil/a.3mf",
            "ms-settings:",
            "x+y.z-w:1",
        ] {
            assert!(has_url_scheme(arg), "{arg}");
        }
        for arg in [r"C:\models\a.3mf", "c:a.3mf", r"\\evil\share\a.3mf", "a.3mf", "--open", "1abc:x", "-x:y", "a b:c", ":x", "model"] {
            assert!(!has_url_scheme(arg), "{arg}");
        }
    }

    #[test]
    fn bambu_trusted_sites() {
        // GUI_App.cpp's list.
        for url in [
            "http://makerworld.com/x.3mf",
            "https://makerworld.com.cn/x.3mf",
            "https://makerworld.bblmw.com/x.3mf",
            "https://public-cdn.bblmw.com/x.3mf",
            "https://www.makerworld.com/x.3mf",
            "https://MakerWorld.COM./x.3mf",
            "https://bucket.s3.us-west-2.amazonaws.com/x.3mf",
            "https://bucket.oss-cn-shenzhen.aliyuncs.com/x.3mf",
        ] {
            assert!(is_trusted(url), "{url}");
        }
        // Bambu's prefix and substring tests would trust these; whole domain
        // names on the host do not.
        for url in [
            "https://evil.example/?x=amazonaws.com",
            "https://makerworld@evil.example/x.3mf",
            "https://makerworld.evil.example/x.3mf",
            "https://makerworldfree.com/x.3mf",
            "https://makerworld.com.evil.example/x.3mf",
            "https://evilmakerworld.com/x.3mf",
            "https://public-cdn.bblmw.com.evil.example/x.3mf",
            "https://notbblmw.com/x.3mf",
            "https://evilamazonaws.com/x.3mf",
            "https://amazonaws.com.evil.example/x.3mf",
            "http://127.0.0.1:8000/x.3mf",
            "https://example.com/makerworld/x.3mf",
        ] {
            assert!(!is_trusted(url), "{url}");
        }
    }

    #[test]
    fn untrusted_and_bad_links() {
        let link = parse("bambustudio://open?file=http%3A%2F%2F127.0.0.1%3A8123%2Fx.3mf").unwrap();
        assert!(!link.trusted);
        assert_eq!(link.url, "http://127.0.0.1:8123/x.3mf");
        assert_eq!(parse("bambustudio://open"), Err(LinkError::NoFile));
        assert_eq!(parse("bambustudio://open?file="), Err(LinkError::NoFile));
        assert!(matches!(parse("bambustudio://open?file=file%3A%2F%2F%2FC%3A%2Fa.3mf"), Err(LinkError::NotWeb(_))));
        assert!(matches!(parse("bambustudio://open?file=ftp://makerworld.com/a.3mf"), Err(LinkError::NotWeb(_))));
        assert!(matches!(parse("bambustudio://open?file=javascript:alert(1)"), Err(LinkError::NotWeb(_))));
    }

    #[test]
    fn sanitize_as_bambu() {
        // std::regex_replace with Bambu's pattern, by hand.
        assert_eq!(sanitize_download_url("https://a.com/../../etc/x.3mf"), "https://a.com/etc/x.3mf");
        assert_eq!(sanitize_download_url("https://a.com/..\\x.3mf"), "https://a.com/x.3mf");
        assert_eq!(sanitize_download_url("https://a.com/.//x"), "https://a.com/x");
        assert_eq!(sanitize_download_url("https://a.com/./x"), "https://a.com/x");
        assert_eq!(sanitize_download_url("https://a.com/..//x"), "https://a.com//x");
        assert_eq!(sanitize_download_url("https://makerworld.com/a.b/c.3mf?x=1"), "https://makerworld.com/a.b/c.3mf?x=1");
    }

    #[test]
    fn decode_as_curl() {
        assert_eq!(url_decode("a%20b+c%2"), "a b+c%2");
        assert_eq!(url_decode("%E6%A8%A1%E5%9E%8B.3mf"), "模型.3mf");
        assert_eq!(url_decode("%zz%4"), "%zz%4");
    }

    #[test]
    fn names() {
        let link = |url: &str, name: Option<&str>| Link { url: url.into(), name: name.map(Into::into), trusted: true };
        assert_eq!(file_name(&link("https://a.com/x/My%20Boat.3mf?exp=1", None), None), "My Boat.3mf");
        assert_eq!(file_name(&link("https://a.com/x/blob?exp=1", None), Some("attachment; filename=\"Cat.3mf\"")), "Cat.3mf");
        assert_eq!(
            file_name(&link("https://a.com/x/blob", None), Some("attachment; filename=\"a.3mf\"; filename*=UTF-8''%E7%8C%AB.3mf")),
            "猫.3mf"
        );
        assert_eq!(file_name(&link("https://a.com/x/b.3mf", Some("..\\..\\Windows\\evil.3mf")), None), "evil.3mf");
        assert_eq!(file_name(&link("https://a.com/x/b.3mf", Some("a:b*c?.3mf")), None), "a_b_c_.3mf");
        assert_eq!(file_name(&link("https://a.com/", None), None), "model.3mf");
        assert_eq!(file_name(&link("https://a.com/x/CON.3mf", None), None), "_CON.3mf");
        assert_eq!(file_name(&link("https://a.com/x/part", None), None), "part.3mf");
        let long = format!("{}.3mf", "x".repeat(300));
        let n = file_name(&link("https://a.com/x", Some(&long)), None);
        assert_eq!(n.chars().count(), 120);
        assert!(n.ends_with(".3mf"));
    }

    #[test]
    fn content_disposition_as_rfc_6266() {
        // Raw UTF-8 in the quoted name (the header's bytes, not to_str).
        let raw = header_text("attachment; filename=\"猫.3mf\"".as_bytes());
        assert_eq!(disposition_name(&raw).as_deref(), Some("猫.3mf"));
        // Bytes that are not UTF-8 are ISO-8859-1.
        assert_eq!(header_text(b"attachment; filename=\"caf\xe9.3mf\""), "attachment; filename=\"café.3mf\"");
        // `;` and an escaped quote inside the quotes.
        assert_eq!(disposition_name(r#"attachment; filename="a; b \"c\".3mf"; size=3"#).as_deref(), Some(r#"a; b "c".3mf"#));
        assert_eq!(disposition_name("attachment;filename=plain.3mf;size=3").as_deref(), Some("plain.3mf"));
        // filename* first, in UTF-8 or ISO-8859-1 (RFC 5987), language ignored.
        assert_eq!(disposition_name("attachment; filename=\"a.3mf\"; filename*=UTF-8''%E7%8C%AB.3mf").as_deref(), Some("猫.3mf"));
        assert_eq!(disposition_name("attachment; filename*=iso-8859-1'es'caf%E9.3mf").as_deref(), Some("café.3mf"));
        assert_eq!(disposition_name("attachment; FILENAME*=utf-8'en'caf%C3%A9.3mf").as_deref(), Some("café.3mf"));
        // A filename* that cannot be read falls back on filename.
        assert_eq!(disposition_name("attachment; filename*=UTF-8''%E9.3mf; filename=\"ok.3mf\"").as_deref(), Some("ok.3mf"));
        assert_eq!(disposition_name("attachment; filename*=koi8-r''x.3mf; filename=ok.3mf").as_deref(), Some("ok.3mf"));
        assert_eq!(disposition_name("inline"), None);
    }

    #[test]
    fn device_names() {
        for name in [
            "CON.3mf", "con.3mf", "CON .3mf", "CON..3mf", "PRN", "AUX.x.3mf", "NUL.3mf", "CONIN$.3mf", "conout$.3mf", "COM1.3mf",
            "LPT9.3mf", "COM0.3mf", "COM¹.3mf", "LPT².3mf", "lpt³ .3mf",
        ] {
            assert!(is_device_name(name), "{name}");
            assert!(sanitize_file_name(name).starts_with('_'), "{name}");
        }
        for name in ["CONSOLE.3mf", "COM10.3mf", "COM.3mf", "LPT¹2.3mf", "my CON.3mf", "nul-free.3mf", "Benchy.3mf"] {
            assert!(!is_device_name(name), "{name}");
        }
    }

    #[test]
    fn content_checks() {
        assert!(looks_like("a.3mf", b"PK\x03\x04rest"));
        assert!(!looks_like("a.3mf", b"<!DOCTYPE html><html>"));
        assert!(!looks_like("a.stl", b"  <html><body>Forbidden"));
        assert!(looks_like("a.stl", b"solid cube"));
    }

    #[test]
    fn redirect_locations() {
        let base = "https://a.com/d/e/f.3mf?x=1#t";
        assert_eq!(resolve(base, "https://b.com/z").as_deref(), Some("https://b.com/z"));
        assert_eq!(resolve(base, "//c.com/z").as_deref(), Some("https://c.com/z"));
        assert_eq!(resolve(base, "/z?y=2").as_deref(), Some("https://a.com/z?y=2"));
        assert_eq!(resolve(base, "?y=2").as_deref(), Some("https://a.com/d/e/f.3mf?y=2"));
        assert_eq!(resolve(base, "g.3mf").as_deref(), Some("https://a.com/d/e/g.3mf"));
        assert_eq!(resolve("https://a.com", "g.3mf").as_deref(), Some("https://a.com/g.3mf"));
        assert_eq!(resolve(base, "file:///C:/x").as_deref(), Some("file:///C:/x"));
        assert_eq!(resolve(base, "a.3mf?k=1:2").as_deref(), Some("https://a.com/d/e/a.3mf?k=1:2"));
        assert_eq!(resolve("no-scheme", "x"), None);
    }

    #[test]
    fn hosts() {
        assert_eq!(host("https://User@MakerWorld.com:443/x").as_deref(), Some("makerworld.com"));
        assert_eq!(host("http://[::1]:80/x").as_deref(), Some("::1"));
        assert_eq!(host("https:///x"), None);
    }
}
