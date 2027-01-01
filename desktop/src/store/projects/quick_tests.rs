use super::*;

fn complete(db: &mut Store, ticket: u64) {
    db.delta(ticket, "回答");
    db.finish(ticket, Ok(())).unwrap();
}

#[test]
fn main_project_survives_restart_and_other_editors_but_only_binds_one_new_turn() {
    let dir = crate::store::private_test_dir();
    let mut db = Store::open(dir.path()).unwrap();
    let a = db
        .quick_create_project("项目名不能进入模型输入", 0)
        .unwrap();
    db.set_main_project(0, Some(a.clone()), 1).unwrap();
    db.save_draft("原草稿").unwrap();
    assert!(db.list("", false).unwrap().is_empty());
    drop(db);

    let mut db = Store::open(dir.path()).unwrap();
    assert_eq!(db.draft_project.as_ref(), Some(&a));
    let b = db.quick_create_project("Mini 项目", 1).unwrap();
    let (other, turn) = db
        .begin_quick_with("", "别的事", Some((&b.0, 2)), None)
        .unwrap();
    complete(&mut db, other.ticket);
    assert_eq!(db.quick_project(&turn.thread).unwrap(), Some(b.clone()));
    db.select(turn.row).unwrap();
    db.save_draft("先不要发").unwrap();
    assert!(db.set_main_project(0, None, 3).is_err());
    db.set_main_project(turn.row, None, 3).unwrap();
    assert_eq!(db.draft().unwrap(), "先不要发");
    assert_eq!(db.quick_project(&turn.thread).unwrap(), None);
    db.select(0).unwrap();
    assert_eq!(db.draft().unwrap(), "原草稿");
    let req = db.begin("原草稿", false).unwrap();
    assert_eq!(
        req.messages,
        vec![json!({"role":"user","content":"原草稿"})]
    );
    assert_eq!(
        db.quick_project(&db.public_id(db.selected).unwrap())
            .unwrap(),
        Some(a)
    );
    assert!(db.set_main_project(db.selected, None, 5).is_err());
    complete(&mut db, req.ticket);
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    assert!(db.draft_project.is_none());
}

#[test]
fn main_project_change_during_draft_keeps_text_and_does_not_create_a_thread() {
    let mut db = Store::memory();
    let project = db.quick_create_project("选中时", 0).unwrap();
    db.set_main_project(0, Some(project.clone()), 1).unwrap();
    db.save_draft("保留原稿").unwrap();
    let reply = db.project_request(
        &json!({
            "type":"project.rename", "operation_id":uuid::Uuid::new_v4().to_string(),
            "user_gesture":true, "expected_revision":1,"project_id":project.0,"name":"改名后"
        }),
        |_| false,
    );
    assert_eq!(reply["revision"], 2);
    assert!(db.begin("保留原稿", false).is_err());
    assert_eq!(db.draft().unwrap(), "保留原稿");
    assert_eq!(db.draft_project, Some(project));
    assert!(db.list("", false).unwrap().is_empty());
    db.set_main_project(0, None, 2).unwrap();
    let request = db.begin("保留原稿", false).unwrap();
    complete(&mut db, request.ticket);
    assert_eq!(
        db.quick_project(&db.public_id(db.selected).unwrap())
            .unwrap(),
        None
    );
}

#[test]
fn expanding_a_fresh_draft_is_atomic_and_private_until_sent() {
    let mut db = Store::memory();
    let packs = db.packs().unwrap();
    db.choose_pack(packs.iter().find(|p| p["id"] == "expert-architect"))
        .unwrap();
    assert!(db.current_pack().unwrap().is_some());
    db.save_draft("主对话草稿").unwrap();
    let project = db.quick_create_project("项目一", 0).unwrap();
    let text = "这里是还未确认发送的消息";
    assert!(db.expand_quick("", Some((&project.0, 0)), text).is_err());
    db.db
        .execute_batch(
            "CREATE TEMP TRIGGER reject_handoff BEFORE INSERT ON drafts
             BEGIN SELECT RAISE(ABORT,'fixture'); END;",
        )
        .unwrap();
    assert!(db.expand_quick("", Some((&project.0, 1)), text).is_err());
    assert!(db.list("", false).unwrap().is_empty());
    assert_eq!(db.quick_projects().unwrap().0, 1);
    db.db.execute_batch("DROP TRIGGER reject_handoff").unwrap();
    let row = db.expand_quick("", Some((&project.0, 1)), text).unwrap();
    let public = db.public_id(row).unwrap();
    assert_eq!(db.selected, 0);
    assert_eq!(db.draft().unwrap(), "主对话草稿");
    assert!(db.current_pack().unwrap().is_some());
    assert_eq!(db.quick_project(&public).unwrap(), Some(project));
    assert_eq!(db.quick_projects().unwrap().0, 2);
    assert!(!db.busy());
    assert!(db.quick_recent("", 0).unwrap().0.is_empty());
    assert_eq!(db.list("", false).unwrap()[0].title, "新对话");
    assert!(!db.host_list(&json!({})).unwrap().to_string().contains(text));
    db.select(row).unwrap();
    assert!(db.current_pack().unwrap().is_none());
    assert_eq!(db.draft().unwrap(), text);
    assert!(db.lines.is_empty());
    let msg = db.begin("确认后的消息", false).unwrap();
    assert_eq!(msg.messages.len(), 1);
    assert_eq!(db.list("", false).unwrap()[0].title, "确认后的消息");
    complete(&mut db, msg.ticket);
    db.select(0).unwrap();
    assert_eq!(db.draft().unwrap(), "主对话草稿");
    assert!(db.current_pack().unwrap().is_some());
}

