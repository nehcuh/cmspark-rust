use super::*;
use crate::{
    inference::Provider,
    meeting::{Preview, Purpose},
    runtime::LANGUAGES,
};
use std::time::Instant;

impl Workspace {
    #[cfg(target_os = "macos")]
    pub(super) fn recording_blocker(&self) -> Option<&'static str> {
        if self.local.is_none() || self.studio.quitting {
            Some("工作区已关闭。")
        } else if self.host.meetings.busy() {
            Some("请先结束扩展会议转写，或在主窗口撤销本次授权。")
        } else if self.review_busy() {
            Some("正在回听或校阅会议，请先停止或等待完成。")
        } else if self.studio.migration.busy() {
            Some("正在导入旧数据，请等待导入完成。")
        } else {
            None
        }
    }

    pub(super) fn start_recording(&mut self, source: Source, w: &Window, cx: &mut Context<Self>) {
        if self.studio.runtime.busy(Service::Meeting) {
            return;
        }
        #[cfg(target_os = "macos")]
        {
            let recorder = self.studio.mini_meeting == Some(w.window_handle());
            let main = self.page == Page::Meetings && crate::studio::is_main_window(w, cx);
            if !w.is_visible() || !(main || recorder) || self.recording_blocker().is_some() {
                return;
            }
            // Both windows share the selected device. A button rendered in the
            // previous frame must never start the wrong microphone or screen.
            if source != self.studio.mac.source {
                self.studio.runtime.media_status = "录制方式已变化，请核对后再开始。".into();
                cx.notify();
                return;
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            if !self.recording_surface(w) || !self.audio_available() {
                return;
            }
        }
        self.studio.caption_prompt = None;
        self.studio.caption_languages = false;
        let live = self
            .studio
            .speech_model()
            .cloned()
            .filter(|_| self.studio.live_captions)
            .map(crate::meeting::Live::new);
        let (request, preview) = live.unzip();
        self.studio.captions = preview;
        self.run_task(Request::Record(source, request), cx);
        if self.studio.runtime.recording().is_none() {
            self.studio.captions = None;
            #[cfg(target_os = "macos")]
            {
                // Never mirror unrelated workspace notices into a floating panel.
                self.studio.runtime.media_status =
                    "无法开始录制，请在主窗口核对会议设置和本机存储。".into();
                cx.notify();
            }
        }
    }

    pub(super) fn caption_panel(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let rt = &self.studio.runtime;
        let busy = rt.busy(Service::Meeting);
        #[cfg(not(target_os = "macos"))]
        let busy = busy || self.studio.mic_prompt.is_some() || self.review_busy();
        v_flex().gap_2()
            .when(self.studio.speech_model().is_some(), |v| {
                v.child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("auto-transcribe")
                                .small()
                                .ghost()
                                .icon(icon(if self.studio.auto_transcribe {
                                    "square-check"
                                } else {
                                    "square"
                                }))
                                .label("录制或导入后自动转写")
                                .disabled(busy)
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.studio.auto_transcribe = !s.studio.auto_transcribe;
                                    cx.notify()
                                })),
                        )
                        .flex_wrap()
                        .child(
                            Button::new("live-captions")
                                .small()
                                .ghost()
                                .icon(icon(if self.studio.live_captions {
                                    "square-check"
                                } else {
                                    "square"
                                }))
                                .label("录制时显示字幕")
                                .tooltip("每隔几秒在本机识别。停止后会从录制文件重新转写，保存完整记录。")
                                .disabled(busy)
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.studio.live_captions = !s.studio.live_captions;
                                    cx.notify()
                                })),
                        )
                        .child(muted("仅本次运行", cx)),
                )
            })
            .when(self.studio.live_captions && !busy, |v| {
                #[cfg(target_os = "macos")]
                let detail = "字幕仅在录制时预览。结束后会重新转写保存。麦克风不足一秒的短时断流会补入静音。";
                #[cfg(not(target_os = "macos"))]
                let detail = "字幕仅在录制时预览，正常结束后使用本机模型重新转写。录音设备断开时会停止录音。";
                v.child(muted(detail, cx))
            })
            .when_some(
                self.studio.captions.as_ref().filter(|_| {
                    rt.recording().is_some_and(|r| r.ready.is_some() && !r.stopping())
                }),
                |v, captions| {
                    let display = captions.display();
                    v.child(
                        v_flex()
                            .bg(t.muted)
                            .rounded(px(12.))
                            .p_3()
                            .gap_2()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(icon("audio-lines").size(px(15.)).text_color(t.primary))
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child("本机字幕"))
                                    .child(muted(display.status, cx).flex_1()),
                            )
                            .when(display.incomplete, |v| {
                                v.child(muted("曾出现音频间断或字幕延迟，请在录制后核对原始文件和完整转写。", cx))
                            })
                            .children(display.lines.into_iter().map(|line| {
                                v_flex().gap_1().child(div().text_size(px(14.)).child(line))
                            }))
                            .when(self.page == Page::Meetings, |d| d.child(self.caption_controls(captions,cx))),
                    )
                },
            )
    }

    fn live_recording(&self) -> Option<u64> {
        if self.studio.quitting || self.page != Page::Meetings {
            return None;
        }
        self.studio
            .runtime
            .recording()
            .filter(|r| r.ready.is_some() && !r.stopping())
            .map(|r| r.id)
    }

    pub(crate) fn update_captions(&self) {
        let Some(captions) = &self.studio.captions else {
            return;
        };
        let receiver = self
            .live_recording()
            .and_then(|_| self.text_target(captions.translating()).ok());
        if let Some(m) = receiver {
            captions.assist_tick(Some(m.endpoint), &m.name, m.usage)
        } else {
            captions.assist_tick(None, "", false)
        }
    }

    fn request_assistant(&mut self, purpose: Purpose, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.live_recording() else {
            return;
        };
        let Some(source) = self.studio.captions.clone() else {
            return;
        };
        if self.studio.caption_prompt.is_some() || source.assistance().active {
            return;
        }
        let Some(title) = purpose.title() else { return };
        let translate = matches!(purpose, Purpose::Translate(_));
        let Ok(model) = self.text_target(translate) else {
            self.notice = "请在设置中选择本机模型。".into();
            cx.notify();
            return;
        };
        if model.endpoint.provider() != Provider::Local {
            self.notice = "实时字幕助手仅支持已配置的本机模型。".into();
            cx.notify();
            return;
        }
        let detail = format!(
            "会议 #{id} · {title}\n模型  {}\n地址  {}\n仅分批发送确认后新录制的完整字幕片段。不会发送音视频、之前的内容或其他资料。模型结果仅供预览。\n停止录制、离开会议页或关闭助手后停止发送。本机网关仍可能转发，已发送的文字不能撤回。",
            model.name,
            model.endpoint.base()
        );
        let ticket = uuid::Uuid::new_v4();
        self.studio.caption_prompt = Some(ticket);
        self.studio.caption_languages = false;
        let start = Instant::now();
        let answer = w.prompt(
            PromptLevel::Warning,
            "允许本次录制使用字幕助手？",
            Some(&detail),
            &[
                PromptButton::cancel("取消"),
                PromptButton::new("仅限本次录制"),
            ],
            cx,
        );
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let confirmed = answer.await == Ok(1);
            let _ = this.update(cx, |s, cx| {
                if s.studio.caption_prompt != Some(ticket) {
                    return;
                }
                s.studio.caption_prompt = None;
                if !confirmed {
                    s.notice = "已取消，没有发送字幕。".into();
                } else if start.elapsed().as_secs() >= 90
                    || s.live_recording() != Some(id)
                    || !s.studio.captions.as_ref().is_some_and(|c| c.same(&source))
                    || !s.unchanged_text_target(&model, translate)
                    || !source.enable(purpose, model)
                {
                    s.notice = "确认已过期或当前录制、字幕、模型已变化，请重新核对。".into();
                } else {
                    s.notice.clear();
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn caption_controls(&self, captions: &Preview, cx: &Context<Self>) -> Div {
        let output = captions.assistance();
        let pending = self.studio.caption_prompt.is_some();
        let local = !self.chosen.is_empty()
            && self
                .active_endpoint()
                .is_ok_and(|e| e.provider() == Provider::Local);
        let mut area = v_flex()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(cx.theme().border);
        if !output.status.is_empty() {
            area = area.child(muted(output.status, cx));
        }
        if output.active {
            return area
                .children(
                    output
                        .results
                        .into_iter()
                        .map(|line| div().text_size(px(14.)).child(line)),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(muted("模型生成 · 仅本次预览", cx))
                        .child(
                            Button::new("captions-revoke")
                                .small()
                                .label("停止并清除助手")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(c) = &s.studio.captions {
                                        c.disable();
                                    }
                                    cx.notify();
                                })),
                        ),
                );
        }
        let translation = local || self.pinned_translation().is_ok_and(|m| m.is_some());
        if !translation {
            return area.child(muted(
                "配置本机文本模型后，可在录制期间翻译或提炼要点。",
                cx,
            ));
        }
        area.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("captions-translate")
                        .small()
                        .label("实时翻译")
                        .disabled(pending)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.studio.caption_languages = !s.studio.caption_languages;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("captions-highlights")
                        .small()
                        .label("提炼要点")
                        .disabled(!local || pending)
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.request_assistant(Purpose::Highlights, w, cx)
                        })),
                ),
        )
        .when(self.studio.caption_languages, |v| {
            v.child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(LANGUAGES.iter().enumerate().map(|(index, &lang)| {
                        Button::new(("live-language", index))
                            .small()
                            .ghost()
                            .label(lang)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.request_assistant(Purpose::Translate(index), w, cx)
                            }))
                    })),
            )
        })
    }
}

