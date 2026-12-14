use super::*;
use crate::transport::fixture;
use crate::updates::Version;
use std::{
    io::{BufRead, BufReader},
    thread::JoinHandle,
};

#[cfg(target_os = "macos")]
const APP: &str = "CMspark Native.app/Contents/MacOS/CMsparkNative";
#[cfg(windows)]
const APP: &str = "CMsparkNative.exe";
#[cfg(target_os = "linux")]
const APP: &str = "cmspark-native";
#[cfg(not(target_os = "macos"))]
const PLIST: &str = "README.txt";
#[cfg(target_os = "macos")]
const PLIST: &str = "CMspark Native.app/Contents/Info.plist";
#[cfg(target_os = "macos")]
const MAC_FILES: [&str; 5] = [
    APP,
    PLIST,
    "CMspark Native.app/Contents/_CodeSignature/CodeResources",
    "CMspark Native.app/Contents/Resources/CMspark.icns",
    "CMspark Native.app/Contents/Resources/whisper-licenses.txt",
];
const CDN: &str = "release-assets.githubusercontent.com";
const RESOURCE: &str = "/github-production-release-asset/987/abc?sig=temp";

fn valid() -> Vec<u8> {
    #[cfg(target_os = "macos")]
    return zip(&MAC_FILES);
    #[cfg(not(target_os = "macos"))]
    return zip(&[APP, PLIST, "audio-licenses.txt"]);
}

// A tiny stored ZIP, with only "abc" as each entry's non-executable payload.
fn zip(entries: &[&str]) -> Vec<u8> {
    let mut zip = vec![];
    let mut index = vec![];
    for name in entries {
        let offset = zip.len() as u32;
        let mut header = [0u8; 30];
        header[..4].copy_from_slice(b"PK\x03\x04");
        header[4] = 20;
        header[14..18].copy_from_slice(&0x352441c2u32.to_le_bytes());
        header[18] = 3;
        header[22] = 3;
        header[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend(header);
        zip.extend_from_slice(name.as_bytes());
        zip.extend_from_slice(b"abc");
        let mut central = [0u8; 46];
        central[..4].copy_from_slice(b"PK\x01\x02");
        central[4] = 20;
        central[6..32].copy_from_slice(&header[4..30]);
        let mode: u16 = if *name == APP { 0o100755 } else { 0o100644 };
        central[40..42].copy_from_slice(&mode.to_le_bytes());
        central[42..].copy_from_slice(&offset.to_le_bytes());
        index.extend(central);
        index.extend_from_slice(name.as_bytes());
    }
    let mut end = [0u8; 22];
    end[..4].copy_from_slice(b"PK\x05\x06");
    end[8] = entries.len() as u8;
    end[10] = end[8];
    end[12..16].copy_from_slice(&(index.len() as u32).to_le_bytes());
    end[16..20].copy_from_slice(&(zip.len() as u32).to_le_bytes());
    zip.extend(index);
    zip.extend(end);
    zip
}

fn offer(contents: &[u8]) -> (Release, Package) {
    let version = Version(9999, 0, 0);
    let arch = platform().unwrap();
    let release = Release {
        version,
        native: Native::Published {
            id: 881,
            name: format!("CMspark-Native-v{version}-{arch}.zip"),
            sha256: hex::encode(ring::digest::digest(&SHA256, contents).as_ref()),
            size: contents.len() as u64,
        },
    };
    let package = release.package_for(installed().unwrap(), arch).unwrap();
    (release, package)
}

fn ok(data: &[u8]) -> Vec<u8> {
    let mut msg = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", data.len()).into_bytes();
    msg.extend_from_slice(data);
    msg
}

fn server(host: &'static str, resource: String, reply: Vec<u8>) -> (TlsTarget, JoinHandle<()>) {
    let (peer, handle) = fixture::tls(host, move |mut socket| {
        let mut reader = BufReader::new(&mut socket);
        let mut request = String::new();
        while !request.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut request).unwrap(), 0);
        }
        assert!(request.starts_with(&format!("GET {resource} HTTP/1.1\r\n")));
        let request = request.to_ascii_lowercase();
        assert!(request.contains(&format!("host: {host}\r\n")));
        for header in [
            "authorization",
            "cookie",
            "referer:",
            "x-api-key",
            "x-goog-api-key",
            "bearer ",
        ] {
            assert!(!request.contains(header));
        }
        socket.write_all(&reply).unwrap();
        socket.flush().unwrap();
    });
    let mut target = TlsTarget::new(host.to_owned(), 443);
    target.fixture = Some(peer);
    (target, handle)
}

