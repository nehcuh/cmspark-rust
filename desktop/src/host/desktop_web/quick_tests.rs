//! Real compact editor and browser worker, connected only to a local fixture
//! Chrome peer and a synthetic model response.
use super::{
    Ready,
    lifecycle::{approve, connected, event, next},
};
use crate::{
    Event, Page,
    host::wire::{Update, fixture::paired},
    inference::tests::serve_on,
    store::{diagnostics::Outcome, private_test_dir},
    tests::fixture,
};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use serde_json::{Value, json};
use std::{
    io::{ErrorKind, Write},
    net::{TcpListener, TcpStream},
};
use tungstenite::{Message, WebSocket};

fn reply(
    socket: &mut WebSocket<TcpStream>,
    wire: &async_channel::Receiver<Event>,
    message: Value,
) -> Event {
    socket.send(Message::text(message.to_string())).unwrap();
    let frame = event(wire);
    assert!(
        matches!(&frame, Event::Host(Update::Frame(_, value, _)) if value["type"] == message["type"])
    );
    frame
}

const ASK: &str = "请总结当前网页";
const DRAFT: &str = "主窗口草稿";

#[derive(PartialEq)]
enum Action {
    Deny,
    Stop,
    Read,
}

#[gpui_kit::test]
fn quick_web_denial_ends_the_turn_before_execution(cx: &mut TestAppContext) {
    exercise(cx, Action::Deny);
}

#[gpui_kit::test]
fn quick_web_stop_revokes_pending_approval(cx: &mut TestAppContext) {
    exercise(cx, Action::Stop);
}

#[gpui_kit::test]
fn quick_web_reads_only_the_approved_tab_and_preserves_main_chat(cx: &mut TestAppContext) {
    exercise(cx, Action::Read);
}

