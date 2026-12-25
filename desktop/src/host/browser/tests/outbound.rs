use super::*;

fn panel() -> (Browser, String) {
    let mut b = Browser::new();
    b.connect(1, "panel", "paired-extension");
    (b, format!("mcp-{}", Uuid::new_v4()))
}

fn request(b: &mut Browser, thread: &str, tool: &str, args: Value) -> (Value, ResultRx) {
    let ((events, rx), _) = b.outbound_start(1, thread, "Codex", tool, args).unwrap();
    assert_eq!(events.len(), 1);
    let (peer, req) = events.into_iter().next().unwrap();
    assert_eq!(peer, 1);
    assert_eq!(req["type"], "security.confirmation.request");
    assert_eq!(req["tool_name"], tool);
    assert_eq!(req["auto_confirm_eligible"], false);
    assert_eq!(req["nonce_challenge"].as_str().unwrap().len(), 6);
    let preview = req["full_preview"].as_str().unwrap();
    assert!(preview.contains("Codex") && preview.contains("对方服务"));
    (req, rx)
}

fn share(b: &mut Browser, thread: &str) {
    let (req, rx) = request(b, thread, "list_tabs", json!({}));
    let call = execute(b, &req);
    assert_eq!(call["outbound"], true);
    let candidate = json!({"id":4,"navigation_key":"d".repeat(64),"url":"https://ex.test/p?secret#secret","title":"Public","active":true,"outbound_ready":true});
    let mut tabs = vec![candidate.clone()];
    for (i, key) in ["title", "active", "outbound_ready", "navigation_key"]
        .into_iter()
        .enumerate()
    {
        let mut tab = candidate.clone();
        tab["id"] = json!(5 + i);
        tab[key] = Value::Null;
        tabs.push(tab);
    }
    b.handle(1, &receipt(&call, json!(tabs)));
    assert_eq!(
        rx.try_recv().unwrap().unwrap()["data"],
        json!([
            {"id":4,"origin":"https://ex.test","title":"Public","active":true},
            {"id":5,"origin":"https://ex.test","title":"","active":true}
        ])
    );
    assert!(!b.outbound_bound(1, thread, 4));
    assert!(!b.outbound_bind(1, thread, 7));
    assert!(!b.outbound_bind(2, thread, 4));
    assert!(b.outbound_bind(1, thread, 4));
    assert!(b.outbound_bound(1, thread, 4));
    assert!(!b.outbound_bind(1, thread, 5));
    assert!(!b.outbound_bound(1, thread, 5));
}

#[test]
fn task_names_never_confer_authority_or_reuse_a_panel_catalog() {
    let (mut b, t) = panel();
    assert!(
        b.outbound_start(1, "regular", "Codex", "list_tabs", json!({}))
            .is_err()
    );
    list(&mut b, &t);
    assert!(!b.outbound_bind(1, &t, 4));
    assert!(
        b.outbound_start(1, &t, "Codex", "list_tabs", json!({}))
            .is_err()
    );
    assert!(
        b.outbound_start(1, &t, "Codex", "get_page_text", json!({"tabId":4}))
            .is_err()
    );
    assert!(b.outbound_stop(&t).is_empty());
    let (_, rx) = prepare(&mut b, &t, "get_page_text", json!({"tabId":4}));
    b.stop(&t);
    assert!(rx.try_recv().unwrap().is_err());
    share(&mut b, &t);
    assert!(
        b.dispatch(1, &t, "get_page_text", json!({"tabId":4}))
            .is_err()
    );
    assert!(
        b.outbound_start(1, &t, "Other", "get_page_text", json!({"tabId":4}))
            .is_err()
    );
    for (tool, args) in [
        ("get_page_text", json!({"tabId":5})),
        ("get_page_text", json!({"tabId":4,"review_comparison":true})),
        ("wait_for", json!({"tabId":4,"selector":"secret"})),
        ("close_tab", json!({"tabId":4})),
        ("screenshot", json!({"tabId":4,"area":"viewport"})),
        ("get_cookies", json!({"tabId":4})),
    ] {
        assert!(b.outbound_start(1, &t, "Codex", tool, args).is_err());
    }
}

#[test]
fn changed_selection_revokes_only_the_external_task_and_late_approval_is_inert() {
    for event in ["switch", "navigate", "stop", "second", "disconnect"] {
        let (mut b, t) = panel();
        list(&mut b, "local");
        share(&mut b, &t);
        let (req, rx) = request(&mut b, &t, "get_page_text", json!({"tabId":4}));
        match event {
            "switch" | "navigate" => {
                b.handle(
                    1,
                    &json!({"type":"tab.navigated","tabId":4,"outbound_only":event=="switch"}),
                );
            }
            "stop" => {
                assert_eq!(
                    b.outbound_stop(&t)[0].1["type"],
                    "security.confirmation.expired"
                );
            }
            "second" => {
                b.connect(2, "panel", "other");
            }
            _ => {
                b.disconnect(1);
            }
        }
        assert!(!b.outbound_bound(1, &t, 4));
        assert!(
            !b.handle(1, &approve(&req))
                .iter()
                .any(|(_, msg)| msg["type"] == "tool.execute")
        );
        assert!(rx.try_recv().unwrap().is_err());
        if event == "switch" {
            assert!(
                b.dispatch(1, "local", "get_page_text", json!({"tabId":4}))
                    .is_ok()
            );
        }
    }
}

