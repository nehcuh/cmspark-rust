use super::Turn;
use crate::{
    Page,
    execution::{
        fixture_project,
        profile::{self, Profile, Target},
    },
};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use uuid::Uuid;

#[gpui_kit::test]
fn acp_history_fork_restores_only_the_prefix_and_keeps_original_editor(cx: &mut TestAppContext) {
    let dir = fixture_project();
    let path = dir
        .path()
        .join(format!("fake{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&path, b"#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let entry = Profile::new(
        "kimi",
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
        let source = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            profile::change(db, &entry, false).unwrap();
            let thread = db.new_acp_thread(None).unwrap();
            let session = Some(Uuid::new_v4());
            for job in 1..=3 {
                let mut row = Turn {
                    job,
                    session,
                    name: "kimi".into(),
                    connection_id: Some(entry.connection_id().to_owned()),
                    intent: "请求仅审查".into(),
                    status: "处理中".into(),
                    goal: format!("审查{job}"),
                    tools: vec![],
                    response: None,
                };
                db.save_acp_entry(thread, None, &row).unwrap();
                row.response = Some(format!("**private-marker-{job}**"));
                row.status = "已完成".into();
                db.save_acp_entry(thread, None, &row).unwrap();
            }
            s.choose(&thread.to_string(), w, cx);
            s.open_saved_agent_thread(w, cx);
            assert!(s.dedicated_agent(), "{}", s.notice);
            let t = &mut s.studio.tools;
            assert_eq!(t.agent.transcript.turns.len(), 3);
            assert!(t.agent.transcript.carry.is_none());
            let owner = t.agent_owner.clone().unwrap();
            s.start_conversation(None, cx).unwrap();
            let t = &mut s.studio.tools;
            let other = t.conversation.as_mut().unwrap();
            other.direct = Some("请求仅审查");
            // Even the same profile in another session must review an old question.
            s.recover_question(&owner, 2, w, cx);
            let t = &mut s.studio.tools;
            assert!(t.conversation.take().unwrap().direct.is_none());
            assert_eq!(t.agent.task.read(cx).value().as_str(), "审查2");
            assert!(s.studio.runtime.running().is_empty());
            let t = &mut s.studio.tools;
            t.agent
                .task
                .update(cx, |v, cx| v.set_value("别覆盖我", w, cx));
            let owner = t.agent_owner.clone().unwrap();
            s.fork_agent(&owner, 2, w, cx).unwrap();
            thread
        });
        w.render_frame(cx);
        let branch = app.update(cx, |s, cx| {
            let t = &mut s.studio.tools;
            let branch = s.local.as_ref().unwrap().selected;
            assert_ne!(source, branch);
            assert_eq!(t.agent.transcript.turns.len(), 2);
            assert_eq!(t.agent.transcript.carry.as_ref().unwrap().selected(), 2);
            assert!(s.direct_turn().is_none());
            assert!(s.studio.runtime.running().is_empty());
            let t = &mut s.studio.tools;
            t.agent
                .task
                .update(cx, |v, cx| v.set_value("核对历史", w, cx));
            let p = t.prepare(cx).unwrap();
            assert!(
                p.preview.contains("private-marker-1") && p.preview.contains("private-marker-2")
            );
            assert!(!p.preview.contains("private-marker-3"));
            branch
        });
        w.click("acp-preview", cx);
        w.render_frame(cx);
        w.click("acp-less", cx);
        w.render_frame(cx);
        app.update(cx, |s, cx| {
            let t = &mut s.studio.tools;
            let mut p = t.prepare(cx).unwrap();
            assert!(
                !p.preview.contains("private-marker-1") && p.preview.contains("private-marker-2")
            );
            t.agent.review(&mut p, None, cx);
            assert!(p.preview.contains("1 轮"));
            t.agent.submitted(33);
            assert!(!t.prepare(cx).unwrap().preview.contains("private-marker-"));
            assert!(t.agent.transcript.inflight.is_some());
            let mut failed = t.agent.transcript.turns.back().unwrap().clone();
            failed.job = 33;
            failed.status = "处理中".into();
            failed.response = None;
            t.agent.transcript.turns.push_back(failed);
            let activity =
                crate::acp::Activity::new(33, "桌面".into(), "project".into(), Default::default());
            activity.finish("failed");
            s.studio.runtime.acp = Some(activity);
            t.agent.transcript.finish(
                33,
                &s.studio.runtime,
                false,
                None,
                t.agent_owner.as_ref().unwrap(),
            );
            assert!(t.agent.transcript.unsent(33));
            assert!(t.agent.recovery(None).unwrap().contains("未发出"));
            let retry = t.prepare(cx).unwrap();
            assert!(retry.preview.contains("private-marker-2"));
            assert!(!retry.preview.contains("private-marker-1"));
            s.choose(&source.to_string(), w, cx);
            s.open_saved_agent_thread(w, cx);
            assert_eq!(
                s.studio.tools.agent.task.read(cx).value().as_str(),
                "别覆盖我"
            );
            assert_eq!(s.studio.tools.agent.transcript.turns.len(), 3);
            assert!(s.studio.tools.agent.transcript.carry.is_none());
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.acp_history(branch, None, None).unwrap().len(), 2);
            // Even the same name and directory do not match a reconfigured program.
            let (program, root, _) = entry.agent_config().unwrap();
            let replacement = Profile::new(
                "kimi",
                Target::Program {
                    agent: true,
                    program: program.into(),
                    root: root.into(),
                    args: r#"["--new"]"#.into(),
                },
                false,
                "",
                "",
            )
            .unwrap();
            profile::replace_local_agent(db, &entry, &replacement).unwrap();
            s.load_profiles();
            s.studio.tools.select(Some(replacement), w, cx);
            let owner = s.studio.tools.agent_owner.clone().unwrap();
            s.fork_agent(&owner, 2, w, cx).unwrap();
            let t = &mut s.studio.tools;
            assert_eq!(t.agent.transcript.turns.len(), 2);
            assert!(t.agent.transcript.carry.is_none());
            t.agent.replace_question("不含任何旧回答", w, cx);
            assert!(!t.prepare(cx).unwrap().preview.contains("private-marker-"));
            assert!(s.studio.runtime.running().is_empty());
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn acp_history_new_thread_preserves_unsent_main_draft_and_project(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let project = db.quick_create_project("项目A", 0).unwrap();
            db.set_main_project(0, Some(project.clone()), 1).unwrap();
            s.set_input("主窗口草稿".into(), w, cx);
            s.page(Page::Resources, w, cx);
            s.open_agent_chat(w, cx);
            s.materialize_agent_thread(w, cx).unwrap();
            let thread = s.local.as_ref().unwrap().selected;
            assert_ne!(thread, 0);
            assert_eq!(
                s.studio
                    .tools
                    .agent_owner
                    .as_ref()
                    .unwrap()
                    .project
                    .as_ref(),
                Some(&project.0)
            );
            s.choose("0", w, cx);
            assert_eq!(s.input.read(cx).value().as_str(), "主窗口草稿");
            assert_eq!(s.local.as_ref().unwrap().draft_project, Some(project));
        })
    })
    .unwrap();
}
