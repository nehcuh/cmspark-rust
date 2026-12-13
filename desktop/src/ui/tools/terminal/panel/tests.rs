use super::{Link, Stage, WAIT, visible};
use crate::{
    Event,
    execution::profile::{self, Profile, Target},
    host::wire::{
        self,
        fixture::{paired, read},
    },
    store::private_test_dir,
    tests::fixture,
};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
use uuid::Uuid;

fn open() -> serde_json::Value {
    json!({"type":"terminal.open","id":"term.test","thread_id":"active","user_gesture":true,
        "cols":80,"rows":24,"channel":Uuid::new_v4(),"read_only":true})
}
#[test]
fn only_sanitized_visible_text_and_a_single_unacked_frame_are_shared() {
    let mut m = open();
    for k in ["cwd", "argv", "review_id", "command", "b64"] {
        m[k] = json!("inert");
        assert!(Link::request(1, &m).is_none());
        m.as_object_mut().unwrap().remove(k);
    }
    let mut link = Link::request(1, &m).unwrap();
    assert!(!link.route.accepts(2, &m));
    assert!(!link.route.accepts(1, &open()));
    let mut parser = vt100::Parser::new(3, 80, 0);
    parser.process(b"\x1b]52;x;INERT\x07header\r\nvisible\r\ntail");
    let screen = parser.screen();
    assert_eq!(visible(screen, (4, 1), 4096), ("tail".into(), true));
    assert_eq!(visible(screen, (80, 3), 4), ("tail".into(), true));
    assert!(!visible(screen, (80, 3), 4096).0.contains("INERT"));
    link.sent -= Duration::from_secs(1);
    assert!(link.update(screen, true).is_none());
    link.shared = true;
    let frame = link.update(screen, true).unwrap();
    assert_eq!(frame["seq"], 1);
    assert_eq!(frame["channel"], m["channel"]);
    link.sent -= Duration::from_secs(1);
    assert!(link.update(screen, true).is_none());
    assert!(
        link.event("terminal.ack", &json!({"seq":2}), screen)
            .is_some()
    );
    assert!(link.update(screen, true).is_none());
    assert!(
        link.event("terminal.ack", &json!({"seq":1}), screen)
            .is_none()
    );
    assert!(link.event("terminal.pause", &json!({}), screen).is_none());
    assert!(link.update(screen, true).is_none());
    assert_eq!(
        link.event("terminal.tail.read", &json!({}), screen)
            .unwrap()["result"]["success"],
        false
    );
    assert!(link.event("terminal.resume", &json!({}), screen).is_none());
    assert_eq!(link.update(screen, false).unwrap()["seq"], 2);
    assert_eq!(
        link.event("terminal.tail.read", &json!({}), screen)
            .unwrap()["result"]["data"]["tainted"],
        true
    );
}

