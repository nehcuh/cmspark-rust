use super::*;
use std::{fs, os::unix::fs::symlink, path::PathBuf};
use tempfile::TempDir;

fn fixture() -> (TempDir, PathBuf) {
    let temp = tempfile::Builder::new()
        .prefix("library-fixture-")
        .tempdir()
        .unwrap();
    let root = temp.path().canonicalize().unwrap().join("资料");
    fs::create_dir(&root).unwrap();
    (temp, root)
}

fn open(root: &Path) -> Library {
    Library::open(root, &AtomicBool::new(false)).unwrap()
}

#[test]
fn search_uses_only_the_chosen_snapshot_and_diagnostics_hide_the_content() {
    fn send<T: Send>() {}
    send::<Library>();
    let (_temp, root) = fixture();
    let sub = root.join("Project");
    fs::create_dir(&sub).unwrap();
    fs::write(root.join("welcome.TXT"), "Ready").unwrap();
    let path = sub.join("Roadmap.MARKDOWN");
    fs::write(&path, "\u{feff}下一步\nPlan Alpha").unwrap();
    fs::write(root.join("ignored.json"), "Alpha").unwrap();
    let library = open(&root);
    assert!(!library.limited());
    assert_eq!(library.name(), "资料");
    assert_eq!(library.search(""), [0, 1]);
    assert_eq!(library.search("  PROJECT/roadmap "), [0]);
    assert_eq!(library.search("下一步"), [0]);
    assert_eq!(library.search("ALPHA"), [0]);
    assert_eq!(library.search("ready"), [1]);
    assert_eq!(library.title(0), "Project/Roadmap.MARKDOWN");
    fs::remove_file(&path).unwrap();
    symlink(root.join("welcome.TXT"), &path).unwrap();
    assert_eq!(library.text(0), "下一步\nPlan Alpha");
    assert_eq!(library.title(usize::MAX), "");
    assert_eq!(library.text(2), "");
    let debug = format!("{library:?}");
    assert!(!debug.contains("资料") && !debug.contains("Roadmap") && !debug.contains("Alpha"));
}

#[test]
fn root_requires_a_real_authorized_directory_and_cancellation_returns_no_snapshot() {
    let (tmp, root) = fixture();
    let stop = AtomicBool::new(false);
    let alias = tmp.path().join("alias");
    symlink(&root, &alias).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("leaf.txt"), "not a directory").unwrap();
    for unsafe_path in [
        alias.clone(),
        alias.join("sub"),
        root.join("leaf.txt"),
        root.join("sub/.."),
        root.join("../资料"),
        PathBuf::from("relative"),
    ] {
        assert_eq!(Library::open(&unsafe_path, &stop).unwrap_err(), UNAVAILABLE);
    }
    for denied in [
        "/",
        "/Users",
        "/private/etc/conf",
        "/UsR/local",
        "/Users/Someone/.ssh",
        "/Users/Someone/Library/Mail",
        "/Volumes/Public/Keychains",
        "/users/a/.cmspark-agent/models",
    ] {
        assert!(policy::root(Path::new(denied)).is_none());
    }
    stop.store(true, Ordering::Release);
    assert_eq!(Library::open(&root, &stop).unwrap_err(), STOPPED);
}

