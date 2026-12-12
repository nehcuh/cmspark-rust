use super::{Mode, Page, Store, Workspace, ui};
use gpui_kit::{
    AnyWindowHandle, AppContext, Entity, TestAppContext, component::ActiveTheme, px, size,
};
use gpui_kit::{base::Root, test::TestWindowExt};

fn fixture(cx: &mut TestAppContext, small: bool) -> (AnyWindowHandle, Entity<Workspace>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        ui::theme(small, cx);
    });
    let viewport = if small {
        size(px(440.), px(460.))
    } else {
        size(px(1110.), px(760.))
    };
    let mut view = None;
    let handle = cx.open_window(viewport, |w, cx| {
        let app = cx.new(|cx| Workspace::new(Mode::Local(Store::memory()), w, cx));
        view = Some(app.clone());
        Root::new(app, w, cx)
    });
    cx.run_until_parked();
    (handle.into(), view.unwrap())
}
#[gpui_kit::test]
fn narrow_draft_and_connection(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, true);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        for id in ["theme", "expand", "plus", "composer", "choose", "submit"] {
            let el = w.find(id);
            let b = el.bounds();
            assert!(
                el.visible()
                    && b.left() >= px(0.)
                    && b.right() <= px(440.)
                    && b.top() >= px(0.)
                    && b.bottom() <= px(460.),
                "{id} {b:?}"
            );
        }
        assert!(w.find("submit").disabled().unwrap());
        assert!(w.find("submit").bounds().size.height >= px(36.));
        w.click("composer", cx);
        w.input("会议复盘", cx);
        w.press("shift-enter", cx);
    })
    .unwrap();
    cx.update_window(win, |_, w, cx| {
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "会议复盘\n");
        w.press("enter", cx);
    })
    .unwrap();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert!(app.read(cx).page == Page::Settings);
        assert_eq!(app.read(cx).count(), 0);
        w.click("back", cx);
        w.click("theme", cx);
        assert!(!cx.theme().is_dark());
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "会议复盘\n");
        w.click("expand", cx);
        w.render_frame(cx);
        assert!(w.find("new").visible());
        w.click("collapse", cx);
        assert!(!app.read(cx).drawer);
    })
    .unwrap();
}
#[gpui_kit::test]
fn starters_search_history_and_confirmation(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click(("prompt", 0usize), cx);
        assert!(app.read(cx).input.read(cx).value().contains("会议"));
        app.update(cx, |s, cx| {
            s.stash(cx).unwrap();
            let db = s.local.as_mut().unwrap();
            let r = db.begin("另一个主题", false).unwrap();
            db.delta(r.ticket, "一份记录");
            db.finish(r.ticket, Ok(())).unwrap();
            s.refresh(cx);
            s.sync_list(true, cx);
            s.set_input("草稿".into(), w, cx);
        });
        w.render_frame(cx);
        w.click("new", cx);
        assert!(!app.read(cx).active());
        w.click("thread-1", cx);
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "草稿");
        w.click("more", cx);
        w.click("copy-all", cx);
        assert!(
            cx.read_from_clipboard()
                .unwrap()
                .text()
                .unwrap()
                .contains("一份记录")
        );
        w.click("more", cx);
        w.click("delete", cx);
        assert!(app.read(cx).active());
        w.click("dismiss", cx);
        assert_eq!(app.read(cx).count(), 2);
        w.click("more", cx);
        w.click("archive", cx);
        assert!(!app.read(cx).active());
        w.click("archives", cx);
        w.click("thread-1", cx);
        assert_eq!(app.read(cx).count(), 2);
        assert!(app.read(cx).archived);
    })
    .unwrap();
}

#[gpui_kit::test]
fn switching_endpoint_forgets_credentials(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.key
                .update(cx, |k, cx| k.set_value("first-service-only", w, cx));
            s.model.update(cx, |m, cx| m.set_value("model-a", w, cx));
            s.models.push("model-a".into());
            s.base.update(cx, |b, cx| {
                b.focus(w, cx);
                b.select_all(w, cx);
            });
        });
        w.render_frame(cx);
        w.input("http://127.0.0.1:11434/v1", cx);
    })
    .unwrap();
    cx.update_window(win, |_, _, cx| {
        let s = app.read(cx);
        assert!(s.key.read(cx).value().is_empty());
        assert!(s.model.read(cx).value().is_empty());
        assert!(s.models.is_empty());
        assert_eq!(s.endpoint, super::DEFAULT_BASE);
    })
    .unwrap();
}

