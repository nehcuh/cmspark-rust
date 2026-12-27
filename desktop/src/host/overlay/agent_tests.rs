use super::Overlay;
use crate::{
    Workspace,
    inference::{Effort, tests::serve},
    mini::chat::open,
};
use gpui_kit::{
    AnyWindowHandle, AppContext, Entity, TestAppContext, base::Root, px, size, test::TestWindowExt,
};
use serde_json::{Value, json};
use std::{
    io::Write,
    time::{Duration, Instant},
};

fn fixture(
    cx: &mut TestAppContext,
    base: &str,
) -> (AnyWindowHandle, Entity<Workspace>, AnyWindowHandle) {
    let (main, app) = crate::tests::fixture(cx, false);
    cx.update_window(main, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.base
                .update(cx, |i, cx| i.set_value(base.to_owned(), w, cx));
            s.address_changed(w, cx);
            s.model.update(cx, |i, cx| i.set_value("primary", w, cx));
            s.settings(true, w, cx);
            s.set_input("主窗口的未发送草稿".into(), w, cx);
            s.models = vec!["primary".to_owned(), "another".to_owned()];
            open(s, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    let quick = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    (main, app, quick)
}

#[gpui_kit::test]
fn mini_ime_preedit_cannot_send_or_handoff_and_never_traps_main_keys(cx: &mut TestAppContext) {
    use gpui_kit::{ElementInputHandler, Focusable, test::TestInput};
    let (main, app, quick) = fixture(cx, "http://127.0.0.1:1");
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click("overlay-input", cx);
        w.input("快窗", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(quick, |_, w, cx| {
        let view = Root::read(w, cx)
            .view()
            .clone()
            .downcast::<Overlay>()
            .unwrap();
        let field = view.read(cx).input.clone();
        let handler = ElementInputHandler::new(w.find("overlay-input").bounds(), field.clone());
        TestInput::new(handler, w).compose_text(Some(2..2), "wen", Some(3..3), cx);
        w.press("enter", cx);
        w.press("ctrl-enter", cx);
        w.press("tab", cx);
        assert!(field.focus_handle(cx).is_focused(w));
        assert_eq!(w.find("overlay-send").disabled(), Some(true));
        assert_eq!(w.find("quick-expand").disabled(), Some(true));
        w.click("overlay-send", cx);
        w.render_frame(cx);
        assert!(field.read(cx).is_composing());
        w.click("quick-expand", cx);
        w.render_frame(cx);
        assert!(app.read(cx).studio.quick.window.is_some());
        assert_eq!(app.read(cx).studio.quick.draft, "快窗");
        assert!(!app.read(cx).busy());
        assert_eq!(
            app.read(cx).input.read(cx).value().as_str(),
            "主窗口的未发送草稿"
        );
    })
    .unwrap();
    cx.update_window(main, |_, w, cx| {
        w.render_frame(cx);
        w.click("composer", cx);
        w.press("shift-enter", cx);
        assert!(app.read(cx).input.read(cx).value().contains('\n'));
    })
    .unwrap();
    cx.update_window(quick, |_, w, cx| {
        let view = Root::read(w, cx)
            .view()
            .clone()
            .downcast::<Overlay>()
            .unwrap();
        let field = view.read(cx).input.clone();
        let handler = ElementInputHandler::new(w.find("overlay-input").bounds(), field);
        TestInput::new(handler, w).commit_text("问", cx);
    })
    .unwrap();
    cx.run_until_parked();
    app.read_with(cx, |s, _| {
        assert_eq!(s.studio.quick.draft, "快窗问");
        assert!(!s.busy());
    });
}

#[gpui_kit::test]
fn mini_restore_quit_saves_only_committed_text_and_no_page_review(cx: &mut TestAppContext) {
    use crate::store::taints::{TaintClass, TaintSet};
    use gpui_kit::{ElementInputHandler, test::TestInput};
    let db = crate::Store::memory();
    let taints = TaintSet::singleton(TaintClass::PrivateLocal);
    db.save_draft("主窗口的草稿").unwrap();
    db.save_quick_draft("小窗", &taints, "", None, 1).unwrap();
    let (_, app) = crate::tests::fixture_with_store(cx, db, false);
    cx.update(|cx| app.update(cx, open));
    cx.run_until_parked();
    let quick = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("quick-draft-restored").visible());
        let view = Root::read(w, cx)
            .view()
            .clone()
            .downcast::<Overlay>()
            .unwrap();
        assert!(!view.read(cx).web_review_active_for_test());
        let field = view.read(cx).input.clone();
        assert_eq!(field.read(cx).value().as_str(), "小窗");
        assert_eq!(app.read(cx).input.read(cx).value().as_str(), "主窗口的草稿");
        w.click("overlay-input", cx);
        let handler = ElementInputHandler::new(w.find("overlay-input").bounds(), field);
        let mut ime = TestInput::new(handler, w);
        ime.compose_text(Some(2..2), "wen zi", Some(6..6), cx);
        ime.commit_text("文字", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(quick, |_, w, cx| {
        let view = Root::read(w, cx)
            .view()
            .clone()
            .downcast::<Overlay>()
            .unwrap();
        let field = view.read(cx).input.clone();
        let handler = ElementInputHandler::new(w.find("overlay-input").bounds(), field.clone());
        TestInput::new(handler, w).compose_text(Some(4..4), "ni'hao", Some(6..6), cx);
        assert!(field.read(cx).is_composing());
        assert!(w.find("quick-draft-restored").visible());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        app.update(cx, |s, cx| {
            assert!(!s.try_close(cx));
            assert!(s.studio.edits.quit_prompt);
            s.studio.edits.quit_prompt = false;
            s.studio.edits.quit_save = Some(true);
            assert!(s.try_close(cx), "{}", s.notice);
            let db = s.local.as_ref().unwrap();
            let saved = db.quick_draft().unwrap().unwrap();
            assert_eq!(saved.body, "小窗文字");
            assert_eq!(saved.taints, taints);
            assert_eq!(saved.reselect, 1);
            assert_eq!(db.draft().unwrap(), "主窗口的草稿");
            assert!(db.live_tickets().is_empty());
        })
    });
}

#[gpui_kit::test]
fn first_quick_model_list_keeps_both_editors_empty_until_explicit_selection(
    cx: &mut TestAppContext,
) {
    let (base, server) = serve(|socket, headers, _| {
        assert!(headers.starts_with("GET /v1/models "));
        let bytes = br#"{"data":[{"id":"alpha"},{"id":"beta"}]}"#;
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            bytes.len()
        )
        .unwrap();
        socket.write_all(bytes).unwrap();
    });
    let (main, app, quick) = fixture(cx, &base);
    let (tx, rx) = async_channel::bounded(2);
    cx.update_window(main, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.tx = tx;
            s.chosen.clear();
            s.models.clear();
            s.model.update(cx, |i, cx| i.set_value("", w, cx));
        });
    })
    .unwrap();
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-models", cx);
        w.click("quick-model-fetch", cx);
        assert!(app.read(cx).connection_state.request.is_some());
    })
    .unwrap();
    let result = rx.recv_blocking().unwrap();
    server.join().unwrap();
    cx.update_window(main, |_, w, cx| {
        app.update(cx, |s, cx| s.receive(result, w, cx));
        assert!(app.read(cx).chosen.is_empty());
        assert!(app.read(cx).model.read(cx).value().is_empty());
    })
    .unwrap();
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click(("quick-model", 1usize), cx);
        assert_eq!(app.read(cx).chosen, "beta");
    })
    .unwrap();
}

