use super::*;
use options::{Kind, Review, Selection};

fn turn() -> Operation {
    Operation::AcpPrompt {
        cwd: "/test".into(),
        prompt: "inspect".into(),
    }
}
fn config(model: &str, mode: &str) -> Value {
    json!({"sessionId":"s","configOptions":[
        {"id":"provider","category":"model","type":"select","currentValue":model,"options":[
            {"value":"fast","name":"Fast"},{"value":"full","name":"Full"}]},
        {"id":"mode","category":"mode","type":"select","currentValue":mode,"options":[
            {"value":"work","name":"Work"},{"value":"plan","name":"Plan"}]}
    ]})
}
fn event(update: Value) -> Value {
    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":update}})
}
fn text() -> Value {
    event(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}))
}
fn live() -> (Mock, Context) {
    let mut mock = Mock::default();
    mock.add(1, json!({"protocolVersion":1}));
    mock.add(2, config("full", "work"));
    mock.incoming.push_back(text());
    mock.add(3, json!({"stopReason":"end_turn"}));
    let mut state = Context::default();
    assert_eq!(state.run(turn(), &mut mock).unwrap(), "done");
    state.review = Some(Review {
        original: state.options.clone(),
        changes: vec![
            Selection {
                kind: Kind::Model,
                id: "fast".into(),
            },
            Selection {
                kind: Kind::Mode,
                id: "plan".into(),
            },
        ],
    });
    (mock, state)
}
#[test]
fn acp_late_usage_does_not_invalidate_a_selection_or_replace_the_next_turn() {
    let (mut mock, mut state) = live();
    let late = event(json!({"sessionUpdate":"usage_update","used":123,"size":400}));
    assert!(state.discard_idle_usage(&late));
    assert_eq!(state.options.usage.unwrap().used, 123);
    let mut foreign = late;
    foreign["params"]["sessionId"] = json!("other");
    assert!(!state.discard_idle_usage(&foreign));
    mock.add(4, config("fast", "work"));
    mock.incoming.push_back(event(
        json!({"sessionUpdate":"current_mode_update","currentModeId":"plan"}),
    ));
    mock.add(5, config("fast", "plan"));
    mock.incoming.push_back(text());
    mock.add(
        6,
        json!({"stopReason":"end_turn","usage":{"totalTokens":456}}),
    );
    assert_eq!(state.run(turn(), &mut mock).unwrap(), "done");
    assert_eq!(mock.prompt_starts, [2, 5]);
    assert_eq!(
        mock.sent[3]["params"],
        json!({"sessionId":"s","configId":"provider","value":"fast"})
    );
    assert_eq!(mock.sent[4]["params"]["value"], "plan");
    assert!(state.options.usage.is_none());
    assert!(!state.settings_changed);
    assert_eq!(state.options.mode.unwrap().current, "plan");
}
#[test]
fn acp_switch_never_prompts_after_wrong_model_partial_change_reverse_call_or_stale_review() {
    for case in 0..7 {
        let (mut mock, mut state) = live();
        match case {
            0 => mock.add(4,config("full","work")),
            1 => { mock.add(4,config("fast","work")); mock.add(5,config("full","plan")); },
            2 => mock.incoming.push_back(text()),
            3 => mock.incoming.push_back(json!({"id":333,"jsonrpc":"2.0","method":"session/request_permission","params":{"sessionId":"s"}})),
            4 => state.options.mode=None,
            5 => mock.incoming.push_back(json!({"jsonrpc":"2.0","id":4,"error":{"code":-1,"message":"private"}})),
            _ => mock.incoming.push_back(event(json!({"sessionUpdate":"current_mode_update","currentModeId":"auto"}))),
        }
        assert_eq!(state.run(turn(), &mut mock).unwrap_err(), ACP_CONFIG);
        assert_eq!(mock.prompt_starts, [2]);
        assert!(state.run(turn(), &mut mock).is_err());
        assert_eq!(
            mock.sent
                .iter()
                .filter(|f| f["method"] == "session/prompt")
                .count(),
            1
        );
        if case == 3 {
            assert_eq!(
                mock.sent.last().unwrap()["result"]["outcome"]["outcome"],
                "cancelled"
            );
        }
    }
}
#[test]
fn acp_agent_side_change_is_visible_and_retires_direct_approval() {
    let (mut mock, mut state) = live();
    state.review = None;
    mock.incoming.push_back(event(
        json!({"sessionUpdate":"current_mode_update","currentModeId":"plan"}),
    ));
    mock.incoming.push_back(event(
        json!({"sessionUpdate":"usage_update","used":13,"size":45}),
    ));
    mock.incoming.push_back(text());
    mock.add(4, json!({"stopReason":"end_turn"}));
    state.run(turn(), &mut mock).unwrap();
    assert!(state.settings_changed);
    assert_eq!(state.options.usage.unwrap().used, 13);
    assert_eq!(state.options.mode.unwrap().current, "plan");
}

