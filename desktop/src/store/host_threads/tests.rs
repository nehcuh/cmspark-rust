use super::*;

fn created(db: &Store, name: &str) -> i64 {
    let row = db.host_create(&json!({"id":name,"alias":name})).unwrap();
    assert_eq!(row["thread"]["id"], name);
    db.host_id(name, false).unwrap()
}

#[test]
fn empty_cleanup_preserves_parked_mini_and_attachment_reminders() {
    let db = Store::memory();
    let _ = created(&db, "unoccupied");
    let _ = created(&db, "mini");
    let _ = created(&db, "parked");
    let files = created(&db, "files");
    let draft = |name: &str| crate::store::quick_draft::Draft {
        thread: name.into(),
        body: "未发送".into(),
        ..Default::default()
    };
    db.finish_editors(
        &draft("mini"),
        &[draft("parked")],
        &[(files, vec!["附件".into()])],
    )
    .unwrap();
    for public in ["mini", "parked", "files"] {
        assert_eq!(
            db.host_remove(public, "hard", true).unwrap_err(),
            "not_empty"
        );
    }
    let (done, _) = db
        .host_management(&json!({"type":"thread.cleanup_empty"}), |_| true, || true)
        .unwrap();
    assert_eq!(done["deleted_ids"], json!(["unoccupied"]));
    for public in ["mini", "parked", "files"] {
        db.host_remove(public, "trash", false).unwrap();
        let entry = db
            .recycled(Some(db.host_id(public, true).unwrap()))
            .unwrap()
            .pop()
            .unwrap();
        assert!(entry.draft);
        db.change_recycled(&entry, false).unwrap();
    }
    assert_eq!(db.quick_draft().unwrap().unwrap().body, "未发送");
    assert_eq!(db.mini_shelf().unwrap()[0].body, "未发送");
    assert_eq!(db.editor_reminders().unwrap()[&files], ["附件"]);
}

#[test]
fn desktop_trash_and_extension_restore_preserve_archived_history_and_drafts() {
    let mut db = Store::memory();
    let a = created(&db, "stream");
    let b = created(&db, "other");
    let reply = db.host_begin(b, "原问题", None, None).unwrap();
    db.delta(reply.ticket, "原回答");
    db.finish(reply.ticket, Ok(())).unwrap();
    let live = db.host_begin(a, "后台对话", None, None).unwrap();
    db.select(a).unwrap();
    assert!(db.trash_selected().is_err());
    db.select(b).unwrap();
    db.save_draft("待补充").unwrap();
    db.archive(true).unwrap();
    db.select(b).unwrap();
    let old = db.trash_selected().unwrap();
    assert!(old.draft);
    assert_eq!(old.messages, 2);
    assert_eq!(db.selected, 0);
    assert_eq!(
        db.host_list(&json!({"only_trashed":true})).unwrap()["threads"][0]["id"],
        "other"
    );
    db.host_remove("other", "restore", false).unwrap();
    assert!(db.purge_recycled("other").is_err());
    assert!(db.change_recycled(&old, true).is_err());
    db.select(b).unwrap();
    assert_eq!(db.draft().unwrap(), "待补充");
    assert_eq!(db.lines[1].body, "原回答");
    db.select(0).unwrap();
    db.host_remove("other", "trash", false).unwrap();
    let entry = db.recycled(None).unwrap().pop().unwrap();
    db.change_recycled(&entry, false).unwrap();
    db.select(b).unwrap();
    assert_eq!(db.draft().unwrap(), "待补充");
    let entry = db.trash_selected().unwrap();
    db.change_recycled(&entry, true).unwrap();
    assert!(db.host_id("other", true).is_err());
    assert!(db.recycled(None).unwrap().is_empty());
    db.delta(live.ticket, "后台正常完成");
    db.finish(live.ticket, Ok(())).unwrap();
    db.select(a).unwrap();
    assert_eq!(db.lines[1].body, "后台正常完成");
}

#[test]
fn empty_panel_thread_can_transfer_a_draft_without_becoming_a_quick_reply_target() {
    let mut db = Store::memory();
    let id = created(&db, "panel");
    db.save_draft("原主窗口草稿").unwrap();
    assert_eq!(db.quick_tail("panel").unwrap_err(), "暂无消息");
    assert_eq!(db.expand_quick("panel", None, "").unwrap(), id);
    assert_eq!(db.expand_quick("panel", None, "侧栏草稿").unwrap(), id);
    assert_eq!(db.selected, 0);
    assert_eq!(db.draft().unwrap(), "原主窗口草稿");
    assert_eq!(
        db.expand_quick("panel", None, "覆盖").unwrap_err(),
        "主窗口有草稿"
    );
    assert!(db.quick_recent("", 0).unwrap().0.is_empty());
    db.select(id).unwrap();
    assert_eq!(db.draft().unwrap(), "侧栏草稿");
    assert!(db.lines.is_empty() && !db.busy());
}

