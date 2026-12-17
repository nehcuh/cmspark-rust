use super::*;

pub(super) fn fixture() -> (tempfile::TempDir, Paths) {
    let tmp = crate::store::private_test_dir();
    let paths = Paths::new(|k| Some(tmp.path().join("User Profile").join(k))).unwrap();
    (tmp, paths)
}
pub(super) fn install(p: &Paths, version: &str, bin: &[u8]) -> Result<()> {
    apply(
        Action::Install,
        p,
        Some((Version::parse(version).unwrap(), bin.to_vec())),
    )
}

fn legacy_icon(p: &Paths) -> (Receipt, String) {
    let (mut state, old) = Receipt::load(p).unwrap();
    publish(&p.icon(), b"legacy", Some(&state.icon), false).unwrap();
    state.icon = sha(b"legacy");
    let saved = state.save(p, Some(&old)).unwrap();
    assert!(
        !fs::read_to_string(p.receipt())
            .unwrap()
            .contains("next_icon")
    );
    (state, saved)
}

#[test]
fn upgrade_and_same_binary_reinstall_refresh_the_owned_launcher_icon() {
    let (_tmp, p) = fixture();
    install(&p, "1.0.0", b"first").unwrap();
    let menu = fs::read(&p.link).unwrap();
    for _ in 0..2 {
        legacy_icon(&p);
        assert!(install(&p, "0.9.0", b"older").is_err());
        assert_eq!(fs::read(p.icon()).unwrap(), b"legacy");
        install(&p, "2.0.0", b"second").unwrap();
        let (state, _) = Receipt::load(&p).unwrap();
        assert_eq!(state.icon, sha(IMAGE));
        assert!(state.next_icon.is_none());
        assert!(fs::read(p.icon()).unwrap() == IMAGE);
        assert_eq!(fs::read(&p.link).unwrap(), menu);
    }
    apply(Action::Rollback, &p, None).unwrap();
    assert_eq!(fs::read(p.program()).unwrap(), b"first");
    assert!(fs::read(p.icon()).unwrap() == IMAGE);
    apply(Action::Uninstall, &p, None).unwrap();
    assert!(!p.icon().exists());
}

#[test]
fn interrupted_icon_publication_accepts_either_side_of_the_atomic_replace() {
    for replaced in [false, true] {
        for action in [Action::Install, Action::Rollback, Action::Uninstall] {
            let (_tmp, p) = fixture();
            install(&p, "1.0.0", b"first").unwrap();
            install(&p, "2.0.0", b"second").unwrap();
            let (mut state, old) = legacy_icon(&p);
            state.next_icon = Some(sha(IMAGE));
            state.save(&p, Some(&old)).unwrap();
            if replaced {
                publish(&p.icon(), IMAGE, Some(&state.icon), false).unwrap();
            }
            match action {
                Action::Install => install(&p, "2.0.0", b"second").unwrap(),
                Action::Rollback => apply(action, &p, None).unwrap(),
                Action::Uninstall => {
                    apply(action, &p, None).unwrap();
                    assert!(!p.receipt().exists() && !p.icon().exists());
                    continue;
                }
            }
            let (settled, _) = Receipt::load(&p).unwrap();
            assert!(settled.next_icon.is_none());
            let expected = if replaced || action == Action::Install {
                IMAGE
            } else {
                b"legacy"
            };
            assert_eq!(settled.icon, sha(expected));
            assert_eq!(
                settled.current.version,
                if action == Action::Install {
                    "2.0.0"
                } else {
                    "1.0.0"
                }
            );
        }
    }
}

#[test]
fn foreign_icon_and_untrusted_pending_hash_block_install_and_removal() {
    let foreign: &[u8] = b"foreign";
    for (pending, data) in [
        (None, IMAGE),
        (None, foreign),
        (Some(sha(IMAGE)), foreign),
        (Some(sha(foreign)), foreign),
    ] {
        let (_tmp, p) = fixture();
        install(&p, "1.0.0", b"first").unwrap();
        let (mut state, old) = legacy_icon(&p);
        state.next_icon = pending;
        let receipt = state.save(&p, Some(&old)).unwrap();
        fs::write(p.icon(), data).unwrap();
        assert!(install(&p, "2.0.0", b"second").is_err());
        assert!(apply(Action::Uninstall, &p, None).is_err());
        assert!(fs::read(p.icon()).unwrap() == data);
        assert_eq!(sha(&fs::read(p.receipt()).unwrap()), receipt);
        assert_eq!(fs::read(p.program()).unwrap(), b"first");
    }
}

