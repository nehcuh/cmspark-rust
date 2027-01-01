use super::{Discovery, locations, scan};
use crate::{
    Page,
    execution::{Mode, fixture_project, inspect_agent_path},
    tests::fixture,
};
use gpui_kit::{AppContext, ScrollDelta, TestAppContext, point, px, test::TestWindowExt};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[cfg(windows)]
mod live;

fn click(id: gpui_kit::ElementId, w: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    w.render_frame(cx);
    let scroll = if w.try_find("settings-tools-scroll").is_some() {
        "settings-tools-scroll"
    } else {
        "resources-scroll"
    };
    let bounds = w.find(scroll).bounds();
    let button = w.find(id.clone()).bounds();
    if !bounds.contains(&button.center()) {
        w.scroll(
            scroll,
            ScrollDelta::Pixels(point(px(0.), bounds.center().y - button.center().y)),
            cx,
        );
        w.render_frame(cx);
    }
    w.click(id, cx);
    w.render_frame(cx);
}

fn fake(root: &Path, name: &str) -> PathBuf {
    let file = root.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    fs::write(&file, b"#!/bin/sh\n: > \"$0.started\"\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    file
}

#[test]
fn discovery_is_bounded_and_works_without_a_shell_path() {
    let dir = fixture_project();
    let home = dir.path();
    let cargo = home.join(".cargo/bin");
    let kimi = home.join(".kimi-code/bin");
    fs::create_dir_all(&cargo).unwrap();
    fs::create_dir_all(&kimi).unwrap();
    fake(&cargo, "codex-acp");
    fake(&kimi, "kimi");
    let dirs = locations(std::iter::empty(), Some(home));
    assert!(dirs.contains(&cargo) && dirs.contains(&kimi));
    let local = dirs
        .into_iter()
        .filter(|d| d.starts_with(home))
        .collect::<Vec<_>>();
    assert_eq!(scan(&local).candidates.len(), 2);
    let path = [
        PathBuf::from("."),
        home.join("bin/../bin"),
        cargo.clone(),
        cargo.clone(),
    ];
    let dirs = locations(
        path.into_iter()
            .chain((0..80).map(|i| home.join(i.to_string()))),
        Some(home),
    );
    assert!(dirs.len() <= 64);
    assert!(!dirs.contains(&home.join("bin/../bin")));
    assert!(!dirs.contains(&home.join("79")));
    assert_eq!(dirs.iter().filter(|p| **p == cargo).count(), 1);
}

#[test]
fn only_explicit_acp_commands_are_candidates_and_cli_names_are_hints() {
    let dir = fixture_project();
    let root = dir.path();
    let dirs = [root.to_owned(), root.to_owned()];
    for name in ["codex", "claude", "other-acp"] {
        fake(root, name);
    }
    let result = scan(&dirs);
    assert!(result.candidates.is_empty());
    assert_eq!(result.need_adapter.len(), 2);
    for name in [
        "codex-acp",
        "claude-agent-acp",
        "kimi",
        "agy",
        "opencode",
        "gemini",
        "copilot",
    ] {
        fake(root, name);
    }
    let result = scan(&dirs);
    assert!(result.need_adapter.is_empty());
    let actual = result
        .candidates
        .iter()
        .map(|item| item.invocation())
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            "codex-acp",
            "claude-agent-acp",
            "kimi acp",
            "agy acp",
            "opencode acp",
            "gemini --acp",
            "copilot --acp --stdio"
        ]
    );
    assert_eq!(fs::read_dir(root).unwrap().count(), 10);
}

#[test]
fn invalid_paths_and_wrappers_are_not_candidates() {
    let dir = fixture_project();
    let root = dir.path();
    fs::write(root.join("kimi.cmd"), "echo test").unwrap();
    fs::write(root.join("copilot.bat"), "echo test").unwrap();
    fs::create_dir(root.join(format!("agy{}", std::env::consts::EXE_SUFFIX))).unwrap();
    assert!(inspect_agent_path(Path::new("codex-acp")).is_none());
    assert!(inspect_agent_path(&root.join("nonexistent")).is_none());
    assert!(scan(&[root.to_owned()]).candidates.is_empty());
    let unsafe_program = fake(root, "opencode\u{202e}");
    assert!(inspect_agent_path(&unsafe_program).is_none());
}

