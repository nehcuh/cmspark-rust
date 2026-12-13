use super::{AT, Fixture, Value, json, write};
use crate::store::{
    Store,
    migrate::{archive, hash},
};

const USER: &str = "2025-01-01T10:11:11.333Z";
const ANSWER: &str = "2025-01-01T10:11:15.444Z";
const CREATED: &str = "2024-12-30T09:10:11.123Z";

fn dialog(f: &Fixture, policy: Value, cap: Value) {
    write(
        f.source.join("threads/index.json"),
        json!({"threads":[{
            "id":"fixture_thread","alias":"试验","created_at":CREATED,"updated_at":AT,
            "last_message_at":ANSWER,"execution_policy":policy,"tool_whitelist":cap,
            "workspace_root":"/private/root","pinned_tabs":[9],"auto_approve":true,
            "capability_elevation_level":"granted","config_override":{"api_key":"private-value"}
        }]}),
    );
    write(
        f.source.join("threads/fixture_thread.json"),
        json!({"messages":[
            {"id":"u","thread_id":"fixture_thread","role":"user","content":"问题","created_at":USER,
             "attachments":[{"name":"private-name","path":"private-path"}]},
            {"id":"a","thread_id":"fixture_thread","role":"assistant","content":"回复","created_at":ANSWER}
        ]}),
    );
}

fn reload(f: &mut Fixture) {
    let directory = f.db.directory().unwrap().to_path_buf();
    drop(std::mem::replace(&mut f.db, Store::memory()));
    f.db = Store::open(&directory).unwrap();
}

fn stamps(f: &Fixture, id: i64) {
    let row = f.db.host_row(id).unwrap();
    assert_eq!(row["created_at"], CREATED);
    let messages = &f.db.host_history(id).unwrap()["messages"];
    assert_eq!(messages[0]["created_at"], USER);
    assert_eq!(messages[1]["created_at"], ANSWER);
}

fn blocked(db: &mut Store, id: i64) {
    let history = db.host_history(id).unwrap();
    let messages = &history["messages"];
    let error = "请重新附上原始文件后发送";
    for row in [0, 1] {
        let m = messages[row]["id"].as_str().unwrap();
        assert_eq!(
            db.host_regenerate(id, m, None).err().as_deref(),
            Some(error)
        );
    }
    let user = messages[0]["id"].as_str().unwrap();
    assert_eq!(
        db.host_regenerate(id, user, Some(&json!("不同问题")))
            .err()
            .as_deref(),
        Some(error)
    );
    db.select(id).unwrap();
    assert_eq!(db.begin("问题", true).err().as_deref(), Some(error));
    assert_eq!(history, db.host_history(id).unwrap());
}

#[test]
fn caps_and_missing_files_survive_restarts_reimport_and_fork() {
    let mut f = Fixture::new();
    dialog(&f, json!("plan_readonly"), json!([]));
    let p = f.plan().unwrap();
    assert_eq!((p.counts.limited_threads, p.counts.missing_files), (1, 1));
    f.confirm(p, false).unwrap();
    reload(&mut f);
    let id = f.db.list("", false).unwrap()[0].id;
    let row = f.db.host_row(id).unwrap();
    assert_eq!(row["execution_policy"], "plan_readonly");
    assert_eq!(row["tool_whitelist"], json!([]));
    assert_eq!(row["updated_at"], AT);
    assert_eq!(row["pinned_tabs"], json!([]));
    assert!(row["workspace_root"].is_null());
    assert!(!row.to_string().contains("private-"));
    stamps(&f, id);
    blocked(&mut f.db, id);
    let history = f.db.host_history(id).unwrap();
    assert!(!history.to_string().contains("private-"));
    let p = f.plan().unwrap();
    assert_eq!(
        (
            p.counts.threads,
            p.counts.repaired_threads,
            p.counts.duplicates
        ),
        (0, 0, 2)
    );
    f.confirm(p, false).unwrap();
    dialog(&f, json!("default"), Value::Null);
    let p = f.plan().unwrap();
    assert_eq!(p.counts.conflicts, 1);
    f.confirm(p, false).unwrap();
    assert_eq!(row, f.db.host_row(id).unwrap());
    assert!(
        f.db.host_update(id, &json!({"updates":{"execution_policy":"default"}}))
            .is_err()
    );
    let fork =
        f.db.host_fork(id, &json!({"message_id":history["messages"][1]["id"]}))
            .unwrap();
    assert_eq!(fork["thread"]["execution_policy"], "plan_readonly");
    assert_eq!(fork["thread"]["tool_whitelist"], json!([]));
    let copy =
        f.db.host_id(fork["thread"]["id"].as_str().unwrap(), false)
            .unwrap();
    blocked(&mut f.db, copy);
}

#[test]
fn empty_tool_filter_is_distinct_from_unrestricted_and_input_must_be_well_formed() {
    let f = Fixture::new();
    for (policy, limit) in [
        (json!("invalid"), Value::Null),
        (json!("plan_readonly"), json!(false)),
        (json!("default"), json!(["list_tabs", null])),
    ] {
        dialog(&f, policy, limit);
        assert!(f.plan().is_err());
        f.empty();
    }
    dialog(
        &f,
        Value::Null,
        json!([
            "mcp__*",
            "host_app",
            "old_secret",
            "list_tabs",
            "list_tabs",
            "click"
        ]),
    );
    f.confirm(f.plan().unwrap(), false).unwrap();
    let id = f.db.list("", false).unwrap()[0].id;
    let row = f.db.host_row(id).unwrap();
    assert_eq!(row["execution_policy"], "default");
    assert_eq!(row["tool_whitelist"], json!(["click", "list_tabs"]));
    assert!(
        !String::from_utf8_lossy(&std::fs::read(f.db.db.path().unwrap()).unwrap())
            .contains("private-")
    );
}

