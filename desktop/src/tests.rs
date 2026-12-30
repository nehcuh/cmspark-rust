use super::{Mode, Page, Store, Workspace, ui};
use gpui_kit::{
    AnyWindowHandle, AppContext, Entity, TestAppContext, component::ActiveTheme, px, size,
};
use gpui_kit::{base::Root, test::TestWindowExt};

#[test]
fn packaged_navigation_excludes_snapshot_controls_and_linked_mode() {
    for flag in [
        "--meeting",
        "--jobs",
        "--settings",
        "settings",
        "settings-ui",
    ] {
        assert!(super::accepts_flag(flag, false, true));
        assert!(!super::accepts_flag(flag, false, false));
    }
    for flag in [
        "--mini", "--empty", "--chat", "--dark", "--tools", "--narrow",
    ] {
        assert!(!super::accepts_flag(flag, false, true));
        assert!(super::accepts_flag(flag, true, false));
    }
}

pub(crate) fn fixture(
    cx: &mut TestAppContext,
    small: bool,
) -> (AnyWindowHandle, Entity<Workspace>) {
    fixture_with_store(cx, Store::memory(), small)
}

pub(crate) fn fixture_with_store(
    cx: &mut TestAppContext,
    db: Store,
    small: bool,
) -> (AnyWindowHandle, Entity<Workspace>) {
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
        let app = cx.new(|cx| Workspace::new(Mode::Local(Box::new(db)), w, cx));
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
fn current_public_id_available_even_when_filtered_out(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, true);
    cx.update_window(win, |_, w, cx| {
        let id = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let task = db.begin("测试", false).unwrap();
            db.delta(task.ticket, "已完成");
            db.finish(task.ticket, Ok(())).unwrap();
            let id = db.public_id(db.selected).unwrap();
            s.search
                .update(cx, |i, cx| i.set_value("无匹配结果", w, cx));
            s.refresh(cx);
            s.sync_list(true, cx);
            assert!(s.rows.is_empty());
            id
        });
        w.render_frame(cx);
        w.click("more", cx);
        w.render_frame(cx);
        for name in [
            "current-thread-id",
            "rename",
            "pin",
            "archive",
            "delete",
            "copy-all",
            "dismiss",
        ] {
            let item = w.find(name);
            let b = item.bounds();
            assert!(
                item.visible() && b.left() >= px(0.) && b.right() <= px(440.),
                "{name} {b:?}"
            );
        }
        w.click("current-thread-id", cx);
        assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), id);
        assert!(app.read(cx).active());
    })
    .unwrap();
}