fn moved() -> Vec<u8> {
    format!("HTTP/1.1 302 Found\r\nLocation: https://{CDN}{RESOURCE}\r\nContent-Length: 0\r\n\r\n")
        .into_bytes()
}

#[test]
fn only_a_current_verified_newer_zip_is_offered_and_changed_assets_cannot_be_saved() {
    let (mut release, package) = offer(&valid());
    let current = installed().unwrap();
    let arch = platform().unwrap();
    assert!(release.package_for(release.version, arch).is_none());
    assert!(release.package_for(Version(9999, 0, 1), arch).is_none());
    assert!(release.package_for(current, "other").is_none());
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.zip");
    if let Native::Published { id, .. } = &mut release.native {
        *id += 1;
    }
    let result = package.save_checked(
        &release,
        &target,
        &Job::default(),
        |_| panic!(),
        |_| panic!(),
        |_, _, _| panic!(),
    );
    assert_eq!(result.unwrap_err(), CHANGED);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    if let Native::Published { size, .. } = &mut release.native {
        *size = MAX_ZIP + 1;
    }
    assert!(release.package_for(current, arch).is_none());
    if let Native::Published { name, size, .. } = &mut release.native {
        *name = name.replace(".zip", ".dmg");
        *size = package.size;
    }
    assert!(release.package_for(current, arch).is_none());

    let mut state = crate::updates::State::default();
    let check = state.start().unwrap();
    state.finish(&check, Ok(offer(&valid()).0));
    assert_eq!(state.package().unwrap(), package);
    let job = Arc::new(Job::default());
    state.download.active = Some(job.clone());
    assert!(state.start().is_none());
    state.download.active = None;
    let _ = state.start().unwrap();
    assert!(state.package().is_none());
    state.cancel();
    assert!(state.package().is_none());
    state.download.active = Some(job.clone());
    drop(state);
    assert_eq!(job.check().unwrap_err(), CANCELLED);
}

#[test]
fn only_the_official_cdn_path_is_followed_once_and_public_origin_is_retained() {
    assert!(redirect(&format!("https://objects.githubusercontent.com{RESOURCE}")).is_ok());
    for bad in [
        format!("http://{CDN}{RESOURCE}"),
        format!("https://{CDN}.other.test{RESOURCE}"),
        format!("https://{CDN}:9443{RESOURCE}"),
        format!("//{CDN}{RESOURCE}"),
        format!("https://user@{CDN}{RESOURCE}"),
        format!("https://{CDN}@127.0.0.1{RESOURCE}"),
        format!("https://{CDN}/github-production-release-asset/../login"),
        format!("https://{CDN}/github-production-release-asset/%2e%2e"),
        format!("https://{CDN}/unrelated"),
        format!("https://{CDN}{RESOURCE}#private"),
    ] {
        assert_eq!(redirect(&bad).unwrap_err(), REDIRECT);
    }
    let data = valid();
    let (release, package) = offer(&data);
    for again in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("target.zip");
        let (origin, first) = server("github.com", package.path(), moved());
        let (cdn, second) = server(
            CDN,
            RESOURCE.to_owned(),
            if again { moved() } else { ok(&data) },
        );
        let mut progress = vec![];
        let mut marked = false;
        let result = package.save_checked(
            &release,
            &path,
            &Job::default(),
            |n| progress.push(n),
            |host| match host {
                "github.com" => origin.clone(),
                CDN => cdn.clone(),
                _ => panic!(),
            },
            |_, stage, source| {
                assert_eq!(source, format!("https://github.com{}", package.path()));
                assert_eq!(fs::read(stage).unwrap(), data);
                assert!(!path.exists());
                marked = true;
                Ok(())
            },
        );
        first.join().unwrap();
        second.join().unwrap();
        if again {
            assert_eq!(result.unwrap_err(), REDIRECT);
            assert!(!marked);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        } else {
            result.unwrap();
            assert!(marked);
            assert_eq!(progress.last(), Some(&package.size));
            assert_eq!(fs::read(&path).unwrap(), data);
            #[cfg(unix)]
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o177, 0);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        }
    }
}

