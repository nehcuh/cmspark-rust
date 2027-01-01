use crate::{
    Page, Workspace,
    execution::{Mode, profile},
    tests::fixture,
};
use gpui_kit::{
    App, AppContext, Entity, ScrollDelta, TestAppContext, Window, point, px, test::TestWindowExt,
};

fn click(w: &mut Window, cx: &mut App, id: impl Into<gpui_kit::ElementId> + Copy) {
    w.render_frame(cx);
    // A partly clipped control may report visible while its click center is
    // outside the viewport. Scroll in the page, not over another clipped row.
    let page = w.find("resources-scroll").bounds();
    let target = w.find(id).bounds();
    if !page.contains(&target.center()) || !w.find(id).visible() {
        let delta = page.center().y - target.center().y;
        w.scroll(
            "resources-scroll",
            ScrollDelta::Pixels(point(px(0.), delta)),
            cx,
        );
        w.render_frame(cx);
    }
    let button = w.find(id);
    assert!(
        button.visible() && page.contains(&button.bounds().center()),
        "{page:?} {:?}",
        button.bounds()
    );
    w.click(id, cx);
    w.render_frame(cx);
}

fn open(app: &Entity<Workspace>, w: &mut Window, cx: &mut App) {
    app.update(cx, |s, cx| {
        s.page(Page::Resources, w, cx);
        s.open_tool_mode(Mode::Terminal, w, cx);
    });
    click(w, cx, ("tool-mode", 1usize));
    click(w, cx, ("mcp-transport", 1usize));
    app.update(cx, |s, cx| {
        let t = &s.studio.tools;
        assert_eq!(t.mode, Mode::List);
        assert!(t.http);
        t.endpoint
            .update(cx, |v, cx| v.set_value("https://sdk.test/mcp", w, cx));
        cx.notify();
    });
    click(w, cx, "profile-new");
    w.render_frame(cx);
    app.update(cx, |s, cx| {
        let edit = s.studio.tools.profiles.editor.as_ref().unwrap();
        assert!(edit.description.contains("https://sdk.test/mcp"));
        assert!(!edit.shared);
        edit.name.update(cx, |v, cx| v.set_value("calendar", w, cx));
        cx.notify();
    });
    w.render_frame(cx);
}

#[gpui_kit::test]
fn mcp_actions_are_nested_and_changing_operation_preserves_only_the_connection(
    cx: &mut TestAppContext,
) {
    for small in [false, true] {
        let (win, app) = fixture(cx, small);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Resources, w, cx);
                s.open_tool_mode(Mode::Terminal, w, cx);
            });
            w.render_frame(cx);
            for i in 0usize..3 {
                assert!(w.find(("tool-mode", i)).bounds().right() <= w.viewport_size().width);
            }
            assert!(w.try_find(("tool-mode", 3usize)).is_none());
            assert!(w.try_find("mcp-advanced").is_none());
            click(w, cx, ("tool-mode", 1usize));
            assert!(w.try_find("mcp-discover").is_some());
            assert!(w.try_find(("mcp-operation", 0usize)).is_none());
            click(w, cx, ("mcp-transport", 1usize));
            let url = "https://sdk.test/mcp";
            app.update(cx, |s, cx| {
                s.studio
                    .tools
                    .endpoint
                    .update(cx, |v, cx| v.set_value(url, w, cx));
            });
            click(w, cx, "mcp-advanced");
            for (i, mode) in [Mode::List, Mode::Call, Mode::Read, Mode::Prompt]
                .into_iter()
                .enumerate()
            {
                click(w, cx, ("mcp-operation", i));
                app.update(cx, |s, cx| {
                    let t = &s.studio.tools;
                    assert_eq!(t.mode, mode);
                    assert_eq!(t.endpoint.read(cx).value().as_str(), url);
                    assert!(
                        t.target.read(cx).value().is_empty()
                            && t.content.read(cx).value().is_empty()
                    );
                    t.target.update(cx, |v, cx| v.set_value("fixture", w, cx));
                    t.content
                        .update(cx, |v, cx| v.set_value(r#"{"key":"fixture"}"#, w, cx));
                });
            }
            click(w, cx, "mcp-advanced");
            let t = &app.read(cx).studio.tools;
            assert_eq!(t.mode, Mode::List);
            assert!(t.target.read(cx).value().is_empty() && t.content.read(cx).value().is_empty());
            click(w, cx, "prepare-process");
            app.update(cx, |s, cx| {
                let p = s.studio.tools.pending.as_ref().unwrap();
                assert_eq!(p.mode, Mode::List);
                assert!(p.preview.contains(url) && !p.preview.contains("fixture"));
                let ticket = p.ticket;
                s.open_tool_mode(Mode::Terminal, w, cx);
                assert_eq!(s.studio.tools.pending.as_ref().unwrap().ticket, ticket);
                assert_eq!(s.studio.tools.mode, Mode::List);
                assert!(s.studio.runtime.running().is_empty());
            });
            click(w, cx, "deny-process");
            click(w, cx, ("tool-mode", 0usize));
            let t = &app.read(cx).studio.tools;
            assert_eq!(t.mode, Mode::Terminal);
            assert!(t.endpoint.read(cx).value().is_empty() && !t.http);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn navigating_away_and_back_cannot_accept_an_old_path_picker(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    let root = crate::execution::fixture_project();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Resources, w, cx);
            s.open_tool_mode(Mode::Terminal, w, cx);
        });
        click(w, cx, "pick-cwd");
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    cx.update_window(win, |_, w, cx| {
        click(w, cx, ("tool-mode", 1usize));
        click(w, cx, ("tool-mode", 0usize));
    })
    .unwrap();
    cx.simulate_path_prompt_response(|opts| {
        assert!(!opts.files && opts.directories && !opts.multiple);
        Some(vec![root.path().to_owned()])
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let t = &app.read(cx).studio.tools;
        assert!(t.directory.is_none() && t.program.is_none() && t.picker.is_none());
    });
}

