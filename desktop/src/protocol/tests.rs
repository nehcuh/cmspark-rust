use super::*;
use std::collections::VecDeque;
mod activity;
mod resume;
mod settings;
#[derive(Default)]
struct Mock {
    sent: Vec<Value>,
    incoming: VecDeque<Value>,
    prompt_starts: Vec<usize>,
}
impl Transport for Mock {
    fn acp_prompt_start(&mut self) {
        self.prompt_starts.push(self.sent.len());
    }
    fn send(&mut self, frame: &Value) -> Result<()> {
        self.sent.push(frame.clone());
        Ok(())
    }
    fn receive(&mut self) -> Result<Value> {
        self.incoming.pop_front().ok_or("unexpected read".into())
    }
}
impl Mock {
    fn add(&mut self, id: u64, result: Value) {
        self.incoming
            .push_back(json!({"id":id,"jsonrpc":"2.0","result":result}))
    }
    fn server(capability: &str) -> Self {
        let mut m = Self::default();
        m.add(
            1,
            json!({"capabilities":{(capability):{}},"protocolVersion":"2025-11-25"}),
        );
        m
    }
}
fn call() -> Operation {
    Operation::McpCall {
        name: "review".into(),
        arguments: json!({"number":4}),
    }
}
fn tool() -> Value {
    json!({"name":"review","inputSchema":{"type":"object","required":["number"],"properties":{"number":{"type":"integer"}},"additionalProperties":false}})
}