#[test]
fn expanding_an_existing_chat_never_overwrites_or_rebinds_a_draft() {
    let mut db = Store::memory();
    let (request, turn) = db.begin_quick_with("", "原话题", None, None).unwrap();
    complete(&mut db, request.ticket);
    let before = db.host_history(turn.row).unwrap();
    let project = db.quick_create_project("另一项目", 0).unwrap();
    assert!(
        db.expand_quick(&turn.thread, Some((&project.0, 1)), "重绑")
            .is_err()
    );
    assert_eq!(
        db.expand_quick(&turn.thread, None, "继续").unwrap(),
        turn.row
    );
    assert!(db.expand_quick(&turn.thread, None, "覆盖").is_err());
    db.select(turn.row).unwrap();
    assert_eq!(db.draft().unwrap(), "继续");
    assert_eq!(db.host_history(turn.row).unwrap(), before);
    db.save_draft("").unwrap();
    db.archive(true).unwrap();
    assert!(db.expand_quick(&turn.thread, None, "归档").is_err());
    assert!(db.list("", false).unwrap().is_empty());
}

#[test]
fn quick_tool_turn_handoff_preserves_the_ticket_stop_and_retry_boundaries() {
    use crate::Delivery;
    use std::sync::atomic::Ordering;
    #[cfg_attr(not(target_os = "macos"), allow(clippy::single_element_loop))]
    for (delivery, web) in [
        (Delivery::Chrome, true),
        #[cfg(target_os = "macos")]
        (Delivery::App, false),
    ] {
        let mut db = Store::memory();
        let other = db.begin("另一个任务", false).unwrap();
        let sibling = db.selected;
        let (request, turn) = db
            .begin_quick_turn("", "执行操作", None, None, delivery)
            .unwrap();
        assert!(!db.delta(request.ticket, "处理中"));
        assert!(db.expand_quick(&turn.thread, None, "未发送").is_err());
        assert!(
            db.begin_quick_turn(&turn.thread, "重复", None, None, delivery)
                .is_err()
        );
        let id = db.expand_quick(&turn.thread, None, "").unwrap();
        assert_eq!(db.selected, sibling);
        assert_eq!(id, turn.row);
        db.select(id).unwrap();
        assert_eq!(db.ticket_for(id), Some(request.ticket));
        assert_eq!(db.lines[1].body, "处理中");
        assert_eq!(db.lines[1].desktop_web, web);
        assert_eq!(db.lines[1].desktop_app, !web);
        assert!(db.stop_thread(id).unwrap());
        assert!(request.cancel.load(Ordering::Acquire));
        assert!(!other.cancel.load(Ordering::Acquire));
        assert_eq!(db.ticket_for(sibling), Some(other.ticket));
        assert!(db.begin("执行操作", true).is_err());
        assert!(!db.delta(request.ticket, "迟到"));
        let (next, resumed) = db
            .begin_quick_turn(&turn.thread, "继续", None, None, Delivery::Text)
            .unwrap();
        assert_eq!(resumed.row, turn.row);
        assert!(db.lines[1].desktop_web == web && db.lines[1].desktop_app != web);
        assert!(!db.lines[3].desktop_web && !db.lines[3].desktop_app);
        complete(&mut db, next.ticket);
        complete(&mut db, other.ticket);
    }
}

#[test]
fn quick_tool_receipt_survives_interruption_before_first_action() {
    let dir = crate::store::private_test_dir();
    let mut db = Store::open(dir.path()).unwrap();
    let (request, turn) = db
        .begin_quick_turn("", "打开网页", None, None, crate::Delivery::Chrome)
        .unwrap();
    db.signal_stop(turn.row);
    db.discard_cancelled_ticket(request.ticket);
    drop(db);
    let mut db = Store::open(dir.path()).unwrap();
    db.select(turn.row).unwrap();
    assert!(db.lines[1].desktop_web);
    assert_eq!(db.lines[1].state, "上次生成意外中断");
    assert!(db.begin("打开网页", true).is_err());
    assert_eq!(db.quick_tail(&turn.thread).unwrap(), turn.reply);
    assert!(!db.busy());
}

#[test]
fn tool_turns_cannot_take_a_quick_attachment() {
    use crate::Delivery;
    let mut db = Store::memory();
    let names = ["报告.txt".to_owned()];
    let digest = "a".repeat(64);
    let attachment = Some((names.as_slice(), "仅限本轮的内容", digest.as_str()));
    #[cfg_attr(not(target_os = "macos"), allow(clippy::single_element_loop))]
    for delivery in [
        Delivery::Chrome,
        #[cfg(target_os = "macos")]
        Delivery::App,
    ] {
        assert!(
            db.begin_quick_turn("", "查看", None, attachment, delivery)
                .is_err()
        );
    }
    assert!(!db.busy());
    assert!(db.list("", false).unwrap().is_empty());
    let (request, turn) = db
        .begin_quick_turn("", "整理", None, attachment, Delivery::Automatic)
        .unwrap();
    assert!(
        request.messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("仅限本轮的内容")
    );
    complete(&mut db, request.ticket);
    assert!(
        !db.host_history(turn.row)
            .unwrap()
            .to_string()
            .contains("仅限本轮的内容")
    );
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