#[test]
fn changed_digest_invalid_layout_bad_redirect_and_transfer_failure_leave_no_stage() {
    let valid = valid();
    let mut mismatch = valid.clone();
    mismatch[30 + APP.len()] = b'!';
    let mut local_name = valid.clone();
    local_name[30] = b'X';
    let mut symlink = valid.clone();
    let entry = symlink.windows(4).position(|x| x == b"PK\x01\x02").unwrap();
    symlink[entry + 41] = 0xa0;
    let mut replies=vec![
        (valid.clone(),ok(&mismatch)),
        (valid.clone(),ok(b"short")),
        (valid.clone(),ok(&[0u8;2048])),
        (valid.clone(),b"HTTP/1.1 302 Found\r\nLocation: https://untrusted.test/secret\r\nContent-Length: 0\r\n\r\n".to_vec()),
        (valid.clone(),b"HTTP/1.1 500 Failed\r\nContent-Length: 0\r\n\r\n".to_vec()),
    ];
    for bytes in [
        b"not a zip file".to_vec(),
        zip(&[APP]),
        zip(&[PLIST]),
        zip(&[APP, PLIST, APP]),
        zip(&[APP, PLIST, "CMspark Native.app/../other"]),
        zip(&[APP, PLIST, "Integrated.app/Main"]),
        local_name,
        symlink,
    ] {
        replies.push((bytes.clone(), ok(&bytes)));
    }
    for (data, reply) in replies {
        let (release, package) = offer(&data);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.zip");
        let (target, worker) = server("github.com", package.path(), reply);
        let job = Job::default();
        let result = package.save_checked(
            &release,
            &path,
            &job,
            |_| {},
            |host| {
                assert_eq!(host, "github.com");
                target.clone()
            },
            |_, _, _| panic!(),
        );
        worker.join().unwrap();
        assert!(!result.unwrap_err().contains("secret"));
        assert!(job.stage.lock().unwrap().is_none());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }
}

#[test]
fn cancellation_mark_failure_and_racing_creation_do_not_publish_or_clobber() {
    let data = valid();
    let (release, package) = offer(&data);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("target.zip");
    assert_eq!(new_path(Path::new("relative.zip")).unwrap_err(), TARGET);
    assert_eq!(new_path(&path.with_extension("app")).unwrap_err(), TARGET);
    let link = dir.path().join("link.zip");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&path, &link).unwrap();
    #[cfg(windows)]
    fs::write(&link, b"owned").unwrap();
    assert_eq!(new_path(&link).unwrap_err(), TARGET);
    for action in ["cancel", "cancel_mark", "error", "changed", "race"] {
        let (target, worker) = server("github.com", package.path(), ok(&data));
        let job = Job::default();
        let result = package.save_checked(
            &release,
            &path,
            &job,
            |_| {
                if action == "cancel" {
                    job.cancel();
                }
            },
            |host| {
                assert_eq!(host, "github.com");
                target.clone()
            },
            |_, stage, _| {
                match action {
                    "cancel_mark" => {
                        job.cancel();
                        #[cfg(unix)]
                        assert!(!stage.exists());
                    }
                    "error" => return Err(STORAGE.into()),
                    // Same inode, same length. The final digest must describe the file
                    // that will be published, including changes while tagging it.
                    "changed" => fs::OpenOptions::new()
                        .write(true)
                        .open(stage)
                        .unwrap()
                        .write_all(b"!")
                        .unwrap(),
                    "race" => fs::write(&path, b"keep me").unwrap(),
                    _ => panic!(),
                }
                Ok(())
            },
        );
        worker.join().unwrap();
        assert!(job.stage.lock().unwrap().is_none());
        let expected = match action {
            "error" => STORAGE,
            "changed" => VERIFY,
            "race" => TARGET,
            _ => CANCELLED,
        };
        assert_eq!(result.unwrap_err(), expected);
        if action == "race" {
            assert_eq!(new_path(&path).unwrap_err(), TARGET);
            assert_eq!(fs::read(&path).unwrap(), b"keep me");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        } else {
            assert!(!path.exists());
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        }
    }
}

