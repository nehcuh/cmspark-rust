use super::*;

impl Workspace {
    pub(super) fn windows_frame(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        // Keep the caption outside the scroll area, drawer and editor overlays.
        // GPUI maps its native Min/Max/Close regions to the corresponding
        // Windows hit tests. Close then follows the existing WM_CLOSE veto.
        let body = self.workspace_content(w, cx);
        let theme = cx.theme();
        #[cfg(feature = "native-runtime")]
        let close_hint = if self.host.keep_running && self.can_background() {
            if self.studio.menu.is_some() {
                "关闭后留在托盘，点击托盘图标可返回"
            } else {
                "关闭后继续运行，重新打开应用可返回"
            }
        } else {
            "关闭窗口会退出应用"
        };
        #[cfg(not(feature = "native-runtime"))]
        let close_hint = "关闭窗口会退出应用";
        let caption = component::TitleBar::new()
            .bg(theme.muted)
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(theme.secondary_foreground)
                    .child(img(self.cat.clone()).size(px(16.)))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("CMspark"))
                    .when(w.viewport_size().width >= px(680.), |row| {
                        row.child(
                            div()
                                .ml_2()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(close_hint),
                        )
                    }),
            )
            // Prevent the draggable strip behind this control from winning
            // the hit test. Use the same Quit action as Ctrl+Q.
            .child(
                h_flex()
                    .w(px(84.))
                    .mr(px(8.))
                    .flex_none()
                    .justify_center()
                    .occlude()
                    .child(
                        Button::new("window-quit")
                            .small()
                            .ghost()
                            .label("完全退出")
                            .accessibility_label("完全退出 CMspark")
                            .tooltip("完全退出 CMspark  Ctrl+Q")
                            .on_click(|_, w, cx| w.dispatch_action(Box::new(Quit), cx)),
                    ),
            );
        v_flex()
            .size_full()
            .child(caption)
            .child(div().relative().flex_1().min_h_0().w_full().child(body))
    }
}

#[cfg(all(test, feature = "native-runtime"))]
mod tests {
    use crate::{Mode, Page, Store, Workspace, ui::theme};
    use gpui_kit::{
        AnyWindowHandle, AppContext, Entity, TestAppContext, base::Root, px, size,
        test::TestWindowExt,
    };
    #[cfg(not(windows))]
    use gpui_kit::{Context, IntoElement, Render, Window};

    // Exercise the real Windows frame on non-Windows headless runners too.
    // Only the native Windows backend supplies the three caption hit tests.
    #[cfg(not(windows))]
    struct Preview(Entity<Workspace>);

    #[cfg(not(windows))]
    impl Render for Preview {
        fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.0.update(cx, |s, cx| s.windows_frame(w, cx))
        }
    }

    fn fixture(cx: &mut TestAppContext, width: f32) -> (AnyWindowHandle, Entity<Workspace>) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme(false, cx)
        });
        let mut workspace = None;
        let window = cx.open_window(size(px(width), px(460.)), |w, cx| {
            let app = cx.new(|cx| Workspace::new(Mode::Local(Box::new(Store::memory())), w, cx));
            workspace = Some(app.clone());
            #[cfg(not(windows))]
            let app = cx.new(|_| Preview(app));
            Root::new(app, w, cx)
        });
        cx.run_until_parked();
        (window.into(), workspace.unwrap())
    }

    #[gpui_kit::test]
    fn caption_stays_outside_the_drawer_and_all_workspace_pages(cx: &mut TestAppContext) {
        let (window, app) = fixture(cx, 440.);
        cx.update_window(window, |_, w, cx| {
            for page in [Page::Chat, Page::Meetings, Page::Tasks, Page::Settings] {
                app.update(cx, |s, cx| {
                    s.page = page;
                    s.drawer = page == Page::Chat;
                    cx.notify()
                });
                w.render_frame(cx);
                assert!(w.find("title-bar").visible());
                assert!(w.find("window-quit").visible());
                #[cfg(windows)]
                for (id, right) in [
                    ("minimize", 85.),
                    ("maximize", 51.),
                    ("close", 17.),
                    ("window-quit", 152.),
                ] {
                    let hit = gpui_kit::point(w.viewport_size().width - px(right), px(17.));
                    let button = w.find(id);
                    assert!(
                        button.visible() && button.bounds().contains(&hit),
                        "{id} {:?}",
                        button.bounds()
                    );
                }
            }
        })
        .unwrap();
    }

    #[cfg(not(feature = "snapshot"))]
    #[gpui_kit::test]
    fn closing_to_background_preserves_the_draft_and_quit_still_checks_for_busy_work(
        cx: &mut TestAppContext,
    ) {
        let private = crate::store::private_test_dir();
        let (window, app) = fixture(cx, 1110.);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(Store::open(private.path()).unwrap());
                s.start_control();
                assert!(s.can_background() && s.host.keep_running);
                s.studio.quick.draft = "未发出的草稿".into();
                s.host.book.busy = true;
                s.notice.clear();
                assert!(!s.request_window_close(w, cx));
                assert!(s.notice.is_empty() && !s.studio.quitting);
                assert_eq!(s.studio.quick.draft, "未发出的草稿");
                s.toggle_background(cx);
                assert!(!s.host.keep_running);
                assert!(!s.request_window_close(w, cx));
                assert!(s.notice.contains("正在更新本机密钥"));
                assert!(!s.studio.quitting);
                s.host.book.busy = false;
                s.host.close();
                s.local.take();
            })
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn explicit_quit_uses_the_workspace_veto_even_with_background_enabled(cx: &mut TestAppContext) {
        let (window, app) = fixture(cx, 1110.);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.host.keep_running = true;
                s.host.book.busy = true;
                s.studio.quick.draft = "未发出的草稿".into();
                cx.notify()
            });
            w.render_frame(cx);
            w.click("window-quit", cx);
        })
        .unwrap();
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            assert!(s.notice.contains("正在更新本机密钥"));
            assert!(!s.studio.quitting);
            assert_eq!(s.studio.quick.draft, "未发出的草稿");
        });
    }
}
