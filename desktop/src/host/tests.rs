use super::{AppContext, Duration, Page, Store, Value, json, mpsc, px};
use gpui_kit::{TestAppContext, test::TestWindowExt};
use std::io::{BufRead, Write};
use std::time::Instant;

#[gpui_kit::test]
fn host_controls_are_off_and_not_exposed_to_the_linked_client(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| s.page(Page::Settings, w, cx));
        w.render_frame(cx);
        let state = app.read(cx);
        assert!(state.host.server.is_none() && !state.host.tools);
        assert!(state.local.as_ref().unwrap().directory().is_err());
        assert!(w.find("host-start").bounds().size.width > px(0.));
    })
    .unwrap();
}

fn publish(frame: Value) {
    println!("NATIVE {frame}");
    std::io::stdout().flush().unwrap();
}

// The production event channel, SQLite file, provider HTTP client and extension
// sockets all run unmodified. Only GPUI's deterministic scheduler needs driving.
#[gpui_kit::test]
#[ignore = "run via tests/host-session.mjs with temporary HOME and local provider"]
fn paired_workspace(cx: &mut TestAppContext) {
    assert_eq!(
        std::env::var("CMSPARK_HOST_FIXTURE").as_deref(),
        Ok("isolated")
    );
    let dir = crate::store::private_test_dir();
    let (win, app) = crate::tests::fixture(cx, false);
    let (tx, rx) = async_channel::bounded(256);
    let (commands, input) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin()
            .lock()
            .lines()
            .map_while(std::result::Result::ok)
        {
            if commands.send(line).is_err() {
                break;
            }
        }
    });
    let ui = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let ui = std::mem::replace(&mut s.tx, tx);
                s.local = Some(Store::open(dir.path()).unwrap());
                let base = std::env::var("CMSPARK_HOST_MODEL").unwrap();
                assert!(base.starts_with("http://127.0.0.1:"));
                s.base.update(cx, |i, cx| i.set_value(base.clone(), w, cx));
                s.address_changed(w, cx);
                s.model.update(cx, |i, cx| i.set_value("fixture", w, cx));
                s.settings(true, w, cx);
                assert_eq!(s.chosen, "fixture");
                let id = std::env::var("CMSPARK_HOST_EXTENSION").unwrap();
                s.host.extension.update(cx, |i, cx| i.set_value(id, w, cx));
                s.enable_host(0, cx).unwrap();
                publish(json!({"key":s.host.server.as_ref().unwrap().pairing_key()}));
                ui
            })
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(110);
    loop {
        while !ui.is_full()
            && let Ok(value) = rx.try_recv()
        {
            ui.try_send(value).unwrap();
        }
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(10));
        match input.try_recv() {
            Ok(line) if line == "quit" => break,
            Ok(line) => cx
                .update_window(win, |_, w, cx| {
                    app.update(cx, |s, cx| {
                        let mut status = json!({"action":line});
                        match line.as_str() {
                            "rotate" => {
                                s.close_host(true).unwrap();
                                status["key"] =
                                    json!(s.host.server.as_ref().unwrap().pairing_key());
                            }
                            "enable-vars" => s.toggle_variable_edits(),
                            "toggle" => s.toggle_host_tools(),
                            "toggle-digests" => s.enable_local_digests(),
                            "desktop" => {
                                s.fresh(w, cx);
                                s.set_input("desktop".into(), w, cx);
                                s.submit(false, w, cx);
                            }
                            #[cfg(target_os = "macos")]
                            "approve-meeting" => {
                                s.studio.mac.model = Some(
                                    std::env::var_os("CMSPARK_TEST_WHISPER_GGML")
                                        .unwrap()
                                        .into(),
                                );
                                s.approve_meeting(cx)
                            }
                            #[cfg(target_os = "macos")]
                            "revoke-meeting" => s.revoke_meeting(cx),
                            #[cfg(target_os = "macos")]
                            "quit-meeting" => {
                                status["accepted"] = json!(s.try_close(cx));
                            }
                            #[cfg(target_os = "macos")]
                            "approve-assistant" => s.approve_meeting_assistant(cx),
                            #[cfg(target_os = "macos")]
                            "revoke-assistant" => s.revoke_meeting_assistant(cx),
                            "status" => {}
                            "stop" => s.stop_selected(cx),
                            _ => panic!("unexpected test command"),
                        }
                        let db = s.local.as_ref().unwrap();
                        status["busy"] = json!(db.busy());
                        status["tools"] = json!(s.host.tools);
                        status["digests"] = json!(s.host.digests.enabled());
                        status["model"] = json!(s.chosen);
                        status["peers"] = json!(s.host.peers.len());
                        status["threads"] = json!(db.list("", false).unwrap().len());
                        status["cache_known"] = json!(s.cache.known);
                        status["cache_unknown"] = json!(s.cache.unknown);
                        publish(status);
                    })
                })
                .unwrap(),
            Err(mpsc::TryRecvError::Disconnected) => break,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        assert!(Instant::now() < deadline, "extension fixture timeout");
        std::thread::sleep(Duration::from_millis(5));
    }
    cx.update_window(win, |_, _, cx| {
        app.update(cx, |s, _| s.close_host(false).unwrap())
    })
    .unwrap();
}