#[gpui_kit::test]
fn starters_search_history_and_confirmation(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        #[cfg(feature = "native-runtime")]
        {
            w.click(("prompt", 0usize), cx);
            assert!(app.read(cx).page == Page::Meetings);
            app.update(cx, |s, cx| {
                s.page(Page::Chat, w, cx);
                s.set_input("桌面接力验收".into(), w, cx);
            });
            w.render_frame(cx);
            w.click(("prompt", 1usize), cx);
            w.render_frame(cx);
            assert_eq!(
                app.read(cx).host.task_mode,
                crate::host::coordinator::TaskMode::PublicBrowse
            );
            w.click(("prompt", 2usize), cx);
            w.render_frame(cx);
            assert!(app.read(cx).web_open());
            assert!(app.read(cx).host.server.is_none());
            w.click("web-turn", cx);
            assert_eq!(
                app.read(cx).host.task_mode,
                crate::host::coordinator::TaskMode::PublicBrowse
            );
            assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "桌面接力验收");
        }
        #[cfg(not(feature = "native-runtime"))]
        {
            w.click(("prompt", 0usize), cx);
            assert!(app.read(cx).input.read(cx).value().contains("会议"));
        }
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
    let before = chrono::Local::now().date_naive();
    let (base, server) = super::inference::tests::serve(move |socket, headers, body| {
        assert!(headers.starts_with("POST /v1/chat/completions "));
        let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let messages = request["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        let system = messages[0]["content"].as_str().unwrap();
        assert!(
            [before, chrono::Local::now().date_naive()]
                .iter()
                .any(|date| system.starts_with(&format!("设备本地日期 {date}（星期")))
        );
        assert!(system.contains("UTC") && system.contains("实时"));
        assert_eq!(
            messages[1],
            serde_json::json!({"role":"user","content":"测试输入"})
        );
        assert!(request.get("tools").is_none());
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
        let lines = &s.local.as_ref().unwrap().lines;
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].body, "测试输入");
        assert_eq!(lines[1].body, "测试完成");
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
        stats.pending.insert(ticket);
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
            assert_eq!(app.read(cx).studio.mac.source, source);
        }
        w.click("resources", cx);
        assert!(app.read(cx).page == Page::Resources);
        w.click("hub-tab-tasks", cx);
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
        for id in [
            "nav-chat",
            "meetings",
            "resources",
            "sidebar-live-status",
            "preferences",
        ] {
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

#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
fn folder_reader_search_draft_and_release(cx: &mut TestAppContext) {
    use std::{
        sync::{Arc, atomic::AtomicBool},
        time::Duration,
    };
    let root = crate::execution::fixture_project();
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
        #[cfg(not(target_os = "macos"))]
        w.click(("resource-section", 0usize), cx);
        assert!(w.find("folder").visible());
        app.update(cx, |s, cx| {
            s.studio.runtime.library = Some(Arc::new(lib));
            s.studio
                .files
                .query
                .update(cx, |input, cx| input.focus(w, cx));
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
        assert_eq!(app.read(cx).studio.files.results, [1]);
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
        assert!(app.read(cx).studio.files.results.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn remote_approval_is_session_scoped_and_unchanged_while_editing(cx: &mut TestAppContext) {
    use crate::inference::Provider;
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| s.page(Page::Settings, w, cx));
        w.render_frame(cx);
        w.click(("provider", 1usize), cx);
        assert_eq!(app.read(cx).form_provider(), Provider::OpenAi);
        assert_eq!(app.read(cx).connection_state.provider, Provider::Local);
        assert!(w.find("models").disabled().unwrap());
        assert!(w.find("save").disabled().unwrap());
        w.click("authorize-model", cx);
        assert!(!app.read(cx).approved(cx));
        assert!(app.read(cx).connection.contains("API Key"));
        app.update(cx, |s, cx| {
            s.key
                .update(cx, |v, cx| v.set_value("synthetic-key", w, cx));
            s.model.update(cx, |v, cx| v.set_value("test-model", w, cx));
        });
        w.render_frame(cx);
        w.click("authorize-model", cx);
        w.click("save", cx);
        let state = app.read(cx);
        assert!(state.page == Page::Chat);
        assert!(state.secret.is_empty());
        assert_eq!(
            state.active_endpoint().unwrap().provider(),
            Provider::OpenAi
        );
        assert_eq!(state.local.as_ref().unwrap().get("base").unwrap(), None);
        assert_eq!(state.local.as_ref().unwrap().get("model").unwrap(), None);
        let worker = state.active_endpoint().unwrap();
        app.update(cx, |s, _| {
            s.cache.pending.insert(77);
            s.cache.record(
                77,
                Some(super::inference::CacheRead {
                    input: 100,
                    cached: 90,
                }),
            );
            s.cache.pending.insert(78);
        });
        w.click("preferences", cx);
        assert!(app.read(cx).cache_summary(cx).contains("90.0%"));
        w.click("save", cx);
        assert_eq!(app.read(cx).cache.known, 1);
        w.click("preferences", cx);
        w.click(("provider", 3usize), cx);
        w.render_frame(cx);
        assert!(w.try_find("request-usage").is_none());
        app.update(cx, |s, _| {
            s.cache.record(
                78,
                Some(super::inference::CacheRead {
                    input: 200,
                    cached: 100,
                }),
            )
        });
        let state = app.read(cx);
        assert!(state.key.read(cx).value().is_empty());
        assert!(!state.form_approved(cx));
        assert!(state.approved(cx));
        assert_eq!(state.chosen, "test-model");
        assert_eq!(
            state.active_endpoint().unwrap().provider(),
            Provider::OpenAi
        );
        assert_eq!(
            state.base.read(cx).value().as_ref(),
            Provider::Anthropic.default_base()
        );
        assert_eq!(state.cache.known, 2);
        assert!(state.cache_summary(cx).contains("启用此连接后"));
        assert!(!worker.is_revoked());
        w.click("cancel", cx);
        let state = app.read(cx);
        assert!(state.form_approved(cx));
        assert_eq!(state.form_provider(), Provider::OpenAi);
        assert_eq!(state.key.read(cx).value().as_str(), "synthetic-key");
    })
    .unwrap()
}

#[gpui_kit::test]
fn persisted_remote_strings_never_authorize_network_access(cx: &mut TestAppContext) {
    let db = Store::memory();
    db.set("base", "https://provider.test/v1").unwrap();
    db.set("model", "forged").unwrap();
    cx.update(gpui_kit::init);
    let mut view = None;
    let win = cx.open_window(size(px(690.), px(740.)), |w, cx| {
        let app = cx.new(|cx| Workspace::new(Mode::Local(Box::new(db)), w, cx));
        view = Some(app.clone());
        Root::new(app, w, cx)
    });
    let app = view.unwrap();
    cx.run_until_parked();
    cx.update_window(win.into(), |_, w, cx| {
        let state = app.read(cx);
        assert_eq!(
            state.connection_state.provider,
            super::inference::Provider::Local
        );
        assert!(state.connection_state.remote.is_none());
        assert_eq!(state.active_endpoint().unwrap().base(), super::DEFAULT_BASE);
        if !cfg!(feature = "snapshot") {
            assert!(state.chosen.is_empty());
        }
        app.update(cx, |s, cx| s.page(Page::Settings, w, cx));
        w.render_frame(cx);
        #[cfg(feature = "native-runtime")]
        {
            w.click("settings-general", cx);
            w.render_frame(cx);
        }
        assert!(w.try_find("check-native-release").is_some());
        assert!(!app.read(cx).updates.busy());
        assert!(app.read(cx).updates.last.is_none());
    })
    .unwrap();
}

#[test]
fn standalone_data_never_resolves_against_the_working_directory() {
    use std::path::PathBuf;
    assert!(super::data_path(|_| None).is_none());
    assert!(super::data_path(|_| Some(PathBuf::from("relative"))).is_none());
    #[cfg(target_os = "macos")]
    assert_eq!(
        super::data_path(|_| Some("/Users/sample".into())).unwrap(),
        PathBuf::from("/Users/sample/Library/Application Support/CMspark Native")
    );
    #[cfg(target_os = "linux")]
    {
        assert_eq!(
            super::data_path(|k| (k == "HOME").then(|| "/home/sample".into())).unwrap(),
            PathBuf::from("/home/sample/.local/share/cmspark-native")
        );
        assert_eq!(
            super::data_path(|k| (k == "XDG_DATA_HOME").then(|| "/tmp/data".into())).unwrap(),
            PathBuf::from("/tmp/data/cmspark-native")
        );
    }
    #[cfg(target_os = "windows")]
    assert_eq!(super::data_path(|k|(k=="LOCALAPPDATA").then(||r"C:\Users\sample\AppData\Local".into())).unwrap(),PathBuf::from(r"C:\Users\sample\AppData\Local\CMspark Native"));
}

#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
fn single_document_pairing_is_visible_but_off_by_default(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        // Legacy `Page::Web` is retired (`docs/ROADMAP.md` §4 Phase 3B); single-document pairing
        // now lives inside `Settings -> 浏览器扩展` (`pair-settings`) and stays off by default.
        assert!(w.try_find("web").is_none());
        w.click("preferences", cx);
        w.render_frame(cx);
        w.click("pair-settings", cx);
        w.render_frame(cx);
        assert!(w.find("tab-pair").visible());
        assert!(app.read(cx).tabs.owner().is_none());
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
            "用户刚刚复制的普通文本".into(),
        ));
        w.click("tab-pair", cx);
        w.render_frame(cx);
        let pasted = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        assert!(pasted.starts_with("CM1-"), "一次点击就应复制单页连接码");
        assert!(app.read(cx).tabs.code() == Some(pasted.as_str()));
        assert!(app.read(cx).host.server.is_none());
        assert!(!app.read(cx).host.tools);
        w.click("tab-cancel", cx);
        assert!(app.read(cx).tabs.owner().is_none());
    })
    .unwrap()
}
#[cfg(all(target_os = "macos", feature = "native-runtime"))]
#[gpui_kit::test]
fn command_approval_never_overlaps_preview_and_clears_on_navigation(cx: &mut TestAppContext) {
    use crate::execution::{Mode, Prepared};
    for small in [true, false] {
        let (win, app) = fixture(cx, small);
        cx.update_window(win, |_, w, cx| {
            let width = if small { 440. } else { 1110. };
            let dir = tempfile::Builder::new()
                .prefix("ui-")
                .tempdir_in("/private/tmp")
                .unwrap();
            for n in [1, 6144] {
                app.update(cx, |s, cx| {
                    s.page(Page::Resources, w, cx);
                    s.studio.tools.show = true;
                    cx.notify()
                });
                w.render_frame(cx);
                let before = w.find("prepare-process").bounds();
                let preview = Prepared::inspect(
                    Mode::Terminal,
                    std::path::Path::new("/bin/pwd"),
                    dir.path(),
                    &format!(r#"["{}"]"#, "a".repeat(n)),
                    "",
                    "",
                )
                .unwrap();
                app.update(cx, |s, cx| {
                    s.studio.tools.pending = Some(preview);
                    cx.notify()
                });
                w.render_frame(cx);
                let approve = w.find("confirm-process");
                let bounds = approve.bounds();
                assert!(
                    bounds.left() > before.right() && bounds.right() <= px(width),
                    "{before:?} {bounds:?}"
                );
                assert!(bounds.top() < px(700.), "{bounds:?}");
                assert!(approve.disabled().unwrap());
                app.update(cx, |s, cx| s.page(Page::Tasks, w, cx));
                assert!(app.read(cx).studio.tools.pending.is_none());
            }
        })
        .unwrap();
    }
}
#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
fn completion_requires_proof_and_explicit_final_click(cx: &mut TestAppContext) {
    use crate::{planner::Plan, store::jobs::Kind};
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        let id = app.update(cx, |s, cx| {
            s.page(Page::Tasks, w, cx);
            let db = s.local.as_ref().unwrap();
            let id = db.start_job(Kind::Plan, None, "").unwrap().id;
            db.publish_plan(id, &Plan::new("整理", r#"{"steps":["复核"]}"#).unwrap())
                .unwrap();
            s.open_plan(id, w, cx);
            id
        });
        w.render_frame(cx);
        assert!(w.find("finish-plan").disabled().unwrap());
        w.click(("edit-proof", 0usize), cx);
        w.render_frame(cx);
        w.input("已逐条对照原文", cx);
        w.click(("save-proof", 0usize), cx);
        w.render_frame(cx);
        assert_ne!(w.find("finish-plan").disabled(), Some(true));
        let read = |cx: &gpui_kit::App| {
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .plan(Some(id))
                .unwrap()
                .unwrap()
                .plan
        };
        assert!(!read(cx).finished());
        w.click("finish-plan", cx);
        assert!(read(cx).finished());
        w.render_frame(cx);
        w.click(("edit-proof", 0usize), cx);
        assert!(read(cx).finished());
        w.render_frame(cx);
        w.input("补记", cx);
        w.click(("cancel-proof", 0usize), cx);
        assert!(read(cx).finished());
        assert_eq!(read(cx).steps()[0].1.as_deref(), Some("已逐条对照原文"));
        w.render_frame(cx);
        w.click(("edit-proof", 0usize), cx);
        w.render_frame(cx);
        w.input("更正", cx);
        w.click(("save-proof", 0usize), cx);
        assert!(!read(cx).finished());
        assert!(read(cx).steps()[0].1.as_ref().unwrap().contains("更正"));
    })
    .unwrap()
}

#[gpui_kit::test]
fn revoked_session_clears_secrets_and_cancels_foreground_and_pending_list(cx: &mut TestAppContext) {
    use crate::inference::{CANCELLED, Provider};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.select_provider(Provider::Gemini, w, cx);
            s.base.update(cx, |b, cx| {
                b.set_value(format!("  {}  ", Provider::Gemini.default_base()), w, cx)
            });
            s.key
                .update(cx, |v, cx| v.set_value("synthetic-key", w, cx));
            s.model.update(cx, |v, cx| v.set_value("demo", w, cx));
        });
        w.render_frame(cx);
        w.click("authorize-model", cx);
        assert!(app.read(cx).form_approved(cx));
        w.click("save", cx);
        let old = app.read(cx).active_endpoint().unwrap();
        assert_eq!(old.base(), Provider::Gemini.default_base());
        assert_eq!(app.read(cx).chosen, "demo");
        let list = Arc::new(AtomicBool::new(false));
        let run = app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.connection_state.request = Some(list.clone());
            s.local.as_mut().unwrap().begin("synthetic", false).unwrap()
        });
        w.render_frame(cx);
        w.click("authorize-model", cx);
        assert!(list.load(Ordering::Acquire));
        assert!(run.cancel.load(Ordering::Acquire));
        app.update(cx, |s, cx| {
            s.receive(
                super::Event::Models(list, Ok(vec!["stale".to_owned()])),
                w,
                cx,
            );
            s.receive(super::Event::Done(run.ticket, Ok(None)), w, cx);
        });
        let s = app.read(cx);
        assert!(!s.busy() && !s.approved(cx));
        assert!(s.models.is_empty() && s.chosen.is_empty());
        assert!(s.key.read(cx).value().is_empty() && s.secret.is_empty());
        assert_eq!(
            old.stream_measured("", vec![], Default::default(), false, |_| panic!())
                .unwrap_err(),
            CANCELLED
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn address_edit_cannot_reauthorize_a_previous_key_even_in_one_ui_transaction(
    cx: &mut TestAppContext,
) {
    use crate::inference::Provider;
    let (win, app) = fixture(cx, false);
    for same_tick in [false, true] {
        let old = cx
            .update_window(win, |_, w, cx| {
                let old = app.update(cx, |s, cx| {
                    s.page(Page::Settings, w, cx);
                    s.select_provider(Provider::OpenAi, w, cx);
                    s.key
                        .update(cx, |v, cx| v.set_value("synthetic-old-key", w, cx));
                    s.model.update(cx, |v, cx| v.set_value("demo", w, cx));
                    s.toggle_approval(w, cx);
                    s.settings(true, w, cx);
                    s.page(Page::Settings, w, cx);
                    let old = s.active_endpoint().unwrap();
                    assert_eq!(old.provider(), Provider::OpenAi);
                    s.base.update(cx, |b, cx| {
                        if same_tick {
                            b.set_value("https://second.test/v1", w, cx);
                        } else {
                            b.focus(w, cx);
                            b.select_all(w, cx);
                        }
                    });
                    if same_tick {
                        s.toggle_approval(w, cx);
                        assert!(s.key.read(cx).value().is_empty());
                        assert!(!s.form_approved(cx));
                    }
                    old
                });
                w.render_frame(cx);
                if !same_tick {
                    w.input("https://first.test/v1", cx);
                    w.render_frame(cx);
                }
                old
            })
            .unwrap();
        cx.update_window(win, |_, w, cx| {
            let s = app.read(cx);
            assert!(!s.form_approved(cx));
            assert!(s.key.read(cx).value().is_empty());
            assert_eq!(s.chosen, "demo");
            assert!(s.approved(cx) && !old.is_revoked());
            app.update(cx, |s, cx| {
                s.page(Page::Chat, w, cx);
                assert!(s.form_approved(cx));
                s.toggle_approval(w, cx);
                assert!(old.is_revoked());
            });
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn local_worker_clones_are_revoked_only_after_a_key_or_provider_change_is_applied(
    cx: &mut TestAppContext,
) {
    use crate::inference::{CANCELLED, Provider};
    let (win, app) = fixture(cx, false);
    for change_provider in [false, true] {
        let old = cx
            .update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.page(Page::Settings, w, cx);
                    s.key.update(cx, |v, cx| v.set_value("local-only", w, cx));
                    s.model.update(cx, |v, cx| v.set_value("demo", w, cx));
                    s.settings(true, w, cx);
                    assert!(!s.secret.is_empty());
                    let old = s.active_endpoint().unwrap();
                    s.page(Page::Settings, w, cx);
                    if change_provider {
                        s.select_provider(Provider::Responses, w, cx);
                    } else {
                        s.key.update(cx, |v, cx| v.set_value("replacement", w, cx));
                    }
                    old
                })
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            let s = app.read(cx);
            assert!(!s.secret.is_empty() && !old.is_revoked());
            assert_eq!(s.key.read(cx).value().is_empty(), change_provider);
            app.update(cx, |s, cx| {
                if change_provider {
                    s.key
                        .update(cx, |v, cx| v.set_value("key-for-new-service", w, cx));
                    s.model
                        .update(cx, |v, cx| v.set_value("new-service", w, cx));
                    s.toggle_approval(w, cx);
                }
                s.settings(true, w, cx);
            });
            assert_eq!(
                old.stream_measured("", vec![], Default::default(), false, |_| panic!())
                    .unwrap_err(),
                CANCELLED
            );
        })
        .unwrap();
    }
}

#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
fn changing_provider_discards_a_queued_model_plan_but_keeps_manual_work(cx: &mut TestAppContext) {
    use crate::inference::Provider;
    use crate::runtime::Request;
    use std::io::Write;
    let (base, server) = crate::inference::tests::serve(|stream, _, _| {
        let content = serde_json::json!({"steps":["合成步骤"]}).to_string();
        let response =
            serde_json::json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]});
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{response}",
            response.to_string().len()
        )
        .unwrap();
    });
    let (win, app) = fixture(cx, false);
    let (tx, rx) = async_channel::unbounded();
    for use_model in [true, false] {
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let model = if use_model {
                    s.base.update(cx, |b, cx| b.set_value(base.clone(), w, cx));
                    s.model.update(cx, |m, cx| m.set_value("local", w, cx));
                    s.settings(true, w, cx);
                    Some(s.configured_model(w, cx).unwrap())
                } else {
                    None
                };
                s.studio
                    .runtime
                    .submit(
                        s.local.as_ref().unwrap(),
                        &tx,
                        Request::Plan("合成工作".into(), model),
                    )
                    .unwrap();
            })
        })
        .unwrap();
        let event = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
                    .await
                    .unwrap()
                    .unwrap()
            });
        let super::Event::Work(event) = event else {
            panic!()
        };
        assert!(matches!(
            &*event,
            crate::runtime::Update::Finished { result: Ok(_), .. }
        ));
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.select_provider(
                    if use_model {
                        Provider::Responses
                    } else {
                        Provider::Local
                    },
                    w,
                    cx,
                );
                assert!(!s.studio.runtime.running()[0].stopping());
                if use_model {
                    s.key
                        .update(cx, |v, cx| v.set_value("fixture-secret", w, cx));
                    s.toggle_approval(w, cx);
                }
                s.model
                    .update(cx, |v, cx| v.set_value("new-service", w, cx));
                s.settings(true, w, cx);
                let db = s.local.as_ref().unwrap();
                assert_eq!(s.studio.runtime.running()[0].stopping(), use_model);
                let job = s.studio.runtime.apply(db, *event).unwrap().unwrap();
                assert_eq!(job.state, if use_model { "stopped" } else { "done" });
                assert_eq!(db.plan(None).unwrap().is_none(), use_model);
            })
        })
        .unwrap();
    }
    server.join().unwrap();
}

