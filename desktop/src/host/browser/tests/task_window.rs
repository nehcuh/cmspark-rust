use super::*;
use crate::host::web_intent::{Intent, window_tool};

#[test]
fn page_read_opt_in_is_one_live_turn_and_one_receiver_only() {
    use crate::{inference::Provider, store::taints::Receiver};
    let mut b = fixture();
    list(&mut b, "web");
    let reads = PageReads::default();
    for (session, model, choose, prompt) in [
        (&reads, "fixture", false, true),
        (&reads, "fixture", true, true),
        (&reads, "fixture", false, false),
        (&PageReads::default(), "fixture", false, true),
        (&reads, "changed", false, true),
        (&reads, "fixture", false, true),
    ] {
        let (mut frames, rx) = b
            .dispatch_chat(1, "web", "get_page_text", json!({"tabId":4}), None, None)
            .unwrap();
        b.set_pending_receiver_for_test(
            "web",
            Receiver::new(Provider::Local, "http://127.0.0.1:1234/v1", model),
            None,
            None,
        );
        b.mark_inline_review(&mut frames);
        b.prepare_page_reads(&mut frames, session);
        let frame = &frames[0].1;
        assert_eq!(frame["browser_page_read_offer"] == true, prompt);
        let call = if prompt {
            let mut approval = approve(frame);
            approval["allow_task_page_reads"] = json!(choose);
            reply(&mut b, 1, approval)
        } else {
            frame.clone()
        };
        assert_eq!(call["type"], "tool.execute");
        assert_eq!(call["navigation_key"], "d".repeat(64));
        b.handle(
            1,
            &receipt(&call, json!({"text":"ok",
                    "provenance":{"capture_status":"eligible","frame":"top","scope":{"kind":"document"},
                        "target":{"tab_id":4,"origin":"https://ex.test","path":"/p","navigation_key":"d".repeat(64)}}})),
        );
        assert!(rx.try_recv().unwrap().is_ok());
    }
}

#[test]
fn current_page_hmac_rejects_retargeting_and_never_reaches_the_model() {
    let source = "a".repeat(64);
    let mut intent = Intent::detect("点击当前网页的按钮并读取结果").unwrap();
    assert!(intent.bind_source(&json!("")).is_err());
    assert!(intent.bind_source(&json!("FORGED")).is_err());
    intent.bind_source(&json!(source)).unwrap();
    assert!(intent.clone().in_task_window().is_err());
    let page = json!({"id":5,"url":"https://example.com/","active":true,"navigation_key":source});
    for case in ["ok", "inactive", "retargeted", "multiple"] {
        let mut b = fixture();
        let (requests, rx) = b
            .dispatch_chat(1, "web", "list_tabs", json!({}), None, Some(&intent))
            .unwrap();
        let preview = &requests[0].1;
        assert!(!preview.to_string().contains(&source));
        let call = execute(&mut b, preview);
        assert_eq!(call["params"], json!({"current_only":true}));
        assert_eq!(call["navigation_key"], source);
        let mut data = json!([page]);
        match case {
            "retargeted" => data[0]["navigation_key"] = json!("b".repeat(64)),
            "inactive" => data[0]["active"] = json!(false),
            "multiple" => data
                .as_array_mut()
                .unwrap()
                .push(json!({"id":6,"url":"https://others.test/","active":true})),
            _ => {}
        }
        b.handle(1, &receipt(&call, data));
        let reply = rx.try_recv().unwrap();
        assert_eq!(reply.is_ok(), case == "ok");
        if let Ok(result) = reply {
            assert!(!result.to_string().contains(&source));
        }
    }
}

#[test]
fn all_current_page_requests_preserve_the_pin_even_for_media_and_links() {
    let source = "f".repeat(64);
    for text in [
        "总结当前网页里的链接",
        "列出当前网页所有链接",
        "查看当前网页全部 GitHub 链接",
        "对比当前网页每个商品的价格",
        "点击当前网页的其他选项",
        "总结当前网页各个分类",
        "列出当前网页中的链接",
        "查看当前网页图片",
    ] {
        let mut intent = Intent::detect(text).unwrap();
        assert!(intent.bind_source(&json!(null)).is_err(), "{text}");
        intent.bind_source(&json!(source)).unwrap();
        let mut b = fixture();
        list(&mut b, "web");
        assert!(
            b.dispatch_chat(
                1,
                "web",
                "get_page_text",
                json!({"tabId":4}),
                None,
                Some(&intent)
            )
            .is_err()
        );
        let (requests, _) = b
            .dispatch_chat(1, "web", "list_tabs", json!({}), None, Some(&intent))
            .unwrap();
        assert_eq!(requests[0].1["auto_confirm_eligible"], false);
    }
}

