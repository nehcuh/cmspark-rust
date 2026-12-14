use super::*;
use crate::transport::fixture;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};

// Keep expected URLs independent of the repository selected by the updater.
pub(super) const API_RELEASES: &str = "https://api.github.com/repos/nehcuh/cmspark-rust/releases";
pub(super) const RELEASES: &str = "https://github.com/nehcuh/cmspark-rust/releases";

fn asset(name: &str) -> Value {
    json!({
        "id":81,"url":format!("{API_RELEASES}/assets/81"),
        "name": name, "state":"uploaded", "size": 2048,
        "browser_download_url":format!("{RELEASES}/download/v2.10.0/{name}"),
        "digest":format!("sha256:{}", "a0".repeat(32)),
    })
}

fn native() -> Value {
    asset("CMspark-Native-v2.10.0-arm64.dmg")
}

fn metadata(assets: Vec<Value>) -> Value {
    json!({
        "id":34,"url":format!("{API_RELEASES}/34"),
        "html_url":format!("{RELEASES}/tag/v2.10.0"),
        "tag_name":"v2.10.0","draft":false,"prerelease":false,
        "published_at":"2026-12-01T07:00:00Z",
        "assets":assets,
    })
}

fn decode(meta: &Value) -> Result<Release, String> {
    Release::parse(&serde_json::to_vec(meta).unwrap(), Some("arm64"))
}

#[test]
fn numeric_stable_version_only_and_development_builds_identify_themselves() {
    assert!(Version::parse("2.10.0").unwrap() > Version::parse("2.9.99").unwrap());
    for raw in [
        "1",
        "v1.0.1",
        "1.0.-1",
        "1.0.01",
        "1.2.3.4",
        "1.2.3-rc1",
        "1.+2.3",
        "1.2.3 ",
        "1.2.3/..",
        "1.2.3?x",
    ] {
        assert!(Version::parse(raw).is_none(), "{raw}");
    }
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(installed().unwrap().to_string(), version);
    let suffix = if cfg!(any(debug_assertions, feature = "snapshot")) {
        " · 开发构建"
    } else {
        ""
    };
    assert_eq!(build_label(), format!("CMspark Native {version}{suffix}"));
}

#[test]
fn reject_every_link_to_the_old_repository_even_if_the_other_fields_match() {
    let release = metadata(vec![asset("CMspark-Native-v2.10.0-arm64.zip")]);
    assert!(decode(&release).is_ok());
    for path in [
        "/url",
        "/html_url",
        "/assets/0/url",
        "/assets/0/browser_download_url",
    ] {
        let mut mixed = release.clone();
        let field = mixed.pointer_mut(path).unwrap();
        *field = json!(
            field
                .as_str()
                .unwrap()
                .replace("nehcuh/cmspark-rust/", "nehcuh/cmspark/")
        );
        assert!(decode(&mixed).is_err(), "{path}");
    }
}

#[test]
fn a_release_is_not_an_upgrade_for_every_platform() {
    let meta = metadata(vec![
        asset("cmspark-darwin-arm64.zip"),
        asset("CMspark-Setup-v2.10.0.exe"),
        asset("CMspark-Native-v2.10.0-x86_64.zip"),
        asset("CMspark-Native-v2.10.1-arm64.dmg"),
        asset("CMspark-Native-v2.10.0-arm64.dmg.exe"),
        asset("SHA256SUMS"),
    ]);
    assert_eq!(decode(&meta).unwrap().native, Native::Absent);
    let mut no_digest = native();
    no_digest["digest"] = Value::Null;
    assert_eq!(
        decode(&metadata(vec![no_digest])).unwrap().native,
        Native::NoDigest
    );
    let mut disk = native();
    let zip = asset("CMspark-Native-v2.10.0-arm64.zip");
    assert!(decode(&metadata(vec![zip.clone(), disk.clone()])).is_err());
    disk["id"] = json!(82);
    disk["url"] = json!(format!("{API_RELEASES}/assets/82"));
    let valid = metadata(vec![zip, disk]);
    assert_eq!(
        decode(&valid).unwrap().checksum(),
        Some(format!(
            "{}  CMspark-Native-v2.10.0-arm64.zip",
            "a0".repeat(32)
        ))
    );
    assert_eq!(
        Release::parse(&serde_json::to_vec(&valid).unwrap(), None)
            .unwrap()
            .native,
        Native::Absent
    );
}

