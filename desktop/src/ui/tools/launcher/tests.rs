use crate::{
    Page, Panel, Workspace,
    execution::{
        fixture_project,
        profile::{self, Profile, Target},
    },
    tests::fixture,
};
use gpui_kit::{App, AppContext, ElementId, Entity, TestAppContext, Window, test::TestWindowExt};
use std::{fs, path::Path};

fn local_agent(root: &Path, name: &str) -> Profile {
    let program = root.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    fs::write(&program, b"#!/bin/sh\n: > \"$0.started\"\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    }
    Profile::new(
        name,
        Target::Program {
            agent: true,
            program,
            root: root.to_owned(),
            args: "[]".into(),
        },
        false,
        "",
        "",
    )
    .unwrap()
}

fn click(id: impl Into<ElementId>, w: &mut Window, cx: &mut App) {
    w.render_frame(cx);
    w.click(id, cx);
    w.render_frame(cx);
}

fn launcher(
    cx: &mut TestAppContext,
    check: impl FnOnce(&Entity<Workspace>, &mut Window, &mut App, &Profile, &Profile),
) {
    let alpha = fixture_project();
    let beta = fixture_project();
    let a = local_agent(alpha.path(), "local-alpha");
    let b = local_agent(beta.path(), "local-beta");
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_ref().unwrap();
            profile::change(db, &a, false).unwrap();
            profile::change(db, &b, false).unwrap();
            s.set_input("核对导出列名".into(), w, cx);
        });
        check(&app, w, cx, &a, &b);
        let s = app.read(cx);
        assert!(s.studio.runtime.running().is_empty());
        assert!(s.local.as_ref().unwrap().jobs(false, 1).unwrap().is_empty());
    })
    .unwrap();
    for dir in [alpha, beta] {
        assert!(!fs::read_dir(dir.path()).unwrap().any(|item| {
            item.unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".started")
        }));
    }
}

#[gpui_kit::test]
fn handoff_preserves_the_main_draft_and_only_appends_by_choice(cx: &mut TestAppContext) {
    launcher(cx, |app, w, cx, first, _| {
        click("composer-acp", w, cx);
        click(("acp-pick", 0usize), w, cx);
        let s = app.read(cx);
        assert!(s.dedicated_agent(), "{}", s.notice);
        assert!(s.studio.tools.profiles.selected.as_ref() == Some(first));
        assert_eq!(
            s.studio.tools.agent.task.read(cx).value().as_str(),
            "核对导出列名"
        );
        assert_eq!(s.local.as_ref().unwrap().draft().unwrap(), "核对导出列名");
        assert_eq!(
            s.studio.tools.agent.task.read(cx).selected_range().end,
            "核对导出列名".len()
        );
        click("back", w, cx);
        assert_eq!(app.read(cx).input.read(cx).value().as_str(), "核对导出列名");
        app.update(cx, |s, cx| s.set_input("另外核对顺序".into(), w, cx));
        for append in [false, true] {
            click("composer-acp", w, cx);
            assert!(w.find("agent-append").visible());
            if append {
                click("agent-append", w, cx);
            }
            click(("acp-pick", 0usize), w, cx);
            let s = app.read(cx);
            let expected = if append {
                "核对导出列名\n\n另外核对顺序"
            } else {
                "核对导出列名"
            };
            assert_eq!(
                s.studio.tools.agent.task.read(cx).value().as_str(),
                expected
            );
            assert!(s.studio.tools.pending.is_none());
            click("back", w, cx);
            assert_eq!(app.read(cx).input.read(cx).value().as_str(), "另外核对顺序");
        }
    });
}

#[gpui_kit::test]
fn protected_main_draft_never_enters_an_external_request(cx: &mut TestAppContext) {
    launcher(cx, |app, w, cx, _, _| {
        app.update(cx, |s, _| s.mark_draft_private());
        click("composer-acp", w, cx);
        assert!(w.try_find("agent-append").is_none());
        click(("acp-pick", 0usize), w, cx);
        let s = app.read(cx);
        assert!(s.dedicated_agent());
        assert!(s.studio.tools.agent.task.read(cx).value().is_empty());
        assert_eq!(s.local.as_ref().unwrap().draft().unwrap(), "核对导出列名");
    });
}

#[gpui_kit::test]
fn changing_the_recipient_keeps_the_question_but_retires_the_review(cx: &mut TestAppContext) {
    launcher(cx, |app, w, cx, _, second| {
        click("composer-acp", w, cx);
        click(("acp-pick", 0usize), w, cx);
        click(("agent-intent", 1usize), w, cx);
        click("prepare-process", w, cx);
        let old = app.read(cx).studio.tools.pending.as_ref().unwrap().ticket;
        assert!(app.read(cx).studio.tools.agent.review_current(old, cx));
        click("deny-process", w, cx);
        click("acp-switch", w, cx);
        click(("acp-pick", 1usize), w, cx);
        let t = &app.read(cx).studio.tools;
        assert!(t.profiles.selected.as_ref() == Some(second));
        assert_eq!(t.agent.task.read(cx).value().as_str(), "核对导出列名");
        assert!(t.pending.is_none() && t.conversation.is_none());
        assert!(!t.agent.review_current(old, cx));
        click("prepare-process", w, cx);
        let t = &app.read(cx).studio.tools;
        let p = t.pending.as_ref().unwrap();
        assert_ne!(old, p.ticket);
        assert!(t.agent.review_current(p.ticket, cx));
        assert!(p.preview.contains("请求仅审查") && p.preview.contains("核对导出列名"));
        assert!(p.preview.contains("local-beta") && !p.preview.contains("local-alpha"));
        click("deny-process", w, cx);
    });
}