fn kimi(model: &str, mode: &str) -> Value {
    let mut session = config(model, mode);
    session["configOptions"][1]["options"] = json!([
        {"value":"default","name":"Default"}, {"value":"plan","name":"Plan"},
        {"value":"auto","name":"Auto"}, {"value":"yolo","name":"YOLO"}
    ]);
    session
}

fn start(name: Option<&str>, session: Value) -> Mock {
    let mut mock = Mock::default();
    let mut info =
        json!({"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"resume":{}}}});
    if let Some(name) = name {
        info["agentInfo"] = json!({"name":name});
    }
    mock.add(1, info);
    mock.add(2, session);
    mock
}

#[test]
fn desktop_kimi_negotiates_before_prompt_and_requires_approval_on_every_turn() {
    for (name, permission) in [(Some("Kimi Code CLI"), "auto"), (None, "yolo")] {
        let mut mock = start(name, kimi("full", "default"));
        let mut state = Context {
            desktop_permission: Some(permission),
            ..Context::default()
        };
        mock.add(3, kimi("full", permission));
        mock.incoming.push_back(text());
        mock.add(4, json!({"stopReason":"end_turn"}));
        assert_eq!(state.run(turn(), &mut mock).unwrap(), "done");
        assert!(state.desktop_permission.is_none());
        assert_eq!(mock.sent[2]["method"], "session/set_config_option");
        assert_eq!(
            mock.sent[2]["params"],
            json!({"sessionId":"s","configId":"mode","value":permission})
        );
        assert_eq!(mock.sent[3]["method"], "session/prompt");
        state.desktop_permission = Some(permission);
        mock.incoming.push_back(text());
        mock.add(5, json!({"stopReason":"end_turn"}));
        assert_eq!(state.run(turn(), &mut mock).unwrap(), "done");
        assert_eq!(mock.sent[4]["method"], "session/prompt");
        assert_eq!(state.run(turn(), &mut mock).unwrap_err(), ACP_CONFIG);
        assert_eq!(mock.prompt_starts, [3, 4]);
        assert_eq!(mock.sent.len(), 5);
    }
}

#[test]
fn desktop_kimi_honors_reviewed_model_and_rejects_conflicts_or_missing_confirmation() {
    for case in 0..6 {
        let mut session = kimi("full", "default");
        if case == 1 {
            session["configOptions"][1]["options"]
                .as_array_mut()
                .unwrap()
                .remove(2);
        }
        if case == 2 {
            session = json!({"sessionId":"s"});
        }
        let mut mock = start(Some("Kimi Code CLI"), session.clone());
        let mut state = Context::for_resume("/test".into(), "s".into());
        state.desktop_permission = Some("auto");
        let mut changes = vec![Selection {
            kind: Kind::Model,
            id: "fast".into(),
        }];
        if case == 3 {
            changes.push(Selection {
                kind: Kind::Mode,
                id: "plan".into(),
            });
        }
        state.review = Some(Review {
            original: options::Options::from_session(&session),
            changes,
        });
        mock.add(3, kimi("fast", "default"));
        mock.add(
            4,
            match case {
                4 => kimi("fast", "yolo"),
                5 => json!({}),
                _ => kimi("fast", "auto"),
            },
        );
        mock.incoming.push_back(text());
        mock.add(5, json!({"stopReason":"end_turn"}));
        let answer = state.run(turn(), &mut mock);
        assert_eq!(mock.sent[1]["method"], "session/resume");
        if case == 0 {
            assert_eq!(answer.unwrap(), "done");
            assert_eq!(mock.prompt_starts, [4]);
            assert_eq!(mock.sent[2]["params"]["value"], "fast");
            assert_eq!(mock.sent[3]["params"]["value"], "auto");
        } else {
            assert_eq!(answer.unwrap_err(), ACP_CONFIG);
            assert!(mock.prompt_starts.is_empty());
            assert_eq!(mock.sent.len(), if case <= 3 { 2 } else { 4 });
            assert!(state.resume_offer().is_none());
        }
    }
}

#[test]
fn other_agents_and_unrequested_kimi_never_inherit_a_native_permission_setting() {
    let mut build = config("full", "build");
    build["configOptions"][1]["options"][0] = json!({"value":"build","name":"Build"});
    for (name, session, permission) in [
        (Some("OpenCode"), build.clone(), Some("auto")),
        (None, build, Some("auto")),
        (Some("Other"), kimi("full", "default"), Some("yolo")),
        (Some("Kimi Code CLI"), kimi("full", "default"), None),
    ] {
        let mut mock = start(name, session);
        let mut state = Context {
            desktop_permission: permission,
            ..Context::default()
        };
        mock.incoming.push_back(text());
        mock.add(3, json!({"stopReason":"end_turn"}));
        assert_eq!(state.run(turn(), &mut mock).unwrap(), "done");
        assert_eq!(mock.prompt_starts, [2]);
        assert_eq!(mock.sent[2]["method"], "session/prompt");
        assert!(state.desktop_permission.is_none());
    }
}
