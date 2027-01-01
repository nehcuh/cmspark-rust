use crate::{
    Page, Store, Workspace,
    host::{
        overlay::Overlay,
        wire::{
            Update,
            fixture::{connect, paired, read},
        },
    },
    tests::{fixture, fixture_with_store},
};
use gpui_kit::{
    AppContext, ScrollDelta, SharedString, TestAppContext, base::Root, point, px,
    test::TestWindowExt,
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

const MAIN: &str = "orders-main-123456";
const MINI: &str = "orders-mini-123456";
const TITLE: &str = "本周待核对订单";

fn request(
    s: &mut Workspace,
    peer: u64,
    thread: &str,
) -> (String, async_channel::Receiver<crate::Result<Value>>) {
    let db = s.local.as_mut().unwrap();
    db.host_create(&json!({"id":thread,"alias":TITLE})).unwrap();
    let row = db.host_id(thread, false).unwrap();
    let req = db.host_begin(row, TITLE, None, None).unwrap();
    db.start_operation(req.ticket, "list_tabs").unwrap();
    s.host.track(db, req.ticket, Some(peer), false);
    let (frames, rx) = s
        .host
        .browser_dispatch_for_test(peer, thread, "list_tabs", json!({}))
        .unwrap();
    (
        frames[0].1["confirmation_id"].as_str().unwrap().to_owned(),
        rx,
    )
}

fn connected(peer: u64) -> Update {
    Update::Connect {
        peer,
        surface: "panel",
        client_instance_id: format!("fixture-{peer}"),
    }
}

#[gpui_kit::test]
fn desktop_image_review_opens_only_the_selected_challenge_without_approving(
    cx: &mut TestAppContext,
) {
    let dir = crate::store::private_test_dir();
    let (server, mut socket, peer, _events) = paired(dir.path(), false);
    let (main, app) = fixture(cx, false);
    cx.update_window(main, |_, w, cx| {
        let (id, picture, other) = app.update(cx, |s, cx| {
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "review");
            let db = s.local.as_mut().unwrap();
            db.host_create(&json!({"id":MAIN,"alias":TITLE})).unwrap();
            db.select(db.host_id(MAIN, false).unwrap()).unwrap();
            let browser = &mut s.host.browser;
            let (_, other) = browser
                .dispatch(peer, MINI, "list_tabs", json!({}))
                .unwrap();
            let mut capture = |name, args, data| {
                let (frames, rx) = browser.dispatch(peer, MAIN, name, args).unwrap();
                let request = &frames[0].1;
                let execute = browser.handle(
                    peer,
                    &json!({
                        "type":"security.confirmation.response", "approved":true,
                        "confirmation_id":request["confirmation_id"],
                        "nonce_response":request["nonce_challenge"]
                    }),
                );
                let replies = browser.handle(
                    peer,
                    &json!({
                        "type":"tool.result", "tool_call_id":execute[1].1["tool_call_id"],
                        "result":{"success":true, "data":data}
                    }),
                );
                (replies, rx)
            };
            let (_, listing) = capture(
                "list_tabs",
                json!({}),
                json!([{
                    "id":1, "url":"https://ex.test", "navigation_key":"a".repeat(64),
                    "active":true, "picture_review":true
                }]),
            );
            assert!(listing.try_recv().unwrap().is_ok());
            let (frames, picture) = capture(
                "screenshot",
                json!({"tabId":1,"__receiver":["frame","http://127.0.0.1:8000/v1"]}),
                json!({"tabId":1, "width":2, "height":2,
                    "ticket":uuid::Uuid::new_v4().to_string(),"sha256":"b".repeat(64)}),
            );
            let image = &frames.last().unwrap().1;
            assert_eq!(image["require_image_review"], true);
            let id = image["confirmation_id"].as_str().unwrap().to_owned();
            s.refresh(cx);
            cx.notify();
            (id, picture, other)
        });
        w.render_frame(cx);
        assert!(w.try_find("desktop-confirm-allow").is_none());
        w.click("desktop-confirm-review-image", cx);
        let command = read(&mut socket);
        assert_eq!(
            command,
            json!({
                "type":"ui.command", "action":"open_image_review", "native_handoff":true,
                "confirmation_id":id, "id":command["id"]
            })
        );
        app.update(cx, |s, cx| {
            let opened = s.host.view_reply(
                peer,
                &json!({
                    "type":"ui.command.result", "action":"open_image_review",
                    "id":command["id"], "ok":true
                }),
            );
            assert!(opened == Some(crate::host::handoff::Destination::ImageReview));
            assert!(!s.host.opening_view());
            assert_eq!(s.host.pending_confirmations(None).len(), 2);
            assert!(picture.try_recv().is_err() && other.try_recv().is_err());
            s.fresh(w, cx);
            s.open_selected_image_review(&id, cx);
            assert!(!s.host.opening_view());
            assert!(s.notice.contains("变化"));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_approval_preserves_edits_then_opens_the_scrollable_material_preview(
    cx: &mut TestAppContext,
) {
    let dir = crate::store::private_test_dir();
    let (server, _socket, peer, _events) = paired(dir.path(), false);
    let (main, app) = fixture(cx, false);
    cx.update_window(main, |_, w, cx| {
        let reply = app.update(cx, |s, cx| {
            s.model.update(cx, |i, cx| i.set_value("fixture", w, cx));
            s.settings(true, w, cx);
            s.host.server = Some(server);
            s.host_event(connected(peer), w, cx);
            s.toggle_host_tools();
            s.page(Page::Settings, w, cx);
            let db = s.local.as_mut().unwrap();
            db.host_create(&json!({"id":MAIN,"alias":TITLE})).unwrap();
            let row = db.host_id(MAIN, false).unwrap();
            let req = db.host_begin(row, TITLE, None, None).unwrap();
            db.start_operation(req.ticket, "cooperation_plan").unwrap();
            s.host.track(db, req.ticket, Some(peer), false);
            let sources = (1..=12)
                .map(|i| {
                    json!({"kind":"test","id":format!("report-{i}"),
                    "revision":format!("t{i}"),"tested":"r2","digest":"abcde1234567"})
                })
                .collect::<Vec<_>>();
            let (_, reply) = s
                .host
                .browser_dispatch_for_test(
                    peer,
                    MAIN,
                    "cooperation_plan",
                    json!({"material_review":"test_coverage","reviewed_materials":{
                    "status":"materials_complete","target":"r2","items":["checkout","refund"],
                    "sources":sources}}),
                )
                .unwrap();
            s.model
                .update(cx, |i, cx| i.set_value("未保存的模型", w, cx));
            cx.notify();
            reply
        });
        w.render_frame(cx);
        w.click("pair-settings", cx);
        w.render_frame(cx);
        assert!(app.read(cx).host.pair_settings);
        w.click("desktop-confirm-open-orders-main-123456", cx);
        w.render_frame(cx);
        let s = app.read(cx);
        assert!(s.page == Page::Settings);
        assert_eq!(s.model.read(cx).value().as_ref(), "未保存的模型");
        assert!(s.notice.contains("模型"));
        app.update(cx, |s, cx| {
            s.model.update(cx, |i, cx| i.set_value("fixture", w, cx));
            s.key.update(cx, |i, cx| i.set_value("unsaved", w, cx));
        });
        w.render_frame(cx);
        w.click("desktop-confirm-open-orders-main-123456", cx);
        assert!(app.read(cx).page == Page::Settings);
        assert_eq!(app.read(cx).key.read(cx).value().as_ref(), "unsaved");
        app.update(cx, |s, cx| s.key.update(cx, |i, cx| i.set_value("", w, cx)));
        w.render_frame(cx);
        w.click("desktop-confirm-open-orders-main-123456", cx);
        w.render_frame(cx);
        assert_eq!(app.read(cx).desktop_confirmation_thread(), Some(MAIN));
        let pending = app.read(cx).host.pending_confirmations(Some(MAIN));
        assert!(pending[0].preview.starts_with("目标版本 r2 · "));
        assert!(pending[0].preview.contains("不会自动派工"));
        assert!(!pending[0].preview.contains("test_coverage"));
        assert!(pending[0].preview.contains("report-12"));
        let compact = w.find("desktop-confirm-details").bounds().size.height;
        w.click("desktop-confirm-expand", cx);
        w.render_frame(cx);
        let area = w.find("desktop-confirm-details").bounds();
        assert!(area.size.height > compact);
        assert!(w.find("desktop-confirm-preview").bounds().bottom() > area.bottom());
        w.scroll(
            "desktop-confirm-details",
            ScrollDelta::Pixels(point(px(0.), px(-1600.))),
            cx,
        );
        w.render_frame(cx);
        assert!(w.find("desktop-confirm-preview").bounds().bottom() <= area.bottom() + px(1.));
        w.click("desktop-confirm-expand", cx);
        w.render_frame(cx);
        assert_eq!(
            w.find("desktop-confirm-details").bounds().size.height,
            compact
        );
        assert!(reply.is_empty());
        assert!(w.find("desktop-confirm-deny").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn mini_approval_link_waits_for_main_ime_commit_before_switching(cx: &mut TestAppContext) {
    use gpui_kit::{ElementInputHandler, test::TestInput};

    let dir = crate::store::private_test_dir();
    let (server, _socket, peer, _events) = paired(dir.path(), false);
    let (main, app) = fixture(cx, false);
    let (row, reply) = cx
        .update_window(main, |_, w, cx| {
            let pending = app.update(cx, |s, cx| {
                s.chosen = "local-model".into();
                s.models = vec![s.chosen.clone()];
                s.host.server = Some(server);
                s.host_event(connected(peer), w, cx);
                s.toggle_host_tools();
                let (_, reply) = request(s, peer, MINI);
                let db = s.local.as_mut().unwrap();
                db.host_create(&json!({"id":MAIN,"alias":TITLE})).unwrap();
                let row = db.host_id(MAIN, false).unwrap();
                db.select(row).unwrap();
                s.refresh(cx);
                s.set_input("核对🧭".into(), w, cx);
                s.stash(cx).unwrap();
                cx.notify();
                (row, reply)
            });
            w.render_frame(cx);
            w.click("sidebar-quick-chat", cx);
            pending
        })
        .unwrap();
    cx.run_until_parked();
    let quick = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(main, |_, w, cx| {
        w.render_frame(cx);
        w.click("composer", cx);
        let field = app.read(cx).input.clone();
        let handler = ElementInputHandler::new(w.find("composer").bounds(), field);
        TestInput::new(handler, w).compose_text(Some(4..4), "cai liao", Some(8..8), cx);
    })
    .unwrap();
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click("mini-confirm-open-orders-mini-123456", cx);
    })
    .unwrap();
    cx.update_window(main, |_, w, cx| {
        w.render_frame(cx);
        let s = app.read(cx);
        assert_eq!(s.desktop_confirmation_thread(), Some(MAIN));
        assert_eq!(s.notice, crate::ime::FINISH);
        assert_eq!(s.local.as_ref().unwrap().draft().unwrap(), "核对🧭");
        assert!(s.input.read(cx).is_composing());
        assert_eq!(s.input.read(cx).value().as_str(), "核对🧭cai liao");
        assert!(reply.is_empty());
        let handler = ElementInputHandler::new(w.find("composer").bounds(), s.input.clone());
        TestInput::new(handler, w).commit_text("材料", cx);
    })
    .unwrap();
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click("mini-confirm-open-orders-mini-123456", cx);
        assert_eq!(app.read(cx).desktop_confirmation_thread(), Some(MINI));
        assert!(reply.is_empty());
    })
    .unwrap();
    cx.update_window(main, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.choose(&row.to_string(), w, cx);
            assert_eq!(s.input.read(cx).value().as_str(), "核对🧭材料");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn same_name_two_windows_keep_drafts_and_trial_when_switching_and_deny_only_one(
    cx: &mut TestAppContext,
) {
    let dir = crate::store::private_test_dir();
    let (server, mut socket, peer, _events) = paired(dir.path(), false);
    let (main, app) = fixture_with_store(cx, Store::open(dir.path()).unwrap(), false);
    let trial = Arc::new(AtomicBool::new(false));
    let ((id_a, rx_a), (id_b, rx_b)) = cx
        .update_window(main, |_, w, cx| {
            let requests = app.update(cx, |s, cx| {
                s.chosen = "local-model".into();
                s.models = vec![s.chosen.clone()];
                s.host.server = Some(server);
                s.host_event(connected(peer), w, cx);
                s.toggle_host_tools();
                let a = request(s, peer, MAIN);
                let b = request(s, peer, MINI);
                let db = s.local.as_mut().unwrap();
                db.select(db.host_id(MAIN, false).unwrap()).unwrap();
                s.refresh(cx);
                s.set_input("主窗草稿".into(), w, cx);
                s.studio.quick.thread = MINI.into();
                s.studio.quick.draft = "小窗草稿".into();
                s.delivery_editor.stop = Some(trial.clone());
                cx.notify();
                (a, b)
            });
            w.render_frame(cx);
            w.click("sidebar-quick-chat", cx);
            requests
        })
        .unwrap();
    cx.run_until_parked();
    let quick = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(main, |_, w, cx| {
        w.render_frame(cx);
        assert!(
            w.find(SharedString::from(format!("desktop-decision-{id_a}")))
                .visible()
        );
        let s = app.read(cx);
        assert!(s.confirmation_title(MAIN).contains(TITLE));
        assert_ne!(s.confirmation_title(MAIN), s.confirmation_title(MINI));
        let other = rusqlite::Connection::open(dir.path().join("conversations.sqlite3")).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let started = Instant::now();
        w.click("desktop-confirm-open-orders-mini-123456", cx);
        other.execute_batch("ROLLBACK").unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        let s = app.read(cx);
        assert_eq!(s.desktop_confirmation_thread(), Some(MAIN));
        assert_eq!(s.input.read(cx).value().as_ref(), "主窗草稿");
        assert!(!trial.load(Ordering::Acquire));
        assert!(s.notice.contains("草稿"));
        app.update(cx, |s, cx| {
            s.page = Page::Library;
            s.library_tab = crate::ui::templates::Tab::Assistants;
            s.open_confirmation_origin(&id_b, w, cx);
            assert!(s.page == Page::Library && s.notice.contains("试跑"));
            assert!(!trial.load(Ordering::Acquire));
            s.delivery_editor.stop = None;
            s.page = Page::Chat;
        });
        w.render_frame(cx);
        w.click("desktop-confirm-open-orders-mini-123456", cx);
        w.render_frame(cx);
        assert_eq!(app.read(cx).desktop_confirmation_thread(), Some(MINI));
        assert_ne!(app.read(cx).input.read(cx).value().as_ref(), "小窗草稿");
        w.click("desktop-confirm-open-orders-main-123456", cx);
        w.render_frame(cx);
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "主窗草稿");
    })
    .unwrap();
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        assert!(
            w.find(SharedString::from(format!("mini-decision-{id_b}")))
                .visible()
        );
        let view = Root::read(w, cx)
            .view()
            .clone()
            .downcast::<Overlay>()
            .unwrap();
        assert_eq!(view.read(cx).input.read(cx).value().as_str(), "小窗草稿");
        w.click("mini-confirm-deny", cx);
        w.render_frame(cx);
        assert!(w.try_find("mini-confirm-allow").is_none());
        assert!(w.find("mini-confirm-open-orders-main-123456").visible());
        assert_eq!(view.read(cx).input.read(cx).value().as_str(), "小窗草稿");
        assert_eq!(
            rx_b.try_recv().unwrap().unwrap()["error_code"],
            "user_denied"
        );
        assert!(rx_a.is_empty());
    })
    .unwrap();
    cx.update_window(main, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.read(cx).desktop_confirmation_thread(), Some(MAIN));
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "主窗草稿");
        assert!(
            w.try_find("desktop-confirm-open-orders-mini-123456")
                .is_none()
        );
        w.click("desktop-confirm-allow", cx);
        w.render_frame(cx);
        assert!(w.try_find("desktop-approval-card").is_none());
        assert!(!trial.load(Ordering::Acquire));
    })
    .unwrap();
    for (expected, approved) in [(id_b, false), (id_a, true)] {
        let mut msg = read(&mut socket);
        while msg["type"] != "security.confirmation.resolved" {
            msg = read(&mut socket);
        }
        assert_eq!(msg["confirmation_id"], expected);
        assert_eq!(msg["approved"], approved);
    }
    assert_eq!(read(&mut socket)["type"], "tool.execute");
}

#[gpui_kit::test]
fn expired_then_disconnected_approval_never_targets_a_replacement_or_the_other_connection(
    cx: &mut TestAppContext,
) {
    let dir = crate::store::private_test_dir();
    let (server, _socket_a, first, events) = paired(dir.path(), false);
    let (_socket_b, second) = connect(&server, &events, false);
    let (main, app) = fixture(cx, false);
    cx.update_window(main, |_, w, cx| {
        let (replacement, rx, other) = app.update(cx, |s, cx| {
            s.chosen = "local-model".into();
            s.models = vec![s.chosen.clone()];
            s.host.server = Some(server);
            s.host_event(connected(first), w, cx);
            s.host_event(connected(second), w, cx);
            s.toggle_host_tools();
            let (expired, rx_a) = request(s, first, MAIN);
            let (_, rx_b) = request(s, second, MINI);
            let db = s.local.as_mut().unwrap();
            db.select(db.host_id(MAIN, false).unwrap()).unwrap();
            s.refresh(cx);
            s.set_input("保留在原对话".into(), w, cx);
            s.host.browser.expire_confirmation_for_test(&expired);
            s.run_host_tick_once(cx);
            assert!(rx_a.try_recv().unwrap().is_err());
            let (frames, rx) = s
                .host
                .browser_dispatch_for_test(first, MAIN, "list_tabs", json!({}))
                .unwrap();
            let replacement = frames[0].1["confirmation_id"].as_str().unwrap().to_owned();
            s.resolve_selected_confirmation(&expired, true, false, cx);
            assert!(s.notice.contains("变化"));
            assert_eq!(s.host.pending_confirmations(None).len(), 2);
            cx.notify();
            (replacement, rx, rx_b)
        });
        w.render_frame(cx);
        assert!(w.find("desktop-confirm-allow").visible());
        app.update(cx, |s, cx| {
            // The socket has already dropped; the disconnect event is still queued.
            s.host.server.as_ref().unwrap().disconnect(first);
            s.resolve_selected_confirmation(&replacement, true, false, cx);
            assert!(rx.is_empty());
            assert_eq!(s.host.pending_confirmations(None).len(), 1);
            s.host_event(Update::Disconnect(first), w, cx);
            assert!(rx.try_recv().unwrap().is_err());
            assert!(other.is_empty());
            assert_eq!(s.desktop_confirmation_thread(), Some(MAIN));
            assert_eq!(s.input.read(cx).value().as_ref(), "保留在原对话");
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.try_find("desktop-confirm-allow").is_none());
        w.click("desktop-confirm-open-orders-mini-123456", cx);
        w.render_frame(cx);
        assert_eq!(app.read(cx).desktop_confirmation_thread(), Some(MINI));
        w.click("desktop-confirm-deny", cx);
        assert_eq!(
            other.try_recv().unwrap().unwrap()["error_code"],
            "user_denied"
        );
    })
    .unwrap();
}
