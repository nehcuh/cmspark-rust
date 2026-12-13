//! Model files remain where the user put them. Only the validated local
//! reference is remembered. Selecting one grants no panel permission.
use super::*;
mod install;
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
                .spawn(async move { catalog::verify(&selected, &signal) })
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
                if stop.load(Ordering::Acquire)
                    || s.page != Page::Meetings
                    || s.studio.meeting_context != view
                    || !s.can_switch_voice()
                    || s.studio.speech_model() != Some(&path)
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
                    Ok(()) => "已通过 SHA-256 校验，后续启动将使用本机登记的权重。".into(),
                    Err(e) => e,
                };
                s.refresh_voice_state();
                cx.notify();
            });
        })
        .detach();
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
        if busy {
            row = row.child(
                Button::new("voice-cancel")
                    .small()
                    .label(if self.studio.voice.transfer.is_some() {
                        "停止下载"
                    } else {
                        "停止校验"
                    })
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.studio.voice.cancel();
                        cx.notify();
                    })),
            );
        } else if !matched && let Some(id) = current {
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
            .child(self.install_controls(cx))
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
    }
}
