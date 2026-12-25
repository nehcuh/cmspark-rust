mod article;
#[path = "site/tests.rs"]
mod counter;
mod download;
mod outbound;
mod picture;
mod task_window;
mod wait;
use super::*;
use async_channel::Receiver;
use uuid::Uuid;

type ResultRx = Receiver<Result<Value, String>>;

fn fixture() -> Browser {
    let mut browser = Browser::new();
    for (id, surface) in [(1, "panel"), (2, "panel"), (3, "summoner"), (4, "tray")] {
        browser.connect(id, surface, &format!("id-{id}"));
    }
    browser
}

fn reply(b: &mut Browser, peer: u64, msg: Value) -> Value {
    b.handle(peer, &msg).pop().unwrap().1
}

fn prepare(b: &mut Browser, thread: &str, name: &str, args: Value) -> (Value, ResultRx) {
    let (events, rx) = b.dispatch(1, thread, name, args).unwrap();
    assert_eq!(events.len(), 1);
    let (peer, request) = &events[0];
    assert_eq!(*peer, 1);
    assert_eq!(request["type"], "security.confirmation.request");
    assert_eq!(request["thread_id"], thread);
    assert_eq!(request["worker_id"], thread);
    assert_eq!(request["auto_confirm_eligible"], false);
    assert_eq!(request["tool_name"], name);
    assert_eq!(request["nonce_challenge"].as_str().unwrap().len(), 6);
    (request.clone(), rx)
}

fn approve(req: &Value) -> Value {
    json!({"type":"security.confirmation.response","confirmation_id":req["confirmation_id"],
        "approved":true,"nonce_response":req["nonce_challenge"]})
}

fn execute(b: &mut Browser, req: &Value) -> Value {
    let events = b.handle(1, &approve(req));
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].1["type"], "security.confirmation.resolved");
    assert_eq!(events[0].1["approved"], true);
    assert_eq!(events[1].0, 1);
    let call = &events[1].1;
    assert_eq!(call["type"], "tool.execute");
    assert_ne!(call["tool_call_id"], req["confirmation_id"]);
    call.clone()
}

fn scroll_receipt(call: &Value, data: Value) -> Value {
    json!({"type":"tool.result","tool_call_id":call["tool_call_id"],"result":{"success":true,"dispatched":true,"data":data}})
}

fn receipt(call: &Value, data: Value) -> Value {
    json!({"type":"tool.result","tool_call_id":call["tool_call_id"],"result":{"success":true,"data":data}})
}

fn list(b: &mut Browser, thread: &str) {
    let (req, rx) = prepare(b, thread, "list_tabs", json!({}));
    let call = execute(b, &req);
    let msg = receipt(
        &call,
        json!([
            {"id":1,"url":"file:///secret","title":"secret"},
            {"id":2,"url":"chrome://settings","title":"Chrome"},
            {"id":3,"url":"https://user:secret@ex.test","title":"secret"},
            {"id":4,"navigation_key":"d".repeat(64),"url":"https://ex.test/p?secret#secret","title":"https://ex.test/?secret","junk":"secret"}
        ]),
    );
    assert!(b.handle(1, &msg).is_empty());
    let v = rx.try_recv().unwrap().unwrap();
    assert_eq!(
        v["data"],
        json!([{"id":4,"origin":"https://ex.test","title":"","active":false}])
    );
}

fn snapshot(b: &mut Browser, complete: bool, ambiguous: bool) -> (Value, Value) {
    let (req, rx) = prepare(b, "a", "get_interactive_snapshot", json!({"tabId":4}));
    let call = execute(b, &req);
    let scope = &call["locator_scope"];
    assert_eq!(scope["thread_id"], "a");
    assert_eq!(scope["scope_id"].as_str().unwrap().len(), 64);
    let id = Uuid::new_v4().to_string();
    let msg = receipt(
        &call,
        json!({"snapshot_id":id,"expires_in_ms":30000,
        "complete":complete, "rows":[{"id":1,"role":"button","label":"确定","state":"ready",
        "can_click":true,"can_type":false,"ambiguous":ambiguous},
        {"id":2,"role":"textbox","label":"搜索","state":"empty",
        "can_click":true,"can_type":true,"ambiguous":false}],"table":"dropped"}),
    );
    b.handle(1, &msg);
    assert!(
        !rx.try_recv()
            .unwrap()
            .unwrap()
            .to_string()
            .contains("dropped")
    );
    (
        json!({"tabId":4,"snapshot_id":id,"element_id":1}),
        scope.clone(),
    )
}

#[test]
fn registry_controls_composition_sibling_broadcast_and_disconnect() {
    let mut b = fixture();
    let claim = |id: &str, rev: u64| {
        json!({"type":"composer.lease.claim","thread_id":id,
        "holder":"overlay","rev":rev,"__cmspark_surface":"summoner"})
    };
    assert_eq!(
        reply(&mut b, 1, claim("a", 0))["error_code"],
        "LEASE_HOLDER_SURFACE_MISMATCH"
    );
    assert_eq!(reply(&mut b, 3, claim("a", 0))["rev"], 1);
    assert_eq!(
        b.gate(1, "a").unwrap_err()["data"]["error_code"],
        "OVERLAY_STANDBY"
    );
    assert!(b.gate(3, "a").is_ok());
    assert_eq!(
        reply(&mut b, 3, claim("a", 0))["error_code"],
        "LEASE_REV_MISMATCH"
    );
    b.connect(5, "summoner", "different");
    assert!(b.gate(5, "a").is_err());
    assert_eq!(
        reply(&mut b, 5, json!({"type":"composer.lease.release_overlay"}))["error_code"],
        "OVERLAY_THREAD_MISMATCH"
    );
    let changes = b.handle(3, &claim("b", 0));
    assert!(changes.iter().any(|(peer, m)| *peer == 1
        && m["thread_id"] == "a"
        && m["holder"] == "panel"
        && m["rev"] == 2));
    assert_eq!(
        changes.last().unwrap().1["released_siblings"][0]["thread_id"],
        "a"
    );
    assert!(b.gate(1, "a").is_ok());
    b.connect(6, "summoner", "id-3");
    assert!(b.disconnect(3).is_empty());
    assert!(b.gate(6, "b").is_ok());
    assert_eq!(b.disconnect(6)[0].1["holder"], "panel");
    assert_eq!(
        reply(
            &mut b,
            1,
            json!({"type":"composer.lease.get","thread_id":"b"})
        )["rev"],
        2
    );
    assert_eq!(
        reply(
            &mut b,
            1,
            json!({"type":"composer.lease.release","thread_id":"b","rev":2})
        )["rev"],
        3
    );
}

#[test]
fn no_browser_authority_from_raw_frames_unverified_surfaces_or_unlisted_tabs() {
    let mut b = fixture();
    b.connect(8, "extension", "invalid");
    for peer in [3, 4, 7, 8] {
        assert!(b.dispatch(peer, "a", "list_tabs", json!({})).is_err());
    }
    let mut names = tools()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(
        names,
        [
            "activate_link",
            "analyze_image",
            "browser_download",
            "click",
            "close_tab",
            "create_tab",
            "dblclick",
            "downloads_find",
            "drag_and_drop",
            "fill_form",
            "get_element_info",
            "get_interactive_snapshot",
            "get_page_text",
            "get_visible_page_structure",
            "hover",
            "list_tabs",
            "navigate",
            "press_key",
            "screenshot",
            "scroll",
            "scroll_to",
            "select_option",
            "type",
            "wait_for"
        ]
    );
    for schema in tools() {
        let name = schema["function"]["name"].as_str().unwrap();
        assert_eq!(
            schema["function"]["parameters"]["additionalProperties"],
            false
        );
        if name != "list_tabs" {
            assert!(b.dispatch(1, "a", name, json!({"tabId":4})).is_err());
        }
    }
    assert!(
        b.handle(1, &json!({"type":"tool.execute","tool_name":"evaluate"}))
            .is_empty()
    );
    assert!(
        b.dispatch(1, "a", "list_tabs", json!({"anything":true}))
            .is_err()
    );
    list(&mut b, "a");
    for name in [
        "evaluate",
        "navigate",
        "close_tab",
        "browser_download",
        "get_page_html",
        "upload_file",
    ] {
        assert!(b.dispatch(1, "a", name, json!({"tabId":4})).is_err());
    }
    for id in [0, 1, 2, 3, 5] {
        assert!(
            b.dispatch(1, "a", "get_page_text", json!({"tabId":id}))
                .is_err()
        );
    }
    for (peer, thread) in [(2, "a"), (1, "b")] {
        assert!(
            b.dispatch(peer, thread, "get_page_text", json!({"tabId":4}))
                .is_err()
        );
    }
}