#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
fn crash_recovers_only_checkpointed_chunks_from_each_live_thread(cx: &mut TestAppContext) {
    use crate::store::private_test_dir;
    use std::time::Duration;

    let live = private_test_dir();
    let snapshot = private_test_dir();
    let (win, app) = fixture_with_store(cx, Store::open(live.path()).unwrap(), false);
    let (first, second, line) = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let a = db.begin("主窗问题", false).unwrap();
                let first = db.selected;
                let line = db.line_for_ticket(a.ticket).unwrap();
                db.select(0).unwrap();
                let b = db.begin("另一问题", false).unwrap();
                let second = db.selected;
                for (ticket, text) in [(a.ticket, "首段"), (b.ticket, "乙"), (a.ticket, "甲")] {
                    s.receive(super::Event::Chunk(ticket, text.into()), w, cx);
                }
                (first, second, line)
            })
        })
        .unwrap();
    cx.run_until_parked();
    // If the first attempt meets a writer, retry even when the stream has stalled.
    let lock = rusqlite::Connection::open(live.path().join("conversations.sqlite3")).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    lock.execute_batch("ROLLBACK").unwrap();
    cx.update(|cx| {
        let db = app.read(cx).local.as_ref().unwrap();
        assert_eq!(db.line_body_for_test(line).as_deref(), Some(""));
    });
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    cx.update(|cx| {
        let db = app.read(cx).local.as_ref().unwrap();
        assert_eq!(db.line_state_for_test(line).as_deref(), Some("live"));
        db.vacuum_snapshot_for_crash_test(&snapshot.path().join("conversations.sqlite3"))
            .unwrap();
    });

    for _ in 0..2 {
        let mut db = Store::open(snapshot.path()).unwrap();
        assert!(!db.busy());
        for (thread, text) in [(first, "首段甲"), (second, "乙")] {
            db.select(thread).unwrap();
            assert_eq!(db.lines.len(), 2);
            assert_eq!(db.lines[1].body, text);
            assert_eq!(db.lines[1].state, "上次生成意外中断");
        }
    }
    let mut db = Store::open(snapshot.path()).unwrap();
    db.select(first).unwrap();
    let retry = db.begin("主窗问题", true).unwrap();
    assert_eq!(retry.messages.len(), 1);
    assert_eq!(retry.messages[0]["content"], "主窗问题");
}

