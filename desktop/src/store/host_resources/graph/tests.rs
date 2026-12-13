use super::*;
fn add(db: &Store, n: usize) -> String {
    db.host_resources(
        &json!({"type":"knowledge.import","user_gesture":true,"title":format!("报销流程 {n}"),
        "content":format!("正文独有字段 {n}"),"tags":["发票"]}),
    )
    .unwrap()
    .response["imported"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}
fn request(db: &Store) -> GraphReview {
    let (frame, job) = db
        .knowledge_graph(&json!({"user_gesture":true,"organize":true}), true)
        .unwrap();
    assert_eq!(frame["organizing"], true);
    job.unwrap()
}
fn view(db: &Store, m: Value) -> Value {
    db.knowledge_graph(&m, true).unwrap().0
}
fn answer(a: &str, b: &str) -> String {
    json!({"groups":[{"name":"费用审核","ids":[a,b]}],"relations":[{"a":a,"b":b,"confidence":0.93,"reason":"共享发票"}]}).to_string()
}
#[test]
fn same_index_serves_related_and_graph_without_body_and_reuses_the_topology() {
    let db = Store::memory();
    assert_eq!(view(&db, json!({}))["status"], "too_few");
    let a = add(&db, 0);
    assert_eq!(view(&db, json!({}))["status"], "ok");
    let b = add(&db, 1);
    let frame = view(&db, json!({}));
    let writes = db.db.total_changes();
    assert_eq!(frame, view(&db, json!({})));
    assert_eq!(db.db.total_changes(), writes);
    assert!(!frame.to_string().contains("正文独有字段"));
    assert_eq!(frame["edges"].as_array().unwrap().len(), 1);
    let edge = &frame["edges"][0];
    assert!(edge["a"].as_str() < edge["b"].as_str());
    let r = db
        .host_resources(&json!({"type":"knowledge.related","id":a}))
        .unwrap()
        .response;
    assert_eq!(r["related"][0]["id"], b);
    assert_eq!(r["related"][0]["score"], edge["score"]);
    assert_eq!(r["related"][0]["shared_tags"], json!(["发票"]));
    db.host_resources(&json!({"type":"knowledge.update","id":b,"tags":[],"user_gesture":true}))
        .unwrap();
    let score = view(&db, json!({}))["edges"][0]["score"].as_f64().unwrap();
    assert!(score > 0. && score <= 1.5);
}
#[test]
fn fabricated_relation_duplicate_members_missing_click_and_body_change_do_not_replace_a_review() {
    let db = Store::memory();
    let a = add(&db, 0);
    let b = add(&db, 1);
    assert!(view(&db, json!({"organize":true}))["organize_error"].is_string());
    assert!(
        db.knowledge_graph(&json!({"user_gesture":true,"organize":true}), false)
            .unwrap()
            .1
            .is_none()
    );
    let job = request(&db);
    assert!(!format!("{:?}", job.messages).contains("正文独有字段"));
    let prev = job
        .finish(&db, &Value::Null, Ok(answer(&a, &b)), true)
        .unwrap();
    assert_eq!(prev["organized"], true);
    let mut invalid: Value = serde_json::from_str(&answer(&a, &b)).unwrap();
    invalid["relations"][0]["b"] = json!("fake");
    for text in [
        invalid.to_string(),
        answer(&a, &a),
        answer(&a, &b).replace("费用审核", "password: abc"),
    ] {
        let frame = request(&db)
            .finish(&db, &Value::Null, Ok(text), true)
            .unwrap();
        assert!(frame["organize_error"].is_string());
        assert_eq!(frame["relations"], prev["relations"]);
    }
    let stale = request(&db);
    db.host_resources(
        &json!({"type":"knowledge.update","id":a,"body":"修改了正文","user_gesture":true}),
    )
    .unwrap();
    let after = stale
        .finish(&db, &Value::Null, Ok(answer(&a, &b)), true)
        .unwrap();
    assert_eq!(after["organize_error"], CHANGED);
    assert_eq!(after["stale"], true);
}
#[test]
fn lock_survives_restart_and_automatic_clusters_and_dissolves_on_delete() {
    let directory = crate::store::private_test_dir();
    let db = Store::open(directory.path()).unwrap();
    let a = add(&db, 0);
    let b = add(&db, 1);
    let frame = request(&db)
        .finish(&db, &Value::Null, Ok(answer(&a, &b)), true)
        .unwrap();
    let key = frame["nodes"][0]["group_key"].as_str().unwrap();
    assert!(key.starts_with("l:"));
    assert!(view(&db, json!({"lock_group":key}))["organize_error"].is_string());
    assert_eq!(
        view(&db, json!({"lock_group":key,"user_gesture":true}))["labels"][key]["locked"],
        true
    );
    drop(db);
    let db = Store::open(directory.path()).unwrap();
    for i in 2..20 {
        add(&db, i);
    }
    let large = view(&db, json!({}));
    assert_eq!(large["tf_switch_notice"], true);
    assert!(large.get("relations").is_none());
    assert_eq!(large["labels"][key]["locked"], true);
    assert!(
        large["labels"]
            .as_object()
            .unwrap()
            .keys()
            .any(|k| k.starts_with("c:"))
    );
    assert!(!large.to_string().contains("正文独有字段"));
    assert_eq!(
        view(&db, json!({"ack_tf_switch":true,"user_gesture":true}))["tf_switch_notice"],
        false
    );
    assert!(
        db.knowledge_graph(&json!({"organize":true,"user_gesture":true}), true)
            .unwrap()
            .1
            .is_none()
    );
    db.host_resources(&json!({"type":"knowledge.delete","id":a,"user_gesture":true}))
        .unwrap();
    let smaller = view(&db, json!({}));
    assert_eq!(smaller["lock_dissolved"], true);
    assert_eq!(smaller["relations"], json!([]));
    assert_ne!(smaller["labels"][key]["locked"], true);
}
