use super::{Stage, TTL, WAIT, key};
use crate::{Page, store::private_test_dir, tests::fixture};
use gpui_kit::{AppContext, Keystroke, TestAppContext, test::TestWindowExt};
use std::time::{Duration, Instant};

#[test]
fn keyboard_cannot_type_shortcuts_pastes_or_hidden_commands() {
    for name in ["cmd-v", "cmd-q", "alt-enter", "ctrl-v", "shift-cmd-v"] {
        assert!(key(&Keystroke::parse(name).unwrap(), false).is_none());
    }
    for s in ["ls", " \r", "\n", " \n", "\x1b[3~"] {
        let k = Keystroke {
            key: "a".into(),
            key_char: Some(s.into()),
            ..Default::default()
        };
        assert!(key(&k, false).is_none());
    }
    for (name, value) in [
        ("ctrl-c", "\x03"),
        ("enter", "\r"),
        ("up", "\x1b[A"),
        ("space", " "),
        ("a", "a"),
    ] {
        assert_eq!(
            key(&Keystroke::parse(name).unwrap(), false).as_deref(),
            Some(value)
        );
    }
}

#[gpui_kit::test]
fn only_local_directory_approval_can_start_and_focused_keystrokes_can_drive_a_pty(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.activate_window();
        app.update(cx, |s, cx| {
            s.page(Page::Resources, w, cx);
            let t = &mut s.studio.mac.tools;
            t.show = true;
            // Neither field from the neighboring noninteractive form is input.
            t.program = Some(dir.path().join("nonexistent"));
            t.arguments
                .update(cx, |a, cx| a.set_value("not an argument", w, cx));
            cx.notify();
        });
    })
    .unwrap();
    cx.run_until_parked();
    for stage in [
        "cancel",
        "expired",
        "other-thread",
        "disconnected",
        "running",
        "leave",
    ] {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.is_window_active());
            assert!(app.read(cx).studio.mac.tools.plugin_idle());
            assert!(w.find("open-interactive").visible());
            w.click("open-interactive", cx);
            assert!(matches!(
                app.read(cx)
                    .studio
                    .mac
                    .tools
                    .terminal
                    .as_ref()
                    .unwrap()
                    .stage,
                Stage::Picking
            ));
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|options| {
            assert!(!options.files && options.directories && !options.multiple);
            (stage != "cancel").then(|| vec![dir.path().to_owned()])
        });
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            if stage == "cancel" {
                assert!(app.read(cx).studio.mac.tools.terminal.is_none());
                return;
            }
            w.render_frame(cx);
            assert_eq!(w.find("terminal-approve").disabled(), Some(true));
            app.update(cx, |s, cx| {
                let state = s.studio.mac.tools.terminal.as_mut().unwrap();
                assert!(matches!(state.stage, Stage::Review(_)));
                state.since -= if stage == "expired" { TTL } else { WAIT };
                let ticket = state.ticket;
                s.terminal_tick(ticket, cx);
                s.start_terminal(ticket, 2, w, cx);
            });
            if stage == "expired" {
                assert!(app.read(cx).studio.mac.tools.terminal.is_none());
                return;
            }
            w.render_frame(cx);
            assert_ne!(w.find("terminal-approve").disabled(), Some(true));
            w.click("terminal-approve", cx);
            w.render_frame(cx);
            assert!(matches!(
                app.read(cx)
                    .studio
                    .mac
                    .tools
                    .terminal
                    .as_ref()
                    .unwrap()
                    .stage,
                Stage::Running(..)
            ));
            let ticket = app
                .read(cx)
                .studio
                .mac
                .tools
                .terminal
                .as_ref()
                .unwrap()
                .ticket;
            if stage == "other-thread" {
                app.update(cx, |s, cx| {
                    let db = s.local.as_mut().unwrap();
                    db.selected += 1;
                    s.terminal_tick(ticket, cx);
                    s.local.as_mut().unwrap().selected -= 1;
                });
            } else if stage == "disconnected" {
                app.update(cx, |s, cx| {
                    s.disconnected = true;
                    s.terminal_tick(ticket, cx);
                    s.disconnected = false;
                });
            } else if stage == "leave" {
                app.update(cx, |s, cx| s.page(Page::Web, w, cx));
            } else {
                let end = Instant::now() + Duration::from_secs(3);
                let mut sent = false;
                loop {
                    let screen = app.update(cx, |s, cx| {
                        s.terminal_tick(ticket, cx);
                        let state = s.studio.mac.tools.terminal.as_ref().unwrap();
                        let Stage::Running(shell, focus) = &state.stage else {
                            panic!("expected running")
                        };
                        assert!(focus.is_focused(w));
                        shell.screen().contents()
                    });
                    if !sent && screen.contains("$") {
                        w.blur(cx);
                        app.update(cx, |s, cx| {
                            let x = Keystroke::parse("x").unwrap();
                            s.type_terminal(ticket, &x, w, cx);
                            let state = s.studio.mac.tools.terminal.as_ref().unwrap();
                            let Stage::Running(_, focus) = &state.stage else {
                                panic!()
                            };
                            assert!(!focus.is_focused(w));
                            focus.focus(w, cx);
                            s.type_terminal(uuid::Uuid::new_v4(), &x, w, cx);
                        });
                        for name in ["t", "t", "y", "enter"] {
                            w.press(name, cx)
                        }
                        sent = true;
                    }
                    if screen.contains("/dev/ttys") {
                        break;
                    }
                    assert!(Instant::now() < end, "input failed {screen:?}");
                    std::thread::sleep(Duration::from_millis(5));
                }
                w.click("terminal-stop", cx);
            }
            assert!(app.read(cx).studio.mac.tools.terminal.is_none());
        })
        .unwrap();
        cx.run_until_parked();
    }
}
