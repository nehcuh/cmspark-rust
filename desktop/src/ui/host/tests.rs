//! The visible controls must match the paired host's actual capabilities.
use crate::{Page, host::wire, inference::Provider, store::private_test_dir, tests::fixture};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

#[gpui_kit::test]
fn browser_permissions_show_before_pairing_and_turn_off_for_remote_models(cx: &mut TestAppContext) {
    let (window, app) = fixture(cx, false);
    let root = private_test_dir();
    let (server, _socket, peer, _rx) = wire::fixture::paired(root.path(), false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| s.page(Page::Settings, w, cx));
        w.render_frame(cx);
        w.click("pair-settings", cx);
        w.render_frame(cx);
        assert_eq!(w.find("host-tools").disabled(), Some(true));
        assert!(w.find("host-pair").bounds().top() < w.find("host-tools").bounds().top());
        assert!(w.find("host-advanced").visible());
        app.update(cx, |s, cx| {
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.chosen = "local-test".into();
            cx.notify();
        });
        w.render_frame(cx);
        assert_eq!(w.find("host-tools").label(), Some("启用逐次确认"));
        assert!(w.find("host-advanced").visible());
        assert_eq!(w.find("host-change-extension").label(), Some("配对新扩展"));
        assert!(w.try_find("host-rotate").is_none());
        w.click("host-advanced", cx);
        w.render_frame(cx);
        assert!(w.find("host-rotate").visible());
        assert!(w.find("host-copy").visible());
        w.click("host-advanced", cx);
        w.render_frame(cx);
        assert!(w.find("host-tools").bounds().top() < w.find("host-digest").bounds().top());
        assert!(w.try_find(("host-app", 0usize)).is_none());
        w.click("host-tools", cx);
        w.render_frame(cx);
        assert!(app.read(cx).host.tools);
        #[cfg(target_os = "macos")]
        {
            let picker = ("host-app", 3usize);
            assert!(w.find(picker).visible());
            assert!(w.find(picker).bounds().top() < w.find("host-digest").bounds().top());
            w.click(picker, cx);
            w.render_frame(cx);
            assert_eq!(w.find(picker).label(), Some("计算器 · 可申请"));
            let apps = &app.read(cx).host.apps;
            assert!(apps.allowed(crate::desktop::Target::Calculator));
            assert!(apps.owner().is_none());
            assert!(w.try_find("apps-approve").is_none());
            w.click(picker, cx);
            w.render_frame(cx);
            assert!(
                !app.read(cx)
                    .host
                    .apps
                    .selected(crate::desktop::Target::Calculator)
            );
        }
        #[cfg(not(target_os = "macos"))]
        assert!(w.try_find(("host-app", 0usize)).is_none());
        app.update(cx, |s, cx| s.apply_test_provider(Provider::OpenAi, w, cx));
        w.render_frame(cx);
        assert!(!app.read(cx).host.tools);
        assert_eq!(w.find("host-tools").disabled(), Some(true));
        assert!(w.try_find(("host-app", 0usize)).is_none());
    })
    .unwrap();
}