#[gpui_kit::test]
fn shared_picker_changes_model_and_only_chat_effort_without_losing_drafts(cx: &mut TestAppContext) {
    let (main, app, quick) = fixture(cx, "http://127.0.0.1:1");
    cx.update_window(main, |_, w, cx| {
        app.update(cx, |s, cx| s.page(crate::Page::Resources, w, cx));
    })
    .unwrap();
    let initial = app.read_with(cx, |s, _| {
        s.local.as_ref().unwrap().reasoning_efforts().unwrap().1
    });
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click("overlay-input", cx);
        w.input("先别发送", cx);
        w.click("quick-models", cx);
        w.click(("quick-effort", 2usize), cx);
        w.click(("quick-model", 1usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    app.read_with(cx, |a, cx| {
        assert_eq!(a.chosen, "another");
        assert!(a.page == crate::Page::Resources);
        let db = a.local.as_ref().unwrap();
        assert_eq!(db.reasoning_efforts().unwrap(), (Effort::Low, initial));
        assert_eq!(db.get("model").unwrap().as_deref(), Some("another"));
        assert_eq!(a.studio.quick.draft, "先别发送");
        assert_eq!(a.input.read(cx).value().as_str(), "主窗口的未发送草稿");
        assert!(!db.busy());
    });
}

#[gpui_kit::test]
fn expand_respects_settings_and_empty_chat_keeps_the_existing_draft(cx: &mut TestAppContext) {
    let (main, app, quick) = fixture(cx, "http://127.0.0.1:1");
    for page in [crate::Page::Settings, crate::Page::Chat] {
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |a, cx| a.page(page, w, cx));
        })
        .unwrap();
        cx.update_window(quick, |_, w, cx| {
            w.render_frame(cx);
            w.click("quick-expand", cx);
        })
        .unwrap();
        cx.run_until_parked();
        app.read_with(cx, |s, cx| {
            assert!(s.page == page);
            assert_eq!(
                s.studio.quick.window.is_some(),
                page == crate::Page::Settings
            );
            assert_eq!(s.local.as_ref().unwrap().selected, 0);
            assert_eq!(s.input.read(cx).value().as_str(), "主窗口的未发送草稿");
        });
    }
}

