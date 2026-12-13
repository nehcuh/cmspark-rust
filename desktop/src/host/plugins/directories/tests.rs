use super::{
    AtomicBool, Cancel, Decision, Folder, Instant, Pending, Proposal, Record, STALE, Stage, State,
    Store, Uuid, check_request, copy, json, protect_database,
};
use crate::store::private_test_dir;
use std::{
    fs,
    sync::{Arc, atomic::Ordering},
};

fn fixture() -> (tempfile::TempDir, Folder, Folder) {
    let base = crate::execution::fixture_project();
    let root = base.path().canonicalize().unwrap();
    let new = |label: &str| {
        let path = root.join(label);
        fs::create_dir(&path).unwrap();
        Folder::select(path).unwrap()
    };
    let source = new("input");
    let target = new("output");
    fs::create_dir(source.path.join("info")).unwrap();
    fs::create_dir(source.path.join("empty")).unwrap();
    fs::write(source.path.join("info/start.md"), "one").unwrap();
    fs::write(source.path.join("note.txt"), "two").unwrap();
    (base, source, target)
}
fn advance(db: &Store) {
    let record = Record::load(db).unwrap();
    let Decision::Save(mut next) = Proposal::Advance
        .apply(record, 1, &AtomicBool::new(false))
        .unwrap()
    else {
        panic!()
    };
    next.commit(db).unwrap();
}

#[test]
fn restart_never_advances_the_plan_and_completion_preserves_every_original() {
    let (_base, source, target) = fixture();
    let store = private_test_dir();
    let db = Store::open(store.path()).unwrap();
    let mut r = Record::load(&db).unwrap();
    r.preferred = Some(source.clone());
    let plan = copy::prepare(source.clone(), target.clone(), &AtomicBool::new(false)).unwrap();
    let dest = plan.destination();
    assert_eq!(plan.snapshot.files, 2);
    assert_eq!(plan.snapshot.bytes, 6);
    r.plan = Some(plan);
    r.commit(&db).unwrap();
    drop(db);
    let db = Store::open(store.path()).unwrap();
    assert_eq!(
        Record::load(&db).unwrap().view(None)["migration"]["revision"],
        1
    );
    assert!(!dest.exists());
    advance(&db);
    drop(db);
    let db = Store::open(store.path()).unwrap();
    let after = Record::load(&db).unwrap();
    assert_eq!(after.view(None)["effective"], json!(source.path));
    assert_eq!(after.view(None)["migration"]["revision"], 2);
    assert!(dest.join("empty").is_dir());
    for path in [&source.path, &dest] {
        assert_eq!(
            fs::read_to_string(path.join("info/start.md")).unwrap(),
            "one"
        );
        assert_eq!(fs::read_to_string(path.join("note.txt")).unwrap(), "two");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&dest).unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(
            fs::metadata(dest.join("note.txt"))
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
    }
    advance(&db);
    let persisted = Record::load(&db).unwrap();
    assert_eq!(persisted.view(None)["effective"], json!(dest));
    assert_eq!(
        persisted.view(None)["migration"]["phase"],
        "awaiting_keep_confirmation"
    );
    let current = persisted.plan.as_ref().unwrap();
    assert!(
        current
            .confirm(
                &json!({"revision":3,"migration_id":current.id,"stage":"trash"}),
                false
            )
            .is_err()
    );
    assert!(
        current
            .confirm(&json!({"revision":3,"migration_id":current.id}), true)
            .is_err()
    );
    advance(&db);
    assert!(Record::load(&db).unwrap().plan.is_none());
    assert!(source.path.join("note.txt").is_file());
    assert!(dest.join("note.txt").is_file());
}

#[test]
fn source_target_change_collision_and_cancellation_cannot_replace_the_default() {
    let (_base, source, target) = fixture();
    let stop = AtomicBool::new(false);
    let plan = copy::prepare(source.clone(), target.clone(), &stop).unwrap();
    assert!(copy::advance(plan.clone(), &AtomicBool::new(true)).is_err());
    fs::write(source.path.join("note.txt"), "new").unwrap();
    assert!(copy::advance(plan.clone(), &stop).is_err());
    assert!(!plan.destination().exists());
    fs::write(source.path.join("note.txt"), "two").unwrap();
    let copy = copy::advance(plan.clone(), &stop).unwrap();
    assert!(copy.stage == Stage::Switch);
    fs::write(copy.destination().join("note.txt"), "edited").unwrap();
    assert!(copy::advance(copy.clone(), &stop).is_err());
    assert!(copy::advance(plan, &stop).is_err());
    assert_eq!(
        fs::read_to_string(copy.destination().join("note.txt")).unwrap(),
        "edited"
    );
    let db = Store::memory();
    let mut state = Record::load(&db).unwrap();
    state.preferred = Some(source.clone());
    state.plan = Some(copy.clone());
    let Decision::Save(mut cancelled) = Proposal::Cancel.apply(state, 1, &stop).unwrap() else {
        panic!()
    };
    cancelled.commit(&db).unwrap();
    assert!(cancelled.plan.is_none() && copy.destination().is_dir());
    assert_eq!(cancelled.view(None)["effective"], json!(source.path));
    fs::rename(&target.path, target.path.with_file_name("old")).unwrap();
    fs::create_dir(&target.path).unwrap();
    assert!(target.check().is_err());
    assert!(copy::prepare(source, target, &stop).is_err());
}

