//! Model files remain where the user put them. Only the validated local
//! reference is remembered. Selecting one grants no panel permission.
use super::*;
mod install;
mod recording;
use crate::transcription::catalog;
use std::sync::atomic::{AtomicBool, Ordering};

impl Workspace {
    pub(crate) fn can_switch_voice(&self) -> bool {
        !self.studio.quitting
            && !self.studio.migration.busy()
            && !self.studio.runtime.busy(Service::Meeting)
            && !self.review_busy()
            && !self.host.meetings.busy()
            && !self.host.meetings.granted()
            && !self.studio.voice.busy()
            && self.studio.voice.proposal.is_none()
            && self.local.is_some()
    }

    pub(crate) fn select_voice(
        &mut self,
        id: &str,
        remove: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.can_switch_voice() {
            return Err("请先结束语音授权和正在运行的会议操作。".into());
        }
        let remove_selected = remove
            && self.studio.speech_model().is_some_and(|path| {
                catalog::id(path) == Some(id) && self.studio.voice.registered(path)
            });
        self.studio.voice.select(
            self.local.as_ref().ok_or("请先打开本机数据目录。")?,
            id,
            remove,
        )?;
        self.studio.weight_error = None;
        if !remove || remove_selected {
            self.studio
                .replace_speech_model(self.studio.voice.selected());
        }
        self.notice = if remove {
            "已移除本机登记。原权重文件未更改。".into()
        } else {
            format!("当前转写模型 · {id}")
        };
        self.refresh_voice_state();
        cx.notify();
        Ok(())
    }

    pub(crate) fn register_voice(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Meetings || !self.can_switch_voice() {
            return;
        }
        let Some(path) = self.studio.speech_model().cloned() else {
            return;
        };
        self.validate_weight(path, false, None, cx);
    }

    #[cfg(test)]
    pub(crate) fn register_speaker_for_test(
        &mut self,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.validate_weight(path, true, None, cx)
    }

