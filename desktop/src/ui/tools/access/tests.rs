use super::{Page, Policy, Profile, profile};
use crate::execution::{fixture_project, profile::Target};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

fn setup(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    Profile,
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<crate::Workspace>,
) {
    let dir = fixture_project();
    let path = dir
        .path()
        .join(format!("local{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&path, b"#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let entry = Profile::new(
        "test",
        Target::Program {
            agent: true,
            program: path,
            root: dir.path().to_owned(),
            args: "[]".into(),
        },
        false,
        "",
        "",
    )
    .unwrap();
    let (win, app) = crate::tests::fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.activate_window();
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            profile::change(db, &entry, false).unwrap();
            let project = db.quick_create_project("校对", 0).unwrap();
            db.set_main_project(0, Some(project), 1).unwrap();
            s.page(Page::Resources, w, cx);
            s.open_agent_chat(w, cx);
            let t = &mut s.studio.tools;
            t.agent.replace_question("不发送的草稿", w, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    (dir, entry, win, app)
}

#[gpui_kit::test]
fn changed_question_never_remembers_permission_or_silently_dismisses_review(
    cx: &mut TestAppContext,
) {
    let (_dir, _entry, win, app) = setup(cx);
    for direct in [true, false] {
        cx.update_window(win, |_, w, cx| {
            for id in [
                gpui_kit::ElementId::from("acp-access"),
                ("acp-policy", 3usize).into(),
                "prepare-process".into(),
                "acp-remember".into(),
            ] {
                w.render_frame(cx);
                w.click(id, cx);
            }
            if direct {
                w.render_frame(cx);
                w.click("acp-direct-opt-in", cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        let delay = std::time::Duration::from_millis(615);
        std::thread::sleep(delay);
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            let question = if direct {
                "后来修改的连续追问"
            } else {
                "后来修改的单次问题"
            };
            app.update(cx, |s, cx| {
                let t = &mut s.studio.tools;
                assert!(t.access.review.as_ref().unwrap().remember);
                assert_eq!(
                    t.direct_request
                        .is_some_and(|id| id == t.pending.as_ref().unwrap().ticket),
                    direct
                );
                t.agent.replace_question(question, w, cx);
            });
            w.render_frame(cx);
            w.click("confirm-process", cx);
            w.render_frame(cx);
            let s = app.read(cx);
            let t = &s.studio.tools;
            assert!(t.pending.is_none() && t.conversation.is_none());
            assert!(s.studio.runtime.running().is_empty());
            assert_eq!(t.saved_policy(s.local.as_ref().unwrap()).unwrap(), None);
            assert_eq!(t.agent.task.read(cx).value().as_str(), question);
            assert!(
                s.notice.contains("重新核对"),
                "missing stale approval feedback"
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn acp_project_permission_cancel_expiry_revoke_and_scope(cx: &mut TestAppContext) {
    let (_dir, entry, win, app) = setup(cx);
    cx.update_window(win, |_, w, cx| {
        macro_rules! hit {
            ($id:expr) => {{
                w.render_frame(cx);
                w.click($id, cx);
                w.render_frame(cx)
            }};
        }
        hit!("acp-access");
        hit!(("acp-policy", 3usize));
        hit!("prepare-process");
        hit!("acp-remember");
        assert!(
            app.read(cx)
                .studio
                .tools
                .access
                .review
                .as_ref()
                .unwrap()
                .remember
        );
        hit!("deny-process");
        let s = app.read(cx);
        assert_eq!(
            s.studio
                .tools
                .saved_policy(s.local.as_ref().unwrap())
                .unwrap(),
            None
        );
        assert_eq!(
            s.studio.tools.agent.task.read(cx).value().as_str(),
            "不发送的草稿"
        );
        hit!("prepare-process");
        assert!(
            !app.read(cx)
                .studio
                .tools
                .access
                .review
                .as_ref()
                .unwrap()
                .remember
        );
        hit!("acp-remember");
        // Exercise the reviewed binding without launching an external process.
        app.update(cx, |s, cx| {
            let mut p = s.studio.tools.pending.take().unwrap();
            s.confirm_access(&mut p).unwrap();
            let t = &s.studio.tools;
            assert_eq!(
                t.saved_policy(s.local.as_ref().unwrap()).unwrap(),
                Some(Policy::Never)
            );
            assert!(t.effective_choice(Some(Policy::Never)).project);
            cx.notify();
        });
        hit!(("agent-intent", 1usize));
        assert_eq!(
            app.read(cx)
                .studio
                .tools
                .effective_choice(Some(Policy::Never))
                .policy,
            Policy::Ask
        );
        hit!(("agent-intent", 0usize));
        hit!("prepare-process");
        app.update(cx, |s, cx| {
            let mut p = s.studio.tools.pending.take().unwrap();
            let db = s.local.as_ref().unwrap();
            let t = &s.studio.tools;
            let project = t.agent_owner.as_ref().unwrap().project.clone().unwrap();
            db.set_acp_trust(&project, entry.connection_id(), "", None)
                .unwrap();
            assert!(s.confirm_access(&mut p).is_err());
            let t = &s.studio.tools;
            s.local
                .as_ref()
                .unwrap()
                .set_acp_trust(
                    &project,
                    entry.connection_id(),
                    t.access.fingerprint.as_deref().unwrap(),
                    Some("read"),
                )
                .unwrap();
            cx.notify();
        });
        hit!("acp-access");
        hit!("acp-revoke");
        let s = app.read(cx);
        assert_eq!(
            s.studio
                .tools
                .saved_policy(s.local.as_ref().unwrap())
                .unwrap(),
            None
        );
        assert!(s.studio.runtime.running().is_empty());
        assert_eq!(
            s.studio.tools.agent.task.read(cx).value().as_str(),
            "不发送的草稿"
        );
    })
    .unwrap();
}