#[gpui_kit::test]
fn unpaired_web_turn_does_not_fall_back_to_chat_and_can_expand_unsent(cx: &mut TestAppContext) {
    let (_, app, quick) = fixture(cx, "http://127.0.0.1:1");
    // Phase 2B: logged-in Chrome asks (not public HTTPS URLs, which route to IsolatedCdp)
    // trigger the unpaired Chrome review banner and preserve unsent state on expand.
    let body = "总结我当前页的正文";
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click("overlay-input", cx);
        w.input(body, cx);
        w.click("overlay-send", cx);
        assert!(w.find("quick-web-action").visible());
        w.click("overlay-send", cx);
        let editor = Root::read(w, cx)
            .view()
            .clone()
            .downcast::<Overlay>()
            .unwrap();
        assert!(editor.read(cx).error.contains("侧栏"));
        let ws = app.read(cx);
        assert!(!ws.busy());
        assert!(ws.studio.quick.thread.is_empty());
        assert_eq!(editor.read(cx).input.read(cx).value().as_str(), body);
        w.click("quick-expand", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        app.update(cx, |s, cx| {
            assert!(s.studio.quick.window.is_none());
            assert!(s.web_open());
            assert_eq!(s.input.read(cx).value().as_str(), body);
            let db = s.local.as_mut().unwrap();
            assert_ne!(db.selected, 0);
            assert!(db.lines.is_empty() && !db.busy());
            db.select(0).unwrap();
            assert_eq!(db.draft().unwrap(), "主窗口的未发送草稿");
        })
    });
}