    fn pick_speaker(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Meetings || !self.can_switch_voice() {
            return;
        }
        let view = self.studio.meeting_context;
        let registration = self.studio.voice.speaker_path();
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择并登记 3D-Speaker 权重".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = selection.await;
            let _ = this.update(cx, |s, cx| {
                if s.page != Page::Meetings
                    || !s.can_switch_voice()
                    || s.studio.meeting_context != view
                    || s.studio.voice.speaker_path() != registration
                {
                    return;
                }
                match result {
                    Ok(Ok(Some(mut files))) if files.len() == 1 => {
                        s.validate_weight(files.remove(0), true, None, cx)
                    }
                    Ok(Ok(_)) => {}
                    _ => {
                        s.notice = "无法打开文件选择器。".into();
                        cx.notify()
                    }
                }
            });
        })
        .detach();
    }

    fn validate_weight(
        &mut self,
        path: std::path::PathBuf,
        speaker: bool,
        recording: Option<uuid::Uuid>,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Meetings || !self.can_switch_voice() {
            return;
        }
        self.studio.weight_error = None;
        let view = self.studio.meeting_context;
        let stop = Arc::<AtomicBool>::default();
        self.studio.voice.checking = Some(stop.clone());
        self.notice.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let signal = stop.clone();
            let selected = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    if speaker {
                        catalog::speaker::verify(&selected, &signal)
                    } else {
                        catalog::verify(&selected, &signal)
                    }
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if !s
                    .studio
                    .voice
                    .checking
                    .as_ref()
                    .is_some_and(|v| Arc::ptr_eq(v, &stop))
                {
                    return;
                }
                s.studio.voice.checking = None;
                if let Some(token) = recording {
                    s.recording_model_checked(
                        token,
                        path,
                        result.map(|_| ()),
                        stop.load(Ordering::Acquire),
                        cx,
                    );
                    return;
                }
                if stop.load(Ordering::Acquire)
                    || s.page != Page::Meetings
                    || s.studio.meeting_context != view
                    || !s.can_switch_voice()
                    || (!speaker && s.studio.speech_model() != Some(&path))
                {
                    cx.notify();
                    return;
                }
                let saved = result.and_then(|verified| {
                    s.studio
                        .voice
                        .enroll(s.local.as_ref().ok_or("本机资料库不可用")?, verified)
                });
                s.notice = match saved {
                    Ok(()) if speaker => {
                        if s.host
                            .meetings
                            .failed_install
                            .is_some_and(|(_, id)| id == catalog::speaker::ID)
                        {
                            s.host.meetings.failed_install = None;
                        }
                        "3D-Speaker 已通过 SHA-256 校验。仅登记本机路径，使用会议音频仍需确认。"
                            .into()
                    }
                    Ok(()) => "已通过 SHA-256 校验，后续启动将使用本机登记的权重。".into(),
                    Err(e) => e,
                };
                s.refresh_voice_state();
                cx.notify();
            });
        })
        .detach();
    }

    fn speaker_catalog(&self, cx: &Context<Self>) -> Div {
        let registered = self.studio.voice.speaker_path().is_some();
        let retry = self
            .studio
            .weight_error
            .as_ref()
            .is_some_and(|(id, _)| *id == catalog::speaker::ID);
        let enabled = self.can_switch_voice();
        v_flex().gap_2()
            .child(h_flex().gap_2().flex_wrap()
                .child(div().font_weight(FontWeight::MEDIUM).child("3D-Speaker · 实验"))
                .child(muted(if registered {"已登记"} else {"约 25 MiB"},cx))
                .when(!registered,|v|v.child(
                    Button::new("speaker-choose").small().ghost().label("选择本机文件并登记")
                        .disabled(!enabled)
                        .on_click(cx.listener(|s,_,_,cx|s.pick_speaker(cx)))
                ))
                .child(Button::new("speaker-install").small()
                    .label(if registered {"移除登记"} else if retry {"重试下载"} else {"下载模型"})
                    .disabled(!enabled)
                    .on_click(cx.listener(move |s,_,_,cx| {
                        if let Err(e) = s.propose_weight(None,catalog::speaker::ID,registered,cx){
                            s.notice=e;
                            cx.notify()
                        }
                    }))))
            .children(self.install_status(true, cx))
            .child(muted("可选择原版 speaker.onnx。仅供本机区分会议发言人，不能确认身份。使用前重新校验，移除登记会保留原文件。",cx))
    }

    pub(super) fn voice_catalog(&self, cx: &Context<Self>) -> Div {
        let current = self.studio.speech_model().and_then(|p| catalog::id(p));
        let selected = self.studio.voice.selected();
        let matched = selected.is_some() && selected.as_ref() == self.studio.speech_model();
        let busy = self.studio.voice.busy();
        let enabled = self.can_switch_voice();
        let mut row = h_flex().gap_2().flex_wrap().items_center().child(
            Button::new("voice-choose")
                .small()
                .ghost()
                .label("选择权重")
                .disabled(!enabled)
                .on_click(cx.listener(|s, _, _, cx| s.pick_file(true, cx))),
        );
        if busy
            && self.studio.voice.transfer.is_none()
            && !self
                .studio
                .recording_setup
                .as_ref()
                .is_some_and(|r| r.checking)
        {
            row = row.child(
                Button::new("voice-cancel")
                    .small()
                    .label("停止校验")
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.studio.voice.cancel();
                        cx.notify();
                    })),
            );
        } else if !busy
            && !matched
            && let Some(id) = current
        {
            row = row.child(
                Button::new("voice-register")
                    .small()
                    .label(format!("校验并登记 {id}"))
                    .disabled(!enabled)
                    .on_click(cx.listener(|s, _, _, cx| s.register_voice(cx))),
            );
        }
        let detail = if self.studio.voice.transfer.is_some() {
            "正在本机安装并核对模型，离开本页将停止。".into()
        } else if busy {
            "正在本机校验完整权重…".into()
        } else {
            format!(
                "当前选择 · {}。支持 small、medium 和 large-v3-turbo。登记仅保存本机路径，请保留原文件。",
                current.unwrap_or("未选择")
            )
        };
        box_view(cx)
            .child(heading("audio-lines", 0x17837c, "本机语音模型", detail, cx))
            .child(row)
            .when(
                self.studio.voice.proposal.is_none() && self.studio.voice.transfer.is_none(),
                |v| v.child(self.whisper_downloads(cx)),
            )
            .when(!self.recording_install_visible(), |v| {
                v.children(self.install_status(false, cx))
            })
            .children(self.studio.voice.entries().enumerate().map(|(i, name)| {
                let id = name.to_owned();
                let remove = id.clone();
                let active = matched && self.studio.voice.active() == Some(name);
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().child(id.clone()))
                    .child(
                        Button::new(("voice-select", i))
                            .small()
                            .label(if active { "使用中" } else { "切换" })
                            .disabled(!enabled || active)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Err(e) = s.select_voice(&id, false, cx) {
                                    s.notice = e;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new(("voice-remove", i))
                            .small()
                            .ghost()
                            .label("移除登记")
                            .tooltip("原权重文件会保留在本机。")
                            .disabled(!enabled)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Err(e) = s.propose_weight(None, &remove, true, cx) {
                                    s.notice = e;
                                    cx.notify();
                                }
                            })),
                    )
            }))
            .child(self.speaker_catalog(cx))
    }
}