#[test]
fn documents_without_text_are_still_guarded_but_empty_lists_are_not_uploads() {
    let mut f = Fixture::new();
    dialog(&f, Value::Null, Value::Null);
    let path = f.source.join("threads/fixture_thread.json");
    let input = json!({"messages":[
        {"id":"t1","thread_id":"fixture_thread","role":"user","content":"","created_at":USER,
         "files":[{"title":"private-title","url":"private-url"}],"attachments":[]},
        {"id":"t2","thread_id":"fixture_thread","role":"assistant","content":"已收到","created_at":ANSWER},
        {"id":"t3","thread_id":"fixture_thread","role":"user","content":"无附件","created_at":ANSWER,
         "files":[],"attachments":[]},
        {"id":"t4","thread_id":"fixture_thread","role":"assistant","content":"已收到","created_at":ANSWER}
    ]});
    write(&path, input);
    let p = f.plan().unwrap();
    assert_eq!(p.counts.missing_files, 1);
    f.confirm(p, false).unwrap();
    let id = f.db.list("", false).unwrap()[0].id;
    let rows = &f.db.host_history(id).unwrap()["messages"];
    assert_eq!(rows[0]["content"], "〔旧版附件未迁移〕");
    assert_eq!(rows.as_array().unwrap().len(), 4);
    assert!(
        f.db.host_regenerate(id, rows[1]["id"].as_str().unwrap(), None)
            .is_err()
    );
    let req =
        f.db.host_regenerate(id, rows[3]["id"].as_str().unwrap(), None)
            .unwrap();
    f.db.finish(req.ticket, Ok(())).unwrap();
}

// Independent V1 serialization (field order and timestamp projection included).
fn legacy(f: &mut Fixture) -> i64 {
    dialog(f, json!("plan_readonly"), json!([]));
    f.confirm(f.plan().unwrap(), false).unwrap();
    let id = f.db.list("", false).unwrap()[0].id;
    let bytes = format!(
        r#"{{"title":"试验","updated":{},"archived":false,"turns":[{{"user":"问题","answer":"回复","state":""}}]}}"#,
        archive::date(ANSWER).unwrap()
    );
    f.db.db
        .execute(
            "UPDATE archive_imports SET revision=? WHERE thread IS NOT NULL",
            [hash(bytes.as_bytes())],
        )
        .unwrap();
    f.db.db
        .execute_batch(
            "DELETE FROM host_files;UPDATE host_threads SET metadata='{}',created=1;
       UPDATE host_messages SET created=2; UPDATE threads SET title='保留本机标题';",
        )
        .unwrap();
    reload(f);
    id
}

#[test]
fn legacy_receipts_lock_once_and_supplement_verified_rows_without_replacing_history() {
    let mut f = Fixture::new();
    let id = legacy(&mut f);
    let row = f.db.host_row(id).unwrap();
    assert_eq!(row["execution_policy"], "plan_readonly");
    assert_eq!(row["tool_whitelist"], json!([]));
    blocked(&mut f.db, id);
    let extra = f.db.host_begin(id, "本机新增", Some("key"), None).unwrap();
    f.db.finish(extra.ticket, Ok(())).unwrap();
    let prior = f.db.host_history(id).unwrap();
    let plan = f.plan().unwrap();
    assert_eq!((plan.counts.repaired_threads, plan.counts.threads), (1, 0));
    f.confirm(plan, false).unwrap();
    reload(&mut f);
    stamps(&f, id);
    let after = f.db.host_history(id).unwrap();
    assert_eq!(after["messages"][2], prior["messages"][2]);
    assert_eq!(after["messages"][0]["id"], prior["messages"][0]["id"]);
    assert_eq!(f.db.host_row(id).unwrap()["alias"], "保留本机标题");
    assert!(
        f.db.host_regenerate(id, after["messages"][0]["id"].as_str().unwrap(), None)
            .is_err()
    );
    let p = f.plan().unwrap();
    assert_eq!((p.counts.duplicates, p.counts.repaired_threads), (2, 0));
    assert_eq!(f.db.list("", false).unwrap().len(), 1);
}

#[test]
fn edited_legacy_content_cannot_be_matched_or_unlocked_by_a_late_supplement() {
    let mut f = Fixture::new();
    let id = legacy(&mut f);
    let p = f.plan().unwrap();
    assert_eq!(p.counts.repaired_threads, 1);
    f.db.db
        .execute(
            "UPDATE lines SET body='本机修改' WHERE thread=? AND user=1",
            [id],
        )
        .unwrap();
    assert!(f.confirm(p, false).is_err());
    let next = f.plan().unwrap();
    assert_eq!(
        (next.counts.repaired_threads, next.counts.conflicts),
        (0, 1)
    );
    let history = f.db.host_history(id).unwrap();
    assert_eq!(history["messages"][0]["content"], "本机修改");
    blocked(&mut f.db, id);
}
