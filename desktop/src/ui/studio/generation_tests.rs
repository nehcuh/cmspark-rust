use crate::{Event, Page, tests::fixture};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use std::sync::atomic::Ordering;

#[gpui_kit::test]
fn held_stop_does_not_follow_a_new_turn_in_main_mini_or_the_task_list(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, VisualTestContext};
    let (main, app) = fixture(cx, false);
    cx.update(|cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            db.begin("同名对话", false).unwrap();
            let (request, turn) = db.begin_quick("", "同名对话").unwrap();
            s.studio.quick.thread = turn.thread;
            s.studio.quick.last_reply = Some(turn.reply);
            s.studio.quick.ticket = Some(request.ticket);
            crate::mini::chat::open(s, cx);
        })
    });
    cx.run_until_parked();
    let mini = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    for (window, button) in [
        (main, "stop"),
        (mini, "overlay-send"),
        (main, "stop-all-generations"),
    ] {
        let mut view = VisualTestContext::from_window(window, cx);
        let position = view.update(|w, cx| {
            if button == "stop-all-generations" {
                app.update(cx, |s, cx| s.page(Page::Tasks, w, cx));
            }
            w.render_frame(cx);
            w.find(button).bounds().center()
        });
        view.simulate_mouse_down(position, MouseButton::Left, Default::default());
        let next = view.update(|w, cx| {
            let next = app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let next = if button == "overlay-send" {
                    let quick = &mut s.studio.quick;
                    db.finish(quick.ticket.unwrap(), Ok(())).unwrap();
                    let (request, turn) = db.begin_quick(&quick.thread, "下一问").unwrap();
                    quick.ticket = Some(request.ticket);
                    quick.last_reply = Some(turn.reply);
                    request
                } else {
                    db.finish(db.ticket_for(db.selected).unwrap(), Ok(()))
                        .unwrap();
                    db.begin("下一问", false).unwrap()
                };
                cx.notify();
                next
            });
            w.render_frame(cx);
            assert!(w.find(button).bounds().contains(&position));
            next
        });
        view.simulate_mouse_up(position, MouseButton::Left, Default::default());
        cx.run_until_parked();
        assert!(!next.cancel.load(Ordering::Acquire), "{button}");
        assert_eq!(
            app.read_with(cx, |s, _| s
                .local
                .as_ref()
                .unwrap()
                .active_ticket_threads()
                .len()),
            2,
            "{button}"
        );
    }
    cx.update_window(main, |_, w, cx| {
        app.update(cx, |s, _| {
            s.host
                .enqueue_for_test("unrelated", 7, serde_json::json!({"type":"chat.send"}));
        });
        w.render_frame(cx);
        w.click("stop-all-generations", cx);
        let s = app.read(cx);
        assert!(!s.busy());
        assert!(s.notice.contains("2 段对话"));
        assert_eq!(s.host.queued_for_test("unrelated").unwrap().len(), 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_running_count_reveals_all_turns_even_when_the_first_is_selected(
    cx: &mut TestAppContext,
) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        let (first, second) = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let first = db.begin("正在阅读的对话", false).unwrap();
            let (second, _) = db.begin_quick("", "另一段对话").unwrap();
            s.refresh(cx);
            (first, second)
        });
        w.render_frame(cx);
        assert_eq!(w.find("sidebar-live-status").label(), Some("运行中任务 2"));
        w.click("sidebar-live-status", cx);
        w.render_frame(cx);
        assert!(app.read(cx).page == Page::Tasks);
        for ticket in [first.ticket, second.ticket] {
            assert!(w.find(("stop-generation", ticket as usize)).visible());
        }
        w.click(("stop-generation", second.ticket as usize), cx);
        w.render_frame(cx);
        assert!(!first.cancel.load(Ordering::Acquire));
        assert!(second.cancel.load(Ordering::Acquire));
        w.click("sidebar-live-status", cx);
        w.render_frame(cx);
        assert!(app.read(cx).page == Page::Chat);
        w.click("sidebar-live-status", cx);
        w.render_frame(cx);
        assert!(w.find(("stop-generation", first.ticket as usize)).visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn background_chat_banner_opens_the_list_without_stopping_anyone(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        let (a, b) = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let a = db.begin("甲", false).unwrap();
            db.select(0).unwrap();
            let b = db.begin("乙", false).unwrap();
            db.select(0).unwrap();
            s.set_input("下一条草稿".into(), w, cx);
            (a, b)
        });
        w.render_frame(cx);
        assert!(w.try_find("stop-other").is_none());
        w.click("review-running-chats", cx);
        w.render_frame(cx);
        assert!(w.find(("stop-generation", a.ticket as usize)).visible());
        assert!(w.find(("stop-generation", b.ticket as usize)).visible());
        assert!(!a.cancel.load(Ordering::Acquire));
        assert!(!b.cancel.load(Ordering::Acquire));
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "下一条草稿");
    })
    .unwrap();
}

