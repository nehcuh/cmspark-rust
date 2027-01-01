use super::LIMIT;
use super::{Authority, Binding, State, Tier};
mod boundaries;
fn binding() -> Binding {
    Binding {
        peer: 1,
        epoch: 1,
        model: "model".into(),
        endpoint: "local".into(),
    }
}
use crate::host::browser;
use crate::store::Store;
use crate::{
    host::wire::fixture::{paired, read},
    store::private_test_dir,
    tests::fixture,
};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use serde_json::{Value, json};
use std::time::Instant;
use uuid::Uuid;

fn request(state: &State, tier: Tier) -> Value {
    let mut ask = json!({"type":"native.cruise.set","id":"test","tier":tier.wire(),"expected_revision":state.revision.to_string(),"user_gesture":true});
    if tier > state.tier() {
        ask["confirmation_phrase"] = json!("我了解风险");
        ask["sites"] = json!(["https://ex.test"]);
    }
    ask
}

fn scope_case(id: &str) -> Value {
    let examples: Value =
        serde_json::from_str(include_str!("../../../../docs/design/behavior-cases.json")).unwrap();
    examples["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap()
        .clone()
}

fn scoped_request(state: &State, tier: Tier, scope: Value) -> Value {
    json!({"type":"native.cruise.set","id":"scope","tier":tier.wire(),
        "expected_revision":state.revision.to_string(),"user_gesture":true,"scope":scope})
}

#[test]
fn scope_empty_or_legacy_never_means_all_and_rejection_preserves_the_previous_grant() {
    let mut state = State::default();
    let empty = scope_case("scope.empty");
    let old = scope_case("scope.legacy");
    let all = json!({"kind":"all_supported"});
    let mut legacy = request(&state, Tier::Browser);
    legacy["sites"] = old["given"]["legacy"]["sites"].clone();
    assert!(state.request(binding(), &legacy).is_err());
    for invalid in [
        json!({"kind":"sites","sites":empty["given"]["sites"]}),
        json!({"kind":"all_supported","sites":[]}),
        json!({"kind":"sites"}),
        json!({"kind":"*"}),
        json!(null),
    ] {
        let ask = scoped_request(&state, Tier::Browser, invalid);
        assert_eq!(
            state.request(binding(), &ask).is_ok(),
            empty["expect"]["submitted"]
        );
        assert!(state.review().is_none());
    }
    assert_eq!(
        state.within_scope(Some("https://other.test"), None),
        old["expect"]["allSupported"]
    );
    let rejected = scope_case("scope.reject");
    let limited = json!({"kind":"sites","sites":rejected["given"]["sites"]});
    let ask = scoped_request(&state, Tier::Browser, limited.clone());
    state.request(binding(), &ask).unwrap();
    assert!(state.review_decision(state.revision, true, Some(&binding())));
    let ticket = state.ticket(&binding());
    let ask = scoped_request(&state, Tier::Browser, all.clone());
    state.request(binding(), &ask).unwrap();
    assert!(!state.within_scope(Some("https://other.test"), None));
    assert!(!state.review_decision(state.revision, false, Some(&binding())));
    assert_eq!(json!(state.active_sites()), rejected["expect"]["sites"]);
    assert_eq!(state.ticket(&binding()), ticket);
    let ask = scoped_request(&state, Tier::Browser, all);
    state.request(binding(), &ask).unwrap();
    assert!(state.review_decision(state.revision, true, Some(&binding())));
    assert_ne!(state.ticket(&binding()), ticket);
    let current = state.ticket(&binding());
    assert!(state.consume(1, current, Tier::Browser, &binding()));
    let narrow = scoped_request(&state, Tier::Browser, limited);
    state.request(binding(), &narrow).unwrap();
    assert_eq!(state.ticket(&binding()), current);
    assert!(state.review().is_none());
    assert!(state.within_scope(Some("https://example.org"), None));
    assert!(!state.within_scope(Some("https://other.test"), None));
    assert!(!state.permits_single_site_home());
    assert_eq!(state.active.unwrap().remaining, LIMIT - 1);
}

fn arm(state: &mut State, tier: Tier) -> Uuid {
    state.request(binding(), &request(state, tier)).unwrap();
    assert!(state.review_decision(state.revision, true, Some(&binding())));
    state.ticket(&binding()).unwrap()
}

#[test]
fn stale_grants_replayed_forms_and_cross_peer_requests_fail_closed() {
    let mut state = State::default();
    let req = request(&state, Tier::Full);
    {
        let mut omitted_sites = req.clone();
        omitted_sites.as_object_mut().unwrap().remove("sites");
        assert!(state.request(binding(), &omitted_sites).is_err());
        assert!(state.review().is_none());
    }
    for (field, value) in [
        ("user_gesture", json!(false)),
        ("tier", json!("anything")),
        ("approved", json!(true)),
        ("confirmation_phrase", json!("我了解风险 ")),
        ("expected_revision", json!("")),
    ] {
        let mut bad = req.clone();
        bad[field] = value;
        assert!(state.request(binding(), &bad).is_err());
        assert!(state.review().is_none());
    }
    state.request(binding(), &req).unwrap();
    assert!(state.request(binding(), &req).is_err());
    let id = state.revision;
    assert!(!state.review_decision(
        id,
        true,
        Some(&Binding {
            peer: 2,
            ..binding()
        })
    ));
    assert_eq!(state.tier(), Tier::Off);
    state
        .request(binding(), &request(&state, Tier::Full))
        .unwrap();
    assert!(!state.review_decision(
        state.revision,
        true,
        Some(&Binding {
            model: "new".into(),
            ..binding()
        })
    ));
    state
        .request(binding(), &request(&state, Tier::Full))
        .unwrap();
    state.review.as_mut().unwrap().until = Instant::now();
    assert!(!state.review_decision(state.revision, true, Some(&binding())));
    let first = arm(&mut state, Tier::Browser);
    assert!(!state.consume(2, Some(first), Tier::Browser, &binding()));
    assert!(!state.consume(1, Some(first), Tier::Full, &binding()));
    assert!(state.consume(1, Some(first), Tier::Browser, &binding()));
    let second = arm(&mut state, Tier::Protocol);
    assert!(!state.consume(1, Some(first), Tier::Browser, &binding()));
    assert!(state.consume(1, Some(second), Tier::Protocol, &binding()));
    state
        .request(binding(), &request(&state, Tier::Full))
        .unwrap();
    assert!(!state.consume(1, Some(second), Tier::Protocol, &binding()));
    assert_eq!(state.active.as_ref().unwrap().remaining, LIMIT - 1);
    state.active.as_mut().unwrap().remaining = 1;
    assert!(state.consume(1, Some(second), Tier::Full, &binding()));
    assert!(!state.consume(1, Some(second), Tier::Browser, &binding()));
    assert!(state.reap());
    let third = arm(&mut state, Tier::Full);
    state.active.as_mut().unwrap().wall_deadline = 0;
    assert!(!state.consume(1, Some(third), Tier::Browser, &binding()));
    assert!(state.reap());
    let fourth = arm(&mut state, Tier::Browser);
    state.active.as_mut().unwrap().until = Instant::now();
    assert!(state.reap());
    assert!(!state.consume(1, Some(fourth), Tier::Browser, &binding()));
}

#[gpui_kit::test]
fn paired_panel_asks_but_only_desktop_can_enable_and_downgrade_is_immediate(
    cx: &mut TestAppContext,
) {
    let root = private_test_dir();
    let (server, mut socket, peer, _rx) = paired(root.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.model.update(cx, |i, cx| i.set_value("fixture", w, cx));
            s.settings(true, w, cx);
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "test");
            // Unnegotiated v1 panel MUST NOT receive v2 cruise availability, while `config.get` works.
            s.handle_host(peer, json!({"type":"config.get","id":"before-cap"}), w, cx);
            let frame_v1 = read(&mut socket);
            assert_eq!(frame_v1["config"]["native_cruise"]["available"], false);
            assert_eq!(
                frame_v1["config"]["native_cruise"]["action_class_v2"],
                false
            );
            let ask = scoped_request(
                &s.host.cruise,
                Tier::Protocol,
                json!({"kind":"all_supported"}),
            );
            s.host
                .browser
                .negotiate_capabilities(peer, &json!({"caps":["receipt_v2","action_class_v2"]}))
                .unwrap();
            s.handle_host(peer, ask.clone(), w, cx);
            assert_eq!(read(&mut socket)["family"], "native.cruise");
            assert!(s.host.cruise.review().is_none());
            s.host
                .browser
                .negotiate_capabilities(
                    peer,
                    &json!({
                        "type": "client.capabilities",
                        "id": "cap-cruise",
                        "caps": crate::host::browser::protocol_v2::HOST_V2_CAPS
                    }),
                )
                .unwrap();
            s.handle_host(peer, json!({"type":"config.get","id":"before"}), w, cx);
            let frame = read(&mut socket);
            assert_eq!(frame["config"]["native_cruise"]["available"], true);
            assert_eq!(frame["config"]["native_cruise"]["action_class_v2"], true);
            assert_eq!(frame["config"]["native_cruise"]["grant_version"], 2);
            assert_eq!(frame["config"]["native_cruise"]["cruise_scope_v1"], true);
            s.page(crate::Page::Meetings, w, cx);
            s.handle_host(peer, ask.clone(), w, cx);
            assert!(s.page == crate::Page::Meetings);
            let status = read(&mut socket);
            assert_eq!(status["pending"], "full_protocol");
            assert_eq!(status["pending_scope"], ask["scope"]);
            assert!(status.get("scope").is_none());
            assert!(s.host.cruise.review_scope().contains("不限网站"));
            assert_eq!(status["tier"], "off");
            assert!(!s.host.tools);
            s.handle_host(peer, ask, w, cx);
            assert_eq!(read(&mut socket)["family"], "native.cruise");
        });
        w.render_frame(cx);
        assert!(w.find("cruise-approve").visible());
        w.click("cruise-approve", cx);
        assert!(app.read(cx).page == crate::Page::Meetings);
        let on = read(&mut socket);
        assert_eq!(on["tier"], "full_protocol");
        assert_eq!(on["scope"], json!({"kind":"all_supported"}));
        assert_eq!(on["remaining"], LIMIT);
        app.update(cx, |s, cx| {
            assert!(s.host.tools);
            s.handle_host(peer, request(&s.host.cruise, Tier::Browser), w, cx);
            assert_eq!(read(&mut socket)["tier"], "browser");
            s.handle_host(peer, request(&s.host.cruise, Tier::Full), w, cx);
            let pending = read(&mut socket);
            assert_eq!(pending["tier"], "browser");
            let old = s.host.cruise.revision;
            s.handle_host(peer, request(&s.host.cruise, Tier::Off), w, cx);
            assert_eq!(read(&mut socket)["tier"], "off");
            s.review_cruise(old, true, cx);
            assert_eq!(read(&mut socket)["tier"], "off");
            s.handle_host(peer, request(&s.host.cruise, Tier::Full), w, cx);
            assert_eq!(read(&mut socket)["pending"], "full");
            s.toggle_host_tools();
            assert!(s.host.cruise.review().is_none());
            assert_eq!(s.host.cruise.tier(), Tier::Off);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn live_status_routes_cruise_and_conversation_approvals_without_losing_drafts(
    cx: &mut TestAppContext,
) {
    let root = private_test_dir();
    let (server, mut socket, peer, _rx) = paired(root.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.model.update(cx, |i, cx| i.set_value("fixture", w, cx));
            s.settings(true, w, cx);
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "test");
            s.host
                .browser
                .negotiate_capabilities(peer, &json!({"caps":browser::protocol_v2::HOST_V2_CAPS}))
                .unwrap();
            s.toggle_host_tools();
            s.page(crate::Page::Chat, w, cx);
            s.set_input("留在原对话的草稿".into(), w, cx);
            s.collapsed = true;
            s.drawer = true;
            let ask = scoped_request(
                &s.host.cruise,
                Tier::Browser,
                json!({"kind":"all_supported"}),
            );
            s.handle_host(peer, ask, w, cx);
            assert_eq!(read(&mut socket)["pending"], "browser");
        });
        w.render_frame(cx);
        assert_eq!(app.read(cx).live_status_counts(), (1, 0));
        w.click("sidebar-live-status", cx);
        w.render_frame(cx);
        assert!(app.read(cx).page == crate::Page::Chat);
        assert!(!app.read(cx).drawer);
        assert_eq!(
            app.read(cx).input.read(cx).value().as_ref(),
            "留在原对话的草稿"
        );
        assert!(w.find("cruise-approve").visible());
        w.click("cruise-deny", cx);
        w.render_frame(cx);
        assert!(read(&mut socket)["pending"].is_null());
        assert_eq!(app.read(cx).live_status_counts(), (0, 0));
        let _reply = app.update(cx, |s, cx| {
            let ask = scoped_request(&s.host.cruise, Tier::Full, json!({"kind":"all_supported"}));
            s.handle_host(peer, ask, w, cx);
            assert_eq!(read(&mut socket)["pending"], "full");
            let db = s.local.as_mut().unwrap();
            db.host_create(&json!({"id":"pending-order","alias":"核对订单"}))
                .unwrap();
            let row = db.host_id("pending-order", false).unwrap();
            let req = db.host_begin(row, "核对订单", None, None).unwrap();
            db.start_operation(req.ticket, "list_tabs").unwrap();
            s.host.track(db, req.ticket, Some(peer), false);
            let (_, reply) = s
                .host
                .browser_dispatch_for_test(peer, "pending-order", "list_tabs", json!({}))
                .unwrap();
            cx.notify();
            reply
        });
        w.render_frame(cx);
        assert_eq!(app.read(cx).live_status_counts().0, 2);
        w.click("header-live-status", cx);
        w.render_frame(cx);
        assert_eq!(
            app.read(cx).desktop_confirmation_thread(),
            Some("pending-order")
        );
        assert!(w.find("desktop-confirm-deny").visible());
        assert!(w.find("cruise-deny").visible());
        app.update(cx, |s, cx| {
            // The UI must discard stale cards even before the next host timer tick.
            s.host.cruise.review.as_mut().unwrap().until = Instant::now();
            cx.notify();
        });
        w.render_frame(cx);
        assert_eq!(app.read(cx).live_status_counts().0, 1);
        assert!(w.try_find("cruise-deny").is_none());
        assert!(w.find("desktop-confirm-deny").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn manual_review_can_be_cancelled_or_approved_but_never_creates_a_cruise(cx: &mut TestAppContext) {
    let root = private_test_dir();
    let (server, mut socket, peer, _rx) = paired(root.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window,|_,w,cx|{
        app.update(cx,|s,cx|{
            s.model.update(cx, |i,cx|i.set_value("fixture",w,cx));
            s.settings(true,w,cx);
            s.host.server=Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer,"panel","test");
            s.host.browser.negotiate_capabilities(peer,&json!({"type":"client.capabilities","id":"cap","caps":crate::host::browser::protocol_v2::HOST_V2_CAPS})).unwrap();
            let ask=|state:&State|json!({"type":"native.cruise.ask_each","id":"manual","user_gesture":true,"expected_revision":state.revision.to_string()});
            let request0=ask(&s.host.cruise);
            for (field,value) in [("tier",json!("full")),("user_gesture",json!(false)),("scope",json!({"kind":"all_supported"}))] {
                let mut invalid=request0.clone();
                invalid[field]=value;
                s.handle_host(peer,invalid,w,cx);
                assert_eq!(read(&mut socket)["type"],"error");
                assert!(s.host.cruise.review().is_none());
            }
            s.handle_host(peer,request0.clone(),w,cx);
            let status=read(&mut socket);
            assert_eq!(status["confirm_each_v1"],true);
            assert_eq!(status["pending_each"],true);
            assert!(status["pending"].is_null() && status.get("pending_scope").is_none());
            assert!(!s.host.tools);
            let old=s.host.cruise.revision;
            s.handle_host(peer,request(&s.host.cruise,Tier::Off),w,cx);
            assert_eq!(read(&mut socket)["pending_each"],false);
            s.review_cruise(old,true,cx);
            assert_eq!(read(&mut socket)["tools_enabled"],false);
            s.handle_host(peer,request0,w,cx);
            assert_eq!(read(&mut socket)["type"],"error");
            s.handle_host(peer,ask(&s.host.cruise),w,cx);
            assert_eq!(read(&mut socket)["pending_each"],true);
        });
        w.render_frame(cx);
        assert_eq!(app.read(cx).live_status_counts().0, 1);
        w.click("cruise-approve",cx);
        let approved=read(&mut socket);
        assert_eq!(approved["tools_enabled"],true);
        assert_eq!(approved["tier"],"off");
        assert_eq!(approved["remaining"],0);
        assert_eq!(approved["pending_each"],false);
        assert!(approved.get("scope").is_none());
        assert!(app.read(cx).current_cruise_ticket(peer).is_none());
        assert_eq!(app.read(cx).live_status_counts().0, 0);
    }).unwrap();
}

#[gpui_kit::test]
fn first_read_grants_require_an_explicit_current_review_and_never_grant_files_or_images(
    cx: &mut TestAppContext,
) {
    use crate::store::taints::DataCategory::*;
    for action in ["取消", "过期", "保存授权并批准"] {
        let root = private_test_dir();
        let (server, mut socket, peer, _rx) = paired(root.path(), false);
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_,w,cx| {
            app.update(cx, |s,cx| {
                s.model.update(cx,|i,cx|i.set_value("fixture",w,cx));
                s.settings(true,w,cx);
                s.host.server=Some(server);
                s.host.peers.insert(peer);
                s.host.browser.connect(peer,"panel","test");
                s.host.browser.negotiate_capabilities(peer,&json!({"type":"client.capabilities","id":"cap","caps":crate::host::browser::protocol_v2::HOST_V2_CAPS})).unwrap();
                let ask=scoped_request(&s.host.cruise,Tier::Browser,json!({"kind":"all_supported"}));
                s.handle_host(peer,ask,w,cx);
                assert_eq!(read(&mut socket)["pending"],"browser");
            });
            w.render_frame(cx);
            w.click("cruise-approve-with-reading",cx);
        }).unwrap();
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        if action == "过期" {
            cx.update(|cx| {
                app.update(cx, |s, _| {
                    s.host.cruise.review.as_mut().unwrap().until = Instant::now()
                })
            });
        }
        cx.simulate_prompt_answer(if action == "取消" {
            "取消"
        } else {
            "保存授权并批准"
        });
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            let r = s.current_receiver().unwrap();
            let grants = s.local.as_ref().unwrap().receiver_grants(&r).unwrap();
            let accepted = action == "保存授权并批准";
            assert_eq!(s.host.cruise.tier() == Tier::Browser, accepted);
            assert_eq!(s.host.tools, accepted);
            for cat in [TabMetadataDisclosure, LoggedInChromeRead] {
                assert_eq!(grants.permits_category(&r, cat), accepted);
            }
            for cat in [PublicResearch, VisualFrames, LocalFilesDisclosure] {
                assert!(!grants.permits_category(&r, cat));
            }
        });
    }
}

