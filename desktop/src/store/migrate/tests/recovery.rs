use super::*;
thread_local! {
    static INTERRUPT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

pub(in crate::store::migrate) fn interrupt(point: &str) {
    if INTERRUPT.get() == point {
        std::process::exit(79);
    }
}

const PHASE: &str = "CMSPARK_TEST_IMPORT_STOP";

// Only the isolated test child arms the hook. process::exit skips every
// Rust destructor, including the SQLite transaction and all staged files.
#[test]
fn interrupt_import_child() {
    let Ok(point) = std::env::var(PHASE) else {
        return;
    };
    let point = ["copy", "staged", "published", "before_commit", "committed"]
        .into_iter()
        .find(|p| *p == point)
        .unwrap();
    let base = std::env::current_dir().unwrap().canonicalize().unwrap();
    let source = base.join(".cmspark-agent");
    assert!(source.join(MEETING).join(RECORDING).exists());
    let db = Store::open(&base.join("native")).unwrap();
    let stop = AtomicBool::default();
    let plan = db
        .migration_target(false)
        .unwrap()
        .preview(source, &stop)
        .unwrap();
    INTERRUPT.set(point);
    db.migration_target(true)
        .unwrap()
        .import(plan, true, &stop)
        .unwrap();
    panic!("expected worker exit at {point}");
}

fn interrupted(point: &str) -> tempfile::TempDir {
    let Fixture {
        db, _temp: temp, ..
    } = Fixture::new();
    drop(db);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .current_dir(temp.path())
        .env(PHASE, point)
        .args([
            "--exact",
            "store::migrate::tests::recovery::interrupt_import_child",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert_eq!(
        child.status.code(),
        Some(79),
        "{} {}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    temp
}

fn files(base: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(base.join("Meetings"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    files
}

#[test]
fn reopen_reconciles_copy_staging_publication_and_both_sides_of_commit() {
    for (point, partial, published) in [
        ("copy", 1, 0),
        ("staged", 3, 0),
        ("published", 2, 1),
        ("before_commit", 0, 3),
        ("committed", 0, 3),
    ] {
        let temp = interrupted(point);
        let base = temp.path().join("native");
        let original = files(&base);
        let parts = original
            .iter()
            .filter(|path| path.extension().unwrap() == "part")
            .count();
        assert_eq!(
            (parts, original.len() - parts),
            (partial, published),
            "{point}"
        );
        if point == "copy" {
            assert_eq!(fs::metadata(&original[0]).unwrap().len(), 44);
        }
        let lock = base.join("native.lock");
        assert!(lock.metadata().unwrap().len() > 0);
        let source = temp.path().canonicalize().unwrap().join(".cmspark-agent");
        let before = fs::read(source.join(MEETING).join(RECORDING)).unwrap();
        for _ in 0..2 {
            let db = Store::open(&base).unwrap();
            assert_eq!(lock.metadata().unwrap().len(), 0);
            if point == "committed" {
                assert_eq!(files(&base), original);
                assert_eq!(db.jobs(true, 10).unwrap().len(), 3);
                assert_eq!(db.list("", false).unwrap().len(), 1);
                assert_eq!(db.get("model").unwrap().as_deref(), Some("fixture-only"));
            } else {
                assert!(files(&base).is_empty(), "{point}");
                assert!(db.jobs(true, 10).unwrap().is_empty());
                assert!(db.list("", false).unwrap().is_empty());
                assert!(save::known(&db.db).unwrap().is_empty());
                assert!(db.get("model").unwrap().is_none());
            }
        }
        assert_eq!(
            fs::read(source.join(MEETING).join(RECORDING)).unwrap(),
            before
        );
        if point != "committed" {
            let db = Store::open(&base).unwrap();
            let stop = AtomicBool::default();
            let plan = db
                .migration_target(false)
                .unwrap()
                .preview(source, &stop)
                .unwrap();
            db.migration_target(true)
                .unwrap()
                .import(plan, false, &stop)
                .unwrap();
            assert_eq!(files(&base).len(), 3);
            assert_eq!(db.jobs(true, 10).unwrap().len(), 3);
        }
    }
}

#[test]
fn recovery_preserves_foreign_names_replacements_and_same_length_edits() {
    for point in ["staged", "before_commit"] {
        let temp = interrupted(point);
        let base = temp.path().join("native");
        let original = files(&base);
        let foreign = base.join("Meetings/.6631cda5-918c-4d69-b605-06cc8d339284.part");
        fs::write(&foreign, "foreign").unwrap();
        let moved = base.join("moved");
        fs::rename(&original[0], &moved).unwrap();
        fs::copy(&moved, &original[0]).unwrap();
        let mut edited = fs::read(&original[1]).unwrap();
        let modified = original[1].metadata().unwrap().modified().unwrap();
        edited[0] ^= 1;
        fs::write(&original[1], &edited).unwrap();
        File::options()
            .write(true)
            .open(&original[1])
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let _db = Store::open(&base).unwrap();
        assert_eq!(fs::read(&original[0]).unwrap(), fs::read(&moved).unwrap());
        assert_eq!(fs::read(&original[1]).unwrap(), edited);
        assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
        assert!(!original[2].exists());
    }
}

#[test]
fn recovery_rejects_damaged_file_proofs_and_shared_files() {
    let temp = interrupted("published");
    let base = temp.path().join("native");
    let original = files(&base);
    let published = original
        .iter()
        .find(|p| p.extension().unwrap() == "wav")
        .unwrap();
    let lock = base.join("native.lock");
    let mut log = fs::read(&lock).unwrap();
    // Corrupt both signatures of the first staged file (the recording).
    log[32] ^= 0x80;
    log[32 + 512] ^= 0x80;
    fs::write(lock, log).unwrap();
    let alias = base.join("alias");
    fs::hard_link(&original[0], &alias).unwrap();
    let _db = Store::open(&base).unwrap();
    assert!(published.exists());
    assert_eq!(fs::read(&original[0]).unwrap(), fs::read(alias).unwrap());
    assert_eq!(files(&base).len(), 2);
}

#[cfg(unix)]
#[test]
fn recovery_does_not_follow_redirects_and_finishes_a_prior_quarantine() {
    let temp = interrupted("staged");
    let base = temp.path().join("native");
    let original = files(&base);
    let undo = original[0].with_extension("undo");
    fs::rename(&original[0], &undo).unwrap();
    let other = base.join("other");
    fs::rename(&original[1], &other).unwrap();
    symlink(&other, &original[1]).unwrap();
    let _db = Store::open(&base).unwrap();
    assert!(!undo.exists());
    assert!(other.is_file() && original[1].is_symlink());
    assert!(!original[2].exists());
}

#[test]
fn a_completed_block_cannot_be_reclaimed_after_truncation_to_an_earlier_prefix() {
    let temp = interrupted("copy");
    let base = temp.path().join("native");
    let part = files(&base).pop().unwrap();
    assert_eq!(part.metadata().unwrap().len(), 44);
    File::options()
        .write(true)
        .open(&part)
        .unwrap()
        .set_len(0)
        .unwrap();
    let _db = Store::open(&base).unwrap();
    assert_eq!(part.metadata().unwrap().len(), 0);
}

#[test]
fn a_replacement_directory_does_not_inherit_the_previous_cleanup_grant() {
    let temp = interrupted("before_commit");
    let base = temp.path().join("native");
    let original = files(&base);
    let previous = base.join("Previous");
    fs::rename(base.join("Meetings"), &previous).unwrap();
    let db = Store::open(&base).unwrap();
    db.meeting_dir().unwrap();
    drop(db);
    for path in &original {
        fs::rename(previous.join(path.file_name().unwrap()), path).unwrap();
    }
    let _db = Store::open(&base).unwrap();
    assert_eq!(files(&base), original);
}
