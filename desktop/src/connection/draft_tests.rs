use crate::{
    DEFAULT_BASE, Page, Workspace,
    inference::{self, Provider},
    tests::fixture,
};
use gpui_kit::{AppContext, Context, TestAppContext, Window, test::TestWindowExt};
use serde_json::Value;
use std::{
    io::Write,
    sync::mpsc,
    time::{Duration, Instant},
};

#[gpui_kit::test]
fn proxy_opt_in_follows_one_approved_connection_not_the_model_or_next_draft(
    cx: &mut TestAppContext,
) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.select_provider(Provider::OpenAi, w, cx);
            s.key.update(cx, |v, cx| v.set_value("test-key", w, cx));
            s.toggle_model_proxy(w, cx);
            assert!(!s.form_model_proxy());
            s.toggle_approval(w, cx);
            assert!(s.form_approved(cx) && !s.form_model_proxy());
            s.toggle_model_proxy(w, cx);
            s.model.update(cx, |v, cx| v.set_value("model-a", w, cx));
            s.settings(true, w, cx);
            let first = s.active_endpoint().unwrap();
            assert!(first.model_proxy_compat());
            assert!(s.switch_chat_model("model-b", true, w, cx));
            let active = s.active_endpoint().unwrap();
            assert!(first.is_revoked() && active.model_proxy_compat());

            s.page(Page::Settings, w, cx);
            s.toggle_model_proxy(w, cx);
            assert!(!s.form_model_proxy() && s.active_endpoint().unwrap().model_proxy_compat());
            s.discard_connection_draft(w, cx);
            assert!(s.form_model_proxy());
            s.key.update(cx, |v, cx| v.set_value("new-key", w, cx));
            s.toggle_approval(w, cx);
            assert!(s.form_approved(cx) && !s.form_model_proxy());
            s.toggle_model_proxy(w, cx);
            s.base
                .update(cx, |v, cx| v.set_value("https://other.example/v1", w, cx));
            s.address_changed(w, cx);
            assert!(!s.form_approved(cx) && !s.form_model_proxy());
            s.discard_connection_draft(w, cx);
            assert!(s.form_model_proxy() && !active.is_revoked());
            s.toggle_approval(w, cx);
            assert!(active.is_revoked() && !s.form_model_proxy());
            s.key.update(cx, |v, cx| v.set_value("test-key", w, cx));
            s.toggle_approval(w, cx);
            assert!(s.form_approved(cx) && !s.form_model_proxy());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn sidebar_exit_discards_a_probe_and_ignores_its_late_reply(cx: &mut TestAppContext) {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let (win, app) = fixture(cx, false);
    let request = Arc::new(AtomicBool::new(false));
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            install_a(s, DEFAULT_BASE, w, cx);
            s.page(Page::Settings, w, cx);
            s.select_provider(Provider::OpenAi, w, cx);
            s.key.update(cx, |v, cx| v.set_value("key-for-b", w, cx));
            s.toggle_approval(w, cx);
            s.connection_state.request = Some(request.clone());
        });
        w.render_frame(cx);
        w.click("new", cx);
        assert!(request.load(Ordering::Acquire));
        app.update(cx, |s, cx| {
            assert!(s.page == Page::Chat);
            s.page(Page::Settings, w, cx);
            s.receive(
                crate::Event::Models(request, Ok(vec!["late-b".into()])),
                w,
                cx,
            );
            assert!(s.models.is_empty());
            assert_eq!(s.form_provider(), Provider::Local);
            assert_eq!(s.model.read(cx).value().as_str(), "fixture-a");
            assert_eq!(s.key.read(cx).value().as_str(), "key-for-a");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn failed_key_only_switch_preserves_the_receiver_until_the_write_commits(cx: &mut TestAppContext) {
    use crate::store::{
        Store, private_test_dir,
        taints::{DataCategory, Receiver},
    };
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let guard = rusqlite::Connection::open(dir.path().join("conversations.sqlite3")).unwrap();
    let (win, app) = crate::tests::fixture_with_store(cx, db, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            install_a(s, DEFAULT_BASE, w, cx);
            let active = s.active_endpoint().unwrap();
            let receiver = Receiver::new(Provider::Local, DEFAULT_BASE, "fixture-a");
            let category = DataCategory::LocalFilesDisclosure;
            s.local
                .as_ref()
                .unwrap()
                .grant_receiver_category(&receiver, category)
                .unwrap();
            let allowed = |s: &Workspace| {
                s.local
                    .as_ref()
                    .unwrap()
                    .receiver_grants(&receiver)
                    .unwrap()
                    .permits_category(&receiver, category)
            };
            guard
                .execute_batch(
                    "CREATE TRIGGER deny_switch BEFORE UPDATE ON preferences
                WHEN NEW.k='model' BEGIN SELECT RAISE(ABORT,'blocked'); END;",
                )
                .unwrap();
            s.page(Page::Settings, w, cx);
            s.key.update(cx, |v, cx| v.set_value("replacement", w, cx));
            s.settings(true, w, cx);
            assert!(s.page == Page::Settings && allowed(s) && !active.is_revoked());
            assert!(
                s.active_endpoint()
                    .unwrap()
                    .mentions_credential("key-for-a")
            );
            guard.execute_batch("DROP TRIGGER deny_switch;").unwrap();
            s.settings(true, w, cx);
            assert!(s.page == Page::Chat && !allowed(s) && active.is_revoked());
            assert!(
                s.active_endpoint()
                    .unwrap()
                    .mentions_credential("replacement")
            );
        });
    })
    .unwrap();
}

