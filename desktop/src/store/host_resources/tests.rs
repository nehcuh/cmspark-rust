use super::*;

#[test]
fn startup_returns_metadata_arrays_without_any_legacy_path() {
    let store = Store::memory();
    for (kind, field) in [("skill.list", "skills"), ("knowledge.list", "docs")] {
        let result = store.host_resources(&json!({"type":kind})).unwrap();
        assert_eq!(result.response[field], json!([]));
        assert!(result.broadcast.is_empty());
    }
}

use base64::{Engine as _, engine::general_purpose::STANDARD};

const SKILL: &str = "---\nname: \"local-review\"\ndescription: 复核要点\ntype: prompt_template\ntags: [记录, 复核]\n---\nSKILL-FIXTURE";
const KB: &str = "---\ntitle: 会议记录\ntags:\n  - 记录\n---\nKB-FIXTURE";

fn answer(s: &Store, m: Value) -> Value {
    s.host_resources(&m).unwrap().response
}

fn install(s: &Store) -> String {
    let result = answer(s, json!({"type":"skill.import","content":SKILL}));
    assert_eq!(result["skills"][0]["name"], "local-review");
    let docs = answer(
        s,
        json!({"type":"knowledge.import","content":KB,"user_gesture":true}),
    );
    docs["imported"]["id"].as_str().unwrap().into()
}

fn thread(s: &Store) -> (String, i64) {
    let made = s.host_create(&json!({"type":"thread.create"})).unwrap();
    let id = made["thread"]["id"].as_str().unwrap().to_owned();
    let row = s.host_id(&id, false).unwrap();
    (id, row)
}

