use super::*;
use crate::inference::Effort;

fn header() -> Value {
    json!({"threads":[{
        "id":"fixture_thread", "alias":"对话甲","created_at":AT,"updated_at":AT,
        "user_tags":["Weekly","weekly","  方案   跟进 ","password=private-fixture"],
        "topic_folder":" 项目/分组 ",
        "digest":{"tldr":"开幕式","tags":["#Launch","launch"],"bullets":["确认场地"],
            "content_fingerprint":"2:a","extracted_at":AT,"model":"private-model","stale":false,
            "untrusted":{"token":"private-token"}},
        "active_skill_ids":["private-skill"],"auto_approve_dangerous":true,
        "config_override":{"api_key":"private-key"},"tool_whitelist":[]
    }]})
}

fn plain(f: &Fixture) {
    write(
        f.source.join("threads/fixture_thread.json"),
        json!({"messages":[
            {"id":"u","thread_id":"fixture_thread","role":"user","content":"问题","created_at":AT},
            {"id":"a","thread_id":"fixture_thread","role":"assistant","content":"回答","created_at":AT}
        ]}),
    );
}

#[test]
fn passive_efforts_import_separately_without_a_receiver_or_permission() {
    let f = Fixture::new();
    let cfg = f.source.join("config.json");
    write(
        &cfg,
        json!({"llm":{"reasoning_effort":"xhigh","auxiliary_reasoning_effort":"none",
        "api_key":"private-token","base_url":"https://private.invalid","model_name":"private-model"},
        "security":{"allow_all_schemes":true}}),
    );
    let preview = f.plan().unwrap();
    let summary = preview.counts.preferences.summary();
    assert!(summary.contains("xhigh") && summary.contains("none"));
    assert!(!summary.contains("private") && preview.counts.connection.is_none());
    f.confirm(preview, false).unwrap();
    assert_eq!(
        f.db.reasoning_efforts().unwrap(),
        (Effort::Medium, Effort::Low)
    );
    let mut selected = f.plan().unwrap();
    selected.include_preferences = true;
    f.confirm(selected, false).unwrap();
    let config = f.db.imported_config().unwrap();
    assert_eq!(config["llm"]["reasoning_effort"], "xhigh");
    assert_eq!(config["llm"]["auxiliary_reasoning_effort"], "none");
    assert!(!config.to_string().contains("private-"));
    assert_eq!(config["security"]["allow_all_schemes"], false);
    write(
        &cfg,
        json!({"llm":{"reasoning_effort":"low","auxiliary_reasoning_effort":"low"}}),
    );
    assert!(!f.plan().unwrap().counts.preferences.available());
    let other = Fixture::new();
    let path = other.source.join("config.json");
    write(
        &path,
        json!({"llm":{"reasoning_effort":{"high":null},"auxiliary_reasoning_effort":"high"}}),
    );
    assert!(!other.plan().unwrap().counts.preferences.available());
    write(
        &path,
        json!({"llm":{"reasoning_effort":"high","auxiliary_reasoning_effort":"max"}}),
    );
    let mut received = other.plan().unwrap();
    received.include_preferences = true;
    other.confirm(received, false).unwrap();
    assert_eq!(
        other.db.reasoning_efforts().unwrap(),
        (Effort::High, Effort::Low)
    );
    assert!(
        other
            .db
            .get("auxiliary_reasoning_effort")
            .unwrap()
            .is_none()
    );
}

#[test]
fn desktop_panel_and_quick_chat_see_only_public_index_fields() {
    let f = Fixture::new();
    plain(&f);
    let path = f.source.join("threads/index.json");
    let mut index = header();
    write(&path, index.clone());
    let preview = f.plan().unwrap();
    assert_eq!(
        (preview.counts.indexed_threads, preview.counts.masked),
        (1, 1)
    );
    assert!(f.db.list("开幕式", false).unwrap().is_empty());
    f.confirm(preview, false).unwrap();
    let id = f.db.list("", false).unwrap()[0].id;
    for q in [
        "Weekly",
        "方案 跟进",
        "项目分组",
        "开幕式",
        "LAUNCH",
        "确认场地",
        "问题",
    ] {
        assert_eq!(f.db.list(q, false).unwrap()[0].id, id, "{q}");
    }
    for q in ["private", "tool_whitelist", "_%", "OR 1=1"] {
        assert!(f.db.list(q, false).unwrap().is_empty());
    }
    assert_eq!(f.db.quick_recent("Weekly", 0).unwrap().0.len(), 1);
    assert_eq!(f.db.quick_recent("项目分组", 0).unwrap().0.len(), 1);
    let row = f.db.host_row(id).unwrap();
    assert!(!row.to_string().contains("private"));
    assert_eq!(row["user_tags"], json!(["Weekly", "方案 跟进"]));
    assert_eq!(row["digest"]["tags"], json!(["launch"]));
    assert_eq!(row["digest"]["stale"], true);
    assert!(row["digest"]["content_fingerprint"].is_null());
    assert_eq!(row["tool_whitelist"], json!([]));
    let projection = f.db.host_search_rows().unwrap();
    let hits = crate::store::host_search::search(
        &projection,
        &json!({"id":"1","type":"thread.search","query":"开幕式"}),
    )
    .unwrap();
    assert_eq!(hits["threads"][0]["id"], row["id"]);
    let again = f.plan().unwrap();
    assert_eq!(
        (
            again.counts.threads,
            again.counts.indexed_threads,
            again.counts.conflicts
        ),
        (0, 0, 0)
    );
    index["threads"][0]["topic_folder"] = json!("源文件修改");
    write(&path, index);
    let conflict = f.plan().unwrap();
    assert_eq!(conflict.counts.conflicts, 1);
    f.confirm(conflict, false).unwrap();
    assert_eq!(row, f.db.host_row(id).unwrap());
}