#[test]
fn symlinks_hard_links_special_files_and_hidden_entries_are_not_opened() {
    let (tmp, root) = fixture();
    let outside = tmp.path().join("outside.md");
    fs::write(&outside, "outside").unwrap();
    symlink(&outside, root.join("link.txt")).unwrap();
    symlink(tmp.path(), root.join("loop")).unwrap();
    fs::hard_link(&outside, root.join("hard.md")).unwrap();
    let hidden = root.join(".folder");
    fs::create_dir(&hidden).unwrap();
    fs::write(hidden.join("file.md"), "hidden").unwrap();
    fs::write(root.join(".note.txt"), "hidden").unwrap();
    let fifo =
        std::ffi::CString::new(root.join("pipe.txt").as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: create a private FIFO in this test's temporary directory.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let library = open(&root);
    assert!(library.is_empty() && library.limited());
    assert_eq!(fs::read_to_string(outside).unwrap(), "outside");
}

#[test]
fn binary_or_sensitive_data_never_reaches_titles_or_text_search() {
    let (_tmp, root) = fixture();
    for file in [
        "Credentials.md",
        "prod.ENV.txt",
        "id_rsa.txt",
        "API_Key.md",
        "密码.txt",
        "GHp_12345678901234567890.md",
        "safe\u{202e}name.txt",
    ] {
        fs::write(root.join(file), "rejected").unwrap();
    }
    for (i, body) in [
        "-----BEGIN OPENSSH PRIVATE KEY-----\nmissing footer",
        "sk-0123456789",
        "GHP_12345678901234567890",
        "github_pat_abcdefghijklmnopqrst",
        "xoxp-12345678",
        "AKIA0123456789ABCDEF",
        "Authorization: BEARER example",
        "api-key = example",
        r#"{"password": "example"}"#,
        "密钥：示例",
        "\u{1b}[0m",
        "a\0b",
    ]
    .iter()
    .enumerate()
    {
        fs::write(root.join(format!("item{i}.txt")), body).unwrap();
    }
    fs::write(root.join("invalid.md"), [0xc3, 0x28]).unwrap();
    fs::write(root.join("valid.md"), "Public documentation").unwrap();
    let library = open(&root);
    assert_eq!(library.len(), 1);
    assert!(library.limited());
    assert_eq!(library.title(0), "valid.md");
    assert!(library.search("example").is_empty());
}

#[test]
fn replaced_entries_open_handles_and_ancestors_fail_identity_checks() {
    let (_tmp, root) = fixture();
    let path = root.join("item.md");
    fs::write(&path, "original").unwrap();
    let snapshot = directory::Root::open(&root).unwrap();
    let parent = &snapshot.directory;
    let mut listing = directory::Listing::new(parent).unwrap();
    let entry = listing.next().unwrap().unwrap();
    let child = entry.inspect(parent).unwrap();
    let file = child.open(parent).unwrap();
    assert!(child.unchanged(parent, &file));
    fs::rename(&path, root.join("original.md")).unwrap();
    fs::write(&path, "replaced").unwrap();
    assert!(entry.inspect(parent).is_none());
    assert!(child.open(parent).is_none());
    assert!(!child.unchanged(parent, &file));
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    let nested = directory::Root::open(&sub).unwrap();
    let moved = root.with_file_name("moved");
    fs::rename(&root, &moved).unwrap();
    fs::create_dir(&root).unwrap();
    fs::rename(moved.join("sub"), &sub).unwrap();
    assert!(!nested.unchanged(&sub));
}

#[test]
fn single_file_and_depth_limits_skip_whole_entries() {
    let (_tmp, root) = fixture();
    let mut deepest = root.clone();
    for _ in 0..MAX_DEPTH {
        deepest.push("level");
    }
    fs::create_dir_all(deepest.join("extra")).unwrap();
    fs::write(deepest.join("extra/too-deep.txt"), "blocked").unwrap();
    fs::write(deepest.join("allowed.md"), "visible").unwrap();
    fs::write(root.join("oversized.md"), vec![b'a'; MAX_FILE + 1]).unwrap();
    let library = open(&root);
    assert!(library.limited());
    assert_eq!(library.len(), 1);
    assert_eq!(library.text(0), "visible");
}

#[test]
fn exhausted_budgets_stop_enumeration_and_count_invalid_data_too() {
    let (_tmp, root) = fixture();
    let mut library = open(&root);
    for i in 0..3 {
        fs::write(root.join(format!("item{i}.txt")), [0, 0, 0]).unwrap();
    }
    let directory = directory::Root::open(&root).unwrap().directory;
    let mut scan = Scan {
        library: &mut library,
        stop: &AtomicBool::new(false),
        entries: 0,
        bytes: MAX_BYTES - 4,
    };
    scan.visit(&directory, "", 0).unwrap();
    assert_eq!(scan.bytes, MAX_BYTES - 1);
    assert_eq!(scan.entries, 3);
    assert!(scan.library.limited() && scan.library.is_empty());
    scan.entries = MAX_ENTRIES - 1;
    scan.bytes = 0;
    let directory = directory::Root::open(&root).unwrap().directory;
    scan.visit(&directory, "", 0).unwrap();
    assert_eq!(scan.entries, MAX_ENTRIES);
    assert_eq!(scan.bytes, 3);
}

#[test]
fn document_limit_is_reported_and_entries_are_not_partially_imported() {
    let (_tmp, root) = fixture();
    for i in 0..=MAX_DOCUMENTS {
        fs::write(root.join(format!("note{i}.md")), "complete").unwrap();
    }
    let library = open(&root);
    assert_eq!(library.search("complete").len(), MAX_DOCUMENTS);
    assert!(library.limited());
}

#[test]
fn finder_hidden_ancestors_cannot_be_bypassed_by_selecting_a_descendant() {
    use std::os::fd::AsRawFd;
    let (_tmp, root) = fixture();
    let vault = root.join("hidden");
    let notes = vault.join("notes");
    fs::create_dir_all(&notes).unwrap();
    fs::write(notes.join("doc.md"), "hidden").unwrap();
    let directory = File::open(vault).unwrap();
    // SAFETY: only set Finder's hidden bit on a disposable test directory.
    assert_eq!(
        unsafe { libc::fchflags(directory.as_raw_fd(), libc::UF_HIDDEN) },
        0
    );
    assert!(open(&root).is_empty());
    assert!(Library::open(&notes, &AtomicBool::new(false)).is_err());
}