#[test]
fn explicit_stop_resolves_even_if_the_worker_immediately_observes_cancellation() {
    let mut b = fixture();
    let (req, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
    let stop = json!({"type":"security.confirmation.response",
        "confirmation_id":req["confirmation_id"], "approved":false,"stop_thread":true});
    assert_eq!(b.stop_target(1, &stop), Some("a"));
    // The route first sets the worker cancellation token. If the worker
    // observes it before the UI acknowledges the click, its receiver closes.
    drop(rx);
    assert_eq!(
        b.handle(1, &stop),
        vec![(
            1,
            json!({"type":"security.confirmation.resolved",
            "confirmation_id":req["confirmation_id"],"approved":false})
        )]
    );
    assert!(b.handle(1, &stop).is_empty());
    assert!(b.tick().is_empty());
}

#[test]
fn response_bound_to_peer_phase_live_receiver_and_server_thread() {
    let mut b = fixture();
    let (req, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
    let mut stop = approve(&req);
    stop["stop_thread"] = json!(true);
    stop["stop_thread_id"] = json!("someone-else");
    assert_eq!(b.stop_target(2, &stop), None);
    assert_eq!(b.stop_target(1, &stop), Some("a"));
    assert!(b.handle(2, &stop).is_empty());
    assert!(
        b.handle(
            1,
            &json!({"type":"tool.result","tool_call_id":req["confirmation_id"]})
        )
        .is_empty()
    );
    assert_eq!(reply(&mut b, 1, stop.clone())["approved"], false);
    assert!(rx.try_recv().unwrap().is_err());
    assert_eq!(b.stop_target(1, &stop), None);
    assert!(b.handle(1, &approve(&req)).is_empty());
    for key in ["approved", "nonce_response", "stop_thread"] {
        let (req, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
        let mut bad = approve(&req);
        bad[key] = json!("false");
        assert_eq!(reply(&mut b, 1, bad)["approved"], false);
        assert!(rx.try_recv().unwrap().is_err());
    }
    let (req, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
    let denied = json!({"type":"security.confirmation.response","confirmation_id":req["confirmation_id"],"approved":false,"stop_thread":false});
    assert_eq!(reply(&mut b, 1, denied)["approved"], false);
    assert_eq!(
        rx.try_recv().unwrap().unwrap(),
        json!({
            "success": false,
            "error_code": "user_denied",
            "proven_not_dispatched": true,
            "dispatched": false,
        })
    );
    assert!(b.handle(1, &approve(&req)).is_empty());
    let (req, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
    drop(rx);
    assert_eq!(
        reply(&mut b, 1, approve(&req))["type"],
        "security.confirmation.expired"
    );
    let (req, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
    let call = execute(&mut b, &req);
    let ok = receipt(&call, json!([]));
    assert!(b.handle(1, &approve(&req)).is_empty());
    assert!(b.handle(2, &ok).is_empty());
    assert!(rx.try_recv().is_err());
    assert!(b.handle(1, &ok).is_empty());
    assert_eq!(rx.try_recv().unwrap().unwrap()["success"], true);
    assert!(b.handle(1, &ok).is_empty());
    assert!(rx.try_recv().is_err());
}

#[test]
fn snapshot_uses_the_original_scope_and_labels_exactly_once() {
    let mut b = fixture();
    list(&mut b, "a");
    for (complete, ambiguous) in [(false, false), (true, true)] {
        let (args, _) = snapshot(&mut b, complete, ambiguous);
        assert!(b.dispatch(1, "a", "click", args).is_err());
    }
    let (args, _scope) = snapshot(&mut b, true, false);
    for (key, v) in [
        ("selector", json!("#x")),
        ("element_id", json!(0)),
        ("snapshot_id", json!("replay")),
        ("text", json!("x")),
    ] {
        let mut bad = args.clone();
        bad[key] = v;
        assert!(b.dispatch(1, "a", "click", bad).is_err());
    }
    // R49-P0-03: Unknown/foreign key `"secret"` on `click` MUST fail closed BEFORE projection!
    {
        let (req_bad, rx_bad) = prepare(&mut b, "a", "click", args.clone());
        let call_bad = execute(&mut b, &req_bad);
        b.handle(
            1,
            &receipt(
                &call_bad,
                json!({"dispatched":"click","clicked":true,"locator_kind":"snapshot","secret":"drop"}),
            ),
        );
        assert!(
            rx_bad.try_recv().unwrap().is_err(),
            "R49-P0-03: unknown key `secret` on click receipt MUST fail closed"
        );
    }
    let (args, scope) = snapshot(&mut b, true, false);
    let (req, rx) = prepare(&mut b, "a", "click", args.clone());
    assert!(req["full_preview"].as_str().unwrap().contains("确定"));
    let call = execute(&mut b, &req);
    assert_eq!(call["locator_scope"], scope);
    b.handle(
        1,
        &receipt(
            &call,
            json!({"dispatched":"click","clicked":true,"locator_kind":"snapshot","tabId":4}),
        ),
    );
    assert_eq!(
        rx.try_recv().unwrap().unwrap()["data"],
        json!({"clicked":true,"locator_kind":"snapshot"})
    );
    assert!(b.dispatch(1, "a", "click", args).is_err());

    let (mut args, scope) = snapshot(&mut b, true, false);
    args["value"] = json!("x");
    assert!(b.dispatch(1, "a", "type", args.clone()).is_err());
    args["element_id"] = json!(2);
    for s in ["\u{202e}", "a\nb", &"x".repeat(257)] {
        args["value"] = json!(s);
        assert!(b.dispatch(1, "a", "type", args.clone()).is_err());
    }
    args["value"] = json!("查询");
    let (req, rx) = prepare(&mut b, "a", "type", args);
    assert!(req["full_preview"].as_str().unwrap().contains("查询"));
    let call = execute(&mut b, &req);
    assert_eq!(call["locator_scope"], scope);
    b.handle(
        1,
        &receipt(
            &call,
            json!({"dispatched":"type","typed":true,"locator_kind":"snapshot","chars":2}),
        ),
    );
    assert_eq!(rx.try_recv().unwrap().unwrap()["data"]["typed"], true);
}

#[test]
fn exact_label_resolves_only_one_current_confirmed_control_and_never_leaves_rust() {
    let mut b = fixture();
    list(&mut b, "a");
    let args = json!({"tabId":4,"text":"确定","exact":true});
    assert!(b.dispatch(1, "a", "click", args.clone()).is_err());
    // A pre-upgrade producer cannot prove whether the displayed label was clipped.
    snapshot(&mut b, true, false);
    assert!(b.dispatch(1, "a", "click", args.clone()).is_err());

    let observe = |b: &mut Browser, complete: bool, ambiguous: bool, label: &str, ttl: u32| {
        let (prompt, rx) = prepare(b, "a", "get_interactive_snapshot", json!({"tabId":4}));
        let call = execute(b, &prompt);
        let id = Uuid::new_v4().to_string();
        let rows = json!([
            {"id":1,"role":"button","label":"确定","state":"ready","can_click":true,"can_type":false,"ambiguous":ambiguous,"exact_label":true},
            {"id":2,"role":"textbox","label":label,"state":"empty","can_click":true,"can_type":true,"ambiguous":false,"exact_label":true},
            {"id":3,"role":"link","label":"下一页","state":"ready","can_click":true,"can_type":false,"ambiguous":false,"exact_label":true},
            {"id":4,"role":"button","label":"Clipped","state":"ready","can_click":true,"can_type":false,"ambiguous":false,"exact_label":false}
        ]);
        b.handle(
            1,
            &receipt(
                &call,
                json!({"snapshot_id":id,"expires_in_ms":ttl,"complete":complete,"rows":rows}),
            ),
        );
        assert_eq!(rx.try_recv().unwrap().unwrap()["data"]["rows"], rows);
        (id, call["locator_scope"].clone())
    };
    for (complete, ambiguous, other) in [
        (false, false, "搜索"),
        (true, true, "搜索"),
        (true, false, "确定"),
    ] {
        observe(&mut b, complete, ambiguous, other, 30_000);
        assert!(b.dispatch(1, "a", "click", args.clone()).is_err());
    }
    let (id, scope) = observe(&mut b, true, false, "搜索", 30_000);
    assert!(b.dispatch(2, "a", "click", args.clone()).is_err());
    assert!(b.dispatch(1, "b", "click", args.clone()).is_err());
    for text in [
        "",
        "确",
        " 确定",
        "确定 ",
        "确定\u{202e}",
        "Clipped",
        "下一页",
    ] {
        assert!(
            b.dispatch(1, "a", "click", json!({"tabId":4,"text":text}))
                .is_err()
        );
    }
    for (key, bad) in [
        ("tabId", json!(3)),
        ("snapshot_id", json!(id)),
        ("element_id", json!(1)),
        ("exact", json!(false)),
        ("exact", Value::Null),
        ("selector", json!("button")),
        ("other", json!(true)),
    ] {
        let mut mixed = args.clone();
        mixed[key] = bad;
        assert!(b.dispatch(1, "a", "click", mixed).is_err(), "{key}");
    }
    let (prompt, rx) = prepare(&mut b, "a", "click", args.clone());
    assert!(
        prompt["full_preview"]
            .as_str()
            .unwrap()
            .contains("#1 (button)")
    );
    let call = execute(&mut b, &prompt);
    assert_eq!(
        call["params"],
        json!({"tabId":4,"element_id":1,"snapshot_id":id})
    );
    assert_eq!(call["locator_scope"], scope);
    b.handle(
        1,
        &receipt(
            &call,
            json!({"dispatched":"click","clicked":true,"locator_kind":"snapshot"}),
        ),
    );
    assert_eq!(rx.try_recv().unwrap().unwrap()["data"]["clicked"], true);
    assert!(b.dispatch(1, "a", "click", args.clone()).is_err());
    observe(&mut b, true, false, "搜索", 1);
    std::thread::sleep(std::time::Duration::from_millis(2));
    assert!(b.dispatch(1, "a", "click", args).is_err());
}

#[test]
fn form_and_drag_labels_must_resolve_together_in_one_complete_snapshot() {
    let mut b = fixture();
    list(&mut b, "a");
    let observe = |b: &mut Browser| {
        let (prompt, rx) = prepare(b, "a", "get_interactive_snapshot", json!({"tabId":4}));
        let call = execute(b, &prompt);
        let id = Uuid::new_v4().to_string();
        let rows:Vec<_>=["作者","城市","甲","乙"].into_iter().enumerate()
            .map(|(n,label)|json!({"id":n+1,"label":label,"exact_label":true,"role":if n<2{"textbox"}else{"button"},
                "state":if n<2{"empty"}else{"ready"},"can_click":true,"can_type":n<2,"ambiguous":false})).collect();
        b.handle(
            1,
            &receipt(
                &call,
                json!({"snapshot_id":id,"expires_in_ms":30_000,"complete":true,"rows":rows}),
            ),
        );
        assert!(rx.try_recv().unwrap().is_ok());
        id
    };
    let id = observe(&mut b);
    let first = json!({"text":"作者","value":"草稿","clear_first":true});
    for other in [
        first.clone(),
        json!({"text":"城市","value":"杭州","clear_first":false}),
        json!({"text":"城市","value":"杭州","selector":"input"}),
        json!({"text":"乙","value":"杭州"}),
        json!({"element_id":2,"value":"杭州"}),
        json!({"text":"城市","element_id":2,"value":"杭州"}),
    ] {
        assert!(
            b.dispatch(
                1,
                "a",
                "fill_form",
                json!({"tabId":4,"fields":[first,other]})
            )
            .is_err()
        );
    }
    let args = json!({"tabId":4,"fields":[first,{"text":"城市","value":"杭州"}]});
    let mut mixed = args.clone();
    mixed["snapshot_id"] = json!(id);
    assert!(b.dispatch(1, "a", "fill_form", mixed).is_err());
    let (prompt, rx) = prepare(&mut b, "a", "fill_form", args);
    assert!(prompt["full_preview"].as_str().unwrap().contains("杭州"));
    let call = execute(&mut b, &prompt);
    assert_eq!(
        call["params"],
        json!({"tabId":4,"snapshot_id":id,
        "fields":[{"element_id":1,"value":"草稿"},{"element_id":2,"value":"杭州"}]})
    );
    b.handle(
        1,
        &receipt(
            &call,
            json!({"dispatched":"fill_form","filled":2,"locator_kind":"snapshot","effect_verified":false}),
        ),
    );
    assert!(rx.try_recv().unwrap().is_ok());

    let drag = json!({"tabId":4,"from_text":"甲","to_text":"乙","exact":true});
    assert!(b.dispatch(1, "a", "drag_and_drop", drag.clone()).is_err());
    let id = observe(&mut b);
    for (key, extra) in [
        ("to_text", json!("甲")),
        ("exact", json!(false)),
        ("to_selector", json!("button")),
        ("to_element_id", json!(4)),
        ("element_id", json!(3)),
        ("snapshot_id", json!(id)),
    ] {
        let mut mixed = drag.clone();
        mixed[key] = extra;
        assert!(b.dispatch(1, "a", "drag_and_drop", mixed).is_err());
    }
    let (prompt, _rx) = prepare(&mut b, "a", "drag_and_drop", drag);
    assert_eq!(
        execute(&mut b, &prompt)["params"],
        json!({"tabId":4,"snapshot_id":id,"element_id":3,"to_element_id":4})
    );
}

#[test]
fn tab_reservation_force_release_drain_and_late_reply_are_isolated() {
    let mut b = fixture();
    list(&mut b, "a");
    list(&mut b, "b");
    let action =
        |b: &mut Browser, thread: &str| b.dispatch(1, thread, "get_page_text", json!({"tabId":4}));
    let release = json!({"type":"tab.force_release","tab_id":4});
    let fleet = json!({"type":"fleet.status"});
    let (req, rx) = prepare(&mut b, "a", "get_page_text", json!({"tabId":4}));
    assert!(action(&mut b, "b").is_err());
    assert_eq!(
        reply(&mut b, 1, fleet.clone())["locks"][0]["state"],
        "SOFT_RESERVED"
    );
    assert_eq!(reply(&mut b, 2, release.clone())["rejected_pending"], 0);
    let call = execute(&mut b, &req);
    assert_eq!(
        reply(&mut b, 1, fleet.clone())["locks"][0]["state"],
        "HARD_HELD"
    );
    let released = reply(&mut b, 1, release);
    assert_eq!(released["rejected_pending"], 1);
    assert_eq!(released["fleet"]["locks"][0]["state"], "FORCE_RELEASING");
    assert!(rx.try_recv().unwrap().is_err());
    list(&mut b, "b");
    assert!(action(&mut b, "b").is_err());
    b.handle(2, &receipt(&call, json!({})));
    assert!(action(&mut b, "b").is_err());
    b.handle(1, &receipt(&call, json!({})));
    assert_eq!(reply(&mut b, 1, fleet)["lock_count"], 0);
    let (_, rx) = action(&mut b, "b").unwrap();
    b.handle(1, &receipt(&call, json!({})));
    assert!(rx.try_recv().is_err());
    assert_eq!(b.stop("b")[0].1["type"], "security.confirmation.expired");
    assert!(rx.try_recv().unwrap().is_err());
    assert!(action(&mut b, "b").is_err());
}

#[test]
fn navigation_disconnect_and_lease_transfer_revoke_even_before_confirmation() {
    for trigger in ["navigation", "disconnect", "transfer"] {
        let mut b = fixture();
        list(&mut b, "a");
        let (req, rx) = prepare(&mut b, "a", "get_page_text", json!({"tabId":4}));
        match trigger {
            "navigation" => {
                b.handle(1, &json!({"type":"tab.navigated","tabId":4}));
            }
            "disconnect" => {
                b.disconnect(1);
                b.connect(1, "panel", "new-instance");
            }
            _ => {
                b.handle(3,&json!({"type":"composer.lease.claim","thread_id":"a","holder":"overlay","rev":0}));
                b.handle(1, &json!({"type":"composer.lease.release_overlay"}));
            }
        }
        assert!(rx.try_recv().unwrap().is_err());
        assert!(b.handle(1, &approve(&req)).is_empty());
        assert!(
            b.dispatch(1, "a", "get_page_text", json!({"tabId":4}))
                .is_err()
        );
    }
}

#[test]
fn changed_target_or_malformed_ack_never_reaches_the_model() {
    let mut b = fixture();
    list(&mut b, "a");
    for (origin, key, valid) in [
        ("https://evil.test", "d", false),
        ("https://ex.test", "b", false),
        ("https://ex.test", "d", true),
    ] {
        let (req, rx) = prepare(&mut b, "a", "get_page_text", json!({"tabId":4}));
        let call = execute(&mut b, &req);
        b.handle(
            1,
            &receipt(
                &call,
                json!({"text":"中".repeat(10000),
            "provenance":{"capture_status":"eligible","frame":"top","scope":{"kind":"document"},
                "target":{"tab_id":4,"origin":origin,"path":"/p","navigation_key":key.repeat(64),"secret":true}}}),
            ),
        );
        let result = rx.try_recv().unwrap();
        if valid {
            let data = result.unwrap();
            assert_eq!(data["data"]["truncated"], true);
            assert_eq!(data["data"]["text"].as_str().unwrap().len(), 24576);
            assert!(!data.to_string().contains("secret"));
        } else {
            assert!(result.is_err());
        }
    }
    let (req, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
    let call = execute(&mut b, &req);
    let mut bad = receipt(&call, json!([]));
    bad["error"] = json!({"message":"secret"});
    b.handle(1, &bad);
    assert!(!rx.try_recv().unwrap().unwrap_err().contains("secret"));
}

/// Run after nvm use via cargo test --locked --features standalone --bin
/// cmspark-native -- --ignored --exact host::browser::tests::two_ws_clients
#[test]
#[ignore = "run npm test in desktop/tests/integration with the optional extension test clients"]
fn two_ws_clients() {
    use crate::{
        Event,
        host::wire::{Server, Update},
    };
    use std::{
        io::Write,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    #[cfg(unix)]
    let dir = {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    };
    #[cfg(not(unix))]
    let dir = tempfile::tempdir().unwrap();
    // Keep the event queue larger than the per-socket wire budget, so this
    // exercises actual read backpressure and not the channel's capacity.
    const EXTRA_FRAMES: usize = 63;
    let (tx, rx) = async_channel::bounded(128);
    let extension = "abcdefghijklmnopabcdefghijklmnop";
    let server = Server::start(dir.path(), 0, extension, tx).unwrap();
    let fixtures = std::env::var_os("CMSPARK_COMPAT_FIXTURES")
        .expect("run npm test in desktop/tests/integration");
    let mut node = Command::new(std::env::var_os("CMSPARK_FIXTURE_NODE").unwrap())
        .arg(std::path::PathBuf::from(fixtures).join("host-browser.mjs"))
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .envs(
            [
                "HOME",
                "TMPDIR",
                "TEMP",
                "TMP",
                "APPDATA",
                "LOCALAPPDATA",
                "USERPROFILE",
            ]
            .map(|k| (k, dir.path())),
        )
        .env(
            "SystemRoot",
            std::env::var_os("SystemRoot").unwrap_or_default(),
        )
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let input = json!({"id":extension,"key":server.pairing_key(),"port":server.port()});
    node.stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();

    let mut b = Browser::new();
    let mut task: Option<(u64, ResultRx)> = None;
    let start = Instant::now();
    loop {
        if let Some(status) = node.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if start.elapsed() > Duration::from_secs(25) {
            let _ = node.kill();
            let _ = node.wait();
            panic!("extension client fixture timed out")
        }
        let mut events = b.tick();
        match rx.try_recv() {
            Ok(Event::Host(Update::Connect {
                peer,
                surface,
                client_instance_id,
            })) => b.connect(peer, surface, &client_instance_id),
            Ok(Event::Host(Update::Disconnect(peer))) => events.extend(b.disconnect(peer)),
            Ok(Event::Host(Update::Frame(peer, m, _credit))) if server.active(peer) => {
                // Only this test runner simulates the model's decisions.
                match m["type"].as_str() {
                    Some("fixture.pause") => {
                        // The pause frame itself owns one of the 64 credits.
                        // Fill all others before a >256 KiB receipt arrives.
                        assert!(
                            server
                                .send(peer, json!({"type":"fixture.paused","slots":EXTRA_FRAMES}))
                        );
                        let since = Instant::now();
                        while rx.len() < EXTRA_FRAMES && since.elapsed() < Duration::from_secs(2) {
                            std::thread::sleep(Duration::from_millis(3));
                        }
                        std::thread::sleep(Duration::from_millis(120));
                        assert_eq!(
                            rx.len(),
                            EXTRA_FRAMES,
                            "the large receipt must remain behind backpressure"
                        );
                    }
                    Some(kind) if kind.starts_with("fixture.") => {
                        assert!(task.is_none());
                        let (name, args) = match kind {
                            "fixture.list" => ("list_tabs", json!({})),
                            "fixture.read" => ("get_page_text", json!({"tabId":4})),
                            "fixture.wait" => ("wait_for", json!({"tabId":4})),
                            "fixture.scroll" => ("scroll", json!({"tabId":4,"deltaY":420})),
                            "fixture.key" => ("press_key", json!({"tabId":4,"key":"PageDown"})),
                            "fixture.create" => ("create_tab", json!({"url":"https://ex.test/"})),
                            "fixture.close" => ("close_tab", json!({"tabId":5})),
                            _ => panic!("unexpected fixture decision"),
                        };
                        match b.dispatch(peer, "a", name, args) {
                            Ok((frames, answer)) => {
                                events.extend(frames);
                                task = Some((peer, answer));
                            }
                            Err(_) => events.push((peer, json!({"type":"fixture.blocked"}))),
                        }
                    }
                    _ => events.extend(b.handle(peer, &m)),
                }
            }
            _ => std::thread::sleep(Duration::from_millis(3)),
        }
        if let Some((peer, answer)) = &task
            && let Ok(result) = answer.try_recv()
        {
            events.push((*peer, json!({"type":"fixture.answer","value":result.ok()})));
            task = None;
        }
        for (peer, msg) in events {
            assert!(server.send(peer, msg));
        }
    }
}

#[test]
fn pending_lists_drop_navigated_titles_and_grants_but_keep_other_tabs() {
    for event in [
        json!({"type":"tab.navigated","tabId":4,"url":"https://new.test"}),
        json!({"type":"tab.force_release","tab_id":4}),
    ] {
        let mut b = fixture();
        let (req, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
        let call = execute(&mut b, &req);
        b.handle(1, &event);
        b.handle(2, &json!({"type":"tab.navigated","tabId":6}));
        b.handle(
            1,
            &receipt(
                &call,
                json!([
                    {"id":4,"title":"stale","url":"https://ex.test/stale"},
                    {"id":6,"title":"stale","url":"https://another.test/stale"},
                    {"id":5,"navigation_key":"a".repeat(64),"title":"fresh","url":"https://ex.test/current"}
                ]),
            ),
        );
        let result = rx.try_recv().unwrap().unwrap();
        assert!(!result.to_string().contains("stale"));
        assert_eq!(result["data"].as_array().unwrap().len(), 1);
        assert_eq!(result["data"][0]["id"], 5);
        assert!(
            b.dispatch(1, "a", "get_page_text", json!({"tabId":4}))
                .is_err()
        );
        assert!(
            b.dispatch(1, "a", "get_page_text", json!({"tabId":5}))
                .is_ok()
        );
    }
    let mut b = fixture();
    let (req, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
    let call = execute(&mut b, &req);
    for tab in 1..=128 {
        b.handle(1, &json!({"type":"tab.navigated","tabId":tab}));
    }
    assert!(rx.try_recv().unwrap().is_err());
    assert!(!b.busy());
    assert!(b.handle(1, &receipt(&call, json!([]))).is_empty());
}

#[test]
fn page_controls_reject_unlisted_sites_overrides_and_unverifiable_receipts() {
    let mut b = fixture();
    list(&mut b, "a");
    for (name, args) in [
        ("wait_for", json!({"tabId":4,"selector":"#private"})),
        ("wait_for", json!({"tabId":4,"timeout":60000})),
        ("press_key", json!({"tabId":4,"key":"Enter"})),
        ("press_key", json!({"tabId":4,"key":"PageUp","modifiers":1})),
        ("press_key", json!({"tabId":99,"key":"PageUp"})),
        ("scroll", json!({"tabId":4,"deltaY":0})),
        ("scroll", json!({"tabId":4,"deltaY":1.5})),
        ("scroll", json!({"tabId":4,"deltaY":-1201})),
        ("scroll", json!({"tabId":4,"deltaY":1201})),
        ("scroll", json!({"tabId":4,"deltaY":100,"x":1})),
        (
            "create_tab",
            json!({"url":"https://ex.test/","active":true}),
        ),
        ("close_tab", json!({"tabId":4,"__task_tab_cleanup":{}})),
    ] {
        assert!(b.dispatch(1, "a", name, args).is_err());
    }
    for url in [
        "http://ex.test/",
        "https://ex.test",
        "https://ex.test/p",
        "https://ex.test/?secret",
        "https://ex.test/#",
        "https://evil.test/",
        "https://ex.test@evil.test/",
        "https://ex.test.evil.test/",
        "https://ex.test:444/",
    ] {
        assert!(
            b.dispatch(1, "a", "create_tab", json!({"url":url}))
                .is_err()
        );
    }
    assert!(!b.busy());
    let (old, _) = snapshot(&mut b, true, false);
    for (name, args, expected, bad) in [
        (
            "wait_for",
            json!({"tabId":4}),
            json!({"tabId":4,"network_idle":true,"timeout":5000,"settle_ms":400}),
            json!({"mode":"selector","settle_ms":400}),
        ),
        (
            "press_key",
            json!({"tabId":4,"key":"PageUp"}),
            json!({"tabId":4,"key":"PageUp","code":"PageUp"}),
            json!({"key":"Enter"}),
        ),
        (
            "scroll",
            json!({"tabId":4,"deltaY":-1200}),
            json!({"tabId":4,"deltaY":-1200}),
            json!({"moved":true,"deltaRequested":1200}),
        ),
    ] {
        let (prompt, rx) = prepare(&mut b, "a", name, args);
        let call = execute(&mut b, &prompt);
        assert_eq!(call["params"], expected);
        b.handle(1, &receipt(&call, bad));
        assert!(rx.try_recv().unwrap().is_err());
    }
    assert!(b.dispatch(1, "a", "click", old).is_err());
}

fn created(id: u64) -> Value {
    json!({"id":id,"url":"https://ex.test/","title":"private","dispatched":"create_tab","task_tab":{
        "token":Uuid::new_v4().to_string(),"target":{"kind":"browser","tab_id":id,
        "url":"https://ex.test/","origin":"https://ex.test","path":"/","navigation_key":"a".repeat(64)}}})
}

#[test]
fn creation_requires_a_fresh_exact_task_claim_without_redirect_or_revocation() {
    let mut b = fixture();
    list(&mut b, "a");
    for case in [
        "missing",
        "origin",
        "redirect",
        "id",
        "reuse",
        "token",
        "fingerprint",
        "navigated",
        "revoked",
    ] {
        let (req, rx) = prepare(&mut b, "a", "create_tab", json!({"url":"https://ex.test/"}));
        let call = execute(&mut b, &req);
        let mut data = created(5);
        match case {
            "missing" => data["task_tab"] = Value::Null,
            "origin" => data["task_tab"]["target"]["origin"] = json!("https://evil.test"),
            "redirect" => data["url"] = json!("https://ex.test/?other"),
            "id" => data["task_tab"]["target"]["tab_id"] = json!(6),
            "reuse" => data = created(4),
            "token" => data["task_tab"]["token"] = json!("model-supplied-token"),
            "fingerprint" => data["task_tab"]["target"]["navigation_key"] = json!("g".repeat(64)),
            "navigated" => {
                b.handle(
                    1,
                    &json!({"type":"tab.navigated","tabId":5,"url":"https://evil.test/"}),
                );
                b.handle(
                    1,
                    &json!({"type":"tab.navigated","tabId":5,"url":"https://ex.test/"}),
                );
            }
            "revoked" => {
                b.handle(1, &json!({"type":"tab.force_release","tab_id":5}));
            }
            _ => unreachable!(),
        }
        b.handle(1, &receipt(&call, data));
        assert!(rx.try_recv().unwrap().is_err(), "{case}");
        assert!(
            b.dispatch(1, "a", "get_page_text", json!({"tabId":5}))
                .is_err()
        );
        assert!(b.dispatch(1, "a", "close_tab", json!({"tabId":4})).is_err());
    }
}

#[test]
fn cleanup_token_is_private_consumed_once_and_bound_to_the_creating_task() {
    let mut b = fixture();
    list(&mut b, "a");
    let (req, rx) = prepare(&mut b, "a", "create_tab", json!({"url":"https://ex.test/"}));
    assert_eq!(req["tab_id"], 4);
    let call = execute(&mut b, &req);
    assert_eq!(
        call["params"],
        json!({"url":"https://ex.test/","active":false,"wait_for_load":true})
    );
    assert_eq!(call["navigation_key"], "d".repeat(64));
    let owner = &call["task_context"];
    assert_eq!(owner["thread_id"], "a");
    assert!(Uuid::parse_str(owner["execution_id"].as_str().unwrap()).is_ok());
    let data = created(5);
    b.handle(
        1,
        &json!({"type":"tab.navigated","tabId":5,"url":"https://ex.test/"}),
    );
    b.handle(1, &receipt(&call, data.clone()));
    assert_eq!(
        rx.try_recv().unwrap().unwrap()["data"],
        json!({"id":5,"origin":"https://ex.test"})
    );
    let (req, rx) = prepare(&mut b, "b", "list_tabs", json!({}));
    let other = execute(&mut b, &req);
    b.handle(1, &receipt(&other, json!([data])));
    let token = data["task_tab"]["token"].as_str().unwrap();
    assert!(!rx.try_recv().unwrap().unwrap().to_string().contains(token));
    for (peer, thread) in [(1, "b"), (2, "a")] {
        assert!(
            b.dispatch(peer, thread, "close_tab", json!({"tabId":5}))
                .is_err()
        );
    }
    assert!(
        b.dispatch(
            1,
            "a",
            "close_tab",
            json!({"tabId":5,"__task_tab_cleanup":{"automatic":false}})
        )
        .is_err()
    );
    let (req, rx) = prepare(&mut b, "a", "close_tab", json!({"tabId":5}));
    assert!(!req.to_string().contains(token));
    assert!(
        b.dispatch(1, "b", "scroll", json!({"tabId":5,"deltaY":100}))
            .is_err()
    );
    let close = execute(&mut b, &req);
    assert_eq!(&close["task_context"], owner);
    assert_eq!(
        close["params"],
        json!({"tabId":5,"__task_tab_cleanup":{
        "automatic":true,"token":token,"navigation_key":"a".repeat(64)}})
    );
    b.handle(
        1,
        &receipt(
            &close,
            json!({"dispatched":"close_tab","closed":true,"tabId":5}),
        ),
    );
    assert_eq!(
        rx.try_recv().unwrap().unwrap()["data"],
        json!({"closed":true,"tabId":5,"dispatched":"close_tab"})
    );
    for thread in ["a", "b"] {
        assert!(
            b.dispatch(1, thread, "get_page_text", json!({"tabId":5}))
                .is_err()
        );
        assert!(
            b.dispatch(1, thread, "close_tab", json!({"tabId":5}))
                .is_err()
        );
    }
}

#[test]
fn structure_probe_uses_the_fixed_tag_and_only_reports_presence() {
    let mut b = fixture();
    list(&mut b, "a");
    for selector in ["h1,button", "article ", "input", "body", "main:first-child"] {
        assert!(
            b.dispatch(1, "a", "wait_for", json!({"tabId":4,"selector":selector}))
                .is_err()
        );
    }
    for tag in ["h1", "main", "article", "h3", "table", "nav"] {
        let (prompt, rx) = prepare(&mut b, "a", "wait_for", json!({"tabId":4,"selector":tag}));
        assert!(
            prompt["full_preview"]
                .as_str()
                .unwrap()
                .contains(&format!("<{tag}>"))
        );
        let call = execute(&mut b, &prompt);
        assert_eq!(
            call["params"],
            json!({"tabId":4,"selector":tag,"interval":500,"timeout":5000})
        );
        b.handle(
            1,
            &receipt(
                &call,
                json!({"elapsed_ms":120,"probe_channel":"scripting","text":"hidden"}),
            ),
        );
        assert_eq!(
            rx.try_recv().unwrap().unwrap()["data"],
            json!({"present":true,"tag":tag,"visibility_verified":false})
        );
    }
    for bad in [
        json!({"mode":"network_idle","settle_ms":400}),
        json!({"elapsed_ms":120,"probe_channel":"unknown"}),
        json!({"elapsed_ms":15001,"probe_channel":"cdp"}),
    ] {
        let (prompt, rx) = prepare(
            &mut b,
            "a",
            "wait_for",
            json!({"tabId":4,"selector":"main"}),
        );
        let call = execute(&mut b, &prompt);
        b.handle(1, &receipt(&call, bad));
        assert!(rx.try_recv().unwrap().is_err());
    }
    assert!(
        b.dispatch(1, "a", "scroll_to", json!({"tabId":4,"selector":"input"}))
            .is_err()
    );
    assert!(
        b.dispatch(1, "a", "scroll_to", json!({"tabId":4,"deltaY":-1201}))
            .is_err()
    );
}

#[test]
fn loading_and_absence_have_unambiguous_parameters_and_receipts() {
    let mut b = fixture();
    list(&mut b, "a");
    for invalid in [
        json!({"tabId":4,"network_idle":false}),
        json!({"tabId":4,"state":"hidden"}),
        json!({"tabId":4,"selector":"main","state":null}),
        json!({"tabId":4,"selector":"main","state":"custom"}),
        json!({"tabId":4,"selector":"main","network_idle":true}),
        json!({"tabId":4,"selector":"main","settle_ms":0}),
        json!({"tabId":4,"timeout":0}),
        json!({"tabId":4,"settle_ms":1001}),
        json!({"tabId":4,"selector":"h1","timeout":5001}),
        json!({"tabId":4,"selector":"h1","timeout":1.5}),
        json!({"tabId":4,"interval":0}),
        json!({"tabId":4,"interval":200}),
        json!({"tabId":4,"selector":"p","interval":99}),
        json!({"tabId":4,"selector":"p","interval":1001}),
        json!({"tabId":4,"selector":"p","timeout":150,"interval":200}),
    ] {
        assert!(b.dispatch(1, "a", "wait_for", invalid).is_err());
    }
    for state in ["hidden", "visible"] {
        let (prompt, rx) = prepare(
            &mut b,
            "a",
            "wait_for",
            json!({"tabId":4,"selector":"article","state":state,"timeout":200}),
        );
        assert!(
            prompt["full_preview"]
                .as_str()
                .unwrap()
                .contains(if state == "hidden" {
                    "消失"
                } else {
                    "出现"
                })
        );
        let call = execute(&mut b, &prompt);
        assert_eq!(
            call["params"],
            json!({"tabId":4,"selector":"article","state":state,"timeout":200,"interval":200})
        );
        b.handle(
            1,
            &receipt(&call, json!({"elapsed_ms":1,"probe_channel":"cdp"})),
        );
        assert_eq!(
            rx.try_recv().unwrap().unwrap()["data"],
            json!({"tag":"article","present":state=="visible","visibility_verified":false})
        );
    }
    for settle in [0, 400] {
        let (prompt, rx) = prepare(
            &mut b,
            "a",
            "wait_for",
            json!({"tabId":4,"network_idle":true,"timeout":300,"settle_ms":0}),
        );
        let call = execute(&mut b, &prompt);
        assert_eq!(
            call["params"],
            json!({"tabId":4,"network_idle":true,"timeout":300,"settle_ms":0})
        );
        b.handle(
            1,
            &receipt(&call, json!({"mode":"network_idle","settle_ms":settle})),
        );
        assert_eq!(rx.try_recv().unwrap().is_ok(), settle == 0);
    }
    for tool in ["scroll", "scroll_to"] {
        for invalid in [
            json!({"tabId":4,"amount":100,"deltaY":100}),
            json!({"tabId":4,"amount":0}),
            json!({"tabId":4,"amount":1201}),
        ] {
            assert!(b.dispatch(1, "a", tool, invalid).is_err());
        }
        // R50-P0-01: Pathless vertical scroll receipt MUST fail closed!
        let (prompt_bad, rx_bad) = prepare(&mut b, "a", tool, json!({"tabId":4,"amount":-350}));
        let call_bad = execute(&mut b, &prompt_bad);
        b.handle(
            1,
            &scroll_receipt(&call_bad, json!({"deltaRequested":-350,"moved":true})),
        );
        assert!(
            rx_bad.try_recv().unwrap().is_err(),
            "R50-P0-01: pathless vertical scroll receipt MUST fail closed"
        );
        let (prompt, rx) = prepare(&mut b, "a", tool, json!({"tabId":4,"amount":-350}));
        let call = execute(&mut b, &prompt);
        assert_eq!(call["params"], json!({"tabId":4,"deltaY":-350}));
        b.handle(
            1,
            &scroll_receipt(
                &call,
                json!({"deltaRequested":-350,"moved":true,"mode":"window","path":"cdp_runtime"}),
            ),
        );
        assert_eq!(
            rx.try_recv().unwrap().unwrap()["data"]["deltaRequested"],
            -350
        );
    }
}

#[test]
fn horizontal_scroll_requires_a_capable_tab_and_a_matching_single_axis_receipt() {
    let mut b = fixture();
    list(&mut b, "a");
    let args = json!({"tabId":4,"deltaX":-1200});
    assert!(b.dispatch(1, "a", "scroll", args.clone()).is_err());
    let (req, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
    let call = execute(&mut b, &req);
    let msg = receipt(
        &call,
        json!([{"id":4,"navigation_key":"d".repeat(64),
        "url":"https://ex.test/", "horizontal_scroll":true}]),
    );
    b.handle(1, &msg);
    assert!(rx.try_recv().unwrap().is_ok());
    for tool in ["scroll", "scroll_to"] {
        for bad in [
            json!({"tabId":4,"deltaX":0}),
            json!({"tabId":4,"deltaX":1201}),
            json!({"tabId":4,"deltaX":-1201}),
            json!({"tabId":4,"deltaX":0.5}),
            json!({"tabId":4,"deltaX":5,"deltaY":0}),
            json!({"tabId":4,"deltaX":5,"amount":2}),
        ] {
            assert!(b.dispatch(1, "a", tool, bad).is_err());
        }
        for (data, expected) in [
            (
                json!({"axis":"y","deltaRequested":-1200,"moved":true}),
                false,
            ),
            (
                json!({"axis":"x","deltaRequested":1200,"moved":true}),
                false,
            ),
            (
                json!({"axis":"x","deltaRequested":-1200,"moved":null}),
                false,
            ),
            (
                json!({"axis":"x","deltaRequested":-1200,"moved":false,"warning":"non-projected note"}),
                true,
            ),
            (
                json!({"axis":"x","deltaRequested":-1200,"moved":false,"junk":"secret"}),
                false,
            ),
        ] {
            let (prompt, rx) = prepare(&mut b, "a", tool, args.clone());
            assert!(
                prompt["full_preview"]
                    .as_str()
                    .unwrap()
                    .contains("向左滚动 1200 像素")
            );
            let call = execute(&mut b, &prompt);
            assert_eq!(call["params"], args);
            b.handle(1, &scroll_receipt(&call, data));
            let result = rx.try_recv().unwrap();
            assert_eq!(result.is_ok(), expected);
            if expected {
                assert_eq!(
                    result.unwrap()["data"],
                    json!({"axis":"x","deltaRequested":-1200,"moved":false,"content_verified":false})
                );
            }
        }
    }
}

#[test]
fn visible_structure_only_admits_a_scoped_isolated_projection() {
    let mut b = fixture();
    list(&mut b, "a");
    let name = "get_visible_page_structure";
    for invalid in [
        json!({"tabId":4,"origin":"https://other.test"}),
        json!({"tabId":4,"selector":"input"}),
        json!({"tabId":0}),
    ] {
        assert!(b.dispatch(1, "a", name, invalid).is_err());
    }
    for (field, value) in [
        ("origin", json!("https://other.test")),
        ("tab_id", json!(2)),
        ("path", json!("/elsewhere")),
        ("navigation_key", json!("f".repeat(64))),
        ("channel", json!("main")),
        ("frame", json!("child")),
        ("tags", json!(["input"])),
        ("tags", json!(["<h1>"])),
        ("tags", json!(["h2", "secret"])),
        ("tags", json!(vec!["p"; 65])),
        ("truncated", json!(null)),
        ("html", json!("<input value=secret>")),
    ] {
        let (prompt, rx) = prepare(&mut b, "a", name, json!({"tabId":4}));
        let call = execute(&mut b, &prompt);
        assert_eq!(
            call["params"],
            json!({"tabId":4,"origin":"https://ex.test"})
        );
        assert_eq!(call["locator_scope"]["thread_id"], "a");
        let mut data = json!({"tab_id":4,"origin":"https://ex.test","path":"/p","navigation_key":"d".repeat(64),"channel":"isolated","frame":"top","tags":["main","h1"],"truncated":false});
        data[field] = value;
        b.handle(1, &receipt(&call, data));
        let result = rx.try_recv().unwrap();
        if field == "html" {
            assert_eq!(
                result.unwrap()["data"],
                json!({"tags":["main","h1"],"scope":"viewport","truncated":false,"complete_for_page":false})
            );
        } else {
            assert!(!result.unwrap_err().contains("secret"));
        }
    }
}

#[test]
fn old_or_malformed_list_receipts_can_only_show_the_approved_summary() {
    let mut b = fixture();
    for key in [
        Value::Null,
        json!(true),
        json!("1".repeat(63)),
        json!("F".repeat(64)),
    ] {
        let (prompt, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
        let call = execute(&mut b, &prompt);
        b.handle(
            1,
            &receipt(
                &call,
                json!([{"id":4,"url":"https://ex.test/p?hidden","navigation_key":key}]),
            ),
        );
        assert_eq!(
            rx.try_recv().unwrap().unwrap()["data"],
            json!([{"id":4,"origin":"https://ex.test","title":"","active":false}])
        );
        assert!(
            b.dispatch(1, "a", "get_page_text", json!({"tabId":4}))
                .is_err()
        );
        assert!(
            b.dispatch(1, "a", "press_key", json!({"tabId":4,"key":"PageDown"}))
                .is_err()
        );
    }
}

#[test]
fn sizing_a_unique_control_cannot_read_form_or_changed_page_text() {
    let mut b = fixture();
    list(&mut b, "a");
    let info = "get_element_info";
    let (args, _) = snapshot(&mut b, true, true);
    assert!(b.dispatch(1, "a", info, args).is_err());
    let (mut field, _) = snapshot(&mut b, true, false);
    field["element_id"] = json!(2);
    let (prompt, rx) = prepare(&mut b, "a", info, field.clone());
    let call = execute(&mut b, &prompt);
    assert_eq!(call["navigation_key"], "d".repeat(64));
    assert!(!prompt.to_string().contains(&"d".repeat(64)));
    b.handle(
        1,
        &receipt(
            &call,
            json!({"tag":"input","value":"private","visible":true,"width":72,"height":16,
        "locator_kind":"snapshot","snapshot_id":field["snapshot_id"],"element_id":2}),
        ),
    );
    assert_eq!(
        rx.try_recv().unwrap().unwrap()["data"],
        json!({"tag":"input","width":72,"height":16})
    );
    assert!(b.dispatch(1, "a", info, field).is_err());
    for (key, value) in [
        ("snapshot_id", json!("private")),
        ("element_id", json!(2)),
        ("locator_kind", json!("selector")),
        ("tag", json!("input")),
        ("visible", json!(false)),
        ("width", json!(0)),
        ("height", json!(16385)),
        ("x", json!(14)),
    ] {
        let (args, _) = snapshot(&mut b, true, false);
        let mut forged = args.clone();
        forged["selector"] = json!("input");
        assert!(b.dispatch(1, "a", info, forged).is_err());
        let (prompt, rx) = prepare(&mut b, "a", info, args.clone());
        let call = execute(&mut b, &prompt);
        assert_eq!(call["params"], args);
        assert_eq!(call["locator_scope"]["thread_id"], "a");
        let mut data = json!({"tag":"button","text":"private","visible":true,"width":50.4,"height":20.9,
        "locator_kind":"snapshot","snapshot_id":args["snapshot_id"],"element_id":1});
        data[key] = value;
        b.handle(1, &receipt(&call, data));
        let result = rx.try_recv().unwrap();
        if key == "x" {
            assert_eq!(
                result.unwrap()["data"],
                json!({"tag":"button","width":50,"height":21})
            );
        } else {
            assert!(!result.unwrap_err().contains("private"));
        }
        assert!(b.dispatch(1, "a", "click", args).is_err());
    }
    let (request, rx) = prepare(&mut b, "a", "get_interactive_snapshot", json!({"tabId":4}));
    let call = execute(&mut b, &request);
    let id = Uuid::new_v4().to_string();
    let rows: Vec<_> = (1..=2)
        .map(|n| {
            json!({"id":n,"role":"button","label":n.to_string(),
        "state":"ready","can_click":true,"can_type":false,"ambiguous":false})
        })
        .collect();
    b.handle(
        1,
        &receipt(
            &call,
            json!({"snapshot_id":id,"expires_in_ms":30000,"complete":true,"rows":rows}),
        ),
    );
    assert!(rx.try_recv().unwrap().is_ok());
    let (prompt, rx) = prepare(
        &mut b,
        "a",
        info,
        json!({"tabId":4,"element_id":2,"snapshot_id":id}),
    );
    let call = execute(&mut b, &prompt);
    assert_eq!(
        call["params"],
        json!({"tabId":4,"element_id":2,"snapshot_id":id})
    );
    b.handle(
        1,
        &receipt(
            &call,
            json!({"tag":"button","visible":true,"width":81,"height":24,
        "locator_kind":"snapshot","snapshot_id":id,"element_id":2}),
        ),
    );
    assert_eq!(
        rx.try_recv().unwrap().unwrap()["data"],
        json!({"tag":"button","width":81,"height":24})
    );
}

#[test]
fn colliding_tab_numbers_lock_and_revoke_across_sockets_without_sharing_private_claims() {
    let mut b = fixture();
    let acquire = |b: &mut Browser| {
        let (prompts, rx) = b.dispatch(2, "other", "list_tabs", json!({})).unwrap();
        let call = b.handle(2, &approve(&prompts[0].1)).pop().unwrap().1;
        b.handle(
            2,
            &receipt(
                &call,
                json!([{"id":4,"navigation_key":"b".repeat(64),"url":"https://other.test/"}]),
            ),
        );
        assert!(rx.try_recv().unwrap().is_ok());
    };
    let attempt = |b: &mut Browser| b.dispatch(2, "other", "get_page_text", json!({"tabId":4}));
    list(&mut b, "a");
    acquire(&mut b);
    let (prompt, rx) = prepare(&mut b, "a", "get_page_text", json!({"tabId":4}));
    assert!(attempt(&mut b).is_err());
    assert_eq!(
        reply(&mut b, 2, json!({"type":"fleet.status"}))["lock_count"],
        0
    );
    let release = reply(&mut b, 2, json!({"type":"tab.force_release","tab_id":4}));
    assert_eq!(release["rejected_pending"], 0);
    assert!(rx.try_recv().is_err());
    let nav = json!({"type":"tab.navigated","tabId":4,"url":"https://other.test/changed"});
    let expired = b.handle(2, &nav);
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].0, 1);
    assert_eq!(expired[0].1["type"], "security.confirmation.expired");
    assert!(rx.try_recv().unwrap().is_err());
    assert!(b.handle(1, &approve(&prompt)).is_empty());

    list(&mut b, "a");
    let (prompt, rx) = prepare(&mut b, "a", "scroll", json!({"tabId":4,"deltaY":200}));
    let call = execute(&mut b, &prompt);
    acquire(&mut b);
    assert!(attempt(&mut b).is_err());
    b.handle(2, &nav);
    assert!(rx.try_recv().unwrap().is_err());
    acquire(&mut b);
    let late = receipt(&call, json!({"moved":true,"deltaRequested":200}));
    b.handle(2, &late);
    assert!(attempt(&mut b).is_err());
    b.handle(1, &late);
    assert!(attempt(&mut b).is_ok());
    b.stop("other");

    list(&mut b, "a");
    acquire(&mut b);
    let (args, _) = snapshot(&mut b, true, false);
    let (prompts, rx) = attempt(&mut b).unwrap();
    let call = b.handle(2, &approve(&prompts[0].1)).pop().unwrap().1;
    b.handle(2, &receipt(&call, json!({})));
    assert!(rx.try_recv().unwrap().is_err());
    assert!(b.dispatch(1, "a", "click", args).is_err());
}

#[test]
fn multi_control_operations_reject_duplicates_ambiguous_targets_and_partial_receipts() {
    let mut b = fixture();
    list(&mut b, "a");
    let (mut input, scope) = snapshot(&mut b, true, false);
    let id = input["snapshot_id"].take();
    let text = json!({"element_id":2,"value":"草稿甲"});
    for fields in [
        json!([]),
        json!([text, text]),
        json!([text,{"element_id":1,"value":"x"}]),
        json!([{"element_id":2,"value":"x","selector":"input"}]),
        json!([{"element_id":2,"value":"\u{202e}secret"}]),
    ] {
        assert!(
            b.dispatch(
                1,
                "a",
                "fill_form",
                json!({"tabId":4,"snapshot_id":id,"fields":fields})
            )
            .is_err()
        );
    }
    assert!(
        b.dispatch(
            1,
            "a",
            "drag_and_drop",
            json!({"tabId":4,"snapshot_id":id,"element_id":1,"to_element_id":1})
        )
        .is_err()
    );
    let args = json!({"tabId":4,"snapshot_id":id,"fields":[text]});
    let (req, rx) = prepare(&mut b, "a", "fill_form", args.clone());
    assert!(req["full_preview"].as_str().unwrap().contains("草稿甲"));
    let call = execute(&mut b, &req);
    assert_eq!(call["locator_scope"], scope);
    b.handle(
        1,
        &receipt(
            &call,
            json!({"filled":0,"locator_kind":"snapshot","effect_verified":false}),
        ),
    );
    assert!(rx.try_recv().unwrap().is_err());
    assert!(b.dispatch(1, "a", "fill_form", args).is_err());
}

#[test]
fn same_site_navigation_consumes_the_grant_in_both_browser_event_orders() {
    for event_first in [true, false] {
        let mut b = fixture();
        list(&mut b, "a");
        let (req, rx) = prepare(&mut b, "a", "get_interactive_snapshot", json!({"tabId":4}));
        let observed = execute(&mut b, &req);
        let id = Uuid::new_v4().to_string();
        b.handle(1,&receipt(&observed,json!({"snapshot_id":id,"expires_in_ms":30000,"complete":true,
            "rows":[{"id":1,"role":"link","label":"下一页","state":"ready","can_click":true,"can_type":false,"ambiguous":false}]})));
        rx.try_recv().unwrap().unwrap();
        assert!(
            b.dispatch(
                1,
                "a",
                "click",
                json!({"tabId":4,"snapshot_id":id,"element_id":1})
            )
            .is_err()
        );
        let args = |url: &str| json!({"tabId":4,"snapshot_id":id,"element_id":1,"url":url});
        for url in [
            "https://evil.test/",
            "https://ex.test.evil.test/",
            "https://ex.test/?private",
            "https://ex.test/#id",
            "https://user@ex.test/",
            "https://ex.test:123/",
            "https://ex.test/../x",
            "file:///tmp/",
        ] {
            assert!(b.dispatch(1, "a", "navigate", args(url)).is_err());
        }
        let url = "https://ex.test/next";
        let (req, rx) = prepare(&mut b, "a", "navigate", args(url));
        let call = execute(&mut b, &req);
        assert!(call["params"].get("url").is_none());
        assert_eq!(call["params"]["target_url"], url);
        if event_first {
            b.handle(1, &json!({"type":"tab.navigated","tabId":4,"url":url}));
        }
        b.handle(1,&receipt(&call,json!({"dispatched":"navigate","target_url":url,"locator_kind":"snapshot","effect_verified":false})));
        assert_eq!(
            rx.try_recv().unwrap().unwrap()["data"]["refresh_required"],
            true
        );
        assert!(
            b.dispatch(1, "a", "get_page_text", json!({"tabId":4}))
                .is_err()
        );
    }
}

#[test]
fn worker_grants_expire_on_the_exact_parent_lease_even_without_disconnect() {
    let mut b = fixture();
    assert!(!b.unique_panel(1));
    b.disconnect(2);
    assert!(b.unique_panel(1));
    assert!(!b.unique_panel(3) && !b.unique_panel(4));
    b.track_worker("w", "a", 1);
    b.track_worker("sibling", "b", 1);
    let claim = |id, rev| {
        json!({
            "type":"composer.lease.claim", "holder":"overlay", "thread_id":id, "rev":rev
        })
    };
    assert_eq!(
        reply(&mut b, 3, claim("a", 99))["error_code"],
        "LEASE_REV_MISMATCH"
    );
    assert!(b.controls_worker("w", 1));
    assert_eq!(reply(&mut b, 3, claim("a", 0))["holder"], "overlay");
    assert!(b.orphaned("w") && b.controls_worker("sibling", 1));
    b.track_worker("w", "a", 1);
    assert!(b.orphaned("w"));
    b.track_worker("w", "a", 3);
    assert!(b.controls_worker("w", 3));
    assert_eq!(
        reply(&mut b, 3, claim("b", 0))["released_siblings"][0]["thread_id"],
        "a"
    );
    assert!(b.orphaned("w") && b.orphaned("sibling"));
    b.track_worker("w", "a", 1);
    reply(
        &mut b,
        1,
        json!({"type":"composer.lease.claim","holder":"panel","thread_id":"a","rev":2}),
    );
    assert!(b.orphaned("w"));
}

use gpui_kit::{AppContext, TestAppContext};

fn idle_worker(db: &mut crate::Store) -> String {
    db.host_create(&json!({"id":"parent"})).unwrap();
    let parent = db.host_id("parent", false).unwrap();
    db.host_begin(parent, "校验", None, None).unwrap();
    let worker = db
        .dispatch_worker(parent, "a", "b", "c", "d", None)
        .unwrap()
        .id;
    db.stop_thread(db.host_id(&worker, false).unwrap()).unwrap();
    db.stop_thread(parent).unwrap();
    worker
}

#[gpui_kit::test]
fn revoked_overlay_cannot_use_a_worker_id_as_a_board_read_capability(cx: &mut TestAppContext) {
    let (_window, app) = crate::tests::fixture(cx, false);
    cx.update(|cx| app.update(cx, |s,cx|{
        s.host.browser = fixture();
        let worker = idle_worker(s.local.as_mut().unwrap());
        let child = json!({"type":"board.get","thread_id":worker});
        let parent = json!({"type":"board.get","thread_id":"parent"});
        reply(&mut s.host.browser,3,json!({"type":"composer.lease.claim","holder":"overlay","thread_id":"parent","rev":0}));
        s.host.browser.track_worker(&worker,"parent",3);
        assert_eq!(s.fleet_request(3,&child,cx).unwrap()["host_thread_id"], "parent");
        reply(&mut s.host.browser,1,json!({"type":"composer.lease.claim","holder":"panel","thread_id":"parent","rev":1}));
        for peer in [1,2] {
            let view=s.fleet_request(peer,&child,cx).unwrap();
            assert_eq!(view["host_thread_id"],"parent");
            assert_eq!(view["writable"],false);
            assert!(view["stop_revision"].is_null() && view["release_key"].is_null());
            assert_eq!(s.fleet_request(peer,&parent,cx).unwrap()["type"], "board.get");
        }
        for peer in [3,4] {
            for frame in [&child,&parent]{
                assert_eq!(s.fleet_request(peer,frame,cx).unwrap()["error"], "BOARD_NOT_OWNED");
            }
            assert_eq!(s.fleet_request(peer,&json!({"type":"board.add_hint","thread_id":"parent","text":"拒绝"}),cx).unwrap()["error"],"BOARD_NOT_OWNED");
        }
        for peer in [1,2,3] {
            assert_eq!(s.fleet_request(peer,&json!({"type":"worker.pause","worker_id":worker}),cx).unwrap_err(), "WORKER_NOT_OWNED");
        }
        assert!(s.host.browser.orphaned(&worker));
    }));
}

#[gpui_kit::test]
fn only_current_reconnect_can_settle_even_if_a_window_was_closed(cx: &mut TestAppContext) {
    use crate::host::wire::fixture::{paired, read};
    let dir = crate::store::private_test_dir();
    let (server, mut socket, peer, _rx) = paired(dir.path(), false);
    let (main, app) = crate::tests::fixture(cx, false);
    let (aux, _other) = crate::tests::fixture(cx, true);
    let worker = cx.update(|cx| {
        app.update(cx, |s, _| {
            s.host.server = Some(server);
            for (id, surface) in [(peer, "panel"), (peer + 1, "tray"), (peer + 2, "summoner")] {
                s.host.peers.insert(id);
                s.host.browser.connect(id, surface, surface);
            }
            idle_worker(s.local.as_mut().unwrap())
        })
    });
    let request = |id: &str| json!({"type":"worker.pause","id":id,"worker_id":worker});
    cx.update_window(aux, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.host.browser.connect(peer + 3, "panel", "other");
            assert!(
                !s.try_reconnect_worker(peer, &request("dupe"), w, cx)
                    .unwrap()
            );
            s.host.browser.disconnect(peer + 3);
            s.host.claim_board("parent", peer + 2);
            assert!(
                !s.try_reconnect_worker(peer, &request("writer"), w, cx)
                    .unwrap()
            );
            s.host.board_editors.remove("parent");
            assert!(
                s.try_reconnect_worker(peer, &request("closed"), w, cx)
                    .unwrap()
            );
            assert_eq!(
                s.try_reconnect_worker(peer, &request("too-early"), w, cx)
                    .unwrap_err(),
                "APPROVAL_PENDING"
            );
        })
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    cx.update_window(aux, |_, w, _| w.remove_window()).unwrap();
    cx.run_until_parked();
    for (failed, retry) in [
        ("closed", "expired"),
        ("expired", "competing"),
        ("competing", "background"),
        ("background", "hidden"),
        ("hidden", "approved"),
    ] {
        let frame = read(&mut socket);
        assert_eq!(frame["id"], failed);
        if failed == "hidden" {
            cx.update_window(main, |_, w, cx| {
                assert!(!w.is_visible());
                app.update(cx, |s, cx| {
                    assert!(s.host.browser.reconnect.is_none());
                    assert!(
                        s.try_reconnect_worker(peer, &request("while-hidden"), w, cx)
                            .is_err()
                    );
                });
            })
            .unwrap();
            cx.simulate_window_visibility_change(main, gpui_kit::WindowVisibility::Visible);
            cx.run_until_parked();
        }
        assert_eq!(frame["error"], "WORKER_NOT_OWNED");
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                assert!(s.host.browser.reconnect.is_none());
                assert!(
                    s.try_reconnect_worker(peer, &request(retry), w, cx)
                        .unwrap()
                );
            })
        })
        .unwrap();
        // A platform may still deliver a delayed answer for the previous
        // sheet. It cannot clear or approve the new request.
        cx.simulate_prompt_answer("确认接管");
        cx.run_until_parked();
        cx.update(|cx| {
            app.update(cx, |s, _| {
                assert!(s.host.browser.orphaned(&worker));
                let pending = s.host.browser.reconnect.as_mut().unwrap();
                assert_eq!(pending.request["id"], retry);
                if retry == "expired" {
                    pending.since -= RECONNECT_TTL;
                    let frames = s.host.browser.tick();
                    s.host.send_all(frames);
                } else if retry == "competing" {
                    s.host.browser.connect(peer + 3, "panel", "other");
                    s.host.expire_reconnect();
                    s.host.browser.disconnect(peer + 3);
                } else if retry == "background" {
                    s.host.cancel_reconnect();
                }
            })
        });
        if retry == "hidden" {
            cx.simulate_window_visibility_change(main, gpui_kit::WindowVisibility::Hidden);
            cx.run_until_parked();
            cx.update(|cx| assert!(app.read(cx).host.browser.reconnect.is_none()));
        }
    }
    cx.simulate_prompt_answer("确认接管");
    cx.run_until_parked();
    cx.update(|cx| {
        let s = app.read(cx);
        assert!(s.host.browser.reconnect.is_none());
        assert!(s.host.browser.controls_worker(&worker, peer));
        assert!(!s.host.board_editor("parent", peer + 2));
        let db = s.local.as_ref().unwrap();
        assert_eq!(
            db.host_row(db.host_id(&worker, false).unwrap()).unwrap()["paused"],
            true
        );
    });
    let mut frame = read(&mut socket);
    if frame["type"] == "thread.updated" {
        frame = read(&mut socket);
    }
    assert_eq!(frame["id"], "approved");
    assert_eq!(frame["type"], "worker.updated");
}
mod comparison;

#[test]
fn learning_needs_a_bound_nonce_and_saves_only_the_reviewed_entry() {
    let db = crate::store::Store::memory();
    let made = db.host_create(&json!({"type":"thread.create"})).unwrap();
    let thread = made["thread"]["id"].as_str().unwrap();
    let mut b = fixture();
    let args = json!({"skill_name":"核对","content":"请先列出依据。"});
    let (request, rx) = prepare(&mut b, thread, "record_experience", args.clone());
    assert_eq!(request["risk_category"], "local_write");
    assert!(
        request["full_preview"]
            .as_str()
            .unwrap()
            .contains("请先列出依据。")
    );
    b.handle_with_store(2, &approve(&request), Some(&db));
    assert!(rx.is_empty());
    let mut no = approve(&request);
    no["approved"] = json!(false);
    b.handle_with_store(1, &no, Some(&db));
    assert_eq!(rx.try_recv().unwrap().unwrap()["success"], false);
    b.handle_with_store(1, &approve(&request), Some(&db));
    assert_eq!(db.panel_list(false).unwrap()["docs"], json!([]));
    let (request, rx) = prepare(&mut b, thread, "record_experience", args);
    let events = b.handle_with_store(1, &approve(&request), Some(&db));
    assert!(
        events
            .iter()
            .any(|(peer, m)| *peer == 1 && m["type"] == "knowledge.list")
    );
    let ack = rx.try_recv().unwrap().unwrap();
    assert_eq!(ack["data"]["saved"], true);
    assert_eq!(
        db.panel_list(false).unwrap()["docs"][0]["id"],
        ack["data"]["entry_id"]
    );
}

#[test]
fn user_requested_page_needs_a_manual_review_and_an_exact_navigation_receipt() {
    let url = "https://example.com/Guide";
    let intent = crate::host::web_intent::Intent::detect("打开 https://example.com/Guide").unwrap();
    let target = intent.target.unwrap();
    for case in ["ok", "redirect", "path", "revoked", "denied"] {
        let mut b = fixture();
        assert!(b.open_requested(3, "a", &target).is_err());
        assert!(
            b.dispatch(
                1,
                "a",
                "create_tab",
                json!({"url":url,"requested_url":true})
            )
            .is_err()
        );
        let (events, rx) = b.open_requested(1, "a", &target).unwrap();
        let req = &events[0].1;
        assert_eq!(req["auto_confirm_eligible"], false);
        assert!(req["full_preview"].as_str().unwrap().contains(url));
        if case == "denied" {
            let mut response = approve(req);
            response["approved"] = json!(false);
            assert!(
                b.handle(1, &response)
                    .iter()
                    .all(|(_, m)| m["type"] != "tool.execute")
            );
            assert_eq!(rx.try_recv().unwrap().unwrap()["error_code"], "user_denied");
            continue;
        }
        let call = execute(&mut b, req);
        assert_eq!(
            call["params"],
            json!({"url":url,"wait_for_load":true,"active":false,"requested_url":true})
        );
        assert!(call.get("navigation_key").is_none());
        let mut data = created(5);
        data["url"] = json!(url);
        let t = &mut data["task_tab"]["target"];
        t["origin"] = json!("https://example.com");
        t["path"] = json!(if case == "path" { "/wrong" } else { "/Guide" });
        t["url"] = json!(if case == "redirect" {
            "https://example.com/other"
        } else {
            url
        });
        b.handle(1,&json!({"type":"tab.navigated","tabId":5,"url":if case=="revoked"{"https://other.com/"}else{url}}));
        b.handle(1, &receipt(&call, data));
        assert_eq!(rx.try_recv().unwrap().is_ok(), case == "ok", "{case}");
        assert_eq!(
            b.dispatch(1, "a", "get_page_text", json!({"tabId":5}))
                .is_ok(),
            case == "ok"
        );
    }
}
