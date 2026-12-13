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
