use super::{TTL, WAIT};
use crate::host::wire::fixture::paired;
#[cfg(unix)]
use crate::host::wire::fixture::read;
use crate::{Page, execution::profile, store::private_test_dir, tests::fixture};
use gpui_kit::{AppContext, TestAppContext, px, test::TestWindowExt};
use serde_json::json;
#[cfg(unix)]
use uuid::Uuid;

#[gpui_kit::test]
fn desktop_controls_require_fresh_single_click_and_live_peer(cx: &mut TestAppContext) {
    for small in [false, true] {
        let dir = private_test_dir();
        let (server, _socket, peer, _rx) = paired(dir.path(), false);
        let (win, app) = fixture(cx, small);
        cx.update_window(win, |_, w, cx| {
            w.activate_window();
            app.update(cx, |s, cx| {
                s.host.server = Some(server);
                s.host.peers.insert(peer);
                s.page(Page::Chat, w, cx);
                s.studio.tools.show = false;
                cx.notify();
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win,|_,w,cx|{
            let mut request=json!({"type":"mcp.add","name":"fixture","server":{
                "transport":"http","url":"https://fixture.test/private","trust_level":"first-use"}});
            for action in ["reject","expire","approve","disconnect"]{
                request["name"]=json!(action);
                app.update(cx,|s,cx|{
                    assert!(s.handle_plugin(peer,&request,w,cx).unwrap().is_none());
                    assert!(s.handle_plugin(peer,&request,w,cx).is_err());
                    assert_eq!(s.live_status_counts(), (1, 0));
                });
                w.render_frame(cx);
                if action == "reject" {
                    assert!(w.try_find("plugin-approve").is_none());
                    w.click(if small { "header-live-status" } else { "sidebar-live-status" }, cx);
                    w.render_frame(cx);
                    assert!(app.read(cx).page == Page::Resources);
                    assert_eq!(app.read(cx).live_status_counts(), (1, 0));
                }
                assert_eq!(w.find("plugin-approve").disabled(),Some(true));
                let approve=w.find("plugin-approve").bounds();
                let reject=w.find("plugin-reject").bounds();
                assert!(approve.left()>reject.right() && approve.right()<=px(if small{440.}else{1110.}));
                app.update(cx,|s,cx|{
                    let p=s.host.plugins.pending.as_mut().unwrap();
                    p.received-=if action=="expire"{TTL}else{WAIT};
                    let ticket=p.ticket;
                    s.plugin_tick(cx);
                    s.answer_plugin(ticket,true,2,w,cx);
                });
                w.render_frame(cx);
                match action{
                    "reject"=>w.click("plugin-reject",cx),
                    "approve"=>w.click("plugin-approve",cx),
                    "expire"=>{},
                    _=>{
                        app.update(cx,|s,_|s.host.server.as_ref().unwrap().disconnect(peer));
                        w.click("plugin-approve",cx);
                    }
                }
                let s=app.read(cx);
                assert!(s.host.plugins.pending.is_none());
                assert_eq!(s.live_status_counts().0, 0);
                let rows=profile::list(s.local.as_ref().unwrap()).unwrap();
                if matches!(action,"approve"|"disconnect"){
                    assert_eq!(rows.len(),1);
                    assert_eq!(rows[0].name,"approve");
                }else{assert!(rows.is_empty());}
            }
        }).unwrap();
    }
}

#[cfg(unix)]
use crate::execution::profile::{Profile, Target};
#[cfg(unix)]
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};
#[cfg(unix)]
#[gpui_kit::test]
fn acp_review_requires_scope_and_only_returns_native_lifecycle(cx: &mut TestAppContext) {
    for keep in [false, true] {
        exercise_agent(cx, keep, false)
    }
}
#[cfg(unix)]
#[gpui_kit::test]
fn proposal_and_manual_entry_require_distinct_native_approvals(cx: &mut TestAppContext) {
    exercise_agent(cx, false, true)
}
#[cfg(unix)]
fn exercise_agent(cx: &mut TestAppContext, keep: bool, draft: bool) {
    let dir = private_test_dir();
    let root = dir.path().canonicalize().unwrap();
    let name = if draft { "kimi" } else { "audit" };
    let exe = root.join(name);
    let proposal = "DESKTOP_ONLY\n```diff\n--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1 @@\n-before\n+after\n```";
    let notes = root.join("notes.txt");
    fs::write(&notes, "before\n").unwrap();
    let script = r#"#!/bin/sh
set -eu
read -r request
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
read -r request
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"test"}}'
read -r request
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"test","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"DESKTOP_ONLY"}}}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
read -r request || exit 0
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"test","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"DESKTOP_ONLY_2"}}}}'
echo '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}'
read -r request || exit 0
"#;
    let output = if draft { proposal } else { "DESKTOP_ONLY" };
    fs::write(
        &exe,
        script.replacen("\"DESKTOP_ONLY\"", &json!(output).to_string(), 1),
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let p = Profile::new(
        name,
        Target::Program {
            agent: true,
            program: exe,
            root: root.clone(),
            args: "[]".into(),
        },
        true,
        "",
        "",
    )
    .unwrap();
    let (server, mut socket, peer, _rx) = paired(&root, false);
    let (win, app) = fixture(cx, false);
    let (events, work) = async_channel::bounded(16);
    let ui = cx.update(|cx| app.update(cx, |s, _| std::mem::replace(&mut s.tx, events)));
    let start = json!({"type":"acp.ui_start","thread_id":"thread","agent_id":name,
        "workspace_root":root,"goal":"Review this","mode":if draft {"propose_diff"}else{"review_readonly"},"cloud_disclosure_accepted":true});
    cx.update_window(win, |_, w, cx| {
        w.activate_window();
        app.update(cx, |s, cx| {
            let db = s.local.as_ref().unwrap();
            db.host_create(&json!({"id":"thread","alias":"fixture"}))
                .unwrap();
            profile::change(db, &p, false).unwrap();
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "fixture");
            s.page(Page::Resources, w, cx);
            s.studio.tools.show = true;
            assert!(s.handle_plugin(peer, &start, w, cx).is_err());
            for kind in ["terminal.open", "terminal.input", "terminal.tail.read"] {
                let request = json!({"type":kind,"user_gesture":true,"thread_id":"thread",
                    "cwd":root,"argv":["not-a-command"],"b64":"ZmFrZQ=="});
                let reply = s.handle_plugin(peer, &request, w, cx).unwrap().unwrap();
                assert_eq!(reply["type"], "terminal.error");
                assert_eq!(reply["code"], "native_only");
                assert!(!reply.to_string().contains(root.to_str().unwrap()));
                assert!(s.studio.tools.plugin_idle());
            }
        });
    })
    .unwrap();
    let set = json!({"type":"workspace.set","thread_id":"thread","path":root});
    for (index, selected) in [
        None,
        Some(root.join("not-enrolled")),
        Some(root.clone()),
        Some(root.clone()),
    ]
    .into_iter()
    .enumerate()
    {
        cx.update_window(win,|_,w,cx|{
            app.update(cx,|s,cx|{
                let pick=json!({"type":"workspace.pick","thread_id":"thread","initial_path":"/never-used","acp_window_id":81});
                assert!(s.handle_plugin(peer,&pick,w,cx).unwrap().is_none());
            });
        }).unwrap();
        cx.run_until_parked();
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|options| {
            assert!(!options.files && options.directories && !options.multiple);
            selected.clone().map(|p| vec![p])
        });
        cx.run_until_parked();
        let answer = read(&mut socket);
        assert_eq!(answer["type"], "workspace.pick_result");
        let accepted = selected.as_ref() == Some(&root);
        if accepted {
            assert_eq!(answer["path"], json!(root));
            assert_eq!(answer["bound"], true);
            assert_eq!(answer["thread"]["id"], "thread");
            assert_eq!(answer["thread"]["workspace_root"], json!(root));
        } else {
            assert!(answer.get("path").is_none() && !answer.to_string().contains("not-enrolled"));
        }
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let mut other = set.clone();
                other["path"] = json!(root.join("not-enrolled"));
                assert!(s.handle_plugin(peer, &other, w, cx).is_err());
                let result = s.handle_plugin(peer, &set, w, cx);
                assert_eq!(result.is_ok(), accepted);
                if accepted {
                    let result = result.unwrap().unwrap();
                    assert_eq!(result["type"], "workspace.set_result");
                    assert_eq!(result["thread"]["workspace_root"], json!(root));
                    let db = s.local.as_ref().unwrap();
                    let row = db.host_id("thread", false).unwrap();
                    assert!(db.host_row(row).unwrap()["workspace_root"].is_null());
                    let clear = json!({"type":"workspace.clear","thread_id":"thread"});
                    assert_eq!(
                        s.handle_plugin(peer, &clear, w, cx).unwrap().unwrap()["code"],
                        "user_gesture_required"
                    );
                }
                if index == 2 {
                    let clear =
                        json!({"type":"workspace.clear","thread_id":"thread","user_gesture":true});
                    let reply = s.handle_plugin(peer, &clear, w, cx).unwrap().unwrap();
                    assert_eq!(reply["type"], "workspace.clear_result");
                    assert!(reply["thread"]["workspace_root"].is_null());
                    assert!(s.handle_plugin(peer, &set, w, cx).is_err());
                    assert!(s.handle_plugin(peer, &start, w, cx).is_err());
                    return;
                }
                assert_eq!(s.handle_plugin(peer, &start, w, cx).is_ok(), accepted);
                assert!(s.studio.runtime.running().is_empty());
            });
        })
        .unwrap();
    }
    let offered = read(&mut socket);
    assert_eq!(offered["state"], "offered");
    let next = json!({"type":"acp.session.prompt","session_id":offered["session_id"],"thread_id":"thread","submission_id":Uuid::new_v4().to_string(),"text":"Second private turn"});
    for turn in 1..=if keep { 2 } else { 1 } {
        if turn == 2 {
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    assert!(s.held_agent().is_some());
                    for field in ["session_id", "thread_id", "argv", "workspace_root"] {
                        let mut bad = next.clone();
                        bad[field] = json!("other");
                        assert!(s.handle_plugin(peer, &bad, w, cx).is_err());
                    }
                    s.page(Page::Chat, w, cx);
                    assert!(s.handle_plugin(peer, &next, w, cx).unwrap().is_none());
                    assert!(s.handle_plugin(peer, &next, w, cx).is_err());
                    assert!(s.studio.runtime.running().is_empty());
                    assert_eq!(s.live_status_counts(), (1, 0));
                });
                w.render_frame(cx);
                w.click("sidebar-live-status", cx);
                w.render_frame(cx);
                assert_eq!(w.find("plugin-approve").disabled(), Some(true));
            })
            .unwrap();
            assert_eq!(read(&mut socket)["state"], "offered");
        }
        cx.run_until_parked();
        std::thread::sleep(WAIT + Duration::from_millis(20));
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| s.plugin_tick(cx));
            w.render_frame(cx);
            assert!(w.is_window_active());
            w.click(
                if keep && turn == 1 {
                    "plugin-retain"
                } else {
                    "plugin-approve"
                },
                cx,
            );
            let s = app.read(cx);
            assert!(s.host.plugins.running.is_some(), "{}", s.notice);
        })
        .unwrap();
        let until = Instant::now() + Duration::from_secs(6);
        loop {
            while let Ok(update) = work.try_recv() {
                ui.try_send(update).unwrap();
            }
            cx.run_until_parked();
            let done = cx.update(|cx| {
                app.update(cx, |s, cx| {
                    s.plugin_tick(cx);
                    s.host.plugins.running.is_none()
                })
            });
            if done {
                break;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        cx.update(|cx| {
            let state = app.read(cx);
            let expected = if turn == 1 { output } else { "DESKTOP_ONLY_2" };
            assert_eq!(state.studio.runtime.tool_output.as_deref(), Some(expected));
            let db = state.local.as_ref().unwrap();
            let thread = db.host_id("thread", false).unwrap();
            let history = db.acp_history(thread, None, None).unwrap();
            assert_eq!(history.len(), turn);
            let last = history.last().unwrap();
            assert_eq!(last.status, "已完成");
            assert_eq!(last.response.as_deref(), Some(expected));
            assert_eq!(
                last.goal,
                if turn == 1 {
                    "Review this"
                } else {
                    "Second private turn"
                }
            );
            assert_eq!(
                last.intent,
                if draft {
                    "起草修改"
                } else {
                    "请求仅审查"
                }
            );
            assert_eq!(last.session.is_some(), keep);
            assert_eq!(last.session, history[0].session);
            if let Some(group) = last.session {
                assert_ne!(offered["session_id"], group.to_string());
            }
            assert_eq!(db.host_history(thread).unwrap()["messages"], json!([]));
        });
        for (i, state) in [
            "running",
            "running",
            if keep { "running" } else { "closed" },
        ]
        .into_iter()
        .enumerate()
        {
            let msg = read(&mut socket);
            if draft && i == 2 {
                assert_eq!(msg["pending_diffs"][0]["applyable"], true);
                assert_eq!(msg["manual_entry_supported"], true);
                assert_eq!(msg["transport"], "acp");
            }
            if i == 0 && turn == 2 {
                assert_eq!(msg["type"], "acp.session.prompt.accepted");
            }
            assert_eq!(msg["state"], state);
            assert_eq!(msg["session_id"], offered["session_id"]);
            assert!(!msg.to_string().contains("DESKTOP_ONLY"));
            assert!(!msg.to_string().contains(root.to_str().unwrap()));
        }
    }
    if draft {
        let entry = json!({"type":"acp.session.prepare_manual_entry","thread_id":"thread","session_id":offered["session_id"],"request_id":"r1","user_gesture":true});
        let apply = json!({"type":"acp.apply_diff","thread_id":"thread","session_id":offered["session_id"]});
        for (request, approve) in [
            (&entry, false),
            (&entry, true),
            (&apply, false),
            (&apply, true),
        ] {
            let manual = request == &entry;
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    for field in [
                        "thread_id",
                        "session_id",
                        "command_line",
                        "paths",
                        "patch",
                        "allow_delete",
                    ] {
                        let mut bad = request.clone();
                        bad[field] = json!("other");
                        assert!(s.handle_plugin(peer, &bad, w, cx).is_err());
                    }
                    s.handle_plugin(peer, request, w, cx).unwrap();
                    let until = Instant::now() + Duration::from_secs(4);
                    loop {
                        s.plugin_tick(cx);
                        let p = s.host.plugins.pending.as_mut().unwrap();
                        if !matches!(&p.action,super::Action::Handoff(q) if q.working()) {
                            p.received -= WAIT;
                            break;
                        }
                        assert!(Instant::now() < until);
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    s.plugin_tick(cx);
                    let (id, summary, allowed, _) = s.plugin_review().unwrap();
                    assert!(allowed);
                    assert!(summary.contains(if manual { "kimi" } else { "-before\n+after" }));
                    s.answer_plugin(id, true, 2, w, cx);
                    assert!(s.plugin_review().is_some());
                });
                w.render_frame(cx);
                assert_eq!(fs::read_to_string(&notes).unwrap(), "before\n");
                w.click(
                    if approve {
                        "plugin-approve"
                    } else {
                        "plugin-reject"
                    },
                    cx,
                );
                let until = Instant::now() + Duration::from_secs(4);
                app.update(cx, |s, cx| {
                    while s.plugin_review().is_some() {
                        s.plugin_tick(cx);
                        assert!(Instant::now() < until);
                        std::thread::sleep(Duration::from_millis(5));
                    }
                });
            })
            .unwrap();
            let receipt = read(&mut socket);
            assert_eq!(receipt["session_id"], offered["session_id"]);
            assert!(!receipt.to_string().contains("DESKTOP_ONLY"));
            if !approve {
                assert_eq!(receipt["error"], "user_denied");
                assert!(receipt.get("command_line").is_none());
            } else if manual {
                assert_eq!(receipt["type"], "acp.session.manual_entry");
                assert_eq!(receipt["request_id"], "r1");
                assert!(receipt["command_line"].as_str().unwrap().contains("kimi"));
                assert!(!receipt.to_string().contains("Review this"));
            } else {
                assert_eq!(receipt["type"], "acp.apply_diff.result");
                assert_eq!(receipt["ok"], true);
                assert_eq!(read(&mut socket)["pending_diffs"], json!([]));
                assert_eq!(fs::read_to_string(&notes).unwrap(), "after\n");
            }
        }
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                assert!(s.handle_plugin(peer, &apply, w, cx).is_err());
            })
        })
        .unwrap();
    }
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let request =
                json!({"type":"acp.sessions.list","request_id":"test","thread_id":"thread"});
            let reply = s.handle_plugin(peer, &request, w, cx).unwrap().unwrap();
            assert_eq!(reply["status"], "ok");
            let row = &reply["rows"][0];
            assert_eq!(row["session_id"], offered["session_id"]);
            assert_eq!(
                row["observed_state"],
                if keep { "running" } else { "closed" }
            );
            assert_eq!(row["created_at"].as_str().unwrap().len(), 24);
            assert!(s.agent_receipts(peer + 1, "thread").is_empty());
            assert!(reply.get("current_workspace").is_none());
            assert!(s.panel_directory(peer + 1, "thread").is_none());
            let mut refresh = request.clone();
            refresh["include_current_workspace"] = json!(true);
            for wrong_window in [json!(null), json!(82), json!(0), json!("81")] {
                refresh["acp_window_id"] = wrong_window;
                let other = s.handle_plugin(peer, &refresh, w, cx).unwrap().unwrap();
                assert!(other["current_workspace"].is_null());
                assert!(other.get("current_turn").is_none());
            }
            refresh["acp_window_id"] = json!(81);
            let fresh = s.handle_plugin(peer, &refresh, w, cx).unwrap().unwrap();
            assert_eq!(fresh["current_workspace"], json!(root));
            for forbidden in [
                "Review this",
                "Second private turn",
                "DESKTOP_ONLY",
                root.to_str().unwrap(),
            ] {
                assert!(!reply.to_string().contains(forbidden))
            }
        });
    })
    .unwrap();
    if keep {
        cx.update_window(win,|_,w,cx|{
            app.update(cx,|s,cx|{
                let mut cancel=json!({"type":"acp.session.cancel","session_id":offered["session_id"],"thread_id":"thread"});
                assert!(s.handle_plugin(peer,&cancel,w,cx).is_err());
                cancel["submission_id"] = json!(Uuid::new_v4().to_string());
                assert!(s.handle_plugin(peer,&cancel,w,cx).is_err());
                assert!(s.held_agent().is_some());
                cancel["submission_id"] = next["submission_id"].clone();
                let reply=s.handle_plugin(peer,&cancel,w,cx).unwrap().unwrap();
                assert_eq!(reply["type"],"acp.session.cancel.ack");
                assert_eq!(reply["submission_id"],next["submission_id"]);
                assert!(s.handle_plugin(peer,&next,w,cx).is_err());
                assert!(s.held_agent().is_none());
            });
        }).unwrap();
        assert_eq!(read(&mut socket)["state"], "closed");
    }
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let follow=json!({"type":"acp.session.followup","session_id":offered["session_id"],"thread_id":"thread","goal":"Review again"});
            s.handle_plugin(peer, if keep{&start}else{&follow}, w, cx).unwrap();
            assert!(s.host.plugins.busy_for("thread"));
            assert!(!s.host.plugins.busy_for("other"));
            let db = s.local.as_ref().unwrap();
            let row = db.host_id("thread", false).unwrap();
            db.save_loop(row, &Default::default(), true).unwrap();
            assert!(!super::workspace::allowed(db, row));
            s.host.plugins.stop_thread("thread");
            s.plugin_tick(cx);
            assert!(!s.host.plugins.busy_for("thread"));
            assert!(s.handle_plugin(peer, &start, w, cx).is_err());
            assert!(s.studio.runtime.running().is_empty());
        });
    })
    .unwrap();
    assert_eq!(read(&mut socket)["state"], "offered");
    assert_eq!(read(&mut socket)["type"], "acp.ui_start.denied");
    assert_eq!(read(&mut socket)["state"], "closed");
}

