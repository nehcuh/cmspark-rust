use super::*;

fn enqueue(db: &Store, thread: i64, project: Option<&str>) -> Queued {
    let question = draft(None);
    db.save_acp_draft(thread, project, &question).unwrap();
    let item = db.enqueue_acp(thread, project, &question, "Kimi").unwrap();
    assert!(db.acp_draft(thread, project).unwrap().is_none());
    assert!(db.has_acp_draft(thread).unwrap());
    assert!(!item.claimed);
    item
}

#[test]
fn acp_queue_is_fifo_and_an_uncertain_claim_survives_restart() {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let thread = db.new_acp_thread(None).unwrap();
    let mut first = enqueue(&db, thread, None);
    assert!(db.enqueue_acp(thread, None, &draft(None), "Kimi").is_err());
    let second = enqueue(&db, thread, None);
    assert!(first.id < second.id);
    assert!(db.claim_acp(thread, None, &second).is_err());
    db.claim_acp(thread, None, &first).unwrap();
    assert!(db.claim_acp(thread, None, &first).is_err());
    assert!(db.claim_acp(thread, None, &second).is_err());
    assert!(db.release_acp(thread, None, second.id).is_err());
    db.release_acp(thread, None, first.id).unwrap();
    db.claim_acp(thread, None, &first).unwrap();
    drop(db);

    let db = Store::open(dir.path()).unwrap();
    assert!(db.claim_acp(thread, None, &first).is_err());
    assert!(db.remove_acp(thread, None, &first).is_err());
    assert!(db.take_acp(thread, None, &first).is_err());
    first.claimed = true;
    assert_eq!(
        db.acp_queue(thread, None).unwrap(),
        [first.clone(), second.clone()]
    );
    assert!(db.claim_acp(thread, None, &first).is_err());
    assert!(db.jobs(false, 1).unwrap().is_empty());
    assert!(db.acp_history(thread, None, None).unwrap().is_empty());
    assert_eq!(db.host_history(thread).unwrap()["messages"], json!([]));
    let shared = db.host_list(&json!({})).unwrap().to_string();
    for private in [&first.goal, &first.name, &first.connection_id] {
        assert!(!shared.contains(private.as_str()));
    }
    db.remove_acp(thread, None, &first).unwrap();
    assert!(db.remove_acp(thread, None, &first).is_err());
    db.remove_acp(thread, None, &second).unwrap();
    assert!(!db.has_acp_draft(thread).unwrap());
    // A delayed callback for the last row must not match an identical new one.
    let next = enqueue(&db, thread, None);
    assert!(next.id > second.id);
    assert!(db.remove_acp(thread, None, &second).is_err());
}

#[test]
fn acp_queue_transfers_only_exact_drafts_and_never_overwrites_the_editor() {
    let db = Store::memory();
    let thread = db.new_acp_thread(None).unwrap();
    let old = draft(None);
    for different in [
        Draft {
            goal: "新问题".into(),
            ..draft(None)
        },
        Draft {
            intent: "起草修改".into(),
            ..draft(None)
        },
        Draft {
            connection_id: Some("new".into()),
            ..draft(None)
        },
        draft(Some(2)),
    ] {
        db.save_acp_draft(thread, None, &different).unwrap();
        assert!(db.enqueue_acp(thread, None, &old, "Kimi").is_err());
        assert_eq!(db.acp_draft(thread, None).unwrap(), Some(different));
    }
    for invalid in [
        draft(Some(1)),
        Draft {
            connection_id: None,
            ..draft(None)
        },
        Draft {
            connection_id: Some(" ".into()),
            ..draft(None)
        },
        Draft {
            goal: "字".repeat(3000),
            ..draft(None)
        },
    ] {
        db.save_acp_draft(thread, None, &invalid).unwrap();
        assert!(db.enqueue_acp(thread, None, &invalid, "Kimi").is_err());
        assert_eq!(db.acp_draft(thread, None).unwrap(), Some(invalid));
    }
    assert!(db.acp_queue(thread, None).unwrap().is_empty());
    let mut item = enqueue(&db, thread, None);
    let altered = Queued {
        name: "同名重配".into(),
        ..item.clone()
    };
    assert!(db.claim_acp(thread, None, &altered).is_err());
    assert!(db.remove_acp(thread, None, &altered).is_err());
    db.claim_acp(thread, None, &item).unwrap();
    item.claimed = true;
    db.save_acp_draft(thread, None, &draft(Some(4))).unwrap();
    assert!(db.take_acp(thread, None, &item).is_err());
    assert_eq!(db.acp_draft(thread, None).unwrap(), Some(draft(Some(4))));
    assert_eq!(db.acp_queue(thread, None).unwrap(), [item.clone()]);
    db.save_acp_draft(
        thread,
        None,
        &Draft {
            goal: String::new(),
            ..draft(None)
        },
    )
    .unwrap();
    db.take_acp(thread, None, &item).unwrap();
    assert_eq!(db.acp_draft(thread, None).unwrap(), Some(old));
    assert!(db.acp_queue(thread, None).unwrap().is_empty());
}

