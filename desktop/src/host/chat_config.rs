//! The persisted loopback default and the desktop's active connection are
//! different. Add the latter only at the panel boundary, never to SQLite.
use super::*;
use crate::inference::Provider;

impl Workspace {
    pub(super) fn project_chat_config(&self, frame: &mut Value) {
        if !matches!(
            frame["type"].as_str(),
            Some("config.updated" | "config.conflict")
        ) {
            return;
        }
        frame["config"]["native_cruise"] = self.cruise_snapshot();
        let provider = self.connection_state.provider;
        let ready = !self.chosen.is_empty()
            && self.active_endpoint().is_ok_and(|endpoint| {
                endpoint.provider() == provider && !endpoint.mentions_credential(&self.chosen)
            });
        frame["config"]["native_chat"] = json!({
            "protocol": provider.protocol(),
            "model_name": if ready { self.chosen.as_str() } else { "" },
            "ready": ready,
            "authorized": ready && (provider == Provider::Local || self.host_remote()),
        });
        if provider != Provider::Local && ready && self.remote_browser_enabled() {
            frame["config"]["native_chat"]["browser_interaction"] = json!(true);
        }
    }

    // Authorization and runtime-only connections can change without a
    // preferences revision. Always project the live state on every broadcast.
    pub(crate) fn host_config_changed(&self) {
        if !self.host.peers.is_empty()
            && let Some(db) = &self.local
        {
            let mut frame = db.host_config(&json!({"type":"config.get"})).response;
            self.project_chat_config(&mut frame);
            self.host.broadcast(frame);
        }
    }

    /// Nonblocking configuration broadcast for Connect/Disconnect lifecycle events (`R26-P1-08`):
    /// uses `busy_timeout = 0` so SQLite contention NEVER stalls the GPUI event loop, deferring
    /// the broadcast to `pending_config_broadcast` when storage is locked.
    pub(crate) fn host_config_changed_nonblocking(&mut self, cx: &mut Context<Self>) {
        if self.host.peers.is_empty() {
            self.host.pending_config_broadcast = false;
            return;
        }
        let Some(db) = &self.local else {
            self.host.pending_config_broadcast = false;
            return;
        };
        let mut frame = db
            .with_nonblocking_busy_timeout_ref(|db| db.host_config(&json!({"type":"config.get"})))
            .response;
        if frame["type"] == "error" {
            self.host.pending_config_broadcast = true;
            self.ensure_deferred_flush_if_needed(cx);
            return;
        }
        self.host.pending_config_broadcast = false;
        self.project_chat_config(&mut frame);
        self.host.broadcast(frame);
    }

    pub(super) fn open_panel_chat_settings(
        &mut self,
        peer: u64,
        request: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value> {
        if request["user_gesture"] != true
            || !request["id"].as_str().is_some_and(|id| {
                (1..=100).contains(&id.len())
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b":_-".contains(&b))
            })
            || request.as_object().is_none_or(|fields| {
                fields
                    .keys()
                    .any(|key| !matches!(key.as_str(), "type" | "protocol" | "id" | "user_gesture"))
            })
        {
            return Err("请从 Chrome 侧栏重新打开模型配置。".into());
        }
        let provider = request["protocol"]
            .as_str()
            .and_then(Provider::from_protocol)
            .ok_or("不支持此模型协议。")?;
        if !self.host.active(peer)
            || !self.host.peers.contains(&peer)
            || self.local.is_none()
            || self.linked()
            || self.disconnected
            || self.studio.quitting
        {
            return Err("请先连接正在运行的 CMspark 桌面版。".into());
        }
        // Page changes can cancel other editors and pending approvals. Only
        // navigate from the composer or the connection page when they are idle.
        if !matches!(self.page, Page::Chat | Page::Settings)
            || self.panel != Panel::None
            || self.task_models.is_some()
            || self.host.book.busy
            || self.studio.text_review.is_some()
            || self.studio.migration.busy()
        {
            return Err("请先在桌面版完成当前操作并回到对话，再打开模型连接。".into());
        }
        // This is a suggestion. Only a click in the desktop window may call
        // select_provider, which edits the draft without replacing the live connection.
        if self.page != Page::Settings {
            self.page(Page::Settings, w, cx);
        }
        self.host.pair_settings = false;
        self.studio.general_settings = false;
        self.host.chat_setup = Some((peer, provider));
        menu::raise(w, cx);
        cx.notify();
        Ok(json!({"type":"native.chat.opened","protocol":provider.protocol()}))
    }
}

#[cfg(test)]
mod tests;
