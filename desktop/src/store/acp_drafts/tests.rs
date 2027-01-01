use super::*;

mod queue;

fn draft(attempted: Option<u64>) -> Draft {
    Draft {
        goal: "私有草稿\n核对第二列".into(),
        intent: "请求仅审查".into(),
        connection_id: Some("local-only".into()),
        attempted,
    }
}

fn launch(db: &Store, thread: i64, job: u64) -> acp_history::Entry {
    let question = draft(Some(job));
    let turn = acp_history::Entry {
        job,
        session: None,
        name: "Kimi".into(),
        connection_id: question.connection_id.clone(),
        intent: question.intent.clone(),
        goal: question.goal.clone(),
        tools: vec![],
        response: None,
        status: "处理中".into(),
    };
    db.save_acp_launch(thread, None, &turn, &[]).unwrap();
    db.save_acp_draft(thread, None, &question).unwrap();
    turn
}

#[test]
fn acp_queued_launch_never_consumes_a_same_text_editor() {
    let db = Store::memory();
    let thread = db.new_acp_thread(None).unwrap();
    let mut turn = launch(&db, thread, 1);
    db.save_acp_draft(thread, None, &draft(None)).unwrap();
    turn.job = 2;
    db.record_acp_launch(thread, None, &turn, &[], false)
        .unwrap();
    assert_eq!(db.acp_draft(thread, None).unwrap(), Some(draft(None)));
    turn.job = 3;
    assert!(
        db.record_acp_launch(thread, None, &turn, &[2], true)
            .is_err()
    );
    assert_eq!(db.acp_draft(thread, None).unwrap(), Some(draft(None)));
    db.record_acp_launch(thread, None, &turn, &[], true)
        .unwrap();
    assert_eq!(db.acp_draft(thread, None).unwrap(), Some(draft(Some(3))));
    turn.status = "已完成".into();
    turn.response = Some("已核对".into());
    db.save_acp_entry(thread, None, &turn).unwrap();
    assert_eq!(db.acp_draft(thread, None).unwrap(), None);
}

#[test]
fn restored_drafts_are_private_and_promote_only_the_requested_project() {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let project = db.quick_create_project("校对", 0).unwrap().0;
    db.save_acp_draft(0, None, &draft(None)).unwrap();
    let in_project = Draft {
        goal: "项目里的问题".into(),
        ..draft(None)
    };
    db.save_acp_draft(0, Some(&project), &in_project).unwrap();
    let thread = db.new_acp_thread(Some((&project, 1))).unwrap();
    assert!(db.move_acp_draft(None, thread).is_err());
    db.move_acp_draft(Some(&project), thread).unwrap();
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    assert_eq!(db.acp_draft(0, None).unwrap(), Some(draft(None)));
    assert!(db.acp_draft(0, Some(&project)).unwrap().is_none());
    assert!(db.acp_draft(thread, None).unwrap().is_none());
    assert!(db.save_acp_draft(thread, None, &draft(None)).is_err());
    assert_eq!(
        db.acp_draft(thread, Some(&project)).unwrap().unwrap(),
        in_project
    );
    assert!(db.has_acp_draft(thread).unwrap());
    assert!(
        !db.host_list(&json!({}))
            .unwrap()
            .to_string()
            .contains(&in_project.goal)
    );
    assert_eq!(db.host_history(thread).unwrap()["messages"], json!([]));
    assert!(db.jobs(false, 1).unwrap().is_empty());
    db.db
        .execute("DELETE FROM threads WHERE id=?", [thread])
        .unwrap();
    assert!(!db.has_acp_draft(thread).unwrap());
    assert!(
        db.save_acp_draft(thread, Some(&project), &in_project)
            .is_err()
    );
}

#[test]
fn only_a_completed_matching_attempt_consumes_a_draft() {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let a = db.new_acp_thread(None).unwrap();
    let b = db.new_acp_thread(None).unwrap();
    let mut old = launch(&db, a, 1);
    let mut delivered = launch(&db, b, 2);
    // The user deliberately entered the same text again in A.
    db.save_acp_draft(a, None, &draft(None)).unwrap();
    for (id, turn) in [(a, &mut old), (b, &mut delivered)] {
        turn.status = "已完成".into();
        turn.response = Some("答复".into());
        db.save_acp_entry(id, None, turn).unwrap();
    }
    assert_eq!(db.acp_draft(a, None).unwrap(), Some(draft(None)));
    assert!(!db.has_acp_draft(b).unwrap());
    let mut failed = launch(&db, a, 3);
    failed.status = "未完成".into();
    db.save_acp_entry(a, None, &failed).unwrap();
    launch(&db, b, 4);
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    assert_eq!(db.acp_draft(a, None).unwrap(), Some(draft(Some(3))));
    assert_eq!(db.acp_draft(b, None).unwrap(), Some(draft(Some(4))));
    assert!(
        db.acp_history(b, None, None)
            .unwrap()
            .last()
            .unwrap()
            .status
            .contains("中断")
    );
    db.save_acp_draft(
        a,
        None,
        &Draft {
            goal: String::new(),
            ..draft(None)
        },
    )
    .unwrap();
    assert!(!db.has_acp_draft(a).unwrap());
    assert!(db.has_acp_draft(b).unwrap());
    assert!(db.jobs(false, 1).unwrap().is_empty());
}