#[gpui_kit::test]
fn tasks_stop_only_the_background_chat_while_another_model_stream_finishes(
    cx: &mut TestAppContext,
) {
    use std::{
        io::Write,
        sync::mpsc,
        time::{Duration, Instant},
    };
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let start = |query: &'static str, response: &'static str| {
        let (accepted, wait) = mpsc::channel();
        let (release, go) = mpsc::channel();
        let (_, handle) = crate::inference::tests::serve_on(
            listener.try_clone().unwrap(),
            move |socket, _, body| {
                let req: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(
                    req["messages"].as_array().unwrap().last().unwrap()["content"],
                    query
                );
                accepted.send(()).unwrap();
                go.recv_timeout(Duration::from_secs(10)).unwrap();
                let data = serde_json::json!({"choices":[{"delta":{"content":response},"finish_reason":"stop"}]});
                // The stopped request may already have disconnected.
                let _ = write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {data}\n\ndata: [DONE]\n\n"
                );
            },
        );
        (wait, release, handle)
    };
    let (win, app) = fixture(cx, false);
    // Forward worker events from the test thread into GPUI's own event pump.
    let (tx, rx) = async_channel::bounded(32);
    let ui_tx = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Settings, w, cx);
                s.base.update(cx, |v, cx| v.set_value(base, w, cx));
                s.model.update(cx, |v, cx| v.set_value("local-test", w, cx));
                s.settings(true, w, cx);
                std::mem::replace(&mut s.tx, tx)
            })
        })
        .unwrap();
    let (ready_a, release_a, a) = start("整理第一份资料", "不应覆盖结果");
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("composer", cx);
        w.input("整理第一份资料", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let first = app.read_with(cx, |s, _| {
        let db = s.local.as_ref().unwrap();
        db.ticket_for(db.selected)
            .unwrap_or_else(|| panic!("first turn not started: {}", s.notice))
    });
    ready_a.recv_timeout(Duration::from_secs(5)).unwrap();
    let (ready_b, release_b, b) = start("整理第二份资料", "第二份已整理");
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("new", cx);
        w.render_frame(cx);
        w.click("composer", cx);
        w.input("整理第二份资料", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let second = app.read_with(cx, |s, _| {
        let db = s.local.as_ref().unwrap();
        db.ticket_for(db.selected)
            .unwrap_or_else(|| panic!("second turn not started: {}", s.notice))
    });
    ready_b.recv_timeout(Duration::from_secs(5)).unwrap();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| s.page(Page::Tasks, w, cx));
        w.render_frame(cx);
        assert_eq!(app.read(cx).running_chat_source(first), "主窗口");
        assert_eq!(app.read(cx).running_chat_source(second), "主窗口");
        w.click(("stop-generation", first as usize), cx);
        let db = app.read(cx).local.as_ref().unwrap();
        assert_eq!(db.desktop_surface(first), None);
        assert_eq!(db.active_ticket_threads(), vec![(second, db.selected)]);
    })
    .unwrap();
    release_a.send(()).unwrap();
    release_b.send(()).unwrap();
    a.join().unwrap();
    b.join().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.read_with(cx, |s, _| s.busy()) {
        while let Ok(event) = rx.try_recv() {
            ui_tx.try_send(event).unwrap();
        }
        cx.run_until_parked();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| s.page(Page::Chat, w, cx));
        w.render_frame(cx);
        let db = app.read(cx).local.as_ref().unwrap();
        assert_eq!(db.lines.last().unwrap().body, "第二份已整理");
        assert!(w.find(("line", 1usize)).visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn stop_one_generation_keeps_selection_and_ignores_the_old_ticket(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        let (a, first, b, second) = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let first = db.begin("材料 A", false).unwrap();
            let a = db.selected;
            db.select(0).unwrap();
            let second = db.begin("材料 B", false).unwrap();
            let b = db.selected;
            s.set_input("B 的下一条问题".into(), w, cx);
            // The conversation list is a filtered view. A missing row must
            // never make a stop operation fall back to the selected chat.
            s.rows.clear();
            s.page(Page::Tasks, w, cx);
            (a, first, b, second)
        });
        w.render_frame(cx);
        assert!(w.find("stop-all-generations").visible());
        assert!(
            w.find(("stop-generation", second.ticket as usize))
                .visible()
        );
        w.click(("stop-generation", first.ticket as usize), cx);
        w.render_frame(cx);
        assert!(app.read(cx).notice.contains(&format!("对话 #{a}")));
        assert!(w.try_find("stop-all-generations").is_none());
        assert!(
            w.find(("stop-generation", second.ticket as usize))
                .visible()
        );
        app.update(cx, |s, cx| {
            assert!(first.cancel.load(Ordering::Acquire));
            assert!(!second.cancel.load(Ordering::Acquire));
            assert_eq!(s.input.read(cx).value().as_ref(), "B 的下一条问题");
            assert_eq!(s.local.as_ref().unwrap().selected, b);
            s.receive(Event::Chunk(second.ticket, "B 继续输出".into()), w, cx);
            let db = s.local.as_mut().unwrap();
            assert_eq!(db.lines.last().unwrap().body, "B 继续输出");
            db.select(a).unwrap();
            let next = db.begin("继续处理 A", false).unwrap();
            s.stop_generation(first.ticket, a, cx);
            s.receive(Event::Chunk(first.ticket, "旧 A 迟报".into()), w, cx);
            s.receive(Event::Done(first.ticket, Ok(None)), w, cx);
            assert!(!next.cancel.load(Ordering::Acquire));
            s.receive(Event::Chunk(next.ticket, "新回复".into()), w, cx);
            s.receive(Event::Done(next.ticket, Ok(None)), w, cx);
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.lines.last().unwrap().body, "新回复");
            assert!(db.ticket_for(a).is_none());
            assert_eq!(db.ticket_for(b), Some(second.ticket));
            s.receive(Event::Done(second.ticket, Ok(None)), w, cx);
            let db = s.local.as_mut().unwrap();
            db.select(b).unwrap();
            assert_eq!(db.lines.last().unwrap().body, "B 继续输出");
            assert!(!db.busy());
        })
    })
    .unwrap();
}
