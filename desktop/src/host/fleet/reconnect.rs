//! A new socket cannot inherit a lost socket's control grant. Only the
//! foreground workspace can reassign pause/resume for one idle worker.
use super::*;
use gpui_kit::{PromptButton, PromptLevel};
use std::time::Instant;

#[derive(PartialEq)]
struct Target {
    id: i64,
    parent: String,
    lease: u64,
    paused: bool,
    run: String,
}

impl Host {
    pub(crate) fn cancel_reconnect(&mut self) {
        let frames = self.browser.cancel_reconnect();
        self.send_all(frames);
    }
    pub(in crate::host) fn expire_reconnect(&mut self) {
        let frames = self.browser.expire_reconnect();
        self.send_all(frames);
    }
}

impl Workspace {
    fn reconnect_target(&self, peer: u64, public: &str) -> Option<Target> {
        let browser = &self.host.browser;
        if self.studio.quitting
            || self.studio.migration.busy()
            || !self.host.active(peer)
            || !self.host.peers.contains(&peer)
            || !browser.unique_panel(peer)
            || !browser.orphaned(public)
        {
            return None;
        }
        let db = self.local.as_ref()?;
        let id = db.host_id(public, false).ok()?;
        let owner = db.worker_parent(id).ok()??;
        if db.board(owner).ok()?["status"] != "open" || db.ticket_for(owner).is_some() {
            return None;
        }
        let parent = db.public_id(owner).ok()?;
        browser.gate(peer, &parent).ok()?;
        if !self.host.board_editor(&parent, peer)
            || !self.host.turn_writer(&parent, peer)
            || self.host.parsing_for(&parent)
        {
            return None;
        }
        let row = db.host_row(id).ok()?;
        if !row["worker_released_at"].is_null() || db.ticket_for(id).is_some() {
            return None;
        }
        Some(Target {
            id,
            lease: browser.revision(&parent)?,
            parent,
            paused: row["paused"].as_bool()?,
            run: row["orchestrator_run_id"].as_str()?.to_owned(),
        })
    }

    pub(in crate::host) fn try_reconnect_worker(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool> {
        self.host.expire_reconnect();
        let worker = label(m, "worker_id", 64)?;
        let Some(target) = self.reconnect_target(peer, worker) else {
            return Ok(false);
        };
        if m.get("parent_thread_id")
            .is_some_and(|v| *v != target.parent)
            || m.get("orchestrator_run_id")
                .is_some_and(|v| *v != target.run)
        {
            return Err("WORKER_NOT_OWNED".into());
        }
        if !w.is_visible() {
            return Err("请先显示桌面主窗口，再重新申请接管。".into());
        }
        if self.host.browser.reconnect.is_some() {
            return Err("APPROVAL_PENDING".into());
        }
        let nonce = uuid::Uuid::new_v4();
        let paused = m["type"] == "worker.pause";
        let action = if paused { "暂停" } else { "解除暂停" };
        let asked = Instant::now();
        let details = format!(
            "原接管权限已失效。允许当前唯一在线的配对侧栏{action}子任务，并在本次连接与对话授权有效期间控制它的暂停状态？\n\n所属对话 {}\n子任务 {worker}\n不会重跑任务，也不会增加工具权限。",
            target.parent.escape_debug()
        );
        let answer = w.prompt(
            PromptLevel::Warning,
            "重新接管子任务？",
            Some(&details),
            &[PromptButton::cancel("取消"), PromptButton::new("确认接管")],
            cx,
        );
        let worker = worker.to_owned();
        let mut request = json!({"type":m["type"],"worker_id":worker});
        if let Some(id) = m["id"].as_str().filter(|id| id.len() <= 256) {
            request["id"] = json!(id);
        }
        // The workspace can outlive the prompt's window. Always settle the
        // RPC from the app context. Closing the window, losing the lease or
        // expiring the prompt drops the listener and the waiting task.
        let window = w.window_handle();
        let weak = cx.weak_entity();
        let closed = cx.on_window_closed(move |cx, id| {
            if id == window.window_id() {
                let weak = weak.clone();
                cx.defer(move |cx| {
                    let _ = weak.update(cx, |s, _| {
                        if s.host
                            .browser
                            .reconnect
                            .as_ref()
                            .is_some_and(|r| r.nonce == nonce)
                        {
                            s.host.cancel_reconnect();
                        }
                    });
                });
            }
        });
        // A native sheet can take focus away from its owner. Only loss of
        // visibility revokes the request, not a focus event by itself.
        let visibility = cx.observe_window_visibility(w, move |s, state, _, _| {
            if !state.is_visible()
                && s.host
                    .browser
                    .reconnect
                    .as_ref()
                    .is_some_and(|r| r.nonce == nonce)
            {
                s.host.cancel_reconnect();
            }
        });
        let parent = target.parent.clone();
        let waiter = cx.spawn(async move |this, cx| {
            let approved = answer.await == Ok(1)
                && cx
                    .update_window(window, |_, w, _| w.is_visible())
                    .unwrap_or(false);
            let _ = this.update(cx, |s, cx| {
                s.host.expire_reconnect();
                let Some(pending) = s
                    .host
                    .browser
                    .reconnect
                    .take_if(|r| r.peer == peer && r.nonce == nonce)
                else {
                    return;
                };
                let request = pending.request;
                let result =
                    if approved && s.reconnect_target(peer, &worker).as_ref() == Some(&target) {
                        s.host.browser.track_worker(&worker, &target.parent, peer);
                        let result = s.fleet_request(peer, &request, cx);
                        if result.is_err() {
                            s.host.browser.forget_worker(&worker);
                        } else {
                            s.host.claim_board(&target.parent, peer);
                        }
                        result
                    } else {
                        Err("WORKER_NOT_OWNED".into())
                    };
                let frame = result.unwrap_or_else(|_| {
                    json!({
                        "type":"error","request_type":request["type"],"error":"WORKER_NOT_OWNED"
                    })
                });
                s.host.response(peer, &request, frame);
            });
        });
        self.host.browser.reconnect = Some(browser::Reconnect {
            peer,
            nonce,
            parent,
            since: asked,
            request,
            _window: closed,
            _visibility: visibility,
            _answer: waiter,
        });
        Ok(true)
    }
}
