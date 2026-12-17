use super::{CHANGED, Overlay};
use crate::{
    Store, Workspace,
    execution::profile::{self, Profile, Target},
    hub,
    store::jobs::Service,
};
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Entity, TestAppContext, Window, base::Root,
    test::TestWindowExt,
};
use serde_json::json;

fn fixture(cx: &mut TestAppContext) -> (Entity<Workspace>, AnyWindowHandle) {
    let (main, app) = crate::tests::fixture(cx, false);
    cx.update_window(main, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.set_input("主窗正文".into(), w, cx);
            s.studio.quick.draft = "快窗草稿".into();
            crate::mini::chat::open(s, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    let quick = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    (app, quick)
}

fn choose(skill: bool, w: &mut Window, cx: &mut App) -> Entity<Overlay> {
    w.render_frame(cx);
    let view = Root::read(w, cx)
        .view()
        .clone()
        .downcast::<Overlay>()
        .unwrap();
    w.click(if skill { "quick-skill" } else { "quick-mcp" }, cx);
    w.render_frame(cx);
    w.click(("quick-tool-choose", 0usize), cx);
    w.render_frame(cx);
    view
}

#[gpui_kit::test]
fn quick_skill_rechecks_reviewed_content_and_preserves_both_editors(cx: &mut TestAppContext) {
    let (app, quick) = fixture(cx);
    cx.update_window(quick, |_, w, cx| {
        let save = |db: &Store, text: &str| {
            hub::save_skill(
                db,
                &format!("---\nname: daily\ndescription: 总结工作\n---\n{text}\n"),
            )
            .unwrap()
        };
        let db = app.read(cx).local.as_ref().unwrap();
        save(db, "旧内容");
        let view = choose(true, w, cx);
        assert_eq!(app.read(cx).studio.quick.draft, "快窗草稿");
        let db = app.read(cx).local.as_ref().unwrap();
        db.host_resources(&json!({"type":"skill.delete","skill_name":"daily"}))
            .unwrap();
        save(db, "新内容");
        w.click("quick-tool-append", cx);
        w.render_frame(cx);
        assert!(view.read(cx).error.contains("变化"));
        assert_eq!(app.read(cx).studio.quick.draft, "快窗草稿");
        w.click("quick-tool-back", cx);
        w.render_frame(cx);
        w.click(("quick-tool-choose", 0usize), cx);
        w.render_frame(cx);
        w.click("quick-tool-append", cx);
        let s = app.read(cx);
        assert!(
            s.studio
                .quick
                .draft
                .starts_with("快窗草稿\n\n参考技能「daily」")
        );
        assert!(s.studio.quick.draft.contains("新内容"));
        assert!(s.studio.quick.thread.is_empty() && !s.busy());
        assert_eq!(s.input.read(cx).value().as_str(), "主窗正文");
    })
    .unwrap();
}

fn mock_profile(db: &Store) -> Profile {
    let profile = Profile::new(
        "demo",
        Target::HttpsOrLoopback {
            url: "https://example.test/mcp".into(),
        },
        false,
        "",
        "",
    )
    .unwrap();
    profile::change(db, &profile, false).unwrap();
    profile
}

#[gpui_kit::test]
fn quick_mcp_selected_profile_must_still_exist_before_review(cx: &mut TestAppContext) {
    let (app, quick) = fixture(cx);
    cx.update_window(quick, |_, w, cx| {
        let profile = mock_profile(app.read(cx).local.as_ref().unwrap());
        let view = choose(false, w, cx);
        w.click("quick-mcp-review", cx);
        w.render_frame(cx);
        assert!(w.find("quick-mcp-approve").disabled().unwrap());
        w.click("quick-tool-back", cx);
        w.render_frame(cx);
        profile::change(app.read(cx).local.as_ref().unwrap(), &profile, true).unwrap();
        w.click("quick-mcp-review", cx);
        assert_eq!(view.read(cx).error, CHANGED);
        assert!(!app.read(cx).studio.runtime.busy(Service::Tools));
        assert_eq!(app.read(cx).studio.quick.draft, "快窗草稿");
    })
    .unwrap();
}

#[gpui_kit::test]
fn quick_mcp_rejects_another_jobs_result_and_cancels_its_own(cx: &mut TestAppContext) {
    use super::{Run, Step};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let (app, quick) = fixture(cx);
    cx.update_window(quick, |_, w, cx| {
        let profile = mock_profile(app.read(cx).local.as_ref().unwrap());
        let view = choose(false, w, cx);
        let cancel = Arc::new(AtomicBool::new(false));
        app.update(cx, |s, _| {
            s.studio.runtime.tool_output_job = Some(42);
            s.studio.runtime.tool_output = Some("其他任务".into());
        });
        view.update(cx, |s, cx| {
            let p = s.tools.as_mut().unwrap();
            p.change(Step::Job(
                profile,
                Run {
                    id: 41,
                    cancel: cancel.clone(),
                },
            ));
            assert!(p.output(app.read(cx)).is_none());
            let rev = p.revision;
            assert_eq!(s.append_tool(rev, w, cx).unwrap_err(), CHANGED);
            assert!(!cancel.load(Ordering::Acquire));
            s.tool_back(w, cx);
        });
        assert!(cancel.load(Ordering::Acquire));
        let s = app.read(cx);
        assert_eq!(s.studio.quick.draft, "快窗草稿");
        assert_eq!(s.studio.runtime.tool_output.as_deref(), Some("其他任务"));
    })
    .unwrap();
}

#[cfg(unix)]
#[gpui_kit::test]
fn quick_mcp_runs_once_after_approval_and_only_appends_by_request(cx: &mut TestAppContext) {
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    let (app, quick) = fixture(cx);
    let tmp = crate::store::private_test_dir();
    let root = tmp.path().canonicalize().unwrap();
    let program = root.join("test-mcp");
    let trace = root.join("trace");
    fs::write(&program,r#"#!/bin/sh
set -eu
echo launched >>trace
read -r line
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}'
read -r line
read -r line
echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"lookup","inputSchema":{"type":"object"}}]}}'
read -r line
case "$line" in *tools/call*) ;; *) exit 1 ;; esac
echo '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"synthetic-result"}]}}'
"#).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let profile = Profile::new(
        "demo",
        Target::Program {
            agent: false,
            program,
            root,
            args: "[]".into(),
        },
        false,
        "",
        "",
    )
    .unwrap();
    let (tx, rx) = async_channel::bounded(4);
    let main_tx = cx.update(|cx| {
        app.update(cx, |s, _| {
            profile::change(s.local.as_ref().unwrap(), &profile, false).unwrap();
            std::mem::replace(&mut s.tx, tx)
        })
    });
    cx.update_window(quick, |_, w, cx| {
        w.activate_window();
        choose(false, w, cx);
        w.click(("quick-mcp-operation", 1usize), cx);
        w.render_frame(cx);
        w.input("lookup", cx);
        w.render_frame(cx);
        w.click("quick-mcp-review", cx);
        w.render_frame(cx);
        assert!(w.find("quick-mcp-approve").disabled().unwrap());
        assert!(!trace.exists());
    })
    .unwrap();
    cx.run_until_parked();
    // Prepared measures real elapsed time, independent of the GUI test clock.
    std::thread::sleep(Duration::from_millis(570));
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        assert_ne!(w.find("quick-mcp-approve").disabled(), Some(true));
        w.click("quick-mcp-approve", cx);
        assert!(app.read(cx).studio.runtime.busy(Service::Tools));
    })
    .unwrap();
    let limit = Instant::now() + Duration::from_secs(5);
    while app.read_with(cx, |s, _| s.studio.runtime.busy(Service::Tools)) {
        while let Ok(event) = rx.try_recv() {
            main_tx.try_send(event).unwrap()
        }
        cx.run_until_parked();
        assert!(Instant::now() < limit);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(fs::read_to_string(trace).unwrap(), "launched\n");
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        let app_view = app.read(cx);
        assert_eq!(app_view.studio.quick.draft, "快窗草稿");
        assert!(
            app_view
                .studio
                .runtime
                .tool_output
                .as_deref()
                .unwrap()
                .contains("synthetic-result")
        );
        w.click("quick-tool-append", cx);
        let s = app.read(cx);
        assert!(s.studio.quick.thread.is_empty());
        assert!(s.studio.quick.draft.contains("synthetic-result"));
        assert_eq!(s.input.read(cx).value().as_str(), "主窗正文");
    })
    .unwrap();
}
