//! Only an ephemeral loopback WS panel and synthetic model data. The remote
//! profile below exercises planning and approval without making an HTTP call.
use super::Ready;
use crate::{
    Event, Page, Workspace,
    host::{
        Outcome, ToolRequest,
        wire::{
            Update,
            fixture::{connect, paired, read},
        },
    },
    inference::{Provider, tests::serve_on},
    store::{Request, private_test_dir},
    tests::fixture,
};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use serde_json::{Value, json};
use std::{
    io::Write,
    net::TcpStream,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use tungstenite::WebSocket;

pub(super) fn connected(peer: u64) -> Update {
    Update::Connect {
        peer,
        surface: "panel",
        client_instance_id: format!("fixture-{peer}"),
    }
}

pub(super) fn next(socket: &mut WebSocket<TcpStream>, kind: &str) -> Value {
    for _ in 0..24 {
        let frame = read(socket);
        if frame["type"] == kind {
            return frame;
        }
        assert_ne!(
            frame["type"], "tool.execute",
            "unexpected browser execution"
        );
    }
    panic!("missing {kind}");
}

pub(super) fn event(rx: &async_channel::Receiver<Event>) -> Event {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let Ok(ev) = rx.try_recv() {
            if matches!(ev, Event::Task(..)) {
                continue;
            }
            return ev;
        }
        assert!(
            Instant::now() < deadline,
            "web worker did not report completion"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub(super) fn approve(frame: &Value) -> Value {
    json!({"type":"security.confirmation.response","approved":true,
        "nonce_response":frame["nonce_challenge"],"confirmation_id":frame["confirmation_id"]})
}

#[gpui_kit::test]
fn losing_exclusivity_or_stopping_releases_the_blocked_worker_and_retry_only_edits(
    cx: &mut TestAppContext,
) {
    for action in [
        "disconnect",
        "second",
        "transient",
        "stop",
        "disable",
        "deny-batch",
    ] {
        let dir = private_test_dir();
        let (server, mut socket, peer, wire_events) = paired(dir.path(), false);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (base, model) = serve_on(listener.try_clone().unwrap(), |socket, _, bytes| {
            let request: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(request["stream"], false);
            assert!(
                request["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|t| t["function"]["name"] == "list_tabs")
            );
            let answer = json!({"choices":[{"finish_reason":"tool_calls","message":{
                "role":"assistant","content":null,"tool_calls":[{"id":"read","type":"function",
                "function":{"name":"list_tabs","arguments":"{}"}},{"id":"second","type":"function",
                "function":{"name":"list_tabs","arguments":"{}"}}]
            }}]})
            .to_string();
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",answer.len()).unwrap();
        });
        let (window, app) = fixture(cx, false);
        let question = "查看前三项";
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Settings, w, cx);
                s.base.update(cx, |v, cx| v.set_value(base, w, cx));
                s.address_changed(w, cx);
                s.model.update(cx, |v, cx| v.set_value("fixture", w, cx));
                s.settings(true, w, cx);
                if let (Some(db), Some(receiver)) = (&s.local, s.current_receiver()) {
                    let _ = db.grant_receiver_category(
                        &receiver,
                        crate::store::taints::DataCategory::TabMetadataDisclosure,
                    );
                    let _ = db.grant_receiver_category(
                        &receiver,
                        crate::store::taints::DataCategory::LoggedInChromeRead,
                    );
                }
                s.host.server = Some(server);
                s.host_event(connected(peer), w, cx);
                s.toggle_host_tools();
                // Internal UI roles have no privileged wire identity.
                s.host.browser.connect(0, "summoner", "internal");
                s.host.browser.connect(u64::MAX, "tray", "internal-tray");
                assert_eq!(s.web_ready(), Ready::Browser);

                // Deliver production worker events on GPUI's deterministic test executor.
                let (tx, events) = async_channel::bounded(12);
                let ui = std::mem::replace(&mut s.tx, tx);
                s.set_input(question.into(), w, cx);
                s.submit_web(w, cx);
                assert!(s.web_active() && s.sending());
                let mut request = event(&events);
                if matches!(request, Event::PreflightBatch(_)) {
                    s.receive(request, w, cx);
                    request = event(&events);
                }
                let Event::Tool(ref tool) = request else {
                    panic!("missing tool")
                };
                let ticket = tool.ticket;
                s.receive(request, w, cx);
                let prompt = next(&mut socket, "security.confirmation.request");
                let thread = prompt["thread_id"].as_str().unwrap();
                assert!(s.host.browser.busy_for(thread));
                assert!(s.cache.pending.contains(&ticket));
                assert_eq!(
                    s.host_submit(
                        peer,
                        &json!({"type":"chat.create","thread_id":thread,
                    "message":"queued","enqueue":true}),
                        cx,
                        None
                    )
                    .unwrap_err(),
                    "desktop_turn"
                );
                match action {
                    "disconnect" => {
                        s.host.server.as_ref().unwrap().disconnect(peer);
                        s.host_event(Update::Disconnect(peer), w, cx);
                    }
                    "second" | "transient" => {
                        let (other, id) =
                            connect(s.host.server.as_ref().unwrap(), &wire_events, false);
                        assert_eq!(s.web_ready(), Ready::Connect);
                        if action == "transient" {
                            // The short-lived second socket disappears before Connect.
                            s.host.server.as_ref().unwrap().disconnect(id);
                            assert!(s.host.single_panel().is_some());
                        }
                        s.host_event(connected(id), w, cx);
                        assert_eq!(
                            s.web_ready(),
                            if action == "second" {
                                Ready::Connect
                            } else {
                                Ready::Browser
                            }
                        );
                        drop(other);
                    }
                    "deny-batch" => {
                        let mut response=approve(&prompt);
                        response["approved"]=json!(false);
                        s.handle_host(peer,response,w,cx);
                        let receipt = event(&events);
                        assert!(matches!(receipt,Event::ToolReceipt(t,_,crate::store::diagnostics::Outcome::Denied,_) if t==ticket));
                        s.receive(receipt,w,cx);
                        // No second tool event or tool-free follow-up request before Done.
                        let done=event(&events);
                        assert!(matches!(&done,Event::Done(t,Err(e)) if *t==ticket && e.contains("网页任务已拒绝")));
                        s.receive(done,w,cx);
                        while let Ok(ev) = events.try_recv() {
                            assert!(matches!(ev, Event::Task(..)), "unexpected trailing event");
                        }
                        assert!(events.is_empty());
                    }
                    "stop" => s.stop_selected(cx),
                    "disable" => s.toggle_host_tools(),
                    _ => unreachable!(),
                }
                assert!(!s.web_active() && !s.sending() && !s.host.browser.busy_for(thread));
                assert!(!s.host.live.contains_key(&ticket) && !s.cache.pending.contains(&ticket));
                assert!(
                    s.host
                        .browser
                        .confirm_target(peer, &approve(&prompt))
                        .is_none()
                );
                assert!(s.host.browser.handle(peer, &approve(&prompt)).is_empty());
                if action != "deny-batch" {
                    let receipt = event(&events);
                    assert!(matches!(receipt, Event::ToolReceipt(t, _, _, _) if t == ticket));
                    s.receive(receipt, w, cx);
                    let done = event(&events);
                    assert!(matches!(done, Event::Done(t, Err(_)) if t == ticket));
                    s.receive(done, w, cx);
                }
                s.tx = ui;
                let db = s.local.as_mut().unwrap();
                db.select(db.selected).unwrap();
                let last = db.lines.last().unwrap();
                assert!(last.desktop_web && !matches!(last.state.as_str(), "" | "live"));
                assert!(db.begin(question, true).is_err());
            });
            w.render_frame(cx);
            assert_eq!(w.find("retry").label(), Some("重新编辑网页任务"));
            w.click("retry", cx);
            let s = app.read(cx);
            assert!(s.web_open() && !s.sending());
            assert_eq!(s.input.read(cx).value().as_str(), question);
            assert_eq!(s.local.as_ref().unwrap().lines.len(), 2);
        })
        .unwrap();
        model.join().unwrap();
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

// Simulate only inference. The selected row, approval gate, socket dispatch,
// and result handling all come from the same path as desktop chat.
fn waiting(
    s: &mut Workspace,
    socket: &mut WebSocket<TcpStream>,
    question: &str,
) -> (Request, async_channel::Receiver<Outcome>, Value) {
    let plan = s.web_plan(&s.active_endpoint().unwrap()).unwrap();
    let db = s.local.as_mut().unwrap();
    let request = db.begin_web(question).unwrap();
    let thread = db.public_id(db.selected).unwrap();
    s.host.bind_web(db, request.ticket, &plan).unwrap();
    s.host.live.get_mut(&request.ticket).unwrap().tools_offered = true;
    let (reply, rx) = async_channel::bounded(1);
    s.dispatch_tool_event(ToolRequest::new_for_test(
        request.ticket,
        "list_tabs",
        json!({}),
        reply,
    ));
    let pending = rx.try_recv().unwrap().unwrap();
    let prompt = next(socket, "security.confirmation.request");
    assert_eq!(prompt["thread_id"], thread);
    assert!(pending.is_empty() && s.web_active() && s.sending());
    (request, pending, prompt)
}

#[gpui_kit::test]
fn remote_read_grant_limits_schema_shows_recipient_and_revokes_pending_work(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let (server, mut socket, peer, _events) = paired(dir.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.select_provider(Provider::OpenAi, w, cx);
            s.base
                .update(cx, |v, cx| v.set_value("https://provider.test/v1", w, cx));
            s.address_changed(w, cx);
            s.key.update(cx, |v, cx| v.set_value("fixture-key", w, cx));
            s.model
                .update(cx, |v, cx| v.set_value("fixture-model", w, cx));
            s.toggle_approval(w, cx);
            s.settings(true, w, cx);
            s.host.server = Some(server);
            s.host_event(connected(peer), w, cx);
            s.toggle_host_remote(cx);
            assert_eq!(s.web_ready(), Ready::Remote);
            let dest = s.active_endpoint().unwrap();
            assert!(s.web_plan(&dest).is_err());

            s.toggle_remote_read(cx);
            assert_eq!(s.web_ready(), Ready::Read);
            let original = std::mem::replace(&mut s.chosen, "other-model".into());
            assert!(!s.remote_read_enabled());
            assert!(s.web_plan(&dest).is_err());
            s.chosen = original;
            let plan = s.web_plan(&dest).unwrap();
            assert!(plan.remote.is_some());
            let mut names = plan
                .tools
                .iter()
                .map(|t| t["function"]["name"].as_str().unwrap())
                .collect::<Vec<_>>();
            names.sort_unstable();
            assert_eq!(
                names,
                [
                    "get_element_info",
                    "get_interactive_snapshot",
                    "get_page_text",
                    "get_visible_page_structure",
                    "list_tabs"
                ]
            );
            for def in &plan.tools {
                let params = &def["function"]["parameters"];
                let p = &params["properties"];
                assert!(p.get("review_comparison").is_none());
                if def["function"]["name"] == "get_element_info" {
                    assert_eq!(params["additionalProperties"], false);
                    assert_eq!(
                        params["required"],
                        json!(["tabId", "snapshot_id", "element_id"])
                    );
                    assert!(p.get("text").is_none() && p.get("exact").is_none());
                    assert_eq!(p.as_object().unwrap().len(), 3);
                }
            }
            let (req, rx, prompt) = waiting(s, &mut socket, "查看标签页");
            assert_eq!(prompt["worker_role_label"], "发送到远程模型");
            let review = prompt["full_preview"].as_str().unwrap();
            assert!(
                review.contains("fixture-model")
                    && review.contains(dest.base())
                    && !review.contains("fixture-key")
            );
            assert_eq!(prompt["full_preview"], prompt["code_preview"]);
            s.toggle_remote_read(cx);
            assert!(req.cancel.load(Ordering::Acquire));
            assert!(rx.try_recv().unwrap().is_err());
            assert!(!s.sending() && !s.web_active());
            assert_eq!(s.web_ready(), Ready::Remote);
            s.toggle_remote_read(cx);
            assert!(s.host.reader(peer) != plan.remote);
            let db = s.local.as_ref().unwrap();
            let rev =
                db.host_config(&json!({"type":"config.get"})).response["config_revision"].clone();
            let create = db.host_config(&json!({
                "type":"model.center.save","id":"model-center-1","config_revision":rev,
                "action":{"kind":"create","name":"A","provider":{
                    "protocol":"openai","base_url":"http://127.0.0.1:8999/v1","model_name":"local"
                }}
            }));
            let id = &create.response["model_center"]["profiles"][0]["id"];
            assert!(id.is_string());
            db.host_update(
                db.selected,
                &json!({"updates":{"config_override":{"profile_id":id}}}),
            )
            .unwrap();
            assert!(s.web_plan(&dest).is_err_and(|e| e.contains("接收模型")));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn main_editor_submission_uses_only_the_selected_window_and_exact_typed_address(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let (server, mut socket, peer, _events) = paired(dir.path(), false);
    let (window, app) = fixture(cx, true);
    let (tx, events) = async_channel::bounded(20);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.model.update(cx, |v, cx| v.set_value("fixture", w, cx));
            s.settings(true, w, cx);
            s.page(Page::Chat, w, cx);
            s.host.server = Some(server);
            s.host_event(connected(peer), w, cx);
            s.toggle_host_tools();
            let receiver = s.current_receiver().unwrap();
            for category in [
                crate::store::taints::DataCategory::TabMetadataDisclosure,
                crate::store::taints::DataCategory::LoggedInChromeRead,
            ] {
                s.local.as_ref().unwrap().grant_receiver_category(&receiver, category).unwrap();
            }
            assert_eq!(s.web_ready(), Ready::Browser);
            s.tx = tx;
        });
        w.render_frame(cx);
        w.click("web-task-window", cx);
        w.render_frame(cx);
        w.click("composer", cx);
        w.input("读取当前页", cx);
        w.render_frame(cx);
        w.click("submit", cx);
        w.render_frame(cx);
        assert!(!app.read(cx).sending());
        assert_eq!(app.read(cx).input.read(cx).value().as_str(), "读取当前页");
        assert!(app.read(cx).background_web_selected());
        let body = "打开 https://example.com/";
        app.update(cx, |s, cx| s.set_input(body.into(), w, cx));
        w.render_frame(cx);
        w.click("submit", cx);
        w.render_frame(cx);
        app.update(cx, |s, cx| {
            assert!(s.sending(), "{}", s.notice);
            assert!(!s.background_web_selected());
            let lines = &s.local.as_ref().unwrap().lines;
            assert_eq!(lines[0].body, body);
            assert!(lines[1].task_window);
            let ev = event(&events);
            assert!(matches!(ev, Event::Tool(_)));
            s.receive(ev,w,cx);
            let review = next(&mut socket,"security.confirmation.request");
            assert_eq!(review["browser_task_window"], true);
            assert_eq!(review["browser_inline_review"], true);
            s.handle_host(peer,approve(&review),w,cx);
            let call = next(&mut socket,"tool.execute");
            assert_eq!(call["params"]["task_window"], true);
            assert_eq!(call["params"]["active"], false);
            assert_eq!(call["params"]["url"], "https://example.com/");
            s.handle_host(peer, json!({"type":"tool.result","tool_call_id":call["tool_call_id"],
                "result":{"success":true,"data":{"id":11,"url":"https://example.com/","task_window":true,
                    "dispatched":"create_tab","task_tab":{"token":uuid::Uuid::new_v4().to_string(),
                        "target":{"kind":"browser","tab_id":11,"url":"https://example.com/",
                            "origin":"https://example.com","path":"/","navigation_key":"b".repeat(64)}}}}}), w,cx);
            while s.sending() {
                let ev=event(&events);
                assert!(!matches!(ev, Event::Tool(_) | Event::Done(_,Err(_))));
                s.receive(ev,w,cx);
            }
            assert!(s.local.as_ref().unwrap().lines[1].body.contains("任务窗口"));
            assert!(!s.web_open());
        });
    }).unwrap();
}

