use super::*;

#[test]
fn authenticated_panel_starts_in_manual_mode() {
    let s = Store::memory();
    let req = json!({"type":"activity.state","id":"activity-cold"});
    let reply = s.host_activity(&req, || true);
    assert_eq!(reply["state"]["config"]["enabled"], false);
    assert_eq!(reply["state"]["runtime"]["capture_mode"], "manual-only");
    assert_eq!(reply["state"]["revision"], 0);
    assert_eq!(
        s.host_activity(&req, || false)["error_code"],
        "SESSION_CLOSED"
    );
}

use base64::{Engine as _, engine::general_purpose::STANDARD};

fn send(s: &Store, mut m: Value) -> Value {
    m["id"] = json!("activity-test");
    s.host_activity(&m, || true)
}
fn state(s: &Store) -> Value {
    send(s, json!({"type":"activity.state"}))["state"].clone()
}

fn png() -> Vec<u8> {
    // Five bitmap characters, independent of installed fonts and user windows.
    let glyphs = [
        [17, 17, 17, 31, 17, 17, 17],
        [31, 16, 16, 30, 16, 16, 31],
        [16, 16, 16, 16, 16, 16, 31],
        [16, 16, 16, 16, 16, 16, 31],
        [14, 17, 17, 17, 17, 17, 14],
    ];
    let mut pixels = vec![255u8; 480 * 150];
    for (i, glyph) in glyphs.iter().enumerate() {
        for y in 0..84 {
            for x in 0..60 {
                if glyph[y / 12] & (16 >> (x / 12)) != 0 {
                    pixels[(y + 33) * 480 + 39 + i * 84 + x] = 0;
                }
            }
        }
    }
    let mut bytes = Vec::new();
    let encoder = png::Encoder::new(&mut bytes, 480, 150);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    bytes
}
fn frame() -> Value {
    json!({"type":"activity.import","id":"mini-test","image_base64":STANDARD.encode(png())})
}

#[cfg(target_os = "macos")]
impl MiniTodo {
    pub(crate) fn fixture(revision: u64, text: &str) -> Self {
        Self::read(
            zeroize::Zeroizing::new(png()),
            revision,
            "zh-Hans",
            |_, _| Some(text.into()),
        )
        .unwrap()
    }
}

