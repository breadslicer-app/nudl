//! The updater's tests: Breadslicer's (versions, channels, which asset) and
//! the whole path against a stand-in GitHub on 127.0.0.1: offered,
//! downloaded, checked; a file that does not match is deleted. No installer
//! is ever started.

use std::io::{BufRead as _, BufReader};
use std::net::TcpListener;

use super::*;

fn github() -> Endpoint {
    Endpoint::github("breadslicer-app/nudl")
}

fn release(tag: &str, pre: bool) -> Value {
    serde_json::json!({
        "tag_name": tag,
        "prerelease": pre,
        "draft": false,
        "html_url": format!("https://github.com/breadslicer-app/nudl/releases/tag/{tag}"),
    })
}

/// A release with its Windows installer, APK and a zip, as GitHub lists
/// them.
fn with_assets(tag: &str) -> Value {
    with_assets_pre(tag, false)
}

fn with_assets_pre(tag: &str, pre: bool) -> Value {
    let mut r = release(tag, pre);
    let at = |name: &str| format!("https://github.com/breadslicer-app/nudl/releases/download/{tag}/{name}");
    let v = &tag[1..];
    let zip = format!("nudl-{v}-windows-x64.zip");
    let setup = format!("nudl-{v}{ASSET_SUFFIX}");
    let other = if ASSET_SUFFIX.ends_with(".exe") {
        format!("nudl-{v}-android-arm64.apk")
    } else {
        format!("nudl-{v}-windows-x64-setup.exe")
    };
    r["assets"] = serde_json::json!([
        {"name": zip, "size": 57, "digest": format!("sha256:{}", "a".repeat(64)), "browser_download_url": at(&zip)},
        {"name": other, "size": 99, "digest": format!("sha256:{}", "c".repeat(64)), "browser_download_url": at(&other)},
        {"name": setup, "size": 42, "digest": format!("sha256:{}", "B".repeat(64)), "browser_download_url": at(&setup)},
    ]);
    r
}

#[test]
fn a_dev_build_hears_of_dev_builds_and_a_release_of_releases() {
    let list = serde_json::json!([
        with_assets_pre("v0.6.0-dev.3", true),
        with_assets_pre("v0.5.1", false),
        with_assets_pre("v0.6.0-dev.2", true),
        with_assets_pre("v0.5.0-beta.2", false),
    ]);
    let e = github();
    assert_eq!(newest("0.6.0-dev.2", &list, &e).unwrap().version, "0.6.0-dev.3");
    assert_eq!(newest("0.6.0-dev.3", &list, &e), None);
    assert_eq!(newest("0.5.0-beta.1", &list, &e).unwrap().version, "0.5.1");
    assert_eq!(newest("0.5.0", &list, &e).unwrap().version, "0.5.1");
}

#[test]
fn this_platform_s_installer_is_taken_with_its_size_and_digest() {
    let newer = newest("0.5.0", &serde_json::json!([with_assets("v0.6.0")]), &github()).unwrap();
    let setup = newer.setup.expect("its installer");
    assert_eq!(setup.name, format!("nudl-0.6.0{ASSET_SUFFIX}"));
    assert_eq!(setup.size, 42);
    assert_eq!(setup.sha256, "b".repeat(64));
}

#[test]
fn an_installer_from_elsewhere_or_without_a_digest_is_not_taken() {
    let e = github();
    let mut other = with_assets("v0.6.0");
    other["assets"][2]["browser_download_url"] = serde_json::json!(format!("https://example.com/nudl-0.6.0{ASSET_SUFFIX}"));
    assert!(setup_of(&other, &e).is_none());
    let mut bare = with_assets("v0.6.0");
    bare["assets"][2].as_object_mut().unwrap().remove("digest");
    assert!(setup_of(&bare, &e).is_none());
    let mut huge = with_assets("v0.6.0");
    huge["assets"][2]["size"] = serde_json::json!(MAX_SETUP_BYTES + 1);
    assert!(setup_of(&huge, &e).is_none());
    let mut short = with_assets("v0.6.0");
    short["assets"][2]["digest"] = serde_json::json!("sha256:abc");
    assert!(setup_of(&short, &e).is_none());
    // Another repository's downloads are not this one's.
    assert!(setup_of(&with_assets("v0.6.0"), &Endpoint::github("someone/else")).is_none());
}