#[test]
fn quitting_while_waiting_for_headers_unlinks_the_staging_path_and_closes_tls() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saved.zip");
    let (release, package) = offer(&valid());
    let (tx, rx) = std::sync::mpsc::channel();
    let (peer, server) = fixture::tls("github.com", move |mut socket| {
        let mut reader = BufReader::new(&mut socket);
        let mut request = String::new();
        while !request.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut request).unwrap(), 0);
        }
        tx.send(()).unwrap();
        match reader.read(&mut [0u8; 1]) {
            Ok(0) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::UnexpectedEof
                ) => {}
            other => panic!("TLS connection remained open: {other:?}"),
        }
    });
    let job = Arc::new(Job::default());
    let mut state = crate::updates::State::default();
    state.download.active = Some(job.clone());
    let client = std::thread::spawn(move || {
        let mut target = TlsTarget::new("github.com".into(), 443);
        target.fixture = Some(peer);
        package.save_checked(
            &release,
            &path,
            &job,
            |_| panic!(),
            |_| target.clone(),
            |_, _, _| panic!(),
        )
    });
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    state.cancel();
    #[cfg(unix)]
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    assert_eq!(client.join().unwrap().unwrap_err(), CANCELLED);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    server.join().unwrap();
}

// Launch Services can keep a record of quarantine events. Only run this
// acceptance test explicitly, using a synthetic origin and a disposable archive.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "macOS Launch Services acceptance test, no network or executable content"]
fn macos_quarantine_web_download_survives_publish() {
    use objc2::rc::autoreleasepool;
    use objc2_core_services::{
        kLSQuarantineDataURLKey, kLSQuarantineTypeKey, kLSQuarantineTypeWebDownload,
    };
    use objc2_foundation::{NSDictionary, NSString, NSURL, NSURLQuarantinePropertiesKey};
    use std::os::fd::AsRawFd;
    const SOURCE: &str = "https://downloads.example.invalid/synthetic-cmspark.zip";
    let directory = tempfile::tempdir().unwrap();
    let destination = directory.path().join("合成验收.zip");
    let bytes = valid();
    let (_, package) = offer(&bytes);
    let mut pending = tempfile::Builder::new()
        .prefix(".cmspark-")
        .suffix(".part")
        .tempfile_in(directory.path())
        .unwrap();
    pending.write_all(&bytes).unwrap();
    pending.as_file().sync_all().unwrap();
    archive::verify_layout(pending.as_file_mut(), package.size).unwrap();
    // SAFETY: the live descriptor and null/zero buffer request only the
    // attribute size. Check that we are not relying on a pre-existing marker.
    let initial = unsafe {
        libc::fgetxattr(
            pending.as_file().as_raw_fd(),
            c"com.apple.quarantine".as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            0,
        )
    };
    assert_eq!(initial, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ENOATTR)
    );
    quarantine(pending.as_file(), pending.path(), SOURCE).unwrap();
    verify_file(pending.as_file_mut(), &package, &Job::default()).unwrap();
    drop(pending.persist_noclobber(&destination).unwrap());

    // Reopen by the final path. Do not use NSURL's cached values or rely on
    // the pre-rename descriptor check in quarantine().
    let file = File::open(&destination).unwrap();
    let mut marker = [0u8; 4096];
    // SAFETY: the descriptor is borrowed from the live File and marker is the
    // writable buffer with exactly the length passed to fgetxattr.
    let count = unsafe {
        libc::fgetxattr(
            file.as_raw_fd(),
            c"com.apple.quarantine".as_ptr(),
            marker.as_mut_ptr().cast(),
            marker.len(),
            0,
            0,
        )
    };
    assert!(count > 0, "missing com.apple.quarantine after publish");
    let data = std::str::from_utf8(&marker[..count as usize]).unwrap();
    assert!(
        data.split(';')
            .next()
            .is_some_and(|s| u32::from_str_radix(s, 16).is_ok_and(|flags| flags != 0))
    );
    assert_eq!(fs::read(&destination).unwrap(), bytes);
    assert_eq!(file.metadata().unwrap().mode() & 0o111, 0);
    autoreleasepool(|_| {
        let url = NSURL::from_file_path(&destination).unwrap();
        let mut value = None;
        // SAFETY: the out parameter is an Objective-C object pointer. Check
        // dictionary and property object types before using those values.
        unsafe {
            url.getResourceValue_forKey_error(&mut value, NSURLQuarantinePropertiesKey)
                .unwrap();
            let value = value.unwrap();
            let fields = value.downcast_ref::<NSDictionary>().unwrap();
            let kind_key: &NSString = kLSQuarantineTypeKey.as_ref();
            let data_key: &NSString = kLSQuarantineDataURLKey.as_ref();
            let kind: &NSString = kLSQuarantineTypeWebDownload.as_ref();
            let class = fields
                .objectForKey(kind_key)
                .expect("missing download type");
            assert_eq!(class.downcast_ref::<NSString>(), Some(kind));
            // LSQuarantine.h documents the data URL as optional. Some macOS
            // releases report the web download type without disclosing the URL.
            if let Some(origin) = fields.objectForKey(data_key) {
                let origin = origin.downcast_ref::<NSURL>().unwrap();
                assert_eq!(origin.absoluteString().unwrap().to_string(), SOURCE);
            }
        }
    });
}

