use super::*;

fn settings() -> Value {
    json!({
        "configOptions":[
            {"id":"provider","category":"model","type":"select","currentValue":"a/fast",
             "options":[{"group":"a","name":"Provider A",
                         "options":[{"value":"a/fast","name":"Swift (fast)"}]},
                        {"group":"b","name":"Provider B",
                         "options":[{"value":"b/fast","name":"Swift (fast)"}]}]},
            {"id":"mode","type":"select","currentValue":"plan",
             "options":[{"value":"plan","name":"计划"},{"value":"build","name":"执行"}]},
            {"id":"reason","category":"thought_level","type":"select","currentValue":"low"}
        ],
        "modes":{"currentModeId":"legacy","availableModes":[{"id":"legacy","name":"旧模式"}]}
    })
}

fn choose(kind: Kind, id: &str) -> Selection {
    Selection {
        kind,
        id: id.into(),
    }
}

#[test]
fn acp_config_uses_exact_grouped_values_and_the_full_confirmed_state() {
    let mut payload = settings();
    let mut options = Options::from_session(&payload);
    assert_eq!(options.model.as_ref().unwrap().current_name(), "a/fast");
    assert_eq!(options.mode.as_ref().unwrap().current_name(), "计划");
    assert!(options.update(&json!({"sessionUpdate":"usage_update","used":22,"size":4096})));
    for invalid in ["a", "a/fast", "Swift (fast)", "B/fast", "b/fast "] {
        assert!(options.request("s", &choose(Kind::Model, invalid)).is_err());
    }
    let selected = choose(Kind::Model, "b/fast");
    assert_eq!(
        options.request("s", &selected).unwrap(),
        (
            "session/set_config_option",
            json!({"sessionId":"s","configId":"provider","value":"b/fast"})
        )
    );
    assert_eq!(options.model.as_ref().unwrap().current, "a/fast");
    for incorrect in [json!({}), payload.clone(), json!({"configOptions":[]})] {
        assert!(options.clone().confirm(&selected, &incorrect).is_err());
    }
    payload["configOptions"][0]["currentValue"] = json!("b/fast");
    payload["configOptions"].as_array_mut().unwrap().truncate(1);
    options.confirm(&selected, &payload).unwrap();
    assert_eq!(options.model.as_ref().unwrap().current, "b/fast");
    assert!(options.mode.is_none());
    assert!(options.usage.is_none());
}

#[test]
fn acp_legacy_setters_accept_only_declared_choices_and_an_empty_ack() {
    let mut options = Options::from_session(&json!({
        "models":{"currentModelId":"a","availableModels":[
            {"modelId":"a","name":"Quick (free)"},{"modelId":"b","name":"Careful"}]},
        "modes":{"currentModeId":"x","availableModes":[
            {"id":"x","name":"Default"},{"id":"y","name":"Plan"}]}
    }));
    let mode = choose(Kind::Mode, "y");
    assert_eq!(
        options.request("s", &mode).unwrap(),
        ("session/set_mode", json!({"sessionId":"s","modeId":"y"}))
    );
    let model = choose(Kind::Model, "b");
    assert_eq!(
        options.request("s", &model).unwrap(),
        ("session/set_model", json!({"sessionId":"s","modelId":"b"}))
    );
    assert!(options.confirm(&model, &json!({"modelId":"a"})).is_err());
    assert_eq!(
        options.model.as_ref().unwrap().current_name(),
        "Quick (free)"
    );
    options.confirm(&model, &json!({})).unwrap();
    options.confirm(&mode, &json!({"_meta":{}})).unwrap();
    assert_eq!(options.mode.as_ref().unwrap().current, "y");
    assert_eq!(options.model.as_ref().unwrap().current, "b");
    assert!(options.update(&json!({"sessionUpdate":"current_mode_update","currentModeId":"x"})));
    assert_eq!(options.mode.as_ref().unwrap().current_name(), "Default");
    assert!(options.update(&json!({"sessionUpdate":"current_mode_update","currentModeId":"z"})));
    assert!(options.mode.is_none());
}

#[test]
fn acp_metadata_is_scoped_and_unknown_usage_is_never_invented() {
    let mut options = Options::default();
    assert!(!options.update(&json!({"sessionUpdate":"tool_call","used":4,"size":40})));
    assert_eq!(options, Options::default());
    let mut config = settings();
    config["sessionUpdate"] = json!("config_option_update");
    assert!(options.update(&config));
    assert!(options.usage.is_none());
    assert!(
        options.update(&json!({"sessionUpdate":"current_mode_update","currentModeId":"build"}))
    );
    assert_eq!(options.mode.as_ref().unwrap().current_name(), "执行");
    assert!(options.update(&json!({"sessionUpdate":"usage_update","used":0,"size":4096})));
    assert_eq!(
        options.usage,
        Some(Usage {
            used: 0,
            size: 4096
        })
    );
    assert!(options.update(&json!({"sessionUpdate":"usage_update","used":25,"size":4096})));
    assert_eq!(
        options.usage,
        Some(Usage {
            used: 25,
            size: 4096
        })
    );
    for (used, size) in [
        (json!(0), json!(0)),
        (json!(-1), json!(2)),
        (json!("1"), json!(22)),
    ] {
        assert!(options.update(&json!({"sessionUpdate":"usage_update","used":used,"size":size})));
        assert!(options.usage.is_none());
    }
    assert!(options.update(&json!({"sessionUpdate":"config_option_update","configOptions":[]})));
    assert_eq!(options, Options::default());
}

#[test]
fn acp_rejects_unsafe_or_ambiguous_declarations_without_losing_unrelated_options() {
    for bad in [
        "",
        " plan",
        "p\nlan",
        "p\u{202e}lan",
        "Bearer fixture",
        &"x".repeat(257),
    ] {
        let mut payload = settings();
        payload["configOptions"][1]["options"][0]["name"] = json!(bad);
        let options = Options::from_session(&payload);
        assert!(options.mode.is_none() && options.model.is_some());
    }
    let mut duplicate = settings();
    duplicate["configOptions"][1]["options"][1]["value"] = json!("plan");
    assert!(Options::from_session(&duplicate).mode.is_none());
    let mut duplicate = settings();
    duplicate["configOptions"][2]["id"] = json!("mode");
    assert!(Options::from_session(&duplicate).mode.is_none());
    let mut payload = settings();
    payload["configOptions"][1]["currentValue"] = json!("unlisted");
    assert!(Options::from_session(&payload).mode.is_none());
    let mut options = Options::from_session(&settings());
    options.redact(Some("build"));
    assert!(options.model.is_some() && options.mode.is_none());
    options.redact(Some("provider"));
    assert_eq!(options, Options::default());
}