#[test]
fn auto_dispatch_still_binds_receipt_peer_and_retains_manual_private_actions() {
    let root = private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let mut state = State::default();
    let mut browser = browser::Browser::new();
    browser.connect(1, "panel", "test");
    let ticket = arm(&mut state, Tier::Full);
    let mut run = |b: &mut browser::Browser, tool: &str, args: Value| {
        b.dispatch_scoped(
            1,
            "thread",
            tool,
            args,
            Some(Authority {
                live: binding(),
                ticket,
                state: &mut state,
                db: &db,
            }),
        )
        .unwrap()
    };
    // Per `docs/ROADMAP.md §3.3C`, site-limited cruise never auto-lists all tabs.
    let (frames, rx) = run(&mut browser, "list_tabs", json!({}));
    let prompt = &frames[0].1;
    assert_eq!(prompt["type"], "security.confirmation.request");
    let exec_frames = browser.handle(
        1,
        &json!({
            "type": "security.confirmation.response",
            "approved": true,
            "confirmation_id": prompt["confirmation_id"],
            "nonce_response": prompt["nonce_challenge"]
        }),
    );
    let action = &exec_frames[1].1;
    assert_eq!(action["type"], "tool.execute");
    let result = json!({"type":"tool.result","tool_call_id":action["tool_call_id"],
        "result":{"success":true,"data":[{"id":4,"url":"https://ex.test/","title":"Example","navigation_key":"a".repeat(64)}]}});
    browser.handle(2, &result);
    assert!(rx.is_empty());
    browser.handle(1, &result);
    assert_eq!(
        rx.try_recv().unwrap().unwrap()["data"][0]["origin"],
        "https://ex.test"
    );
    let (frames, rx) = run(&mut browser, "get_page_text", json!({"tabId":4}));
    assert_eq!(frames[0].1["type"], "tool.execute");
    assert_eq!(frames[0].1["navigation_key"], "a".repeat(64));
    browser.stop("thread");
    assert!(rx.try_recv().unwrap().is_err());
    // Stopping retains the tab lock until the in-flight receipt drains.
    assert!(browser.busy_for("thread"));
    browser.handle(1,&json!({"type":"tool.result","tool_call_id":frames[0].1["tool_call_id"],"result":{"success":false}}));
    assert!(!browser.busy_for("thread"));
    let (frames, _rx) = run(&mut browser, "search_knowledge", json!({"query":"topic"}));
    assert_eq!(frames[0].1["type"], "security.confirmation.request");
    assert_eq!(state.active.as_ref().unwrap().remaining, LIMIT - 1);
}

