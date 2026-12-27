//! A recording can borrow a local model for one job. Neither selecting a file
//! nor installing an artifact changes the default recognizer or starts work.
use super::*;
use crate::studio::RecordingSetup;
use std::path::PathBuf;
use uuid::Uuid;

#[cfg(test)]
mod tests;

const RECOMMENDED: &str = "small";
const MISSING: &str = "原录音已移除、归档或无法读取。未开始转写，请检查原文件。";

impl Workspace {
    fn source_present(&self, source: &Job) -> bool {
        self.page == Page::Meetings
            && !self.studio.archived_meetings
            && source.can_transcribe()
            && self.studio.meetings.contains(source)
            && self.local.as_ref().is_some_and(|db| {
                db.job(source.id).as_ref() == Ok(source)
                    && db
                        .meeting_dir()
                        .and_then(|dir| source.existing(&dir))
                        .is_ok()
            })
    }

    pub(in crate::ui::studio) fn transcribe_recording(
        &mut self,
        source: &Job,
        cx: &mut Context<Self>,
    ) {
        if self.studio.voice.busy() || self.studio.voice.proposal.is_some() {
            return;
        }
        if !self.source_present(source) {
            self.notice = MISSING.into();
            cx.notify();
            return;
        }
        if let Some(model) = self.studio.speech_model()
            && catalog::id(model).is_some()
            && model.is_file()
        {
            self.run_task(Request::Transcribe(source.id, model.clone()), cx);
            return;
        }
        self.notice.clear();
        self.studio.recording_setup = Some(RecordingSetup {
            view: self.studio.meeting_context,
            token: Uuid::new_v4(),
            source: source.clone(),
            model: None,
            checking: false,
            issue: self
                .studio
                .speech_model()
                .map(|_| "找不到当前转写模型，请重新选择。".into()),
            download: None,
        });
        cx.notify();
    }

    pub(in crate::ui::studio) fn preparing_recording(&self, id: u64) -> bool {
        self.studio
            .recording_setup
            .as_ref()
            .is_some_and(|r| r.view == self.studio.meeting_context && r.source.id == id)
    }

    fn recording_current(&mut self, token: Uuid, cx: &mut Context<Self>) -> bool {
        let Some(r) = &self.studio.recording_setup else {
            return false;
        };
        if token != r.token || r.view != self.studio.meeting_context {
            return false;
        }
        if self.source_present(&r.source) {
            return true;
        }
        self.studio.recording_setup = None;
        self.notice = MISSING.into();
        cx.notify();
        false
    }