#[gpui_kit::test]
fn missing_program_routes_to_repair_and_back_to_the_calling_surface(cx: &mut TestAppContext) {
    launcher(cx, |app, w, cx, first, second| {
        click("composer-acp", w, cx);
        // The program disappears after enumeration and before selection.
        let (program, _, _) = second.agent_config().unwrap();
        fs::remove_file(program).unwrap();
        click(("acp-pick", 1usize), w, cx);
        let t = &app.read(cx).studio.tools;
        assert!(t.setup.as_ref().unwrap().original.as_ref() == Some(second));
        assert!(t.pending.is_none());
        assert_eq!(t.agent.task.read(cx).value().as_str(), "核对导出列名");
        click(("acp-reuse-program", 0usize), w, cx);
        let t = &app.read(cx).studio.tools;
        assert_eq!(t.program.as_deref(), Some(first.agent_config().unwrap().0));
        assert_eq!(t.directory.as_deref(), second.local_agent_directory());
        click("acp-setup-back", w, cx);
        assert!(app.read(cx).page == Page::Chat && app.read(cx).panel == Panel::Agents);
        let saved = profile::list(app.read(cx).local.as_ref().unwrap()).unwrap();
        assert!(saved.len() == 2 && &saved[1] == second);
        click(("acp-pick", 0usize), w, cx);
        click("acp-switch", w, cx);
        click(("acp-pick", 1usize), w, cx);
        assert!(app.read(cx).studio.tools.setup.is_some());
        click("acp-setup-back", w, cx);
        let s = app.read(cx);
        assert!(s.dedicated_agent());
        let t = &s.studio.tools;
        assert!(t.setup.is_none() && t.pending.is_none());
        assert!(t.profiles.selected.as_ref() == Some(first));
        assert_eq!(t.agent.task.read(cx).value().as_str(), "核对导出列名");
    });
}

#[gpui_kit::test]
fn repair_private_program_keeps_directory_draft_and_identity_boundaries(cx: &mut TestAppContext) {
    launcher(cx, |app, w, cx, first, second| {
        fs::remove_file(second.agent_config().unwrap().0).unwrap();
        click("composer-acp", w, cx);
        click(("acp-pick", 1usize), w, cx);
        click(("acp-reuse-program", 0usize), w, cx);
        click("profile-new", w, cx);
        assert!(w.try_find("profile-share").is_none());
        click("profile-cancel", w, cx);
        click("profile-new", w, cx);
        click("profile-save", w, cx);
        let s = app.read(cx);
        let t = &s.studio.tools;
        assert!(s.dedicated_agent() && t.setup.is_none(), "{}", s.notice);
        assert!(t.pending.is_none() && t.conversation.is_none());
        let db = s.local.as_ref().unwrap();
        let entry = t.profiles.selected.as_ref().unwrap();
        assert_eq!(entry.name, second.name);
        assert_eq!(
            entry.agent_config().unwrap().0,
            first.agent_config().unwrap().0
        );
        assert_eq!(
            entry.local_agent_directory(),
            second.local_agent_directory()
        );
        assert!(entry.current_in(db) && !second.current_in(db));
        assert_eq!(t.agent.task.read(cx).value().as_str(), "核对导出列名");
        assert_eq!(db.draft().unwrap(), "核对导出列名");
        assert!(profile::replace_local_agent(db, second, entry).is_err());
        let mut shared = second.clone();
        shared.shared = true;
        assert!(profile::replace_local_agent(db, entry, &shared).is_err());
        assert!(
            entry.current_in(db) && first.current_in(db) && profile::list(db).unwrap().len() == 2
        );
    });
}

#[gpui_kit::test]
fn stale_button_cannot_select_a_same_name_replacement(cx: &mut TestAppContext) {
    launcher(cx, |app, w, cx, first, second| {
        click("composer-acp", w, cx);
        let db = app.read(cx).local.as_ref().unwrap();
        profile::change(db, first, true).unwrap();
        let replacement = local_agent(second.local_agent_directory().unwrap(), &first.name);
        profile::change(db, &replacement, false).unwrap();
        click(("acp-pick", 0usize), w, cx);
        let s = app.read(cx);
        assert!(s.page == Page::Chat && s.panel == Panel::None);
        assert!(s.studio.tools.profiles.selected.is_none());
        assert!(s.studio.tools.pending.is_none() && s.studio.tools.setup.is_none());
        assert!(!s.notice.is_empty());
        assert_eq!(s.input.read(cx).value().as_str(), "核对导出列名");
        assert!(s.studio.tools.agent.task.read(cx).value().is_empty());
    });
}