#[gpui_kit::test]
fn interrupted_panel_task_window_reopens_with_its_original_destination(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::{host::wire, store};
    let dir = private_test_dir();
    let (server, _socket, peer, _events) = wire::fixture::paired(dir.path(), false);
    let (window, app) = fixture(cx, true);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.model.update(cx, |v, cx| v.set_value("fixture", w, cx));
            s.settings(true, w, cx);
            s.page(Page::Chat, w, cx);
            s.host.server = Some(server);
            s.host_event(
                wire::Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: format!("fixture-{peer}"),
                },
                w,
                cx,
            );
            s.toggle_host_tools();
            let receiver = s.current_receiver().unwrap();
            let db = s.local.as_ref().unwrap();
            for category in [
                store::taints::DataCategory::TabMetadataDisclosure,
                store::taints::DataCategory::LoggedInChromeRead,
            ] {
                db.grant_receiver_category(&receiver, category).unwrap();
            }
            let thread = "panel-window-retry";
            db.host_create(&json!({"id": thread})).unwrap();
            let row = db.host_id(thread, false).unwrap();
            s.host.browser.handle(
                peer,
                &json!({"type":"composer.lease.acquire", "thread_id":thread}),
            );
            let body = "打开 https://example.com/，读取正文";
            let frame = json!({"type":"chat.create", "thread_id":thread,
                "browser_task_window":true, "message":body, "clientMessageId":"window-1"});
            assert!(s.host_submit(peer, &frame, cx, None).unwrap().is_none());
            // Interrupt before any confirmation. Reopening the same thread in
            // the main window must offer editing, never a plain-text retry.
            s.stop(cx);
            let db = s.local.as_mut().unwrap();
            db.select(row).unwrap();
            assert_eq!(db.lines.len(), 2);
            assert_eq!(db.lines[0].body, body);
            assert!(db.lines[1].desktop_web && db.lines[1].task_window);
            assert!(db.begin(body, true).is_err());
            assert!(db.last_interrupted_task_window(row).unwrap());
            let recheck = json!({"type":"chat.create","thread_id":thread,"browser_handoff":true,
                "browser_source":"a".repeat(64), "message":crate::host::web_intent::HANDOFF_REVIEW,
                "clientMessageId":"handoff-1"});
            for (key, value) in [
                ("browser_source", json!(null)),
                ("browser_source", json!("bad")),
                ("browser_task_window", json!(true)),
                ("message", json!("点击提交")),
            ] {
                let mut invalid = recheck.clone();
                invalid[key] = value;
                assert!(s.host_submit(peer, &invalid, cx, None).is_err());
            }
            assert!(s.host_submit(peer, &recheck, cx, None).unwrap().is_none());
            s.stop(cx);
            assert!(
                !s.local
                    .as_ref()
                    .unwrap()
                    .last_interrupted_task_window(row)
                    .unwrap()
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn ordinary_chat_continues_across_web_turns_but_respects_thread_ownership_and_template(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let (server, mut socket, peer, _events) = paired(dir.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.model.update(cx, |v, cx| v.set_value("fixture", w, cx));
            s.settings(true, w, cx);
            s.host.server = Some(server);
            s.host_event(connected(peer), w, cx);
            s.toggle_host_tools();
            let db = s.local.as_mut().unwrap();
            let text = db.begin("普通问题", false).unwrap();
            db.delta(text.ticket, "普通回答");
            db.finish(text.ticket, Ok(())).unwrap();
            let thread = db.public_id(db.selected).unwrap();
            let dest = s.active_endpoint().unwrap();
            s.host.browser.take_overlay(&thread).unwrap();
            assert!(s.web_plan(&dest).is_err_and(|e| e.contains("交还")));
            s.host.browser.disconnect(0);
            assert!(s.web_plan(&dest).is_ok());
            for (q, expected, answer) in [
                ("第一次查看", "普通回答", "第一次回答"),
                ("再看一遍", "第一次回答", "第二次回答"),
            ] {
                assert!(s.check_desktop_input().unwrap().is_none());
                let (req, rx, prompt) = waiting(s, &mut socket, q);
                assert!(
                    req.messages
                        .iter()
                        .any(|m| m["role"] == "assistant" && m["content"] == expected)
                );
                assert_eq!(prompt["thread_id"], thread);
                s.handle_host(peer, approve(&prompt), w, cx);
                let frame = next(&mut socket, "tool.execute");
                let reply = json!({"type":"tool.result","tool_call_id":frame["tool_call_id"],
                    "result":{"success":true,"data":[
                        {"id":4,"url":"https://example.test/","title":"demo","active":true}
                    ]}
                });
                s.handle_host(peer, reply, w, cx);
                assert_eq!(rx.try_recv().unwrap().unwrap()["success"], true);
                s.receive(
                    Event::ToolReceipt(
                        req.ticket,
                        "list_tabs".into(),
                        crate::store::diagnostics::Outcome::Ok,
                        None,
                    ),
                    w,
                    cx,
                );
                s.receive(Event::Chunk(req.ticket, answer.into()), w, cx);
                s.receive(Event::Done(req.ticket, Ok(None)), w, cx);
                assert!(!s.web_active() && !s.sending());
            }
            for policy in ["plan_readonly", "default"] {
                let set = json!({"type":"thread.execution_policy.set","thread_id":thread,
                    "user_gesture":true,"policy":policy});
                s.loop_request(peer, &set, cx).unwrap();
                assert_eq!(s.web_plan(&dest).is_ok(), policy == "default");
            }
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.lines.len(), 6);
            let template = json!({"type":"pack.save_user","user_gesture":true,
                "name":"无网页","system_prompt_append":"规则","apply_thread_id":thread,
                "tools":{"mode":"unchanged","deny":["list_tabs"]}
            });
            db.pack_request(&template, |_| false).unwrap();
            assert!(s.web_plan(&dest).is_err_and(|e| e.contains("模板")));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn connection_changed_after_planning_retires_even_if_events_cannot_be_delivered(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let (server, _socket, peer, events) = paired(dir.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.model.update(cx, |v, cx| v.set_value("fixture", w, cx));
            s.settings(true, w, cx);
            s.host.server = Some(server);
            s.host_event(connected(peer), w, cx);
            s.toggle_host_tools();
            let dest = s.active_endpoint().unwrap();
            let plan = s.web_plan(&dest).unwrap();
            let req = s.local.as_mut().unwrap().begin_web("查看网页").unwrap();
            let cancel = req.cancel.clone();
            let (_other, id) = connect(s.host.server.as_ref().unwrap(), &events, false);
            s.host.server.as_ref().unwrap().disconnect(id);
            assert_eq!(s.web_ready(), Ready::Browser);
            let (tx, rx) = async_channel::bounded(1);
            tx.try_send(Event::Host(Update::Disconnect(id))).unwrap();
            let ui = std::mem::replace(&mut s.tx, tx);
            s.start_web(
                req,
                dest,
                plan,
                crate::host::research::ResearchSurface::Main,
                false,
            );
            s.tx = ui;
            assert!(rx.is_full() && cancel.load(Ordering::Acquire));
            assert!(!s.sending() && s.host.live.is_empty());
            let db = s.local.as_ref().unwrap();
            assert!(db.lines.last().unwrap().state.contains("连接或授权已变化"));
        });
    })
    .unwrap();
}
