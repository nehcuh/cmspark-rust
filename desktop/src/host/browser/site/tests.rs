use super::*;

fn status() -> Value {
    json!({"id":"site-check","type":"site.counter.status","source":"settings","thread_id":"a","context_tab_id":4})
}
fn reset() -> Value {
    json!({"id":"site-reset","type":"site.counter.reset","source":"settings","thread_id":"a","context_tab_id":4,"target_key":"f".repeat(64),"user_gesture":true})
}
fn probe(call: &Value) -> Value {
    assert_eq!(call["tool_name"], "list_tabs");
    assert!(
        call["tool_call_id"]
            .as_str()
            .unwrap()
            .starts_with("site-context-")
    );
    assert_eq!(
        call["params"],
        json!({"__thread_id":"a","__site_context_tab_id":4,"__site_context_require_active":true})
    );
    assert!(call.get("task_context").is_none());
    receipt(
        call,
        json!({"site_target":{"kind":"browser","tab_id":4,"origin":"https://ex.test","url":"https://ex.test/p","hostname":"ex.test","path":"/p","navigation_key":"f".repeat(64)}}),
    )
}
fn run(b: &mut Browser, m: &Value) -> Value {
    b.site_response(1, m, Some(11), false).unwrap()
}
fn sample(b: &mut Browser) -> Value {
    let call = run(b, &status());
    let reply = run(b, &probe(&call));
    assert_eq!(reply["type"], "site.counter.state");
    assert!(!reply.to_string().contains("/p"));
    assert_eq!(reply["threshold"], 4);
    assert_eq!(reply["health"], "unknown");
    reply
}

#[test]
fn selection_socket_and_navigation_bind_settings_without_granting_tools() {
    let mut b = fixture();
    assert_eq!(run(&mut b, &status())["code"], "SITE_COUNTER_STALE");
    for peer in [3, 4, 7] {
        b.select_site(peer, "a", Some(11));
        assert_eq!(
            b.site_response(peer, &status(), Some(11), false).unwrap()["code"],
            "SITE_COUNTER_CALLER_DENIED"
        );
    }
    b.select_site(1, "a", Some(11));
    assert_eq!(run(&mut b, &reset())["code"], "SITE_COUNTER_STALE");
    for (field, value) in [
        ("context_tab_id", json!(-1)),
        ("id", json!("bad id")),
        ("source", json!("chat")),
        ("origin", json!("https://ex.test")),
        ("user_gesture", json!(false)),
        ("target_key", json!("F".repeat(64))),
    ] {
        let mut forged = reset();
        forged[field] = value;
        assert_eq!(run(&mut b, &forged)["code"], "SITE_COUNTER_INVALID");
    }
    let call = run(&mut b, &status());
    assert_eq!(run(&mut b, &status())["code"], "SITE_COUNTER_BUSY");
    let data = probe(&call);
    b.select_site(2, "a", Some(11));
    assert!(b.site_response(2, &data, Some(11), false).is_none());
    assert_eq!(run(&mut b, &data)["fails"], 0);
    assert!(
        b.dispatch(1, "a", "get_page_text", json!({"tabId":4}))
            .is_err()
    );
    let call = run(&mut b, &reset());
    let second = run(&mut b, &probe(&call));
    assert_ne!(second["tool_call_id"], call["tool_call_id"]);
    let revoked = b.handle(
        1,
        &json!({"type":"tab.navigated","tabId":4,"url":"https://ex.test/other"}),
    );
    assert_eq!(revoked[0].1["code"], "SITE_COUNTER_STALE");
    assert!(
        b.site_response(1, &probe(&second), Some(11), false)
            .is_none()
    );
    sample(&mut b);
    let call = run(&mut b, &reset());
    assert_eq!(
        b.select_site(1, "b", Some(22))[0].1["code"],
        "SITE_COUNTER_STALE"
    );
    b.select_site(1, "a", Some(11));
    assert!(b.site_response(1, &probe(&call), Some(11), false).is_none());
    let call = run(&mut b, &status());
    assert_eq!(
        b.site_response(1, &probe(&call), Some(33), false).unwrap()["code"],
        "SITE_COUNTER_STALE"
    );
    sample(&mut b);
    let call = run(&mut b, &reset());
    b.disconnect(1);
    b.connect(1, "panel", "new");
    assert!(b.site_response(1, &probe(&call), Some(11), false).is_none());
    assert_eq!(run(&mut b, &reset())["code"], "SITE_COUNTER_STALE");
}

#[test]
fn scope_probe_requires_exact_normalized_browser_metadata() {
    let mut b = fixture();
    b.select_site(1, "a", Some(11));
    for (key, value) in [
        ("tab_id", json!(5)),
        ("kind", json!("hint")),
        ("origin", json!("http://ex.test")),
        ("url", json!("https://ex.test/p?secret")),
        ("path", json!("/wrong")),
        ("url", json!("https://user:secret@ex.test/p")),
        ("hostname", json!("other.test")),
        ("navigation_key", json!("f".repeat(63))),
    ] {
        let mut data = probe(&run(&mut b, &status()));
        data["result"]["data"]["site_target"][key] = value;
        let result = run(&mut b, &data);
        assert_eq!(result["code"], "SITE_COUNTER_UNAVAILABLE");
        assert!(!result.to_string().contains("secret"));
    }
}
fn fail(b: &mut Browser, name: &str, args: Value, code: &str) {
    let (prompt, rx) = prepare(b, "a", name, args);
    let call = execute(b, &prompt);
    let msg = json!({"type":"tool.result","tool_call_id":call["tool_call_id"],"result":{"success":false,"data":{"error_code":code},"error":"sensitive page content"}});
    b.handle(2, &msg);
    b.handle(1, &msg);
    b.handle(1, &msg);
    assert!(!rx.try_recv().unwrap().unwrap_err().contains("sensitive"));
}

