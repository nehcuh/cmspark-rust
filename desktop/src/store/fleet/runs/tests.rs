use super::*;

fn close(db: &Store, owner: i64) -> String {
    let mut args = json!({"empty_complete":true,"empty_complete_reason":"已人工检查"});
    args["reviewed_board"] = db.board_proposal(owner, &args, true).unwrap();
    db.complete_board(owner, &args).unwrap();
    db.board_revision(owner, &db.board(owner).unwrap())
}

#[test]
fn advance_is_atomic_and_disallows_silent_replacement_or_late_replay() {
    let mut db = Store::memory();
    db.host_create(&json!({"id":"one"})).unwrap();
    let owner = db.host_id("one", false).unwrap();
    let anchor = db.add_hint(owner, "确认时间").unwrap();
    assert!(db.host_remove("one", "hard", true).is_err());
    let request = db.host_begin(owner, "核对公示日期", None, None).unwrap();
    let w = db.start_worker(owner, "甲", "核对", "检查日期").unwrap();
    assert_eq!(anchor["run_id"], w.run);
    let running = db.board(owner).unwrap();
    assert_eq!(running["goal"], "核对公示日期");
    assert!(
        db.advance_fleet_run(owner, &db.board_revision(owner, &running))
            .is_err()
    );
    db.delta(w.request.ticket, "第一个答复");
    db.finish(w.request.ticket, Ok(())).unwrap();
    db.worker_report(owner, &w.id, 0, 100).unwrap();
    let revision = close(&db, owner);
    assert!(db.advance_fleet_run(owner, &revision).is_err());
    db.delta(request.ticket, "已核对");
    db.finish(request.ticket, Ok(())).unwrap();
    assert!(db.advance_fleet_run(owner, "过期版本").is_err());
    db.db.execute_batch("CREATE TEMP TRIGGER block_reset BEFORE UPDATE ON host_threads BEGIN SELECT RAISE(ABORT,'fail write'); END;").unwrap();
    assert!(db.advance_fleet_run(owner, &revision).is_err());
    assert_eq!(db.fleet_history(owner).unwrap(), json!([]));
    assert_eq!(db.board(owner).unwrap()["status"], "completed");
    assert_eq!(db.workers(Some(owner)).unwrap().len(), 1);
    db.db.execute_batch("DROP TRIGGER block_reset;").unwrap();
    db.advance_fleet_run(owner, &revision).unwrap();
    assert!(db.advance_fleet_run(owner, &revision).is_err());
    assert!(db.worker_report(owner, &w.id, 0, 100).is_err());
    assert!(db.workers(Some(owner)).unwrap().is_empty());
    assert!(db.board(owner).unwrap().is_null());
    let next = db.host_begin(owner, "确认报销", None, None).unwrap();
    assert_eq!(
        next.messages,
        vec![json!({"role":"user","content":"确认报销"})]
    );
    db.finish(next.ticket, Ok(())).unwrap();
    let prior = db.fleet_history_board(owner, &w.run).unwrap();
    assert_eq!(prior["workers"][0]["collected"], true);
    assert_eq!(prior["goal"], "核对公示日期");
    assert!(!prior.to_string().contains("第一个答复"));
}