#[test]
fn empty_panel_handoff_rejects_bindings_and_incomplete_history() {
    let mut db = Store::memory();
    for (thread, patch, reason) in [
        ("skill", json!({"active_skill_ids":["skill"]}), "已关联资料"),
        ("tools", json!({"tool_whitelist":["list_tabs"]}), "任务会话"),
    ] {
        let id = created(&db, thread);
        db.host_update(id, &json!({"updates":patch})).unwrap();
        assert_eq!(db.expand_quick(thread, None, "未发送").unwrap_err(), reason);
        db.select(id).unwrap();
        assert!(db.draft().unwrap().is_empty());
    }
    let id = created(&db, "broken");
    let req = db.host_begin(id, "提问", None, None).unwrap();
    db.delta(req.ticket, "回答");
    db.finish(req.ticket, Ok(())).unwrap();
    db.db
        .execute(
            "DELETE FROM host_messages WHERE line=(SELECT max(id) FROM lines WHERE thread=?)",
            [id],
        )
        .unwrap();
    assert!(db.quick_tail("broken").is_err());
    assert!(db.expand_quick("broken", None, "未发送").is_err());
}

#[test]
fn public_id_lookup_matches_in_all_history_views_before_pagination() {
    let mut db = Store::memory();
    let exact = "Ax_-1234";
    let lower = "ax_-1234";
    let longer = "Ax_-1234_extra";
    let shorter = "aa";
    for id in [exact, lower, longer, shorter, "AxAZ1234", "hidden"] {
        let row = created(&db, id);
        let req = db.host_begin(row, "识别同名对话", None, None).unwrap();
        db.delta(req.ticket, "测试");
        db.finish(req.ticket, Ok(())).unwrap();
        db.select(row).unwrap();
        db.rename("同名记录").unwrap();
    }
    db.host_remove("hidden", "trash", false).unwrap();
    for i in 0..6 {
        let row = created(&db, &format!("other_{i}"));
        let req = db.host_begin(row, "背景", None, None).unwrap();
        db.delta(req.ticket, "测试");
        db.finish(req.ticket, Ok(())).unwrap();
        db.select(row).unwrap();
        db.rename("Ax_-1234").unwrap();
        db.pin().unwrap();
    }
    let projection = db.host_search_rows().unwrap();
    for (query, expected) in [
        ("#Ax_-1234", Some(exact)),
        ("#ax_-1234", Some(lower)),
        (" Ax_-1234 ", Some(exact)),
        (" ax_-1234 ", Some(lower)),
        ("#AX_-1234_extra", Some(longer)),
        ("AX_-1234_EXTRA", Some(longer)),
        ("aa", Some(shorter)),
        ("#aA", Some(shorter)),
        ("#hidden", None),
    ] {
        let rows = db.list(query, false).unwrap();
        assert_eq!(rows.first().map(|r| r.public_id.as_str()), expected);
        let (quick, _) = db.quick_recent(query, 0).unwrap();
        assert_eq!(quick.first().map(|r| r.thread.as_str()), expected);
        let wire = crate::store::host_search::search(
            &projection,
            &json!({"type":"thread.search", "id":"test", "query":query, "limit":1}),
        )
        .unwrap();
        assert_eq!(wire["threads"][0]["id"].as_str(), expected);
    }
    // The punctuation is literal. Prefix collisions do not select a row.
    let matches = db.list("#ax_-", false).unwrap();
    assert_eq!(matches.len(), 3);
    assert!(
        matches
            .iter()
            .all(|r| r.public_id.to_ascii_lowercase().starts_with("ax_-"))
    );
    assert_eq!(db.quick_recent("#ax_-", 0).unwrap().0.len(), 3);
    assert!(db.list("#ax%", false).unwrap().is_empty());
    let list_ids = |q| {
        db.list(q, false)
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(list_ids(" # "), list_ids(""));
    assert!(db.quick_recent(" # ", 0).unwrap() == db.quick_recent("", 0).unwrap());
}

#[test]
fn reply_checkpoints_stay_out_of_previews_and_subsequent_model_history() {
    let snapshot = crate::store::private_test_dir();
    let mut db = Store::memory();
    let id = created(&db, "partial-reply");
    let run = db.host_begin(id, "本轮问题", None, None).unwrap();
    assert!(db.delta_active(run.ticket, "未完成片段"));
    assert!(!db.checkpoint_replies().unwrap());
    assert!(db.delta_active(run.ticket, "的后续"));
    db.select(id).unwrap();
    assert_eq!(db.lines[1].body, "未完成片段的后续");
    assert_eq!(
        db.host_history(id).unwrap()["messages"][1]["content"],
        "未完成片段的后续"
    );
    let check_preview = |db: &Store| {
        assert_eq!(db.host_row(id).unwrap()["preview"], "本轮问题");
        assert_eq!(
            db.host_list(&json!({})).unwrap()["threads"][0]["preview"],
            "本轮问题"
        );
        assert!(
            !db.host_preview("partial-reply")
                .unwrap()
                .to_string()
                .contains("未完成片段")
        );
    };
    check_preview(&db);
    db.vacuum_snapshot_for_crash_test(&snapshot.path().join("conversations.sqlite3"))
        .unwrap();
    let mut restored = Store::open(snapshot.path()).unwrap();
    check_preview(&restored);
    let history = restored.host_history(id).unwrap();
    assert_eq!(history["messages"][1]["content"], "未完成片段");
    assert_eq!(history["messages"][1]["interrupted"], true);
    let next = restored.host_begin(id, "新的问题", None, None).unwrap();
    assert_eq!(
        next.messages,
        vec![json!({"role":"user","content":"新的问题"})]
    );
    assert!(restored.delta_active(next.ticket, "完整答复"));
    assert!(restored.finish(next.ticket, Ok(())).unwrap());
    assert_eq!(restored.host_row(id).unwrap()["preview"], "完整答复");
}

#[test]
fn shared_journal_preserves_draft_and_sibling_on_cancel_and_restart() {
    let dir = crate::store::private_test_dir();
    let mut db = Store::open(dir.path()).unwrap();
    let a = db.begin("desktop", false).unwrap();
    let first = db.selected;
    let b = created(&db, "panel");
    db.save_draft("unsent").unwrap();
    let second = db.host_begin(b, "pending", Some("cid"), None).unwrap();
    db.delta(second.ticket, "partial");
    let caller = db.host_turn(second.ticket).unwrap();
    assert_eq!(caller.user["client_message_id"], "cid");
    assert_eq!(
        db.host_history(b).unwrap()["messages"][1]["content"],
        "partial"
    );
    assert!(db.host_remove("panel", "hard", false).is_err());
    assert!(db.host_begin(b, "duplicate", None, None).is_err());
    assert!(db.stop_thread(b).unwrap());
    assert!(second.cancel.load(Ordering::Acquire));
    assert!(!a.cancel.load(Ordering::Acquire));
    assert!(!db.finish(second.ticket, Ok(())).unwrap());
    assert!(db.delta(a.ticket, "visible"));
    assert!(db.finish(a.ticket, Ok(())).unwrap());
    assert_eq!(db.selected, first);
    assert_eq!(db.draft().unwrap(), "unsent");
    assert_eq!(db.lines[1].body, "visible");
    drop(db);
    let mut db = Store::open(dir.path()).unwrap();
    let h = db
        .host_history(db.host_id("panel", false).unwrap())
        .unwrap();
    assert_eq!(h["messages"][1]["id"], caller.reply);
    assert_eq!(h["messages"][0]["id"], caller.user["message_id"]);
    assert!(db.host_replay(b, "cid", "pending", None).unwrap());
    assert!(db.host_replay(b, "cid", "different", None).is_err());
    assert!(db.host_begin(b, "different", Some("cid"), None).is_err());
    assert_eq!(
        db.host_history(b).unwrap()["messages"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn trash_restore_fork_and_deletion_do_not_mix_scopes_or_reuse_ids() {
    let mut db = Store::memory();
    let id = created(&db, "source");
    assert!(db.host_create(&json!({"id":"source"})).is_err());
    assert!(db.host_create(&json!({"id":"../invalid"})).is_err());
    db.select(id).unwrap();
    db.save_draft("local draft").unwrap();
    assert!(db.host_remove("source", "hard", true).is_err());
    let run = db.host_begin(id, "one", None, None).unwrap();
    let turn = db.host_turn(run.ticket).unwrap();
    db.delta(run.ticket, "answer");
    db.finish(run.ticket, Ok(())).unwrap();
    assert_eq!(db.draft().unwrap(), "local draft");
    assert_eq!(db.host_reply(&turn).unwrap(), "answer");
    let fork = json!({"message_id":turn.reply,"operation_id":"once"});
    let copy = db.host_fork(id, &fork).unwrap();
    assert_eq!(copy, db.host_fork(id, &fork).unwrap());
    assert_ne!(copy["messages"][1]["id"], turn.reply);
    assert!(
        db.host_fork(id, &json!({"message_id":"other","operation_id":"once"}))
            .is_err()
    );
    assert_eq!(db.list("", false).unwrap().len(), 2);
    db.select(0).unwrap();
    db.host_remove("source", "trash", false).unwrap();
    assert_eq!(
        db.host_list(&json!({"only_trashed":true})).unwrap()["threads"][0]["id"],
        "source"
    );
    assert_eq!(db.list("", false).unwrap().len(), 1);
    assert!(db.host_begin(id, "bad", None, None).is_err());
    assert!(db.host_id("source", false).is_err());
    db.host_remove("source", "restore", false).unwrap();
    db.host_remove("source", "hard", false).unwrap();
    assert!(db.host_reply(&turn).is_err());
    assert_eq!(
        db.db
            .query_row("SELECT count(*) FROM drafts", [], |r| r.get::<_, usize>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.db
            .query_row("SELECT count(*) FROM host_messages", [], |r| r
                .get::<_, usize>(0))
            .unwrap(),
        2
    );
}

#[test]
fn migration_of_pre_host_database_keeps_public_ids_stable() {
    let dir = crate::store::private_test_dir();
    let file = dir.path().join("conversations.sqlite3");
    let db = Connection::open(&file).unwrap();
    db.execute_batch("CREATE TABLE threads(id INTEGER PRIMARY KEY AUTOINCREMENT,title TEXT,updated INTEGER,pinned INTEGER DEFAULT 0,archived INTEGER DEFAULT 0);
    INSERT INTO threads(title,updated) VALUES('old',123);
    CREATE TABLE lines(id INTEGER PRIMARY KEY,thread INTEGER REFERENCES threads ON DELETE CASCADE,user INTEGER,body TEXT,state TEXT);
    INSERT INTO lines VALUES(1,1,1,'old',''),(2,1,0,'won','');").unwrap();
    drop(db);
    let before = Store::open(dir.path()).unwrap().host_history(1).unwrap();
    assert_eq!(
        before,
        Store::open(dir.path()).unwrap().host_history(1).unwrap()
    );
    assert_eq!(before["messages"][1]["content"], "won");
}

#[test]
fn panel_and_fork_retries_cannot_replay_a_desktop_action() {
    use crate::Delivery;
    for delivery in [
        Delivery::Chrome,
        #[cfg(target_os = "macos")]
        Delivery::App,
    ] {
        let mut db = Store::memory();
        let (request, turn) = db
            .begin_quick_turn("", "操作", None, None, delivery)
            .unwrap();
        db.delta(request.ticket, "已收到回执");
        db.finish(request.ticket, Ok(())).unwrap();
        let (ordinary, plain) = db
            .begin_quick_with(&turn.thread, "总结", None, None)
            .unwrap();
        db.delta(ordinary.ticket, "总结完毕");
        db.finish(ordinary.ticket, Ok(())).unwrap();
        let fork = db
            .host_fork(turn.row, &json!({"message_id":plain.reply}))
            .unwrap();
        let copied = db
            .host_id(fork["thread"]["id"].as_str().unwrap(), false)
            .unwrap();
        for row in [turn.row, copied] {
            let history = db.host_history(row).unwrap();
            let messages = &history["messages"];
            let message = |i: usize| messages[i]["id"].as_str().unwrap();
            assert!(
                db.host_regenerate(row, message(0), Some(&json!("编辑")))
                    .is_err()
            );
            assert!(db.host_regenerate(row, message(1), None).is_err());
            assert_eq!(db.host_history(row).unwrap(), history);
            assert!(!db.busy());
            let next = db.host_regenerate(row, message(3), None).unwrap();
            assert_eq!(db.host_turn(next.ticket).unwrap().user["content"], "总结");
            db.stop_thread(row).unwrap();
        }
    }
}

#[test]
fn edits_retire_operation_ids_and_null_regeneration_keeps_the_user_turn() {
    let mut db = Store::memory();
    let id = created(&db, "editing");
    let req = db.host_begin(id, "first", Some("A"), None).unwrap();
    let old = db.host_turn(req.ticket).unwrap();
    db.delta(req.ticket, "reply");
    db.finish(req.ticket, Ok(())).unwrap();
    let regen = db
        .host_regenerate(id, &old.reply, Some(&Value::Null))
        .unwrap();
    let new = db.host_turn(regen.ticket).unwrap();
    assert_eq!(new.user, old.user);
    assert_ne!(new.reply, old.reply);
    db.delta(regen.ticket, "again");
    db.finish(regen.ticket, Ok(())).unwrap();
    let next = db.host_begin(id, "second", Some("B"), None).unwrap();
    db.stop_thread(id).unwrap();
    assert!(next.cancel.load(Ordering::Acquire));
    assert!(
        db.host_regenerate(id, &new.reply, Some(&json!("not a user")))
            .is_err()
    );
    let edited = db
        .host_regenerate(
            id,
            new.user["message_id"].as_str().unwrap(),
            Some(&json!("edited")),
        )
        .unwrap();
    let turn = db.host_turn(edited.ticket).unwrap();
    assert_ne!(old.user["message_id"], turn.user["message_id"]);
    assert!(turn.user.get("client_message_id").is_none());
    for (client, body) in [("A", "first"), ("B", "second")] {
        assert_eq!(
            db.host_replay(id, client, body, None).unwrap_err(),
            "submission_superseded"
        );
    }
}
#[test]
fn attachment_receipts_prevent_same_name_substitution_and_loss_on_retry_or_fork() {
    let mut db = Store::memory();
    let id = created(&db, "attached");
    db.select(id).unwrap();
    let body = "read\n📎 file.txt";
    let req = db.host_begin(id, body, Some("f"), Some("digest")).unwrap();
    let turn = db.host_turn(req.ticket).unwrap();
    db.stop_thread(id).unwrap();
    assert!(db.host_replay(id, "f", body, Some("digest")).unwrap());
    for d in [None, Some("changed")] {
        assert_eq!(
            db.host_replay(id, "f", body, d).unwrap_err(),
            "client_message_conflict"
        );
    }
    assert!(db.host_regenerate(id, &turn.reply, None).is_err());
    assert!(db.begin(body, true).is_err());
    assert_eq!(
        db.host_fork(id, &json!({"message_id":turn.reply}))
            .unwrap_err(),
        "invalid_fork_point"
    );
    let req = db.host_begin(id, body, Some("g"), Some("next")).unwrap();
    let turn = db.host_turn(req.ticket).unwrap();
    db.delta(req.ticket, "reply");
    db.finish(req.ticket, Ok(())).unwrap();
    let copy = db.host_fork(id, &json!({"message_id":turn.reply})).unwrap();
    let fork = db
        .host_id(copy["thread"]["id"].as_str().unwrap(), false)
        .unwrap();
    let msg = copy["messages"][3]["id"].as_str().unwrap();
    assert!(db.host_regenerate(fork, msg, None).is_err());
}

#[test]
fn update_requires_transaction_even_when_the_first_field_is_valid() {
    let db = Store::memory();
    let id = created(&db, "atomic");
    let update = json!({"updates":{"alias":"changed","unsupported":true}});
    assert_eq!(
        db.write_host_update(id, &update).unwrap_err(),
        "transaction_required"
    );
    assert!(db.host_update(id, &update).is_err());
    assert_eq!(db.host_row(id).unwrap()["alias"], "atomic");
}

#[test]
fn desktop_archive_and_panel_trash_retire_loop_before_restore() {
    let root = crate::store::private_test_dir();
    let mut db = Store::open(root.path()).unwrap();
    let row = created(&db, "archive-loop");
    for desktop in [true, false] {
        let mut task =
            crate::store::task_loop::TaskLoop::from_row(&db.host_row(row).unwrap()).unwrap();
        task.arm("explicit_command", false, 1000).unwrap();
        db.save_loop(row, &task, false).unwrap();
        if desktop {
            db.select(row).unwrap();
            db.archive(true).unwrap();
            assert!(db.host_id("archive-loop", true).is_err());
            db.select(row).unwrap();
            db.archive(false).unwrap();
        } else {
            db.host_remove("archive-loop", "trash", false).unwrap();
            db.host_remove("archive-loop", "restore", false).unwrap();
        }
        assert_eq!(
            db.host_row(row).unwrap()["loop_state"]["status"],
            "stopped_user"
        );
    }
}