#[test]
fn reject_draft_forged_repository_or_asset_identity_and_untrusted_digest() {
    for (key, value) in [
        ("draft", json!(true)),
        ("prerelease", json!(true)),
        ("published_at", Value::Null),
        (
            "url",
            json!("https://api.github.com/repos/other/repo/releases/34"),
        ),
        (
            "html_url",
            json!("https://github.com.example.test/nehcuh/cmspark-rust/releases/tag/v2.10.0"),
        ),
        ("tag_name", json!("v2.10.1")),
        ("tag_name", json!("v2.10.0-rc")),
    ] {
        let mut meta = metadata(vec![native()]);
        meta[key] = value;
        assert!(decode(&meta).is_err(), "{key}");
    }
    for (key, value) in [
        ("id", json!(0)),
        ("state", json!("pending")),
        ("size", json!(0)),
        ("url", json!(format!("{API_RELEASES}/assets/82"))),
        (
            "browser_download_url",
            json!("https://evil.test/CMspark-Native-v2.10.0-arm64.dmg"),
        ),
        ("digest", json!("sha256:a0")),
        ("digest", json!(format!("sha256:{}", "0".repeat(64)))),
        ("digest", json!(format!("sha256:{}", "x".repeat(64)))),
        ("digest", json!(format!("md5:{}", "a".repeat(64)))),
    ] {
        let mut bad = native();
        bad[key] = value;
        assert!(decode(&metadata(vec![bad])).is_err(), "{key}");
    }
    assert!(decode(&metadata(vec![native(), native()])).is_err());
}

#[test]
fn cancelled_and_late_checks_cannot_replace_the_last_successful_check() {
    let mut state = State::default();
    assert!(!state.busy());
    assert_eq!(state.page(), RELEASES);
    let current = state.start().unwrap();
    assert!(state.start().is_none());
    state.finish(&current, decode(&metadata(vec![native()])));
    assert_eq!(state.page(), format!("{RELEASES}/tag/v2.10.0"));
    let cancelled = state.start().unwrap();
    state.cancel();
    assert!(cancelled.load(Ordering::Acquire));
    let next = state.start().unwrap();
    state.finish(&cancelled, decode(&metadata(Vec::new())));
    assert!(state.busy());
    state.finish(&next, Err("offline".into()));
    assert_eq!(state.error.as_deref(), Some("offline"));
    assert_eq!(state.page(), RELEASES);
    assert!(state.last.as_ref().unwrap().checksum().is_some());
    let flag = state.start().unwrap();
    drop(state);
    assert!(flag.load(Ordering::Acquire));
}

#[test]
fn real_tls_request_is_manual_anonymous_bounded_and_never_follows_redirects() {
    for (status, mime, good) in [
        ("200 OK", "application/json; charset=utf-8", true),
        ("200 OK", "text/html", false),
        ("301 Moved", "application/json", false),
        ("403 Forbidden", "application/json", false),
        ("404 Not Found", "application/json", false),
    ] {
        let (peer, server) = fixture::tls(HOSTNAME, move |mut socket| {
            let mut reader = BufReader::new(&mut socket);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
            }
            assert!(
                headers.starts_with("GET /repos/nehcuh/cmspark-rust/releases/latest HTTP/1.1\r\n")
            );
            let headers = headers.to_ascii_lowercase();
            assert!(headers.contains("host: api.github.com\r\n"));
            for forbidden in [
                "authorization",
                "cookie",
                "x-api-key",
                "x-goog-api-key",
                "location:",
                "bearer ",
            ] {
                assert!(!headers.contains(forbidden));
            }
            let body = metadata(vec![native()]).to_string();
            write!(socket,"HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nLocation: https://untrusted.test/private\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
            socket.flush().unwrap();
        });
        let mut target = TlsTarget::new(HOSTNAME.to_owned(), 443);
        target.fixture = Some(peer);
        let result = fetch(target, &AtomicBool::new(false), Some("arm64"));
        server.join().unwrap();
        if good {
            assert!(result.unwrap().checksum().is_some());
        } else {
            assert!(!result.unwrap_err().contains("untrusted.test"));
        }
    }
}

#[test]
fn native_zip_metadata_matches_the_platform_and_architecture_exactly() {
    for platform in ["windows-x64", "linux-x64", "linux-arm64"] {
        let parse = |extensions: &[&str]| {
            let names = extensions
                .iter()
                .map(|ext| asset(&format!("CMspark-Native-v2.10.0-{ext}")))
                .collect();
            Release::parse(
                &serde_json::to_vec(&metadata(names)).unwrap(),
                Some(platform),
            )
        };
        let name = format!("{platform}.zip");
        let hit = parse(&[&name]).unwrap().checksum().unwrap();
        assert!(hit.ends_with(&name));
        assert!(parse(&[&name, &name]).is_err());
        assert!(
            parse(&[&format!("{platform}.dmg"), "arm64.zip", "windows-arm64.zip"])
                .unwrap()
                .checksum()
                .is_none()
        );
    }
}
