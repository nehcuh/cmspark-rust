//! The saved default is always loopback. A remote endpoint is approved for
//! one process, one exact service, one protocol and one credential.
use super::*;
use inference::{Endpoint, Provider};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub struct State {
    pub provider: Provider,
    pub request: Option<Arc<AtomicBool>>,
    approval: Option<(Provider, String, Zeroizing<String>)>,
    pub remote: Option<Endpoint>,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(request) = self.request.take() {
            request.store(true, Ordering::Release)
        }
        if let Some(remote) = self.remote.take() {
            remote.revoke();
        }
    }
}

impl Workspace {
    pub fn invalidate_approval(&mut self) {
        let state = &mut self.connection_state;
        if let Some(request) = state.request.take() {
            request.store(true, Ordering::Release)
        }
        state.approval = None;
        if let Some(remote) = state.remote.take() {
            remote.revoke();
            self.chosen.clear();
            self.endpoint = DEFAULT_BASE.into();
            self.secret = Default::default();
            self.cache = CacheStats::default();
        }
        self.models.clear();
        self.connection.clear();
    }
    pub fn select_provider(&mut self, provider: Provider, w: &mut Window, cx: &mut Context<Self>) {
        if self.connection_state.provider == provider {
            return;
        }
        self.invalidate_approval();
        self.connection_state.provider = provider;
        self.key.update(cx, |v, cx| v.set_value("", w, cx));
        self.base
            .update(cx, |v, cx| v.set_value(provider.default_base(), w, cx));
        self.model.update(cx, |v, cx| v.set_value("", w, cx));
        cx.notify()
    }
    pub fn approved(&self, cx: &App) -> bool {
        self.connection_state
            .approval
            .as_ref()
            .is_some_and(|(p, b, k)| {
                *p == self.connection_state.provider
                    && b == self.base.read(cx).value().as_ref()
                    && k.as_str() == self.key.read(cx).value().as_ref()
            })
    }
    pub fn toggle_approval(&mut self, cx: &mut Context<Self>) {
        if self.approved(cx) {
            self.invalidate_approval();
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
            if self.endpoint != remote.base() {
                return Err("模型地址已变更，请重新确认".into());
            }
            return Ok(remote.clone());
        }
        Endpoint::local(&self.endpoint, &self.secret)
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
            || self.endpoint != self.base.read(cx).value().as_ref()
            || self.chosen != self.model.read(cx).value().trim()
        {
            return "启用此连接后开始单独统计。".into();
        }
        self.cache.description()
    }
    pub fn settings(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        #[cfg(all(target_os = "macos", feature = "native-runtime"))]
        if self.studio.migration.busy() {
            self.notice = "导入完成后再修改模型连接".into();
            cx.notify();
            return;
        }
        let Some(db) = &self.local else { return };
        let provider = self.connection_state.provider;
        let local = provider == Provider::Local;
        let key = Zeroizing::new(self.key.read(cx).value().to_string());
        let base = self.base.read(cx).value().trim().to_string();
        if self.base.read(cx).value().as_ref() != base {
            self.base
                .update(cx, |v, cx| v.set_value(base.clone(), w, cx))
        }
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
                self.cache = CacheStats::default();
                if let Some(old) = self.connection_state.remote.take() {
                    old.revoke()
                }
                self.connection_state.remote = (!local).then_some(endpoint);
            }
            if let Some(request) = self.connection_state.request.take() {
                request.store(true, Ordering::Release)
            }
            self.chosen = name;
            self.endpoint = base;
            self.secret = if local { key } else { Default::default() };
            self.page(Page::Chat, w, cx);
        } else if self.connection_state.request.is_none() {
            let cancel = Arc::new(AtomicBool::new(false));
            self.connection_state.request = Some(cancel.clone());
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
