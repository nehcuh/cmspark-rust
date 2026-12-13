use super::{mutate, read};
use crate::store::{Store, private_test_dir};
use serde_json::json;

#[test]
fn candidate_updates_are_scoped_to_a_thread_and_fixed_revision() {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    for id in ["a", "b"] {
        db.host_create(&json!({"id":id})).unwrap();
    }
    let row = db.host_id("a", false).unwrap();
    let other = db.host_id("b", false).unwrap();
    let create = json!({"kind":"development_trace.v1","title":"[fixture](https://fixture.invalid)",
        "target":{"environment":"sandbox"},"request_id":"create"});
    let first = mutate(&db, row, &create, true).unwrap();
    let id = first["draft_id"].as_str().unwrap();
    assert!(!first["ready"].as_bool().unwrap());
    assert!(read(&db, other, id, false).is_err());
    let mut page = json!({"origin":"https://fixture.invalid","tab_id":12,"text":"😀 e\u{301}\r\nnon-prod and ABC-22","truncated":false});
    db.note_page("a", "e", "c", "get_page_text", &mut page, true)
        .unwrap();
    let citation = |start: u64, end: u64, excerpt: &str| json!({"observation_id":page["observation_id"],"start":start,"end":end,"excerpt":excerpt});
    let update = json!({"draft_id":id,"expected_revision":1,"request_id":"next",
        "fields":{"requirement.id":{"value":"ABC-22","citations":[citation(17,23,"ABC-22")]},
          "code.requirement_id":{"value":"prod","citations":[citation(8,12,"prod")]}},
        "story_draft_text":"<img src=x>"});
    let second = mutate(&db, row, &update, false).unwrap();
    assert_eq!(second["revision"], 2);
    assert_eq!(mutate(&db, row, &create, true).unwrap(), first);
    assert_eq!(mutate(&db, row, &update, false).unwrap(), second);
    let view = read(&db, row, id, true).unwrap();
    let valid = &view["json"]["fields"]["requirement.id"];
    assert_eq!(valid["sources"].as_array().unwrap().len(), 1);
    assert_eq!(valid["state"], "unverified");
    assert!(
        view["json"]["fields"]["code.requirement_id"]["reasons"]
            .to_string()
            .contains("UNSUPPORTED_VALUE")
    );
    let md = view["markdown"].as_str().unwrap();
    assert!(!md.contains("<img") && !md.contains("](https://"));
    let mut bad = update.clone();
    bad["request_id"] = json!("late");
    assert!(mutate(&db, row, &bad, false).is_err());
    bad["expected_revision"] = json!(2);
    for (key, value) in [
        ("relations", json!({"criteria_cases":{"citations":[]}})),
        ("ready", json!(true)),
        (
            "fields",
            json!({"requirement.id":{"state":"supported","value":"x","citations":[]}}),
        ),
        (
            "fields",
            json!({"defects.ids":{"value":["x","x"],"citations":[],"coverage_citations":[]}}),
        ),
        (
            "fields",
            json!({"defects.ids":{"value":[],"citations":[{"member_index":0}],"coverage_citations":[]}}),
        ),
    ] {
        let mut attempt = bad.clone();
        attempt[key] = value;
        assert!(mutate(&db, row, &attempt, false).is_err(), "{attempt}");
    }
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    assert_eq!(mutate(&db, row, &update, false).unwrap(), second);
    assert_eq!(read(&db, row, id, false).unwrap()["draft"]["revision"], 2);
}

#[test]
fn linked_reviews_preserve_separate_reports_and_never_silently_rebind() {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    db.host_create(&json!({"id":"a"})).unwrap();
    let row = db.host_id("a", false).unwrap();
    let draft = mutate(
        &db,
        row,
        &json!({"kind":"change_material.v1","title":"change","request_id":"d",
       "target":{"environment":"sandbox","business_system_id":"demo"}}),
        true,
    )
    .unwrap();
    let id = draft["draft_id"].as_str().unwrap();
    let job = json!({"request_id":"r","repository":"https://fixture.invalid/a/b","base":"a".repeat(40),"head":"b".repeat(40),
        "materials":[{"draft_id":id,"revision":1}]});
    let scope = db.create_review("a", &job).unwrap();
    let key = scope["review_id"].as_str().unwrap();
    let mut report = json!({"review_id":key,"repository":job["repository"],"base":job["base"],"head":job["head"],
        "status":"partial","diff_hash":null,"summary":"model","reviewed_files":[],"findings":[],"mappings":[]});
    let model = db.assess_review("a", &report).unwrap();
    assert_eq!(model, db.assess_review("a", &report).unwrap());
    report["summary"] = json!("external");
    assert!(db.assess_review("a", &report).is_err());
    db.receive_review("a", key, &report).unwrap();
    let review = db.review_scope("a", key).unwrap();
    let rendered = review.render(&db, id).unwrap();
    let body = &rendered["json"]["code_review"];
    assert_eq!(body["receipt"]["report"]["summary"], "external");
    assert_eq!(body["assessment"]["report"]["summary"], "model");
    assert_eq!(body["review_ready"], false);
    assert!(review.render(&db, "different").is_err());
    let retry = db.create_review("a", &job).unwrap();
    assert!(retry["receipt"].is_null() && retry["assessment"].is_null());
    mutate(
        &db,
        row,
        &json!({"draft_id":id,"request_id":"d2","expected_revision":1,
        "fields":{"release.id":{"value":"R-1","citations":[]}}}),
        false,
    )
    .unwrap();
    assert!(review.render(&db, id).is_err());
}
