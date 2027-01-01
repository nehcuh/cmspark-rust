use super::*;

fn finish(db: &mut Store, ticket: u64, answer: &str) {
    db.delta(ticket, answer);
    db.finish(ticket, Ok(())).unwrap();
}

#[test]
fn branch_cut_keeps_project_draft_taints_and_real_history_across_restart() {
    let dir = crate::store::private_test_dir();
    let mut db = Store::open(dir.path()).unwrap();
    let project = db.quick_create_project("项目", 0).unwrap();
    db.set_main_project(0, Some(project.clone()), 1).unwrap();
    let first = db.begin("第一问", false).unwrap();
    finish(&mut db, first.ticket, "第一答");
    let private = taints::TaintSet::singleton(taints::TaintClass::PrivateLocal);
    let second = db
        .begin_with_taint("第二问", false, private.clone())
        .unwrap();
    finish(&mut db, second.ticket, "第二答");
    let third = db.begin("分叉之后", false).unwrap();
    finish(&mut db, third.ticket, "不要复制");
    let source = db.selected;
    db.save_editor_draft("原窗口草稿", &private, true).unwrap();
    db.host_update(
        source,
        &json!({"updates":{
            "user_tags":["标签"], "topic_folder":"主题", "active_knowledge_ids":["材料"],
            "pinned_tabs":[42], "active_mcp_server_ids":["server"],"tool_whitelist":["read"],
            "active_skill_ids":["skill"]
        }}),
    )
    .unwrap();
    let original = db.host_history(source).unwrap();
    let first_question = db.branch_message(source, db.lines[0].id, false).unwrap();
    let edited = db.branch_message(source, db.lines[2].id, true).unwrap();
    let regenerate = db.branch_message(source, db.lines[3].id, true).unwrap();
    let fork = db.branch_message(source, db.lines[3].id, false).unwrap();
    assert_eq!(db.selected, source);
    assert_eq!(db.draft_and_window().unwrap(), ("原窗口草稿".into(), true));
    assert_eq!(db.quick_projects().unwrap().0, 6);
    let repeated = db.branch_message(source, db.lines[3].id, false).unwrap();
    let mut titles = std::collections::HashSet::new();
    for branch in [first_question, edited, regenerate, fork, repeated] {
        let title: String = db
            .db
            .query_row("SELECT title FROM threads WHERE id=?", [branch], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(titles.insert(title));
    }
    assert!(!db.busy());
    drop(db);

    let mut db = Store::open(dir.path()).unwrap();
    db.select(first_question).unwrap();
    assert!(db.lines.is_empty());
    assert_eq!(db.draft().unwrap(), "第一问");
    for branch in [edited, regenerate, fork] {
        db.select(branch).unwrap();
        assert_eq!(
            db.quick_project(&db.public_id(branch).unwrap()).unwrap(),
            Some(project.clone())
        );
        let row = db.host_row(branch).unwrap();
        assert_eq!(row["topic_folder"], "主题");
        assert_eq!(row["user_tags"], json!(["标签"]));
        for key in [
            "active_knowledge_ids",
            "pinned_tabs",
            "active_mcp_server_ids",
            "active_skill_ids",
        ] {
            assert_eq!(row[key], json!([]));
        }
        assert!(row["tool_whitelist"].is_null());
        let transcript = db.lines.iter().map(|l| l.body.as_str()).collect::<Vec<_>>();
        if branch == fork {
            assert_eq!(transcript, ["第一问", "第一答", "第二问", "第二答"]);
            assert!(db.draft().unwrap().is_empty());
            assert_eq!(db.lines[2].taints, private);
        } else {
            assert_eq!(transcript, ["第一问", "第一答"]);
            assert_eq!(db.draft_and_window().unwrap(), ("第二问".into(), false));
            assert_eq!(db.draft_taints().unwrap(), private);
        }
        let next = db.begin("继续", false).unwrap();
        assert_eq!(next.messages.len(), if branch == fork { 5 } else { 3 });
        assert!(!json!(next.messages).to_string().contains("不要复制"));
        finish(&mut db, next.ticket, "新的回答");
    }
    db.select(source).unwrap();
    assert_eq!(db.host_history(source).unwrap(), original);
    assert_eq!(db.draft_and_window().unwrap(), ("原窗口草稿".into(), true));
}

#[test]
fn branch_attachment_keeps_only_history_and_cannot_replay_the_upload() {
    let mut db = Store::memory();
    db.host_create(&json!({"id":"upload"})).unwrap();
    let source = db.host_id("upload", false).unwrap();
    let r = db
        .host_begin(
            source,
            "问题\n📎 资料.txt",
            Some("sent"),
            Some("original-receipt"),
        )
        .unwrap();
    finish(&mut db, r.ticket, "原答");
    db.select(source).unwrap();
    let edited = db.branch_message(source, db.lines[0].id, true).unwrap();
    let fork = db.branch_message(source, db.lines[1].id, false).unwrap();
    db.select(edited).unwrap();
    assert_eq!(db.draft().unwrap(), "问题");
    assert!(!db.draft_taints().unwrap().is_public());
    db.select(fork).unwrap();
    let row = db.host_row(fork).unwrap();
    assert!(!db.needs_panel(fork, &row).unwrap());
    assert!(
        db.needs_panel(source, &db.host_row(source).unwrap())
            .unwrap()
    );
    let history = db.host_history(fork).unwrap();
    let answer = history["messages"][1]["id"].as_str().unwrap();
    assert!(db.host_regenerate(fork, answer, None).is_err());
    assert_eq!(
        db.query_i64_for_test("SELECT count(*) FROM host_files WHERE digest='original-receipt'"),
        1
    );
    let next = db.begin("继续讨论", false).unwrap();
    assert!(!next.taints.is_public());
    assert!(
        !json!(next.messages)
            .to_string()
            .contains("original-receipt")
    );
    finish(&mut db, next.ticket, "好的");
}

#[test]
fn branch_rejects_pending_actions_and_rolls_back_failed_draft_writes() {
    let mut db = Store::memory();
    db.host_create(&json!({"id":"original"})).unwrap();
    let source = db.host_id("original", false).unwrap();
    db.select(source).unwrap();
    let req = db.begin("第一问", false).unwrap();
    assert!(db.branch_message(source, db.lines[0].id, true).is_err());
    finish(&mut db, req.ticket, "一");
    let question = db.lines[0].id;
    let answer = db.lines[1].id;
    db.save_draft("未发送").unwrap();
    db.exec_sql_for_test(
        "CREATE TEMP TRIGGER fail_draft BEFORE INSERT ON draft_taints
        BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    assert!(db.branch_message(source, answer, true).is_err());
    db.exec_sql_for_test("DROP TRIGGER fail_draft;").unwrap();
    db.note_uncertain_line_in_memory(answer);
    assert!(db.branch_message(source, question, false).is_err());
    db.clear_uncertain_line_in_memory(answer);
    let task = db
        .host_begin_task_window(
            source,
            "提交",
            Some("click"),
            taints::TaintSet::public(),
            false,
        )
        .unwrap();
    let last = db.host_turn(task.ticket).unwrap().line;
    db.db.execute("INSERT INTO native_operations(line,started,tool,outcome) VALUES(?,cast(unixepoch('subsec')*1000 AS INTEGER),'click','ok')",[last]).unwrap();
    db.stop_thread(source).unwrap();
    db.select(source).unwrap();
    assert!(db.task_window_progress(last).unwrap().needs_review());
    assert!(
        db.branch_message(source, db.lines[2].id, true)
            .unwrap_err()
            .contains("已执行")
    );
    assert_eq!(db.query_i64_for_test("SELECT count(*) FROM threads"), 1);
    assert_eq!(db.draft().unwrap(), "未发送");
}
