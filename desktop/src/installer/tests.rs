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
