//! Only a fresh, visible desktop action can open the default input. A
//! browser peer cannot answer this prompt or obtain a handle to the file.
use super::*;

impl Workspace {
    pub(crate) fn can_use_local_audio(&self) -> bool {
        self.page == Page::Meetings && self.audio_available()
    }
    pub(super) fn recording_surface(&self, w: &Window) -> bool {
        w.is_visible()
            && ((self.page == Page::Meetings && w.window_handle() == self.studio.main_handle)
                || self.studio.mini_meeting == Some(w.window_handle()))
    }
    pub(super) fn audio_available(&self) -> bool {
        self.local.is_some()
            && !self.studio.quitting
            && !self.review_busy()
            && !self.studio.runtime.busy(Service::Meeting)
            && !self.studio.migration.busy()
            && !self.host.meetings.busy()
            && self.studio.mic_prompt.is_none()
    }
    pub(super) fn ask_default_mic(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.audio_available() || !self.recording_surface(w) {
            return;
        }
        let settings = (
            self.studio.live_captions,
            self.studio.auto_transcribe,
            self.studio.speech_model().cloned(),
        );
        let local = match &settings {
            (true, _, Some(_)) => "本次将在本机显示实时字幕，停止后转写并保存。",
            (_, true, Some(_)) => "停止后将在本机转写并保存。",
            _ => "本次仅录音。",
        };
        let ticket = uuid::Uuid::new_v4();
        self.studio.mic_prompt = Some(ticket);
        let at = std::time::Instant::now();
        let answer=w.prompt(PromptLevel::Warning,
            "开始本次麦克风录音？",
            Some(&format!("请先取得所有参会者同意。将使用系统默认录音设备，最长 3 小时。录音以 WAV 保存在本机，切换页面仍会录制，可随时从顶部停止。{local}不会采集屏幕或自动发送录音。")),
            &[PromptButton::cancel("取消"),PromptButton::new("开始录音")],cx);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let approved = answer.await == Ok(1);
            let applied = crate::update_origin(&this, cx, |s, w, cx| {
                if s.studio.mic_prompt != Some(ticket) {
                    return;
                }
                s.studio.mic_prompt = None;
                if approved
                    && at.elapsed() < std::time::Duration::from_secs(90)
                    && s.recording_surface(w)
                    && s.audio_available()
                    && settings
                        == (
                            s.studio.live_captions,
                            s.studio.auto_transcribe,
                            s.studio.speech_model().cloned(),
                        )
                {
                    s.start_recording(Source::Microphone, w, cx);
                } else if approved {
                    s.notice = "会议状态已变化或授权过期，请重新确认录音。".into();
                }
                cx.notify();
            });
            // A closed sheet cannot authorize the next recording.
            if applied.is_err() {
                let _ = this.update(cx, |s, cx| {
                    if s.studio.mic_prompt == Some(ticket) {
                        s.studio.mic_prompt = None;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        Page, Store,
        store::{
            jobs::{Kind, Service},
            private_test_dir,
        },
        tests::fixture,
    };
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
    use std::{
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };

    #[gpui_kit::test]
    fn recording_requires_a_current_click_and_stops_from_another_page(cx: &mut TestAppContext) {
        let tmp = private_test_dir();
        let db = Store::open(tmp.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let (win, app) = fixture(cx, false);
        let (tx, rx) = async_channel::bounded(8);
        let ui_tx = cx
            .update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.local = Some(db);
                    s.page(Page::Meetings, w, cx);
                    s.studio.runtime.mic_retry = true;
                    std::mem::replace(&mut s.tx, tx)
                })
            })
            .unwrap();
        for mode in ["cancel", "leave", "model-change", "approve"] {
            cx.update_window(win, |_, w, cx| {
                assert!(app.read(cx).studio.meetings.is_empty());
                assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
                if mode == "model-change" {
                    app.update(cx, |s, _| {
                        s.studio.choose_speech_model("synthetic-selection".into())
                    });
                    w.render_frame(cx);
                    assert!(w.find("live-captions").visible());
                    w.click("live-captions", cx);
                    assert!(app.read(cx).studio.live_captions);
                    assert!(!app.read(cx).studio.auto_transcribe);
                }
                w.render_frame(cx);
                w.click("record-mic", cx);
            })
            .unwrap();
            cx.run_until_parked();
            assert!(cx.pending_prompt().unwrap().1.contains("默认录音设备"));
            if mode == "model-change" {
                assert!(cx.pending_prompt().unwrap().1.contains("实时字幕"));
                cx.update(|cx| {
                    app.update(cx, |s, _| {
                        s.studio.choose_speech_model("another-selection".into())
                    })
                });
            }
            if mode == "leave" {
                cx.update_window(win, |_, w, cx| {
                    app.update(cx, |s, cx| {
                        s.page(Page::Chat, w, cx);
                        s.page(Page::Meetings, w, cx);
                    });
                })
                .unwrap();
            }
            cx.simulate_prompt_answer(if mode == "cancel" {
                "取消"
            } else {
                "开始录音"
            });
            cx.run_until_parked();
            if mode == "model-change" {
                cx.update_window(win, |_, w, cx| {
                    assert!(app.read(cx).studio.captions.is_none());
                    w.render_frame(cx);
                    w.click("live-captions", cx);
                    assert!(!app.read(cx).studio.live_captions);
                })
                .unwrap();
            }
            assert_eq!(
                cx.update(|cx| app.read(cx).studio.runtime.mic_retry),
                mode != "approve"
            );
            assert_eq!(
                cx.update(|cx| app.read(cx).studio.runtime.busy(Service::Meeting)),
                mode == "approve"
            );
        }
        let wait = |finished: bool, cx: &mut TestAppContext| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                while let Ok(event) = rx.try_recv() {
                    ui_tx.try_send(event).unwrap();
                }
                cx.run_until_parked();
                if cx.update(|cx| {
                    let rt = &app.read(cx).studio.runtime;
                    if finished {
                        !rt.busy(Service::Meeting)
                    } else {
                        rt.recording().is_some_and(|r| r.ready.is_some())
                    }
                }) {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        wait(false, cx);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                assert!(!s.can_use_local_audio());
                s.page(Page::Chat, w, cx);
            });
            w.render_frame(cx);
            assert!(w.find("record-stop").visible());
            w.click("record-stop", cx);
        })
        .unwrap();
        wait(true, cx);
        let path = cx.update(|cx| {
            let rows = &app.read(cx).studio.meetings;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].kind, Kind::Microphone);
            assert!(rows[0].can_transcribe());
            rows[0].existing(&dir).unwrap()
        });
        let data = std::fs::read(&path).unwrap();
        assert_eq!(
            &data[..44],
            &crate::transcription::pcm_header_at(96_000, 48_000)
        );
        assert_eq!(data.len(), 96_044);
        assert!(
            data[44..]
                .as_chunks::<2>()
                .0
                .iter()
                .all(|frame| i16::from_le_bytes(*frame) == 4096)
        );
        let mut frames = 0;
        crate::transcription::decode(&path, &AtomicBool::new(false), |start, samples| {
            assert_eq!(start, frames);
            frames += samples.len();
            Ok(())
        })
        .unwrap();
        assert_eq!(frames, 16_000);
        for cancel in [true, false] {
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| s.page(Page::Meetings, w, cx));
                let id = app.read(cx).studio.meetings[0].id;
                w.render_frame(cx);
                w.click(("listen", id as usize), cx);
                assert!(app.read(cx).review_busy());
                assert!(!app.read(cx).can_use_local_audio());
                if cancel {
                    w.render_frame(cx);
                    w.click("stop-listening", cx);
                }
            })
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while cx.update(|cx| app.read(cx).review_busy()) {
                cx.run_until_parked();
                cx.executor().advance_clock(Duration::from_millis(125));
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            cx.update(|cx| {
                let s = app.read(cx);
                assert_eq!(
                    s.studio.runtime.media_status,
                    if cancel {
                        "已停止回听。"
                    } else {
                        "回听结束。"
                    }
                );
                assert!(s.can_use_local_audio());
                assert_eq!(s.studio.meetings.len(), 1);
            });
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            assert_eq!(std::fs::read(&path).unwrap(), data);
        }
    }
}