#[gpui_kit::test]
fn saving_only_remembers_destination_and_deletion_requires_confirmation(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        open(&app, w, cx);
        w.click("profile-share", cx);
        w.render_frame(cx);
        w.click("profile-save", cx);
        w.render_frame(cx);
        let db = app.read(cx).local.as_ref().unwrap();
        let public = profile::public_list(db, "mcp.list").unwrap();
        assert_eq!(public["servers"][0]["name"], "calendar");
        assert!(!public.to_string().contains("sdk.test"));
        w.click("profile-reset", cx);
        w.render_frame(cx);
        app.update(cx, |s, cx| {
            s.studio
                .tools
                .endpoint
                .update(cx, |v, cx| v.set_value("https://other.test/mcp", w, cx));
        });
        w.click(("profile-select", 0usize), cx);
        w.render_frame(cx);
        w.click("prepare-process", cx);
        w.render_frame(cx);
        let t = &app.read(cx).studio.tools;
        let preview = &t.pending.as_ref().unwrap().preview;
        assert!(preview.contains("https://sdk.test/mcp") && !preview.contains("other.test"));
        assert_eq!(w.find("confirm-process").disabled(), Some(true));
        w.click("deny-process", cx);
        w.render_frame(cx);
    })
    .unwrap();
    for answer in ["保留", "删除连接"] {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("profile-remove", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
        cx.update(|cx| {
            let s = app.read(cx);
            assert_eq!(
                profile::list(s.local.as_ref().unwrap()).unwrap().is_empty(),
                answer == "删除连接"
            );
            assert!(s.studio.tools.pending.is_none());
        });
    }
}