#[gpui_kit::test]
fn lifecycle_click_collapses_quick_chat_without_expanding(cx: &mut TestAppContext) {
    let (_, _, quick) = fixture(cx, "http://127.0.0.1:1");
    cx.update_window(quick, |_, w, cx| {
        for width in [490., 345.] {
            w.resize(size(px(width), px(574.)));
            w.render_frame(cx);
            // Match the right-relative X11 smoke-test click at both widths.
            let hit = gpui_kit::point(w.viewport_size().width - px(45.), px(33.));
            let collapse = w.find("overlay-return");
            assert!(
                collapse.visible() && collapse.bounds().contains(&hit),
                "collapse target {:?} missed {hit:?}",
                collapse.bounds()
            );
            assert!(!w.find("quick-expand").bounds().contains(&hit));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn compact_controls_fit_and_research_needs_new_consent(cx: &mut TestAppContext) {
    let (_, app, quick) = fixture(cx, "http://127.0.0.1:1");
    cx.update(|cx| {
        app.update(cx, |a, _| {
            a.host.research_enabled = true;
            assert!(!a.host.quick_research)
        })
    });
    cx.update_window(quick, |_, w, cx| {
        w.resize(size(px(345.), px(332.)));
        w.render_frame(cx);
        for id in [
            "quick-expand",
            "quick-models",
            "quick-online",
            "quick-skill",
            "quick-mcp",
            "quick-web",
            "overlay-send",
            "quick-project",
            "quick-voice",
            "quick-attach",
        ] {
            let el = w.find(id);
            assert!(
                el.visible()
                    && el.bounds().right() <= w.viewport_size().width
                    && el.bounds().bottom() <= w.viewport_size().height,
                "{id} {:?} {:?}",
                el.bounds(),
                w.viewport_size()
            );
        }
        w.click("quick-online", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("取消");
    cx.run_until_parked();
    app.read_with(cx, |s, _| {
        assert!(s.host.research_enabled && !s.host.quick_research)
    });
}

#[gpui_kit::test]
fn quick_research_exposes_only_public_tools_and_transfers_the_same_ticket(cx: &mut TestAppContext) {
    let (ready, received) = std::sync::mpsc::channel();
    let (complete, wait) = std::sync::mpsc::channel();
    let (base, server) = serve(move |socket, _, bytes| {
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let mut tools = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        tools.sort_unstable();
        assert_eq!(tools, ["web_read", "web_search"]);
        assert!(
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["role"] == "system"
                    && m["content"].as_str().unwrap().contains("设备本地日期"))
        );
        assert!(!body.to_string().contains("主窗口的未发送草稿"));
        ready.send(()).unwrap();
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        let data=json!({"choices":[{"index":0,"message":{"role":"assistant","content":"请指定博物馆。"},"finish_reason":"stop"}]}).to_string();
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",data.len()).unwrap();
    });
    let (_, app, quick) = fixture(cx, &base);
    let (tx, rx) = async_channel::bounded(16);
    let ui = cx.update(|cx| app.update(cx, |a, _| std::mem::replace(&mut a.tx, tx)));
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-online", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("开启自动联网");
    cx.run_until_parked();
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click("overlay-input", cx);
        w.input("这家博物馆周末营业吗", cx);
        w.click("overlay-send", cx);
    })
    .unwrap();
    cx.run_until_parked();
    received.recv_timeout(Duration::from_secs(4)).unwrap();
    let (row, ticket) = app.read_with(cx, |a, _| {
        assert!(a.host.quick_research);
        assert!(!a.host.research_enabled && !a.host.direct_browse_main);
        let db = a.local.as_ref().unwrap();
        assert_eq!(db.selected, 0);
        let row = db.host_id(&a.studio.quick.thread, false).unwrap();
        (row, db.ticket_for(row).unwrap())
    });
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-expand", cx)
    })
    .unwrap();
    cx.run_until_parked();
    app.read_with(cx, |a, _| {
        let db = a.local.as_ref().unwrap();
        assert_eq!(db.selected, row);
        assert_eq!(db.ticket_for(row), Some(ticket));
        assert!(!a.host.research_enabled && a.host.quick_research);
        assert!(a.studio.quick.window.is_none());
    });
    complete.send(()).unwrap();
    let start = Instant::now();
    while app.read_with(cx, |a, _| a.busy()) {
        while let Ok(e) = rx.try_recv() {
            ui.try_send(e).unwrap();
        }
        cx.run_until_parked();
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(2));
    }
    server.join().unwrap();
    app.read_with(cx, |s, _| {
        let lines = &s.local.as_ref().unwrap().lines;
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].body, "请指定博物馆。");
    });
}