#[cfg(not(target_os = "macos"))]
#[test]
fn reject_foreign_platform_missing_notice_duplicate_entry_or_extra_field() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bad.zip");
    let mut changed_mode = valid();
    let entry = changed_mode
        .windows(4)
        .position(|x| x == b"PK\x01\x02")
        .unwrap();
    changed_mode[entry + 40] ^= 0o111;
    let mut hidden = valid();
    hidden[28] = 1;
    for bytes in [
        zip(&["other.exe", PLIST, "audio-licenses.txt"]),
        zip(&[APP, PLIST]),
        zip(&[APP, PLIST, PLIST]),
        zip(&[APP, PLIST, "audio-licenses.txt", "extra"]),
        changed_mode,
        hidden,
    ] {
        fs::write(&file, &bytes).unwrap();
        let mut source = File::open(&file).unwrap();
        assert!(archive::verify_layout(&mut source, bytes.len() as u64).is_err());
    }
    #[cfg(windows)]
    for name in ["x.zip:a.zip", "CON.zip"] {
        assert_eq!(new_path(&dir.path().join(name)).unwrap_err(), TARGET);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_bundle_requires_signature_resources_unambiguous_names_and_sole_executable() {
    let dir = tempfile::tempdir().unwrap();
    let check = |bytes: Vec<u8>| {
        let file = dir.path().join("structure.zip");
        fs::write(&file, &bytes).unwrap();
        archive::verify_layout(&mut File::open(file).unwrap(), bytes.len() as u64).is_ok()
    };
    assert!(check(valid()));
    for missing in MAC_FILES {
        assert!(!check(zip(&MAC_FILES
            .into_iter()
            .filter(|n| *n != missing)
            .collect::<Vec<_>>())));
    }
    for extra in [
        PLIST,
        "CMspark Native.app/Contents/MacOS/child",
        "CMspark Native.app/Contents/info.plist",
        "__MACOSX/payload",
    ] {
        let mut entries = MAC_FILES.to_vec();
        entries.push(extra);
        assert!(!check(zip(&entries)));
    }
    let mut bad = valid();
    bad[14] ^= 1; // central and local CRC no longer agree
    assert!(!check(bad));
    let mut bad = valid();
    let n = bad.windows(4).position(|x| x == b"PK\x01\x02").unwrap();
    bad[n + 40..n + 42].copy_from_slice(&0o100644u16.to_le_bytes());
    assert!(!check(bad));
}

#[test]
#[ignore = "Explicitly supply the locally built release ZIP"]
fn verify_locally_packaged_release_layout() {
    use crate::updates::tests::{API_RELEASES, RELEASES};
    let path = PathBuf::from(std::env::var_os("CMSPARK_TEST_NATIVE_ARCHIVE").unwrap());
    let name = path.file_name().unwrap().to_str().unwrap();
    assert!(path.symlink_metadata().unwrap().is_file());
    let mut file = File::open(&path).unwrap();
    let size = file.metadata().unwrap().len();
    let version = installed().unwrap();
    let platform = platform().unwrap();
    let checksum = fs::read_to_string(path.with_file_name(format!("{name}.sha256"))).unwrap();
    let sha = checksum.strip_suffix(&format!("  {name}\n")).unwrap();
    // Exercise the same metadata, platform, version, digest and ZIP gates
    // as a desktop upgrading from an earlier version. No network or launch.
    let release = serde_json::json!({
        "id":32,"url":format!("{API_RELEASES}/32"),
        "html_url":format!("{RELEASES}/tag/v{version}"),"tag_name":format!("v{version}"),
        "draft":false,"prerelease":false,"published_at":"2025-01-01T00:00:00Z",
        "assets":[{"name":name,"id":123,"state":"uploaded","size":size,
            "url":format!("{API_RELEASES}/assets/123"),
            "browser_download_url":format!("{RELEASES}/download/v{version}/{name}"),
            "digest":format!("sha256:{sha}")}]
    });
    let remote = Release::parse(&serde_json::to_vec(&release).unwrap(), Some(platform)).unwrap();
    let package = remote.package_for(Version(0, 0, 0), platform).unwrap();
    assert_eq!(
        format!("https://github.com{}", package.path()),
        release["assets"][0]["browser_download_url"]
    );
    assert_eq!(checksum, format!("{}\n", remote.checksum().unwrap()));
    verify_file(&mut file, &package, &Job::default()).unwrap();
    archive::verify_layout(&mut file, package.size).unwrap();
}

#[cfg(not(target_os = "macos"))]
#[test]
#[ignore = "Tests the platform download marker on a disposable file"]
fn native_marker_survives_publication_without_changing_the_archive() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("test.zip");
    let body = valid();
    let (release, package) = offer(&body);
    let (origin, server) = server("github.com", package.path(), ok(&body));
    package
        .save_checked(
            &release,
            &dest,
            &Job::default(),
            |_| {},
            |_| origin.clone(),
            quarantine,
        )
        .unwrap();
    server.join().unwrap();
    assert_eq!(fs::read(&dest).unwrap(), body);
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let file = File::open(dest).unwrap();
        let mut bytes = [0u8; 512];
        // SAFETY: the output buffer and borrowed descriptor are live for this call.
        let n = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                c"user.xdg.origin.url".as_ptr(),
                bytes.as_mut_ptr().cast(),
                bytes.len(),
            )
        };
        assert!(n > 0);
        assert_eq!(
            &bytes[..n as usize],
            format!("https://github.com{}", package.path()).as_bytes()
        );
    }
    #[cfg(windows)]
    {
        let mut zone = dest.into_os_string();
        zone.push(":Zone.Identifier");
        assert!(
            fs::read_to_string(zone)
                .unwrap()
                .lines()
                .any(|s| matches!(s, "ZoneId=3" | "ZoneId=4"))
        );
    }
}