#[test]
fn a_release_without_this_platform_s_installer_is_not_offered() {
    let e = github();
    let mut other_only = with_assets("v0.6.0");
    other_only["assets"].as_array_mut().unwrap().remove(2);
    // The newest has nothing for this platform: the one before it is offered.
    let list = serde_json::json!([other_only, with_assets("v0.5.1")]);
    assert_eq!(newest("0.5.0", &list, &e).unwrap().version, "0.5.1");
    assert_eq!(newest("0.5.1", &list, &e), None);
    assert_eq!(newest("0.5.0", &serde_json::json!([release("v0.6.0", false)]), &e), None);
}

#[test]
fn a_release_page_from_elsewhere_is_replaced_by_the_releases_page() {
    let mut r = with_assets("v0.6.0");
    r["html_url"] = serde_json::json!("https://evil.example/nudl");
    let newer = newest("0.5.0", &serde_json::json!([r]), &github()).unwrap();
    assert_eq!(newer.url, "https://github.com/breadslicer-app/nudl/releases");
}

#[test]
fn an_installer_already_downloaded_whole_is_taken_as_it_is() {
    let dir = std::env::temp_dir().join(format!("nudl-update-whole-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bytes = b"an installer";
    let setup = Setup {
        name: format!("nudl-9.9.9{ASSET_SUFFIX}"),
        // Never reached: the file is already there.
        url: "http://127.0.0.1:9/".into(),
        size: bytes.len() as u64,
        sha256: hex(&Sha256::digest(bytes)),
    };
    std::fs::write(dir.join(&setup.name), bytes).unwrap();
    let percent = AtomicU32::new(0);
    let path = fetch_setup(&setup, &dir, &percent, &AtomicBool::new(false)).unwrap();
    assert_eq!(path, dir.join(&setup.name));
    assert_eq!(percent.load(Ordering::Relaxed), 100);
    // One that does not match is deleted and asked for again (here: nowhere).
    std::fs::write(dir.join(&setup.name), b"something else").unwrap();
    assert!(fetch_setup(&setup, &dir, &percent, &AtomicBool::new(false)).is_err());
    assert!(!dir.join(&setup.name).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn versions_order_as_semver_does() {
    let v = |t| Version::parse(t).unwrap();
    assert!(v("0.4.0-alpha.1") < v("0.5.0-beta.1"));
    assert!(v("0.5.0-alpha.2") < v("0.5.0-beta.1"));
    assert!(v("0.5.0-beta.1") < v("0.5.0-beta.2"));
    assert!(v("0.5.0-beta.2") < v("0.5.0-beta.10"));
    assert!(v("0.5.0-dev.9") < v("0.5.0-dev.10"));
    assert!(v("0.5.0-beta.9") < v("0.5.0-rc.1"));
    assert!(v("0.5.0-rc.1") < v("0.5.0"));
    assert!(v("0.5.0") < v("0.5.1"));
    assert!(v("0.9.0") < v("0.10.0"));
    assert!(Version::parse("not a version").is_none());
    assert!(Version::parse("1.2").is_none());
    assert!(Version::parse("1.2.3.4").is_none());
    assert!(v("0.5.0-dev.1").is_dev());
    assert!(!v("0.5.0-devel.1").is_dev());
    assert!(!v("0.5.0").is_dev());
}

#[test]
fn the_newest_release_after_the_running_one_is_told() {
    let list = serde_json::json!([
        with_assets_pre("v0.5.0-beta.2", true),
        with_assets_pre("v0.5.0-beta.1", true),
        with_assets_pre("v0.4.0-alpha.1", true),
    ]);
    let newer = newest("0.5.0-beta.1", &list, &github()).unwrap();
    assert_eq!(newer.version, "0.5.0-beta.2");
    assert!(newer.url.ends_with("/v0.5.0-beta.2"));
    assert_eq!(newest("0.5.0-beta.2", &list, &github()), None);
}

#[test]
fn a_release_running_hears_of_no_pre_release_and_of_no_draft() {
    let mut draft = with_assets("v0.7.0");
    draft["draft"] = serde_json::json!(true);
    let list = serde_json::json!([draft, with_assets_pre("v0.6.0-beta.1", true), with_assets("v0.5.1")]);
    assert_eq!(newest("0.5.0", &list, &github()).unwrap().version, "0.5.1");
    assert_eq!(newest("0.5.1", &list, &github()), None);
}

#[test]
fn the_running_version_is_one_the_updater_understands() {
    assert!(Version::parse(VERSION).is_some(), "{VERSION}");
}

#[test]
fn a_newer_release_is_offered_downloaded_and_checked_from_a_local_server() {
    let good = b"MZ a fake nudl installer, never run".repeat(5000);
    let bad = b"MZ not what the digest says".to_vec();
    let name = format!("nudl-9.9.9{ASSET_SUFFIX}");
    let tampered = format!("nudl-9.9.8{ASSET_SUFFIX}");
    let routes_for = |base: &str| {
        serde_json::json!([
            {
                "tag_name": "v9.9.9", "draft": false, "prerelease": false,
                "html_url": format!("{base}/releases/tag/v9.9.9"),
                "assets": [{
                    "name": name, "size": good.len(),
                    "digest": format!("sha256:{}", hex(&Sha256::digest(&good))),
                    "browser_download_url": format!("{base}/download/v9.9.9/{name}"),
                }],
            },
            {
                // A draft newer still: never offered.
                "tag_name": "v10.0.0", "draft": true, "prerelease": false,
                "html_url": format!("{base}/releases/tag/v10.0.0"), "assets": [],
            },
            {
                // Its file is not what its digest says.
                "tag_name": "v9.9.8", "draft": false, "prerelease": false,
                "html_url": format!("{base}/releases/tag/v9.9.8"),
                "assets": [{
                    "name": tampered, "size": bad.len(),
                    "digest": format!("sha256:{}", hex(&Sha256::digest(b"the real one"))),
                    "browser_download_url": format!("{base}/download/v9.9.8/{tampered}"),
                }],
            },
        ])
    };
    // The JSON names the server's own address: bound first, served after.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let releases = serde_json::to_vec(&routes_for(&base)).unwrap();
    serve(
        listener,
        vec![
            ("/releases".to_owned(), releases),
            (format!("/download/v9.9.9/{name}"), good.clone()),
            (format!("/download/v9.9.8/{tampered}"), bad.clone()),
        ],
    );
    let endpoint = Endpoint::local(&base);

    // Offered: the newest release, not the draft.
    let newer = find(&endpoint, "0.1.0").expect("an answer").expect("a newer release");
    assert_eq!(newer.version, "9.9.9");
    assert_eq!(newer.url, format!("{base}/releases/tag/v9.9.9"));
    let setup = newer.setup.expect("its installer");
    assert_eq!(setup.size, good.len() as u64);
    // The running one already is the newest: nothing.
    assert_eq!(find(&endpoint, "9.9.9").unwrap(), None);

    // Downloaded and checked.
    let dir = std::env::temp_dir().join(format!("nudl-update-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let percent = AtomicU32::new(0);
    let path = fetch_setup(&setup, &dir, &percent, &AtomicBool::new(false)).expect("downloaded and checked");
    assert_eq!(std::fs::read(&path).unwrap(), good);
    assert_eq!(percent.load(Ordering::Relaxed), 100);
    assert!(!dir.join(format!("{name}.part")).exists());

    // Cancelled: nothing stays.
    std::fs::remove_file(&path).unwrap();
    assert!(fetch_setup(&setup, &dir, &AtomicU32::new(0), &AtomicBool::new(true)).is_err());
    assert!(!path.exists() && !dir.join(format!("{name}.part")).exists());

    // A file whose SHA-256 is not the release's is deleted.
    let releases = fetch(&endpoint).unwrap();
    let tampered_setup = releases.as_array().unwrap().iter().find_map(|r| {
        (r["tag_name"] == "v9.9.8").then(|| setup_of(r, &endpoint)).flatten()
    });
    let tampered_setup = tampered_setup.expect("the tampered release's installer");
    let err = fetch_setup(&tampered_setup, &dir, &AtomicU32::new(0), &AtomicBool::new(false)).unwrap_err();
    assert!(err.contains("SHA-256"), "{err}");
    assert!(!dir.join(&tampered).exists());
    assert!(!dir.join(format!("{tampered}.part")).exists());

    // Another version's folder goes once this one downloads.
    let root = std::env::temp_dir().join(format!("nudl-update-root-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("0_1_0")).unwrap();
    std::fs::create_dir_all(root.join("9_9_9")).unwrap();
    forget_others(&root.join("9_9_9"));
    assert!(!root.join("0_1_0").exists() && root.join("9_9_9").exists());
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A stand-in GitHub on `listener` (127.0.0.1): answers `routes` (path →
/// body), 404 to anything else, until the test ends.
fn serve(listener: TcpListener, routes: Vec<(String, Vec<u8>)>) {
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            if reader.read_line(&mut first).is_err() {
                continue;
            }
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).map_or(true, |n| n == 0) || line == "\r\n" {
                    break;
                }
            }
            let path = first.split_whitespace().nth(1).unwrap_or("").to_owned();
            let path = path.split('?').next().unwrap_or("").to_owned();
            let reply = routes.iter().find(|(p, _)| *p == path);
            let (status, body): (&str, &[u8]) = match reply {
                Some((_, body)) => ("200 OK", body),
                None => ("404 Not Found", b"not here"),
            };
            let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
}
