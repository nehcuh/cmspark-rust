use super::*;

const SOURCE: &str = "https://developer.mozilla.org/en-US/docs/Web/API/Window";
const TARGET: &str = "https://doc.rust-lang.org/book/ch01-01-installation.html";

fn observe(b: &mut Browser, source: &str, target: &str, enabled: bool) -> Result<Value, String> {
    let (req, rx) = prepare(b, "a", "list_tabs", json!({}));
    let call = execute(b, &req);
    b.handle(
        1,
        &receipt(
            &call,
            json!([{"id":4,"navigation_key":"d".repeat(64),
        "url":source,"active":true,"article_source":enabled}]),
        ),
    );
    rx.try_recv().unwrap()?;
    let (req, rx) = prepare(b, "a", "get_interactive_snapshot", json!({"tabId":4}));
    assert_eq!(
        req["full_preview"].as_str().unwrap().contains("目标站点"),
        enabled && source == SOURCE
    );
    let call = execute(b, &req);
    assert_eq!(
        call["params"]["article_links"] == true,
        enabled && source == SOURCE
    );
    let id = Uuid::new_v4().to_string();
    b.handle(
        1,
        &receipt(
            &call,
            json!({"snapshot_id":id,"expires_in_ms":30000,"complete":true,
        "rows":[{"id":1,"role":"link","label":"Introduction","exact_label":true,"state":"ready",
            "can_click":true,"can_type":false,"ambiguous":false,"article_url":target}]}),
        ),
    );
    let data = rx.try_recv().unwrap()?;
    assert!(!data.to_string().contains(target));
    assert_eq!(
        data["data"]["rows"][0]["article_origin"],
        "https://doc.rust-lang.org"
    );
    Ok(json!({"tabId":4,"element_id":1,"snapshot_id":id,"open_article":true}))
}

#[test]
fn article_snapshot_only_allows_known_public_document_paths_and_private_targets() {
    for bad in [
        SOURCE,
        "https://docs.python.org/3/login.html",
        "https://docs.python.org/3/library/../run.html",
        "https://developer.mozilla.org/redirect/foo",
        "https://doc.rust-lang.org/book/%2e%2e/ch01-01-installation.html",
        "https://127.0.0.1/book/ch01-01-installation.html",
        "https://intranet/book/ch01-01-installation.html",
        "https://[::1]/book/ch01-01-installation.html",
        "https://doc.rust-lang.org.example/book/ch01-01-installation.html",
        "https://doc.rust-lang.org:443/book/ch01-01-installation.html",
        "https://me@doc.rust-lang.org/book/ch01-01-installation.html",
        "http://doc.rust-lang.org/book/ch01-01-installation.html",
        &format!("{TARGET}?token=private"),
        &format!("{TARGET}#private"),
    ] {
        assert!(observe(&mut fixture(), SOURCE, bad, true).is_err(), "{bad}");
    }
    assert!(observe(&mut fixture(), SOURCE, TARGET, false).is_err());
    assert!(observe(&mut fixture(), "https://localhost/page", TARGET, true).is_err());
}

#[test]
fn article_never_accepts_user_or_model_url_override_or_reused_snapshot() {
    let mut b = fixture();
    let args = observe(&mut b, SOURCE, TARGET, true).unwrap();
    for (field, value) in [
        ("url", json!(TARGET)),
        ("target_url", json!(TARGET)),
        ("open_article", json!(false)),
        ("snapshot_id", json!("unknown")),
        ("element_id", json!(2)),
        ("active", json!(true)),
    ] {
        let mut altered = args.clone();
        altered[field] = value;
        assert!(b.dispatch(1, "a", "navigate", altered).is_err());
    }
    let (prompt, rx) = prepare(&mut b, "a", "navigate", args.clone());
    let preview = prompt["full_preview"].as_str().unwrap();
    for expected in [
        "后台新标签页",
        "另行确认",
        "可能重定向",
        TARGET,
        "https://developer.mozilla.org",
    ] {
        assert!(preview.contains(expected));
    }
    let mut denied = approve(&prompt);
    denied["approved"] = json!(false);
    assert!(
        b.handle(1, &denied)
            .iter()
            .all(|(_, m)| m["type"] != "tool.execute")
    );
    assert!(rx.try_recv().is_ok());
    assert!(b.dispatch(1, "a", "navigate", args).is_err());
}