#[test]
fn acp_queue_stays_with_its_original_project_and_is_purged_with_the_thread() {
    let db = Store::memory();
    let project = db.quick_create_project("校对", 0).unwrap().0;
    let a = db.new_acp_thread(Some((&project, 1))).unwrap();
    let b = db.new_acp_thread(None).unwrap();
    let selected = Some(project.as_str());
    let first = enqueue(&db, a, selected);
    let second = enqueue(&db, b, None);
    assert!(db.acp_queue(a, None).is_err());
    assert!(db.claim_acp(b, None, &first).is_err());
    assert!(db.remove_acp(b, None, &first).is_err());
    db.db
        .execute("DELETE FROM project_bindings WHERE thread=?", [a])
        .unwrap();
    assert!(db.acp_queue(a, selected).is_err());
    assert!(db.acp_queue(a, None).unwrap().is_empty());
    assert!(db.take_acp(a, None, &first).is_err());
    assert!(db.claim_acp(a, selected, &first).is_err());
    db.db
        .execute(
            "INSERT INTO project_bindings(thread,project_id) VALUES(?,?)",
            params![a, project],
        )
        .unwrap();
    db.db
        .execute("UPDATE host_threads SET trashed=1 WHERE thread=?", [a])
        .unwrap();
    assert!(db.claim_acp(a, selected, &first).is_err());
    assert!(db.acp_queue(a, selected).is_err());
    db.db
        .execute("UPDATE host_threads SET trashed=NULL WHERE thread=?", [a])
        .unwrap();
    assert_eq!(db.acp_queue(a, selected).unwrap(), [first]);
    db.db
        .execute("DELETE FROM threads WHERE id=?", [a])
        .unwrap();
    assert!(!db.has_acp_draft(a).unwrap());
    assert_eq!(db.acp_queue(b, None).unwrap(), [second]);
}

#[test]
fn acp_queue_keeps_the_draft_on_full_queue_or_failed_insert() {
    let db = Store::memory();
    let thread = db.new_acp_thread(None).unwrap();
    let question = draft(None);
    db.save_acp_draft(thread, None, &question).unwrap();
    db.db
        .execute_batch(
            "CREATE TEMP TRIGGER fail_add BEFORE INSERT ON acp_queue
        BEGIN SELECT RAISE(ABORT,'fixture'); END;",
        )
        .unwrap();
    assert!(db.enqueue_acp(thread, None, &question, "Kimi").is_err());
    assert_eq!(db.acp_draft(thread, None).unwrap(), Some(draft(None)));
    db.db.execute_batch("DROP TRIGGER fail_add").unwrap();
    for _ in 0..32 {
        enqueue(&db, thread, None);
    }
    db.save_acp_draft(thread, None, &question).unwrap();
    assert!(db.enqueue_acp(thread, None, &question, "Kimi").is_err());
    assert_eq!(db.acp_queue(thread, None).unwrap().len(), 32);
    assert_eq!(db.acp_draft(thread, None).unwrap(), Some(question));
}