#[test]
fn legacy_closed_board_can_advance_without_reviving_pinned_sources_or_weakening_policy() {
    let db = Store::memory();
    db.host_create(&json!({"id":"upgrade"})).unwrap();
    let owner = db.host_id("upgrade", false).unwrap();
    let doc = db
        .host_resources(&json!({"type":"knowledge.import","user_gesture":true,
        "title":"材料甲","content":"只给上一轮的资料"}))
        .unwrap()
        .response["imported"]["id"]
        .clone();
    let save = json!({"type":"pack.save_user","user_gesture":true,"apply_thread_id":"upgrade",
        "name":"校对","system_prompt_append":"复核措辞","knowledge_ids":[doc],
        "tools":{"mode":"unchanged","deny":["click"]}});
    let pack = db.pack_request(&save, |_| false).unwrap().response["pack_id"].clone();
    assert_eq!(
        db.host_row(owner).unwrap()["active_knowledge_ids"],
        json!([doc])
    );
    let board = db.add_hint(owner, "第一项").unwrap();
    db.abandon_board(owner, &db.board_revision(owner, &board))
        .unwrap();
    // Older releases only had the first hint and its recorded origin to recover
    // a personal board's run. No schema migration may mint authority for it.
    db.db
        .execute(
            "UPDATE native_board SET board=json_remove(board,'$.run_id') WHERE owner=?",
            [owner],
        )
        .unwrap();
    let current = db.board(owner).unwrap();
    let previous = current["run_id"].clone();
    assert_eq!(previous, current["hints"][0]["id"]);
    db.advance_fleet_run(owner, &db.board_revision(owner, &current))
        .unwrap();
    assert!(db.host_remove("upgrade", "hard", true).is_err());
    let reset = db.host_row(owner).unwrap();
    assert_eq!(reset["active_knowledge_ids"], json!([]));
    assert_eq!(reset["mission_pack_id"], pack);
    assert!(!packs::permits(&reset, "click"));
    assert!(db.pack_prefix(owner).unwrap().unwrap().contains("复核措辞"));
    assert!(!db.pack_taints(owner).unwrap().is_public());
    assert_eq!(
        db.pack(pack.as_str().unwrap()).unwrap()["knowledge_refs"],
        json!([doc])
    );
    for (key, value) in [
        ("active_skill_ids", json!(["old"])),
        ("active_mcp_server_ids", json!(["old"])),
        ("active_knowledge_ids", json!([doc])),
        ("pinned_tabs", json!([5])),
        ("knowledge_selection_mode", json!("all")),
    ] {
        assert!(
            db.host_update(owner, &json!({"updates":{key:value}}))
                .is_err()
        );
    }
    let pin = json!({"type":"knowledge.import","user_gesture":true,
        "title":"旧的导入窗口","content":"不该跨任务固定","pin_thread_id":"upgrade"});
    assert!(db.host_resources(&pin).is_err());
    assert_eq!(
        db.panel_list(false).unwrap()["docs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let apply = json!({"type":"pack.apply","user_gesture":true,"thread_id":"upgrade","pack_id":pack,"fleet_after_run_id":previous});
    let mut stale = apply.clone();
    stale.as_object_mut().unwrap().remove("fleet_after_run_id");
    assert!(db.pack_request(&stale, |_| false).is_err());
    assert!(db.pack_request(&save, |_| false).is_err());
    assert_eq!(
        db.host_row(owner).unwrap()["active_knowledge_ids"],
        json!([])
    );
    db.pack_request(&apply, |_| false).unwrap();
    assert_eq!(
        db.host_row(owner).unwrap()["active_knowledge_ids"],
        json!([doc])
    );
}

#[test]
fn restarted_chat_keeps_history_but_recall_digest_and_forks_stay_inside_the_chosen_task() {
    let dir = private_test_dir();
    let mut db = Store::open(dir.path()).unwrap();
    db.host_create(&json!({"id":"parent"})).unwrap();
    let owner = db.host_id("parent", false).unwrap();
    let first = db.host_begin(owner, "首轮校对", None, None).unwrap();
    db.delta(first.ticket, "oldTurnSentinel");
    db.finish(first.ticket, Ok(())).unwrap();
    db.add_hint(owner, "检查日期").unwrap();
    let open = db.board(owner).unwrap();
    let abandoned = db
        .abandon_board(owner, &db.board_revision(owner, &open))
        .unwrap();
    let old = db.fleet_run_id(owner).unwrap().unwrap();
    let revision = db.board_revision(owner, &abandoned);
    let old_summary = db.digest_source("parent").unwrap();
    db.advance_fleet_run(owner, &revision).unwrap();
    assert!(db.digest_source("parent").is_err());
    assert!(
        db.commit_digest(
            &old_summary,
            "model",
            r#"{"tldr":"旧摘要","tags":["新","旧"],"bullets":["已记录"]}"#,
            || true
        )
        .is_err()
    );
    drop(db);
    let mut db = Store::open(dir.path()).unwrap();
    assert_eq!(db.fleet_history(owner).unwrap()[0]["status"], "abandoned");
    assert_eq!(
        db.fleet_history_board(owner, &old).unwrap()["hints"][0]["text"],
        "检查日期"
    );
    assert!(db.board(owner).unwrap().is_null());
    let next = db.host_begin(owner, "第二轮问题", None, None).unwrap();
    db.delta(next.ticket, "newTurnSentinel");
    db.finish(next.ticket, Ok(())).unwrap();
    let digest = db.digest_source("parent").unwrap();
    assert!(digest.excerpts().contains("newTurnSentinel"));
    assert!(!digest.excerpts().contains("oldTurnSentinel"));
    let history = db.host_history(owner).unwrap()["messages"].clone();
    let old_reply = &history[1]["id"];
    let new_reply = &history[3]["id"];
    let user_request = db.host_begin(owner, "继续", None, None).unwrap();
    assert!(
        !json!(user_request.messages)
            .to_string()
            .contains("oldTurnSentinel")
    );
    assert_eq!(
        db.recall_page(owner, &json!({"query":"oldTurnSentinel"}))
            .unwrap()["total_scanned"],
        2
    );
    let cursor = json!({"before_message_id":old_reply,"query":"oldTurnSentinel"});
    assert!(db.validate_recall_cursor(owner, &cursor).is_err());
    assert!(db.recall_page(owner, &cursor).is_err());
    db.finish(user_request.ticket, Ok(())).unwrap();
    db.host_update(
        owner,
        &json!({"fleet_after_run_id":old,"updates":{"active_knowledge_ids":["new-only"]}}),
    )
    .unwrap();
    let fork = db
        .host_fork(owner, &json!({"message_id":new_reply}))
        .unwrap();
    assert_eq!(fork["messages"].as_array().unwrap().len(), 2);
    assert_eq!(fork["messages"][1]["content"], "newTurnSentinel");
    assert!(fork["thread"]["fleet_after_run_id"].is_null());
    let historical = db
        .host_fork(owner, &json!({"message_id":old_reply}))
        .unwrap();
    assert_eq!(historical["messages"][1]["content"], "oldTurnSentinel");
    assert_eq!(historical["thread"]["active_knowledge_ids"], json!([]));
    db.host_remove("parent", "trash", false).unwrap();
    db.host_remove("parent", "restore", false).unwrap();
    assert_eq!(db.fleet_history(owner).unwrap()[0]["run_id"], old);
    db.host_remove("parent", "trash", false).unwrap();
    db.host_remove("parent", "hard", false).unwrap();
    assert_eq!(db.fleet_history(owner).unwrap(), json!([]));
}
