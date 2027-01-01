use super::*;

fn start(job: u64, session: Option<Uuid>) -> Entry {
    Entry {
        job,
        session,
        name: "外部助手".into(),
        connection_id: None,
        goal: format!("只读核对第 {job} 份文件"),
        intent: "请求仅审查".into(),
        tools: vec![],
        response: None,
        status: "处理中".into(),
    }
}

fn completed(mut turn: Entry) -> Entry {
    turn.tools
        .push("工具 1 · 读取文件 · private.py · 已完成".into());
    turn.response = Some(format!(
        "**第 {} 问**\n\n|键|值|\n|---|---|\n|A|1|",
        turn.job
    ));
    turn.status = "已完成".into();
    turn
}

fn ask(db: &Store, thread: i64, project: Option<&str>, turn: Entry) -> Entry {
    db.save_acp_entry(thread, project, &turn).unwrap();
    let answer = completed(turn);
    db.save_acp_entry(thread, project, &answer).unwrap();
    answer
}

#[test]
fn upgrade_does_not_infer_historical_connection_from_current_name() {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let thread = db.new_acp_thread(None).unwrap();
    let first = ask(&db, thread, None, start(1, None));
    db.db
        .execute_batch("ALTER TABLE acp_history DROP COLUMN connection_id")
        .unwrap();
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    assert_eq!(db.acp_history(thread, None, None).unwrap(), vec![first]);
    let mut next = start(2, None);
    next.connection_id = Some(Uuid::new_v4().to_string());
    let next = ask(&db, thread, None, next);
    let branch = db.fork_acp_history(thread, None, 2).unwrap();
    assert_eq!(
        db.acp_history(branch, None, None)
            .unwrap()
            .last()
            .unwrap()
            .connection_id,
        next.connection_id
    );
}

#[test]
fn restart_keeps_markdown_and_stops_unknown_turns_without_exposing_them_to_chrome() {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let thread = db.new_acp_thread(None).unwrap();
    let session = Some(Uuid::new_v4());
    let first = ask(&db, thread, None, start(1, session));
    let other = start(2, session);
    db.save_acp_entry(thread, None, &other).unwrap();
    drop(db);

    let db = Store::open(dir.path()).unwrap();
    let history = db.acp_history(thread, None, None).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0], first);
    assert_eq!(history[1].goal, other.goal);
    assert!(history[1].status.contains("中断"));
    assert!(history[1].response.is_none());
    assert!(db.save_acp_entry(thread, None, &completed(other)).is_err());
    assert!(db.fork_acp_history(thread, None, 2).is_err());
    assert!(db.acp_receipts(thread).unwrap().is_empty());
    let rows = db.list("", false).unwrap();
    let row = rows.iter().find(|r| r.id == thread).unwrap();
    assert_eq!(row.acp_name.as_deref(), Some(first.name.as_str()));
    assert_eq!(row.title, "ACP 对话");
    assert_eq!(db.host_history(thread).unwrap()["messages"], json!([]));
    let shared = db.host_list(&json!({})).unwrap().to_string();
    for private in [
        &first.goal,
        &first.name,
        &first.tools[0],
        first.response.as_ref().unwrap(),
    ] {
        assert!(!shared.contains(private.as_str()));
    }
}

#[test]
fn paging_uses_the_exclusive_job_cursor_and_ignores_later_insertions() {
    let db = Store::memory();
    let thread = db.new_acp_thread(None).unwrap();
    let session = Some(Uuid::new_v4());
    for n in 1..=43 {
        ask(&db, thread, None, start(2 * n, session));
    }
    let ids = |before| {
        db.acp_history(thread, None, before)
            .unwrap()
            .into_iter()
            .map(|row| row.job)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(None), (23_u64..=43).map(|n| n * 2).collect::<Vec<_>>());
    ask(&db, thread, None, start(88, session));
    assert_eq!(
        ids(Some(46)),
        (2_u64..=22).map(|n| n * 2).collect::<Vec<_>>()
    );
    assert_eq!(ids(Some(4)), vec![2]);
    assert!(ids(Some(0)).is_empty());
}