#[test]
fn install_upgrade_rollback_and_removal_never_touch_the_workspace() {
    let (_temp, p) = fixture();
    install(&p, "1.0.1", b"old").unwrap();
    let menu = bytes(&p.link, 1024 * 1024).unwrap();
    #[cfg(target_os = "linux")]
    assert!(
        String::from_utf8(menu.clone())
            .unwrap()
            .contains(&format!("Exec=\"{}\"\n", p.program().display()))
    );
    #[cfg(windows)]
    assert_eq!(&menu[..4], &[76, 0, 0, 0]);
    assert!(apply(Action::Rollback, &p, None).is_err());
    let db = crate::Store::open(&p.data).unwrap();
    db.set("thread-label", "preserve").unwrap();
    assert_eq!(install(&p, "1.0.2", b"new").unwrap_err(), LOCKED);
    assert_eq!(apply(Action::Uninstall, &p, None).unwrap_err(), LOCKED);
    drop(db);
    let original = fs::read(p.data.join("conversations.sqlite3")).unwrap();
    let unrelated = p.root.join("foreign");
    fs::write(&unrelated, b"untouched").unwrap();
    install(&p, "1.0.2", b"new").unwrap();
    install(&p, "1.0.2", b"new").unwrap();
    assert_eq!(fs::read(p.program()).unwrap(), b"new");
    assert_eq!(fs::read(&p.link).unwrap(), menu);
    assert!(install(&p, "1.0.1", b"old").is_err());
    apply(Action::Rollback, &p, None).unwrap();
    assert_eq!(fs::read(p.program()).unwrap(), b"old");
    install(&p, "1.1.0", b"latest").unwrap();
    assert_eq!(fs::read(p.program()).unwrap(), b"latest");
    apply(Action::Uninstall, &p, None).unwrap();
    for path in [p.program(), p.icon(), p.receipt(), p.link] {
        assert!(!exists(&path).unwrap());
    }
    assert_eq!(fs::read(unrelated).unwrap(), b"untouched");
    assert_eq!(
        fs::read(p.data.join("conversations.sqlite3")).unwrap(),
        original
    );
}

#[test]
fn interrupted_replacement_is_resolved_only_from_recorded_binary_hashes() {
    for did_replace in [false, true] {
        let (_tmp, p) = fixture();
        install(&p, "1.0.0", b"first").unwrap();
        let (mut state, old) = Receipt::load(&p).unwrap();
        publish(&p.backup(&state.current), b"first", None, false).unwrap();
        state.next = Some(Revision {
            version: "1.0.1".into(),
            sha: sha(b"second"),
        });
        state.save(&p, Some(&old)).unwrap();
        if did_replace {
            publish(&p.program(), b"second", Some(&state.current.sha), true).unwrap();
        }
        install(&p, "2.0.0", b"final").unwrap();
        apply(Action::Rollback, &p, None).unwrap();
        assert_eq!(
            fs::read(p.program()).unwrap(),
            if did_replace {
                b"second".as_slice()
            } else {
                b"first"
            }
        );
    }
}

#[test]
fn foreign_menu_tampered_backup_and_replaced_binary_are_never_overwritten() {
    let (_tmp, p) = fixture();
    platform::prepare(p.link.parent().unwrap(), true, false).unwrap();
    fs::write(&p.link, b"foreign").unwrap();
    assert!(install(&p, "1.0.0", b"test").is_err());
    assert!(!exists(&p.program()).unwrap());
    assert_eq!(fs::read(&p.link).unwrap(), b"foreign");
    fs::remove_file(&p.link).unwrap();
    install(&p, "1.0.0", b"test").unwrap();
    install(&p, "1.0.1", b"next").unwrap();
    let (state, _) = Receipt::load(&p).unwrap();
    let prior = p.backup(state.prior.as_ref().unwrap());
    fs::write(&prior, b"changed").unwrap();
    assert!(apply(Action::Rollback, &p, None).is_err());
    assert_eq!(fs::read(p.program()).unwrap(), b"next");
    fs::write(prior, b"test").unwrap();
    fs::write(p.program(), b"another app").unwrap();
    assert!(apply(Action::Uninstall, &p, None).is_err());
    assert!(install(&p, "1.1.0", b"third").is_err());
    assert_eq!(fs::read(p.program()).unwrap(), b"another app");
}

#[cfg(target_os = "linux")]
#[test]
fn path_expansion_and_symlinked_menu_are_rejected() {
    let (tmp, p) = fixture();
    let escaped = Paths::new(|_| Some(tmp.path().join("$HOME %U"))).unwrap();
    assert!(install(&escaped, "1.0.0", b"test").is_err());
    assert!(!escaped.program().exists());
    let foreign = tmp.path().join("unrelated");
    fs::create_dir(&foreign).unwrap();
    let menu = p.link.parent().unwrap();
    platform::prepare(menu.parent().unwrap(), true, false).unwrap();
    std::os::unix::fs::symlink(&foreign, menu).unwrap();
    assert!(install(&p, "1.0.0", b"test").is_err());
    assert_eq!(fs::read_dir(foreign).unwrap().count(), 0);
}

