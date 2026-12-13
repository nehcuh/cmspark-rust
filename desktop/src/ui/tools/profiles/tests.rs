use crate::{
    Page, Workspace,
    execution::{Mode, profile},
    tests::fixture,
};
use gpui_kit::{
    App, AppContext, Entity, ScrollDelta, TestAppContext, Window, point, px, test::TestWindowExt,
};

fn open(app: &Entity<Workspace>, w: &mut Window, cx: &mut App) {
    app.update(cx, |s, cx| {
        s.page(Page::Resources, w, cx);
        let t = &mut s.studio.mac.tools;
        t.show = true;
        t.mode = Mode::List;
        t.http = true;
        t.endpoint
            .update(cx, |v, cx| v.set_value("https://sdk.test/mcp", w, cx));
        cx.notify();
    });
    w.render_frame(cx);
    if !w.find("profile-new").visible() {
        let delta = px(260.) - w.find("profile-new").bounds().top();
        w.scroll(
            ("tool-mode", 1usize),
            ScrollDelta::Pixels(point(px(0.), delta)),
            cx,
        );
        w.render_frame(cx);
    }
    w.click("profile-new", cx);
    w.render_frame(cx);
    app.update(cx, |s, cx| {
        let edit = s.studio.mac.tools.profiles.editor.as_ref().unwrap();
        assert!(edit.description.contains("https://sdk.test/mcp"));
        assert!(!edit.shared);
        edit.name.update(cx, |v, cx| v.set_value("calendar", w, cx));
        cx.notify();
    });
    w.render_frame(cx);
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
                .mac
                .tools
                .endpoint
                .update(cx, |v, cx| v.set_value("https://other.test/mcp", w, cx));
        });
        w.click(("profile-select", 0usize), cx);
        w.render_frame(cx);
        w.click("prepare-process", cx);
        w.render_frame(cx);
        let t = &app.read(cx).studio.mac.tools;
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
            assert!(s.studio.mac.tools.pending.is_none());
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
                let edit = s.studio.mac.tools.profiles.editor.as_ref().unwrap();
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
            let state = &s.studio.mac.tools.profiles;
            assert!(state.editor.is_none() && !state.saving && state.selected.is_none());
            assert!(profile::list(s.local.as_ref().unwrap()).unwrap().is_empty());
            if !small {
                assert!(s.notice.contains("钥匙串") && !s.notice.contains("fixture-secret"));
            }
        });
    }
}