    fn choose_recording_file(&mut self, token: Uuid, cx: &mut Context<Self>) {
        if !self.can_switch_voice() || !self.recording_current(token, cx) {
            return;
        }
        let choice = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择本次转写使用的 Whisper 模型".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = choice.await;
            let _ = this.update(cx, |s, cx| {
                if !s.can_switch_voice() || !s.recording_current(token, cx) {
                    return;
                }
                let Some(r) = &mut s.studio.recording_setup else {
                    return;
                };
                match result {
                    Ok(Ok(Some(mut files))) if files.len() == 1 => {
                        r.checking = true;
                        r.issue = None;
                        r.download = None;
                        s.validate_weight(files.remove(0), false, Some(token), cx);
                    }
                    Ok(Ok(_)) => {}
                    _ => {
                        r.issue = Some("无法打开文件选择器，请重试。".into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn recording_model_checked(
        &mut self,
        token: Uuid,
        path: PathBuf,
        result: Result<()>,
        stopped: bool,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        if !self.recording_current(token, cx) {
            return;
        }
        let Some(r) = &mut self.studio.recording_setup else {
            return;
        };
        r.checking = false;
        if stopped {
            r.issue = Some("已停止校验，原录音已保留。".into());
        } else {
            match result {
                Ok(()) => r.model = Some(path),
                Err(e) => r.issue = Some(e),
            }
        }
    }

    fn download_for_recording(&mut self, token: Uuid, cx: &mut Context<Self>) {
        if !self.recording_current(token, cx) {
            return;
        }
        match self.propose_weight(None, RECOMMENDED, false, cx) {
            Ok(()) => {
                if let Some(r) = &mut self.studio.recording_setup {
                    r.issue = None;
                    r.download = self.studio.voice.proposal.as_ref().map(|p| p.token);
                }
                self.notice.clear();
            }
            Err(e) => self.notice = e,
        }
        cx.notify();
    }

    pub(super) fn recording_install_visible(&self) -> bool {
        let Some(r) = &self.studio.recording_setup else {
            return false;
        };
        let Some(token) = r.download else {
            return false;
        };
        let voice = &self.studio.voice;
        voice.proposal.as_ref().is_some_and(|p| p.token == token)
            || voice
                .transfer
                .as_ref()
                .is_some_and(|t| t.owner.is_none() && t.model.id == RECOMMENDED)
            || self
                .studio
                .weight_error
                .as_ref()
                .is_some_and(|(id, _)| *id == RECOMMENDED)
    }

    pub(super) fn recording_download_current(
        &mut self,
        download: Uuid,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(r) = &self.studio.recording_setup else {
            return true;
        };
        r.download != Some(download) || self.recording_current(r.token, cx)
    }

    pub(super) fn recording_download_completed(&mut self, download: Uuid, id: &str) -> bool {
        let Some(r) = &mut self.studio.recording_setup else {
            return false;
        };
        if r.download != Some(download) {
            return false;
        }
        r.download = None;
        r.model = self.studio.voice.model_path(id);
        r.model.is_some()
    }

    fn continue_recording(&mut self, token: Uuid, model: &PathBuf, cx: &mut Context<Self>) {
        if !self.can_switch_voice() || !self.recording_current(token, cx) {
            return;
        }
        let Some(r) = &mut self.studio.recording_setup else {
            return;
        };
        if r.model.as_ref() != Some(model) && !self.studio.voice.registered(model) {
            return;
        }
        if !model.is_file() {
            r.model = None;
            r.issue = Some("找不到模型文件，请重新选择。".into());
            cx.notify();
            return;
        }
        let id = r.source.id;
        self.run_task(Request::Transcribe(id, model.clone()), cx);
        if self
            .studio
            .runtime
            .running()
            .iter()
            .any(|j| j.kind == Kind::Transcribe && j.parent == Some(id))
        {
            self.studio.recording_setup = None;
        }
    }

    pub(in crate::ui::studio) fn recording_setup_view(&self, cx: &Context<Self>) -> Div {
        let Some(r) = &self.studio.recording_setup else {
            return div();
        };
        let token = r.token;
        let id = r.source.id;
        let enabled = self.can_switch_voice();
        let installing = self.recording_install_visible();
        let selected = r.model.as_deref().and_then(catalog::id);
        let detail = if r.checking {
            format!("正在校验录音 #{id} 的本机模型…")
        } else if let Some(name) = selected {
            format!("录音 #{id} · {name} 已就绪。仅本次使用，不上传录音。")
        } else {
            format!("录音 #{id} 需要本机 Whisper 模型。仅在本机转写，不上传录音。")
        };
        let mut card = v_flex()
            .gap_2()
            .p_3()
            .rounded(px(10.))
            .bg(cx.theme().muted)
            .child(div().text_size(px(13.)).child(detail))
            .when_some(r.issue.clone(), |v, e| v.child(muted(e, cx)));
        if r.checking {
            return card.child(
                h_flex().child(
                    Button::new("recording-check-stop")
                        .small()
                        .label("停止校验")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.studio.voice.cancel();
                            cx.notify();
                        })),
                ),
            );
        }
        if installing {
            card = card.children(self.install_status(false, cx));
            if self.studio.voice.proposal.is_some() || self.studio.voice.transfer.is_some() {
                return card;
            }
        }
        let voice = &self.studio.voice;
        let mut row = h_flex().flex_wrap().gap_2();
        if let Some(path) = r.model.clone() {
            row = row.child(
                Button::new("recording-continue")
                    .small()
                    .primary()
                    .disabled(!enabled)
                    .label("继续转写")
                    .on_click(
                        cx.listener(move |s, _, _, cx| s.continue_recording(token, &path, cx)),
                    ),
            );
        } else {
            for (index, name) in voice.entries().enumerate() {
                if let Some(path) = voice.model_path(name) {
                    row = row.child(
                        Button::new(("recording-registered", index))
                            .small()
                            .disabled(!enabled)
                            .label(format!("用 {name} 转写"))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.continue_recording(token, &path, cx)
                            })),
                    );
                }
            }
            if voice.model_path(RECOMMENDED).is_none() {
                row = row.child(
                    Button::new("recording-download")
                        .small()
                        .primary()
                        .disabled(!enabled)
                        .label("下载推荐模型")
                        .on_click(cx.listener(move |s, event, _, cx| {
                            s.download_for_recording(token, cx);
                            s.reveal_meeting_row(event);
                        })),
                );
            }
        }
        card.child(row
            .child(Button::new("recording-existing").small().disabled(!enabled)
                .label(if r.model.is_some() {"重新选择"} else {"已有模型"})
                .on_click(cx.listener(move |s,_,_,cx| s.choose_recording_file(token,cx))))
            .child(Button::new("recording-later").small().ghost().label("稍后再说")
                .on_click(cx.listener(move |s,_,_,cx| {
                    if s.studio.recording_setup.as_ref().is_some_and(|r| r.token == token) {
                        s.studio.recording_setup = None;
                        cx.notify();
                    }
                }))))
            .when(selected.is_none(), |v| v.child(muted("推荐 small（约 465 MiB）。已有模型支持原版 ggml-small.bin、ggml-medium.bin 和 ggml-large-v3-turbo.bin。",cx)))
            .when(!enabled, |v| v.child(muted("请先结束当前转写、语音授权或模型操作。",cx)))
    }
}