#[test]
fn only_the_matching_launch_can_settle_once_and_clearing_never_resurrects_it() {
    let db = Store::memory();
    let thread = db.new_acp_thread(None).unwrap();
    let other = db.new_acp_thread(None).unwrap();
    let session = Some(Uuid::new_v4());
    let turn = start(7, session);
    assert!(db.save_acp_entry(0, None, &turn).is_err());
    db.save_acp_entry(thread, None, &turn).unwrap();
    assert!(db.save_acp_entry(other, None, &turn).is_err());
    let answer = completed(turn);
    assert!(db.save_acp_entry(other, None, &answer).is_err());
    let mut wrong = answer.clone();
    wrong.goal.push_str("修改");
    assert!(db.save_acp_entry(thread, None, &wrong).is_err());
    let mut wrong = answer.clone();
    wrong.session = None;
    assert!(db.save_acp_entry(thread, None, &wrong).is_err());
    db.save_acp_entry(thread, None, &answer).unwrap();
    assert!(db.save_acp_entry(thread, None, &answer).is_err());
    let pending = start(8, session);
    db.save_acp_entry(thread, None, &pending).unwrap();
    let receipt = Uuid::new_v4();
    assert!(db.reserve_acp(thread, receipt).unwrap());
    db.exec_sql_for_test(
        "CREATE TEMP TRIGGER keep_second BEFORE DELETE ON acp_history
         WHEN OLD.job=8 BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    assert!(db.clear_acp_history(thread, None).is_err());
    assert_eq!(db.acp_history(thread, None, None).unwrap().len(), 2);
    db.exec_sql_for_test("DROP TRIGGER keep_second;").unwrap();
    db.clear_acp_history(thread, None).unwrap();
    assert!(
        db.save_acp_entry(thread, None, &completed(pending))
            .is_err()
    );
    assert!(db.acp_history(thread, None, None).unwrap().is_empty());
    assert!(db.acp_dispatched(receipt).unwrap());
}

#[test]
fn adding_acp_history_to_a_previous_store_preserves_chat_drafts_and_receipts() {
    let dir = private_test_dir();
    let mut db = Store::open(dir.path()).unwrap();
    let chat = db.begin("更新前的问题", false).unwrap();
    db.delta(chat.ticket, "旧版回答");
    db.finish(chat.ticket, Ok(())).unwrap();
    let thread = db.selected;
    db.save_draft("还没发送").unwrap();
    let receipt = Uuid::new_v4();
    assert!(db.reserve_acp(thread, receipt).unwrap());
    db.settle_acp(thread, receipt, "completed").unwrap();
    // Recreate the last released schema without a journal for desktop ACP.
    db.exec_sql_for_test("DROP TABLE acp_history_quotes; DROP TABLE acp_history;")
        .unwrap();
    drop(db);

    let mut db = Store::open(dir.path()).unwrap();
    db.select(thread).unwrap();
    assert_eq!(db.lines[1].body, "旧版回答");
    assert_eq!(db.draft().unwrap(), "还没发送");
    assert_eq!(
        db.acp_receipts(thread).unwrap()[0]["turn_outcome"],
        "completed"
    );
    assert!(db.acp_history(thread, None, None).unwrap().is_empty());
    ask(&db, thread, None, start(1, None));
    assert_eq!(
        db.host_history(thread).unwrap()["messages"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn project_moves_hide_incompatible_history_and_never_consume_the_main_draft() {
    let mut db = Store::memory();
    let project = db.quick_create_project("项目", 0).unwrap();
    db.set_main_project(0, Some(project.clone()), 1).unwrap();
    db.save_draft("普通主窗口未发送的内容").unwrap();
    let key = Some(project.0.as_str());
    assert!(db.new_acp_thread(Some((&project.0, 0))).is_err());
    assert!(db.list("", false).unwrap().is_empty());
    let thread = db.new_acp_thread(Some((&project.0, 1))).unwrap();
    let first = ask(&db, thread, key, start(1, None));
    assert_eq!(db.selected, 0);
    assert_eq!(db.draft_project.as_ref(), Some(&project));
    assert_eq!(db.draft().unwrap(), "普通主窗口未发送的内容");
    assert!(db.acp_history(thread, None, None).is_err());
    db.select(thread).unwrap();
    db.set_main_project(thread, None, 2).unwrap();
    assert!(db.acp_history(thread, key, None).is_err());
    assert!(db.clear_acp_history(thread, key).is_err());
    assert!(db.save_acp_entry(thread, key, &start(2, None)).is_err());
    assert!(db.fork_acp_history(thread, key, 1).is_err());
    assert!(db.fork_acp_history(thread, None, 1).is_err());
    assert!(db.acp_history(thread, None, None).unwrap().is_empty());
    ask(&db, thread, None, start(3, None));
    db.clear_acp_history(thread, None).unwrap();
    db.set_main_project(thread, Some(project.clone()), 3)
        .unwrap();
    assert_eq!(db.acp_history(thread, key, None).unwrap(), vec![first]);
}

#[test]
fn a_fork_copies_only_completed_question_answer_pairs_in_one_session() {
    let dir = private_test_dir();
    let mut db = Store::open(dir.path()).unwrap();
    let project = db.quick_create_project("工作", 0).unwrap();
    let key = Some(project.0.as_str());
    let thread = db.new_acp_thread(Some((&project.0, 1))).unwrap();
    db.select(thread).unwrap();
    let normal = db.begin("普通对话", false).unwrap();
    db.delta(normal.ticket, "不要复制这条");
    db.finish(normal.ticket, Ok(())).unwrap();
    db.save_draft("未发草稿").unwrap();
    db.host_update(
        thread,
        &json!({"updates":{"tool_whitelist":["read"], "pinned_tabs":[42]}}),
    )
    .unwrap();
    let session = Some(Uuid::new_v4());
    ask(&db, thread, key, start(1, Some(Uuid::new_v4())));
    let mut expected = vec![ask(&db, thread, key, start(2, session))];
    let mut failed = start(3, session);
    db.save_acp_entry(thread, key, &failed).unwrap();
    failed.status = "操作未获授权".into();
    db.save_acp_entry(thread, key, &failed).unwrap();
    assert!(db.fork_acp_history(thread, key, 3).is_err());
    expected.push(ask(&db, thread, key, start(4, session)));
    ask(&db, thread, key, start(5, session));
    ask(&db, thread, key, start(6, None));
    ask(&db, thread, key, start(7, None));
    let original = db.acp_history(thread, key, None).unwrap();
    let fork = db.fork_acp_history(thread, key, 4).unwrap();
    let again = db.fork_acp_history(thread, key, 4).unwrap();
    let isolated = db.fork_acp_history(thread, key, 7).unwrap();
    assert_eq!(db.acp_history(isolated, key, None).unwrap().len(), 1);
    assert_eq!(db.selected, thread);
    assert_eq!(db.draft().unwrap(), "未发草稿");
    for entry in &mut expected {
        entry.tools.clear();
    }
    assert_ne!(
        db.host_row(fork).unwrap()["alias"],
        db.host_row(again).unwrap()["alias"]
    );
    db.clear_acp_history(again, key).unwrap();
    assert_eq!(db.acp_history(thread, key, None).unwrap(), original);
    db.clear_acp_history(thread, key).unwrap();
    drop(db);

    let mut db = Store::open(dir.path()).unwrap();
    db.select(fork).unwrap();
    assert_eq!(
        db.quick_project(&db.public_id(fork).unwrap())
            .unwrap()
            .as_ref(),
        Some(&project)
    );
    assert!(db.lines.is_empty());
    assert!(db.draft().unwrap().is_empty());
    let row = db.host_row(fork).unwrap();
    assert_ne!(row["pinned_tabs"], json!([42]));
    assert_ne!(row["tool_whitelist"], json!(["read"]));
    assert_eq!(db.acp_history(fork, key, None).unwrap(), expected);
    ask(&db, fork, key, start(8, Some(Uuid::new_v4())));
    assert!(db.acp_history(thread, key, None).unwrap().is_empty());
}

#[test]
fn a_partial_copy_rolls_back_the_new_thread_and_project_revision() {
    let db = Store::memory();
    let project = db.quick_create_project("工作", 0).unwrap();
    let key = Some(project.0.as_str());
    let thread = db.new_acp_thread(Some((&project.0, 1))).unwrap();
    let session = Some(Uuid::new_v4());
    ask(&db, thread, key, start(1, session));
    ask(&db, thread, key, start(2, session));
    db.exec_sql_for_test(
        "CREATE TEMP TRIGGER skip_second BEFORE INSERT ON acp_history
         WHEN NEW.job=2 BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    assert!(db.fork_acp_history(thread, key, 2).is_err());
    assert_eq!(db.quick_projects().unwrap().0, 2);
    assert_eq!(db.list("", false).unwrap().len(), 1);
    assert_eq!(db.query_i64_for_test("SELECT count(*) FROM acp_history"), 2);
}

#[test]
fn cleanup_protects_acp_only_threads_and_purge_removes_local_history() {
    let mut db = Store::memory();
    let thread = db.new_acp_thread(None).unwrap();
    let public = db.public_id(thread).unwrap();
    let turn = ask(&db, thread, None, start(1, None));
    let (done, _) = db
        .host_management(&json!({"type":"thread.cleanup_empty"}), |_| true, || true)
        .unwrap();
    assert_eq!(done["deleted_count"], 0);
    assert_eq!(
        db.host_remove(&public, "hard", true).unwrap_err(),
        "not_empty"
    );
    db.select(thread).unwrap();
    let trash = db.trash_selected().unwrap();
    assert_eq!(trash.acp_turns, 1);
    assert!(db.acp_history(thread, None, None).is_err());
    assert!(db.fork_acp_history(thread, None, turn.job).is_err());
    db.change_recycled(&trash, false).unwrap();
    assert_eq!(db.acp_history(thread, None, None).unwrap(), vec![turn]);
    db.host_remove(&public, "trash", false).unwrap();
    db.purge_recycled(&public).unwrap();
    assert_eq!(db.query_i64_for_test("SELECT count(*) FROM acp_history"), 0);
}

fn quote(db: &Store, thread: i64, turn: Entry, jobs: &[u64]) {
    db.save_acp_launch(thread, None, &turn, jobs).unwrap();
    db.save_acp_entry(thread, None, &completed(turn)).unwrap();
}

#[test]
fn nested_forks_after_restart_carry_only_directly_selected_pairs() {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let original = db.new_acp_thread(None).unwrap();
    let a = Some(Uuid::new_v4());
    for job in 1..=3 {
        ask(&db, original, None, start(job, a));
    }
    // Upgrade from the initial ACP journal, which had no quote relation.
    db.exec_sql_for_test("DROP TABLE acp_history_quotes;")
        .unwrap();
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    let first = db.fork_acp_history(original, None, 2).unwrap();
    let b = Some(Uuid::new_v4());
    quote(&db, first, start(4, b), &[1, 2]);
    ask(&db, first, None, start(5, b));
    drop(db);

    let db = Store::open(dir.path()).unwrap();
    assert_eq!(db.acp_context_jobs(first, None, 5).unwrap(), [1, 2, 4, 5]);
    let second = db.fork_acp_history(first, None, 5).unwrap();
    db.clear_acp_history(first, None).unwrap();
    assert_eq!(db.acp_context_jobs(second, None, 5).unwrap(), [1, 2, 4, 5]);
    // Narrow the visible selection. Even though job 4 quoted 1 and 2, this
    // new prompt used only 4 and 5. A second fork must not revive 1 or 2.
    let c = Some(Uuid::new_v4());
    quote(&db, second, start(6, c), &[4, 5]);
    ask(&db, second, None, start(7, c));
    assert_eq!(db.acp_context_jobs(second, None, 7).unwrap(), [4, 5, 6, 7]);
    let third = db.fork_acp_history(second, None, 7).unwrap();
    db.clear_acp_history(second, None).unwrap();
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    let ids = db
        .acp_history(third, None, None)
        .unwrap()
        .into_iter()
        .map(|h| h.job)
        .collect::<Vec<_>>();
    assert_eq!(ids, [4, 5, 6, 7]);
    assert_eq!(db.acp_context_jobs(third, None, 7).unwrap(), [4, 5, 6, 7]);
    assert_eq!(db.acp_context_jobs(third, None, 4).unwrap(), [4]);
    quote(&db, third, start(8, None), &[7]);
    assert_eq!(db.acp_context_jobs(third, None, 8).unwrap(), [7, 8]);
    let fourth = db.fork_acp_history(third, None, 8).unwrap();
    db.clear_acp_history(third, None).unwrap();
    assert_eq!(db.acp_context_jobs(fourth, None, 8).unwrap(), [7, 8]);
    let public = db.public_id(fourth).unwrap();
    db.host_remove(&public, "trash", false).unwrap();
    db.host_remove(&public, "restore", false).unwrap();
    assert_eq!(db.acp_context_jobs(fourth, None, 8).unwrap(), [7, 8]);
    db.host_remove(&public, "hard", false).unwrap();
    assert_eq!(
        db.query_i64_for_test("SELECT count(*) FROM acp_history_quotes"),
        0
    );
}

#[test]
fn invalid_quotes_rollback_the_entire_launch_and_cannot_cross_threads_or_projects() {
    let mut db = Store::memory();
    let thread = db.new_acp_thread(None).unwrap();
    let other = db.new_acp_thread(None).unwrap();
    ask(&db, other, None, start(1, None));
    ask(&db, thread, None, start(2, None));
    ask(&db, thread, None, start(3, None));
    let mut failed = start(4, None);
    db.save_acp_entry(thread, None, &failed).unwrap();
    failed.status = "未完成".into();
    db.save_acp_entry(thread, None, &failed).unwrap();
    db.save_acp_entry(thread, None, &start(5, None)).unwrap();
    let launch = start(6, None);
    for ids in [
        &[1, 2],
        &[2, 4],
        &[2, 5],
        &[2, 2],
        &[3, 2],
        &[3, 6],
        &[3, 8],
    ] {
        assert!(db.save_acp_launch(thread, None, &launch, ids).is_err());
    }
    assert!(db.acp_context_jobs(thread, None, 1).is_err());
    assert!(db.acp_context_jobs(thread, None, 4).is_err());
    assert_eq!(db.acp_history(thread, None, None).unwrap().len(), 4);
    assert_eq!(
        db.query_i64_for_test("SELECT count(*) FROM acp_history_quotes"),
        0
    );
    let project = db.quick_create_project("项目", 0).unwrap();
    db.select(thread).unwrap();
    db.set_main_project(thread, Some(project.clone()), 1)
        .unwrap();
    assert!(
        db.save_acp_launch(thread, Some(&project.0), &launch, &[2, 3])
            .is_err()
    );
    assert!(
        db.acp_history(thread, Some(&project.0), None)
            .unwrap()
            .is_empty()
    );
    db.set_main_project(thread, None, 2).unwrap();
    quote(&db, thread, launch, &[2, 3]);
    assert_eq!(db.acp_context_jobs(thread, None, 6).unwrap(), [2, 3, 6]);
}