#[test]
fn only_bound_observations_and_explicit_task_launch_offer_inline_approval() {
    use crate::{inference::Provider, store::taints::Receiver};
    for (name, allowed) in [
        ("list_tabs", true),
        ("scroll", true),
        ("scroll_to", true),
        ("task", true),
        ("open", false),
    ] {
        let mut b = fixture();
        let intent = Intent::desktop(if name == "task" {
            "在任务窗口打开 https://example.com/"
        } else {
            "打开 https://example.com/"
        });
        let (mut frames, _rx) = if name == "list_tabs" {
            b.dispatch_chat(1, "web", "list_tabs", json!({}), None, None)
                .unwrap()
        } else if matches!(name, "scroll" | "scroll_to") {
            list(&mut b, "web");
            b.dispatch_chat(1, "web", name, json!({"tabId":4,"deltaY":420}), None, None)
                .unwrap()
        } else {
            b.open_requested(1, "web", intent.target.as_ref().unwrap())
                .unwrap()
        };
        let original = frames[0].1.clone();
        b.mark_inline_review(&mut frames);
        assert_eq!(original, frames[0].1);
        b.set_pending_receiver_for_test(
            "web",
            Receiver::new(Provider::Local, "http://127.0.0.1:1234/v1", "fixture"),
            None,
            None,
        );
        let mut altered = frames.clone();
        altered[0].1["full_preview"] = json!("截断的详情");
        b.mark_inline_review(&mut altered);
        assert!(altered[0].1.get("browser_inline_review").is_none());
        b.mark_inline_review(&mut frames);
        let prompt = &frames[0].1;
        assert_eq!(prompt["browser_inline_review"] == true, allowed);
        assert_eq!(prompt["browser_requested_url"] == true, name == "task");
        assert_eq!(prompt["nonce_challenge"], original["nonce_challenge"]);
        assert_eq!(prompt["full_preview"], original["full_preview"]);
        assert_eq!(prompt["auto_confirm_eligible"], false);
        if allowed {
            assert!(
                prompt["browser_receiver"]
                    .as_str()
                    .unwrap()
                    .contains("fixture")
            );
            assert_eq!(prompt["risk_score"], 35);
        }
        assert_eq!(b.pending_confirmations(None).len(), 1);
    }
}

#[test]
fn independent_window_requires_exact_manual_open_and_matching_receipt() {
    let intent = Intent::detect("打开 https://example.com/，点击展开")
        .unwrap()
        .in_task_window()
        .unwrap();
    assert!(intent.task_window());
    assert!(
        intent
            .guide(Some(5), None)
            .contains("必须再次调用 get_page_text")
    );
    for denied in [
        "list_tabs",
        "create_tab",
        "close_tab",
        "navigate",
        "host_app",
        "browser_download",
        "mcp_read_resource",
    ] {
        assert!(!window_tool(denied));
    }
    for acknowledged in [false, true] {
        let mut b = fixture();
        let (requests, rx) = b
            .open_requested(1, "web", intent.target.as_ref().unwrap())
            .unwrap();
        let prompt = &requests[0].1;
        assert_eq!(prompt["browser_task_window"], true);
        assert_eq!(prompt["auto_confirm_eligible"], false);
        assert!(
            prompt["full_preview"]
                .as_str()
                .unwrap()
                .contains("共用账号")
        );
        let call = execute(&mut b, prompt);
        assert_eq!(call["params"]["task_window"], true);
        let mut data = created(5);
        data["url"] = json!("https://example.com/");
        data["task_tab"]["target"]["origin"] = json!("https://example.com");
        data["task_tab"]["target"]["url"] = data["url"].clone();
        if acknowledged {
            data["task_window"] = json!(true)
        }
        b.handle(1, &receipt(&call, data));
        assert_eq!(rx.try_recv().unwrap().is_ok(), acknowledged);
    }
}