#[test]
fn article_receipt_is_address_only_and_grants_no_access_to_either_tab() {
    for case in [
        "ok",
        "extra_title",
        "bad_address_matched",
        "other",
        "old",
        "loading",
        "active",
        "changed",
        "source",
    ] {
        let mut b = fixture();
        let args = observe(&mut b, SOURCE, TARGET, true).unwrap();
        let (prompt, rx) = prepare(&mut b, "a", "navigate", args);
        let call = execute(&mut b, &prompt);
        assert_eq!(call["params"]["target_url"], TARGET);
        assert_eq!(call["params"]["open_article"], true);
        let mut data = json!({"id":5,"target_url":TARGET,"opened_background":true,"status":"complete",
            "locator_kind":"snapshot","dispatched":"navigate"});
        match case {
            "extra_title" => data["title"] = json!("secret"),
            "bad_address_matched" => data["address_matched"] = json!(false),
            "other" => data["target_url"] = json!(SOURCE),
            "old" => data["id"] = json!(4),
            "loading" => data["status"] = json!("loading"),
            "active" => data["opened_background"] = json!(false),
            "changed" => {
                b.handle(1, &json!({"type":"tab.navigated","tabId":5}));
            }
            "source" => {
                b.handle(1, &json!({"type":"tab.navigated","tabId":4,"url":TARGET}));
            }
            _ => {}
        }
        b.handle(1, &json!({"type":"tab.navigated","tabId":5,"url":TARGET}));
        b.handle(1, &receipt(&call, data));
        let result = rx.try_recv().unwrap();
        if case == "ok" {
            assert_eq!(
                result.unwrap()["data"],
                json!({"opened_background":true,"address_matched":true,
                "content_verified":false,"refresh_required":true})
            );
        } else {
            assert!(result.is_err(), "{case}");
        }
        for id in [4, 5] {
            for tool in ["get_page_text", "get_interactive_snapshot", "close_tab"] {
                assert!(b.dispatch(1, "a", tool, json!({"tabId":id})).is_err());
            }
        }
    }
}

#[test]
fn article_abort_receipt_whitelists_exact_rollback_and_preflight_status_only() {
    // Affirmative `proven_not_dispatched: true` is REQUIRED for `TASK_TAB_NOT_STARTED` (`R39-P0-04`).
    {
        let mut b = fixture();
        let args = observe(&mut b, SOURCE, TARGET, true).unwrap();
        let (prompt, rx) = prepare(&mut b, "a", "navigate", args);
        let call = execute(&mut b, &prompt);
        let mut msg = receipt(&call, Value::Null);
        msg["result"] =
            json!({"success":false,"proven_not_dispatched":true,"error":"TASK_TAB_NOT_STARTED"});
        b.handle(1, &msg);
        let ok = rx.try_recv().unwrap().unwrap();
        assert_eq!(ok["success"], false);
        assert_eq!(ok["proven_not_dispatched"], true);
        assert_eq!(ok["error_code"], "TASK_TAB_NOT_STARTED");
    }
    // Explicit `dispatched: true` on `TASK_TAB_ROLLED_BACK` classifies as confirmed rollback.
    {
        let mut b = fixture();
        let args = observe(&mut b, SOURCE, TARGET, true).unwrap();
        let (prompt, rx) = prepare(&mut b, "a", "navigate", args);
        let call = execute(&mut b, &prompt);
        let mut msg = receipt(&call, Value::Null);
        msg["result"] = json!({"success":false,"dispatched":true,"error":"TASK_TAB_ROLLED_BACK"});
        b.handle(1, &msg);
        assert_eq!(rx.try_recv().unwrap().unwrap_err(), "TASK_TAB_ROLLED_BACK");
    }
    for code in [
        "TASK_TAB_NOT_STARTED",
        "TASK_TAB_ROLLED_BACK",
        "TASK_TAB_RETAINED",
        "TASK_TAB_ROLLED_BACK private",
    ] {
        let mut b = fixture();
        let args = observe(&mut b, SOURCE, TARGET, true).unwrap();
        let (prompt, rx) = prepare(&mut b, "a", "navigate", args);
        let call = execute(&mut b, &prompt);
        let mut msg = receipt(&call, Value::Null);
        msg["result"] = json!({"success":false,"error":code});
        b.handle(1, &msg);
        let error = rx.try_recv().unwrap().unwrap_err();
        // Bare `TASK_TAB_NOT_STARTED` without `proven_not_dispatched: true`,
        // bare `TASK_TAB_ROLLED_BACK` without `dispatched: true`,
        // `TASK_TAB_RETAINED`, and forged codes MUST all fail closed as uncertain (`R39-P0-04`, Phase 1B R4).
        assert!(!error.contains("TASK_TAB") && !error.contains("private"));
    }
    // R49-P0-02: Object-valued `message`, `reason`, `type`, `call_id`, `thread_id` on
    // `TASK_TAB_NOT_STARTED` MUST fail closed BEFORE article-specific classification!
    for field in ["message", "reason", "type", "call_id", "thread_id"] {
        let mut b = fixture();
        let args = observe(&mut b, SOURCE, TARGET, true).unwrap();
        let (prompt, rx) = prepare(&mut b, "a", "navigate", args);
        let call = execute(&mut b, &prompt);
        let mut msg = receipt(&call, Value::Null);
        msg["result"] = json!({
            "success": false,
            "proven_not_dispatched": true,
            "dispatched": false,
            "error": "TASK_TAB_NOT_STARTED",
            field: { "dispatched": true, "outcome_unknown": true }
        });
        b.handle(1, &msg);
        let err = rx.try_recv().unwrap().expect_err(
            "R49-P0-02: malformed object diagnostic on article navigate MUST fail closed",
        );
        assert!(
            !err.contains("TASK_TAB_NOT_STARTED"),
            "R49-P0-02: malformed `{field}` MUST NOT classify as NotStarted: {err}"
        );
    }
}
