//! An extension can only propose a manifest entry. Network access starts
//! after a second, current desktop click and the stage is rolled back if
//! the selected connection or page changes before publication.
use super::*;
use catalog::download::{self, Proposal, Transfer};
use std::time::{Duration, Instant};
use uuid::Uuid;

impl Workspace {
    pub(crate) fn propose_weight(
        &mut self,
        owner: Option<u64>,
        id: &str,
        remove: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.can_switch_voice() || !self.voice_owner(owner) {
            return Err("请先结束当前转写、授权或模型操作。".into());
        }
        let model = download::manifest(id).ok_or("未找到支持的本机模型。")?;
        let registered = if id == catalog::speaker::ID {
            self.studio.voice.speaker_path().is_some()
        } else {
            self.studio.voice.entries().any(|key| key == id)
        };
        if registered != remove {
            return Err("模型登记已改变，请刷新后重试。".into());
        }
        self.studio.voice.proposal = Some(Proposal {
            token: Uuid::new_v4(),
            created: Instant::now(),
            owner,
            model,
            remove,
        });
        if !remove {
            self.host.meetings.failed_install = None;
        }
        self.notice = "请在桌面会议页核对本次模型操作，5 分钟内有效。".into();
        if owner.is_none() {
            self.refresh_voice_state()
        }
        cx.notify();
        Ok(())
    }
    pub(crate) fn stop_weight(
        &mut self,
        owner: Option<u64>,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let state = &mut self.studio.voice;
        if state
            .proposal
            .as_ref()
            .is_some_and(|p| (owner.is_none() || p.owner == owner) && p.model.id == id)
        {
            state.proposal = None;
            self.notice = "已取消模型操作。".into()
        } else if state
            .transfer
            .as_ref()
            .is_some_and(|t| (owner.is_none() || t.owner == owner) && t.model.id == id)
        {
            state.cancel();
            self.notice = "正在停止下载并清理临时文件…".into()
        } else {
            return Err("本次模型操作已结束。".into());
        }
        if owner.is_none() {
            self.refresh_voice_state()
        }
        cx.notify();
        Ok(())
    }
    pub(crate) fn poll_weight(&mut self, cx: &mut Context<Self>) {
        if self.studio.voice.proposal.as_ref().is_some_and(|p| {
            p.created.elapsed() > Duration::from_secs(300) || !self.voice_owner(p.owner)
        }) {
            self.studio.voice.proposal = None;
            self.notice = "模型申请已失效，未执行操作。".into();
            self.refresh_voice_state();
            cx.notify();
        }
        let Some(t) = self.studio.voice.transfer.as_ref() else {
            return;
        };
        if !self.voice_owner(t.owner) {
            self.studio.voice.cancel();
            return;
        }
        let Some(t) = self.studio.voice.transfer.as_mut() else {
            return;
        };
        let progress = t.percent();
        if progress != t.shown {
            t.shown = progress;
            self.refresh_voice_state();
            cx.notify()
        }
    }
    fn confirm_weight(&mut self, token: Uuid, cx: &mut Context<Self>) {
        if self.page != Page::Meetings
            || self
                .studio
                .voice
                .proposal
                .as_ref()
                .is_none_or(|p| p.token != token)
        {
            return;
        }
        let proposal = self.studio.voice.proposal.take().unwrap();
        if !self.can_switch_voice()
            || !self.voice_owner(proposal.owner)
            || proposal.created.elapsed() > Duration::from_secs(300)
        {
            self.notice = "申请已失效，请重新核对连接和模型。".into();
            self.refresh_voice_state();
            cx.notify();
            return;
        }
        let model = proposal.model;
        let id = model.id;
        if proposal.remove {
            if let Err(e) = self.select_voice(model.id, true, cx) {
                self.notice = e;
            }
            self.refresh_voice_state();
            cx.notify();
            return;
        }
        let Some(db) = &self.local else { return };
        let db = match db.meeting_worker() {
            Ok(v) => v,
            Err(e) => {
                self.notice = e;
                self.refresh_voice_state();
                cx.notify();
                return;
            }
        };
        let view = self.studio.meeting_context;
        let stop = Arc::new(AtomicBool::new(false));
        let bytes = Arc::default();
        self.studio.voice.checking = Some(stop.clone());
        self.studio.voice.transfer = Some(Transfer {
            owner: proposal.owner,
            model: model.clone(),
            bytes: Arc::clone(&bytes),
            shown: 0,
        });
        self.notice.clear();
        self.refresh_voice_state();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let flag = stop.clone();
            let result = cx
                .background_executor()
                .spawn(async move { model.fetch(&db, &flag, &bytes) })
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
                s.studio.voice.transfer = None;
                s.notice = if stop.load(Ordering::Acquire)
                    || s.page != Page::Meetings
                    || s.studio.meeting_context != view
                    || !s.voice_owner(proposal.owner)
                    || !s.can_switch_voice()
                {
                    "已停止本次安装，未更改模型设置。".into()
                } else {
                    match result.and_then(|file| {
                        file.save(
                            s.local.as_ref().ok_or("本机资料库不可用")?,
                            &mut s.studio.voice,
                        )
                    }) {
                        Ok(()) if id == catalog::speaker::ID => {
                            "3D-Speaker 已校验并登记。使用会议音频仍需另行确认。".into()
                        }
                        Ok(()) => {
                            format!("{id} 已校验并登记。当前模型保持不变，可在列表中切换。")
                        }
                        Err(e) => {
                            s.host.meetings.failed_install = proposal.owner.map(|peer| (peer, id));
                            e
                        }
                    }
                };
                s.refresh_voice_state();
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn install_controls(&self, cx: &Context<Self>) -> Div {
        let state = &self.studio.voice;
        if let Some(p) = &state.proposal {
            let token = p.token;
            let model = &p.model;
            let id = model.id;
            let name = if id == catalog::speaker::ID {
                "3D-Speaker · 实验"
            } else {
                id
            };
            let detail = if p.remove {
                format!("移除 {name} 登记？原始文件保留，不会删除本机数据。")
            } else {
                let host = if id == catalog::speaker::ID {
                    "GitHub"
                } else {
                    "Hugging Face"
                };
                format!(
                    "下载并登记 {name}（{:.0} MiB）？当前模型保持不变。仅联系 {host} 及其文件分发服务，不发送会议内容或凭据。文件保存在本机 SpeechModels 目录。已有同名文件仅校验，不覆盖。\nSHA-256 {}",
                    model.size as f64 / 1048576.,
                    model.digest
                )
            };
            return v_flex().gap_2().child(muted(detail, cx)).child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("voice-install-cancel")
                            .small()
                            .label("取消")
                            .on_click(cx.listener(move |s, _, _, cx| {
                                let _ = s.stop_weight(None, id, cx);
                            })),
                    )
                    .child(
                        Button::new("voice-install-confirm")
                            .small()
                            .label(if p.remove {
                                "确认移除登记"
                            } else {
                                "确认下载并登记"
                            })
                            .on_click(cx.listener(move |s, _, _, cx| s.confirm_weight(token, cx))),
                    ),
            );
        }
        if let Some(t) = &state.transfer {
            return div().child(muted(
                format!(
                    "{} · {}% · {:.1} / {:.1} MiB",
                    t.model.id,
                    t.percent(),
                    t.received() as f64 / 1048576.,
                    t.model.size as f64 / 1048576.
                ),
                cx,
            ));
        }
        h_flex().gap_2().flex_wrap().children(
            ["small", "medium", "large-v3-turbo"]
                .into_iter()
                .enumerate()
                .filter(|(_, id)| !state.entries().any(|v| v == *id))
                .map(|(i, id)| {
                    Button::new(("voice-download", i))
                        .small()
                        .ghost()
                        .label(format!("下载 {id}"))
                        .disabled(!self.can_switch_voice())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Err(e) = s.propose_weight(None, id, false, cx) {
                                s.notice = e;
                                cx.notify()
                            }
                        }))
                }),
        )
    }
}