fn install_a(s: &mut Workspace, base: &str, w: &mut Window, cx: &mut Context<Workspace>) {
    s.base.update(cx, |v, cx| v.set_value(base, w, cx));
    s.address_changed(w, cx);
    s.key.update(cx, |v, cx| v.set_value("key-for-a", w, cx));
    s.model.update(cx, |v, cx| v.set_value("fixture-a", w, cx));
    s.settings(true, w, cx);
    assert_eq!(s.chosen, "fixture-a");
}

#[gpui_kit::test]
fn trying_a_second_address_and_returning_keeps_the_first_chat_stream_and_catalog(
    cx: &mut TestAppContext,
) {
    let (win, app) = fixture(cx, false);
    let (entered, acknowledged) = mpsc::channel();
    let (resume, gate) = mpsc::channel();
    let (a, server_a) = inference::tests::serve(move |socket, headers, body| {
        assert!(headers.starts_with("POST /v1/chat/completions "));
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("authorization: bearer key-for-a")
        );
        let request: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(request["model"], "fixture-a");
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"一半\"}}}}]}}\n\n").unwrap();
        entered.send(()).unwrap();
        gate.recv_timeout(Duration::from_secs(10)).unwrap();
        write!(socket, "data: {{\"choices\":[{{\"delta\":{{\"content\":\"完成\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n").unwrap();
    });
    let (b, server_b) = inference::tests::serve(move |socket, headers, body| {
        assert!(headers.starts_with("GET /v1/models "));
        assert!(!headers.to_ascii_lowercase().contains("authorization:"));
        assert!(body.is_empty());
        let json = r#"{"data":[{"id":"fixture-b"}]}"#;
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{json}",
            json.len()
        )
        .unwrap();
    });
    let (tx, rx) = async_channel::bounded(32);
    let ui = cx
        .update_window(win, |_, w, cx| {
            let ui = app.update(cx, |s, cx| {
                install_a(s, &a, w, cx);
                s.models = vec!["fixture-a".into()];
                std::mem::replace(&mut s.tx, tx)
            });
            w.render_frame(cx);
            w.click("composer", cx);
            w.input("继续生成", cx);
            w.press("enter", cx);
            ui
        })
        .unwrap();
    acknowledged.recv_timeout(Duration::from_secs(5)).unwrap();
    let original = cx
        .update_window(win, |_, w, cx| {
            let original = app.read(cx).active_endpoint().unwrap();
            w.render_frame(cx);
            w.click("preferences", cx);
            app.update(cx, |s, cx| {
                s.base.update(cx, |v, cx| {
                    v.focus(w, cx);
                    v.select_all(w, cx);
                })
            });
            w.render_frame(cx);
            w.input(&b, cx);
            original
        })
        .unwrap();
    // GPUI dispatches input observers at the end of the input transaction.
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.read(cx).base.read(cx).value().as_str(), b);
        assert!(app.read(cx).key.read(cx).value().is_empty());
        assert!(app.read(cx).busy() && !original.is_revoked());
        w.click("models", cx);
        assert!(app.read(cx).connection_state.request.is_some());
    })
    .unwrap();
    let drain = |cx: &mut TestAppContext, ready: fn(&Workspace) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            while let Ok(event) = rx.try_recv() {
                ui.try_send(event).unwrap();
            }
            cx.run_until_parked();
            if cx.update(|cx| ready(app.read(cx))) {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    drain(cx, |s| s.connection_state.request.is_none());
    server_b.join().unwrap();
    cx.update_window(win, |_, w, cx| {
        assert_eq!(app.read(cx).models, ["fixture-b"]);
        #[cfg(feature = "native-runtime")]
        assert_eq!(app.read(cx).committed_model_catalog(), ["fixture-a"]);
        assert_eq!(app.read(cx).chosen, "fixture-a");
        w.render_frame(cx);
        w.click("cancel", cx);
        let s = app.read(cx);
        assert!(s.page == Page::Chat && s.busy() && !original.is_revoked());
        assert_eq!(s.models, ["fixture-a"]);
        assert_eq!(s.base.read(cx).value().as_str(), a);
        assert_eq!(s.model.read(cx).value().as_str(), "fixture-a");
        assert_eq!(s.key.read(cx).value().as_str(), "key-for-a");
    })
    .unwrap();
    resume.send(()).unwrap();
    drain(cx, |s| !s.busy());
    server_a.join().unwrap();
    cx.update(|cx| {
        assert_eq!(
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .lines
                .last()
                .unwrap()
                .body,
            "一半完成"
        )
    });
}

