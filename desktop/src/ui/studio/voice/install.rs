//! An extension can only propose a manifest entry. Network access starts
//! after a second, current desktop click and the stage is rolled back if
//! the selected connection or page changes before publication.
use super::*;
use catalog::download::{self, Proposal, Transfer};
use std::time::{Duration, Instant};
use uuid::Uuid;

const APPROVAL_LIFETIME: Duration = Duration::from_secs(300);
const REFRESH_INTERVAL: Duration = Duration::from_millis(150);

impl Workspace {
    // Remote requests already have the authenticated host ticker. Desktop
    // requests must also work before a browser has ever been paired.
    fn watch_local_transfer(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self
            .studio
            .voice
            .transfer
            .as_ref()
            .filter(|t| t.owner.is_none())
        else {
            return;
        };
        let bytes = t.bytes.clone();
        self.studio.weight_timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH_INTERVAL).await;
                if !this
                    .update(cx, |s, cx| {
                        if !s
                            .studio
                            .voice
                            .transfer
                            .as_ref()
                            .is_some_and(|t| Arc::ptr_eq(&t.bytes, &bytes))
                        {
                            return false;
                        }
                        s.poll_weight(cx);
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        }));
    }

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
        self.studio.weight_error = None;
        if let Some(r) = &mut self.studio.recording_setup {
            r.download = None;
        }
        let token = Uuid::new_v4();
        self.studio.voice.proposal = Some(Proposal {
            token,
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
            self.studio.weight_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(APPROVAL_LIFETIME).await;
                let _ = this.update(cx, |s, cx| {
                    if s.studio
                        .voice
                        .proposal
                        .as_ref()
                        .is_some_and(|p| p.token == token)
                    {
                        s.expire_weight(cx);
                    }
                });
            }));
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
            self.studio.weight_timer = None;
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
    fn expire_weight(&mut self, cx: &mut Context<Self>) {
        self.studio.voice.proposal = None;
        self.notice = "模型申请已失效，未执行操作。".into();
        self.refresh_voice_state();
        cx.notify();
    }

    pub(crate) fn poll_weight(&mut self, cx: &mut Context<Self>) {
        if self
            .studio
            .voice
            .proposal
            .as_ref()
            .is_some_and(|p| p.created.elapsed() >= APPROVAL_LIFETIME || !self.voice_owner(p.owner))
        {
            self.expire_weight(cx);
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
        self.studio.weight_timer = None;
        if !self.can_switch_voice()
            || !self.voice_owner(proposal.owner)
            || proposal.created.elapsed() >= APPROVAL_LIFETIME
        {
            self.notice = "申请已失效，请重新核对连接和模型。".into();
            self.refresh_voice_state();
            cx.notify();
            return;
        }
        if !self.recording_download_current(token, cx) {
            self.refresh_voice_state();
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
                self.studio.weight_error = Some((id, e.clone()));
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
        self.watch_local_transfer(cx);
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
                s.studio.weight_timer = None;
                if !s.recording_download_current(token, cx) {
                    s.refresh_voice_state();
                    return;
                }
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
                        Ok(()) if s.recording_download_completed(token, id) => {
                            format!("{id} 已就绪。请在原录音处点「继续转写」。")
                        }
                        Ok(()) => {
                            format!("{id} 已校验并登记。当前模型保持不变，可在列表中切换。")
                        }
                        Err(e) => {
                            s.host.meetings.failed_install = proposal.owner.map(|peer| (peer, id));
                            s.studio.weight_error = Some((id, e.clone()));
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
    pub(super) fn install_status(&self, speaker: bool, cx: &Context<Self>) -> Option<Div> {
        let state = &self.studio.voice;
        let belongs = |id: &str| (id == catalog::speaker::ID) == speaker;
        if let Some(p) = state.proposal.as_ref().filter(|p| belongs(p.model.id)) {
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
            return Some(
                v_flex().gap_2().child(muted(detail, cx)).child(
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
                                .on_click(
                                    cx.listener(move |s, _, _, cx| s.confirm_weight(token, cx)),
                                ),
                        ),
                ),
            );
        }
        if let Some(t) = state.transfer.as_ref().filter(|t| belongs(t.model.id)) {
            let id = t.model.id;
            let name = if speaker { "3D-Speaker" } else { id };
            let cancelling = state
                .checking
                .as_ref()
                .is_some_and(|stop| stop.load(Ordering::Acquire));
            let received = t.received();
            let progress = if cancelling {
                format!("{name} · 正在停止并清理临时文件…")
            } else if received == 0 {
                format!("{name} · 正在检查本机文件并准备下载…")
            } else if received >= t.model.size as u64 {
                format!("{name} · 下载完成，正在校验 SHA-256…")
            } else {
                format!(
                    "{name} · 下载中 {}% · {:.1} / {:.1} MiB",
                    100 * received / t.model.size as u64,
                    received as f64 / 1048576.,
                    t.model.size as f64 / 1048576.
                )
            };
            return Some(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(muted(progress, cx))
                    .child(
                        Button::new("voice-cancel")
                            .small()
                            .label("停止下载")
                            .disabled(cancelling)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                let _ = s.stop_weight(None, id, cx);
                            })),
                    ),
            );
        }
        let (id, message) = self
            .studio
            .weight_error
            .as_ref()
            .filter(|(id, _)| belongs(id))?;
        let name = if speaker { "3D-Speaker" } else { *id };
        let hint = if speaker {
            "用浏览器下载原文件，再点「选择本机文件并登记」。"
        } else {
            "用浏览器下载原文件，再点「选择权重」并校验登记。"
        };
        Some(
            div().child(
                v_flex()
                    .id("voice-install-error")
                    .gap_1()
                    .rounded(px(8.))
                    .px_3()
                    .py_2()
                    .bg(cx.theme().accent)
                    .text_size(px(13.))
                    .child(format!("{name} 未安装。{message}"))
                    .when_some(download::manifest(id), |v, model| {
                        v.child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    Button::new("voice-copy-source")
                                        .small()
                                        .label("复制官方下载链接")
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            s.notice = if crate::ui::clipboard::copy_text(
                                                model.source_url(),
                                                cx,
                                            ) {
                                                "已复制官方下载链接。请保留原文件名。"
                                            } else {
                                                crate::ui::clipboard::RETRY
                                            }
                                            .into();
                                            cx.notify();
                                        })),
                                )
                                .child(muted(hint, cx)),
                        )
                    }),
            ),
        )
    }

    pub(super) fn whisper_downloads(&self, cx: &Context<Self>) -> Div {
        let state = &self.studio.voice;
        h_flex().gap_2().flex_wrap().children(
            ["small", "medium", "large-v3-turbo"]
                .into_iter()
                .enumerate()
                .filter(|(_, id)| !state.entries().any(|v| v == *id))
                .map(|(i, id)| {
                    Button::new(("voice-download", i))
                        .small()
                        .ghost()
                        .label(
                            if self
                                .studio
                                .weight_error
                                .as_ref()
                                .is_some_and(|(key, _)| *key == id)
                            {
                                format!("重试下载 {id}")
                            } else {
                                format!("下载 {id}")
                            },
                        )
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

#[cfg(test)]
mod tests {
    use super::{APPROVAL_LIFETIME, Page, REFRESH_INTERVAL, Transfer, catalog, download};
    use crate::{store::Store, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    #[gpui_kit::test]
    fn local_approval_expires_without_browser_and_rejects_stale_clicks(cx: &mut TestAppContext) {
        let (_window, app) = fixture(cx, false);
        app.update(cx, |s, cx| {
            assert!(s.host.server.is_none());
            s.page = Page::Meetings;
            let id = "large-v3-turbo";
            s.propose_weight(None, id, false, cx).unwrap();
            let stale = s.studio.voice.proposal.as_ref().unwrap().token;
            s.stop_weight(None, id, cx).unwrap();
            s.propose_weight(None, id, false, cx).unwrap();
            s.confirm_weight(stale, cx);
            assert_ne!(s.studio.voice.proposal.as_ref().unwrap().token, stale);
            assert!(!s.studio.voice.busy());
        });
        cx.run_until_parked();
        cx.executor().advance_clock(APPROVAL_LIFETIME);
        cx.run_until_parked();
        app.update(cx, |s, _| {
            assert!(s.studio.voice.proposal.is_none());
            assert!(s.notice.contains("失效"));
            assert!(!s.studio.voice.busy());
        });
    }

    #[gpui_kit::test]
    fn local_transfer_refreshes_and_can_stop_without_browser(cx: &mut TestAppContext) {
        let (window, app) = fixture(cx, false);
        let bytes = Arc::new(AtomicU64::default());
        let model = download::manifest("large-v3-turbo").unwrap();
        let size = model.size as u64;
        app.update(cx, |s, cx| {
            assert!(s.host.server.is_none());
            s.page = Page::Meetings;
            s.studio.voice.checking = Some(Arc::default());
            s.studio.voice.transfer = Some(Transfer {
                owner: None,
                model,
                bytes: bytes.clone(),
                shown: 0,
            });
            s.watch_local_transfer(cx);
        });
        cx.run_until_parked();
        bytes.store(size.div_ceil(2), Ordering::Release);
        cx.executor().advance_clock(REFRESH_INTERVAL);
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            assert_eq!(
                app.read(cx).studio.voice.transfer.as_ref().unwrap().shown,
                50
            );
            w.render_frame(cx);
            w.click("voice-cancel", cx);
            w.render_frame(cx);
            assert!(w.find("voice-cancel").disabled().unwrap());
            app.update(cx, |s, _| {
                assert!(
                    s.studio
                        .voice
                        .checking
                        .take()
                        .unwrap()
                        .load(Ordering::Acquire)
                );
                s.studio.voice.transfer = None;
                s.studio.weight_timer = None;
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn speaker_install_keeps_the_error_beside_the_retry_action(cx: &mut TestAppContext) {
        let dir = crate::store::private_test_dir();
        let db = Store::open(&dir.path().canonicalize().unwrap()).unwrap();
        let path = db.weight_path(catalog::speaker::NAME).unwrap();
        std::fs::write(&path, b"not the signed model").unwrap();
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, _| {
                s.local = Some(db);
                s.page = Page::Meetings;
                assert!(s.host.server.is_none());
            });
            w.render_frame(cx);
            w.click("speaker-install", cx);
            w.render_frame(cx);
            w.click("voice-install-confirm", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, _| {
                assert!(!s.studio.voice.busy());
                assert!(s.studio.voice.speaker_path().is_none());
                assert_eq!(
                    s.studio.weight_error.as_ref().map(|e| e.0),
                    Some(catalog::speaker::ID)
                );
                s.notice.clear();
            });
            w.render_frame(cx);
            assert!(w.find("voice-copy-source").visible());
            w.click("voice-copy-source", cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().unwrap(),
                download::manifest(catalog::speaker::ID)
                    .unwrap()
                    .source_url()
            );
            w.render_frame(cx);
            assert_ne!(w.find("speaker-install").disabled(), Some(true));
            w.click("speaker-install", cx);
            w.render_frame(cx);
            assert!(w.find("voice-install-confirm").visible());
            w.click("voice-install-cancel", cx);
            assert!(app.read(cx).studio.voice.proposal.is_none());
        })
        .unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"not the signed model");
    }
}