#[test]
fn older_receipt_can_supplement_index_without_overwriting_local_edits() {
    let mut f = Fixture::new();
    plain(&f);
    let path = f.source.join("threads/index.json");
    let mut first = header();
    let record = first["threads"][0].as_object_mut().unwrap();
    for name in ["topic_folder", "digest", "user_tags"] {
        record.remove(name);
    }
    write(&path, first);
    f.confirm(f.plan().unwrap(), false).unwrap();
    let id = f.db.list("", false).unwrap()[0].id;
    f.db.host_update(
        id,
        &json!({"updates":{"alias":"本机标题","user_tags":["我的编辑"]}}),
    )
    .unwrap();
    f.db.select(id).unwrap();
    let req = f.db.begin("追加提问", false).unwrap();
    f.db.delta(req.ticket, "追加回答");
    f.db.finish(req.ticket, Ok(())).unwrap();
    let before = f.db.host_history(id).unwrap();
    write(&path, header());
    let plan = f.plan().unwrap();
    assert_eq!(
        (
            plan.counts.indexed_threads,
            plan.counts.threads,
            plan.counts.repaired_threads
        ),
        (1, 0, 0)
    );
    f.confirm(plan, false).unwrap();
    let current = f.db.host_row(id).unwrap();
    assert_eq!(current["user_tags"], json!(["我的编辑"]));
    assert_eq!(current["topic_folder"], "项目分组");
    assert_eq!(current["alias"], "本机标题");
    assert_eq!(current["tool_whitelist"], json!([]));
    assert!(current["digest"].is_null());
    assert_eq!(before, f.db.host_history(id).unwrap());
    f.db.host_update(id, &json!({"updates":{"topic_folder":null}}))
        .unwrap();
    assert_eq!(f.plan().unwrap().counts.indexed_threads, 0);
    assert!(f.db.list("项目分组", false).unwrap().is_empty());
}

#[test]
fn stale_malformed_or_masked_digests_cannot_reintroduce_sensitive_material() {
    for (key, value) in [
        ("content_fingerprint", json!("2:stale")),
        ("extracted_at", json!("invalid")),
        ("tldr", json!("cookie=secret-fixture")),
        ("tags", json!([{"key":"secret"}])),
        (
            "bullets",
            json!(["<document filename=\"private\">data</document>"]),
        ),
    ] {
        let f = Fixture::new();
        plain(&f);
        let mut source = header();
        source["threads"][0]["digest"][key] = value;
        write(f.source.join("threads/index.json"), source);
        f.confirm(f.plan().unwrap(), false).unwrap();
        let id = f.db.list("", false).unwrap()[0].id;
        assert!(f.db.host_row(id).unwrap()["digest"].is_null(), "{key}");
    }
    let f = Fixture::new();
    let mut index = header();
    index["threads"][0]["digest"]["content_fingerprint"] = json!("6:fixture_thread_5");
    write(f.source.join("threads/index.json"), index);
    f.confirm(f.plan().unwrap(), false).unwrap();
    let id = f.db.list("", false).unwrap()[0].id;
    assert!(f.db.host_row(id).unwrap()["digest"].is_null());
}

#[test]
fn archive_checks_identity_across_chunks_and_preserves_long_history() {
    let mut f = Fixture::new();
    let path = f.source.join("threads/fixture_thread.json");
    let message = |i: usize| {
        json!({"id":format!("msg_{i}"),"thread_id":"fixture_thread","created_at":AT,
        "role":if i.is_multiple_of(2){"user"}else{"assistant"},"content":format!("段落{i}")})
    };
    let items = (0..2050).map(message).collect::<Vec<_>>();
    let mut body = json!({"messages":items});
    body["messages"][2049]["id"] = json!("msg_0");
    write(&path, body.clone());
    assert_eq!(f.plan().err().as_deref(), Some(INVALID));
    f.empty();
    body["messages"][2049] = message(2049);
    write(&path, body);
    let p = f.plan().unwrap();
    assert_eq!(p.counts.messages, 2050);
    f.confirm(p, false).unwrap();
    let id = f.db.list("段落2049", false).unwrap()[0].id;
    f.db.select(id).unwrap();
    assert_eq!(f.db.lines.len(), 2050);
    let reply = f.db.host_history(id).unwrap();
    assert_eq!(reply["messages"][2049]["content"], "段落2049");
    assert_eq!(f.plan().unwrap().counts.threads, 0);
}

#[test]
fn archive_sequence_honors_budget_and_rejects_ambiguous_sources() {
    let f = Fixture::new();
    let path = f.source.join("threads/fixture_thread.json");
    for invalid in [
        r#"{"messages":[],"messages":[]}"#,
        r#"{"messages":[]}{ }"#,
        r#"{"messages":{}}"#,
        r#"{}"#,
    ] {
        fs::write(&path, invalid).unwrap();
        assert_eq!(f.plan().err().as_deref(), Some(INVALID));
    }
    let mut items = String::from(r#"{"messages":["#);
    for i in 0..=16_384 {
        if i > 0 {
            items.push(',');
        }
        items.push_str(&format!(r#"{{"id":"m{i}","thread_id":"fixture_thread","role":"tool","created_at":"{AT}","content":""}}"#));
    }
    items.push_str("]}");
    fs::write(&path, items).unwrap();
    assert_eq!(f.plan().err().as_deref(), Some(LIMIT));
    f.empty();
}
