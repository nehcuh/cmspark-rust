//! A paired desktop panel may ask for one image. The window itself is
//! selected through the OS, after confirmation on the desktop. No store writes.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Pending {
    peer: u64,
    id: String,
    stopped: Arc<AtomicBool>,
}
impl Pending {
    pub(super) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }
}
impl State {
    pub(in crate::host) fn disconnect(&mut self, peer: u64) {
        self.approval_nonce.remove(&peer);
        #[cfg(target_os = "macos")]
        self.windows.dropped(peer);
        if let Some(job) = self.preview.take_if(|j| j.peer == peer) {
            job.stop();
        }
    }
    fn cancel_preview(&mut self, peer: u64, request: &Value) -> bool {
        if let Some(job) = self
            .preview
            .take_if(|j| j.peer == peer && request["request_id"] == j.id)
        {
            job.stop();
            return true;
        }
        false
    }
}
fn error(id: &str, detail: &str) -> Value {
    json!({"type":"activity.result","id":id,"ok":false,"error_code":"PREVIEW_UNAVAILABLE","error":detail})
}
fn manual_request(m: &Value) -> bool {
    m["type"] == "activity.preview"
        && m["user_gesture"] == true
        && m["app_id"] == "native.window.picker"
        && m.as_object().is_some_and(|o| o.len() == 4)
        && host_activity::preview_id(m).is_some_and(|id| id.starts_with("mini-"))
}

impl Workspace {
    #[cfg(target_os = "macos")]
    pub(in crate::host) fn revoke_conflicting_preview(&mut self) {
        let owner = self.host.single_panel();
        if let Some(job) = self
            .host
            .activity
            .preview
            .take_if(|p| Some(p.peer) != owner)
        {
            job.stop();
            self.host
                .send(job.peer, error(&job.id, "配对连接变化，窗口截图已停止。"));
        }
    }
    pub(super) fn activity_preview(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if m["type"] == "activity.preview.cancel" {
            let cancelled = self.host.activity.cancel_preview(peer, m);
            if cancelled && let Some(old) = m["request_id"].as_str() {
                self.host.send(peer, error(old, "窗口截图已停止。"));
            }
            if let Some(id) = host_activity::preview_id(m) {
                self.host.send(
                    peer,
                    json!({"type":"activity.result","id":id,"ok":true,"cancelled":cancelled}),
                );
            }
            return;
        }
        let Some(id) = host_activity::preview_id(m) else {
            return;
        };
        let pick = manual_request(m);
        if !self.host.browser.panel_surface(peer)
            || self.studio.migration.busy()
            || (!pick && m["type"] != "activity.preview_ocr")
            || self.studio.quitting
            || (pick
                && (!host_activity::picker_available() || self.host.single_panel() != Some(peer)))
        {
            self.host.send(
                peer,
                error(id, "请从已连接的侧栏主动选择窗口，或手动导入截图。"),
            );
            return;
        }
        if self.host.activity.preview.is_some() || self.host.activity.importing {
            self.host.send(peer, host_activity::busy(m));
            return;
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (w, cx);
            self.host
                .send(peer, error(id, "此平台暂不支持本机窗口文字预览。"));
        }
        #[cfg(target_os = "macos")]
        {
            if pick && self.window_busy() {
                self.host.send(peer, host_activity::busy(m));
                return;
            }
            use gpui_kit::{PromptButton, PromptLevel};
            use std::time::Instant;
            let started = Instant::now();
            let approval=pick.then(||w.prompt(PromptLevel::Warning,
                "允许侧栏获取一张窗口截图？",
                Some("接下来请在系统选择器中点选窗口。整张画面将发送到本次请求的扩展侧栏供你预览。只有另行确认后才会保存或提取待办。"),
                &[PromptButton::cancel("取消"),PromptButton::new("选择一个窗口")],cx));
            let stopped = Arc::new(AtomicBool::new(false));
            self.host.activity.preview = Some(Pending {
                peer,
                id: id.to_owned(),
                stopped: stopped.clone(),
            });
            let request = m.clone();
            cx.spawn(async move |this, cx| {
                let answer = if let Some(prompt) = approval {
                    desktop_approval!(prompt, cx, stopped, started + Duration::from_secs(45))
                } else {
                    true
                };
                let current = this
                    .update(cx, |s, _| s.preview_active(peer, pick))
                    .unwrap_or(false);
                let reply = if answer && current && !stopped.load(Ordering::Acquire) {
                    let flag = stopped.clone();
                    cx.background_executor()
                        .spawn(async move { render(request, pick, &flag) })
                        .await
                } else {
                    error(
                        request["id"].as_str().unwrap_or_default(),
                        "截图已取消或确认超时。",
                    )
                };
                let _ = this.update(cx, |s, _| {
                    if s.host
                        .activity
                        .preview
                        .take_if(|p| Arc::ptr_eq(&p.stopped, &stopped))
                        .is_none()
                    {
                        return;
                    }
                    if s.preview_active(peer, pick) && !stopped.load(Ordering::Acquire) {
                        s.host.send(peer, reply);
                    }
                });
            })
            .detach();
        }
    }
    #[cfg(target_os = "macos")]
    fn preview_active(&self, peer: u64, pick: bool) -> bool {
        self.host.active(peer)
            && (!pick || self.host.single_panel() == Some(peer))
            && self.host.peers.contains(&peer)
            && self.host.browser.panel_surface(peer)
            && !self.studio.quitting
            && !self.studio.migration.busy()
    }
}