#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
fn close_commits_partial_reply_and_rejects_late_events(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let run = db.begin("会话", false).unwrap();
            assert!(db.delta(run.ticket, "部分回答"));
            s.set_input("保留草稿".to_owned(), w, cx);
            assert!(s.try_close(cx));
            assert!(run.cancel.load(Ordering::Acquire));
            assert!(s.studio.quitting && !s.busy());
            s.receive(super::Event::Chunk(run.ticket, "迟到".into()), w, cx);
            s.receive(super::Event::Done(run.ticket, Ok(None)), w, cx);
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.lines.last().unwrap().body, "部分回答");
            assert_eq!(db.lines.last().unwrap().state, "已停止生成");
            assert_eq!(db.draft().unwrap(), "保留草稿");
            #[cfg(target_os = "macos")]
            s.menu_command(crate::menu::Command::Quit, w, cx);
            assert!(s.try_close(cx));
        })
    })
    .unwrap();
}

#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
#[ignore = "Real isolated Chrome, synthetic loopback page and GPUI"]
fn browser_reviewed_address_is_not_overwritten_by_redacted_snapshots(cx: &mut TestAppContext) {
    use crate::{browser::tests::Site, runtime::Request};
    use std::time::{Duration, Instant};
    let site = Site::start();
    let (win, app) = fixture(cx, false);
    let raw = format!("{}/?q=QUERY_ONLY#section", site.base);
    let (tx, rx) = async_channel::unbounded();
    for step in ["reject", "open", "read", "close"] {
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                if step == "reject" {
                    s.tx = tx.clone();
                    s.studio
                        .web
                        .address
                        .update(cx, |v, cx| v.set_value("bad-url", w, cx));
                    s.navigate(cx);
                } else if step == "open" {
                    s.studio
                        .web
                        .address
                        .update(cx, |v, cx| v.set_value(raw.clone(), w, cx));
                    s.navigate(cx);
                } else if step == "read" {
                    s.run_task(Request::Operate(crate::browser::Action::Read), cx);
                } else {
                    s.run_task(Request::Close, cx);
                }
            })
        })
        .unwrap();
        let start = Instant::now();
        let event = loop {
            if let Ok(e) = rx.try_recv() {
                break e;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{step}");
            std::thread::sleep(Duration::from_millis(5));
        };
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.receive(event, w, cx);
                let address = s.studio.web.address.read(cx).value();
                match step {
                    "reject" => assert_eq!(address.as_ref(), "bad-url"),
                    "close" => assert!(address.is_empty()),
                    _ => {
                        assert_eq!(address.as_ref(), raw.as_str());
                        let snapshot = s.studio.runtime.snapshot.as_ref().unwrap();
                        assert_eq!(snapshot.url, format!("{}/", site.base));
                    }
                }
                assert!(
                    !s.local
                        .as_ref()
                        .unwrap()
                        .jobs(false, 8)
                        .unwrap()
                        .iter()
                        .any(|job| job.detail.contains("QUERY_ONLY"))
                );
            })
        })
        .unwrap();
    }
}