#[test]
fn directory_identity_and_bounded_text_policy_reject_unsafe_entries() {
    let (_base, source, target) = fixture();
    let stop = AtomicBool::new(false);
    let prepare = || copy::prepare(source.clone(), target.clone(), &stop);
    assert!(copy::prepare(source.clone(), source.clone(), &stop).is_err());
    let nested = Folder::select(source.path.join("info")).unwrap();
    assert!(copy::prepare(source.clone(), nested, &stop).is_err());
    for (name, body) in [
        ("hidden/.text.txt", "hidden"),
        ("secret.md", "any"),
        ("notes.md", "Password=fixture-secret"),
        ("executable.bin", "payload"),
        ("file.txt", "bad\0data"),
    ] {
        let path = source.path.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        assert!(prepare().is_err());
        fs::remove_file(path).unwrap();
    }
    let path = source.path.join("too-large.md");
    fs::write(&path, vec![b'x'; 512 * 1024 + 1]).unwrap();
    assert!(prepare().is_err());
    fs::remove_file(&path).unwrap();
    #[cfg(unix)]
    {
        fs::hard_link(source.path.join("note.txt"), &path).unwrap();
        assert!(prepare().is_err());
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(target.path.join("out.txt"), &path).unwrap();
        assert!(prepare().is_err());
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target.path, &path).unwrap();
        assert!(Folder::select(path.clone()).is_err());
        fs::remove_file(&path).unwrap();
    }
    assert!(prepare().is_ok());
    assert_eq!(fs::read_dir(target.path).unwrap().count(), 0);
}

#[test]
fn malformed_or_late_proposals_and_thread_reuse_cannot_resurrect_authority() {
    let (_base, source, target) = fixture();
    let db = Store::memory();
    let r = Record::load(&db).unwrap();
    let mut stale = Record::load(&db).unwrap();
    for bad in [
        json!({"type":"project_directory.pick"}),
        json!({"type":"project_directory.pick","config_revision":r.revision,"target":target.path}),
        json!({"type":"project_directory.use_builtin","config_revision":r.revision,"args":["test"]}),
        json!({"type":"project_directory.migration.cancel","migration_id":"obsolete","revision":1}),
        json!({"type":"workspace.pick","purpose":"documents","path":source.path}),
    ] {
        assert!(check_request(&bad, &r).is_err());
    }
    let mut live = Record::load(&db).unwrap();
    db.host_create(&json!({"id":"docs","alias":"docs"}))
        .unwrap();
    let row = db.host_id("docs", false).unwrap();
    live.bind(&db, "docs", row, source.clone()).unwrap();
    assert_eq!(stale.commit(&db).unwrap_err(), STALE);
    let mut thread = db.host_row(row).unwrap();
    live.decorate(&db, &mut thread);
    assert_eq!(thread["workspace_scope"], "documents");
    assert_eq!(thread["workspace_root"], json!(source.path));
    live.unbind(&db, "docs").unwrap();
    let mut thread = db.host_row(row).unwrap();
    Record::load(&db).unwrap().decorate(&db, &mut thread);
    assert!(thread["workspace_root"].is_null());
    assert!(protect_database(&source.path, &source.path.join("app")).is_err());
    assert!(protect_database(&source.path.join("app"), &source.path).is_err());
    let stop = Arc::new(AtomicBool::new(false));
    let mut state = State(Some(Pending {
        ticket: Uuid::new_v4(),
        peer: 1,
        thread: Some(("docs".into(), row, 1)),
        when: Instant::now(),
        stop: Cancel(stop.clone()),
    }));
    state.disconnect(2);
    assert!(!stop.load(Ordering::Acquire));
    state.disconnect(1);
    assert!(stop.load(Ordering::Acquire));
}