#[cfg(target_os = "macos")]
fn render(request: Value, pick: bool, stop: &AtomicBool) -> Value {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let id = request["id"].as_str().unwrap_or_default();
    if stop.load(Ordering::Acquire) {
        return error(id, "截图已取消。");
    }
    if !pick {
        return match host_activity::preview_ocr(&request) {
            Some(title) => {
                json!({"type":"activity.result","id":id,"ok":true,"recognized_title":title})
            }
            None => error(id, "未能识别所选标题区域，请确认截图、语言和范围。"),
        };
    }
    match crate::meeting::snapshot::pick(stop) {
        Ok(shot) if !stop.load(Ordering::Acquire) => {
            json!({"type":"activity.result","id":id,"ok":true,
            "preview":{"app_id":shot.app_id,"app_name":shot.name,"window_title":"","window_class":"selected-window",
            "width":shot.width,"height":shot.height,"image_data_url":format!("data:image/png;base64,{}",STANDARD.encode(&*shot.png))}})
        }
        Ok(_) => error(id, "截图已取消。"),
        Err(reason) => error(id, &reason),
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, AtomicBool, Ordering, Pending, State, json, manual_request};
    #[test]
    fn only_private_explicit_selection_without_a_prescribed_window_can_prompt() {
        let mut request = json!({"type":"activity.preview","app_id":"native.window.picker","id":"mini-abc","user_gesture":true});
        assert!(manual_request(&request));
        for (field, value) in [
            ("app_id", json!("com.apple.Safari")),
            ("user_gesture", json!(false)),
            ("id", json!("ordinary")),
            ("window_id", json!(9)),
        ] {
            let original = request.clone();
            request[field] = value;
            assert!(!manual_request(&request));
            request = original;
        }
    }
    #[test]
    fn cancel_requires_both_peer_and_id_and_disconnect_revokes_transfer() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut state = State {
            preview: Some(Pending {
                peer: 7,
                id: "mini-a".into(),
                stopped: flag.clone(),
            }),
            ..Default::default()
        };
        let cancel = json!({"request_id":"mini-a"});
        state.cancel_preview(8, &cancel);
        state.cancel_preview(7, &json!({"request_id":"mini-b"}));
        state.disconnect(8);
        assert!(!flag.load(Ordering::Acquire));
        state.cancel_preview(7, &cancel);
        assert!(flag.swap(false, Ordering::AcqRel));
        assert!(state.preview.is_none());
        state.preview = Some(Pending {
            peer: 7,
            id: "mini-next".into(),
            stopped: flag.clone(),
        });
        state.cancel_preview(7, &cancel);
        assert!(!flag.load(Ordering::Acquire));
        state.disconnect(7);
        assert!(flag.load(Ordering::Acquire));
    }
}