#[cfg(all(test, target_os = "macos"))]
mod recording_windows {
    use crate::{Page, meeting::Source, store::jobs::Service};
    use gpui_kit::{AppContext, TestAppContext, WindowVisibility, test::TestWindowExt};

    #[gpui_kit::test]
    fn stale_source_foreign_panel_and_hidden_main_cannot_start_recording(cx: &mut TestAppContext) {
        let (main, app) = crate::tests::fixture(cx, false);
        let panel = cx.add_empty_window().update(|w, _| w.window_handle());
        let token = uuid::Uuid::new_v4();
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                // With no file-backed store, even an accidental attempt must
                // fail before a worker can open the microphone or screen picker.
                assert!(s.local.as_ref().unwrap().meeting_dir().is_err());
                s.page(Page::Meetings, w, cx);
                s.studio.caption_prompt = Some(token);
                s.studio.mac.source = Source::Screen;
                s.start_recording(Source::Microphone, w, cx);
                assert_eq!(s.studio.caption_prompt, Some(token), "stale main mode");
                s.studio.mini_meeting = Some(panel);
            })
        })
        .unwrap();
        cx.update_window(panel, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.start_recording(Source::ScreenAndMic, w, cx);
                assert_eq!(s.studio.caption_prompt, Some(token), "stale Mini mode");
                s.studio.mini_meeting = None;
                s.start_recording(Source::Screen, w, cx);
                assert_eq!(s.studio.caption_prompt, Some(token), "unregistered panel");
            })
        })
        .unwrap();
        cx.simulate_window_visibility_change(main, WindowVisibility::Hidden);
        cx.run_until_parked();
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                assert!(!w.is_visible());
                s.start_recording(Source::Screen, w, cx);
                assert_eq!(s.studio.caption_prompt, Some(token), "hidden workspace");
                assert!(!s.studio.runtime.busy(Service::Meeting));
            })
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn review_blocks_recording_in_the_visible_card(cx: &mut TestAppContext) {
        let (main, app) = crate::tests::fixture(cx, false);
        let dir = crate::store::private_test_dir();
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(crate::Store::open(dir.path()).unwrap());
                s.page(Page::Meetings, w, cx);
                s.open_review(999, w, cx);
                assert!(s.review_busy());
            });
            w.render_frame(cx);
            assert_eq!(w.find("record").disabled(), Some(true));
            assert!(w.try_find("record-unavailable").is_some());
        })
        .unwrap();
        cx.run_until_parked();
    }
}