#[test]
fn unreachable_debugger_allows_fresh_approved_read_but_origin_change_stops_it() {
    let mut b = fixture();
    list(&mut b, "a");
    let tab = json!({"tabId":4});
    fail(
        &mut b,
        "scroll",
        json!({"tabId":4,"deltaY":100}),
        "CDP_ATTACH_FAILED",
    );
    assert!(
        b.dispatch(1, "a", "scroll", json!({"tabId":4,"deltaY":100}))
            .is_err()
    );
    fail(&mut b, "get_page_text", tab.clone(), "WRONG_ORIGIN");
    assert!(b.dispatch(1, "a", "get_page_text", tab).is_err());
}

#[test]
fn channel_failure_allows_a_fresh_snapshot_only_with_advertised_isolated_controls() {
    let mut b = fixture();
    let (req, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
    let call = execute(&mut b, &req);
    b.handle(
        1,
        &receipt(
            &call,
            json!([{"id":4,"navigation_key":"d".repeat(64),
        "url":"https://ex.test/p","isolated_controls":true}]),
        ),
    );
    rx.try_recv().unwrap().unwrap();
    fail(
        &mut b,
        "scroll",
        json!({"tabId":4,"deltaY":100}),
        "CDP_ATTACH_FAILED",
    );
    fail(
        &mut b,
        "get_interactive_snapshot",
        json!({"tabId":4}),
        "WRONG_ORIGIN",
    );
    assert!(
        b.dispatch(1, "a", "get_interactive_snapshot", json!({"tabId":4}))
            .is_err()
    );
}

#[test]
fn reset_is_count_only_and_requires_two_live_observations() {
    let mut b = fixture();
    b.select_site(1, "a", Some(11));
    list(&mut b, "a");
    let snap = json!({"tabId":4});
    let scroll = json!({"tabId":4,"deltaY":120});
    fail(
        &mut b,
        "get_interactive_snapshot",
        snap.clone(),
        "SNAPSHOT_STALE",
    );
    fail(&mut b, "wait_for", snap.clone(), "WAIT_TIMEOUT");
    assert_eq!(sample(&mut b)["fails"], 0);
    for _ in 0..2 {
        fail(&mut b, "scroll", scroll.clone(), "UNKNOWN_SECRET");
    }
    assert!(b.dispatch(1, "a", "scroll", scroll.clone()).is_err());
    let state = sample(&mut b);
    assert_eq!(state["fails"], 2);
    assert_eq!(state["last_code"], "UNKNOWN");
    assert_eq!(state["locator_ban"], true);
    for _ in 0..2 {
        fail(
            &mut b,
            "get_interactive_snapshot",
            snap.clone(),
            "SNAPSHOT_FAILED",
        );
    }
    assert!(
        b.dispatch(1, "a", "get_interactive_snapshot", snap.clone())
            .is_err()
    );
    fail(&mut b, "wait_for", snap.clone(), "CDP_ATTACH_FAILED");
    let state = sample(&mut b);
    assert_eq!(state["fails"], 4);
    assert_eq!(state["attach_frozen"], true);
    assert_eq!(
        b.site_response(1, &reset(), Some(11), true).unwrap()["code"],
        "SITE_COUNTER_BUSY"
    );
    for changed in ["first", "second", "busy", "removed"] {
        let first = run(&mut b, &reset());
        let mut data = probe(&first);
        if changed != "first" {
            let second = run(&mut b, &data);
            assert_ne!(second["tool_call_id"], first["tool_call_id"]);
            assert!(b.site_response(1, &data, Some(11), false).is_none());
            data = probe(&second);
        }
        if matches!(changed, "first" | "second") {
            data["result"]["data"]["site_target"]["navigation_key"] = json!("e".repeat(64));
        }
        let answer = b
            .site_response(
                1,
                &data,
                (changed != "removed").then_some(11),
                changed == "busy",
            )
            .unwrap();
        assert_eq!(
            answer["code"],
            if changed == "busy" {
                "SITE_COUNTER_BUSY"
            } else {
                "SITE_COUNTER_STALE"
            }
        );
        assert_eq!(sample(&mut b)["fails"], 4);
    }
    let first = run(&mut b, &reset());
    let second = run(&mut b, &probe(&first));
    let reset_done = run(&mut b, &probe(&second));
    assert_eq!(reset_done["reset"], true);
    assert_eq!(reset_done["fails"], 0);
    assert_eq!(reset_done["last_code"], "SNAPSHOT_FAILED");
    assert_eq!(reset_done["attach_frozen"], true);
    assert_eq!(reset_done["locator_ban"], true);
    assert!(
        b.dispatch(1, "a", "get_interactive_snapshot", snap.clone())
            .is_err()
    );
    let (prompt, rx) = prepare(&mut b, "a", "list_tabs", json!({}));
    let call = execute(&mut b, &prompt);
    b.handle(
        1,
        &receipt(
            &call,
            json!([{"id":5,"url":"https://ex.test/p","navigation_key":"f".repeat(64)}]),
        ),
    );
    rx.try_recv().unwrap().unwrap();
    assert!(
        b.dispatch(1, "a", "scroll", json!({"tabId":5,"deltaY":100}))
            .is_err()
    );
    let _ = prepare(&mut b, "a", "get_interactive_snapshot", json!({"tabId":5}));
    b.forget_site("a");
    assert_eq!(run(&mut b, &status())["code"], "SITE_COUNTER_STALE");
}