#[gpui_kit::test]
fn failed_credential_save_cannot_become_anonymous_and_navigation_discards_editor(
    cx: &mut TestAppContext,
) {
    for small in [false, true] {
        let (win, app) = fixture(cx, small);
        cx.update_window(win, |_, w, cx| {
            open(&app, w, cx);
            app.update(cx, |s, cx| {
                let edit = s.studio.tools.profiles.editor.as_ref().unwrap();
                edit.secret
                    .update(cx, |v, cx| v.set_value("fixture-secret", w, cx));
            });
            if small {
                let save = w.find("profile-save").bounds();
                let cancel = w.find("profile-cancel").bounds();
                assert!(save.left() > cancel.right() && save.right() <= px(440.));
                app.update(cx, |s, cx| s.page(Page::Chat, w, cx));
            } else {
                // Test builds always reject vault calls before reaching the OS.
                w.click("profile-save", cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let s = app.read(cx);
            let state = &s.studio.tools.profiles;
            assert!(state.editor.is_none() && !state.saving && state.selected.is_none());
            assert!(profile::list(s.local.as_ref().unwrap()).unwrap().is_empty());
            if !small {
                assert!(s.notice.contains("系统凭据") && !s.notice.contains("fixture-secret"));
            }
        });
    }
}

#[gpui_kit::test]
fn continuing_a_stored_stdio_connection_does_not_start_it_or_share_an_approval(
    cx: &mut TestAppContext,
) {
    use std::fs;
    let dir = crate::execution::fixture_project();
    let program = dir
        .path()
        .join(format!("no-autostart{}", std::env::consts::EXE_SUFFIX));
    fs::write(&program, "#!/bin/sh\ntouch unexpected\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let agent = profile::Profile::new(
        "agent",
        profile::Target::Program {
            agent: true,
            program: program.clone(),
            root: dir.path().to_owned(),
            args: r#"["acp"]"#.into(),
        },
        false,
        "",
        "",
    )
    .unwrap();
    let entry = profile::Profile::new(
        "fixture",
        profile::Target::Program {
            agent: false,
            program,
            root: dir.path().to_owned(),
            args: "[]".into(),
        },
        false,
        "",
        "",
    )
    .unwrap();
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.activate_window();
        app.update(cx, |s, cx| {
            profile::change(s.local.as_ref().unwrap(), &agent, false).unwrap();
            profile::change(s.local.as_ref().unwrap(), &entry, false).unwrap();
            s.page(Page::Resources, w, cx);
            s.open_tool_mode(Mode::List, w, cx);
            cx.notify();
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        for (tab, expected) in [(2usize, &agent), (1usize, &entry)] {
            click(w, cx, ("tool-mode", tab));
            assert!(w.try_find(("profile-select", 1usize)).is_none());
            click(w, cx, ("profile-select", 0usize));
            let t = &app.read(cx).studio.tools;
            assert!(t.profiles.selected.as_ref() == Some(expected));
            assert_eq!(t.mode, expected.mode());
            assert!(t.pending.is_none() && t.conversation.is_none());
            if expected.mode() == Mode::Agent {
                assert!(app.read(cx).dedicated_agent());
                t.agent
                    .task
                    .clone()
                    .update(cx, |v, cx| v.set_value("未发送的追问", w, cx));
                w.render_frame(cx);
                w.click("resources", cx);
                w.render_frame(cx);
                assert!(!app.read(cx).dedicated_agent());
                assert_eq!(
                    app.read(cx).studio.tools.agent.task.read(cx).value(),
                    "未发送的追问"
                );
            }
        }
        for action in ["deny", "reset", "navigate"] {
            w.render_frame(cx);
            w.click("tool-conversation", cx);
            w.render_frame(cx);
            assert!(app.read(cx).studio.tools.conversation.is_some());
            assert!(app.read(cx).studio.runtime.running().is_empty());
            match action {
                "deny" => {
                    w.click("prepare-process", cx);
                    w.render_frame(cx);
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
                    assert_eq!(w.find("confirm-process").disabled(), Some(true));
                    w.click("deny-process", cx);
                }
                "reset" => {
                    w.click("profile-reset", cx);
                    w.render_frame(cx);
                    w.click(("profile-select", 0usize), cx);
                }
                _ => {
                    app.update(cx, |s, cx| s.page(Page::Tasks, w, cx));
                }
            }
            let t = &app.read(cx).studio.tools;
            assert!(t.conversation.is_none() && t.pending.is_none());
            let s = app.read(cx);
            assert!(s.studio.runtime.running().is_empty());
            assert!(s.local.as_ref().unwrap().jobs(false, 8).unwrap().is_empty());
            assert!(!dir.path().join("unexpected").exists());
        }
    })
    .unwrap();
}