#[gpui_kit::test]
fn server_archive_ack_preserves_latest_drafts(cx: &mut TestAppContext) {
    use serde_json::json;
    use std::sync::mpsc;
    let (win, app) = fixture(cx, false);
    cx.update_window(win,|_,w,cx|app.update(cx,|s,cx|{
        s.local=None;
        let (tx,rx)=mpsc::channel();
        s.socket=Some(tx);
        s.client.connected();
        s.set_input("新对话草稿".to_owned(),w,cx);
        s.choose("a",w,cx);
        let frame=rx.try_recv().unwrap();
        s.receive(super::Event::Frame(json!({"type":"desktop.thread.open.result","id":frame["id"],"thread_id":"a","ok":true,
        "history":{"title":"测试","thread_id":"a","messages":[],"hidden_messages":0},
        "owned_run_id":null,"running":false})),w,cx);
        s.set_input("对话草稿".into(),w,cx);
        s.remove(false,w,cx);
        let state=rx.try_recv().unwrap();
        s.receive(super::Event::Frame(json!({"type":"desktop.archive.state.result","id":state["id"],"thread_id":"a",
            "ok":true,"state":{"activity":"idle","revision":"b".repeat(64),"archived":false}})),w,cx);
        let set=rx.try_recv().unwrap();
        assert_eq!(set["type"],"desktop.archive.set");
        s.set_input("申请归档后继续输入".into(),w,cx);
        s.receive(super::Event::Frame(json!({"type":"desktop.archive.set.result","id":set["id"],"ok":true,"saved":true,"thread_id":"a","archived":true})),w,cx);
        assert_eq!(s.input.read(cx).value().as_ref(),"新对话草稿");
        s.archive_list(w,cx);
        s.choose("a",w,cx);
        assert_eq!(s.input.read(cx).value().as_ref(),"申请归档后继续输入");
        s.fresh(w,cx);
        assert_eq!(s.input.read(cx).value().as_ref(),"新对话草稿");
        s.offline(cx);
        assert!(s.disconnected);
        assert_eq!(s.drafts.len(),2);
        assert!(s.client.messages.is_empty());
    })).unwrap();
}

#[gpui_kit::test]
fn keyboard_to_loopback_stream_and_saved_history(cx: &mut TestAppContext) {
    use std::io::Write;
    use std::time::{Duration, Instant};
    let (win, app) = fixture(cx, false);
    let (base, server) = super::inference::tests::serve(move |socket, headers, body| {
        assert!(headers.starts_with("POST /v1/chat/completions "));
        let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(request["messages"][0]["content"], "测试输入");
        assert_eq!(request["model"], "local-test");
        assert_eq!(request["stream_options"]["include_usage"], true);
        socket.write_all("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"测试\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"完成\"},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":64,\"prompt_cache_hit_tokens\":12}}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"prompt_tokens_details\":{\"cached_tokens\":85}}}\n\ndata: [DONE]\n\n".as_bytes()).unwrap();
    });
    // GPUI's deterministic test scheduler requires wake-ups on its owning thread.
    // Forward the real HTTP worker's events from the test thread into the unchanged UI pump.
    let (tx, rx) = async_channel::bounded(16);
    let ui_tx = cx
        .update_window(win, |_, _, cx| {
            app.update(cx, |s, _| std::mem::replace(&mut s.tx, tx))
        })
        .unwrap();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
        });
        w.render_frame(cx);
        w.click("request-usage", cx);
        app.update(cx, |s, cx| {
            assert!(s.request_usage);
            assert_eq!(
                s.local
                    .as_ref()
                    .unwrap()
                    .get("request_usage")
                    .unwrap()
                    .as_deref(),
                Some("on")
            );
            s.base.update(cx, |b, cx| b.set_value(base, w, cx));
            s.model.update(cx, |m, cx| m.set_value("local-test", w, cx));
            s.settings(true, w, cx);
        });
        w.render_frame(cx);
        w.click("composer", cx);
        w.input("测试输入", cx);
        w.press("enter", cx);
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        while let Ok(event) = rx.try_recv() {
            ui_tx.try_send(event).unwrap();
        }
        cx.run_until_parked();
        if cx
            .update_window(win, |_, _, cx| !app.read(cx).busy())
            .unwrap()
        {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    server.join().unwrap();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find(("line", 1usize)).visible());
        assert_eq!(app.read(cx).cache.known, 1);
        assert!(
            app.read(cx)
                .cache
                .description()
                .contains("85 / 100 输入 token（85.0%）")
        );
        w.click("new", cx);
        assert!(app.read(cx).input.read(cx).value().is_empty());
        w.click("thread-1", cx);
        let s = app.read(cx);
        assert_eq!(s.local.as_ref().unwrap().lines[1].body, "测试完成");
    })
    .unwrap();
}