#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
fn web_prompt_rechecks_question_and_snapshot_and_never_sends_on_cancel(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    for change in ["cancel", "question", "page"] {
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.chosen = "page-model".into();
                s.studio
                    .web
                    .goal
                    .update(cx, |v, cx| v.set_value("问题", w, cx));
                s.studio.runtime.snapshot = Some(crate::browser::Snapshot {
                    text: "合成页面".into(),
                    ..Default::default()
                });
                s.ask_model(None, w, cx);
                s.ask_model(None, w, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        let shown = cx.pending_prompt().unwrap();
        assert!(
            shown.1.contains("page-model")
                && shown.1.contains("127.0.0.1")
                && shown.1.contains("4 字正文")
        );
        assert!(!shown.1.contains("合成页面"));
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| match change {
                "question" => s
                    .studio
                    .web
                    .goal
                    .update(cx, |v, cx| v.set_value("已改", w, cx)),
                "page" => s.studio.runtime.snapshot.as_mut().unwrap().title = "已改".into(),
                _ => {}
            })
        })
        .unwrap();
        cx.simulate_prompt_answer(if change == "cancel" {
            "取消"
        } else {
            "仅本次发送"
        });
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        cx.update(|cx| {
            let s = app.read(cx);
            assert!(
                s.notice.contains(if change == "cancel" {
                    "没有发送"
                } else {
                    "页面或问题发生变化"
                }),
                "{}",
                s.notice
            );
            assert!(s.studio.runtime.running().is_empty());
            assert!(
                s.local
                    .as_ref()
                    .unwrap()
                    .jobs(false, 10)
                    .unwrap()
                    .is_empty()
            );
        });
    }
}

