use super::*;

fn complete(db: &mut Store, ticket: u64) {
    db.delta(ticket, "回答");
    db.finish(ticket, Ok(())).unwrap();
}

#[test]
fn quick_project_is_only_a_group_and_can_be_changed_or_removed() {
    let mut db = Store::memory();
    db.save_draft("主窗口草稿").unwrap();
    assert!(db.quick_create_project("\n", 0).is_err());
    let a = db.quick_create_project("  企业机密  ", 0).unwrap();
    assert_eq!(a.1, "企业机密");
    assert!(db.quick_create_project("过期", 0).is_err());
    assert_eq!(db.quick_projects().unwrap(), (1, vec![a.clone()]));
    let (first, original) = db
        .begin_quick_with("", "会话甲", Some((&a.0, 1)), None)
        .unwrap();
    assert!(db.quick_set_project(&original.thread, None, 2).is_err());
    complete(&mut db, first.ticket);
    let (next, turn) = db
        .begin_quick_with("", "会话乙", Some((&a.0, 2)), None)
        .unwrap();
    assert_eq!(
        next.messages,
        vec![json!({"role":"user","content":"会话乙"})]
    );
    assert_ne!(original.thread, turn.thread);
    assert_eq!(db.selected, 0);
    assert_eq!(db.draft().unwrap(), "主窗口草稿");
    complete(&mut db, next.ticket);
    let b = db.quick_create_project("企业机密", 3).unwrap();
    let prior = db.quick_recent("会话乙", 0).unwrap().0;
    assert!(db.quick_set_project(&turn.thread, Some(&b.0), 3).is_err());
    assert!(
        db.begin_quick_with(&turn.thread, "错发", Some((&b.0, 4)), None)
            .is_err()
    );
    db.quick_set_project(&turn.thread, Some(&b.0), 4).unwrap();
    assert!(prior != db.quick_recent("会话乙", 0).unwrap().0);
    assert_eq!(db.quick_project(&turn.thread).unwrap(), Some(b));
    assert_eq!(db.quick_project(&original.thread).unwrap(), Some(a));
    let (reply, _) = db
        .begin_quick_with(&turn.thread, "继续", None, None)
        .unwrap();
    assert_eq!(reply.messages.len(), 3);
    assert_eq!(reply.messages[0]["content"], "会话乙");
    complete(&mut db, reply.ticket);
    db.select(turn.row).unwrap();
    db.save_draft("未完成").unwrap();
    assert!(db.quick_set_project(&turn.thread, None, 5).is_err());
    assert!(
        db.begin_quick_with(&turn.thread, "勿发送", None, None)
            .is_err()
    );
    assert_eq!(db.draft().unwrap(), "未完成");
    db.save_draft("").unwrap();
    db.quick_set_project(&turn.thread, None, 5).unwrap();
    assert_eq!(db.quick_project(&turn.thread).unwrap(), None);
    let (_, plain) = db.begin_quick_with("", "新窗口", None, None).unwrap();
    assert_eq!(db.quick_project(&plain.thread).unwrap(), None);
    assert_eq!(db.quick_projects().unwrap().0, 6);
}

#[test]
fn quick_first_turn_rolls_back_stale_invalid_and_incomplete_bindings() {
    let mut db = Store::memory();
    let (id, _) = db.quick_create_project("方案", 0).unwrap();
    for (target, rev) in [
        (id.as_str(), 0),
        ("bad", 1),
        ("123e4567-e89b-42d3-a456-426614174000", 1),
    ] {
        assert!(
            db.begin_quick_with("", "冲突", Some((target, rev)), None)
                .is_err()
        );
    }
    db.db
        .execute_batch(
            "CREATE TEMP TRIGGER fail_receipt BEFORE INSERT ON host_files
         BEGIN SELECT RAISE(ABORT,'fixture'); END;",
        )
        .unwrap();
    let names = vec!["a.txt".to_string()];
    let digest = "a".repeat(64);
    assert!(
        db.begin_quick_with("", "失败", Some((&id, 1)), Some((&names, "正文", &digest)))
            .is_err()
    );
    assert!(!db.busy());
    assert!(db.list("", false).unwrap().is_empty());
    assert_eq!(db.quick_projects().unwrap().0, 1);
    assert_eq!(
        db.db
            .query_row("SELECT count(*) FROM project_bindings", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn archived_project_is_visible_only_on_existing_members_and_can_be_detached() {
    let mut db = Store::memory();
    let (id, _) = db.quick_create_project("春季", 0).unwrap();
    let (first, turn) = db
        .begin_quick_with("", "摘要", Some((&id, 1)), None)
        .unwrap();
    complete(&mut db, first.ticket);
    let result = db.project_request(
        &json!({
            "type":"project.archive", "project_id":id, "expected_revision":2,
            "operation_id":uuid::Uuid::new_v4().to_string(), "user_gesture":true
        }),
        |_| false,
    );
    assert_eq!(result["revision"], 3);
    assert_eq!(db.quick_projects().unwrap(), (3, vec![]));
    assert_eq!(
        db.quick_project(&turn.thread).unwrap().unwrap().1,
        "春季（已归档）"
    );
    assert!(
        db.begin_quick_with("", "无效", Some((&id, 3)), None)
            .is_err()
    );
    assert!(db.quick_set_project(&turn.thread, Some(&id), 3).is_err());
    db.quick_set_project(&turn.thread, None, 3).unwrap();
    assert_eq!(db.quick_project(&turn.thread).unwrap(), None);
}

#[test]
fn quick_receipts_allow_follow_up_but_never_replay_content_or_unlock_panel_uploads() {
    let mut db = Store::memory();
    let names = vec!["合同.txt".to_string(), "照片.png".to_string()];
    let digest = "bc".repeat(32);
    let files = Some((names.as_slice(), "仅本轮可见", digest.as_str()));
    let (req, turn) = db.begin_quick_with("", "提取", None, files).unwrap();
    assert_eq!(
        req.messages[0]["content"],
        "仅本轮可见\n\n本轮用户请求\n提取\n📎 合同.txt, 照片.png"
    );
    assert_eq!(turn.user["content"], "提取\n📎 合同.txt, 照片.png");
    complete(&mut db, req.ticket);
    assert_eq!(db.quick_tail(&turn.thread).unwrap(), turn.reply);
    assert!(db.host_regenerate(turn.row, &turn.reply, None).is_err());
    db.select(turn.row).unwrap();
    assert_eq!(db.lines[0].body, "提取\n📎 合同.txt, 照片.png");
    let (follow, _) = db
        .begin_quick_with(&turn.thread, "追问", None, None)
        .unwrap();
    assert_eq!(follow.messages[0]["content"], turn.user["content"]);
    assert!(!json!(follow.messages).to_string().contains("仅本轮可见"));
    complete(&mut db, follow.ticket);
    let panel = db
        .host_begin(turn.row, "扩展", Some("upload"), Some(&digest))
        .unwrap();
    complete(&mut db, panel.ticket);
    assert!(db.quick_tail(&turn.thread).is_err());
    assert!(
        db.begin_quick_with(&turn.thread, "跨窗口", None, files)
            .is_err()
    );
    assert!(db.quick_set_project(&turn.thread, None, 0).is_err());
}
