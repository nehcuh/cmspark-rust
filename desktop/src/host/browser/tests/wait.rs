use super::*;

#[test]
fn wait_for_loading_states_has_a_closed_selector_vocabulary() {
    let mut b = fixture();
    list(&mut b, "a");
    let schema = tools()
        .into_iter()
        .find(|v| v["function"]["name"] == "wait_for")
        .unwrap();
    let selectors = &schema["function"]["parameters"]["properties"]["selector"]["enum"];
    for selector in [
        "main article",
        "table tbody tr",
        r#"[aria-busy="true"]"#,
        r#"[role="progressbar"]"#,
        "dialog[open]",
    ] {
        assert!(selectors.as_array().unwrap().contains(&json!(selector)));
        let (prompt, rx) = prepare(
            &mut b,
            "a",
            "wait_for",
            json!({"tabId":4,"selector":selector,"state":"hidden"}),
        );
        let preview = prompt["full_preview"].as_str().unwrap();
        assert!(preview.contains(selector) && preview.contains("消失"));
        let call = execute(&mut b, &prompt);
        assert_eq!(call["navigation_key"], "d".repeat(64));
        assert_eq!(
            call["params"],
            json!({"tabId":4,"selector":selector,"state":"hidden","interval":500,"timeout":5000})
        );
        b.handle(
            1,
            &receipt(
                &call,
                json!({"probe_channel":"cdp","elapsed_ms":500,"text":"secret"}),
            ),
        );
        assert_eq!(
            rx.try_recv().unwrap().unwrap()["data"],
            json!({"selector":selector,"present":false,"visibility_verified":false})
        );
    }
    for selector in [
        "#private",
        "table tr:hover",
        "table :has(input)",
        "table tbody tr, input",
        "dialog[open] ",
        "[role]",
        "[aria-label^=a]",
        "[value]",
        "[aria-busy=true]",
        "main\narticle",
        "main  article",
    ] {
        assert!(
            b.dispatch(1, "a", "wait_for", json!({"tabId":4,"selector":selector}))
                .is_err()
        );
    }
}

fn failure(call: &Value, code: &str) -> Value {
    let mut data = json!({"error_code":code,"tab_url":"https://ex.test/?secret","page_text_untrusted":"secret"});
    if code == "WAIT_TIMEOUT" {
        data["probe_channel"] = json!("scripting");
        data["elapsed_ms"] = json!(210);
        data["suggested_action"] = json!("get_page_text");
    } else {
        data["suggested_action"] = json!("list_tabs");
    }
    json!({"type":"tool.result","tool_call_id":call["tool_call_id"],
        "result":{"success":false,"error":format!("{code}: secret"),"data":data}})
}

#[test]
fn wait_for_failures_only_return_the_error_class_and_keep_site_limits() {
    let mut b = fixture();
    list(&mut b, "a");
    let args = json!({"tabId":4,"selector":"article","timeout":200});
    for code in ["WAIT_TIMEOUT", "WAIT_PROBE_FAILED"] {
        let (prompt, rx) = prepare(&mut b, "a", "wait_for", args.clone());
        let call = execute(&mut b, &prompt);
        let msg = failure(&call, code);
        b.handle(2, &msg);
        assert!(rx.try_recv().is_err());
        b.handle(1, &msg);
        b.handle(1, &msg);
        let v = rx.try_recv().unwrap().unwrap();
        assert_eq!(v, json!({"success":false,"error_code":code}));
        assert!(rx.try_recv().is_err());
    }
    assert!(b.dispatch(1, "a", "wait_for", args.clone()).is_err());
    for wrong in [
        "forged",
        "short",
        "channel",
        "mismatch",
        "message",
        "transport",
        "loader",
        "navigated",
    ] {
        let mut b = fixture();
        list(&mut b, "a");
        let args = if wrong == "loader" {
            json!({"tabId":4})
        } else {
            args.clone()
        };
        let (prompt, rx) = prepare(&mut b, "a", "wait_for", args);
        let call = execute(&mut b, &prompt);
        let mut msg = failure(&call, "WAIT_TIMEOUT");
        match wrong {
            "forged" => msg = failure(&call, "PAGE_SECRET"),
            "short" => msg["result"]["data"]["elapsed_ms"] = json!(1),
            "channel" => msg["result"]["data"]["probe_channel"] = json!("invalid"),
            "mismatch" => msg["result"]["data"]["error_code"] = json!("WAIT_PROBE_FAILED"),
            "message" => msg["result"]["error"] = json!("secret"),
            "transport" => msg["error"] = json!("secret"),
            "navigated" => {
                b.handle(1, &json!({"type":"tab.navigated","tabId":4}));
            }
            _ => (),
        }
        b.handle(1, &msg);
        assert!(!rx.try_recv().unwrap().unwrap_err().contains("secret"));
    }
}
