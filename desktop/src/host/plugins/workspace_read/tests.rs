use super::Read;
use crate::{execution::patch::workspace_id, store::private_test_dir};
use serde_json::json;
use std::fs;
use std::sync::atomic::AtomicBool;

#[test]
fn relative_operations_reject_scope_overrides_and_non_text() {
    for args in [
        json!(null),
        json!({"path":""}),
        json!({"path":"../demo.md"}),
        json!({"path":"/demo.md"}),
        json!({"path":"dir//demo.md"}),
        json!({"path":"C:\\demo.md"}),
        json!({"path":".env"}),
        json!({"path":"hidden/.config/demo.md"}),
        json!({"path":"report\u{202e}.txt"}),
        json!({"path":"demo.md","thread_id":"other"}),
        json!({"path":"demo.md","root":"override"}),
    ] {
        assert!(Read::parse(true, &args).is_err());
        assert!(Read::parse(false, &args).is_err());
    }
    assert!(Read::parse(true, &json!({})).is_err());
    assert!(Read::parse(true, &json!({"path":"."})).is_err());
    assert!(Read::parse(true, &json!({"path":"photo.jpg"})).is_err());
    assert!(Read::parse(false, &json!({})).is_ok());
}

#[test]
fn bounded_preview_reuses_document_checks_and_never_returns_an_absolute_path() {
    let dir = private_test_dir();
    let root = dir.path().canonicalize().unwrap();
    let id = workspace_id(&root).unwrap();
    let folder = root.join("docs");
    fs::create_dir(&folder).unwrap();
    fs::write(
        folder.join("笔记.md"),
        "x".to_owned() + &"测试".repeat(2200),
    )
    .unwrap();
    fs::write(folder.join("binary.txt"), [0, 1, 2]).unwrap();
    fs::write(folder.join("bad.md"), "Bearer synthetic-secret").unwrap();
    fs::write(folder.join("hidden.txt"), "abc\u{202e}").unwrap();
    fs::write(folder.join("large.txt"), vec![b'a'; 512 * 1024 + 1]).unwrap();
    fs::write(root.join(".hidden.txt"), "ignored").unwrap();
    fs::write(root.join("secret.txt"), "ignored").unwrap();
    fs::write(root.join("unsupported.jpg"), "ignored").unwrap();
    fs::hard_link(folder.join("binary.txt"), root.join("other.txt")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&folder, root.join("redirect")).unwrap();
    let read = |file, path: &str| {
        Read::parse(file, &json!({"path":path}))?.run(&root, id, &AtomicBool::new(false))
    };
    let list = read(false, ".").unwrap();
    assert_eq!(list["entries"], json!([{"name":"docs","directory":true}]));
    let data = read(true, "docs/笔记.md").unwrap();
    assert_eq!(data["truncated"], true);
    assert_eq!(data["content"].as_str().unwrap().len(), 12 * 1024 - 2);
    assert!(!data.to_string().contains(root.to_str().unwrap()));
    for file in [
        "docs/bad.md",
        "docs/hidden.txt",
        "docs/binary.txt",
        "docs/large.txt",
        "other.txt",
        "redirect/笔记.md",
    ] {
        assert!(read(true, file).is_err(), "{file}");
    }
    assert!(
        Read::parse(false, &json!({}))
            .unwrap()
            .run(&root, (0, 0), &AtomicBool::new(false))
            .is_err()
    );
    assert!(
        Read::parse(false, &json!({}))
            .unwrap()
            .run(&root, id, &AtomicBool::new(true))
            .is_err()
    );
    for n in 0..70 {
        fs::write(folder.join(format!("{n}.txt")), "").unwrap();
    }
    let list = read(false, "docs").unwrap();
    assert_eq!(list["entries"].as_array().unwrap().len(), 64);
    assert_eq!(list["truncated"], true);
}

