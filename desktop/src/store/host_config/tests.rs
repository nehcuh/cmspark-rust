use super::*;

const BASE: &str = "http://127.0.0.1:8999/v1";

fn get(store: &Store) -> Value {
    store.host_config(&json!({"type":"config.get"})).response
}

fn revision_of(store: &Store) -> Value {
    get(store)["config_revision"].clone()
}

fn patch(store: &Store, revision: &Value, config: Value) -> Reply {
    store.host_config(&json!({
        "type":"config.set","id":"settings-save:change","config_revision":revision,"config":config
    }))
}

#[test]
fn writes_and_competing_gpui_saves_share_revision_even_after_aba() {
    let store = Store::memory();
    let initial = get(&store);
    assert_eq!(initial["type"], "config.updated");
    assert_eq!(initial["source"], "companion");
    assert_eq!(
        initial["config"]["native_approval_policy"],
        if cfg!(target_os = "macos") {
            "manual_with_app_launch"
        } else {
            "manual"
        }
    );
    assert_eq!(initial["config"]["llm"]["base_url"], crate::DEFAULT_BASE);
    assert_eq!(initial["config"]["llm"]["model_name"], "");
    let rev = &initial["config_revision"];
    let result = patch(
        &store,
        rev,
        json!({"base_url":BASE,"model_name":"local","api_key":"***"}),
    );
    assert!(result.model_changed);
    assert_eq!(store.get("model").unwrap().as_deref(), Some("local"));
    assert_eq!(store.get("base").unwrap().as_deref(), Some(BASE));
    assert_eq!(
        result.response["config_applied_revision"],
        revision_of(&store)
    );
    assert_eq!(result.response["id"], "settings-save:change");
    assert!(
        result
            .response
            .get("config_applied_secret_fields")
            .is_none()
    );
    assert_eq!(result.broadcast.unwrap(), get(&store));
    assert_ne!(&revision_of(&store), rev);
    let newer = revision_of(&store);
    store.set_connection(BASE, "other").unwrap();
    store.set_connection(BASE, "local").unwrap();
    let conflict = patch(&store, &newer, json!({"model_name":"unexpected"}));
    assert!(!conflict.model_changed && conflict.broadcast.is_none());
    assert_eq!(conflict.response["type"], "config.conflict");
    assert_eq!(conflict.response["id"], "settings-save:change");
    assert_eq!(conflict.response["config"], get(&store)["config"]);
    assert_eq!(conflict.response["config_revision"], revision_of(&store));
    assert!(conflict.response.get("config_applied_revision").is_none());
    assert_eq!(store.get("model").unwrap().as_deref(), Some("local"));
}

fn action(store: &Store, action: Value) -> Reply {
    store.host_config(&json!({
        "type":"model.center.save","id":"model-center-1",
        "config_revision":revision_of(store),"action":action
    }))
}

fn center(store: &Store) -> Value {
    store
        .host_config(&json!({"type":"model.center.get","id":"model-center-2"}))
        .response
}

fn rejected(result: Reply) {
    assert!(result.broadcast.is_none() && !result.model_changed);
    assert_eq!(result.response["type"], "error");
    assert!(!result.response.to_string().contains("fixture-secret"));
    assert!(result.response.get("config_applied_revision").is_none());
    assert!(
        result
            .response
            .get("config_applied_secret_fields")
            .is_none()
    );
}

