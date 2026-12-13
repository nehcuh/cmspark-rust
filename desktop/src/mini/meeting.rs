//! The recorder and its authorization stay with Workspace, even if the palette closes.
use crate::{Event, Workspace, menu::Command};
use gpui_kit::{
    component::{
        ActiveTheme,
        button::{Button, ButtonVariants},
        h_flex, v_flex,
    },
    *,
};
struct Recorder {
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
}
pub(super) fn open(app: &mut Workspace, cx: &mut Context<Workspace>) {
    super::panel::open(
        app,
        cx,
        "CMspark · 会议记录",
        |s| &mut s.studio.mini_meeting,
        |workspace, focus, _| Recorder { workspace, focus },
    );
}
impl Render for Recorder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut area = v_flex()
            .size_full()
            .gap_3()
            .p_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus);
        #[cfg(target_os = "macos")]
        {
            area = area.on_action(|_: &crate::CloseWorkspace, w, _| w.remove_window());
        }
        if let Some(owner) = self.workspace.upgrade() {
            let (card, status, tx) = owner.update(cx, |s, cx| {
                #[cfg(target_os = "macos")]
                let card = s.capture_card(true, cx);
                #[cfg(not(target_os = "macos"))]
                let card = s.audio_card(true, cx);
                let status = match s.studio.runtime.recording() {
                    None => "录制文件保存在本机".into(),
                    Some(run) if run.stopping() => "正在结束并保存录制…".into(),
                    Some(run) => match run.ready {
                        Some(ready) => {
                            let seconds = ready.elapsed().as_secs();
                            format!(
                                "{:02}:{:02} · 关闭小窗后继续录制",
                                seconds / 60,
                                seconds % 60
                            )
                        }
                        None => "正在准备录制…".into(),
                    },
                };
                (card, status, s.tx.clone())
            });
            area = area
                .child(
                    v_flex()
                        .id("mini-meeting-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(card.flex_shrink_0()),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_shrink_0()
                        .child(
                            div()
                                .text_size(px(12.))
                                .flex_1()
                                .min_w_0()
                                .text_color(cx.theme().muted_foreground)
                                .child(status),
                        )
                        .child(
                            Button::new("mini-meeting-library")
                                .ghost()
                                .label("查看会议记录")
                                .on_click(cx.listener(move |_, _, w, cx| {
                                    let tx = tx.clone();
                                    cx.spawn(async move |_, _| {
                                        let _ = tx.send(Event::Menu(Command::Meetings)).await;
                                    })
                                    .detach();
                                    w.remove_window();
                                })),
                        ),
                );
        }
        area.id("mini-recorder")
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use crate::{Page, mini, store::jobs::Service};
    use gpui_kit::{AppContext, TestAppContext, px, size, test::TestWindowExt};
    #[gpui_kit::test]
    fn recorder_is_singleton_and_does_not_record_on_open(cx: &mut TestAppContext) {
        let (main, app) = crate::tests::fixture(cx, false);
        cx.update(|cx| app.update(cx, super::open));
        cx.run_until_parked();
        let h = app.read_with(cx, |s, _| s.studio.mini_meeting.unwrap());
        assert_ne!(main, h);
        h.update(cx, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find("record").visible());
            w.click(("capture-mode", 1usize), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                assert!(matches!(s.page, Page::Chat));
                assert!(matches!(
                    s.studio.mac.source,
                    crate::meeting::Source::Screen
                ));
                assert!(!s.studio.runtime.busy(Service::Meeting));
                s.mini_action(h, mini::Action::Hide, w, cx);
                assert!(s.studio.mini.is_none());
                super::open(s, cx);
            })
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(app.read_with(cx, |s, _| s.studio.mini_meeting), Some(h));
        h.update(cx, |_, w, _| w.remove_window()).unwrap();
        cx.run_until_parked();
        assert!(app.read_with(cx, |s, _| s.studio.mini_meeting.is_none()));
    }

    #[gpui_kit::test]
    fn recorder_shortcut_closes_only_the_child_and_new_open_uses_a_fresh_handle(
        cx: &mut TestAppContext,
    ) {
        let (main, app) = crate::tests::fixture(cx, false);
        cx.update(|cx| app.update(cx, super::open));
        cx.run_until_parked();
        let first = app.read_with(cx, |s, _| s.studio.mini_meeting.unwrap());
        cx.simulate_keystrokes(first, "cmd-w");
        cx.run_until_parked();
        assert!(!cx.windows().contains(&first));
        assert!(cx.windows().contains(&main));
        assert!(app.read_with(cx, |s, _| s.studio.mini_meeting.is_none()
            && !s.studio.quitting));
        cx.update(|cx| app.update(cx, super::open));
        cx.run_until_parked();
        let next = app.read_with(cx, |s, _| s.studio.mini_meeting.unwrap());
        assert_ne!(first, next);
        assert!(app.read_with(cx, |s, _| !s.studio.runtime.busy(Service::Meeting)));
    }

    #[gpui_kit::test]
    fn small_recorder_keeps_controls_and_shows_start_failure_without_opening_devices(
        cx: &mut TestAppContext,
    ) {
        let (_main, app) = crate::tests::fixture(cx, false);
        cx.update(|cx| {
            app.update(cx, |s, cx| {
                assert!(s.local.as_ref().unwrap().meeting_dir().is_err());
                s.notice = "不应出现在会议小窗的工作区消息".into();
                s.studio.live_captions = true;
                s.studio.choose_speech_model("fixture.bin".into());
                super::open(s, cx);
            })
        });
        cx.run_until_parked();
        let h = app.read_with(cx, |s, _| s.studio.mini_meeting.unwrap());
        cx.simulate_window_resize(h, size(px(390.), px(320.)));
        cx.run_until_parked();
        h.update(cx, |_, w, cx| {
            w.render_frame(cx);
            let record = w.find("record").bounds();
            let library = w.find("mini-meeting-library").bounds();
            assert!(record.top() >= px(0.) && record.bottom() <= library.top());
            assert!(library.right() <= px(390.) && library.bottom() <= px(320.));
            assert!(w.try_find("record-feedback").is_none());
            // A memory-only workspace rejects recording before creating a
            // file or opening the capture worker.
            w.click("record", cx);
        })
        .unwrap();
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            assert!(s.page == Page::Chat);
            assert!(!s.studio.runtime.busy(Service::Meeting));
            assert!(s.studio.runtime.media_status.contains("无法开始录制"));
        });
        h.update(cx, |_, w, cx| {
            w.render_frame(cx);
            let feedback = w.find("record-feedback");
            let footer = w.find("mini-meeting-library").bounds();
            assert!(
                feedback.visible() && feedback.bounds().bottom() <= footer.top(),
                "record feedback {:?}, footer {footer:?}",
                feedback.bounds()
            );
        })
        .unwrap();
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod portable_tests {
    use crate::{Page, store::jobs::Service};
    use gpui_kit::{TestAppContext, test::TestWindowExt};
    #[gpui_kit::test]
    fn mini_has_its_own_microphone_confirmation_and_no_implicit_recording(cx: &mut TestAppContext) {
        let (main, app) = crate::tests::fixture(cx, false);
        cx.update(|cx| app.update(cx, super::open));
        cx.run_until_parked();
        let h = app.read_with(cx, |s, _| s.studio.mini_meeting.unwrap());
        assert_ne!(main, h);
        assert!(app.read_with(cx, |s, _| s.page == Page::Chat
            && !s.studio.runtime.busy(Service::Meeting)));
        h.update(cx, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find("record-mic").visible());
            w.click("record-mic", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.pending_prompt().unwrap().1.contains("默认录音设备"));
        cx.simulate_prompt_answer("取消");
        cx.run_until_parked();
        assert!(app.read_with(cx, |s, _| s.studio.mic_prompt.is_none()
            && !s.studio.runtime.busy(Service::Meeting)));
        h.update(cx, |_, w, _| w.remove_window()).unwrap();
        cx.run_until_parked();
        assert_eq!(cx.windows(), vec![main]);
    }
}