#[cfg(all(target_os = "macos", feature = "native-runtime"))]
#[gpui_kit::test]
fn minutes_prompt_binds_destination_and_requires_separate_approval(cx: &mut TestAppContext) {
    use crate::store::jobs::Kind;
    use std::{fs, os::unix::fs::PermissionsExt};
    let tmp = tempfile::tempdir().unwrap();
    let db = Store::open(tmp.path()).unwrap();
    let audio = db.start_job(Kind::Import, None, "wav").unwrap();
    db.finish_job(audio.id, "done", "").unwrap();
    let transcript = db
        .start_job(Kind::Transcribe, Some(audio.id), "txt")
        .unwrap();
    let file = transcript.path(&db.meeting_dir().unwrap()).unwrap();
    fs::write(&file, "[00:00:00.000–00:00:01.000] 合成测试内容").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    db.finish_job(transcript.id, "done", "").unwrap();
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.activate_window();
        app.update(cx, |s, cx| {
            s.local = Some(db);
            s.chosen = "demo".to_owned();
            s.page(Page::Meetings, w, cx);
            s.ask_model(Some(transcript.id), w, cx);
            s.ask_model(Some(transcript.id), w, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    let shown = cx.pending_prompt().unwrap();
    assert!(shown.1.contains("127.0.0.1") && shown.1.contains("demo") && shown.1.contains("1 段"));
    assert!(!shown.1.contains("合成测试内容"));
    cx.simulate_prompt_answer("取消");
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            assert!(s.notice.contains("没有发送"));
            s.ask_model(Some(transcript.id), w, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, _, cx| {
        app.update(cx, |s, _| s.chosen = "changed".into())
    })
    .unwrap();
    cx.simulate_prompt_answer("仅本次发送");
    cx.run_until_parked();
    cx.update(|cx| {
        let s = app.read(cx);
        assert!(s.notice.contains("变化"));
        assert!(s.studio.runtime.running().is_empty());
        assert_eq!(s.local.as_ref().unwrap().jobs(true, 10).unwrap().len(), 2);
    });
}

#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
fn delete_plan_requires_a_fresh_choice_on_the_same_plan(cx: &mut TestAppContext) {
    use crate::{planner::Plan, store::jobs::Kind};
    let (win, app) = fixture(cx, false);
    let ids = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Tasks, w, cx);
                let db = s.local.as_ref().unwrap();
                let ids = ["甲", "乙"].map(|goal| {
                    let id = db.start_job(Kind::Plan, None, "").unwrap().id;
                    db.publish_plan(id, &Plan::new(goal, r#"{"steps":["核对"]}"#).unwrap())
                        .unwrap();
                    id
                });
                s.open_plan(ids[0], w, cx);
                ids
            })
        })
        .unwrap();
    for choice in ["确认删除", "保留", "确认删除"] {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("erase-plan", cx);
            if app.read(cx).studio.plans.active.as_ref().unwrap().id == ids[0] {
                app.update(cx, |s, cx| s.open_plan(ids[1], w, cx));
            }
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(choice);
        cx.run_until_parked();
        cx.update(|cx| {
            let db = app.read(cx).local.as_ref().unwrap();
            assert!(db.plan(Some(ids[0])).unwrap().is_some());
            if choice == "保留" {
                assert!(db.plan(Some(ids[1])).unwrap().is_some());
            }
        });
    }
    cx.update(|cx| {
        assert!(
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .plan(Some(ids[1]))
                .unwrap()
                .is_none()
        )
    });
}

