use super::*;

fn prompt() -> Operation {
    Operation::AcpPrompt {
        cwd: "/project".into(),
        prompt: "next question".into(),
    }
}

fn resume() -> Context {
    Context::for_resume("/project".into(), "owned".into())
}

fn agent(cap: Value) -> Mock {
    let mut m = Mock::default();
    m.add(
        1,
        json!({"protocolVersion":1, "agentCapabilities":{
            "loadSession":true,"sessionCapabilities":{"resume":cap}
        }}),
    );
    m
}

fn chunk(text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"owned",
        "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}}})
}

#[test]
fn acp_resume_requires_two_capability_checks_and_a_completed_turn() {
    for cap in [json!(null), json!(true), json!(false), json!([]), json!({})] {
        let mut source = Context::default();
        let mut m = agent(cap.clone());
        m.add(2, json!({"sessionId":"owned"}));
        m.incoming.push_back(chunk("complete"));
        m.add(3, json!({"stopReason":"end_turn"}));
        assert_eq!(source.run(prompt(), &mut m).unwrap(), "complete");
        assert_eq!(m.prompt_starts, [2]);
        assert_eq!(source.resume_offer().is_some(), cap.is_object());
        if !cap.is_object() {
            let mut reconnect = agent(cap);
            assert_eq!(
                resume().run(prompt(), &mut reconnect).unwrap_err(),
                ACP_RESUME
            );
            assert_eq!(reconnect.sent.len(), 1);
            assert!(reconnect.prompt_starts.is_empty());
        }

        // A reply in progress when the process vanishes is not a completed turn.
        m.incoming.push_back(chunk("partial"));
        assert!(source.run(prompt(), &mut m).is_err());
        assert!(source.resume_offer().is_none());
        assert_eq!(m.prompt_starts, [2, 3]);
        assert!(source.run(prompt(), &mut m).is_err());
        assert_eq!(m.sent.len(), 4);
    }
}

#[test]
fn acp_resume_uses_only_the_new_question_and_reuses_its_resident_connection() {
    let mut m = agent(json!({}));
    // Kimi returns modes and configOptions without repeating the session ID.
    m.add(2, json!({"modes":{}, "configOptions":[]}));
    let mut context = resume();
    assert!(context.resume_offer().is_none());
    for id in 3..=4 {
        m.incoming.push_back(chunk("new answer"));
        m.add(id, json!({"stopReason":"end_turn"}));
        assert_eq!(context.run(prompt(), &mut m).unwrap(), "new answer");
        assert_eq!(
            context.resume_offer(),
            Some(("/project".into(), "owned".into()))
        );
    }
    assert_eq!(m.sent.len(), 4);
    assert_eq!(m.sent[0]["method"], "initialize");
    assert_eq!(m.sent[1]["method"], "session/resume");
    assert_eq!(
        m.sent[1]["params"],
        json!({"cwd":"/project","sessionId":"owned","mcpServers":[]})
    );
    assert_eq!(m.prompt_starts, [2, 3]);
    for frame in &m.sent[2..] {
        assert_eq!(frame["method"], "session/prompt");
        assert_eq!(
            frame["params"],
            json!({"sessionId":"owned","prompt":[{"type":"text","text":"next question"}]})
        );
    }
}

#[test]
fn acp_resume_rejects_wrong_binding_replay_and_permission_without_sending_or_falling_back() {
    for (cwd, id) in [("/other", "owned"), ("/project", ""), ("/project", "bad\n")] {
        let mut m = agent(json!({}));
        let mut context = Context::for_resume(cwd.into(), id.into());
        assert_eq!(context.run(prompt(), &mut m).unwrap_err(), ACP_RESUME);
        assert!(m.sent.is_empty());
    }
    for frame in [
        json!({"id":2,"result":{"sessionId":"different"}}),
        json!({"id":2,"result":{"cwd":"/other"}}),
        json!({"id":2,"result":{"history":["old"]}}),
        json!({"id":2,"error":{"code":-32602,"message":"private"}}),
        json!({"id":2,"error":{"code":-32000,"message":"private"}}),
        json!({"id":7,"method":"session/request_permission","params":{"sessionId":"owned"}}),
        chunk("old answer"),
    ] {
        let mut m = agent(json!({}));
        let permission = frame["method"] == "session/request_permission";
        let auth = frame["error"]["code"] == -32000;
        let mut invalid = frame;
        invalid["jsonrpc"] = json!("2.0");
        m.incoming.push_back(invalid);
        m.add(2, json!({}));
        let mut context = resume();
        assert_eq!(
            context.run(prompt(), &mut m).unwrap_err(),
            if auth { ACP_AUTH } else { ACP_RESUME }
        );
        assert!(context.resume_offer().is_none());
        assert!(context.run(prompt(), &mut m).is_err());
        assert!(m.prompt_starts.is_empty());
        assert_eq!(m.sent.len(), if permission { 3 } else { 2 });
        if permission {
            assert_eq!(m.sent[2]["result"]["outcome"]["outcome"], "cancelled");
        }
    }
}