#[test]
fn running_portable_app_leaves_no_installation_files() {
    let (_tmp, p) = fixture();
    let _db = crate::Store::open(&p.data).unwrap();
    assert_eq!(install(&p, "1.0.0", b"test").unwrap_err(), LOCKED);
    assert!(!p.root.exists());
    assert!(!p.link.exists());
}

#[cfg(windows)]
#[test]
fn busy_shortcut_blocks_removal_of_every_file() {
    let (_tmp, p) = fixture();
    install(&p, "1.0.0", b"test").unwrap();
    let held = directory::selected(&p.link, false).unwrap();
    assert_eq!(apply(Action::Uninstall, &p, None).unwrap_err(), LOCKED);
    assert_eq!(fs::read(p.program()).unwrap(), b"test");
    drop(held);
    apply(Action::Uninstall, &p, None).unwrap();
}

/// Only a byte-verified copy of the release image is ever executed.
/// Cargo's own target can be hard-linked to a build artifact.
#[test]
#[ignore = "requires CMSPARK_TEST_NATIVE_BINARY from the verified release build"]
fn verified_release_upgrades_and_rolls_back_distinct_images() {
    use std::{
        env,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    const OLD: &[u8] = b"\0CMspark inert previous image\0";
    const PREVIOUS: &str = "0.0.1";
    let release = PathBuf::from(env::var_os("CMSPARK_TEST_NATIVE_BINARY").expect("release binary"));
    assert!(release.is_absolute() && release.is_file());
    let released = sha(&read(File::open(&release).unwrap(), LIMIT).unwrap());
    let previous = sha(OLD);
    assert_ne!(released, previous);

    let (temp, paths) = fixture();
    let binary = temp.path().join(EXE);
    fs::copy(&release, &binary).unwrap();
    assert_eq!(sha(&bytes(&binary, LIMIT).unwrap()), released);
    let profile = temp.path().join("User Profile");
    install(&paths, PREVIOUS, OLD).unwrap();
    assert_eq!(fs::read(paths.program()).unwrap(), OLD);
    let db = crate::Store::open(&paths.data).unwrap();
    db.set("thread-label", "upgrade fixture").unwrap();
    drop(db);
    let database = paths.data.join("conversations.sqlite3");
    let original = fs::read(&database).unwrap();
    let shortcut = fs::read(&paths.link).unwrap();

    let invoke = |flag: &str| {
        let mut command = Command::new(&binary);
        command
            .arg(flag)
            .current_dir(&profile)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        for key in ["PATH", "SystemRoot", "WINDIR", "LD_LIBRARY_PATH"] {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
        }
        for key in [
            "USERPROFILE",
            "HOME",
            "APPDATA",
            "LOCALAPPDATA",
            "TMP",
            "TEMP",
            "TMPDIR",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
        ] {
            let path = profile.join(key);
            fs::create_dir_all(&path).unwrap();
            command.env(key, path);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut child = command.spawn().unwrap();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if Instant::now() <= deadline => {
                    assert!(status.success(), "{flag} failed with {status}");
                    break;
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                result => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("{flag} did not finish within 15 seconds: {result:?}");
                }
            }
        }
        assert!(fs::read(&database).unwrap() == original);
        assert!(fs::read(&paths.link).unwrap() == shortcut);
        let (state, _) = Receipt::load(&paths).unwrap();
        assert!(state.next.is_none());
        assert_eq!(
            sha(&bytes(&paths.program(), LIMIT).unwrap()),
            state.current.sha
        );
        let backup = state.prior.as_ref().expect("previous image");
        assert_eq!(
            sha(&bytes(&paths.backup(backup), LIMIT).unwrap()),
            backup.sha
        );
        state
    };

    let upgraded = invoke("--install-user");
    assert_eq!(upgraded.current.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(upgraded.current.sha, released);
    let prior = upgraded.prior.unwrap();
    assert_eq!(prior.version, PREVIOUS);
    assert_eq!(prior.sha, previous);
    assert_eq!(fs::read(paths.backup(&prior)).unwrap(), OLD);

    let reverted = invoke("--rollback-user");
    assert_eq!(reverted.current.version, PREVIOUS);
    assert_eq!(reverted.current.sha, previous);
    assert_eq!(fs::read(paths.program()).unwrap(), OLD);
    let saved = reverted.prior.unwrap();
    assert_eq!(saved.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(saved.sha, released);
    assert!(!paths.backup(&prior).exists());
}