#[gpui_kit::test]
fn real_pair_needs_two_local_clicks_and_revocation_destroys_the_projection(
    cx: &mut TestAppContext,
) {
    let root = private_test_dir();
    let path = root.path().canonicalize().unwrap();
    // The inert profile grants only directory selection, it is never launched.
    let exe = path.join("audit");
    fs::write(&exe, "inert").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let profile = Profile::new(
        "audit",
        Target::Program {
            agent: true,
            program: exe,
            root: path.clone(),
            args: "[]".into(),
        },
        true,
        "",
        "",
    )
    .unwrap();
    let (server, mut socket, peer, rx) = paired(&path, false);
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.activate_window();
        app.update(cx, |s, cx| {
            let db = s.local.as_ref().unwrap();
            db.host_create(&json!({"id":"active"})).unwrap();
            db.host_create(&json!({"id":"other"})).unwrap();
            profile::change(db, &profile, false).unwrap();
            s.host.server = Some(server);
            s.host_event(
                wire::Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: "test".into(),
                },
                w,
                cx,
            );
        });
    })
    .unwrap();
    assert_eq!(read(&mut socket)["type"], "connected");
    assert_eq!(read(&mut socket)["type"], "computer.state");
    macro_rules! deliver {
        ($value:expr) => {{
            socket
                .send(tungstenite::Message::text($value.to_string()))
                .unwrap();
            let Event::Host(update) = rx.recv_blocking().unwrap() else {
                panic!()
            };
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| s.host_event(update, w, cx))
            })
            .unwrap();
        }};
    }
    let request = open();
    deliver!(request);
    assert_eq!(read(&mut socket)["code"], "permission");
    deliver!(json!({"type":"workspace.pick","thread_id":"active"}));
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
    cx.run_until_parked();
    assert_eq!(read(&mut socket)["bound"], true);
    deliver!(json!({"type":"coding.git_status","thread_id":"active","workspace_root":path}));
    assert_eq!(read(&mut socket)["is_repo"], false);
    // Re-selecting the same conversation keeps its pending approval. Moving
    // to another conversation tears it down even before a PTY exists.
    deliver!(open());
    deliver!(json!({"type":"thread.select","thread_id":"active"}));
    assert_eq!(read(&mut socket)["type"], "thread.messages");
    cx.update(|cx| assert!(app.read(cx).studio.tools.terminal.is_some()));
    deliver!(json!({"type":"thread.select","thread_id":"other"}));
    assert_eq!(read(&mut socket)["type"], "thread.messages");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    cx.update(|cx| assert!(app.read(cx).studio.tools.terminal.is_none()));
    assert_eq!(read(&mut socket)["type"], "terminal.closed");
    deliver!(json!({"type":"thread.select","thread_id":"active"}));
    assert_eq!(read(&mut socket)["type"], "thread.messages");
    deliver!(request);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("terminal-approve").disabled(), Some(true));
        let ticket = app.update(cx, |s, cx| {
            let state = s.studio.tools.terminal.as_mut().unwrap();
            assert!(matches!(state.stage, Stage::Review(_)));
            let ticket = state.ticket;
            state.since -= WAIT;
            s.terminal_tick(ticket, cx);
            ticket
        });
        w.render_frame(cx);
        w.click("terminal-approve", cx);
        w.render_frame(cx);
        assert_eq!(w.find("terminal-share").disabled(), Some(true));
        app.update(cx, |s, cx| {
            let state = s.studio.tools.terminal.as_mut().unwrap();
            assert!(matches!(state.stage, Stage::Running(..)));
            state.since -= WAIT;
            s.terminal_tick(ticket, cx);
            s.share_terminal(ticket, 2, w, cx);
            assert!(
                !s.studio
                    .tools
                    .terminal
                    .as_ref()
                    .unwrap()
                    .panel
                    .as_ref()
                    .unwrap()
                    .shared
            );
        });
        w.render_frame(cx);
        w.click("terminal-share", cx);
    })
    .unwrap();
    let opened = read(&mut socket);
    assert_eq!(opened["type"], "terminal.opened");
    assert_eq!(opened["read_only"], true);
    let base = |kind: &str| json!({"type":kind,"channel":request["channel"],"id":request["id"]});
    for kind in ["terminal.input", "terminal.review.submit"] {
        deliver!(base(kind));
        assert_eq!(read(&mut socket)["code"], "native_only");
    }
    let mut other = base("terminal.close");
    other["channel"] = json!(Uuid::new_v4());
    deliver!(other);
    assert_eq!(read(&mut socket)["type"], "terminal.error");
    let mut focus = base("terminal.focus");
    focus["user_gesture"] = json!(true);
    deliver!(focus);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let state = s.studio.tools.terminal.as_mut().unwrap();
            let Stage::Running(_, handle) = &state.stage else {
                panic!()
            };
            assert!(handle.is_focused(w));
            state.panel.as_mut().unwrap().sent -= Duration::from_secs(1);
            let ticket = state.ticket;
            s.terminal_tick(ticket, cx);
        })
    })
    .unwrap();
    let data = read(&mut socket);
    assert_eq!(data["type"], "terminal.data");
    assert_eq!(data["channel"], request["channel"]);
    deliver!(base("terminal.tail.read"));
    assert_eq!(read(&mut socket)["result"]["data"]["tainted"], true);
    deliver!(json!({"type":"workspace.clear","thread_id":"active"}));
    assert_eq!(read(&mut socket)["code"], "user_gesture_required");
    deliver!(json!({"type":"workspace.clear","thread_id":"active","user_gesture":true}));
    assert_eq!(read(&mut socket)["type"], "workspace.clear_result");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    cx.update(|cx| assert!(app.read(cx).studio.tools.terminal.is_none()));
    assert_eq!(read(&mut socket)["type"], "terminal.closed");
}
