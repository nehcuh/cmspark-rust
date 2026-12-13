use super::{Store, Value, identity, json, review_id};
fn job() -> Value {
    json!({"request_id":"scope-1","repository":"https://example.invalid/a/demo.git/","base":"a".repeat(40),"head":"b".repeat(40)})
}
fn report(v: &Value) -> Value {
    json!({"review_id":v["review_id"],"repository":v["repository"],"base":v["base"],"head":v["head"],
        "status":"partial","diff_hash":null,"summary":"专用文本只供核对","findings":[{"path":"src/demo.rs","severity":"info",
        "summary":"建议补充单元测试","side":"new","line":1}],"reviewed_files":["src/demo.rs"],"mappings":[]})
}
#[test]
fn fork_after_handback_keeps_paired_turns_and_attachment_order_only() {
    let mut db = Store::memory();
    db.host_create(&json!({"id":"a"})).unwrap();
    let row = db.host_id("a", false).unwrap();
    let first = db.host_begin(row, "first", None, None).unwrap();
    db.delta(first.ticket, "answer");
    db.finish(first.ticket, Ok(())).unwrap();
    let created = db.create_review("a", &job()).unwrap();
    let id = created["review_id"].as_str().unwrap();
    let (rid, _) = db.receive_review("a", id, &report(&created)).unwrap();
    assert!(
        db.host_fork(row, &json!({"message_id":format!("code-review-{rid}")}))
            .is_err()
    );
    let second = db
        .host_begin(row, "attached", Some("upload"), Some("digest"))
        .unwrap();
    let reply = db.host_turn(second.ticket).unwrap().reply;
    db.delta(second.ticket, "after");
    db.finish(second.ticket, Ok(())).unwrap();
    let fork = db.host_fork(row, &json!({"message_id":reply})).unwrap();
    assert_eq!(fork["messages"].as_array().unwrap().len(), 4);
    assert!(!fork.to_string().contains(&rid));
    let copy = db
        .host_id(fork["thread"]["id"].as_str().unwrap(), false)
        .unwrap();
    assert!(
        db.host_regenerate(copy, fork["messages"][3]["id"].as_str().unwrap(), None)
            .is_err()
    );
    let next = db.host_begin(copy, "next", None, None).unwrap();
    assert_eq!(next.messages.len(), 5);
    assert_eq!(next.messages[2]["content"], "attached");
    assert!(db.host_history(row).unwrap().to_string().contains(&rid));
    db.db
        .execute(
            "UPDATE lines SET body=body||' altered' WHERE body LIKE '已确认导入外部评审报告。%'",
            [],
        )
        .unwrap();
    assert!(db.host_fork(row, &json!({"message_id":reply})).is_err());
}
#[test]
fn review_notice_never_enters_model_history_or_hides_an_unpaired_message() {
    let tmp = crate::store::private_test_dir();
    let mut db = Store::open(tmp.path()).unwrap();
    db.host_create(&json!({"id":"a"})).unwrap();
    let created = db.create_review("a", &job()).unwrap();
    let id = created["review_id"].as_str().unwrap();
    let (rid, _) = db.receive_review("a", id, &report(&created)).unwrap();
    let row = db.host_id("a", false).unwrap();
    db.select(row).unwrap();
    db.db
        .execute(
            "UPDATE host_messages SET public_id='not-a-receipt' WHERE thread=?",
            [row],
        )
        .unwrap();
    assert!(db.begin("继续", false).is_err());
    db.db
        .execute(
            "UPDATE host_messages SET public_id=? WHERE thread=?",
            rusqlite::params![format!("code-review-{rid}"), row],
        )
        .unwrap();
    db.db
        .execute(
            "UPDATE lines SET body=body||' altered' WHERE thread=?",
            [row],
        )
        .unwrap();
    db.select(row).unwrap();
    assert!(db.begin("继续", false).is_err());
    db.db
        .execute(
            "UPDATE lines SET body=? WHERE thread=?",
            rusqlite::params![super::notice(id, &rid), row],
        )
        .unwrap();
    db.select(row).unwrap();
    let request = db.begin("继续", false).unwrap();
    assert_eq!(
        request.messages,
        vec![json!({"role":"user","content":"继续"})]
    );
    assert!(db.lines[0].body.contains(&rid));
}
#[test]
fn immutable_scope_import_and_receipt_live_only_in_the_original_chat() {
    let tmp = crate::store::private_test_dir();
    let db = Store::open(tmp.path()).unwrap();
    for k in ["a", "b"] {
        db.host_create(&json!({"id":k})).unwrap();
    }
    let created = db.create_review("a", &job()).unwrap();
    assert_eq!(created["repository"], "https://example.invalid/a/demo");
    assert_eq!(created["identity_state"], "requested_only");
    assert_eq!(created, db.create_review("a", &job()).unwrap());
    let id = created["review_id"].as_str().unwrap();
    let read = json!({"review_id":id});
    assert!(db.read_review("b", &read).is_err());
    let mut conflict = job();
    conflict["head"] = json!("f".repeat(40));
    assert!(db.create_review("a", &conflict).is_err());
    let r = report(&created);
    assert!(db.receive_review("b", id, &r).is_err());
    let scope = db.review_scope("a", id).unwrap();
    assert!(scope.template().contains("未经本应用验证"));
    assert!(scope.validate(&r).is_ok());
    db.db.execute_batch("CREATE TEMP TRIGGER fail BEFORE INSERT ON lines BEGIN SELECT RAISE(ABORT,'full'); END;").unwrap();
    assert!(db.receive_review("a", id, &r).is_err());
    assert!(db.read_review("a", &read).unwrap()["receipt"].is_null());
    db.db.execute_batch("DROP TRIGGER fail;").unwrap();
    let (receipt, notification) = db.receive_review("a", id, &r).unwrap();
    assert!(!notification.unwrap().to_string().contains("专用文本"));
    drop(db);
    let db = Store::open(tmp.path()).unwrap();
    assert_eq!(db.receive_review("a", id, &r).unwrap(), (receipt, None));
    let view = db.read_review("a", &read).unwrap();
    assert_eq!(view["review_ready"], false);
    assert_eq!(view["receipt"]["report"], r);
    let again = db.create_review("a", &job()).unwrap();
    assert!(again["receipt"].is_null());
    let mut different = r.clone();
    different["summary"] = json!("改动后的报告");
    assert!(db.receive_review("a", id, &different).is_err());
    let row = db.host_id("a", false).unwrap();
    let history = db.host_history(row).unwrap();
    assert!(!history.to_string().contains("专用文本"));
    assert_eq!(history["messages"].as_array().unwrap().len(), 1);
    db.save_loop(row, &Default::default(), true).unwrap();
    assert!(db.review_scope("a", id).is_err());
    assert!(db.receive_review("a", id, &r).is_err());
    db.host_remove("a", "hard", false).unwrap();
    assert_eq!(
        db.db
            .query_row("SELECT count(*) FROM external_reviews", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[test]
fn reports_cannot_claim_other_evidence_or_smuggle_launch_fields() {
    for (k, v) in [
        ("command", json!("never")),
        ("diff", json!({"id":"fake"})),
        ("repository", json!("file:///forbidden")),
        ("repository", json!("https://a:b@example.invalid/repo")),
        (
            "repository",
            json!("https://example.invalid/repo?token=secret"),
        ),
        ("base", json!("b".repeat(40))),
        ("head", json!("F".repeat(40))),
    ] {
        let mut request = job();
        request[k] = v;
        assert!(identity(&request).is_err());
    }
    let db = Store::memory();
    db.host_create(&json!({"id":"a"})).unwrap();
    let created = db.create_review("a", &job()).unwrap();
    let id = created["review_id"].as_str().unwrap();
    assert!(review_id(&json!({"review_id":id,"thread_id":"other"})).is_err());
    let scope = db.review_scope("a", id).unwrap();
    for (k, v) in [
        ("argv", json!(["sh"])),
        ("diff_hash", json!("1".repeat(64))),
        ("base", json!("0".repeat(40))),
        ("review_id", json!("other")),
        ("summary", json!("bad\u{202e}")),
        ("summary", json!("password=synthetic-token")),
        ("reviewed_files", json!(["../outside"])),
        ("reviewed_files", json!(["a", "a"])),
        ("mappings", json!([{"kind":"test"}])),
        ("summary", json!("x".repeat(16_385))),
    ] {
        let mut r = report(&created);
        r[k] = v;
        assert!(scope.validate(&r).is_err(), "{k}");
    }
}

#[test]
fn a_diff_is_an_exact_same_chat_reference_and_never_a_host_verified_comparison() {
    let db = Store::memory();
    for id in ["a", "b"] {
        db.host_create(&json!({"id":id})).unwrap();
    }
    let mut request = job();
    let title = format!(
        "☁️ https://example.invalid/a/demo {} {} ABC-456\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    let text = "diff --git a/src/demo.rs b/src/demo.rs\n--- a/src/demo.rs\n+++ b/src/demo.rs\n@@ -3 +1 @@\n-old\n+new\n";
    let mut page = json!({"tab_id":3,"origin":"https://fixture.invalid","text":title.clone()+text,"truncated":true});
    db.note_page("a", "flow", "first", "get_page_text", &mut page, true)
        .unwrap();
    let span = |start: usize, excerpt: &str| {
        json!({"observation_id":page["observation_id"],"start":start,
        "end":start+excerpt.chars().count(),"excerpt":excerpt})
    };
    let meta = span(0, &title);
    let business = json!({"kind":"requirement","external_id":"ABC-456","citation":meta});
    request["business_context"] = json!([business]);
    request["identity_citations"] = json!([meta]);
    request["diff"] = span(title.chars().count(), text);
    assert!(db.create_review("b", &request).is_err());
    let mut forged = request.clone();
    forged["diff"]["excerpt"] = json!(text.replace("new", "bad"));
    assert!(db.create_review("a", &forged).is_err());
    forged = request.clone();
    forged["business_context"][0]["external_id"] = json!("456");
    assert!(db.create_review("a", &forged).is_err());
    let info = db.create_review("a", &request).unwrap();
    assert_eq!(info["identity_state"], "page_text_present");
    assert_eq!(info["coverage"], "partial");
    assert_eq!(info["review_ready"], false);
    let scope = db
        .review_scope("a", info["review_id"].as_str().unwrap())
        .unwrap();
    let mut r = report(&info);
    assert!(scope.validate(&r).is_err());
    r["diff_hash"] = info["diff_hash"].clone();
    r["mappings"] = json!([business]);
    r["mappings"][0]["assessment"] = json!("待核验");
    scope.validate(&r).unwrap();
    for (key, value) in [
        ("reviewed_files", json!(["other.rs"])),
        ("diff_hash", json!("0".repeat(64))),
    ] {
        let mut bad = r.clone();
        bad[key] = value;
        assert!(scope.validate(&bad).is_err());
    }
    r["findings"][0]["side"] = json!("old");
    assert!(scope.validate(&r).is_err());
    r["findings"][0]["line"] = json!(3);
    scope.validate(&r).unwrap();
    r["mappings"][0]["external_id"] = json!("foreign");
    assert!(scope.validate(&r).is_err());
    db.db.execute("DELETE FROM browser_unchanged", []).unwrap();
    assert!(
        db.review_scope("a", info["review_id"].as_str().unwrap())
            .is_err()
    );
}
