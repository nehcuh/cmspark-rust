use super::super::{Mode, Prepared};
use super::*;
use std::fs;
const DIFF: &str = "summary\n```diff\n--- a/doc.txt\n+++ b/doc.txt\n@@ -1,2 +1,2 @@\n first\n-old\n+new\n--- /dev/null\n+++ b/added.txt\n@@ -0,0 +1 @@\n+added\n```";
fn workspace() -> (tempfile::TempDir, Prepared) {
    #[cfg(windows)]
    let root = super::super::fixture_project();
    #[cfg(unix)]
    let root = crate::store::private_test_dir();
    fs::write(root.path().join("doc.txt"), b"first\r\nold\r\n").unwrap();
    let exe = std::env::current_exe().unwrap();
    let p = Prepared::inspect(Mode::Agent, &exe, root.path(), "[]", "Fixture", "").unwrap();
    (root, p)
}
#[test]
fn exact_preview_no_write_then_atomic_replace_and_create() {
    let (root, p) = workspace();
    let stop = AtomicBool::new(false);
    let review = Draft::parse(DIFF).unwrap().review(&p, &stop).unwrap();
    assert!(review.preview.contains("-old\n+new"));
    assert_eq!(
        fs::read(root.path().join("doc.txt")).unwrap(),
        b"first\r\nold\r\n"
    );
    assert!(!root.path().join("added.txt").exists());
    assert_eq!(review.apply(&stop).unwrap(), 2);
    assert_eq!(
        fs::read(root.path().join("doc.txt")).unwrap(),
        b"first\r\nnew\r\n"
    );
    assert_eq!(fs::read(root.path().join("added.txt")).unwrap(), b"added\n");
    assert_eq!(root.path().read_dir().unwrap().count(), 2);
}

#[test]
fn malformed_or_unsafe_destinations_never_become_proposals() {
    for path in [
        "../file",
        "a//b",
        "a/./b",
        "/root",
        "C:/out",
        "\\windows",
        "a/.git/config",
        "a/.env",
        "link.exe",
        "doc.txt",
        "other:stream",
        "a\u{202e}txt",
    ] {
        assert!(
            Draft::parse(&DIFF.replace("b/added.txt", &format!("b/{path}"))).is_none(),
            "{path}"
        );
    }
    for bad in [
        DIFF.replace("+++ b/doc.txt", "+++ /dev/null"),
        DIFF.replace("-1,2", "-1,4"),
        DIFF.replace("+added", "+Bearer synthetic-super-secret"),
        DIFF.repeat(2),
    ] {
        assert!(Draft::parse(&bad).is_none());
    }
}
#[test]
fn change_cancel_replacement_and_context_mismatch_keep_original_bytes() {
    for attack in ["replace", "hardlink", "write", "add", "cancel", "context"] {
        let (root, p) = workspace();
        let stop = AtomicBool::new(false);
        let file = root.path().join("doc.txt");
        let added = root.path().join("added.txt");
        let review = Draft::parse(DIFF).unwrap().review(&p, &stop).unwrap();
        match attack {
            "replace" => {
                fs::rename(&file, root.path().join("old")).unwrap();
                fs::write(&file, b"first\r\nold\r\n").unwrap();
            }
            "hardlink" => fs::hard_link(&file, root.path().join("other")).unwrap(),
            "write" => fs::write(&file, b"changed").unwrap(),
            "add" => fs::write(&added, b"mine").unwrap(),
            "cancel" => stop.store(true, Ordering::Release),
            _ => {
                let bad = Draft::parse(&DIFF.replace("-old", "-other")).unwrap();
                assert!(bad.review(&p, &stop).is_err());
                continue;
            }
        }
        let old = fs::read(&file).unwrap();
        let other = fs::read(&added).ok();
        assert!(review.apply(&stop).is_err());
        assert_eq!(fs::read(file).unwrap(), old);
        assert_eq!(fs::read(added).ok(), other);
    }
}

#[cfg(unix)]
#[test]
fn final_links_parent_links_executable_and_retargeted_directories_are_rejected() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (root, p) = workspace();
    let stop = AtomicBool::new(false);
    let other = crate::store::private_test_dir();
    let outside = other.path().join("doc.txt");
    fs::write(&outside, "first\nold\n").unwrap();
    let target = root.path().join("doc.txt");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(Draft::parse(DIFF).unwrap().review(&p, &stop).is_err());
    fs::remove_file(&target).unwrap();
    symlink(&outside, &target).unwrap();
    assert!(Draft::parse(DIFF).unwrap().review(&p, &stop).is_err());
    let inner = root.path().join("module");
    fs::create_dir(&inner).unwrap();
    fs::write(inner.join("doc.txt"), "first\nold\n").unwrap();
    let nested = Draft::parse(&DIFF.replace("doc.txt", "module/doc.txt")).unwrap();
    let review = nested.clone().review(&p, &stop).unwrap();
    fs::rename(&inner, root.path().join("moved")).unwrap();
    symlink(other.path(), &inner).unwrap();
    assert!(review.apply(&stop).is_err());
    assert!(nested.review(&p, &stop).is_err());
    assert_eq!(fs::read_to_string(outside).unwrap(), "first\nold\n");
    assert_eq!(
        fs::read_to_string(root.path().join("moved/doc.txt")).unwrap(),
        "first\nold\n"
    );
    assert!(!root.path().join("added.txt").exists());
}
