use super::{
    Endpoint, Instant, Proposal, Store, TTL, Value, catalog, clean, json, local, snapshot,
};

fn suggestion(id: &str, after: Value) -> Value {
    json!({"intent":"建议","candidates":[{"title":"选项","reason":"用途","tradeoffs":"差异",
        "changes":[{"settingId":id,"after":after,"reason":"核对"}]}]})
}

#[test]
fn model_cannot_describe_the_target_or_select_an_endpoint() {
    let db = Store::memory();
    db.set_connection("http://127.0.0.1:8822/v1", "private-model")
        .unwrap();
    let (_, config) = snapshot(&db).unwrap();
    let prompt = json!(catalog::messages(&config, "减少打扰")).to_string();
    assert!(
        !prompt.contains("private-model")
            && !prompt.contains("8822")
            && !prompt.contains("api_key")
    );
    let key = Endpoint::local("http://127.0.0.1:8822/v1", "fake-private-text").unwrap();
    for bad in [
        "包含 fake-private-text 的请求",
        "Password=fixture-value",
        "unsafe\u{202e}direction",
        "api_key=fixture",
    ] {
        assert!(!clean(bad, 2000, Some(&key)));
    }
    let checked = |v: &Value| catalog::validate(&config, &v.to_string(), Some(&key));
    for rejected in [
        suggestion("model.chatProfile", json!("local")),
        suggestion("chat.outputLimit", json!(393217)),
        suggestion("history.backgroundDigest", json!(true)),
        suggestion("documents.tokens", json!(999)),
        suggestion("documents.sizeMiB", json!(11)),
        suggestion("composer.font", json!("huge")),
        suggestion("security.permissions", json!(true)),
        suggestion("shell.provision", json!("execute")),
        suggestion("secret", json!("fake-private-text")),
    ] {
        assert!(checked(&rejected).is_err())
    }
    let valid = suggestion("chat.outputLimit", json!(2048));
    let validated = checked(&valid).unwrap();
    assert_eq!(
        validated["candidates"][0]["changes"][0]["label"],
        "默认对话单次输出上限"
    );
    for k in [
        "id",
        "before",
        "label",
        "scope",
        "section",
        "destination",
        "actual",
        "__proto__",
    ] {
        let mut bad = valid.clone();
        bad["candidates"][0]["changes"][0][k] = "inject".into();
        assert!(checked(&bad).is_err());
    }
    let mut bad = valid.clone();
    bad["candidates"][0]["changes"][0]["reason"] = "fake-private-text".into();
    assert!(checked(&bad).is_err());
    bad["candidates"][0]["changes"] = json!([
        valid["candidates"][0]["changes"][0],
        valid["candidates"][0]["changes"][0]
    ]);
    assert!(checked(&bad).is_err());
    let item = checked(&suggestion("security.permissions", json!("review"))).unwrap();
    assert_eq!(item["candidates"][0]["changes"][0]["scope"], "manual");
}

#[test]
fn exact_local_intents_never_need_a_model_and_keep_binding_server_owned() {
    let db = Store::memory();
    let (rev, _) = snapshot(&db).unwrap();
    let response=db.host_config(&json!({"type":"model.center.save","config_revision":rev,
       "action":{"kind":"create","name":"测试方案","provider":{"base_url":"http://127.0.0.1:8822/v1","protocol":"openai","model_name":"local"}}})).response;
    let (revision, config) = snapshot(&db).unwrap();
    let exact = |text: &str| local::command(&db, &config, text, None).unwrap().unwrap();
    for (text, n) in [
        ("请把默认对话的单次输出上限设置为 8192 tokens。", 8192),
        ("输出上限恢复自动", 0),
        ("输出上限调成393216", 393216),
    ] {
        assert_eq!(
            exact(text).content["candidates"][0]["changes"][0]["after"],
            n
        );
    }
    for text in [
        "输出上限改为393217",
        "输出上限改为-1",
        "输出上限调成1s",
        "默认对话换成未知模型",
        "会议纪要使用外部模型",
    ] {
        assert_eq!(exact(text).content["candidates"], json!([]));
    }
    let local = exact("默认聊天模型改成「测试方案」");
    let expected = &response["model_center"]["profiles"][0]["id"];
    assert!(expected.is_string());
    assert_eq!(local.profile.as_deref(), expected.as_str());
    assert!(
        !local
            .content
            .to_string()
            .contains(expected.as_str().unwrap())
    );
    assert_eq!(snapshot(&db).unwrap().0, revision);
    let mut proposal = Proposal {
        id: "example".into(),
        when: Instant::now(),
        revision,
        candidates: local.content["candidates"].clone(),
        profile: local.profile,
    };
    let mut selection = json!({"type":"settings.assistant.apply","id":"req","proposalId":"example","candidateId":"candidate-1","changeIds":["change-1"],"userConfirmed":true});
    for (key, value) in [
        ("userConfirmed", json!(false)),
        ("candidateId", json!("other")),
        ("proposalId", json!("stale")),
        ("changeIds", json!([])),
        ("changeIds", json!(["change-1", "change-1"])),
        ("profile_id", json!("foreign")),
    ] {
        let mut forged = selection.clone();
        forged[key] = value;
        assert!(proposal.selected(&forged).is_err());
    }
    let chosen = proposal.selected(&selection).unwrap();
    let bind = proposal.request(&chosen).unwrap().unwrap();
    assert_eq!(bind["action"]["profile_id"], *expected);
    assert!(db.host_config(&bind).model_changed);
    let receipt = proposal.receipt(&db, &chosen).unwrap();
    assert_eq!(receipt["items"][0]["status"], "saved");
    proposal.when -= TTL;
    selection["id"] = "late".into();
    assert!(proposal.selected(&selection).is_err());
}
