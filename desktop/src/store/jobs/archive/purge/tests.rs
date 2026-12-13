use super::*;
use crate::store::{jobs::extension::Writer, private_test_dir};
use std::fs;

fn archived(db: &Store) -> (u64, PathBuf) {
    let dir = db.meeting_dir().unwrap();
    let file = Writer::stage(&dir, Kind::Transcribe, "[1] Synthetic").unwrap();
    file.commit(db, false).unwrap();
    file.commit(db, true).unwrap();
    drop(file);
    let job = db.jobs(true, 1).unwrap().remove(0);
    db.move_archive(
        &db.plan_archive(job.id, false).unwrap(),
        &AtomicBool::default(),
    )
    .unwrap();
    (job.id, job.path(&dir).unwrap())
}

#[test]
fn refuses_changed_files_links_and_shared_names_before_removing_anything() {
    let root = private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let stop = AtomicBool::default();
    let (id, path) = archived(&db);
    let preview = db.plan_purge(id, &stop).unwrap();
    let original = path.with_extension("keep");
    fs::rename(&path, &original).unwrap();
    fs::write(&path, "replacement").unwrap();
    assert!(db.purge_meeting(&preview, &stop).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
    fs::remove_file(&path).unwrap();
    fs::rename(&original, &path).unwrap();
    let hard = path.with_extension("link");
    fs::hard_link(&path, &hard).unwrap();
    assert!(db.plan_purge(id, &stop).is_err());
    fs::remove_file(&hard).unwrap();
    #[cfg(unix)]
    {
        fs::rename(&path, &original).unwrap();
        std::os::unix::fs::symlink(&original, &path).unwrap();
        assert!(db.plan_purge(id, &stop).is_err());
        fs::remove_file(&path).unwrap();
        fs::rename(&original, &path).unwrap();
    }
    db.db.execute("INSERT INTO native_jobs(kind,started,state,file) SELECT kind,started,'done',file FROM native_jobs WHERE id=?",[id]).unwrap();
    assert!(db.plan_purge(id, &stop).is_err());
    assert!(path.is_file() && db.plan_archive(id, true).is_ok());
}

#[test]
fn refused_delete_or_restored_family_never_crosses_the_file_boundary() {
    let root = private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let stop = AtomicBool::default();
    let (id, path) = archived(&db);
    let before = fs::read(&path).unwrap();
    let plan = db.plan_purge(id, &stop).unwrap();
    db.db.execute_batch("CREATE TRIGGER reject BEFORE DELETE ON native_jobs BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(db.purge_meeting(&plan, &stop).is_err());
    assert_eq!(db.job(id).unwrap().state, "archived");
    db.db.execute_batch("DROP TRIGGER reject").unwrap();
    db.move_archive(&db.plan_archive(id, true).unwrap(), &stop)
        .unwrap();
    assert!(db.purge_meeting(&plan, &stop).is_err());
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn an_interrupted_purge_needs_a_new_confirmation_and_never_follows_a_replacement() {
    let root = private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let stop = AtomicBool::default();
    let (id, path) = archived(&db);
    let plan = db.plan_purge(id, &stop).unwrap();
    db.journal_purge(&plan, &stop).unwrap();
    let staged = plan.path.join(plan.items[0].pending());
    drop((db, plan));
    let db = Store::open(root.path()).unwrap();
    assert!(db.plan_archive(id, true).is_err());
    assert!(db.jobs(true, 1).unwrap().is_empty());
    assert!(db.jobs_view(true, 1, true).unwrap()[0].purging());
    assert!(path.exists());
    fs::rename(&path, &staged).unwrap();
    fs::write(&path, "foreign").unwrap();
    assert!(db.plan_purge(id, &stop).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "foreign");
    fs::remove_file(&path).unwrap();
    #[cfg(windows)]
    fs::rename(&staged, &path).unwrap();
    let retry = db.plan_purge(id, &stop).unwrap();
    assert!(retry.retry && retry.detail().contains("中断"));
    db.purge_meeting(&retry, &stop).unwrap();
    assert!(!path.exists() && !staged.exists());
    assert!(db.job(id).is_err());
}

#[test]
fn already_removed_after_journal_commit_can_finish_without_a_second_deletion() {
    let root = private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let stop = AtomicBool::default();
    let (id, path) = archived(&db);
    let plan = db.plan_purge(id, &stop).unwrap();
    db.journal_purge(&plan, &stop).unwrap();
    fs::remove_file(&path).unwrap();
    let retry = db.plan_purge(id, &stop).unwrap();
    assert!(retry.detail().contains("待删除 0 个文件"));
    db.purge_meeting(&retry, &stop).unwrap();
    assert!(db.job(id).is_err());
}