#[test]
fn cache_counts_weight_by_input_and_ignore_stale_or_duplicate_tickets() {
    let mut stats = super::CacheStats::default();
    for (ticket, read) in [
        (
            1,
            Some(super::inference::CacheRead {
                input: 100,
                cached: 60,
            }),
        ),
        (2, None),
        (
            3,
            Some(super::inference::CacheRead {
                input: 20,
                cached: 0,
            }),
        ),
    ] {
        stats.ticket = Some(ticket);
        stats.record(ticket - 1, None);
        stats.record(ticket, read);
        stats.record(ticket, read);
    }
    assert_eq!((stats.known, stats.unknown), (2, 1));
    assert!(stats.description().contains("60 / 120 输入 token（50.0%）"));
}

#[cfg(all(target_os = "macos", feature = "native-runtime"))]
#[gpui_kit::test]
fn local_services_are_explicit_and_navigation_preserves_drafts(cx: &mut TestAppContext) {
    use crate::meeting::Source;
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("composer", cx);
        w.input("保留草稿", cx);
        w.click("meetings", cx);
        assert!(app.read(cx).page == Page::Meetings);
        assert!(w.find("record").visible() && w.find("import").visible());
        for (i, source) in [Source::Microphone, Source::Screen, Source::ScreenAndMic]
            .into_iter()
            .enumerate()
        {
            w.click(("capture-mode", i), cx);
            assert_eq!(app.read(cx).studio.source, source);
        }
        w.click("web", cx);
        assert!(app.read(cx).page == Page::Web);
        assert!(w.find("visit").visible());
        w.click("tasks", cx);
        assert!(app.read(cx).page == Page::Tasks);
        let studio = &app.read(cx).studio;
        assert!(
            studio.runtime.running().is_empty()
                && !studio.runtime.connected()
                && studio.history.is_empty()
        );
        w.click("back", cx);
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "保留草稿");
    })
    .unwrap();
}

#[cfg(all(target_os = "macos", feature = "native-runtime"))]
#[gpui_kit::test]
fn narrow_drawer_keeps_new_tools_in_reach(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, true);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("expand", cx);
        for id in ["meetings", "web", "tasks", "preferences"] {
            let el = w.find(id);
            let b = el.bounds();
            assert!(
                el.visible() && b.top() >= px(0.) && b.bottom() <= px(460.),
                "{id} {b:?}"
            );
        }
        w.click("meetings", cx);
        assert!(app.read(cx).page == Page::Meetings && !app.read(cx).drawer);
        let b = w.find("record").bounds();
        assert!(b.bottom() <= px(460.) && b.right() <= px(440.));
    })
    .unwrap()
}

#[cfg(all(target_os = "macos", feature = "native-runtime"))]
#[gpui_kit::test]
fn folder_reader_search_draft_and_release(cx: &mut TestAppContext) {
    use std::{
        sync::{Arc, atomic::AtomicBool},
        time::Duration,
    };
    let root = tempfile::Builder::new()
        .prefix("library-fixture-")
        .tempdir()
        .unwrap();
    let path = root.path().canonicalize().unwrap().join("notes");
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("a.md"), "不相关").unwrap();
    std::fs::write(path.join("b.txt"), "交付安排").unwrap();
    let lib = crate::library::Library::open(&path, &AtomicBool::new(false)).unwrap();
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("resources", cx);
        assert!(app.read(cx).page == Page::Resources);
        assert!(w.find("folder").visible());
        app.update(cx, |s, cx| {
            s.studio.runtime.library = Some(Arc::new(lib));
            s.studio.query.update(cx, |input, cx| input.focus(w, cx));
            s.set_input("已有草稿".into(), w, cx)
        });
        w.render_frame(cx);
        w.input("交付", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.read(cx).studio.results, [1]);
        w.click(("local-file", 1usize), cx);
        w.click("insert-file", cx);
        let draft = app.read(cx).input.read(cx).value();
        assert!(
            draft.starts_with("已有草稿")
                && draft.contains("交付安排")
                && !draft.contains("不相关")
        );
        assert!(!app.read(cx).busy() && app.read(cx).page == Page::Chat);
        w.click("resources", cx);
        w.click("release", cx);
        assert!(app.read(cx).studio.runtime.library.is_none());
        assert!(app.read(cx).studio.results.is_empty());
    })
    .unwrap();
}