#[test]
fn protocol_requires_a_current_exact_visible_link_and_never_accepts_a_model_address() {
    for (tier, target, valid) in [
        (Tier::Browser, "mailto:abc@demo.test", true),
        (Tier::Full, "mailto:abc@demo.test", true),
        (Tier::Protocol, "mailto:abc@demo.test", true),
        (Tier::Protocol, "mailto:abc@demo.test?body=x", false),
        (
            Tier::Protocol,
            "mailto:abc@demo.test%0D%0ABcc:xyz@test.com",
            false,
        ),
        (Tier::Protocol, "mailto:abc@demo.test,xyz@test.com", false),
        (Tier::Protocol, "file:///abc", false),
    ] {
        let root = private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let mut state = State::default();
        let ticket = arm(&mut state, tier);
        let mut b = browser::Browser::new();
        b.connect(1, "panel", "test");
        let mut run = |b: &mut browser::Browser, name: &str, args: Value| {
            b.dispatch_scoped(
                1,
                "thread",
                name,
                args,
                Some(Authority {
                    live: binding(),
                    ticket,
                    state: &mut state,
                    db: &db,
                }),
            )
        };
        let (frames, rx) = run(&mut b, "list_tabs", json!({})).unwrap();
        assert_eq!(frames[0].1["type"], "security.confirmation.request");
        let list_exec = b.handle(
            1,
            &json!({
                "type": "security.confirmation.response",
                "approved": true,
                "confirmation_id": frames[0].1["confirmation_id"],
                "nonce_response": frames[0].1["nonce_challenge"]
            }),
        );
        b.handle(1,&json!({"type":"tool.result","tool_call_id":list_exec[1].1["tool_call_id"],"result":{"success":true,"data":[{"id":4,"url":"https://ex.test/","navigation_key":"a".repeat(64),"active":true,"mailto_links":true}]}}));
        rx.try_recv().unwrap().unwrap();
        let (frames, rx) = run(&mut b, "get_interactive_snapshot", json!({"tabId":4})).unwrap();
        assert_eq!(frames[0].1["type"], "tool.execute");
        assert_eq!(frames[0].1["params"]["mailto_links"], true);
        let id = Uuid::new_v4().to_string();
        b.handle(1,&json!({"type":"tool.result","tool_call_id":frames[0].1["tool_call_id"],"result":{"success":true,"data":{"snapshot_id":id,"expires_in_ms":30000,"complete":true,
            "rows":[{"id":1,"role":"link","label":"Email","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false,"mailto_url":target}]}}}));
        let data = rx.try_recv().unwrap();
        assert_eq!(data.is_ok(), valid);
        if !valid {
            continue;
        }
        let data = data.unwrap();
        assert_eq!(data["data"]["rows"][0]["mailto"], true);
        assert!(!data.to_string().contains(target));
        let args = json!({"tabId":4,"snapshot_id":id,"element_id":1,"open_mailto":true});
        let mut injected = args.clone();
        injected["target_url"] = json!("mailto:other@test.test");
        assert!(run(&mut b, "navigate", injected).is_err());
        let mut click = args.clone();
        click.as_object_mut().unwrap().remove("open_mailto");
        assert!(run(&mut b, "click", click).is_err());
        let result = run(&mut b, "navigate", args.clone());
        if tier != Tier::Protocol {
            assert!(result.is_err());
            continue;
        }
        let (frames, rx) = result.unwrap();
        let prompt = &frames[0].1;
        // Per `docs/ROADMAP.md §3.3C`, `ExternalProtocolOrDownload` (`open_mailto`) ALWAYS
        // requires per-action confirmation even when `Tier::Protocol` is armed!
        assert_eq!(prompt["type"], "security.confirmation.request");
        assert_eq!(prompt["action_class"], "ExternalProtocolOrDownload");
        let exec_frames = b.handle(
            1,
            &json!({
                "type": "security.confirmation.response",
                "approved": true,
                "confirmation_id": prompt["confirmation_id"],
                "nonce_response": prompt["nonce_challenge"]
            }),
        );
        let call = &exec_frames[1].1;
        assert_eq!(call["type"], "tool.execute");
        assert_eq!(call["params"]["target_url"], target);
        b.handle(1,&json!({"type":"tool.result","tool_call_id":call["tool_call_id"],"result":{"success":true,"data":{"dispatched":"navigate","target_url":target,"locator_kind":"snapshot","effect_verified":false}}}));
        let receipt = rx.try_recv().unwrap().unwrap();
        assert_eq!(receipt["data"]["effect_verified"], false);
        assert!(!receipt.to_string().contains(target));
        assert!(run(&mut b, "navigate", args).is_err());
    }
}

#[test]
fn origin_allowlist_never_authorizes_unlisted_sites_or_all_tab_titles() {
    let mut state = State::default();
    let mut ask = request(&state, Tier::Protocol);
    for bad in [
        json!(null),
        json!([]),
        json!(["https://example.com/"]),
        json!(["https://example.com#test"]),
        json!(["http://example.com"]),
        json!(["https://*.example.com"]),
        json!(["https://a@example.com"]),
        json!(["https://EXAMPLE.com"]),
        json!(["https://ex.test", "https://ex.test"]),
    ] {
        ask["sites"] = bad.clone();
        assert!(state.request(binding(), &ask).is_err(), "{bad}");
    }
    ask["sites"] = json!(["https://example.com", "https://second.test:8443"]);
    state.request(binding(), &ask).unwrap();
    assert!(state.review_decision(state.revision, true, Some(&binding())));
    assert!(!state.within_scope(None, None));
    assert!(state.within_scope(
        Some("https://example.com"),
        Some("https://second.test:8443/path")
    ));
    assert!(!state.within_scope(
        Some("https://example.com"),
        Some("https://second.test/path")
    ));
    for host in [
        "https://example.com.evil.test",
        "http://example.com",
        "https://www.example.com",
        "https://example.com:8443",
    ] {
        assert!(!state.within_scope(Some(host), None));
    }
    state
        .request(binding(), &request(&state, Tier::Browser))
        .unwrap();
    assert_eq!(state.active_sites().len(), 2);
    let root = private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let mut b = browser::Browser::new();
    b.connect(1, "panel", "test");
    let ticket = state.ticket(&binding()).unwrap();
    let mut run = |b: &mut browser::Browser, name: &str, args: Value| {
        b.dispatch_scoped(
            1,
            "thread",
            name,
            args,
            Some(Authority {
                live: binding(),
                ticket,
                state: &mut state,
                db: &db,
            }),
        )
        .unwrap()
    };
    let (frames, _rx) = run(&mut b, "list_tabs", json!({}));
    assert_eq!(frames[0].1["type"], "security.confirmation.request");
    assert_eq!(state.active.as_ref().unwrap().remaining, LIMIT);
}

#[test]
fn an_in_progress_turn_loses_permission_to_click_immediately_on_downgrade() {
    for tier in [Tier::Full, Tier::Browser, Tier::Off] {
        let root = private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let mut state = State::default();
        // Per `docs/ROADMAP.md §3.3C`: site-limited cruise only auto-allows scoped
        // `ScrollAndRead` / `SameOriginLinkFollow` within approved sites, loses auto
        // permission immediately on downgrade to `Tier::Off`, and ALWAYS requires
        // per-action confirmation for `list_tabs`, `SubmitOrCommit` (`click`),
        // `InputEdit` (`type`), and siteless local `thread_recall`.
        let mut ask_full = request(&state, Tier::Full);
        ask_full["sites"] = json!(["https://example.test"]);
        state.request(binding(), &ask_full).unwrap();
        assert!(state.review_decision(state.revision, true, Some(&binding())));
        let ticket = state.ticket(&binding()).unwrap();
        let mut b = browser::Browser::new();
        b.connect(1, "panel", "test");
        let run = |b: &mut browser::Browser, state: &mut State, name: &str, args: Value| {
            b.dispatch_scoped(
                1,
                "thread",
                name,
                args,
                Some(Authority {
                    live: binding(),
                    ticket,
                    state,
                    db: &db,
                }),
            )
            .unwrap()
        };
        let (frames, rx) = run(&mut b, &mut state, "list_tabs", json!({}));
        assert_eq!(frames[0].1["type"], "security.confirmation.request");
        let list_exec = b.handle(
            1,
            &json!({
                "type": "security.confirmation.response",
                "approved": true,
                "confirmation_id": frames[0].1["confirmation_id"],
                "nonce_response": frames[0].1["nonce_challenge"]
            }),
        );
        b.handle(1,&json!({"type":"tool.result","tool_call_id":list_exec[1].1["tool_call_id"],"result":{"success":true,"data":[{"id":4,"url":"https://example.test/","navigation_key":"a".repeat(64),"active":true}]}}));
        rx.try_recv().unwrap().unwrap();
        let (frames, rx) = run(
            &mut b,
            &mut state,
            "get_interactive_snapshot",
            json!({"tabId":4}),
        );
        assert_eq!(frames[0].1["type"], "tool.execute");
        let id = Uuid::new_v4().to_string();
        b.handle(1,&json!({"type":"tool.result","tool_call_id":frames[0].1["tool_call_id"],"result":{"success":true,"data":{"snapshot_id":id,"expires_in_ms":30000,"complete":true,
          "rows":[
            {"id":1,"role":"button","label":"Apply","state":"ready","can_click":true,"can_type":false,"ambiguous":false},
            {"id":2,"role":"textbox","label":"Query","state":"empty","can_click":true,"can_type":true,"ambiguous":false}
          ]}}}));
        rx.try_recv().unwrap().unwrap();
        if tier != Tier::Full {
            state.request(binding(), &request(&state, tier)).unwrap();
        }
        // `SubmitOrCommit` (`click`) ALWAYS requires confirmation even at `Tier::Full`!
        let (click_frames, click_rx) = run(
            &mut b,
            &mut state,
            "click",
            json!({"tabId":4,"snapshot_id":id,"element_id":1}),
        );
        assert_eq!(click_frames[0].1["type"], "security.confirmation.request");
        b.handle(
            1,
            &json!({
                "type": "security.confirmation.response",
                "approved": false,
                "confirmation_id": click_frames[0].1["confirmation_id"],
                "nonce_response": click_frames[0].1["nonce_challenge"]
            }),
        );
        let _ = click_rx.try_recv();
        // Re-seed snapshot: auto-runs on the allowed site at `Tier::Full`/`Tier::Browser`,
        // and IMMEDIATELY loses auto-permission on downgrade to `Tier::Off`!
        let (frames, rx) = run(
            &mut b,
            &mut state,
            "get_interactive_snapshot",
            json!({"tabId":4}),
        );
        let snap_call = if tier == Tier::Off {
            assert_eq!(frames[0].1["type"], "security.confirmation.request");
            b.handle(
                1,
                &json!({
                    "type": "security.confirmation.response",
                    "approved": true,
                    "confirmation_id": frames[0].1["confirmation_id"],
                    "nonce_response": frames[0].1["nonce_challenge"]
                }),
            )[1]
            .1
            .clone()
        } else {
            assert_eq!(frames[0].1["type"], "tool.execute");
            frames[0].1.clone()
        };
        let id2 = Uuid::new_v4().to_string();
        b.handle(1,&json!({"type":"tool.result","tool_call_id":snap_call["tool_call_id"],"result":{"success":true,"data":{"snapshot_id":id2,"expires_in_ms":30000,"complete":true,
          "rows":[{"id":1,"role":"textbox","label":"Query","state":"empty","can_click":true,"can_type":true,"ambiguous":false}]}}}));
        rx.try_recv().unwrap().unwrap();
        let (type_frames, type_rx) = run(
            &mut b,
            &mut state,
            "type",
            json!({"tabId":4,"snapshot_id":id2,"element_id":1,"value":"rust"}),
        );
        assert_eq!(type_frames[0].1["type"], "security.confirmation.request");
        b.handle(
            1,
            &json!({
                "type": "security.confirmation.response",
                "approved": false,
                "confirmation_id": type_frames[0].1["confirmation_id"],
                "nonce_response": type_frames[0].1["nonce_challenge"]
            }),
        );
        let _ = type_rx.try_recv();
        // Siteless local `thread_recall` requires per-action confirmation under site-limited cruise.
        let (frames, _rx) = run(&mut b, &mut state, "thread_recall", json!({"query":"rust"}));
        assert_eq!(frames[0].1["type"], "security.confirmation.request");
        if tier == Tier::Off {
            assert!(state.active.is_none());
        } else {
            assert_eq!(state.active.as_ref().unwrap().remaining, LIMIT - 2);
        }
    }
}