#[cfg(unix)]
#[test]
fn terminal_aliases_require_an_executable_target_without_unsafe_permissions() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = fixture_project();
    let root = dir.path();
    let real = fake(root, "adapter");
    let alias = root.join("opencode");
    symlink("adapter", &alias).unwrap();
    for mode in [0o600, 0o777, 0o4700] {
        fs::set_permissions(&real, fs::Permissions::from_mode(mode)).unwrap();
        assert!(inspect_agent_path(&alias).is_none());
    }
    fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
    let found = scan(&[root.to_owned()]);
    assert_eq!(found.candidates[0].program, alias);
    assert_eq!(found.candidates[0].resolved, real.canonicalize().unwrap());
    fs::remove_file(real).unwrap();
    assert!(inspect_agent_path(&alias).is_none());
}

#[cfg(windows)]
#[test]
fn windows_uses_the_launchers_fixed_drive_and_exe_validation() {
    let dir = fixture_project();
    let root = dir.path();
    let cmd = root.join("gemini.cmd");
    fs::write(&cmd, "@echo off").unwrap();
    assert!(inspect_agent_path(&cmd).is_none());
    assert!(inspect_agent_path(Path::new(r"\\network.invalid\share\opencode.exe")).is_none());
    let program = fake(root, "gemini");
    assert_eq!(inspect_agent_path(&program).unwrap(), program);
}

#[gpui_kit::test]
fn picking_a_recipe_keeps_the_task_but_requires_a_fresh_directory_and_review(
    cx: &mut TestAppContext,
) {
    let dir = fixture_project();
    let expected = fake(dir.path(), "kimi");
    let revision = Uuid::new_v4();
    let (win, app) = fixture(cx, true);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Resources, w, cx);
            let t = &mut s.studio.tools;
            t.show = true;
            t.mode = Mode::Agent;
            t.picker = Some(Uuid::new_v4());
            t.http = true;
            t.directory = Some(dir.path().to_owned());
            t.agent
                .task
                .update(cx, |v, cx| v.set_value("旧任务", w, cx));
            t.agents = Discovery {
                revision,
                loading: false,
                results: Some(scan(&[dir.path().to_owned()])),
            };
            s.fill_agent(Uuid::new_v4(), 0, w, cx);
            assert!(s.studio.tools.program.is_none());
            cx.notify();
        });
        w.render_frame(cx);
        let id = ("agent-fill", gpui_kit::hash(&(revision, 0usize)) as usize);
        let page = w.find("resources-scroll").bounds();
        let target = w.find(id).bounds();
        if !page.contains(&target.center()) {
            w.scroll(
                "resources-scroll",
                ScrollDelta::Pixels(point(px(0.), page.center().y - target.center().y)),
                cx,
            );
            w.render_frame(cx);
        }
        let target = w.find(id).bounds();
        assert!(
            page.contains(&target.center()) && target.right() <= page.right(),
            "{target:?} {page:?}"
        );
        w.click(id, cx);
        app.update(cx, |s, cx| {
            let t = &mut s.studio.tools;
            assert!(t.picker.is_none() && t.directory.is_none() && !t.http);
            assert_eq!(t.program.as_ref(), Some(&expected));
            assert_eq!(t.arguments.read(cx).value().as_str(), r#"["acp"]"#);
            assert_eq!(t.agent.task.read(cx).value().as_str(), "旧任务");
            assert!(t.pending.is_none() && t.profiles.selected.is_none());
            assert!(t.prepare(cx).is_err());
            t.directory = Some(dir.path().to_owned());
            t.pending = Some(t.prepare(cx).unwrap());
            assert!(t.pending.as_ref().unwrap().preview.contains("旧任务"));
            let ticket = t.pending.as_ref().unwrap().ticket;
            s.fill_agent(revision, 0, w, cx);
            assert_eq!(s.studio.tools.pending.as_ref().unwrap().ticket, ticket);
        });
    })
    .unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[gpui_kit::test]