#[cfg(unix)]
#[gpui_kit::test]
fn bound_turn_needs_two_desktop_approvals_and_loses_access_on_revocation(
    cx: &mut gpui_kit::TestAppContext,
) {
    use super::{Action, FILE, LIST, WAIT};
    use crate::{
        Page, Workspace,
        execution::profile::{self, Profile, Target},
        host::ToolRequest,
        host::wire::fixture::{paired, read},
        tests::fixture,
    };
    use gpui_kit::AppContext;
    use serde_json::Value;
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };

    let dir = private_test_dir();
    let root = dir.path().canonicalize().unwrap();
    let agent = root.join("fixture-agent");
    fs::write(&agent, "#!/bin/sh\ntouch launched\n").unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join("sample.md"), "approved body").unwrap();
    let profile = Profile::new(
        "fixture",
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
    let (server, mut socket, peer, _events) = paired(&root, false);
    let (win, app) = fixture(cx, false);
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
            s.host.tools = true;
            s.page(Page::Resources, w, cx);
            s.studio.tools.show = true;
            assert!(
                s.workspace_read_tools(peer, "thread", &mut vec![])
                    .is_none()
            );
            s.handle_plugin(
                peer,
                &json!({"type":"workspace.pick","thread_id":"thread"}),
                w,
                cx,
            )
            .unwrap();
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
            let mut full = vec![Value::Null; crate::inference::MAX_TOOLS - 1];
            assert!(s.workspace_read_tools(peer, "thread", &mut full).is_none());
            assert_eq!(full.len(), crate::inference::MAX_TOOLS - 1);
            assert!(s.workspace_read_tools(peer, "other", &mut vec![]).is_none());
            assert!(
                s.workspace_read_tools(peer + 1, "thread", &mut vec![])
                    .is_none()
            );
            let mut tools = vec![];
            let grant = s.workspace_read_tools(peer, "thread", &mut tools).unwrap();
            assert_eq!(tools.len(), 2);
            assert!(!json!(tools).to_string().contains(root.to_str().unwrap()));
            let db = s.local.as_mut().unwrap();
            let row = db.host_id("thread", false).unwrap();
            let ticket = db.host_begin(row, "fixture", None, None).unwrap().ticket;
            s.host.track(db, ticket, Some(peer), false);
            let run = s.host.live.get_mut(&ticket).unwrap();
            run.fleet_revision = s.host.browser.revision("thread");
            run.workspace_read = Some(grant);
            let request = |s: &mut Workspace, name: &str, args: Value| {
                let (reply, rx) = async_channel::bounded(1);
                s.host.dispatch(
                    s.local.as_ref().unwrap(),
                    ToolRequest {
                        ticket,
                        name: name.into(),
                        args,
                        reply,
                    },
                );
                rx.try_recv().unwrap()
            };
            let file = json!({"path":"sample.md"});
            assert!(request(s, FILE, json!({"path":"../sample.md"})).is_err());
            for (name, args, needle) in [
                (LIST, json!({}), "sample.md"),
                (FILE, file.clone(), "approved body"),
            ] {
                let rx = request(s, name, args).unwrap();
                let pending = s.host.plugins.pending.as_mut().unwrap();
                pending.received -= WAIT;
                let first = pending.ticket;
                s.plugin_tick(cx);
                assert!(!s.plugin_review().unwrap().1.contains("approved body"));
                s.answer_plugin(first, true, 1, w, cx);
                let until = Instant::now() + Duration::from_secs(4);
                while s
                    .host
                    .plugins
                    .pending
                    .as_ref()
                    .is_some_and(|p| matches!(&p.action,Action::WorkspaceRead(q) if q.working()))
                {
                    assert!(Instant::now() < until);
                    std::thread::sleep(Duration::from_millis(10));
                    s.plugin_tick(cx);
                }
                let (second, preview, ready, _) = s.plugin_review().expect("release approval");
                assert_ne!(first, second);
                assert!(preview.contains(needle), "{preview}");
                assert!(!ready);
                assert!(rx.is_empty());
                s.host.plugins.pending.as_mut().unwrap().received -= WAIT;
                s.plugin_tick(cx);
                s.answer_plugin(first, true, 1, w, cx);
                assert!(rx.is_empty());
                s.answer_plugin(second, true, 1, w, cx);
                let answer = rx.try_recv().unwrap().unwrap();
                assert_eq!(answer["untrusted"], true);
                assert!(answer.to_string().contains(needle));
                assert!(!answer.to_string().contains(root.to_str().unwrap()));
            }
            let denied = request(s, FILE, file.clone()).unwrap();
            let stale = s.plugin_review().unwrap().0;
            s.answer_plugin(stale, false, 1, w, cx);
            assert_eq!(
                denied.try_recv().unwrap().unwrap()["error_code"],
                "user_denied"
            );
            let rx = request(s, FILE, file.clone()).unwrap();
            s.host.plugins.stop_thread("thread");
            assert_eq!(rx.try_recv().unwrap().unwrap()["success"], false);
            assert!(request(s, FILE, file).is_err());
            assert!(!root.join("launched").exists());
        });
    })
    .unwrap();
}
