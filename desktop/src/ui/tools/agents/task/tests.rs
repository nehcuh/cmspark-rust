use super::Draft;
use crate::{
    Page, Store,
    execution::{
        Mode, fixture_project,
        profile::{self, Profile, Target},
    },
    tests::fixture_with_store,
};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

#[gpui_kit::test]
fn acp_queue_restart_does_not_replay_and_take_never_erases_new_text(cx: &mut TestAppContext) {
    let home = crate::store::private_test_dir();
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
    let profile = Profile::new(
        "Kimi",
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
    let db = Store::open(home.path()).unwrap();
    profile::change(&db, &profile, false).unwrap();
    let thread = db.new_acp_thread(None).unwrap();
    let pending = |goal: &str| {
        let draft = Draft {
            goal: goal.to_owned(),
            intent: "请求仅审查".into(),
            connection_id: Some(profile.connection_id().to_owned()),
            attempted: None,
        };
        db.save_acp_draft(thread, None, &draft).unwrap();
        db.enqueue_acp(thread, None, &draft, "Kimi").unwrap()
    };
    let first = pending("已认领，先查执行结果");
    let second = pending("未发送，下一步只核对编号");
    db.claim_acp(thread, None, &first).unwrap();
    drop(db);
    let (win, app) = fixture_with_store(cx, Store::open(home.path()).unwrap(), false);
    cx.update_window(win, |_, w, cx| {
        w.activate_window();
        app.update(cx, |s, cx| {
            s.choose(&thread.to_string(), w, cx);
            s.page(Page::Resources, w, cx);
            s.open_tool_mode(Mode::Agent, w, cx);
            s.studio.tools.select(Some(profile), w, cx);
        });
    })
    .unwrap();
    // Window activation is delivered in the next GPUI dispatch cycle.
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert!(
            app.read(cx).panel == crate::Panel::None,
            "outstanding panel"
        );
        assert!(app.read(cx).dedicated_agent(), "missing dedicated chat");
        assert!(w.is_window_active());
        w.click(("acp-take", second.id as usize), cx);
        w.render_frame(cx);
        let s = app.read(cx);
        assert_eq!(
            s.studio.tools.agent.task.read(cx).value().as_str(),
            second.goal,
            "first take failed: {}",
            s.notice
        );
        w.click(("acp-take", first.id as usize), cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let s = app.read(cx);
        let t = &s.studio.tools;
        assert!(t.conversation.is_none() && t.pending.is_none());
        assert_eq!(t.agent.task.read(cx).value().as_str(), second.goal);
        let db = s.local.as_ref().unwrap();
        assert!(db.jobs(false, 8).unwrap().is_empty() && s.studio.runtime.running().is_empty());
        assert_eq!(
            db.acp_draft(thread, None).unwrap().unwrap().goal,
            second.goal
        );
        let rows = db.acp_queue(thread, None).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].id == first.id && rows[0].claimed);
    });
}

#[gpui_kit::test]
fn restored_attempt_warns_and_keeps_text_without_authority_or_replay(cx: &mut TestAppContext) {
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
    let recipient = Profile::new(
        "Kimi",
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
    let db = Store::memory();
    profile::change(&db, &recipient, false).unwrap();
    let thread = db.new_acp_thread(None).unwrap();
    db.save_acp_draft(
        thread,
        None,
        &Draft {
            goal: "上次的问题".into(),
            intent: "请求仅审查".into(),
            connection_id: Some(recipient.connection_id().into()),
            attempted: Some(17),
        },
    )
    .unwrap();
    let (win, app) = fixture_with_store(cx, db, false);
    cx.update_window(win, |_, w, cx| {
        w.activate_window();
        app.update(cx, |s, cx| {
            s.choose(&thread.to_string(), w, cx);
            s.page(Page::Resources, w, cx);
            s.open_tool_mode(Mode::Agent, w, cx);
            let t = &mut s.studio.tools;
            assert!(t.agent.recipient.as_ref() == Some(&recipient));
            assert!(t.conversation.is_none() && t.pending.is_none());
            assert!(t.agent.recovery(None).unwrap().contains("未确认"));
            assert_eq!(t.agent.intent_label(), "请求仅审查");
            t.select(Some(recipient), w, cx);
            let mut request = t.prepare(cx).unwrap();
            t.agent.review(&mut request, None, cx);
            assert!(request.preview.contains("上次结果未确认"));
            t.agent.cancel_review();
            t.agent.task.update(cx, |v, cx| v.focus(w, cx));
        });
        w.render_frame(cx);
        w.input("，只补最后一步", cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let s = app.read(cx);
        let db = s.local.as_ref().unwrap();
        let saved = db.acp_draft(thread, None).unwrap().unwrap();
        assert_eq!(saved.goal, "上次的问题，只补最后一步");
        assert_eq!(saved.attempted, None);
        assert_eq!(saved.intent, "请求仅审查");
        assert!(s.studio.runtime.running().is_empty() && db.jobs(false, 1).unwrap().is_empty());
    });
}