fn agent_profile_switch_keeps_the_draft_and_rechecks_the_chosen_scope(cx: &mut TestAppContext) {
    use crate::execution::profile::{self, Profile, Target};
    let a = fixture_project();
    let b = fixture_project();
    let save = |root: &Path, name: &str| {
        Profile::new(
            name,
            Target::Program {
                agent: true,
                program: fake(root, name),
                root: root.to_path_buf(),
                args: "[]".into(),
            },
            false,
            "",
            "",
        )
        .unwrap()
    };
    let first = save(a.path(), "agentA");
    let second = save(b.path(), "agentB");
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        let goal = "审查导出的列名和顺序";
        app.update(cx, |s, cx| {
            s.page(Page::Resources, w, cx);
            let db = s.local.as_ref().unwrap();
            profile::change(db, &first, false).unwrap();
            profile::change(db, &second, false).unwrap();
            s.load_profiles();
            let t = &mut s.studio.tools;
            t.show = true;
            t.select(Some(first.clone()), w, cx);
            t.agent.task.update(cx, |v, cx| v.set_value(goal, w, cx));
            cx.notify();
        });
        click(("agent-intent", 1usize).into(), w, cx);
        click("prepare-process".into(), w, cx);
        let prior = app.read(cx).studio.tools.pending.as_ref().unwrap().ticket;
        assert_eq!(app.read(cx).live_status_counts(), (1, 0));
        w.click("sidebar-live-status", cx);
        w.render_frame(cx);
        assert_eq!(
            app.read(cx).studio.tools.pending.as_ref().unwrap().ticket,
            prior
        );
        click("deny-process".into(), w, cx);
        assert_eq!(app.read(cx).live_status_counts(), (0, 0));
        click("acp-switch".into(), w, cx);
        click(("acp-pick", 1usize).into(), w, cx);
        click("prepare-process".into(), w, cx);
        app.update(cx, |s, cx| {
            let t = &mut s.studio.tools;
            let p = t.pending.as_ref().unwrap();
            assert_ne!(p.ticket, prior);
            assert!(!t.agent.review_current(prior, cx));
            assert!(t.agent.review_current(p.ticket, cx));
            assert!(p.preview.contains("请求仅审查") && p.preview.contains(goal));
            assert!(p.preview.contains("agentB") && !p.preview.contains("agentA"));
            let summary = p.agent_summary().unwrap();
            assert_eq!(summary.matches(goal).count(), 1);
            assert!(summary.contains("agentB") && summary.contains("工作目录"));
            assert!(!summary.contains("agentA") && !summary.contains("启动参数  []"));
            assert!(s.studio.runtime.running().is_empty());
        });
        click("acp-review-detail".into(), w, cx);
        let ticket = app.read(cx).studio.tools.pending.as_ref().unwrap().ticket;
        assert_eq!(app.read(cx).studio.tools.expanded_request, Some(ticket));
        assert_ne!(app.read(cx).studio.tools.direct_request, Some(ticket));
        click("acp-direct-opt-in".into(), w, cx);
        assert_eq!(app.read(cx).studio.tools.direct_request, Some(ticket));
        click("deny-process".into(), w, cx);
        click("tool-conversation".into(), w, cx);
        click("prepare-process".into(), w, cx);
        let tool = &app.read(cx).studio.tools;
        let next = tool.pending.as_ref().unwrap();
        assert_ne!(tool.expanded_request, Some(next.ticket));
        assert_ne!(tool.direct_request, Some(next.ticket));
        assert!(next.agent_summary().unwrap().contains("连续会话"));
        assert!(
            app.read(cx)
                .studio
                .tools
                .pending
                .as_ref()
                .unwrap()
                .preview
                .contains("连续会话")
        );
        click("deny-process".into(), w, cx);
        assert!(
            app.read(cx)
                .studio
                .tools
                .conversation
                .as_ref()
                .unwrap()
                .link
                .active()
        );
        click(("agent-intent", 2usize).into(), w, cx);
        click("prepare-process".into(), w, cx);
        assert!(
            app.read(cx)
                .studio
                .tools
                .pending
                .as_ref()
                .unwrap()
                .preview
                .contains("起草修改")
        );
        click("deny-process".into(), w, cx);
        click("tool-conversation".into(), w, cx);
        assert!(app.read(cx).studio.tools.conversation.is_none());
        app.update(cx, |s, cx| {
            let t = &mut s.studio.tools;
            assert_eq!(t.agent.task.read(cx).value().as_str(), goal);
            t.change_operation(Mode::Call, w, cx);
            assert!(t.target.read(cx).value().is_empty());
            t.target.update(cx, |v, cx| v.set_value("lookup", w, cx));
            t.select(Some(first.clone()), w, cx);
            let p = t.prepare(cx).unwrap();
            assert!(p.preview.contains(goal) && !p.preview.contains("lookup"));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn acp_settings_review_survives_its_own_live_status_shortcut(cx: &mut TestAppContext) {
    let project = fixture_project();
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| s.page(Page::Settings, w, cx));
        w.render_frame(cx);
        w.click("settings-agent", cx);
        app.update(cx, |s, cx| {
            let t = &mut s.studio.tools;
            t.program = Some(fake(project.path(), "kimi"));
            t.directory = Some(project.path().to_owned());
            t.agent
                .task
                .update(cx, |v, cx| v.set_value("核对折扣", w, cx));
            cx.notify();
        });
        click("prepare-process".into(), w, cx);
        let ticket = app.read(cx).studio.tools.pending.as_ref().unwrap().ticket;
        assert_eq!(app.read(cx).live_status_counts(), (1, 0));
        w.click("sidebar-live-status", cx);
        w.render_frame(cx);
        let s = app.read(cx);
        assert!(s.studio.tool_settings);
        assert_eq!(s.studio.tools.pending.as_ref().unwrap().ticket, ticket);
        assert!(s.studio.tools.agent.review_current(ticket, cx));
        assert!(s.studio.runtime.running().is_empty());
        click("deny-process".into(), w, cx);
        assert_eq!(app.read(cx).live_status_counts(), (0, 0));
        assert_eq!(
            app.read(cx)
                .studio
                .tools
                .agent
                .task
                .read(cx)
                .value()
                .as_str(),
            "核对折扣"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn acp_read_approval_opens_from_chat_without_approving_or_losing_the_draft(
    cx: &mut TestAppContext,
) {
    use std::time::{Duration, Instant};
    let project = fixture_project();
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        // Keep completion queued while exercising the permission UI. The
        // disposable program is removed before submit so it cannot be run.
        let (events, _work) = async_channel::bounded(8);
        let activity = app.update(cx, |s, cx| {
            s.page(Page::Chat, w, cx);
            s.set_input("先写到这里".into(), w, cx);
            let t = &mut s.studio.tools;
            t.show = false;
            t.mode = Mode::Agent;
            t.program = Some(fake(project.path(), "kimi"));
            t.directory = Some(project.path().to_owned());
            t.agent
                .task
                .update(cx, |v, cx| v.set_value("核对折扣", w, cx));
            let request = crate::runtime::Request::Execute(Box::new(t.prepare(cx).unwrap()));
            fs::remove_file(t.program.take().unwrap()).unwrap();
            let rt = &mut s.studio.runtime;
            rt.submit(s.local.as_ref().unwrap(), &events, request)
                .unwrap();
            rt.acp.clone().unwrap()
        });
        assert_eq!(app.read(cx).live_status_counts(), (0, 1));
        for stop in [false, true] {
            let worker = activity.clone();
            let until = Instant::now() + Duration::from_secs(5);
            let read = std::thread::spawn(move || {
                worker.permission(1, "read", "export.py".into(), &Default::default(), until)
            });
            while activity.snapshot().pending.is_none() {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(5));
            }
            app.update(cx, |_, cx| cx.notify());
            w.render_frame(cx);
            assert_eq!(app.read(cx).live_status_counts(), (1, 1));
            if stop {
                app.update(cx, |s, cx| {
                    s.studio.runtime.stop(activity.job);
                    cx.notify();
                });
            } else {
                assert!(w.try_find("acp-allow-once").is_none());
                w.click("sidebar-live-status", cx);
                w.render_frame(cx);
                assert!(app.read(cx).page == Page::Resources);
                assert_eq!(app.read(cx).input.read(cx).value().as_str(), "先写到这里");
                assert_eq!(app.read(cx).live_status_counts(), (1, 1));
                assert!(w.find("acp-allow-once").visible());
                w.click("acp-refuse", cx);
            }
            assert!(!read.join().unwrap());
            w.render_frame(cx);
            assert_eq!(app.read(cx).live_status_counts(), (0, 1));
            assert!(w.try_find("acp-allow-once").is_none());
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn failure_preserves_the_agent_task_and_only_its_own_success_clears_it(cx: &mut TestAppContext) {
    let project = fixture_project();
    let (win, app) = fixture(cx, true);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Resources, w, cx);
            let t = &mut s.studio.tools;
            t.mode = Mode::Agent;
            t.program = Some(fake(project.path(), "kimi"));
            t.directory = Some(project.path().to_owned());
            t.agent
                .task
                .update(cx, |v, cx| v.set_value("请查第一列", w, cx));
            let mut approved = t.prepare(cx).unwrap();
            t.agent.review(&mut approved, None, cx);
            assert!(t.agent.review_current(approved.ticket, cx));
            t.agent.submitted(101);
            assert!(!t.agent.review_current(approved.ticket, cx));
            t.finish_agent_task(101, false, w, cx);
            assert_eq!(t.agent.task.read(cx).value().as_str(), "请查第一列");
            let mut retry = t.prepare(cx).unwrap();
            t.agent.review(&mut retry, None, cx);
            assert!(retry.preview.contains("上次结果未确认"));
            let denied =
                crate::acp::Activity::new(101, "桌面".into(), "project".into(), Default::default());
            denied.finish("denied");
            let mut after_denial = t.prepare(cx).unwrap();
            t.agent.review(&mut after_denial, Some(&denied), cx);
            assert!(after_denial.preview.contains("上次有操作未获授权"));
            assert!(!after_denial.preview.contains("上次结果未确认"));
            t.agent.submitted(102);
            t.finish_agent_task(101, true, w, cx);
            assert_eq!(t.agent.task.read(cx).value().as_str(), "请查第一列");
            t.agent
                .task
                .update(cx, |v, cx| v.set_value("再查第二列", w, cx));
            t.finish_agent_task(102, true, w, cx);
            assert_eq!(t.agent.task.read(cx).value().as_str(), "再查第二列");
            let mut fresh = t.prepare(cx).unwrap();
            t.agent.review(&mut fresh, Some(&denied), cx);
            assert!(!fresh.preview.contains("上次结果未确认"));
            t.agent.submitted(103);
            t.finish_agent_task(103, true, w, cx);
            assert!(t.agent.task.read(cx).value().is_empty());
            assert!(s.studio.runtime.running().is_empty());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn agent_task_and_late_completion_follow_the_project_but_not_the_launch_scope(
    cx: &mut TestAppContext,
) {
    let project = fixture_project();
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Resources, w, cx);
            let t = &mut s.studio.tools;
            t.mode = Mode::Agent;
            t.program = Some(fake(project.path(), "kimi"));
            t.directory = Some(project.path().to_owned());
            t.agent
                .task
                .update(cx, |v, cx| v.set_value("原草稿", w, cx));
            let mut p = t.prepare(cx).unwrap();
            t.agent.review(&mut p, None, cx);
            t.pending = Some(p);
            let next = Some(("new".to_string(), "新项目".to_string()));
            s.local.as_mut().unwrap().draft_project = next.clone();
            assert!(!s.agent_scope_current(w, cx));
            let t = &mut s.studio.tools;
            assert!(t.has_agent_draft(0, cx));
            assert!(!t.has_agent_draft(1, cx));
            assert!(t.pending.is_none() && t.program.is_none() && t.directory.is_none());
            assert!(t.agent.task.read(cx).value().is_empty());
            t.agent
                .task
                .update(cx, |v, cx| v.set_value("第二份草稿", w, cx));
            s.page(Page::Settings, w, cx);
            s.local.as_mut().unwrap().draft_project = None;
            s.page(Page::Resources, w, cx);
            let t = &mut s.studio.tools;
            assert_eq!(t.agent.task.read(cx).value().as_str(), "原草稿");
            assert!(t.program.is_none() && t.directory.is_none());
            t.program = Some(fake(project.path(), "kimi"));
            t.directory = Some(project.path().to_owned());
            let mut p = t.prepare(cx).unwrap();
            t.agent.review(&mut p, None, cx);
            t.agent.submitted(104);
            s.local.as_mut().unwrap().draft_project = next;
            s.page(Page::Resources, w, cx);
            let t = &mut s.studio.tools;
            t.finish_agent_task(104, true, w, cx);
            assert_eq!(t.agent.task.read(cx).value().as_str(), "第二份草稿");
            s.local.as_mut().unwrap().draft_project = None;
            s.page(Page::Resources, w, cx);
            assert!(s.studio.tools.agent.task.read(cx).value().is_empty());
            s.studio.tools.forget_agent_draft(0, w, cx);
            assert!(s.studio.tools.agent_drafts.is_empty());
            assert!(!s.studio.tools.has_agent_draft(0, cx));
            assert!(s.studio.runtime.running().is_empty());
        });
    })
    .unwrap();
}