#[test]
fn review_distinguishes_pinned_documents_with_identical_titles_without_showing_bodies() {
    let db = Store::memory();
    let add = |text: &str| {
        answer(
            &db,
            json!({"type":"knowledge.import","user_gesture":true,
        "title":"产品报价","content":text}),
        )["imported"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let a = add("PRIVATE-FIRST");
    let b = add("PRIVATE-SECOND");
    assert_ne!(a, b);
    let (public, t) = thread(&db);
    db.host_update(
        t,
        &json!({"updates":{"active_knowledge_ids":[a,b],"knowledge_selection_mode":"manual"}}),
    )
    .unwrap();
    let row = db.host_row(t).unwrap();
    let request = json!({"thread_id":public});
    let (context, names) = db.context_for_review(&row, &request).unwrap();
    assert_eq!(names.len(), 2);
    assert_ne!(names[0], names[1]);
    assert!(names[0].contains(&a) && names[1].contains(&b));
    assert!(
        names
            .iter()
            .all(|s| s.contains("产品报价") && !s.contains("PRIVATE"))
    );
    assert_eq!(db.host_context(&row, &request).unwrap(), context);
    let single = |id: &str| {
        let only = json!({"thread_id":public,"chat_context":{"automatic_knowledge":false,"knowledge_ids":[id]}});
        let (context, names) = db.context_for_review(&row, &only).unwrap();
        assert_eq!(names.len(), 1);
        assert!(!names[0].contains("PRIVATE"));
        (context.unwrap().to_string(), names[0].clone())
    };
    let (text, name) = single(&a);
    assert!(name.contains(&a) && !name.contains(&b));
    assert!(!text.contains(&b) && !text.contains("PRIVATE-SECOND"));
    let unique = answer(
        &db,
        json!({"type":"knowledge.import","user_gesture":true,
        "title":"Scope A","content":"PRIVATE-THIRD"}),
    )["imported"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(single(&unique).1, "知识 · Scope A");
    let other = answer(
        &db,
        json!({"type":"knowledge.import","user_gesture":true,
        "title":"ＳＣＯＰＥ   a","content":"PRIVATE-FOURTH"}),
    )["imported"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (text, name) = single(&unique);
    assert!(name.contains(&unique) && !name.contains(&other));
    assert!(!text.contains(&other) && !text.contains("PRIVATE-FOURTH"));
}

#[test]
fn preview_file_is_read_only_and_deduplicated_and_export_round_trips() {
    let directory = crate::store::private_test_dir();
    let store = Store::open(directory.path()).unwrap();
    let file = json!({"name":"notes.MD","content":STANDARD.encode(KB)});
    let preview = json!({"type":"knowledge.preview","file":file,"id":"kp-1"});
    let viewed = answer(&store, preview.clone());
    assert_eq!(viewed["id"], "kp-1");
    assert_eq!(viewed["preview"], "KB-FIXTURE");
    assert_eq!(viewed["title"], "会议记录");
    assert_eq!(viewed["tags"], json!(["记录"]));
    assert!(viewed.get("body").is_none());
    assert_eq!(
        answer(&store, json!({"type":"knowledge.list"}))["docs"],
        json!([])
    );
    let mut import = json!({"type":"knowledge.import","file":file,"user_gesture":true,"title":"新标题","tags":["工作"]});
    let new = answer(&store, import.clone());
    let id = &new["imported"]["id"];
    assert_eq!(new["docs"][0]["title"], "新标题");
    assert!(!new.to_string().contains("KB-FIXTURE"));
    let again = answer(&store, preview);
    assert_eq!(&again["duplicate_of"]["id"], id);
    assert_eq!(
        answer(&store, import.clone())["type"],
        "knowledge.import_rejected"
    );
    import["force"] = json!(true);
    assert_eq!(answer(&store, import)["docs"].as_array().unwrap().len(), 2);
    let update = answer(
        &store,
        json!({"type":"knowledge.update","id":id,"user_gesture":true,"body":"修订💡","description":"简介"}),
    );
    assert_eq!(update["type"], "knowledge.updated");
    drop(store);
    let store = Store::open(directory.path()).unwrap();
    let view = answer(&store, json!({"type":"knowledge.get","id":id}));
    assert_eq!(view["doc"]["char_count"], 4);
    assert_eq!(view["doc"]["description"], "简介");
    assert_eq!(view["doc"]["related"].as_array().unwrap().len(), 1);
    let exported = answer(
        &store,
        json!({"type":"knowledge.export","id":id,"user_gesture":true}),
    );
    let replay = answer(
        &store,
        json!({"type":"knowledge.preview","content":exported["content"]}),
    );
    assert_eq!(replay["preview"], "修订💡");
    assert_eq!(replay["tags"], json!(["工作"]));
}

#[test]
fn rejects_paths_credentials_broken_metadata_oversize_and_missing_gestures() {
    let store = Store::memory();
    let id = install(&store);
    for frame in [
        json!({"type":"skill.import","url":"https://invalid.example","content":SKILL}),
        json!({"type":"skill.import-path","dir_path":"./"}),
        json!({"type":"skill.import-folder","zip_data":"UEsDB"}),
        json!({"type":"skill.import-files","files":[{"path":"../SKILL.md","content":SKILL}]}),
        json!({"type":"skill.import","content":"---\nname: ../bad\n---\nBAD"}),
        json!({"type":"skill.import","content":"---\nname: x\nname: y\n---\nBAD"}),
        json!({"type":"skill.import","content":"---\nname: x\n---\nBearer fixture-secret-1234"}),
        json!({"type":"skill.import","content":SKILL}),
        json!({"type":"knowledge.import","user_gesture":true,"content":"x","path":"hidden"}),
        json!({"type":"knowledge.import","content":"unconfirmed"}),
        json!({"type":"knowledge.import","user_gesture":true,"content":"Password=fixture-secret"}),
        json!({"type":"knowledge.preview","file":{"name":"local.md","content":"%%%%"}}),
        json!({"type":"knowledge.preview","file":{"name":"../source.md","content":STANDARD.encode("test")}}),
        json!({"type":"knowledge.preview","file":{"name":"source.docx","content":STANDARD.encode("test")}}),
        json!({"type":"knowledge.preview","content":"a".repeat(512*1024+1)}),
        json!({"type":"knowledge.preview","content":"\u{0}binary"}),
        json!({"type":"knowledge.update","id":id,"body":"unconfirmed"}),
        json!({"type":"knowledge.update","id":id,"user_gesture":true,"tags":["API_KEY=fixture-secret"]}),
        json!({"type":"knowledge.update","id":id,"user_gesture":true,"title":"invalid\nname: injected"}),
        json!({"type":"knowledge.export","id":id}),
        json!({"type":"knowledge.delete","id":id}),
        json!({"type":"knowledge.get","id":"local-review"}),
        json!({"type":"skill.export","skill_name":id}),
    ] {
        let Some(error) = store.host_resources(&frame).err() else {
            panic!("accepted {}", frame["type"])
        };
        assert!(!error.contains("fixture-secret"));
    }
    let list = answer(&store, json!({"type":"knowledge.list"}));
    assert_eq!(list["docs"].as_array().unwrap().len(), 1);
    let body = answer(&store, json!({"type":"knowledge.get","id":id}));
    assert_eq!(body["doc"]["body"], "KB-FIXTURE");
    let exported = answer(
        &store,
        json!({"type":"skill.export","skill_name":"local-review"}),
    );
    assert_eq!(exported["content"], SKILL);
}

#[test]
fn explicit_empty_selection_suppresses_legacy_echo_and_implicit_data() {
    let store = Store::memory();
    let id = install(&store);
    let (public, row) = thread(&store);
    let frame = json!({"thread_id":public,"type":"chat.create","message":"question","hostname":"unselected.example"});
    assert_eq!(
        store
            .host_context(&store.host_row(row).unwrap(), &frame)
            .unwrap(),
        None
    );
    answer(
        &store,
        json!({"type":"skill.activate","thread_id":public,"skill_name":"local-review"}),
    );
    store
        .host_update(
            row,
            &json!({"updates":{"active_knowledge_ids":[id],"knowledge_selection_mode":"manual"}}),
        )
        .unwrap();
    let current = store.host_row(row).unwrap();
    let context = store.host_context(&current, &frame).unwrap().unwrap();
    assert_eq!(context["role"], "user");
    assert!(
        context.to_string().contains("SKILL-FIXTURE") && context.to_string().contains("KB-FIXTURE")
    );
    let clear = json!({"thread_id":public,"skill_ids":["local-review"],"chat_context":{"automatic_knowledge":false,"skill_ids":[],"include_page":false}});
    assert_eq!(store.host_context(&current, &clear).unwrap(), None);
    let selected = json!({"thread_id":public,"skill_ids":["local-review"],"chat_context":{"skill_ids":[],"knowledge_ids":[id,id],"automatic_knowledge":false}});
    let only = store
        .host_context(&current, &selected)
        .unwrap()
        .unwrap()
        .to_string();
    assert!(only.contains("KB-FIXTURE") && !only.contains("SKILL-FIXTURE"));
    assert_eq!(only.matches("KB-FIXTURE").count(), 1);
    for bad in [
        json!({"thread_id":"another"}),
        json!({"thread_id":public,"chat_context":{"include_page":"false"}}),
        json!({"thread_id":public,"chat_context":{"knowledge_ids":["missing"]}}),
        json!({"thread_id":public,"chat_context":{"skill_ids":[id]}}),
        json!({"thread_id":public,"chat_context":{"tool_calls":[]}}),
        json!({"thread_id":public,"chat_context":{"knowledge_ids":vec![id.clone();33]}}),
    ] {
        assert!(store.host_context(&current, &bad).is_err());
    }
    answer(
        &store,
        json!({"type":"knowledge.update","id":id,"body":"a".repeat(128*1024),"user_gesture":true}),
    );
    assert!(store.host_context(&current, &selected).is_err());
}

#[test]
fn imports_pin_atomically_and_deletion_removes_even_trashed_selections() {
    let store = Store::memory();
    let (public, row) = thread(&store);
    let mut frame = json!({"type":"knowledge.import","pin_thread_id":"missing","user_gesture":true,"content":KB});
    assert!(store.host_resources(&frame).is_err());
    assert_eq!(
        answer(&store, json!({"type":"knowledge.list"}))["docs"],
        json!([])
    );
    frame["pin_thread_id"] = json!(public);
    let installed = store.host_resources(&frame).unwrap();
    let id = &installed.response["imported"]["id"];
    assert_eq!(
        installed.broadcast[0]["thread"]["active_knowledge_ids"],
        json!([id])
    );
    assert_eq!(
        store.host_row(row).unwrap()["knowledge_selection_mode"],
        "manual"
    );
    answer(
        &store,
        json!({"type":"skill.import-files","files":[{"path":"SKILL.md","content":SKILL}]}),
    );
    answer(
        &store,
        json!({"type":"skill.activate","skill_name":"local-review","thread_id":public}),
    );
    store.host_remove(&public, "trash", false).unwrap();
    answer(
        &store,
        json!({"type":"skill.delete","skill_name":"local-review"}),
    );
    answer(
        &store,
        json!({"type":"knowledge.delete","id":id,"user_gesture":true}),
    );
    store.host_remove(&public, "restore", false).unwrap();
    let restored = store.host_row(row).unwrap();
    assert_eq!(restored["active_skill_ids"], json!([]));
    assert_eq!(restored["active_knowledge_ids"], json!([]));
    assert!(
        store
            .host_context(&restored, &json!({"thread_id":public}))
            .unwrap()
            .is_none()
    );
}

#[test]
fn folder_mutations_are_scoped_by_bucket_and_roll_back_rejections() {
    let store = Store::memory();
    let id = install(&store);
    let op = |mut patch: Value| {
        patch["user_gesture"] = json!(true);
        patch["bucket"] = json!("global");
        answer(&store, patch)
    };
    for path in ["../bad", "a//b", "a/b/c/d", "not-there/missing"] {
        assert_eq!(
            op(json!({"type":"knowledge.folder_create","path":path}))["family"],
            "knowledge_folder"
        );
    }
    for path in ["资料", "资料/客户"] {
        assert_eq!(
            op(json!({"type":"knowledge.folder_create","path":path}))["type"],
            "knowledge.list"
        );
    }
    let moved = op(json!({"type":"knowledge.move","id":id,"folder":"资料/客户"}));
    assert_eq!(moved["docs"][0]["folder"], "资料/客户");
    let renamed = op(json!({"type":"knowledge.folder_rename","path":"资料","new_path":"文档"}));
    assert_eq!(renamed["docs"][0]["folder"], "文档/客户");
    assert_eq!(
        op(json!({"type":"knowledge.folder_delete","path":"文档/客户","mode":"reject_if_docs"}))["type"],
        "error"
    );
    assert_eq!(
        op(json!({"type":"knowledge.move","id":id,"folder":"missing"}))["type"],
        "error"
    );
    let saved =
        op(json!({"type":"knowledge.folder_update","path":"文档/客户","description":"已核对"}));
    assert_eq!(saved["folders"][1]["description"], "已核对");
    assert_eq!(saved["docs"][0]["folder"], "文档/客户");
    let deleted =
        op(json!({"type":"knowledge.folder_delete","path":"文档/客户","mode":"move_to_parent"}));
    assert_eq!(deleted["docs"][0]["folder"], "文档");
}

// JSON lines from external rust/desktop/tests/host-resources.mjs. The fixture owns one in-memory store.
#[test]
#[ignore = "run via external rust/desktop/tests/host-resources.mjs"]
fn sidepanel() {
    use std::io::{self, Write};
    if std::env::var_os("CMSPARK_HOST_CONFIG_FIXTURE").is_none() {
        return;
    }
    let store = Store::memory();
    for line in io::stdin().lines() {
        let m: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let result = match store.host_resources(&m) {
            Ok(r) => json!({"response":r.response,"broadcast":r.broadcast}),
            Err(reason) => json!({"response":{"type":"error","id":m["id"],"error":reason}}),
        };
        println!("\nHOST_CONFIG {result}");
        io::stdout().flush().unwrap();
    }
}

#[test]
fn archive_transaction_owns_final_knowledge_commit() {
    let store = Store::memory();
    let frame =
        json!({"type":"knowledge.import","content":"# 会议摘要\n已核对","user_gesture":true});
    assert!(store.write_host_knowledge(&frame).is_err());
    let tx = store.db.unchecked_transaction().unwrap();
    let receipt = store.write_host_knowledge(&frame).unwrap();
    assert!(receipt.response["imported"]["id"].is_string());
    tx.rollback().unwrap();
    assert_eq!(
        answer(&store, json!({"type":"knowledge.list"}))["docs"],
        json!([])
    );
}