#[test]
fn an_external_excerpt_is_scrubbed_without_creating_a_conversation_observation() {
    let (mut b, t) = panel();
    share(&mut b, &t);
    let (req, rx) = request(&mut b, &t, "get_page_text", json!({"tabId":4}));
    let call = execute(&mut b, &req);
    assert_eq!(call["navigation_key"], "d".repeat(64));
    let msg = receipt(
        &call,
        json!({"text":format!("Page heading\npassword=hunter2\n{}cmg_{}", " ".repeat(24*1024-64),"a".repeat(64)),
       "provenance":{"capture_status":"eligible","frame":"top","scope":{"kind":"document"},
       "target":{"tab_id":4,"origin":"https://ex.test","path":"/p","navigation_key":"d".repeat(64)},"truncated":false}}),
    );
    let db = crate::store::Store::memory();
    b.handle_with_store(1, &msg, Some(&db));
    let page = rx.try_recv().unwrap().unwrap()["data"].clone();
    assert!(page["text"].as_str().unwrap().contains("Page heading"));
    assert!(!page.to_string().contains("hunter2"));
    assert!(!page.to_string().contains("cmg_"));
    assert_eq!(page["truncated"], true);
    assert!(page.get("observation_id").is_none());
}

#[test]
fn only_exact_labels_from_a_complete_local_snapshot_can_request_same_origin_navigation() {
    let (mut b, t) = panel();
    share(&mut b, &t);
    let (req, rx) = request(&mut b, &t, "get_interactive_snapshot", json!({"tabId":4}));
    let call = execute(&mut b, &req);
    let snapshot = Uuid::new_v4().to_string();
    let data = json!({"snapshot_id":snapshot,"expires_in_ms":30000,"complete":true,"rows":[
        {"id":1,"role":"link","label":"Next","state":"ready","can_click":true,"can_type":false,"ambiguous":false,"exact_label":true}
    ]});
    b.handle(1, &receipt(&call, data));
    assert_eq!(
        rx.try_recv().unwrap().unwrap()["data"],
        json!({"complete":true})
    );
    let url = "https://ex.test/next";
    for invalid in [
        json!({"tabId":4,"snapshot_id":snapshot,"element_id":1,"url":url}),
        json!({"tabId":4,"text":"Nex","url":url}),
        json!({"tabId":4,"text":"Next","url":"https://ex.test/next?q=1"}),
        json!({"tabId":4,"text":"Next","url":"https://else.test/next"}),
    ] {
        assert!(
            b.outbound_start(1, &t, "Codex", "navigate", invalid)
                .is_err()
        );
    }
    let (req, rx) = request(
        &mut b,
        &t,
        "navigate",
        json!({"tabId":4,"text":"Next","url":url}),
    );
    assert!(req["full_preview"].as_str().unwrap().contains(url));
    let call = execute(&mut b, &req);
    assert_eq!(call["params"]["snapshot_id"], snapshot);
    b.handle(1, &json!({"type":"tab.navigated","tabId":4,"url":url}));
    b.handle(1,&receipt(&call,json!({"dispatched":"navigate","target_url":url,"locator_kind":"snapshot","effect_verified":false})));
    assert_eq!(
        rx.try_recv().unwrap().unwrap()["data"]["refresh_required"],
        true
    );
    assert!(!b.outbound_bound(1, &t, 4));
}

#[test]
fn external_confirmation_is_distinct_from_dispatched_result_even_for_navigation() {
    for event in [
        "refuse",
        "switch",
        "matched_url_before_consent",
        "forged_receipt",
    ] {
        let (mut b, t) = panel();
        share(&mut b, &t);
        let (req, rx) = request(&mut b, &t, "get_interactive_snapshot", json!({"tabId":4}));
        let call = execute(&mut b, &req);
        b.handle(1,&receipt(&call,json!({"snapshot_id":Uuid::new_v4().to_string(),"expires_in_ms":30000,"complete":true,"rows":[
            {"id":1,"role":"link","label":"Next","state":"ready","can_click":true,"can_type":false,"ambiguous":false,"exact_label":true}
        ]})));
        assert_eq!(rx.try_recv().unwrap().unwrap()["data"]["complete"], true);
        let url = "https://ex.test/next";
        let ((events, rx), decision) = b
            .outbound_start(
                1,
                &t,
                "Codex",
                "navigate",
                json!({"tabId":4,"text":"Next","url":url}),
            )
            .unwrap();
        let req = &events[0].1;
        assert!(decision.get().is_none());
        match event {
            "refuse" => {
                let mut msg = approve(req);
                msg["approved"] = json!(false);
                b.handle(1, &msg);
                assert_eq!(decision.get(), Some(&super::super::Decision::Denied));
                assert_eq!(rx.try_recv().unwrap().unwrap()["error_code"], "user_denied");
            }
            "forged_receipt" => {
                let call = execute(&mut b, req);
                b.commit_prepared_frame(call["tool_call_id"].as_str().unwrap())
                    .unwrap();
                let mut msg = receipt(&call, Value::Null);
                msg["result"] = json!({"success":false,"error_code":"user_denied"});
                b.handle(1, &msg);
                assert_eq!(decision.get(), Some(&super::super::Decision::Dispatched));
                assert!(rx.try_recv().unwrap().is_err());
            }
            _ => {
                b.handle(1,&json!({"type":"tab.navigated","tabId":4,"url":url,"outbound_only":event=="switch"}));
                assert!(b.handle(1, &approve(req)).is_empty());
                assert!(decision.get().is_none());
                assert!(rx.try_recv().unwrap().is_err());
            }
        }
    }
}