#[gpui_kit::test]
fn simultaneous_current_page_approvals_from_two_real_editors(cx: &mut TestAppContext) {
    let dir = private_test_dir();
    let (server, mut socket, peer, _wire) = paired(dir.path(), false);
    let model = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1/", model.local_addr().unwrap());
    let (main, app) = fixture(cx, false);
    let (tx, events) = async_channel::bounded(32);
    let original = cx
        .update_window(main, |_, w, cx| {
            let original = app.update(cx, |s, cx| {
                s.page(Page::Settings, w, cx);
                s.base.update(cx, |v, cx| v.set_value(base, w, cx));
                s.address_changed(w, cx);
                s.model.update(cx, |v, cx| v.set_value("fixture", w, cx));
                s.settings(true, w, cx);
                let db = s.local.as_ref().unwrap();
                let receiver = s.current_receiver().unwrap();
                use crate::store::taints::DataCategory;
                for category in [
                    DataCategory::TabMetadataDisclosure,
                    DataCategory::LoggedInChromeRead,
                ] {
                    db.grant_receiver_category(&receiver, category).unwrap();
                }
                s.host.server = Some(server);
                s.host_event(connected(peer), w, cx);
                s.toggle_host_tools();
                assert_eq!(s.web_ready(), Ready::Browser);
                std::mem::replace(&mut s.tx, tx)
            });
            w.render_frame(cx);
            w.click("composer", cx);
            w.input(ASK, cx);
            w.render_frame(cx);
            w.click("web-turn", cx);
            w.render_frame(cx);
            w.click("submit", cx);
            original
        })
        .unwrap();
    cx.run_until_parked();
    let first = cx
        .update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                assert!(s.web_active());
                let call = event(&events);
                assert!(matches!(&call, Event::Tool(tool) if tool.name=="list_tabs"));
                s.receive(call, w, cx);
                let first = next(&mut socket, "security.confirmation.request");
                assert_eq!(first["thread_id"], s.desktop_confirmation_thread().unwrap());
                crate::mini::chat::open(s, cx);
                first
            })
        })
        .unwrap();
    cx.run_until_parked();
    let quick = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("mini-confirm-allow").is_none());
        w.click("overlay-input", cx);
        w.input(ASK, cx);
        w.render_frame(cx);
        w.click("overlay-send", cx);
        w.render_frame(cx);
        assert!(w.find("quick-web-action").visible());
        w.click("overlay-send", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let second = cx
        .update_window(main, |_, w, cx| {
            let second = app.update(cx, |s, cx| {
                assert!(s.studio.quick.running(s.local.as_ref().unwrap()));
                let call = event(&events);
                assert!(matches!(&call, Event::Tool(tool) if tool.name=="list_tabs"));
                s.receive(call, w, cx);
                let second = next(&mut socket, "security.confirmation.request");
                assert_eq!(second["thread_id"], s.studio.quick.thread);
                assert_ne!(first["thread_id"], second["thread_id"]);
                assert_eq!(s.host.pending_confirmations(None).len(), 2);
                second
            });
            w.render_frame(cx);
            assert!(w.find("desktop-confirm-allow").visible());
            second
        })
        .unwrap();
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("mini-confirm-deny").visible());
        w.click("mini-confirm-deny", cx);
    })
    .unwrap();
    for (i, request) in [second, first].into_iter().enumerate() {
        cx.update_window(main, |_,w,cx| {
            if i == 1 {
                w.render_frame(cx);
                assert!(w.find("desktop-confirm-deny").visible());
                w.click("desktop-confirm-deny",cx);
            }
            let decision = next(&mut socket,"security.confirmation.resolved");
            assert_eq!(decision["confirmation_id"],request["confirmation_id"]);
            assert_eq!(decision["approved"],false);
            app.update(cx, |s,cx| {
                let receipt = event(&events);
                assert!(matches!(&receipt,Event::ToolReceipt(_,tool,Outcome::Denied,_) if tool=="list_tabs"));
                s.receive(receipt,w,cx);
                let done = event(&events);
                assert!(matches!(&done,Event::Done(_,Err(msg)) if msg.contains("网页任务已拒绝")));
                s.receive(done,w,cx);
                assert_eq!(s.host.pending_confirmations(None).len(),1-i);
            });
        }).unwrap();
    }
    cx.update(|cx| {
        app.update(cx, |s, _| {
            s.tx = original;
            assert!(!s.busy());
            s.host.send(peer, json!({"type":"fixture.end"}));
        })
    });
    next(&mut socket, "fixture.end");
    model.set_nonblocking(true).unwrap();
    assert_eq!(model.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

fn exercise(cx: &mut TestAppContext, action: Action) {
    let dir = private_test_dir();
    let (server, mut socket, peer, wire) = paired(dir.path(), false);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1/", listener.local_addr().unwrap());
    let (main, app) = fixture(cx, false);
    let (tx, events) = async_channel::bounded(16);
    let (original, selected) = cx
        .update_window(main, |_, w, cx| {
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
                assert_eq!(s.web_ready(), Ready::Browser);

                let db = s.local.as_mut().unwrap();
                let req = db.begin("主窗口问题", false).unwrap();
                db.delta(req.ticket, "主窗口回答");
                db.finish(req.ticket, Ok(())).unwrap();
                let selected = db.selected;
                db.save_draft(DRAFT).unwrap();
                s.load_draft(w, cx);
                let original = std::mem::replace(&mut s.tx, tx);
                crate::mini::chat::open(s, cx);
                (original, selected)
            })
        })
        .unwrap();
    cx.run_until_parked();
    let quick = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click("overlay-input", cx);
        w.input(ASK, cx);
        w.render_frame(cx);
        w.click("overlay-send", cx);
        w.render_frame(cx);
        assert!(w.find("quick-web-action").visible());
        assert!(app.read(cx).studio.quick.thread.is_empty());
        while let Ok(ev) = events.try_recv() {
            assert!(matches!(ev, Event::Task(..)), "unexpected trailing event");
        }
        assert!(events.is_empty());
        w.click("overlay-send", cx);
        w.render_frame(cx);
        assert!(w.find("quick-web-confirm").visible());
    })
    .unwrap();
    cx.run_until_parked();
    let (thread, row, ticket) = app.read_with(cx, |s, _| {
        let db = s.local.as_ref().unwrap();
        let thread = s.studio.quick.thread.clone();
        let row = db.host_id(&thread, false).unwrap();
        let ticket = db.ticket_for(row).unwrap();
        assert_ne!(row, selected);
        assert_eq!(db.selected, selected);
        assert!(s.studio.quick.running(db) && !s.web_active());
        assert!(s.host.live[&ticket].desktop_web());
        (thread, row, ticket)
    });
    let key = "d".repeat(64);
    for name in ["list_tabs", "get_page_text"] {
        let prompt = cx.update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                let tool = event(&events);
                assert!(matches!(&tool, Event::Tool(call) if call.ticket == ticket && call.name == name));
                s.receive(tool, w, cx);
                let prompt = next(&mut socket, "security.confirmation.request");
                assert_eq!(prompt["thread_id"], thread);
                assert_eq!(prompt["tool_name"], name);
                assert!(s.host.browser.busy_for(&thread));
                prompt
            })
        }).unwrap();
        let stop = action == Action::Stop && name == "get_page_text";
        if stop {
            cx.update_window(quick, |_, w, cx| {
                w.render_frame(cx);
                w.click("overlay-send", cx);
            })
            .unwrap();
            cx.run_until_parked();
        }
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                let mut decision = approve(&prompt);
                if action == Action::Deny {
                    decision["approved"] = json!(false);
                }
                if stop {
                    // A late approval from Chrome must be inert.
                    let expired = next(&mut socket, "security.confirmation.expired");
                    assert_eq!(expired["confirmation_id"], prompt["confirmation_id"]);
                    assert!(s.host.browser.confirm_target(peer, &decision).is_none());
                }
                s.receive(reply(&mut socket, &wire, decision), w, cx);
                let expected = if stop {
                    Outcome::Failed
                } else if action == Action::Deny {
                    let resolved = next(&mut socket, "security.confirmation.resolved");
                    assert_eq!(resolved["confirmation_id"], prompt["confirmation_id"]);
                    assert_eq!(resolved["approved"], false);
                    Outcome::Denied
                } else {
                    let call = next(&mut socket, "tool.execute");
                    assert_eq!(call["tool_name"], name);
                    assert_eq!(call["params"]["current_only"], true);
                    let data = if name == "list_tabs" {
                        json!([{"id":4,"url":"https://example.test/p","title":"tab-title",
                            "active":true,"navigation_key":key}])
                    } else {
                        assert_eq!(call["params"]["tabId"], 4);
                        assert_eq!(call["navigation_key"], key);
                        json!({"text":"合成网页正文","provenance":{
                            "capture_status":"eligible","frame":"top","scope":{"kind":"document"},
                            "target":{"tab_id":4,"origin":"https://example.test","path":"/p","navigation_key":key}
                        }})
                    };
                    let result = json!({"type":"tool.result","tool_call_id":call["tool_call_id"],
                        "result":{"success":true,"data":data}});
                    s.receive(reply(&mut socket, &wire, result), w, cx);
                    Outcome::Ok
                };
                let receipt = event(&events);
                assert!(matches!(&receipt,Event::ToolReceipt(t, tool, outcome, _) if *t == ticket && tool == name && *outcome == expected));
                s.receive(receipt, w, cx);
            })
        }).unwrap();
        if action == Action::Deny {
            break;
        }
    }
    if action == Action::Read {
        let (_, model) = serve_on(listener.try_clone().unwrap(), |socket, _, bytes| {
            let request: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(request["model"], "fixture");
            assert_eq!(request["stream"], true);
            assert!(request.get("tools").is_none());
            let messages = request["messages"].to_string();
            assert!(
                messages.contains("设备本地日期")
                    && messages.contains(ASK)
                    && messages.contains("合成网页正文")
            );
            assert!(!messages.contains("主窗口") && !messages.contains("tab-title"));
            socket.write_all("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"快速摘要\"}}]}\n\ndata: [DONE]\n\n".as_bytes()).unwrap();
        });
        let mut chunk = event(&events);
        if matches!(chunk, Event::RecheckDisclosure(_)) {
            cx.update_window(main, |_, w, cx| {
                app.update(cx, |s, cx| s.receive(chunk, w, cx))
            })
            .unwrap();
            chunk = event(&events);
        }
        assert!(matches!(&chunk, Event::Chunk(t, text) if *t == ticket && text == "快速摘要"));
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| s.receive(chunk, w, cx))
        })
        .unwrap();
        model.join().unwrap();
    }
    cx.update_window(main, |_, w, cx| {
        app.update(cx, |s, cx| {
            let done = event(&events);
            match action {
                Action::Deny => assert!(matches!(&done, Event::Done(t, Err(e)) if *t == ticket && e.contains("网页任务已拒绝"))),
                Action::Stop => assert!(matches!(&done, Event::Done(t, Err(_)) if *t == ticket)),
                Action::Read => assert!(matches!(&done, Event::Done(t, Ok(_)) if *t == ticket)),
            }
            s.receive(done, w, cx);
            s.tx = original;
            // Drain the ordered host outbox. next rejects stray tool.execute
            // frames, including any sent after refusal or stale approval.
            s.host.send(peer, json!({"type":"fixture.end"}));
            next(&mut socket, "fixture.end");
            assert!(!s.host.browser.busy_for(&thread) && !s.host.live.contains_key(&ticket));
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.selected, selected);
            assert_eq!(db.draft().unwrap(), DRAFT);
            assert_eq!(s.input.read(cx).value().as_str(), DRAFT);
            assert_eq!(db.lines.len(), 2);
            assert!(!s.studio.quick.running(db));
            if action == Action::Read {
                assert_eq!(db.host_history(row).unwrap()["messages"][1]["content"], "快速摘要");
            }
        });
    }).unwrap();
    while let Ok(ev) = events.try_recv() {
        assert!(matches!(ev, Event::Task(..)), "unexpected trailing event");
    }
    assert!(events.is_empty());
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}
