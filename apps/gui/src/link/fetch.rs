//! Downloading a link's file (Bambu's `Plater::import_model_id`, with the
//! app's HTTP client): off the UI thread, a size cap, timeouts, Cancel,
//! saved under the name the link or the server gives, checked to be a model.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::{Link, MAX_BYTES, file_name, host, looks_like};

/// How far a download is, read by the UI thread.
#[derive(Debug)]
pub(crate) struct Progress {
    /// Bytes so far.
    pub(crate) got: AtomicU64,
    /// The size the server gave, 0 if none.
    pub(crate) total: AtomicU64,
    /// Set by Cancel (or a stall); the download stops at its next read,
    /// and the UI has already let it go.
    pub(crate) cancel: AtomicBool,
    started: Instant,
    /// When something last came (the answer, a piece of the body), ms
    /// after `started`.
    last_ms: AtomicU64,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            got: AtomicU64::new(0),
            total: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            started: Instant::now(),
            last_ms: AtomicU64::new(0),
        }
    }
}

impl Progress {
    /// Something came from the server now.
    fn touch(&self) {
        self.last_ms.store(u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    /// How long nothing has come.
    pub(crate) fn idle(&self) -> Duration {
        self.started.elapsed().saturating_sub(Duration::from_millis(self.last_ms.load(Ordering::Relaxed)))
    }

    /// Nothing came for [`stall_limit`]: the UI gives the download up (a
    /// read blocked on a silent server cannot be woken; its thread ends
    /// with the body timeout and its result is dropped).
    pub(crate) fn stalled(&self) -> bool {
        self.idle() > stall_limit()
    }
}

/// How long a download may get nothing: 60 s (`NUDL_LINK_STALL_SECS`
/// changes it, for tests).
pub(crate) fn stall_limit() -> Duration {
    let secs = std::env::var("NUDL_LINK_STALL_SECS").ok().and_then(|s| s.parse::<u64>().ok()).unwrap_or(60);
    Duration::from_secs(secs.max(1))
}

/// Deletes what a download given up on brought, when it comes anyway (its
/// folder of its own under the downloads folder).
pub(crate) fn forget_download(path: &Path) {
    if let Some(folder) = path.parent() {
        let _ = std::fs::remove_dir_all(folder);
    }
}

/// Why a download failed, said plainly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Fail {
    /// No answer: the host, and what the connection said.
    Network(String, String),
    /// The server answered with this HTTP status.
    Status(u16),
    /// Bigger than [`MAX_BYTES`].
    TooBig,
    /// What came is not a model (a web page, an empty file).
    NotModel,
    /// A 3MF whose entries unpack to more than [`super::MAX_UNPACKED`]: the
    /// bytes they declare.
    TooBigUnpacked(u64),
    /// It could not be written: why.
    Disk(String),
    /// Cancel was pressed.
    Cancelled,
    /// A redirect led to a host that is not trusted (nor the one the user
    /// accepted).
    Redirected(String),
    /// A redirect went from https to plain http.
    Downgraded,
    /// More than [`MAX_HOPS`] redirects.
    TooManyRedirects,
}

/// The most redirects a download follows.
pub(crate) const MAX_HOPS: usize = 5;

/// Where a redirect from `current` to `location` leads, if it may be
/// followed: an http(s) URL, never from https down to http, on a trusted
/// host or the one the user accepted (`accepted`, the link's own host).
///
/// # Errors
///
/// [`Fail::Redirected`] (with the host, or the location when it has none)
/// or [`Fail::Downgraded`].
pub(crate) fn next_hop(current: &str, location: &str, accepted: &str) -> Result<String, Fail> {
    // A backslash is a slash to browsers (`\\evil\x` = `//evil/x`): none taken.
    if location.contains('\\') {
        return Err(Fail::Redirected(location.to_owned()));
    }
    let next = super::resolve(current, location.trim()).ok_or_else(|| Fail::Redirected(location.to_owned()))?;
    let lower = next.to_ascii_lowercase();
    let web = lower.starts_with("http://") || lower.starts_with("https://");
    let Some(host) = host(&next).filter(|_| web) else {
        return Err(Fail::Redirected(location.to_owned()));
    };
    if current.to_ascii_lowercase().starts_with("https://") && lower.starts_with("http://") {
        return Err(Fail::Downgraded);
    }
    if super::is_trusted(&next) || host == accepted {
        Ok(next)
    } else {
        Err(Fail::Redirected(host))
    }
}

/// Timeouts: connecting and the answer's first byte, then the whole body
/// (a 500 MB file on a slow line still fits; Cancel stops it sooner).
const CONNECT: Duration = Duration::from_secs(20);
const ANSWER: Duration = Duration::from_secs(30);
const BODY: Duration = Duration::from_secs(30 * 60);

/// Downloads `link` into a new folder under `dir` and gives the file's
/// path. A partial file is deleted.
///
/// # Errors
///
/// See [`Fail`].
pub(crate) fn fetch(link: &Link, dir: &Path, progress: &Progress) -> Result<PathBuf, Fail> {
    let accepted = host(&link.url).unwrap_or_default();
    // Redirects by hand: each one is checked as the link was (`next_hop`).
    let agent = ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT))
        .timeout_recv_response(Some(ANSWER))
        .timeout_recv_body(Some(BODY))
        .max_redirects(0)
        .build()
        .new_agent();
    let mut url = link.url.clone();
    let mut hops = 0;
    let mut answer = loop {
        let host = host(&url).unwrap_or_default();
        let answer = match agent.get(&url).header("User-Agent", format!("nudl/{}", env!("CARGO_PKG_VERSION"))).call() {
            Ok(a) => a,
            Err(ureq::Error::StatusCode(code)) => return Err(Fail::Status(code)),
            Err(e) => return Err(Fail::Network(host, plain(&e))),
        };
        progress.touch();
        if !answer.status().is_redirection() {
            break answer;
        }
        if hops == MAX_HOPS {
            return Err(Fail::TooManyRedirects);
        }
        hops += 1;
        let location = answer.headers().get("location").map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
        let Some(location) = location else { return Err(Fail::Status(answer.status().as_u16())) };
        url = next_hop(&url, &location, &accepted)?;
    };
    let host = accepted;
    // Raw bytes: a UTF-8 name is not `to_str` (visible ASCII only).
    let disposition = answer.headers().get("content-disposition").map(|v| super::header_text(v.as_bytes()));
    let total = answer
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0);
    if total > MAX_BYTES {
        return Err(Fail::TooBig);
    }
    progress.total.store(total, Ordering::Relaxed);
    let name = file_name(link, disposition.as_deref());
    let folder = dir.join(unique());
    std::fs::create_dir_all(&folder).map_err(|e| Fail::Disk(e.to_string()))?;
    let target = folder.join(&name);
    let part = folder.join(format!("{name}.part"));
    let outcome = (|| {
        let mut file = std::fs::File::create(&part).map_err(|e| Fail::Disk(e.to_string()))?;
        let mut reader = answer.body_mut().with_config().limit(MAX_BYTES + 1).reader();
        let mut buffer = vec![0u8; 1 << 16];
        let mut head = Vec::new();
        let mut got = 0u64;
        loop {
            if progress.cancel.load(Ordering::SeqCst) {
                return Err(Fail::Cancelled);
            }
            let n = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    return Err(if got >= MAX_BYTES { Fail::TooBig } else { Fail::Network(host.clone(), plain(&e)) });
                }
            };
            got += n as u64;
            if got > MAX_BYTES {
                return Err(Fail::TooBig);
            }
            if head.len() < 512 {
                head.extend_from_slice(&buffer[..n.min(512 - head.len())]);
            }
            file.write_all(&buffer[..n]).map_err(|e| Fail::Disk(e.to_string()))?;
            progress.got.store(got, Ordering::Relaxed);
            progress.touch();
        }
        if total != 0 && got != total {
            return Err(Fail::Network(host.clone(), format!("{got} of {total} bytes")));
        }
        if got == 0 || !looks_like(&name, &head) {
            return Err(Fail::NotModel);
        }
        file.flush().map_err(|e| Fail::Disk(e.to_string()))?;
        drop(file);
        // A 3MF is opened only if what it unpacks to is sane (a zip bomb is
        // small to download); the readers stop at their own limits too.
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".3mf") {
            match super::unpacked_size(&part) {
                None => return Err(Fail::NotModel),
                Some(n) if n > super::MAX_UNPACKED => return Err(Fail::TooBigUnpacked(n)),
                Some(_) => {}
            }
        }
        // A .bread: its chunks' raw lengths, from their headers (what
        // bread-format holds each chunk's decompression to).
        if lower.ends_with(".bread") {
            let measured = std::fs::File::open(&part).ok().and_then(|mut f| nudl_model::bread::unpacked_size(&mut f));
            match measured {
                None => return Err(Fail::NotModel),
                Some(n) if n > nudl_model::bread::MAX_UNPACKED => return Err(Fail::TooBigUnpacked(n)),
                Some(_) => {}
            }
        }
        Ok(())
    })();
    match outcome {
        Ok(()) => {
            std::fs::rename(&part, &target).map_err(|e| Fail::Disk(e.to_string()))?;
            Ok(target)
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&folder);
            Err(e)
        }
    }
}

