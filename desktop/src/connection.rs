//! The saved default is always loopback. A remote endpoint is approved for
//! one process, one exact service, one protocol and one credential.
use super::*;
use inference::{Endpoint, Provider};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct State {
    pub provider: Provider,
    pub(crate) generation: Arc<()>,
    pub request: Option<Arc<AtomicBool>>,
    pub(super) prefill_settings: bool,
    address: String,
    approval: Option<(Provider, String, Zeroizing<String>)>,
    local: Option<Endpoint>,
    pub remote: Option<Endpoint>,
}

impl State {
    pub fn new(address: SharedString) -> Self {
        Self {
            generation: Arc::new(()),
            local: Endpoint::local(&address, "").ok(),
            address: address.trim().to_owned(),
            provider: Provider::Local,
            request: None,
            prefill_settings: false,
            approval: None,
            remote: None,
        }
    }
    pub(crate) fn cancel_list(&mut self) {
        if let Some(request) = self.request.take() {
            request.store(true, Ordering::Release)
        }
    }
    fn revoke_active(&mut self) {
        if let Some(local) = self.local.take() {
            local.revoke();
        }
        if let Some(remote) = self.remote.take() {
            remote.revoke();
        }
    }
    pub(super) fn revoke(&mut self) {
        self.generation = Arc::new(());
        self.cancel_list();
        self.approval = None;
        self.revoke_active();
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.revoke();
    }
}