#[cfg(target_os = "macos")]
#[test]
fn mini_todo_commits_only_reviewed_text_and_rolls_back_the_source_on_any_error() {
    let db = Store::memory();
    let original = state(&db);
    let first = MiniTodo::fixture(0, "首行\n请核对原文");
    assert_eq!(state(&db), original);
    assert!(first.save(&db, " ").is_err());
    assert_eq!(state(&db), original);
    db.db.execute_batch("CREATE TRIGGER block_todo BEFORE INSERT ON panel_personal_todos BEGIN SELECT RAISE(ABORT,'test refusal'); END;").unwrap();
    assert!(first.save(&db, "整理资料").is_err());
    assert_eq!(state(&db), original);
    db.db.execute_batch("DROP TRIGGER block_todo").unwrap();
    first.save(&db, "整理资料").unwrap();
    let saved = state(&db);
    let todo = &saved["todos"][0];
    assert_eq!(todo["title"], "整理资料");
    assert_eq!(todo["owner"], "我");
    assert_eq!(todo["evidence"]["source_id"], saved["sources"][0]["id"]);
    assert_eq!(todo["evidence"]["quote"], first.text());
    assert_eq!(todo["reminder"]["status"], "none");
    assert!(todo["remind_at"].is_null());
    assert!(first.save(&db, "重复提交").is_err());
    let revision = saved["revision"].as_u64().unwrap();
    let changed = MiniTodo::fixture(revision, "没有核对过的文字");
    assert!(changed.save(&db, "另一个任务").is_err());
    assert_eq!(state(&db), saved);
    let repeated = MiniTodo::fixture(revision, first.text());
    repeated.save(&db, "核实资料").unwrap();
    let linked = state(&db);
    assert_eq!(linked["todos"].as_array().unwrap().len(), 2);
    assert_eq!(linked["sources"].as_array().unwrap().len(), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn mini_invalid_picture_and_revision_conflict_never_create_data() {
    assert!(
        MiniTodo::read(
            zeroize::Zeroizing::new(vec![0; 12]),
            0,
            "zh-Hans",
            |_, _| panic!("invalid image reached OCR")
        )
        .is_err()
    );
    let db = Store::memory();
    let stale = MiniTodo::fixture(0, "");
    let result = send(
        &db,
        json!({"type":"activity.configure","patch":{"retention_days":2},"expected_revision":0}),
    );
    assert_eq!(result["ok"], true);
    assert!(stale.save(&db, "手动输入").is_err());
    assert_eq!(state(&db), result["state"]);
    MiniTodo::fixture(1, "").save(&db, "手动输入").unwrap();
    let now = state(&db);
    assert_eq!(now["todos"][0]["title"], "手动输入");
    assert_eq!(now["sources"][0]["recognition"]["status"], "failed");
}
fn synthetic(s: &Store) -> image::Prepared {
    s.activity_import(&frame())
        .unwrap()
        .decode(|_, _| Some("private-fixture-text".into()))
}
fn import(s: &Store) -> Value {
    let reply = s.finish_activity_import(synthetic(s), || true);
    assert_eq!(reply["ok"], true);
    reply["source_id"].clone()
}
fn create(s: &Store, source: &Value, task: Value) -> Value {
    send(
        s,
        json!({"type":"todo.create","source_id":source,"expected_revision":state(s)["revision"],"task":task}),
    )
}

#[test]
fn import_authorization_revision_and_png_rejections_are_atomic() {
    let s = Store::memory();
    for request in [
        json!({"type":"activity.scan"}),
        json!({"type":"activity.preview","app_id":"test.app"}),
        json!({"type":"activity.bind_window","app_id":"test.app"}),
        json!({"type":"activity.analyze","once":true}),
        json!({"type":"activity.configure","patch":{"retention_days":5,"enabled":true},"expected_revision":0}),
        json!({"type":"activity.configure","patch":{"dedicated_vision":{"api_key":"fixture-private"}},"expected_revision":0}),
        json!({"type":"activity.configure","patch":{"image_ai_enabled":true},"expected_revision":0}),
        json!({"type":"activity.configure","patch":{"ocr_ai_enabled":true},"expected_revision":0}),
        json!({"type":"activity.configure","patch":{"retention_days":0},"expected_revision":0}),
        json!({"type":"activity.delete","source_id":null}),
    ] {
        let result = send(&s, request);
        assert_eq!(result["ok"], false);
        assert!(!result.to_string().contains("fixture-private"));
    }
    assert_eq!(state(&s)["revision"], 0);
    for key in [
        "once",
        "expected_model_target",
        "user_gesture",
        "file",
        "path",
    ] {
        let mut req = frame();
        req[key] = json!(true);
        assert!(s.activity_import(&req).is_err());
    }
    let mut stale = png();
    stale[42] ^= 1;
    let mut large = png();
    large[16..20].copy_from_slice(&8193u32.to_be_bytes());
    let mut trailing = png();
    trailing.extend(png());
    for bytes in [
        png()[..50].to_vec(),
        stale,
        large,
        trailing,
        b"not PNG".to_vec(),
    ] {
        let mut req = frame();
        req["image_base64"] = json!(STANDARD.encode(bytes));
        let input = s.activity_import(&req).unwrap();
        let result = input.decode(|_, _| panic!("invalid image reached OCR"));
        assert_eq!(
            s.finish_activity_import(result, || true)["error_code"],
            "INVALID_IMAGE"
        );
    }
    let current = std::cell::Cell::new(true);
    assert_eq!(
        s.finish_activity_import(synthetic(&s), || current.replace(false))["error_code"],
        "SESSION_CLOSED"
    );
    let before = synthetic(&s);
    assert_eq!(send(&s, json!({"type":"activity.delete"}))["ok"], true);
    assert_eq!(
        s.finish_activity_import(before, || true)["error_code"],
        "REVISION_CONFLICT"
    );
    assert_eq!(state(&s)["sources"], json!([]));
}

#[test]
fn source_bytes_are_private_deduplicated_verified_and_deleted_with_quote() {
    let s = Store::memory();
    let source = import(&s);
    assert_eq!(import(&s), source);
    let snapshot = state(&s);
    assert_eq!(snapshot["sources"].as_array().unwrap().len(), 1);
    assert!(!snapshot.to_string().contains("private-fixture-text"));
    assert!(!snapshot.to_string().contains("data:image"));
    let read = json!({"type":"activity.source","source_id":source});
    let observed = send(&s, read.clone());
    assert_eq!(observed["source"]["ocr_text"], "private-fixture-text");
    assert_eq!(
        observed["source"]["image_data_url"],
        format!("data:image/png;base64,{}", STANDARD.encode(png()))
    );
    assert_eq!(
        create(&s, &source, json!({"title":"跟进","owner":"本机测试"}))["ok"],
        true
    );
    assert_eq!(
        state(&s)["todos"][0]["evidence"]["quote"],
        "private-fixture-text"
    );
    s.db.execute(
        "UPDATE panel_activity_images SET image=zeroblob(length(image))",
        [],
    )
    .unwrap();
    assert_eq!(send(&s, read.clone())["ok"], false);
    let deleted = send(&s, json!({"type":"activity.delete","source_id":source}));
    assert_eq!(deleted["state"]["todos"][0]["title"], "跟进");
    assert_eq!(deleted["state"]["todos"][0]["evidence"]["quote"], "");
    assert_eq!(deleted["state"]["todos"][0]["revision"], 1);
    assert_eq!(send(&s, read)["error_code"], "NOT_FOUND");
    assert_eq!(
        create(&s, &source, json!({"title":"无来源","owner":"test"}))["error_code"],
        "NOT_FOUND"
    );
}

#[test]
fn task_revision_feedback_and_reminder_delivery_are_independent_of_execution_plans() {
    let s = Store::memory();
    let id = import(&s);
    for invalid in [
        json!({"owner":"no-title"}),
        json!({"title":"missing-owner"}),
        json!({"owner":"a","title":"x","due_at":"2026-02-29T19:00:00Z"}),
        json!({"owner":"a","title":"x","due_at":"2028-01-01T19:00:00"}),
        json!({"owner":"a","title":"x","due_at":"9999-12-31T23:59:59-08:00"}),
        json!({"owner":"a","title":"x","due_at":"2000-01-01T01:02:03.1234Z"}),
        json!({"owner":"a","title":"x","due_at":"2000-01-01T01:02:03z"}),
        json!({"owner":"a","title":"x","feedback_required":"yes"}),
        json!({"owner":"a","title":"x","evidence":{"quote":"forged"}}),
    ] {
        assert_eq!(create(&s, &id, invalid)["ok"], false);
    }
    let created = create(
        &s,
        &id,
        json!({"owner":"本机","title":"文本","kind":"supervise","feedback_required":true,
        "due_at":"2028-02-29T19:00:00+08:00","remind_at":"2028-02-29T09:00:00Z"}),
    );
    let todo = &created["state"]["todos"][0];
    assert_eq!(todo["feedback_status"], "pending");
    assert_eq!(todo["due_at"], "2028-02-29T11:00:00.000Z");
    let edit = |rev: u64, patch: Value| {
        send(
            &s,
            json!({"type":"todo.update","todo_id":todo["id"],"expected_revision":rev,"patch":patch}),
        )
    };
    assert_eq!(edit(0, json!({"handling_status":"done"}))["ok"], true);
    assert_eq!(
        edit(0, json!({"title":"stale"}))["error_code"],
        "REVISION_CONFLICT"
    );
    let due = "2028-02-29T09:00:00.000Z".to_string();
    assert!(
        s.claim_due("2028-02-29T08:59:59.999Z".into(), false)
            .unwrap()
            .is_none()
    );
    let claim = s.claim_due(due.clone(), false).unwrap().unwrap();
    assert!(s.claim_due(due.clone(), false).unwrap().is_none());
    s.finish_activity_reminder(claim, Delivery::Submitted)
        .unwrap();
    let updated = edit(3, json!({"remind_at":"2028-02-29T17:00:00+08:00"}));
    assert_eq!(
        updated["state"]["todos"][0]["reminder"]["status"],
        "submitted"
    );
    assert!(s.claim_due(due.clone(), false).unwrap().is_none());
    assert_eq!(
        edit(
            4,
            json!({"remind_at":"2028-01-01T00:00:00Z","feedback_status":"done"})
        )["ok"],
        true
    );
    assert!(s.claim_due(due, false).unwrap().is_none());
    assert!(s.schedules().unwrap().is_empty());
}

#[test]
fn interrupted_claim_is_unknown_and_never_replayed_after_restart() {
    let tmp = crate::store::private_test_dir();
    let s = Store::open(tmp.path()).unwrap();
    let id = import(&s);
    let task = json!({"owner":"local","title":"verify","remind_at":"2020-01-01T00:00:00Z"});
    assert_eq!(create(&s, &id, task)["ok"], true);
    assert!(s.claim_activity_reminder(false).unwrap().is_some());
    drop(s);
    let s = Store::open(tmp.path()).unwrap();
    assert_eq!(state(&s)["todos"][0]["reminder"]["status"], "unknown");
    assert!(s.claim_activity_reminder(false).unwrap().is_none());
}

#[test]
fn unavailable_ocr_keeps_source_without_false_success_and_prunes_expired_bytes() {
    let s = Store::memory();
    let prepared = s.activity_import(&frame()).unwrap().decode(|_, _| None);
    let reply = s.finish_activity_import(prepared, || true);
    assert_eq!(reply["error_code"], "OCR_UNAVAILABLE");
    assert_eq!(
        reply["state"]["sources"][0]["recognition"]["status"],
        "failed"
    );
    s.db.execute(
        "UPDATE panel_activity_images SET captured='2000-02-01T00:00:00Z'",
        [],
    )
    .unwrap();
    assert_eq!(
        send(
            &s,
            json!({"type":"activity.source","source_id":reply["source_id"]})
        )["error_code"],
        "NOT_FOUND"
    );
    assert_eq!(state(&s)["sources"], json!([]));
    assert!(s.claim_activity_reminder(true).unwrap().is_none());
    assert_eq!(state(&s)["sources"], json!([]));
}

#[test]
#[cfg(target_os = "macos")]
#[ignore = "local Vision with a Rust-generated bitmap only"]
fn synthetic_vision() {
    let s = Store::memory();
    let configure = send(
        &s,
        json!({"type":"activity.configure","patch":{"ocr_language":"en-US"},"expected_revision":0}),
    );
    assert_eq!(configure["ok"], true);
    let prepared = s.activity_import(&frame()).unwrap().prepare();
    let response = s.finish_activity_import(prepared, || true);
    assert_eq!(response["ok"], true, "{response}");
    let result = send(
        &s,
        json!({"type":"activity.source","source_id":response["source_id"]}),
    );
    let text = result["source"]["ocr_text"].as_str().unwrap();
    assert!(
        text.replace(' ', "").to_uppercase().contains("HELLO"),
        "recognized {text:?}"
    );
}

#[test]
#[ignore = "test peer for tests/host-activity.mjs"]
fn sidepanel() {
    use std::io::{self, Write};
    if std::env::var_os("CMSPARK_HOST_CONFIG_FIXTURE").is_none() {
        return;
    }
    let s = Store::memory();
    for line in io::stdin().lines() {
        let m: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let response = match m["type"].as_str() {
            Some("fixture.png") => frame(),
            Some("activity.import") => s
                .activity_import(&m)
                .map(|job| {
                    s.finish_activity_import(job.decode(|_, _| Some("本机识别".into())), || {
                        true
                    })
                })
                .unwrap_or_else(|error| error),
            _ => s.host_activity(&m, || true),
        };
        println!("\nHOST_CONFIG {}", json!({"response":response}));
        io::stdout().flush().unwrap();
    }
}

fn extract_message(s: &Store, source: &Value) -> extract::Work {
    s.prepare_analysis(&json!({"type":"activity.analyze","id":"analysis","once":true,"source_id":source,"queue_only":true,
       "expected_model_target":"a".repeat(64)})).unwrap()
}
#[test]
fn ocr_suggestions_are_quoted_reviewed_and_never_schedule_anything_on_their_own() {
    let s = Store::memory();
    let source = import(&s);
    let draft = json!({"title":"待核对事项","owner":"待确认","quote":"fixture-text"});
    let answer = json!({"items":[draft]}).to_string();
    let spoof = json!({"items":[draft,{"owner":"待确认","title":"下一项","quote":"不存在的引文"}]});
    for bad in [
        spoof,
        json!({"items":[draft,draft]}),
        json!({"items":[{"title":"待核对","quote":"fixture","owner":"不存在"}]}),
        json!({"items":[{"title":"待核对","quote":"fixture","owner":"待确认","remind_at":"tomorrow"}]}),
    ] {
        assert_eq!(
            s.finish_analysis(extract_message(&s, &source), Some(&bad.to_string()))["ok"],
            false
        );
        assert!(state(&s)["candidates"].as_array().unwrap().is_empty());
    }
    let result = s.finish_analysis(extract_message(&s, &source), Some(&answer));
    assert_eq!(result["ok"], true);
    let snapshot = state(&s);
    assert!(snapshot["todos"].as_array().unwrap().is_empty());
    let candidate = &snapshot["candidates"][0];
    assert_eq!(candidate["evidence"]["quote"], "fixture-text");
    let mut req = json!({"type":"todo.confirm","candidate_id":candidate["id"],"expected_revision":1,"task":{"title":"本人修改","owner":"本人"}});
    assert_eq!(send(&s, req.clone())["ok"], false);
    req["expected_revision"] = json!(0);
    let reply = send(&s, req.clone());
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(send(&s, req)["ok"], false);
    let saved = &reply["state"]["todos"][0];
    assert_eq!(saved["reminder"]["status"], "none");
    assert_eq!(saved["title"], "本人修改");
    assert_eq!(saved["evidence"]["quote"], "fixture-text");
    assert_eq!(
        s.finish_analysis(extract_message(&s, &source), Some(&answer))["state"]["candidates"],
        json!([])
    );
    let late = extract_message(&s, &source);
    assert_eq!(
        send(&s, json!({"type":"activity.delete","source_id":source}))["ok"],
        true
    );
    assert_eq!(s.finish_analysis(late, Some(&answer))["ok"], false);
    assert_eq!(state(&s)["todos"][0]["evidence"]["quote"], "");
}
#[test]
fn dismissed_candidates_stay_dismissed_and_secrets_are_never_sent_to_the_extractor() {
    let s = Store::memory();
    let source = import(&s);
    let answer =
        json!({"items":[{"title":"核对事项","owner":"待确认","quote":"fixture"}]}).to_string();
    let view = s.finish_analysis(extract_message(&s, &source), Some(&answer));
    let id = &view["state"]["candidates"][0]["id"];
    let frame = json!({"type":"todo.dismiss","candidate_id":id,"expected_revision":0});
    assert_eq!(send(&s, frame)["ok"], true);
    assert_eq!(
        s.finish_analysis(extract_message(&s, &source), Some(&answer))["state"]["candidates"],
        json!([])
    );
    s.db.execute(
        "UPDATE panel_activity_images SET transcript=?",
        [format!("sk-{}", "M".repeat(40))],
    )
    .unwrap();
    assert!(s.prepare_analysis(&json!({"type":"activity.analyze","id":"analysis","once":true,"source_id":source,"queue_only":true})).is_err());
}