/// An error as the user reads it (without ureq's `io: `).
fn plain(e: &dyn std::fmt::Display) -> String {
    let text = e.to_string();
    text.strip_prefix("io: ").map_or_else(|| text.clone(), str::to_owned)
}

/// A folder name no other download takes (the file keeps its own name).
fn unique() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    format!("{ms}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

/// Deletes downloads older than a week (a model opened is in memory; its
/// file is kept a while to be opened again).
pub(crate) fn forget_old(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let week = Duration::from_secs(7 * 24 * 3600);
    for entry in entries.flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > week);
        if old && entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead as _;
    use std::net::TcpListener;

    /// Serves one request with `answer` (head, body), on 127.0.0.1.
    fn serve(head: String, body: Vec<u8>) -> String {
        serve_all(vec![(head, body)])
    }

    /// Serves one request per answer, in turn (a connection each).
    fn serve_all(answers: Vec<(String, Vec<u8>)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (head, body) in answers {
                let Ok((mut stream, _)) = listener.accept() else { return };
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    /// A ZIP of `entries` (name, bytes), deflated.
    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in entries {
            w.start_file(*name, options).unwrap();
            w.write_all(body).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn tiny_3mf() -> Vec<u8> {
        zip_of(&[("3D/3dmodel.model", b"<model/>")])
    }

    #[test]
    fn a_bread_that_declares_too_much_is_not_kept() {
        // The container header, then one chunk whose raw length says 5 GiB
        // (its 4 stored bytes are never decompressed).
        let bread = |raw: u64| {
            let mut b = b"BREAD\0\r\n".to_vec();
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(b"MESH");
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&raw.to_le_bytes());
            b.extend_from_slice(&4u64.to_le_bytes());
            b.extend_from_slice(&0u32.to_le_bytes());
            b.extend_from_slice(b"zstd");
            b
        };
        let dir = tmp("bread");
        let big = bread(5 << 30);
        let base = serve(ok(&big, ""), big);
        assert_eq!(fetch(&link(format!("{base}/a.bread"), None), &dir, &Progress::default()), Err(Fail::TooBigUnpacked(5 << 30)));
        // Not a .bread at all: not kept either.
        let junk = b"not a bread file".to_vec();
        let base = serve(ok(&junk, ""), junk);
        assert_eq!(fetch(&link(format!("{base}/b.bread"), None), &dir, &Progress::default()), Err(Fail::NotModel));
        // Within the limit: kept (the loader judges the rest).
        let small = bread(1000);
        let base = serve(ok(&small, ""), small);
        assert!(fetch(&link(format!("{base}/c.bread"), None), &dir, &Progress::default()).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_zip_bomb_is_not_kept() {
        // Two entries whose central directory says 3 GiB each (6 GiB in all).
        let mut bomb = zip_of(&[("3D/3dmodel.model", b"<model/>"), ("3D/Objects/a.model", b"<model/>")]);
        let mut at = 0;
        while let Some(pos) = bomb[at..].windows(4).position(|w| w == b"PK\x01\x02") {
            let pos = at + pos;
            bomb[pos + 24..pos + 28].copy_from_slice(&(3u32 << 30).to_le_bytes());
            at = pos + 4;
        }
        let base = serve(ok(&bomb, ""), bomb);
        let dir = tmp("bomb");
        assert_eq!(fetch(&link(format!("{base}/a.3mf"), None), &dir, &Progress::default()), Err(Fail::TooBigUnpacked(6 << 30)));
        assert!(std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0) == 0);
        // A real one of 6 MB unpacked (zeros: a few KB packed) is fine.
        let real = zip_of(&[("3D/3dmodel.model", &vec![0u8; 6 << 20])]);
        let base = serve(ok(&real, ""), real);
        assert!(fetch(&link(format!("{base}/b.3mf"), None), &dir, &Progress::default()).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    fn moved(to: &str) -> (String, Vec<u8>) {
        (format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"), Vec::new())
    }

    #[test]
    fn redirects_are_checked_hop_by_hop() {
        // On the accepted host: followed.
        let body = tiny_3mf();
        let base = serve_all(vec![moved("/second"), moved("third.3mf"), (ok(&body, ""), body.clone())]);
        let dir = tmp("hops");
        let path = fetch(&link(format!("{base}/first.3mf"), None), &dir, &Progress::default()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), body);
        // Elsewhere, not trusted: stopped before asking it anything.
        let base = serve_all(vec![moved("http://evil.example/x.3mf")]);
        assert_eq!(fetch(&link(format!("{base}/a.3mf"), None), &dir, &Progress::default()), Err(Fail::Redirected("evil.example".into())));
        let base = serve_all(vec![moved("file:///C:/Windows/win.ini")]);
        assert_eq!(fetch(&link(format!("{base}/a.3mf"), None), &dir, &Progress::default()), Err(Fail::Redirected("file:///C:/Windows/win.ini".into())));
        // A loop: at most MAX_HOPS.
        let base = serve_all((0..=MAX_HOPS).map(|_| moved("/again")).collect());
        assert_eq!(fetch(&link(format!("{base}/a.3mf"), None), &dir, &Progress::default()), Err(Fail::TooManyRedirects));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_silent_server_shows_as_idle() {
        // The answer and 10 bytes, then nothing for 1.5 s (of 1000 promised).
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\nPK\x03\x04012345");
            std::thread::sleep(Duration::from_millis(1500));
        });
        let progress = std::sync::Arc::new(Progress::default());
        let dir = tmp("stall");
        let running = {
            let (progress, dir) = (progress.clone(), dir.clone());
            std::thread::spawn(move || fetch(&link(format!("http://127.0.0.1:{port}/a.3mf"), None), &dir, &progress))
        };
        std::thread::sleep(Duration::from_millis(700));
        // The read is blocked: what the UI sees is the bytes so far and the
        // time nothing came.
        assert_eq!(progress.got.load(Ordering::Relaxed), 10);
        assert!(progress.idle() >= Duration::from_millis(400), "{:?}", progress.idle());
        assert!(!progress.stalled(), "the limit is a minute");
        assert_eq!(stall_limit(), Duration::from_secs(60));
        // Given up: when the read ends, nothing is kept.
        progress.cancel.store(true, Ordering::SeqCst);
        assert!(running.join().unwrap().is_err());
        assert!(std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0) == 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_late_download_is_deleted() {
        let dir = tmp("late");
        let body = tiny_3mf();
        let base = serve(ok(&body, ""), body);
        let path = fetch(&link(format!("{base}/a.3mf"), None), &dir, &Progress::default()).unwrap();
        assert!(path.exists());
        forget_download(&path);
        assert!(!path.exists() && !path.parent().unwrap().exists() && dir.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hops_that_may_be_followed() {
        let mw = "makerworld.com";
        assert_eq!(next_hop("https://makerworld.com/a", "https://public-cdn.bblmw.com/b.3mf", mw).as_deref(), Ok("https://public-cdn.bblmw.com/b.3mf"));
        assert_eq!(next_hop("https://makerworld.com/a", "/b.3mf", mw).as_deref(), Ok("https://makerworld.com/b.3mf"));
        assert_eq!(next_hop("https://makerworld.com/a", "https://bucket.s3.amazonaws.com/b", mw).as_deref(), Ok("https://bucket.s3.amazonaws.com/b"));
        // Never down to http, even on a trusted host.
        assert_eq!(next_hop("https://makerworld.com/a", "http://makerworld.com/b.3mf", mw), Err(Fail::Downgraded));
        assert_eq!(next_hop("https://makerworld.com/a", "//makerworld.com/b", mw).as_deref(), Ok("https://makerworld.com/b"));
        // Untrusted hosts, other schemes.
        assert_eq!(next_hop("https://makerworld.com/a", "https://makerworld.evil.example/b", mw), Err(Fail::Redirected("makerworld.evil.example".into())));
        assert_eq!(next_hop("https://makerworld.com/a", "ftp://makerworld.com/b", mw), Err(Fail::Redirected("ftp://makerworld.com/b".into())));
        assert_eq!(next_hop("https://makerworld.com/a", "\\\\evil\\share\\b.3mf", mw), Err(Fail::Redirected("\\\\evil\\share\\b.3mf".into())));
        // An untrusted host the user accepted keeps to itself.
        assert_eq!(next_hop("http://127.0.0.1:9/a", "/b", "127.0.0.1").as_deref(), Ok("http://127.0.0.1:9/b"));
        assert_eq!(next_hop("http://127.0.0.1:9/a", "http://localhost:9/b", "127.0.0.1"), Err(Fail::Redirected("localhost".into())));
    }

    fn ok(body: &[u8], extra: &str) -> String {
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n", body.len())
    }

    fn link(url: String, name: Option<&str>) -> Link {
        Link { url, name: name.map(Into::into), trusted: false }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nudl-fetch-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn downloads_under_the_servers_name() {
        let body = tiny_3mf();
        let base = serve(ok(&body, "Content-Disposition: attachment; filename=\"Boat (1).3mf\"\r\n"), body.clone());
        let dir = tmp("ok");
        let progress = Progress::default();
        let path = fetch(&link(format!("{base}/d/blob?x=1"), None), &dir, &progress).unwrap();
        assert_eq!(path.file_name().unwrap(), "Boat (1).3mf");
        assert_eq!(std::fs::read(&path).unwrap(), body);
        assert_eq!(progress.got.load(Ordering::Relaxed), body.len() as u64);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_links_name_wins() {
        let body = tiny_3mf();
        let base = serve(ok(&body, "Content-Disposition: attachment; filename=\"server.3mf\"\r\n"), body);
        let dir = tmp("name");
        let path = fetch(&link(format!("{base}/a.3mf"), Some("From link.3mf")), &dir, &Progress::default()).unwrap();
        assert_eq!(path.file_name().unwrap(), "From link.3mf");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn statuses_and_bad_content() {
        let dir = tmp("bad");
        for code in [403u16, 404, 500] {
            let base = serve(format!("HTTP/1.1 {code} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"), Vec::new());
            assert_eq!(fetch(&link(format!("{base}/a.3mf"), None), &dir, &Progress::default()), Err(Fail::Status(code)));
        }
        let page = b"<!DOCTYPE html><html>log in</html>".to_vec();
        let base = serve(ok(&page, "Content-Type: text/html\r\n"), page);
        assert_eq!(fetch(&link(format!("{base}/a.3mf"), None), &dir, &Progress::default()), Err(Fail::NotModel));
        let base = serve(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", MAX_BYTES + 1), Vec::new());
        assert_eq!(fetch(&link(format!("{base}/a.3mf"), None), &dir, &Progress::default()), Err(Fail::TooBig));
        // Nothing left behind.
        assert!(std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0) == 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn nobody_there_and_cancel() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let dir = tmp("net");
        assert!(matches!(
            fetch(&link(format!("http://127.0.0.1:{port}/a.3mf"), None), &dir, &Progress::default()),
            Err(Fail::Network(h, _)) if h == "127.0.0.1"
        ));
        let body = b"PK\x03\x04".repeat(1000);
        let base = serve(ok(&body, ""), body);
        let progress = Progress::default();
        progress.cancel.store(true, Ordering::SeqCst);
        assert_eq!(fetch(&link(format!("{base}/a.3mf"), None), &dir, &progress), Err(Fail::Cancelled));
        let _ = std::fs::remove_dir_all(dir);
    }
}