impl Workspace {
    fn stop_model_requests(&mut self, cx: &mut Context<Self>) {
        #[cfg(feature = "native-runtime")]
        {
            self.delivery_editor.cancel();
            self.studio.schedules.revoke_model();
            self.visual_preview.clear();
            self.studio.text_review = None;
            self.reset_host_remote();
        }
        #[cfg(feature = "native-runtime")]
        self.studio.runtime.stop_model_jobs();
        if self.local.as_ref().is_some_and(Store::busy) {
            self.stop(cx);
        }
        self.cache = CacheStats::default();
    }
    pub(super) fn invalidate_approval(&mut self, cx: &mut Context<Self>) {
        #[cfg(feature = "native-runtime")]
        let changed = !self.chosen.is_empty();
        self.clear_connection(cx);
        #[cfg(feature = "native-runtime")]
        if changed {
            self.host_config_changed();
        }
    }
    pub(super) fn clear_connection(&mut self, cx: &mut Context<Self>) {
        self.connection_state.revoke();
        self.stop_model_requests(cx);
        self.chosen.clear();
        self.endpoint = DEFAULT_BASE.into();
        self.secret = Default::default();
        self.models.clear();
        self.connection.clear();
    }
    fn reset_address(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.invalidate_approval(cx);
        self.connection_state.address = self.base.read(cx).value().trim().to_owned();
        // set_value also clears the input undo stack. Undo must never restore
        // a credential for the previous destination.
        self.key.update(cx, |v, cx| v.set_value("", w, cx));
        self.model.update(cx, |v, cx| v.set_value("", w, cx));
        cx.notify();
    }
    pub fn address_changed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.connection_state.address != self.base.read(cx).value().trim() {
            self.reset_address(w, cx);
        }
    }
    pub fn key_changed(&mut self, cx: &mut Context<Self>) {
        self.invalidate_approval(cx);
        cx.notify();
    }
    pub fn check_key_change(&mut self, cx: &mut Context<Self>) {
        let changed = if let Some((_, _, key)) = &self.connection_state.approval {
            key.as_str() != self.key.read(cx).value().as_ref()
        } else {
            !self.chosen.is_empty() && self.secret.as_str() != self.key.read(cx).value().as_ref()
        };
        if changed {
            self.key_changed(cx);
        }
    }
    // InputState::set_value bypasses InputEvent::Change. Also guard actions
    // executed in the same UI transaction, before GPUI delivers observers.
    fn check_destination(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let input = self.base.read(cx).value();
        let address = input.trim();
        if input.as_ref() != address {
            self.base
                .update(cx, |v, cx| v.set_value(address.to_owned(), w, cx));
        }
        let state = &self.connection_state;
        let changed = state.address != address
            || state
                .approval
                .as_ref()
                .is_some_and(|(provider, base, _)| *provider != state.provider || base != address);
        if changed {
            let credentials = state.approval.is_some()
                || state.remote.is_some()
                || !self.secret.is_empty()
                || !self.key.read(cx).value().is_empty();
            if credentials {
                self.reset_address(w, cx);
                self.connection = "服务地址已变更，请重新填写此服务的密钥。".into();
                return false;
            }
            self.invalidate_approval(cx);
            self.connection_state.address = address.to_owned();
        }
        self.check_key_change(cx);
        true
    }
    pub fn select_provider(&mut self, provider: Provider, w: &mut Window, cx: &mut Context<Self>) {
        if self.connection_state.provider == provider {
            return;
        }
        #[cfg(feature = "native-runtime")]
        let was_empty = self.chosen.is_empty();
        self.connection_state.provider = provider;
        self.base
            .update(cx, |v, cx| v.set_value(provider.default_base(), w, cx));
        self.reset_address(w, cx);
        #[cfg(feature = "native-runtime")]
        if was_empty {
            self.host_config_changed();
        }
    }
    pub fn approved(&self, cx: &App) -> bool {
        self.connection_state
            .approval
            .as_ref()
            .is_some_and(|(p, b, k)| {
                *p == self.connection_state.provider
                    && b == self.base.read(cx).value().trim()
                    && k.as_str() == self.key.read(cx).value().as_ref()
            })
    }
    pub fn toggle_approval(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.check_destination(w, cx) {
            return;
        }
        if self.approved(cx) {
            self.invalidate_approval(cx);
            self.key.update(cx, |v, cx| v.set_value("", w, cx));
            self.connection = "已撤销授权并停止该连接的请求。已发送的内容无法收回。".into();
        } else {
            let provider = self.connection_state.provider;
            let base = self.base.read(cx).value().to_string();
            let key = Zeroizing::new(self.key.read(cx).value().to_string());
            match Endpoint::confirm_remote(provider, &base, &key) {
                Ok(_) => {
                    self.connection_state.approval = Some((provider, base, key));
                    self.connection = "仅本次运行有效，保存后用于后续请求".into()
                }
                Err(e) => self.connection = e,
            }
        }
        cx.notify()
    }
    pub fn active_endpoint(&self) -> Result<Endpoint> {
        if let Some(remote) = &self.connection_state.remote {
            if self.endpoint != remote.base()
                || !self
                    .connection_state
                    .approval
                    .as_ref()
                    .is_some_and(|(provider, base, _)| {
                        *provider == remote.provider()
                            && *provider == self.connection_state.provider
                            && base == remote.base()
                    })
            {
                return Err("模型地址已变更，请重新确认".into());
            }
            return Ok(remote.clone());
        }
        if let Some(local) = &self.connection_state.local
            && self.endpoint == local.base()
            && self.connection_state.provider == Provider::Local
        {
            return Ok(local.clone());
        }
        if self.chosen.is_empty() && self.secret.is_empty() {
            return Endpoint::local(DEFAULT_BASE, "");
        }
        Err("模型地址已变更，请重新确认".into())
    }
    pub fn destination(&self) -> String {
        if let Some(remote) = &self.connection_state.remote {
            format!(
                "{} · {} · {}",
                remote.provider().label(),
                self.chosen,
                remote.base()
            )
        } else {
            self.chosen.clone()
        }
    }

    // Never label the current counters as belonging to a provider, model or
    // credential being edited. No history of keys or recipient IDs is retained.
    pub fn cache_summary(&self, cx: &App) -> String {
        let selected = self.connection_state.provider;
        let active = self
            .connection_state
            .remote
            .as_ref()
            .map_or(Provider::Local, Endpoint::provider);
        let approved = match active {
            Provider::Local => self.secret.as_str() == self.key.read(cx).value().as_ref(),
            _ => self.approved(cx),
        };
        if !approved
            || selected != active
            || self.chosen.is_empty()
            || self.endpoint != self.base.read(cx).value().trim()
            || self.chosen != self.model.read(cx).value().trim()
        {
            return "启用此连接后开始单独统计。".into();
        }
        self.cache.description()
    }
    pub fn settings(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.update_connection(save, true, w, cx);
    }

    pub(crate) fn update_connection(
        &mut self,
        save: bool,
        return_to_chat: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "native-runtime")]
        if self.studio.migration.busy() {
            self.notice = "导入完成后再修改模型连接".into();
            cx.notify();
            return;
        }
        if !self.check_destination(w, cx) {
            return;
        }
        let Some(db) = &self.local else { return };
        let provider = self.connection_state.provider;
        let local = provider == Provider::Local;
        let key = Zeroizing::new(self.key.read(cx).value().to_string());
        let base = self.base.read(cx).value().to_string();
        let connection = if local {
            Endpoint::local(&base, &key)
        } else if self.approved(cx) {
            Endpoint::confirm_remote(provider, &base, &key)
        } else {
            Err("先核对服务地址并确认本次联网授权".into())
        };
        let endpoint = match connection {
            Ok(c) => c,
            Err(e) => {
                self.connection = e;
                cx.notify();
                return;
            }
        };
        if save {
            let name = self.model.read(cx).value().trim().to_string();
            if name.is_empty() || name.len() > 512 || name.chars().any(char::is_control) {
                self.connection = "请填写有效的模型名称".into();
                cx.notify();
                return;
            }
            if !key.is_empty() && name.contains(key.as_str()) {
                self.connection = "模型名称不能包含 API 密钥。".into();
                cx.notify();
                return;
            }
            if local && let Err(e) = db.set_connection(&base, &name) {
                self.notice = e;
                cx.notify();
                return;
            }
            let unchanged = self.chosen == name
                && self
                    .active_endpoint()
                    .is_ok_and(|current| current.same_connection(&endpoint));
            if !unchanged {
                self.connection_state.revoke_active();
                self.stop_model_requests(cx);
                if local {
                    self.connection_state.local = Some(endpoint);
                } else {
                    self.connection_state.remote = Some(endpoint);
                }
            }
            self.connection_state.cancel_list();
            self.chosen = name;
            self.endpoint = base;
            self.secret = if local { key } else { Default::default() };
            #[cfg(feature = "native-runtime")]
            {
                self.host_config_changed();
                if !local
                    && self
                        .host
                        .chat_setup
                        .take()
                        .is_some_and(|(_, requested)| requested == provider)
                {
                    // Saving enables the desktop connection only. Show the
                    // existing separate permission for the paired extension.
                    self.host.pair_settings = true;
                    cx.notify();
                    return;
                }
            }
            if return_to_chat {
                self.page(Page::Chat, w, cx);
            } else {
                cx.notify();
            }
        } else if self.connection_state.request.is_none() {
            let cancel = Arc::new(AtomicBool::new(false));
            self.connection_state.request = Some(cancel.clone());
            // A catalog opened by either composer must never edit Settings,
            // even if the user navigates there while the list is loading.
            self.connection_state.prefill_settings = self.page == Page::Settings;
            self.connection = "正在读取模型列表…".into();
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let result = endpoint.models(cancel.clone());
                let _ = tx.send_blocking(Event::Models(cancel, result));
            });
            cx.notify()
        }
    }
}