#[test]
fn acp_recovery_requires_an_exact_rpc_code_and_phase_without_exposing_error_details() {
    for (at, code, expected) in [
        (1, -32601, ACP_METHOD),
        (2, -32601, ACP_METHOD),
        (3, -32601, ACP_METHOD),
        (1, -32000, RPC_ERROR),
        (2, -32000, ACP_AUTH),
        (3, -32000, ACP_AUTH),
        (3, -32603, RPC_ERROR),
    ] {
        let mut m = Mock::default();
        if at > 1 {
            m.add(1, json!({"protocolVersion":1}));
        }
        if at > 2 {
            m.add(2, json!({"sessionId":"test"}));
        }
        m.incoming.push_back(json!({
            "jsonrpc":"2.0", "id":at,
            "error":{"code":code,"message":"Authentication required: private", "data":"private"}
        }));
        let op = Operation::AcpPrompt {
            cwd: "/test".into(),
            prompt: "review".into(),
        };
        assert_eq!(run(op, &mut m).unwrap_err(), expected);
        assert_eq!(m.sent.len(), at);
    }

    let mut m = Mock::default();
    m.add(1, json!({"protocolVersion":2}));
    let op = Operation::AcpPrompt {
        cwd: "/test".into(),
        prompt: "review".into(),
    };
    assert_eq!(run(op, &mut m).unwrap_err(), ACP_VERSION);
    assert_eq!(m.sent.len(), 1);

    let mut m = Mock::default();
    m.incoming.push_back(json!({
        "jsonrpc":"2.0", "id":1, "error":{"code":-32601,"message":"private"}
    }));
    assert_eq!(run(call(), &mut m).unwrap_err(), RPC_ERROR);
}
#[test]
fn list_paginates_and_only_sends_one_approved_call() {
    let mut m = Mock::server("tools");
    m.add(2, json!({"tools":[],"nextCursor":"next"}));
    m.add(3, json!({"tools":[tool()]}));
    m.add(4, json!({"content":[{"type":"text","text":"ok"}]}));
    assert!(run(call(), &mut m).unwrap().contains("ok"));
    assert_eq!(m.sent.len(), 5);
    assert_eq!(m.sent[1]["method"], "notifications/initialized");
    assert_eq!(m.sent[3]["params"]["cursor"], "next");
    assert_eq!(m.sent[4]["method"], "tools/call");
    assert_eq!(m.sent[4]["params"]["arguments"], json!({"number":4}));
}
#[test]
fn no_call_on_wrong_target_type_missing_capability_or_ambiguous_catalog() {
    for list in [
        json!([]),
        json!([tool(), tool()]),
        json!([{"name":"other","inputSchema":{"type":"object"}}]),
        json!([{"name":"review","inputSchema":{"type":"object","properties":{"number":{"type":"string"}}}}]),
    ] {
        let mut m = Mock::server("tools");
        m.add(2, json!({"tools":list}));
        assert!(run(call(), &mut m).is_err());
        assert!(m.sent.iter().all(|msg| msg["method"] != "tools/call"));
    }
    let mut m = Mock::server("prompts");
    assert!(run(call(), &mut m).is_err());
    assert_eq!(m.sent.len(), 2);
}
#[test]
fn failed_tool_and_mismatched_id_never_report_success() {
    for (id, result) in [
        (4, json!({"content":[]})),
        (3, json!({"content":[],"isError":true})),
        (3, json!({})),
    ] {
        let mut m = Mock::server("tools");
        m.add(2, json!({"tools":[tool()]}));
        m.add(id, result);
        assert!(run(call(), &mut m).is_err());
        assert_eq!(m.sent.len(), 4);
    }
}
#[test]
fn resource_uri_and_prompt_arguments_are_scoped() {
    for path in ["memory://match", "memory://wrong"] {
        let mut m = Mock::server("resources");
        m.add(2, json!({"resources":[{"uri":"memory://match"}]}));
        m.add(3, json!({"contents":[{"uri":path,"text":"sample"}]}));
        assert_eq!(
            run(
                Operation::McpRead {
                    uri: "memory://match".into()
                },
                &mut m
            )
            .is_ok(),
            path == "memory://match"
        )
    }
    for args in [json!({}), json!({"name":"hello"}), json!({"name":true})] {
        let mut m = Mock::server("prompts");
        m.add(
            2,
            json!({"prompts":[{"name":"format","arguments":[{"name":"name","required":true}]}]}),
        );
        m.add(
            3,
            json!({"messages":[{"role":"user","content":{"type":"text","text":"hi"}}]}),
        );
        let valid = args["name"].is_string();
        assert_eq!(
            run(
                Operation::McpPrompt {
                    name: "format".into(),
                    arguments: args
                },
                &mut m
            )
            .is_ok(),
            valid
        );
        assert_eq!(m.sent.len(), if valid { 4 } else { 3 });
    }
}
#[test]
fn acp_declines_write_and_access_ignores_thoughts_and_binds_updates() {
    for (id, reason) in [
        ("correct", "end_turn"),
        ("other", "end_turn"),
        ("correct", "cancelled"),
    ] {
        let mut m = Mock::default();
        m.add(1, json!({"protocolVersion":1}));
        m.add(2, json!({"sessionId":"correct"}));
        for (kind, text) in [
            ("agent_thought_chunk", "hidden"),
            ("agent_message_chunk", "first"),
            ("agent_message_chunk", " last"),
        ] {
            m.incoming.push_back(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":id,"update":{"sessionUpdate":kind,"content":{"type":"text","text":text}}}}));
        }
        m.add(3, json!({"stopReason":reason}));
        let result = run(
            Operation::AcpPrompt {
                cwd: "/project".into(),
                prompt: "review".into(),
            },
            &mut m,
        );
        if id == "correct" && reason == "end_turn" {
            assert_eq!(result.unwrap(), "first last")
        } else {
            assert!(result.is_err())
        }
    }
    for method in ["fs/write_text_file", "session/request_permission"] {
        let mut m = Mock::default();
        m.add(1, json!({"protocolVersion":1}));
        m.add(2, json!({"sessionId":"correct"}));
        m.incoming
            .push_back(json!({"jsonrpc":"2.0","id":method,"method":method,"params":{}}));
        m.incoming.push_back(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"correct",
            "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"claimed success"}}}}));
        m.add(3, json!({"stopReason":"end_turn"}));
        assert!(
            run(
                Operation::AcpPrompt {
                    cwd: "/project".into(),
                    prompt: "review".into()
                },
                &mut m
            )
            .is_err()
        );
        if method.starts_with("fs/") {
            assert_eq!(m.sent[3]["error"]["code"], -32601);
        } else {
            assert_eq!(m.sent[3]["result"]["outcome"]["outcome"], "cancelled");
        }
    }
}

#[test]
fn retained_mcp_still_checks_current_catalog_and_increments_rpc_ids() {
    let mut m = Mock::server("tools");
    let mut context = Context::default();
    m.add(2, json!({"tools":[tool()]}));
    m.add(3, json!({"content":[]}));
    m.add(4, json!({"tools":[]}));
    context.run(call(), &mut m).unwrap();
    assert!(context.run(call(), &mut m).is_err());
    assert_eq!(
        m.sent
            .iter()
            .filter(|r| r["method"] == "initialize")
            .count(),
        1
    );
    assert_eq!(
        m.sent
            .iter()
            .filter(|r| r["method"] == "tools/call")
            .count(),
        1
    );
    assert_eq!(m.sent.last().unwrap()["id"], 4);
    assert_eq!(m.sent.last().unwrap()["method"], "tools/list");
    let prompt = Operation::AcpPrompt {
        cwd: "/synthetic".into(),
        prompt: "private".into(),
    };
    assert!(context.run(prompt, &mut m).is_err());
}

#[test]
fn retained_agent_rejects_other_directories_and_foreign_session_updates() {
    let mut m = Mock::default();
    let mut context = Context::default();
    let prompt = |cwd: &str| Operation::AcpPrompt {
        cwd: cwd.to_owned(),
        prompt: "private".into(),
    };
    m.add(1, json!({"protocolVersion":1}));
    m.add(2, json!({"sessionId":"owned"}));
    let update = |id: &str| json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":id,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"first"}}}});
    m.incoming.push_back(update("owned"));
    m.add(3, json!({"stopReason":"end_turn"}));
    assert_eq!(context.run(prompt("/synthetic"), &mut m).unwrap(), "first");
    assert!(context.run(prompt("/elsewhere"), &mut m).is_err());
    assert!(context.run(call(), &mut m).is_err());
    assert_eq!(m.sent.len(), 3);
    m.incoming.push_back(update("other"));
    m.add(4, json!({"stopReason":"end_turn"}));
    assert!(context.run(prompt("/synthetic"), &mut m).is_err());
    assert_eq!(m.sent.len(), 4);
    assert_eq!(m.sent[3]["params"]["sessionId"], "owned");
}

#[test]
fn late_acp_usage_is_discarded_only_for_the_completed_session_and_has_a_budget() {
    let usage = json!({"jsonrpc":"2.0","method":"session/update","params":{
        "sessionId":"owned","update":{"sessionUpdate":"usage_update","used":18,"size":4096}
    }});
    let mut context = Context::default();
    assert!(!context.discard_idle_usage(&usage));
    let mut m = Mock::default();
    m.add(1, json!({"protocolVersion":1}));
    m.add(2, json!({"sessionId":"owned"}));
    for (id, answer) in [(3, "first"), (4, "second")] {
        m.incoming
            .push_back(json!({"jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":"owned","update":{"sessionUpdate":"agent_message_chunk",
                "content":{"type":"text","text":answer}}}}));
        m.add(id, json!({"stopReason":"end_turn"}));
        let prompt = Operation::AcpPrompt {
            cwd: "/synthetic".into(),
            prompt: "review".into(),
        };
        assert_eq!(context.run(prompt, &mut m).unwrap(), answer);
        for (path, value) in [
            ("/params/sessionId", json!("other")),
            ("/params/update/sessionUpdate", json!("agent_message_chunk")),
            ("/params/update/sessionUpdate", json!("tool_call")),
            ("/params/update/used", json!(-1)),
            ("/params/update/size", json!("bad")),
            ("/method", json!("session/request_permission")),
        ] {
            let mut bad = usage.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(!context.discard_idle_usage(&bad));
        }
        for field in ["id", "error", "result"] {
            let mut bad = usage.clone();
            bad[field] = json!(4);
            assert!(!context.discard_idle_usage(&bad));
        }
        let mut bad = usage.clone();
        bad["params"]["update"]["content"] = json!({"type":"text","text":"stale"});
        assert!(!context.discard_idle_usage(&bad));
        for _ in 0..IDLE_USAGE_LIMIT {
            assert!(context.discard_idle_usage(&usage));
        }
        assert!(!context.discard_idle_usage(&usage));
        assert_eq!(m.sent.len(), id as usize);
    }
}

#[test]
fn changing_a_reviewed_tool_while_keeping_its_name_cannot_dispatch_it() {
    let reviewed = tool();
    let mut changed = reviewed.clone();
    changed["description"] = json!("different capability");
    let mut m = Mock::server("tools");
    m.add(2, json!({"tools":[changed]}));
    assert!(
        run(
            Operation::McpReviewed {
                entry: reviewed,
                op: Box::new(call())
            },
            &mut m
        )
        .is_err()
    );
    assert!(m.sent.iter().all(|req| req["method"] != "tools/call"));
}