#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
fn templates_preserve_draft_and_display_scope_in_small_window(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, true);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("composer", cx);
        w.input("等待审核的草稿", cx);
        w.click("use-prompt", cx);
        w.render_frame(cx);
        w.click("tab-experts", cx);
        w.render_frame(cx);
        let choice = ("template-choose", 0usize);
        let bounds = w.find(choice).bounds();
        assert!(bounds.right() <= px(440.) && bounds.bottom() <= px(460.));
        w.click(choice, cx);
        w.render_frame(cx);
        assert!(app.read(cx).page == Page::Chat);
        assert_eq!(
            app.read(cx).input.read(cx).value().as_ref(),
            "等待审核的草稿"
        );
        assert!(
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .current_pack()
                .unwrap()
                .is_some()
        );
        let badge = w.find("chat-template").bounds();
        assert!(badge.left() > px(0.) && badge.right() <= w.find("theme").bounds().left());
        w.click("chat-template", cx);
        w.render_frame(cx);
        w.click("template-clear", cx);
        w.render_frame(cx);
        assert!(
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .current_pack()
                .unwrap()
                .is_none()
        );
        assert_eq!(
            app.read(cx).input.read(cx).value().as_ref(),
            "等待审核的草稿"
        );
        assert_eq!(app.read(cx).count(), 0);
    })
    .unwrap();
}

#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
fn configured_secondary_enter_preserves_normal_newlines(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.apply_composer_settings(
                &serde_json::json!({"summoner":{"send_shortcut":"Ctrl+Enter"}}),
                cx,
            )
        });
        w.render_frame(cx);
        w.click("composer", cx);
        w.input("整理会议", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.update_window(win, |_, w, cx| {
        assert!(app.read(cx).page == Page::Chat);
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "整理会议\n");
        w.press(
            if cx.platform_info().is_mac() {
                "cmd-enter"
            } else {
                "ctrl-enter"
            },
            cx,
        );
    })
    .unwrap();
    cx.update_window(win, |_, _, cx| {
        assert!(app.read(cx).page == Page::Settings);
        assert_eq!(app.read(cx).count(), 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn picker_manual_entry_and_cancel_preserve_draft_on_small_window(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, true);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("composer", cx);
        w.input("今天的草稿", cx);
        w.click("choose", cx);
        w.render_frame(cx);
        assert!(app.read(cx).panel == super::Panel::Models);
        for id in [
            "picker-refresh",
            "picker-settings",
            "picker-apply",
            "model-picker-close",
        ] {
            let b = w.find(id).bounds();
            assert!(
                b.right() <= px(440.) && b.bottom() <= px(460.),
                "{id} {b:?}"
            );
        }
        w.click("model-filter", cx);
        w.input("local-fast", cx);
        w.render_frame(cx);
        w.click("picker-apply", cx);
        w.render_frame(cx);
        let s = app.read(cx);
        assert_eq!(s.chosen, "local-fast");
        assert_eq!(
            s.local.as_ref().unwrap().get("model").unwrap().as_deref(),
            Some("local-fast")
        );
        assert_eq!(s.input.read(cx).value().as_ref(), "今天的草稿");
        w.click("choose", cx);
        w.render_frame(cx);
        w.click("model-filter", cx);
        w.input("not-selected", cx);
        w.click("model-picker-close", cx);
        let s = app.read(cx);
        assert_eq!(s.chosen, "local-fast");
        assert_eq!(s.count(), 0);
        assert_eq!(s.input.read(cx).value().as_ref(), "今天的草稿");
    })
    .unwrap();
}