#[gpui_kit::test]
fn changing_service_requires_the_current_draft_and_an_explicit_apply(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    let a = cx
        .update_window(win, |_, w, cx| {
            let active = app.update(cx, |s, cx| {
                install_a(s, DEFAULT_BASE, w, cx);
                s.page(Page::Settings, w, cx);
                s.active_endpoint().unwrap()
            });
            w.render_frame(cx);
            w.click(("provider", 1usize), cx);
            app.update(cx, |s, cx| {
                assert!(s.key.read(cx).value().is_empty());
                assert_eq!(s.connection_state.provider, Provider::Local);
                s.key.update(cx, |v, cx| v.set_value("key-for-b", w, cx));
                s.model.update(cx, |v, cx| v.set_value("fixture-b", w, cx));
            });
            w.render_frame(cx);
            w.click("authorize-model", cx);
            w.render_frame(cx);
            w.click("save", cx);
            active
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.has_pending_prompt() && !a.is_revoked());
    cx.simulate_prompt_answer("取消");
    cx.run_until_parked();
    for stale in [true, false] {
        cx.update_window(win, |_, w, cx| {
            assert_eq!(app.read(cx).chosen, "fixture-a");
            w.render_frame(cx);
            w.click("save", cx);
            if stale {
                app.update(cx, |s, cx| {
                    s.model.update(cx, |v, cx| v.set_value("fixture-b2", w, cx))
                });
            }
        })
        .unwrap();
        cx.run_until_parked();
        assert!(!a.is_revoked());
        cx.simulate_prompt_answer("确认切换");
        cx.run_until_parked();
    }
    cx.update(|cx| {
        let s = app.read(cx);
        assert!(a.is_revoked() && s.page == Page::Chat);
        let b = s.active_endpoint().unwrap();
        assert_eq!(b.provider(), Provider::OpenAi);
        assert_eq!(s.chosen, "fixture-b2");
        assert!(!b.mentions_credential("key-for-a") && b.mentions_credential("key-for-b"));
        assert_eq!(
            s.local.as_ref().unwrap().get("model").unwrap().as_deref(),
            Some("fixture-a")
        );
    });
}