#[cfg(unix)]
#[gpui_kit::test]
fn workspace_module_revokes_pending_agent_and_restore_does_not_restore_directory(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let root = dir.path().canonicalize().unwrap();
    let agent = root.join("audit");
    fs::write(&agent, "#!/bin/sh\ntouch launched\n").unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
    let profile = Profile::new(
        "audit",
        Target::Program {
            root: root.clone(),
            program: agent,
            args: "[]".into(),
            agent: true,
        },
        true,
        "",
        "",
    )
    .unwrap();
    let (server, mut socket, peer, _rx) = paired(&root, false);
    let (win, app) = fixture(cx, false);
    let list = json!({"type":"modules.list"});
    let toggle = |enabled: bool| json!({"type":"modules.set_enabled","module":"devsec-workspace","enabled":enabled});
    let start = json!({"type":"acp.ui_start","thread_id":"thread","agent_id":"audit","workspace_root":root,"goal":"Review this","mode":"review_readonly","cloud_disclosure_accepted":true});
    cx.update_window(win, |_, w, cx| {
        w.activate_window();
        app.update(cx, |s, cx| {
            let db = s.local.as_ref().unwrap();
            db.host_create(&json!({"id":"thread","alias":"fixture"}))
                .unwrap();
            profile::change(db, &profile, false).unwrap();
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "fixture");
            s.page(Page::Resources, w, cx);
            s.studio.tools.show = true;
            let state = s.handle_plugin(peer, &list, w, cx).unwrap().unwrap();
            assert_eq!(state["modules"]["devsec-workspace"]["enabled"], true);
            assert!(!state.to_string().contains(root.to_str().unwrap()));
            assert!(
                s.handle_plugin(
                    peer,
                    &json!({"type":"workspace.pick","thread_id":"thread"}),
                    w,
                    cx
                )
                .unwrap()
                .is_none()
            );
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![root.clone()]));
    cx.run_until_parked();
    assert_eq!(read(&mut socket)["bound"], true);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            assert!(s.panel_grant(peer, "thread").is_some());
            assert!(s.handle_plugin(peer, &start, w, cx).unwrap().is_none());
            let agent_ticket = s.host.plugins.pending.as_ref().unwrap().ticket;
            let closed = s
                .handle_plugin(peer, &toggle(false), w, cx)
                .unwrap()
                .unwrap();
            assert_eq!(closed["modules"]["devsec-workspace"]["enabled"], false);
            assert!(s.panel_grant(peer, "thread").is_none());
            assert!(s.plugin_review().is_none());
            s.answer_plugin(agent_ticket, true, 1, w, cx);
            assert!(s.handle_plugin(peer, &start, w, cx).is_err());
            assert_eq!(
                s.handle_plugin(peer, &json!({"type":"acp.list"}), w, cx)
                    .unwrap()
                    .unwrap()["enabled"],
                false
            );
            let mut restore = toggle(true);
            restore["config_revision"] = closed["config_revision"].clone();
            assert!(s.handle_plugin(peer, &restore, w, cx).unwrap().is_none());
            let veto = s.host.plugins.pending.as_ref().unwrap().ticket;
            s.handle_plugin(peer, &toggle(false), w, cx).unwrap();
            s.answer_plugin(veto, true, 1, w, cx);
            assert!(s.handle_plugin(peer, &restore, w, cx).is_err());
            assert!(
                s.handle_plugin(peer, &toggle(true), w, cx)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                s.handle_plugin(peer, &list, w, cx).unwrap().unwrap()["modules"]["devsec-workspace"]
                    ["enabled"],
                false
            );
            s.host.plugins.pending.as_mut().unwrap().received -= WAIT;
            s.plugin_tick(cx);
        });
        w.render_frame(cx);
        assert!(app.read(cx).plugin_review().unwrap().2);
        assert_ne!(w.find("plugin-approve").disabled(), Some(true));
        w.click("plugin-approve", cx);
        app.update(cx, |s, cx| {
            assert_eq!(
                s.handle_plugin(peer, &list, w, cx).unwrap().unwrap()["modules"]["devsec-workspace"]
                    ["enabled"],
                true
            );
            assert!(s.panel_grant(peer, "thread").is_none());
            assert!(s.handle_plugin(peer, &start, w, cx).is_err());
            assert!(s.studio.runtime.running().is_empty());
            assert!(!root.join("launched").exists());
        });
    })
    .unwrap();
}