#[gpui_kit::test]
fn picker_resolves_one_match_and_keeps_the_committed_model_when_edit_fails(
    cx: &mut TestAppContext,
) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.model.update(cx, |i, cx| i.set_value("old-pro", w, cx));
            s.settings(true, w, cx);
            s.models = vec!["Other".into(), "Beta-Large".into(), "old-pro".into()];
        });
        w.render_frame(cx);
        w.click("composer", cx);
        w.input("草稿里保留原文", cx);
        w.click("choose", cx);
        w.render_frame(cx);
        w.click("model-filter", cx);
        w.input("beta", cx);
        w.press("enter", cx);
    })
    .unwrap();
    // Input events are delivered after the current window update.
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let s = app.read(cx);
        assert_eq!(s.chosen, "Beta-Large");
        assert_eq!(s.connection_state.recent, ["Beta-Large", "old-pro"]);
        assert_eq!(s.local.as_ref().unwrap().draft().unwrap(), "草稿里保留原文");
        assert_eq!(s.count(), 0);
        w.click("choose", cx);
        w.render_frame(cx);
        assert!(
            w.find(("chat-pick-model", 2usize)).bounds().top()
                < w.find(("chat-pick-model", 0usize)).bounds().top()
        );
        w.click("model-filter", cx);
        w.input("o", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert!(app.read(cx).panel == super::Panel::Models);
        w.press("escape", cx);
    })
    .unwrap();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("choose", cx);
        w.render_frame(cx);
        app.update(cx, |s, cx| {
            s.model_query
                .update(cx, |i, cx| i.set_value("x".repeat(513), w, cx))
        });
        w.render_frame(cx);
        w.click("picker-apply", cx);
        w.render_frame(cx);
        let s = app.read(cx);
        assert_eq!(s.chosen, "Beta-Large");
        assert_eq!(s.model.read(cx).value().as_ref(), "Beta-Large");
        assert_eq!(s.input.read(cx).value().as_ref(), "草稿里保留原文");
        assert_eq!(s.count(), 0);
        assert!(s.panel == super::Panel::Models);
    })
    .unwrap();
}

#[gpui_kit::test]
fn picker_fetch_search_and_use_one_model_from_loopback(cx: &mut TestAppContext) {
    use std::io::Write;
    let (win, app) = fixture(cx, false);
    let (base, server) = super::inference::tests::serve(|socket, headers, body| {
        assert!(headers.starts_with("GET /v1/models "));
        assert!(body.is_empty());
        let bytes = br#"{"data":[{"id":"alpha"},{"id":"Beta-Large"},{"id":"gamma"}]}"#;
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            bytes.len()
        )
        .unwrap();
        socket.write_all(bytes).unwrap();
    });
    let (tx, rx) = async_channel::bounded(2);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.tx = tx;
            s.base.update(cx, |i, cx| i.set_value(base, w, cx));
            s.address_changed(w, cx);
        });
        w.render_frame(cx);
        w.click("choose", cx);
        w.render_frame(cx);
        w.click("picker-refresh", cx);
        assert!(app.read(cx).connection_state.request.is_some());
    })
    .unwrap();
    let result = rx.recv_blocking().unwrap();
    server.join().unwrap();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| s.receive(result, w, cx));
        w.render_frame(cx);
        assert!(app.read(cx).chosen.is_empty());
        assert!(w.find(("chat-pick-model", 0usize)).visible());
        w.click("model-filter", cx);
        w.input("beta", cx);
        w.render_frame(cx);
        w.click(("chat-pick-model", 1usize), cx);
        w.render_frame(cx);
        let s = app.read(cx);
        assert_eq!(s.chosen, "Beta-Large");
        assert!(s.panel == super::Panel::None && s.page == Page::Chat);
        assert_eq!(s.count(), 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn picker_discards_late_results_and_requires_exact_remote_approval(cx: &mut TestAppContext) {
    use super::inference::Provider;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("choose", cx);
        let active = Arc::new(AtomicBool::new(false));
        app.update(cx, |s, _| s.connection_state.request = Some(active.clone()));
        w.render_frame(cx);
        w.click("model-picker-close", cx);
        assert!(active.load(Ordering::Acquire));
        app.update(cx, |s, cx| {
            s.receive(
                super::Event::Models(active, Ok(vec!["stale".into()])),
                w,
                cx,
            );
            assert!(s.models.is_empty());
            s.select_provider(Provider::Responses, w, cx);
            s.key
                .update(cx, |i, cx| i.set_value("fixture-test-secret", w, cx));
        });
        w.render_frame(cx);
        w.click("choose", cx);
        w.render_frame(cx);
        w.click("model-filter", cx);
        w.input("remote-id", cx);
        w.render_frame(cx);
        assert!(w.find("picker-apply").disabled().unwrap());
        assert!(w.find("picker-refresh").disabled().unwrap());
        w.click("picker-settings", cx);
        assert!(app.read(cx).page == Page::Settings);
        app.update(cx, |s, cx| {
            s.toggle_approval(w, cx);
            assert!(s.form_approved(cx));
            s.model
                .update(cx, |m, cx| m.set_value("first-remote", w, cx));
            s.settings(true, w, cx);
            assert!(s.approved(cx));
        });
        w.render_frame(cx);
        w.click("choose", cx);
        w.render_frame(cx);
        w.click("model-filter", cx);
        w.input("remote-id", cx);
        w.render_frame(cx);
        w.click("picker-apply", cx);
        let s = app.read(cx);
        assert_eq!(s.chosen, "remote-id");
        assert!(s.connection_state.remote.is_some());
        assert!(s.local.as_ref().unwrap().get("model").unwrap().is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn remote_model_save_remains_visible_with_large_catalog_and_caption(cx: &mut TestAppContext) {
    use crate::inference::Provider;
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.select_provider(Provider::Responses, w, cx);
            s.key
                .update(cx, |v, cx| v.set_value("fixture-only-key", w, cx));
            s.model
                .update(cx, |v, cx| v.set_value("selected-model", w, cx));
            s.models = (0..1000).map(|n| format!("id-{n}")).collect();
        });
        w.render_frame(cx);
        w.click("authorize-model", cx);
        w.render_frame(cx);
        let save = w.find("save");
        let bottom = if cfg!(windows) { px(760.) } else { px(726.) };
        assert!(
            save.visible() && save.bounds().bottom() <= bottom,
            "{:?}",
            save.bounds()
        );
        w.click("save", cx);
        assert_eq!(app.read(cx).chosen, "selected-model");
        assert!(app.read(cx).page == Page::Chat);
    })
    .unwrap();
}

pub(crate) mod remote_live;