#[test]
fn rejects_credential_or_unsafe_writes_without_partial_changes_or_reflection() {
    let store = Store::memory();
    store.set_connection(BASE, "local").unwrap();
    let rev = revision_of(&store);
    for data in [
        json!({"api_key":"fixture-secret"}),
        json!({"llm":{"api_key":"****fixture-secret","model_name":"other"}}),
        json!({"llm":{"extra_headers":{"Authorization":"fixture-secret"}}}),
        json!({"vision":{"api_key":"fixture-secret"}}),
        json!({"mcp":{"servers":{"x":{"env":{"X":"fixture-secret"}}}}}),
        json!({"security":{"allow_all_schemes":true}}),
        json!({"auto_approve_dangerous":true,"model_name":"other"}),
        json!({"auto_approve_enterprise_tools":true}),
        json!({"native_approval_policy":"manual_with_app_launch"}),
        json!({"security":{"auto_approve_enterprise_tools":true}}),
        json!({"embedded_terminal":{"enabled":true}}),
        json!({"auto_approved_domains":["*"]}),
        json!({"project_directory":"fixture-secret"}),
        json!({"llm":{"constructor":{}}}),
        json!({"security":{"__proto__":false}}),
        json!({"model_name":"other","llm":{"model_name":"shadow"}}),
        json!({"protocol":"anthropic"}),
        json!({"temperature":1.2}),
        json!({"model_name":"\r\n"}),
        json!({"model_name":"".to_owned()+&"a".repeat(513)}),
        json!({"summoner":{"send_shortcut":"Delete","conversation_font_size":"small"}}),
        json!({"summoner":{"conversation_font_size":"invalid"}}),
        json!({"base_url":"https://remote.example/v1"}),
        json!({"base_url":"http://fixture-secret@127.0.0.1:8999/v1"}),
        json!({"base_url":"http://127.0.0.1:8999/v1?key=fixture-secret"}),
        json!({"base_url":"http://localhost:8999/v1"}),
        json!([]),
        json!({}),
        Value::Null,
    ] {
        let result = patch(&store, &rev, data);
        assert_eq!(result.response["id"], "settings-save:change");
        rejected(result);
    }
    for req in [
        json!({"type":"config.set","config":{"model_name":"unversioned"}}),
        json!({"type":"settings.set","settings":{"model_name":"unversioned"}}),
        json!({"type":"config.get","id":"not valid/fixture-secret"}),
        json!({"type":"config.set","config_revision":rev,"config":{"model_name":"other"},"confirmation_phrase":"fixture-secret"}),
        json!({"type":"settings.set","config_revision":rev,"settings":{"model_name":"other","api_key":"fixture-secret"}}),
        json!({"type":"config.get","source":"companion","config":{"llm":{}}}),
        json!({"type":"config.set","config_revision":null,"config":{"model_name":"other"}}),
        json!({"type":"model.center.save","action":{"kind":"save_current","name":"invalid"}}),
    ] {
        rejected(store.host_config(&req));
    }
    for invalid in [
        json!(false),
        json!(""),
        json!("x".repeat(129)),
        json!(["invalid"]),
    ] {
        assert_eq!(
            patch(&store, &invalid, json!({"model_name":"other"})).response["error"],
            REVISION
        );
    }
    assert_eq!(revision_of(&store), rev);
    assert_eq!(store.get("model").unwrap().as_deref(), Some("local"));
    let count: i64 = store
        .db
        .query_row("SELECT COUNT(*) FROM preferences", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn reads_allowlisted_values_only_including_conflicts_and_untrusted_legacy_rows() {
    let store = Store::memory();
    store.set_connection(BASE, "local").unwrap();
    for k in [
        "api_key",
        "extra_headers",
        "remote",
        "mcp",
        "voice",
        "vision",
        "private_credential",
    ] {
        store.set(k, "fixture-secret").unwrap();
    }
    for response in [
        get(&store),
        center(&store),
        store.host_config(&json!({"type":"settings.get"})).response,
        patch(&store, &json!("stale"), json!({"model_name":"unsafe"})).response,
    ] {
        assert_ne!(response["type"], "error");
        assert!(!response.to_string().contains("fixture-secret"));
        assert!(response.get("config_applied_secret_fields").is_none());
    }
    let snapshot = get(&store);
    assert_eq!(snapshot["config"]["llm"]["api_key"], "");
    assert_eq!(
        snapshot["config"]["security"]["auto_approve_dangerous"],
        false
    );
    assert_eq!(snapshot["config"]["mcp"]["enabled"], false);
    assert!(snapshot["config"].get("model_center").is_none());
    for (k, v) in [
        ("base", "https://remote.example/v1?key=fixture-secret"),
        ("send_shortcut", "fixture-secret"),
        (
            "local_profiles",
            r#"[{"id":"4abcfc1b-cfea-4bab-8c10-0ad50c3a1111","name":"fake","base_url":"http://127.0.0.1:8900/v1","model_name":"local","api_key":"fixture-secret"}]"#,
        ),
    ] {
        let s = Store::memory();
        s.set(k, v).unwrap();
        for kind in ["model.center.get", "config.get", "settings.get"] {
            rejected(s.host_config(&json!({"type":kind})));
        }
    }
}

#[test]
fn rollback_on_ignored_model_or_font_preserves_connection_revision_and_profile() {
    let store = Store::memory();
    store.set_connection(BASE, "local").unwrap();
    let new = action(&store, json!({"kind":"save_current","name":"A"}));
    let id = &new.response["model_center"]["profiles"][0]["id"];
    assert!(id.is_string());
    action(
        &store,
        json!({"kind":"bind","scope":"chat","profile_id":id}),
    );
    let rev = revision_of(&store);
    for event in ["UPDATE", "INSERT"] {
        let key = if event == "UPDATE" {
            "model"
        } else {
            "conversation_font_size"
        };
        store
            .db
            .execute_batch(&format!(
                "CREATE TEMP TRIGGER fail BEFORE {event} ON preferences
            WHEN NEW.k='{key}' BEGIN SELECT RAISE(IGNORE); END;"
            ))
            .unwrap();
        let result = patch(
            &store,
            &rev,
            json!({
                "llm":{"base_url":"http://[::1]:8998/v1","model_name":"other"},
                "summoner":{"conversation_font_size":"large"}
            }),
        );
        assert_eq!(result.response["error"], STORAGE);
        rejected(result);
        assert_eq!(revision_of(&store), rev);
        assert_eq!(center(&store)["model_center"]["chat_profile_id"], *id);
        assert_eq!(get(&store)["config"]["llm"]["base_url"], BASE);
        assert_eq!(
            get(&store)["config"]["summoner"]["conversation_font_size"],
            "standard"
        );
        store.db.execute_batch("DROP TRIGGER fail").unwrap();
    }
}

#[test]
fn legacy_summoner_disarm_and_settings_acknowledge_only_supported_changes() {
    let store = Store::memory();
    let disarm=store.host_config(&json!({"type":"config.set","config":{
        "auto_approve_dangerous":false,"auto_approve_enterprise_tools":false,"allow_all_schemes":false
    }}));
    assert_eq!(disarm.response, get(&store));
    let shortcut = store.host_config(
        &json!({"type":"config.set","config":{"summoner":{"send_shortcut":"Ctrl+Enter"}}}),
    );
    assert_eq!(
        shortcut.response["config"]["summoner"]["send_shortcut"],
        "Ctrl+Enter"
    );
    assert!(shortcut.response.get("config_applied_revision").is_none());
    assert!(!shortcut.model_changed);
    let saved = patch(
        &store,
        &revision_of(&store),
        json!({
            "llm":{"base_url":BASE,"model_name":"test","protocol":"openai","api_key":""},
            "summoner":{"conversation_font_size":"small"}
        }),
    );
    assert_eq!(
        saved.response["config"]["summoner"],
        json!({"send_shortcut":"Ctrl+Enter","conversation_font_size":"small"})
    );
    let settings = store.host_config(&json!({"type":"settings.get"})).response;
    assert_eq!(settings["type"], "settings.result");
    assert_eq!(settings["settings"]["model_name"], "test");
    let request = json!({"type":"settings.set","config_revision":settings["config_revision"],"settings":{"model_name":"next"}});
    let result = store.host_config(&request);
    assert_eq!(result.response["type"], "settings.saved");
    assert_eq!(result.response["settings"]["model_name"], "next");
    assert_eq!(result.broadcast.unwrap(), get(&store));
    assert_eq!(
        store.host_config(&request).response["error"],
        "CONFIG_REVISION_CONFLICT"
    );
}

#[test]
fn profile_create_bind_reopen_rename_unbind_and_remove_share_gpui_preferences() {
    let dir = crate::store::private_test_dir();
    let store = Store::open(dir.path()).unwrap();
    let create = action(
        &store,
        json!({"kind":"create","name":"A","provider":{"protocol":"openai","base_url":BASE,"model_name":"local"}}),
    );
    let id = &create.response["model_center"]["profiles"][0]["id"];
    assert!(id.is_string());
    assert!(!create.model_changed);
    assert_eq!(create.response["id"], "model-center-1");
    let bound = action(
        &store,
        json!({"kind":"bind","scope":"chat","profile_id":id}),
    );
    assert!(bound.model_changed);
    assert_eq!(
        bound.response["model_center"]["main_model"]["has_key"],
        false
    );
    assert_eq!(store.get("base").unwrap().as_deref(), Some(BASE));
    assert_eq!(store.get("model").unwrap().as_deref(), Some("local"));
    assert_eq!(
        action(&store, json!({"kind":"remove","profile_id":id})).response["error"],
        "MODEL_PROFILE_IN_USE"
    );
    let save = action(&store, json!({"kind":"save_current","name":"B"}));
    assert_eq!(
        save.response["model_center"]["profiles"][1]["model_name"],
        "local"
    );
    assert_eq!(
        action(&store, json!({"kind":"rename","profile_id":id,"name":"b"})).response["error"],
        "MODEL_PROFILE_NAME_IN_USE"
    );
    let renamed = action(
        &store,
        json!({"kind":"rename","profile_id":id,"name":"新的名称"}),
    );
    let old = &renamed.response["config_revision"];
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    assert_ne!(&revision_of(&store), old);
    let stale = store.host_config(
        &json!({"type":"model.center.save","id":"model-center-old","config_revision":old,
        "action":{"kind":"bind","scope":"chat","profile_id":null}}),
    );
    assert_eq!(stale.response["error"], "CONFIG_REVISION_CONFLICT");
    assert_eq!(
        center(&store)["model_center"]["main_model"]["profile_name"],
        "新的名称"
    );
    store.set_connection(BASE, "local").unwrap();
    assert_eq!(center(&store)["model_center"]["chat_profile_id"], *id);
    store.set_connection(BASE, "other").unwrap();
    store.set_connection(BASE, "local").unwrap();
    assert!(center(&store)["model_center"]["chat_profile_id"].is_null());
    let bind = json!({"kind":"bind","scope":"chat","profile_id":id});
    action(&store, bind.clone());
    action(
        &store,
        json!({"kind":"bind","scope":"chat","profile_id":null}),
    );
    assert_eq!(store.get("model").unwrap().as_deref(), Some("local"));
    action(&store, bind.clone());
    let changed = patch(
        &store,
        &revision_of(&store),
        json!({"model_name":"changed"}),
    );
    assert!(changed.model_changed);
    assert!(center(&store)["model_center"]["chat_profile_id"].is_null());
    let removed = action(&store, json!({"kind":"remove","profile_id":id}));
    assert_eq!(
        removed.response["model_center"]["profiles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        action(&store, bind).response["error"],
        "MODEL_PROFILE_NOT_FOUND"
    );
}

#[test]
fn profiles_reject_secrets_remote_unsupported_bindings_and_extra_fields() {
    let store = Store::memory();
    let rev = revision_of(&store);
    for data in [
        json!({"kind":"create","name":"A","provider":{"protocol":"openai","base_url":BASE,"model_name":"local","api_key":"fixture-secret"}}),
        json!({"kind":"create","name":"A","provider":{"protocol":"openai","base_url":BASE,"model_name":"local","extra_headers":{"key":"fixture-secret"}}}),
        json!({"kind":"create","name":"A","provider":{"protocol":"openai","base_url":"https://remote.example/v1","model_name":"local"}}),
        json!({"kind":"create","name":"A","provider":{"protocol":"anthropic","base_url":BASE,"model_name":"local"}}),
        json!({"kind":"save_current","name":"A"}),
        json!({"kind":"bind","scope":"meeting_minutes","profile_id":null}),
        json!({"kind":"bind","scope":"meeting_visual","profile_id":"configured_vision"}),
        json!({"kind":"bind","scope":"chat","profile_id":null,"api_key":"fixture-secret"}),
        json!({"kind":"set_translation","mode":"inherit"}),
        json!({"kind":"bind","scope":"chat"}),
    ] {
        rejected(action(&store, data));
    }
    assert_eq!(revision_of(&store), rev);
    assert!(store.get("local_profiles").unwrap().is_none());
}

// Stdin/stdout peer for external rust/desktop/tests/host-config.mjs. No socket, user preferences,
// model probing or credential services are involved.
#[test]
#[ignore = "run via external rust/desktop/tests/host-config.mjs"]
fn sidepanel() {
    use std::io::{self, Write};
    if std::env::var_os("CMSPARK_HOST_CONFIG_FIXTURE").is_none() {
        return;
    }
    let store = Store::memory();
    for line in io::stdin().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let result = store.host_config(&request);
        println!(
            "\nHOST_CONFIG {}",
            json!({"response":result.response,"broadcast":result.broadcast,"model_changed":result.model_changed})
        );
        io::stdout().flush().unwrap();
    }
}

#[test]
fn attachment_and_digest_choices_share_revision_without_an_implicit_model_change() {
    let dir = crate::store::private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let first = get(&db);
    let rev = &first["config_revision"];
    assert_eq!(
        first["config"]["file_upload"],
        json!({"max_file_size":10485760,"max_file_tokens":50000,"enable_vision_analysis":false})
    );
    assert_eq!(
        first["config"]["thread_digest"],
        json!({"enabled":false,"on_idle_hours":24,"max_per_day":20})
    );
    let result = patch(
        &db,
        rev,
        json!({
            "thread_digest_enabled":true,"thread_digest_max_per_day":2,"thread_digest_on_idle_hours":6,
            "file_upload_max_size":2097152,"file_upload_max_tokens":2000,
            "summoner":{"send_shortcut":"Ctrl+Enter"}
        }),
    );
    assert!(!result.model_changed);
    assert_eq!(result.response["type"], "config.updated");
    assert_ne!(result.response["config_applied_revision"], *rev);
    assert_eq!(result.broadcast.unwrap(), get(&db));
    assert_eq!(
        patch(&db, rev, json!({"file_upload_max_size":10485760})).response["type"],
        "config.conflict"
    );
    let saved = get(&db);
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    assert_eq!(get(&db)["config"], saved["config"]);
    assert_eq!(db.upload_limits().unwrap().max_file_size, 2097152);
    let reply = patch(
        &db,
        &revision_of(&db),
        json!({"thread_digest":{"enabled":false},"file_upload":{"max_file_tokens":1500}}),
    );
    assert_eq!(
        reply.response["config"]["thread_digest"],
        json!({"enabled":false,"max_per_day":2,"on_idle_hours":6})
    );
    assert_eq!(db.upload_limits().unwrap().max_file_tokens, 1500);
    assert_eq!(db.upload_limits().unwrap().max_file_size, 2097152);
    assert_eq!(db.get("base").unwrap(), None);
}

#[test]
fn stale_unversioned_ambiguous_or_unsafe_patches_cannot_raise_limits_or_save_other_fields() {
    let db = Store::memory();
    let initial = get(&db);
    let rev = &initial["config_revision"];
    rejected(db.host_config(&json!({"type":"config.set","config":{"thread_digest_enabled":true}})));
    for mut config in [
        json!({"thread_digest_enabled":1}),
        json!({"thread_digest":{"on_idle_hours":721}}),
        json!({"thread_digest_max_per_day":101}),
        json!({"thread_digest_on_idle_hours":-1}),
        json!({"thread_digest_max_per_day":1.5}),
        json!({"thread_digest":{"enabled":true},"thread_digest_enabled":false}),
        json!({"thread_digest":{"endpoint":"fixture-secret"}}),
        json!({"file_upload_max_size":10485761}),
        json!({"file_upload_max_size":1048575}),
        json!({"file_upload_max_tokens":999}),
        json!({"file_upload_max_tokens":200001}),
        json!({"file_upload_vision":true}),
        json!({"file_upload":{"max_file_tokens":1000},"file_upload_max_tokens":3000}),
        json!({"file_upload":{"allow_all":true}}),
        json!({"file_upload_max_file_tokens":3000}),
        json!({"persist_full_tool_history":true}),
    ] {
        config["summoner"] = json!({"send_shortcut":"Ctrl+Enter"});
        rejected(patch(&db, rev, config));
        assert_eq!(get(&db), initial);
    }
    db.set("host_data", r#"{"file_upload":{"max_file_size":99999999}}"#)
        .unwrap();
    assert!(db.upload_limits().is_err());
    assert_eq!(get(&db)["type"], "error");
}

#[test]
fn chat_budget_is_versioned_and_never_changes_the_selected_provider() {
    let db = Store::memory();
    db.set_connection(BASE, "current").unwrap();
    let rev = revision_of(&db);
    for n in [
        json!(393217),
        json!(-1),
        json!(true),
        json!("100"),
        json!(4.5),
    ] {
        let r = patch(&db, &rev, json!({"max_tokens":n}));
        assert_eq!(r.response["type"], "error");
        assert_eq!(revision_of(&db), rev);
    }
    let r = patch(&db, &rev, json!({"llm":{"max_tokens":393216}}));
    assert!(!r.model_changed);
    assert_eq!(r.response["config"]["llm"]["max_tokens"], 393216);
    assert_ne!(revision_of(&db), rev);
    assert_eq!(
        patch(&db, &rev, json!({"max_tokens":0})).response["type"],
        "config.conflict"
    );
    let r = patch(&db, &revision_of(&db), json!({"max_tokens":0}));
    assert_eq!(r.response["config"]["llm"]["max_tokens"], 0);
    assert_eq!(r.response["config"]["llm"]["model_name"], "current");
}
