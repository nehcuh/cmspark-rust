//! The saved default is always loopback. A remote endpoint is approved for
//! one process, one exact service, one protocol and one credential.
use super::*;
use inference::{Endpoint, Provider};
use std::sync::atomic::{AtomicBool, Ordering};

type Approval = (Provider, String, Zeroizing<String>);

enum Activation {
    Apply,
    ReviewSwitch,
    #[cfg(feature = "native-runtime")]
    ThisRun,
}

// The inputs belong to the editor. Runtime consumers keep using State's
// committed provider, approval and endpoints until a successful transaction.
struct Draft {
    provider: Provider,
    proxy_compat: bool,
    approval: Option<Approval>,
    observed_key: Zeroizing<String>,
    previous_models: Vec<String>,
    previous_message: String,
}

pub struct State {
    pub provider: Provider,
    pub(crate) generation: Arc<()>,
    pub request: Option<Arc<AtomicBool>>,
    pub(super) prefill_settings: bool,
    // The catalog can be refreshed independently of the active receiver.
    // Never transfer recent choices to another address, protocol or key.
    pub(crate) recent: Vec<String>,
    pub(crate) temporary: bool,
    pub(crate) discover_on_open: bool,
    address: String,
    approval: Option<Approval>,
    draft: Option<Draft>,
    pub(crate) edit_generation: Arc<()>,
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
            recent: Vec::new(),
            temporary: false,
            discover_on_open: false,
            approval: None,
            draft: None,
            edit_generation: Arc::new(()),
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
        self.edit_generation = Arc::new(());
        self.draft = None;
        self.recent.clear();
        self.discover_on_open = false;
        self.temporary = false;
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
    pub(crate) fn stop_model_requests(&mut self, cx: &mut Context<Self>) {
        // Phase 1 (non-blocking atomic signals only): immediately signal EVERY
        // background model worker BEFORE any potentially blocking SQLite/loop
        // persistence can contend on DB locks (R12-P0-02, R13-P0-01).
        if let Some(db) = self.local.as_ref() {
            db.signal_stop_all();
        }
        #[cfg(feature = "native-runtime")]
        {
            self.studio.runtime.stop_model_jobs();
            self.host.signal_nonblocking_cancels();
        }
        // Phase 2: synchronous UI/state teardown and loop persistence.
        #[cfg(feature = "native-runtime")]
        {
            self.delivery_editor.cancel();
            self.studio.schedules.revoke_model();
            self.visual_preview.clear();
            self.studio.text_review = None;
            self.reset_host_remote_nonblocking();
        }
        if self.local.as_ref().is_some_and(Store::busy) {
            self.stop(cx);
        }
        #[cfg(feature = "native-runtime")]
        self.ensure_deferred_flush_if_needed(cx);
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
    /// Centralized receiver-transition cleanup across desktop settings, address changes,
    /// task model center, and sidepanel `config.set` / `model.center.save` (R12-P1-03,
    /// R26-P1-01..05). Revokes retired receiver grants while preserving independently
    /// retained pinned minutes receivers across chat switches, and cancels affected model
    /// jobs before DB writes.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn reconcile_receiver_transition(
        &mut self,
        chat_changed: bool,
        minutes_changed: bool,
        old_pinned_minutes_fp: Option<String>,
        tx_already_recorded_durable_revocation: bool,
        cx: &mut Context<Self>,
    ) {
        if !chat_changed && !minutes_changed {
            return;
        }
        let new_chat_fp = self.current_receiver().map(|r| r.fingerprint());
        if chat_changed {
            self.stop_model_requests(cx);
            self.invalidate_research_consent_on_receiver_change();
            if let Some(db) = &self.local {
                // Signal in-memory revocation epoch ONCE at transition time (`R26-P1-05`,
                // `R27-P1-03`): fallback paths MUST NOT double-bump `revocation_epoch`!
                db.signal_revocation_epoch();
                if !tx_already_recorded_durable_revocation {
                    // For in-memory transitions that did not commit through `set_connection` /
                    // `config_transaction` (e.g. `clear_connection`), atomically record the
                    // durable invalidation & grant-revocation watermark inside SQLite first.
                    // If SQLite is locked/unavailable, queue `AllExceptPersistedMinutes` with
                    // the durable high-water `cutoff_gen` so the retry reads the true persisted
                    // pinned Minutes receiver inside SQLite instead of guessing `keep = []` (`R27-P1-02`)!
                    if db.record_chat_receiver_transition_atomic().is_err() {
                        let (cutoff, qid) = db.quarantine_all_except_unresolved_minutes();
                        self.host.pending_receiver_grant_revocations.push_back(
                            crate::host::PendingReceiverRevocation::AllExceptPersistedMinutes {
                                cutoff_gen: cutoff,
                                quarantine_id: Some(qid),
                            },
                        );
                    }
                }
                // Best-effort immediate physical purge of stale rows (`grant_gen <= cutoff_gen`);
                // if `DELETE ON receiver_grants` is currently blocked, the durable row in
                // `receiver_grant_revocations` enforces immediate & crash-safe denial until
                // deferred reconciliation or shutdown drain succeeds (`R26-P1-02`, `R26-P1-04`, `R26-P1-05`).
                let _ = db.drain_durable_receiver_grant_revocations_idempotent();
                if let Err(e) =
                    crate::host::research::ResearchConsent::invalidate_unbound_legacy(db)
                {
                    self.notice = e;
                }
            }
            self.ensure_deferred_flush_if_needed(cx);
        } else if minutes_changed {
            self.studio.runtime.stop_model_jobs();
            self.host.meetings.cancel_assistant_model_jobs();
            if let Some(db) = &self.local {
                // Signal in-memory revocation epoch ONCE at transition time (`R26-P1-05`, `R27-P1-03`)!
                db.signal_revocation_epoch();
                // Transactional callers (`model.center.save` / `panel_config`) ALREADY atomically
                // recorded `for_fingerprint` using the live active chat receiver (`R27-P1-01`).
                // Non-transactional fallback callers revoke without double-bumping epoch.
                if !tx_already_recorded_durable_revocation
                    && let Some(old_m_fp) = old_pinned_minutes_fp.as_deref()
                    && new_chat_fp.as_deref() != Some(old_m_fp)
                    && let Err((_, cutoff, qid)) =
                        db.revoke_receiver_grants_for_fingerprint_with_signal(old_m_fp, false)
                {
                    self.host.pending_receiver_grant_revocations.push_back(
                        crate::host::PendingReceiverRevocation::ForFingerprint {
                            fingerprint: old_m_fp.to_owned(),
                            cutoff_gen: cutoff,
                            quarantine_id: Some(qid),
                        },
                    );
                }
                let _ = db.drain_durable_receiver_grant_revocations_idempotent();
            }
            self.ensure_deferred_flush_if_needed(cx);
        }
    }

    pub(super) fn clear_connection(&mut self, cx: &mut Context<Self>) {
        #[cfg(feature = "native-runtime")]
        let old_chat = self.current_receiver();
        self.connection_state.revoke();
        self.stop_model_requests(cx);
        self.chosen.clear();
        self.endpoint = DEFAULT_BASE.into();
        self.secret = Default::default();
        self.models.clear();
        self.connection.clear();
        #[cfg(feature = "native-runtime")]
        {
            let chat_changed = old_chat != self.current_receiver();
            self.reconcile_receiver_transition(chat_changed, false, None, false, cx);
            self.sync_research_flags_and_schedule(cx);
        }
        #[cfg(not(feature = "native-runtime"))]
        if let Some(db) = &self.local {
            db.signal_revocation_epoch();
            if let Err(e) = db.record_chat_receiver_transition_atomic() {
                let _ = db.quarantine_all_except_unresolved_minutes();
                self.notice = e;
            } else {
                let _ = db.drain_durable_receiver_grant_revocations_idempotent();
            }
            self.ensure_deferred_flush_if_needed(cx);
        }
    }
    pub(crate) fn form_provider(&self) -> Provider {
        let state = &self.connection_state;
        state.draft.as_ref().map_or(state.provider, |d| d.provider)
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn committed_model_catalog(&self) -> &[String] {
        self.connection_state
            .draft
            .as_ref()
            .map_or(&self.models, |d| &d.previous_models)
    }
    fn form_approval(&self) -> Option<&Approval> {
        let state = &self.connection_state;
        match &state.draft {
            Some(draft) => draft.approval.as_ref(),
            None => state.approval.as_ref(),
        }
    }
    fn committed_key(&self) -> &str {
        self.connection_state
            .approval
            .as_ref()
            .map_or(self.secret.as_str(), |(_, _, key)| key.as_str())
    }
    pub(super) fn begin_connection_draft(&mut self) {
        if self.connection_state.draft.is_some() {
            return;
        }
        self.connection_state.edit_generation = Arc::new(());
        self.connection_state.draft = Some(Draft {
            provider: self.connection_state.provider,
            approval: self.connection_state.approval.clone(),
            proxy_compat: self
                .connection_state
                .remote
                .as_ref()
                .is_some_and(Endpoint::model_proxy_compat),
            observed_key: Zeroizing::new(self.committed_key().to_owned()),
            previous_models: self.models.clone(),
            previous_message: std::mem::take(&mut self.connection),
        });
    }
    pub(super) fn discard_connection_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        // The panel can replace the connection while Settings remains open.
        // Restore the currently committed inputs even after such a replacement.
        if let Some(draft) = self.connection_state.draft.take() {
            self.models = draft.previous_models;
            self.connection = draft.previous_message;
        }
        self.connection_state.cancel_list();
        self.connection_state.edit_generation = Arc::new(());
        let address = if self.connection_state.provider != Provider::Local
            && self.connection_state.remote.is_none()
        {
            self.connection_state.provider.default_base().to_owned()
        } else {
            self.endpoint.clone()
        };
        self.connection_state.address = address.clone();
        self.base.update(cx, |i, cx| i.set_value(address, w, cx));
        self.model
            .update(cx, |i, cx| i.set_value(self.chosen.clone(), w, cx));
        self.key.update(cx, |i, cx| {
            i.set_value(self.committed_key().to_owned(), w, cx)
        });
    }
    pub(crate) fn invalidate_connection_draft(&mut self, cx: &App) {
        self.begin_connection_draft();
        self.connection_state.edit_generation = Arc::new(());
        self.connection_state.cancel_list();
        if let Some(draft) = &mut self.connection_state.draft {
            draft.approval = None;
            draft.proxy_compat = false;
            draft.observed_key = Zeroizing::new(self.key.read(cx).value().to_string());
        }
        self.models.clear();
        self.connection.clear();
    }
    fn reset_address(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.connection_state.address = self.base.read(cx).value().trim().to_owned();
        // set_value also clears the input undo stack. Undo must never restore
        // a credential for the previous destination.
        self.key.update(cx, |v, cx| v.set_value("", w, cx));
        self.model.update(cx, |v, cx| v.set_value("", w, cx));
        self.invalidate_connection_draft(cx);
        cx.notify();
    }
    pub fn address_changed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.connection_state.address != self.base.read(cx).value().trim() {
            self.reset_address(w, cx);
        }
    }
    pub fn key_changed(&mut self, cx: &mut Context<Self>) {
        self.invalidate_connection_draft(cx);
        cx.notify();
    }
    pub fn check_key_change(&mut self, cx: &mut Context<Self>) {
        let observed = self
            .connection_state
            .draft
            .as_ref()
            .map_or_else(|| self.committed_key(), |draft| draft.observed_key.as_str());
        if observed != self.key.read(cx).value().as_ref() {
            self.key_changed(cx);
        }
    }
    // InputState::set_value bypasses InputEvent::Change. Also guard actions
    // executed in the same UI transaction, before GPUI delivers observers.
    pub(crate) fn check_destination(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let input = self.base.read(cx).value();
        let address = input.trim();
        if input.as_ref() != address {
            self.base
                .update(cx, |v, cx| v.set_value(address.to_owned(), w, cx));
        }
        let changed = self.connection_state.address != address
            || self.form_approval().is_some_and(|(provider, base, _)| {
                *provider != self.form_provider() || base != address
            });
        if changed {
            let credentials =
                self.form_approval().is_some() || !self.key.read(cx).value().is_empty();
            if credentials {
                self.reset_address(w, cx);
                self.connection = "服务地址已变更，请重新填写此服务的密钥。".into();
                return false;
            }
            self.invalidate_connection_draft(cx);
            self.connection_state.address = address.to_owned();
        }
        self.check_key_change(cx);
        true
    }
    pub fn select_provider(&mut self, provider: Provider, w: &mut Window, cx: &mut Context<Self>) {
        if self.form_provider() == provider {
            return;
        }
        self.begin_connection_draft();
        if let Some(draft) = &mut self.connection_state.draft {
            draft.provider = provider;
        }
        self.base
            .update(cx, |v, cx| v.set_value(provider.default_base(), w, cx));
        self.reset_address(w, cx);
    }
    pub fn approved(&self, _cx: &App) -> bool {
        self.connection_state.remote.is_some() && self.active_endpoint().is_ok()
    }
    pub(crate) fn form_approved(&self, cx: &App) -> bool {
        self.form_approval().is_some_and(|(p, b, k)| {
            *p == self.form_provider()
                && b == self.base.read(cx).value().trim()
                && k.as_str() == self.key.read(cx).value().as_ref()
        })
    }
    pub(crate) fn form_model_proxy(&self) -> bool {
        self.connection_state.draft.as_ref().map_or_else(
            || {
                self.connection_state
                    .remote
                    .as_ref()
                    .is_some_and(Endpoint::model_proxy_compat)
            },
            |d| d.proxy_compat,
        )
    }
    pub(crate) fn toggle_model_proxy(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.check_destination(w, cx) || !self.form_approved(cx) {
            return;
        }
        self.begin_connection_draft();
        self.connection_state.cancel_list();
        self.connection_state.edit_generation = Arc::new(());
        if let Some(draft) = &mut self.connection_state.draft {
            draft.proxy_compat = !draft.proxy_compat;
        }
        self.models.clear();
        self.connection = "可重新获取模型。保存后才用于对话。".into();
        cx.notify();
    }
    pub(crate) fn editing_active_approval(&self, cx: &App) -> bool {
        self.approved(cx)
            && self.form_approved(cx)
            && self.form_approval() == self.connection_state.approval.as_ref()
    }
    pub fn toggle_approval(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.check_destination(w, cx) {
            return;
        }
        if self.editing_active_approval(cx) {
            self.invalidate_approval(cx);
            self.key.update(cx, |v, cx| v.set_value("", w, cx));
            self.connection = "已撤销授权并停止该连接的请求。已发送的内容无法收回。".into();
        } else if self.form_approved(cx) {
            self.key.update(cx, |v, cx| v.set_value("", w, cx));
            self.invalidate_connection_draft(cx);
            self.connection = "已取消草稿的联网授权。".into();
        } else {
            let provider = self.form_provider();
            let base = self.base.read(cx).value().to_string();
            let key = Zeroizing::new(self.key.read(cx).value().to_string());
            match Endpoint::confirm_remote(provider, &base, &key) {
                Ok(_) => {
                    self.begin_connection_draft();
                    if let Some(draft) = &mut self.connection_state.draft {
                        draft.approval = Some((provider, base, key));
                    }
                    self.connection = "可获取此地址的模型列表，应用后才用于对话。".into()
                }
                Err(e) => self.connection = e,
            }
        }
        cx.notify()
    }
    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) fn apply_test_provider(
        &mut self,
        provider: Provider,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_provider(provider, w, cx);
        if provider != Provider::Local {
            self.key
                .update(cx, |k, cx| k.set_value("synthetic-service-key", w, cx));
            self.toggle_approval(w, cx);
        }
        self.model
            .update(cx, |m, cx| m.set_value("test-chat-model", w, cx));
        self.update_connection(true, false, w, cx);
        assert_eq!(self.active_endpoint().unwrap().provider(), provider);
    }
    #[cfg(test)]
    pub(crate) fn install_test_remote_endpoint(
        &mut self,
        endpoint: Endpoint,
        model: &str,
        panel_peer: Option<u64>,
    ) {
        let provider = endpoint.provider();
        let base = endpoint.base().to_owned();
        self.connection_state.provider = provider;
        self.connection_state.address = base.clone();
        self.connection_state.approval =
            Some((provider, base.clone(), Zeroizing::new("test-key".into())));
        self.connection_state.remote = Some(endpoint.clone());
        #[cfg(feature = "native-runtime")]
        if let Some(peer) = panel_peer {
            self.host.set_remote_for_test(endpoint, model, peer);
        }
        self.endpoint = base;
        self.chosen = model.to_owned();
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
        let selected = self.form_provider();
        let active = self
            .connection_state
            .remote
            .as_ref()
            .map_or(Provider::Local, Endpoint::provider);
        let approved = match active {
            Provider::Local => self.secret.as_str() == self.key.read(cx).value().as_ref(),
            _ => self.editing_active_approval(cx),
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

    /// Both composers change the same receiver. A temporary connection must
    /// remain temporary even when a second model is chosen on it.
    pub(crate) fn switch_chat_model(
        &mut self,
        name: &str,
        return_to_chat: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_pick_model() || self.connection_state.request.is_some() {
            return false;
        }
        if self.chosen == name && !name.is_empty() && self.active_endpoint().is_ok() {
            if return_to_chat {
                self.page(Page::Chat, w, cx);
            }
            return true;
        }
        self.model
            .update(cx, |m, cx| m.set_value(name.to_owned(), w, cx));
        #[cfg(feature = "native-runtime")]
        let activation = if self.connection_state.temporary {
            Activation::ThisRun
        } else {
            Activation::Apply
        };
        #[cfg(not(feature = "native-runtime"))]
        let activation = Activation::Apply;
        self.resolve_connection(true, return_to_chat, activation, w, cx);
        if self.chosen != name || name.is_empty() {
            self.model
                .update(cx, |m, cx| m.set_value(self.chosen.clone(), w, cx));
            return false;
        }
        true
    }

    pub(crate) fn apply_connection_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.resolve_connection(true, true, Activation::ReviewSwitch, w, cx);
    }
    /// The picker has just received consent for the exact stored record and
    /// filled a fresh editor draft. Do not promote it to a startup default.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn activate_stored_connection(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(draft) = self.connection_state.draft.as_mut() else {
            return false;
        };
        if draft.provider != Provider::Local {
            draft.approval = Some((
                draft.provider,
                self.base.read(cx).value().to_string(),
                Zeroizing::new(self.key.read(cx).value().to_string()),
            ));
        }
        self.resolve_connection(true, true, Activation::ThisRun, w, cx);
        if self.connection_state.draft.is_some() {
            // The picker has no editor. Never leave a failed draft (especially
            // its credential or authorization) behind the visible old model.
            let error = std::mem::take(&mut self.connection);
            self.discard_connection_draft(w, cx);
            self.connection = error;
            return false;
        }
        true
    }
    pub(crate) fn update_connection(
        &mut self,
        save: bool,
        return_to_chat: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resolve_connection(save, return_to_chat, Activation::Apply, w, cx);
    }

    fn resolve_connection(
        &mut self,
        save: bool,
        return_to_chat: bool,
        activation: Activation,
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
        let provider = self.form_provider();
        let local = provider == Provider::Local;
        let key = Zeroizing::new(self.key.read(cx).value().to_string());
        let base = self.base.read(cx).value().to_string();
        let connection = if local {
            Endpoint::local(&base, &key)
        } else if self.form_approved(cx) {
            Endpoint::confirm_remote(provider, &base, &key)
                .map(|ep| ep.with_model_proxy_compat(self.form_model_proxy()))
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
            let same_service = self
                .active_endpoint()
                .is_ok_and(|current| current.same_connection(&endpoint));
            let unchanged = self.chosen == name && same_service;
            if matches!(activation, Activation::ReviewSwitch)
                && !unchanged
                && !self.chosen.is_empty()
            {
                let generation = self.connection_state.edit_generation.clone();
                let active = self.connection_state.generation.clone();
                // Both endpoints have already passed the service URL validator.
                // Never echo a custom path or query in the native prompt.
                let origin = |address: &str| {
                    let (scheme, rest) = address.split_once("://").unwrap_or_default();
                    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
                    format!(
                        "{scheme}://{}",
                        authority.rsplit('@').next().unwrap_or_default()
                    )
                };
                let mut detail = format!(
                    "当前使用 {} · {} · {}\n将改用 {} · {} · {}",
                    self.connection_state.provider.label(),
                    self.chosen,
                    origin(&self.endpoint),
                    provider.label(),
                    name,
                    origin(&base)
                );
                if self.endpoint != base && origin(&self.endpoint) == origin(&base) {
                    detail.push_str("\n同一服务的地址路径有变化。");
                }
                if self
                    .connection_state
                    .remote
                    .as_ref()
                    .is_some_and(Endpoint::model_proxy_compat)
                    != endpoint.model_proxy_compat()
                {
                    detail.push_str(if endpoint.model_proxy_compat() {
                        "\n本次运行允许此地址使用可信代理的合成地址。"
                    } else {
                        "\n将关闭此地址的模型代理兼容。"
                    });
                }
                if self.committed_key() != key.as_str() {
                    detail.push_str("\n连接密钥有变化。");
                }
                #[cfg(feature = "native-runtime")]
                detail.push_str("\n\n切换会停止正在使用模型的任务，暂停已授权的预约，并撤销当前模型的扩展授权。已经发送的内容无法收回。");
                #[cfg(not(feature = "native-runtime"))]
                detail.push_str("\n\n切换会停止正在使用模型的请求。已经发送的内容无法收回。");
                let answer = w.prompt(
                    PromptLevel::Warning,
                    "确认切换模型连接？",
                    Some(&detail),
                    &[PromptButton::cancel("取消"), PromptButton::new("确认切换")],
                    cx,
                );
                cx.spawn_in(w, async move |this, cx| {
                    if answer.await != Ok(1) {
                        return;
                    }
                    let _ = crate::update_origin(&this, cx, |s, w, cx| {
                        if s.page != Page::Settings
                            || !Arc::ptr_eq(&active, &s.connection_state.generation)
                            || !Arc::ptr_eq(&generation, &s.connection_state.edit_generation)
                        {
                            return;
                        }
                        if s.form_provider() != provider
                            || s.base.read(cx).value().trim() != base
                            || s.model.read(cx).value().trim() != name
                            || s.key.read(cx).value().as_str() != key.as_str()
                        {
                            s.connection = "连接内容已变化，请重新核对后应用。".into();
                            cx.notify();
                            return;
                        }
                        s.settings(true, w, cx);
                    });
                })
                .detach();
                return;
            }
            let persisted =
                if local && matches!(activation, Activation::Apply | Activation::ReviewSwitch) {
                    db.apply_local_connection(&base, &name, !unchanged)
                } else if !unchanged {
                    db.record_chat_receiver_transition_atomic().map(|_| ())
                } else {
                    Ok(())
                };
            if let Err(e) = persisted {
                self.connection = format!("未切换连接。{e}");
                self.notice = e;
                cx.notify();
                return;
            }
            let state = &mut self.connection_state;
            state.temporary =
                !local || !matches!(activation, Activation::Apply | Activation::ReviewSwitch);
            state.discover_on_open = false;
            if !same_service {
                state.recent.clear();
            }
            // Only remember committed choices. A failed save leaves both
            // the editor and the previous model ordering intact.
            if same_service && !self.chosen.is_empty() && !state.recent.contains(&self.chosen) {
                state.recent.push(self.chosen.clone());
            }
            state.recent.retain(|id| id != &name);
            state.recent.insert(0, name.clone());
            state.recent.truncate(6);
            if !unchanged {
                self.connection_state.generation = Arc::new(());
                self.connection_state.revoke_active();
                #[cfg(not(feature = "native-runtime"))]
                self.stop_model_requests(cx);
                if local {
                    self.connection_state.local = Some(endpoint);
                } else {
                    self.connection_state.remote = Some(endpoint);
                }
            }
            if let Some(draft) = self.connection_state.draft.take() {
                self.connection_state.provider = draft.provider;
                self.connection_state.approval = draft.approval;
            }
            self.connection_state.edit_generation = Arc::new(());
            self.connection_state.cancel_list();
            self.connection.clear();
            self.chosen = name;
            self.endpoint = base;
            self.secret = if local { key } else { Default::default() };
            #[cfg(feature = "native-runtime")]
            {
                if !unchanged {
                    self.reconcile_receiver_transition(true, false, None, true, cx);
                }
                self.sync_research_flags_and_schedule(cx);
            }
            #[cfg(not(feature = "native-runtime"))]
            if !unchanged && let Some(db) = &self.local {
                db.signal_revocation_epoch();
                let _ = db.drain_durable_receiver_grant_revocations_idempotent();
            }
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

#[cfg(test)]
mod draft_tests;

#[cfg(test)]
mod tests {
    use crate::{
        inference::Provider,
        store::{
            Store, private_test_dir,
            taints::{DataCategory, Receiver},
        },
        tests::fixture_with_store,
    };
    use gpui_kit::{AppContext, TestAppContext};
    use std::sync::{Arc, Barrier};
    use zeroize::Zeroizing;

    /// Verifies `R28-P1-04` across BOTH default AND `--no-default-features` builds:
    /// Remote activation and `clear_connection()` MUST durably invalidate prior local
    /// receiver grants across crash/restart even when `DELETE ON receiver_grants` is blocked!
    #[gpui_kit::test]
    fn remote_and_clear_transitions_durably_invalidate_in_all_feature_builds(
        cx: &mut TestAppContext,
    ) {
        cx.background_executor.allow_parking();
        let dir = private_test_dir();
        let db_path = dir.path().to_path_buf();
        let sqlite_file = db_path.join("conversations.sqlite3");
        let local_base = "http://127.0.0.1:11434/v1";
        let rec_a = Receiver::new(Provider::Local, local_base, "local-a");
        let (win, app) = fixture_with_store(cx, Store::open(&db_path).unwrap(), false);

        // Save local A and grant `LocalFilesDisclosure`!
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.base.update(cx, |i, cx| i.set_value(local_base, w, cx));
                s.model.update(cx, |i, cx| i.set_value("local-a", w, cx));
                s.settings(true, w, cx);
                assert_eq!(s.chosen, "local-a");
                s.local
                    .as_ref()
                    .unwrap()
                    .grant_receiver_category(&rec_a, DataCategory::LocalFilesDisclosure)
                    .unwrap();
                assert!(
                    s.local
                        .as_ref()
                        .unwrap()
                        .receiver_grants(&rec_a)
                        .unwrap()
                        .permits_category(&rec_a, DataCategory::LocalFilesDisclosure)
                );
            });
        })
        .unwrap();

        // Part 1: Hold `BEGIN EXCLUSIVE`, call `clear_connection()`, verify Remote save FAILS CLOSED
        // while SQLite is locked so Remote can never activate without durable invalidation!
        let lock_in = Arc::new(Barrier::new(2));
        let lock_out = Arc::new(Barrier::new(2));
        let li = lock_in.clone();
        let lo = lock_out.clone();
        let sq = sqlite_file.clone();
        let locker = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&sq).unwrap();
            conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
            li.wait();
            lo.wait();
            let _ = conn.execute_batch("ROLLBACK;");
        });
        lock_in.wait();
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.clear_connection(cx);
                assert!(
                    s.local.as_ref().unwrap().has_pending_unresolved_clears(),
                    "contended clear_connection MUST arm unresolved clear in all feature builds"
                );
                // Prepare Remote OpenAI approval while lock is STILL held -> save MUST fail closed!
                s.connection_state.provider = Provider::OpenAi;
                s.base
                    .update(cx, |i, cx| i.set_value("https://api.openai.com/v1", w, cx));
                s.key
                    .update(cx, |i, cx| i.set_value("sk-test-key-r28", w, cx));
                s.model.update(cx, |i, cx| i.set_value("gpt-4o-mini", w, cx));
                s.connection_state.address = "https://api.openai.com/v1".into();
                s.connection_state.approval = Some((
                    Provider::OpenAi,
                    "https://api.openai.com/v1".into(),
                    Zeroizing::new("sk-test-key-r28".into()),
                ));
                s.settings(true, w, cx);
                assert!(
                    s.connection_state.remote.is_none(),
                    "R28-P1-04: Remote save MUST NOT activate when durable invalidation cannot commit!"
                );
            });
        })
        .unwrap();
        lock_out.wait();
        locker.join().unwrap();

        // Part 2: Install `BEFORE DELETE ON receiver_grants` trigger, now save Remote OpenAI ->
        // MUST durably commit revocation watermark and survive crash/restart reloading local A!
        {
            let conn = rusqlite::Connection::open(&sqlite_file).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER block_del_r28_04
                 BEFORE DELETE ON receiver_grants
                 BEGIN SELECT RAISE(ABORT, 'del_blocked_r28_04'); END;",
            )
            .unwrap();
        }
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.settings(true, w, cx);
                assert!(
                    s.connection_state.remote.is_some(),
                    "Remote save must succeed once durable watermark commits"
                );
                assert_eq!(s.chosen, "gpt-4o-mini");
                assert!(
                    !s.local.as_ref().unwrap().has_pending_unresolved_clears(),
                    "pending unresolved clear must be durably materialized on Remote save"
                );
            });
        })
        .unwrap();

        // Crash snapshot BEFORE dropping DELETE trigger -> restart reloads saved local A;
        // A's old LocalFilesDisclosure grant MUST be DENIED!
        {
            let crash_dir = private_test_dir();
            for suffix in ["", "-wal", "-shm"] {
                let src = db_path.join(format!("conversations.sqlite3{suffix}"));
                if src.exists() {
                    std::fs::copy(
                        &src,
                        crash_dir
                            .path()
                            .join(format!("conversations.sqlite3{suffix}")),
                    )
                    .unwrap();
                }
            }
            let reopened = Store::open(crash_dir.path()).unwrap();
            assert_eq!(reopened.get("model").unwrap().as_deref(), Some("local-a"));
            assert!(
                !reopened
                    .receiver_grants(&rec_a)
                    .unwrap()
                    .permits_category(&rec_a, DataCategory::LocalFilesDisclosure),
                "R28-P1-04: Restart reloading saved local A after Remote transition MUST deny A's old disclosure grant even when DELETE failed!"
            );
        }

        cx.update_window(win, |_, _, cx| {
            app.update(cx, |s, _| {
                s.local = None;
            });
        })
        .unwrap();
    }

    /// Clear-only restart regression (`R29-P1-01` & `R29-P2`) covering BOTH default AND
    /// `--no-default-features` builds WITHOUT any subsequent Remote save:
    /// 1. Contended `clear_connection()` schedules deferred flush and refuses graceful close
    ///    while SQLite is locked;
    /// 2. After SQLite unlocks, an ordinary write (`Store::rename`) OR deferred flush OR
    ///    `perform_app_quit_cleanup` durably commits the revocation watermark even when
    ///    `DELETE ON receiver_grants` is blocked;
    /// 3. Across crash/restart, retired local chat receiver A's grant is DENIED while an
    ///    independently pinned Minutes receiver M stored in shared preferences is PRESERVED!
    #[gpui_kit::test]
    fn clear_only_contended_revocation_reconciles_and_preserves_minutes_in_all_feature_builds(
        cx: &mut TestAppContext,
    ) {
        cx.background_executor.allow_parking();
        let local_base = "http://127.0.0.1:11434/v1";
        let rec_a = Receiver::new(Provider::Local, local_base, "local-a");
        let rec_m = Receiver::new(Provider::Local, local_base, "pinned-m");
        let seed_pinned_minutes = |db: &Store| {
            let pid = "00000000-0000-4000-8000-000000000001";
            db.set(
                "local_profiles",
                &serde_json::json!([{
                    "id": pid,
                    "name": "Minutes M",
                    "base_url": local_base,
                    "model_name": "pinned-m"
                }])
                .to_string(),
            )
            .unwrap();
            db.set(
                "native_task_profiles",
                &serde_json::json!({
                    "meeting_minutes": pid,
                    "meeting_visual": null,
                    "image_translation": null,
                    "screenshot_todo": null
                })
                .to_string(),
            )
            .unwrap();
        };

        // Scenario 1: Contended clear -> ordinary write (`Store::rename`) after unlock ->
        // crash snapshot (NO Remote save, NO deferred flush call!).
        {
            let dir = private_test_dir();
            let db_path = dir.path().to_path_buf();
            let sqlite_file = db_path.join("conversations.sqlite3");
            let (win, app) = fixture_with_store(cx, Store::open(&db_path).unwrap(), false);
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.base.update(cx, |i, cx| i.set_value(local_base, w, cx));
                    s.model.update(cx, |i, cx| i.set_value("local-a", w, cx));
                    s.settings(true, w, cx);
                    let db = s.local.as_mut().unwrap();
                    let _ = db.begin("hello", false).unwrap();
                    let _ = db.stop();
                    seed_pinned_minutes(db);
                    db.grant_receiver_category(&rec_a, DataCategory::LocalFilesDisclosure)
                        .unwrap();
                    db.grant_receiver_category(&rec_m, DataCategory::LocalFilesDisclosure)
                        .unwrap();
                });
            })
            .unwrap();

            let lock_in = Arc::new(Barrier::new(2));
            let lock_out = Arc::new(Barrier::new(2));
            let li = lock_in.clone();
            let lo = lock_out.clone();
            let sq = sqlite_file.clone();
            let locker = std::thread::spawn(move || {
                let conn = rusqlite::Connection::open(&sq).unwrap();
                conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
                li.wait();
                lo.wait();
                let _ = conn.execute_batch("ROLLBACK;");
            });
            lock_in.wait();
            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, cx| {
                    s.clear_connection(cx);
                    assert!(s.local.as_ref().unwrap().has_pending_unresolved_clears());
                    assert!(
                        s.has_pending_deferred_work(),
                        "R29-P1-01: Contended clear_connection MUST register deferred work in ALL feature builds!"
                    );
                    assert!(
                        !s.try_close_for_revocation_gate(cx),
                        "R29-P1-01: Graceful close MUST refuse exit while pending revocation cannot persist!"
                    );
                });
            })
            .unwrap();
            lock_out.wait();
            locker.join().unwrap();

            // Block physical DELETE ON receiver_grants, then perform ONLY an ordinary `rename()`!
            {
                let conn = rusqlite::Connection::open(&sqlite_file).unwrap();
                conn.execute_batch(
                    "CREATE TRIGGER block_del_r29_clear1
                     BEFORE DELETE ON receiver_grants
                     BEGIN SELECT RAISE(ABORT, 'del_blocked_r29_clear1'); END;",
                )
                .unwrap();
            }
            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, _| {
                    let db = s.local.as_ref().unwrap();
                    db.rename("renamed-after-unlock").unwrap();
                    assert!(
                        !db.has_pending_unresolved_clears(),
                        "R29-P1-01: Ordinary DB write after unlock MUST materialize pending clear durably!"
                    );
                });
            })
            .unwrap();

            // Crash snapshot BEFORE dropping DELETE trigger and WITHOUT any Remote save!
            {
                let crash_dir = private_test_dir();
                for suffix in ["", "-wal", "-shm"] {
                    let src = db_path.join(format!("conversations.sqlite3{suffix}"));
                    if src.exists() {
                        std::fs::copy(
                            &src,
                            crash_dir
                                .path()
                                .join(format!("conversations.sqlite3{suffix}")),
                        )
                        .unwrap();
                    }
                }
                let reopened = Store::open(crash_dir.path()).unwrap();
                assert_eq!(reopened.get("model").unwrap().as_deref(), Some("local-a"));
                assert!(
                    !reopened
                        .receiver_grants(&rec_a)
                        .unwrap()
                        .permits_category(&rec_a, DataCategory::LocalFilesDisclosure),
                    "R29-P1-01: Clear-only restart MUST deny retired local A without needing a Remote save!"
                );
                assert!(
                    reopened
                        .receiver_grants(&rec_m)
                        .unwrap()
                        .permits_category(&rec_m, DataCategory::LocalFilesDisclosure),
                    "R29-P2: Independently pinned Minutes M MUST survive clear-only restart in ALL feature builds!"
                );
            }
            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, _| {
                    s.local = None;
                });
            })
            .unwrap();
        }

        // Scenario 2: Contended clear -> unlock -> ordinary shutdown (`perform_app_quit_cleanup`)
        // with NO subsequent writes and NO Remote save -> restart denies A and preserves M!
        {
            let dir = private_test_dir();
            let db_path = dir.path().to_path_buf();
            let sqlite_file = db_path.join("conversations.sqlite3");
            let (win, app) = fixture_with_store(cx, Store::open(&db_path).unwrap(), false);
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.base.update(cx, |i, cx| i.set_value(local_base, w, cx));
                    s.model.update(cx, |i, cx| i.set_value("local-a", w, cx));
                    s.settings(true, w, cx);
                    let db = s.local.as_ref().unwrap();
                    seed_pinned_minutes(db);
                    db.grant_receiver_category(&rec_a, DataCategory::LocalFilesDisclosure)
                        .unwrap();
                    db.grant_receiver_category(&rec_m, DataCategory::LocalFilesDisclosure)
                        .unwrap();
                });
            })
            .unwrap();

            let lock_in = Arc::new(Barrier::new(2));
            let lock_out = Arc::new(Barrier::new(2));
            let li = lock_in.clone();
            let lo = lock_out.clone();
            let sq = sqlite_file.clone();
            let locker = std::thread::spawn(move || {
                let conn = rusqlite::Connection::open(&sq).unwrap();
                conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
                li.wait();
                lo.wait();
                let _ = conn.execute_batch("ROLLBACK;");
            });
            lock_in.wait();
            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, cx| {
                    s.clear_connection(cx);
                    assert!(s.local.as_ref().unwrap().has_pending_unresolved_clears());
                });
            })
            .unwrap();
            lock_out.wait();
            locker.join().unwrap();

            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, cx| {
                    s.perform_app_quit_cleanup(cx);
                    assert!(!s.local.as_ref().unwrap().has_pending_unresolved_clears());
                    s.local = None;
                });
            })
            .unwrap();

            let reopened = Store::open(&db_path).unwrap();
            assert!(
                !reopened
                    .receiver_grants(&rec_a)
                    .unwrap()
                    .permits_category(&rec_a, DataCategory::LocalFilesDisclosure),
                "R29-P1-01: Ordinary shutdown drain MUST durably revoke retired local A in ALL feature builds!"
            );
            assert!(
                reopened
                    .receiver_grants(&rec_m)
                    .unwrap()
                    .permits_category(&rec_m, DataCategory::LocalFilesDisclosure),
                "R29-P2: Ordinary shutdown drain MUST preserve pinned Minutes M in ALL feature builds!"
            );
        }

        // Scenario 3 (`R30-P1-02`): Standalone `mark_draft_taints_for()` (and `set_preferences_atomic()`
        // in `native-runtime`) as the VERY FIRST write after unlock MUST materialize pending clear!
        {
            let dir = private_test_dir();
            let db_path = dir.path().to_path_buf();
            let sqlite_file = db_path.join("conversations.sqlite3");
            let (win, app) = fixture_with_store(cx, Store::open(&db_path).unwrap(), false);
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.base.update(cx, |i, cx| i.set_value(local_base, w, cx));
                    s.model.update(cx, |i, cx| i.set_value("local-a", w, cx));
                    s.settings(true, w, cx);
                    let db = s.local.as_mut().unwrap();
                    let _ = db.begin("hello-draft", false).unwrap();
                    let _ = db.stop();
                    seed_pinned_minutes(db);
                    db.grant_receiver_category(&rec_a, DataCategory::LocalFilesDisclosure)
                        .unwrap();
                    db.grant_receiver_category(&rec_m, DataCategory::LocalFilesDisclosure)
                        .unwrap();
                });
            })
            .unwrap();

            let lock_in = Arc::new(Barrier::new(2));
            let lock_out = Arc::new(Barrier::new(2));
            let li = lock_in.clone();
            let lo = lock_out.clone();
            let sq = sqlite_file.clone();
            let locker = std::thread::spawn(move || {
                let conn = rusqlite::Connection::open(&sq).unwrap();
                conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
                li.wait();
                lo.wait();
                let _ = conn.execute_batch("ROLLBACK;");
            });
            lock_in.wait();
            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, cx| {
                    s.clear_connection(cx);
                    assert!(s.local.as_ref().unwrap().has_pending_unresolved_clears());
                });
            })
            .unwrap();
            lock_out.wait();
            locker.join().unwrap();

            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, _| {
                    let db = s.local.as_ref().unwrap();
                    db.mark_draft_taints_for(
                        db.selected,
                        &crate::store::taints::TaintSet::singleton(
                            crate::store::taints::TaintClass::PrivateLocal,
                        ),
                    )
                    .unwrap();
                    assert!(
                        !db.has_pending_unresolved_clears(),
                        "R30-P1-02: mark_draft_taints_for() MUST materialize pending clear before committing!"
                    );
                });
            })
            .unwrap();

            let assert_crash_snapshot_cleared = |label: &str| {
                let crash_dir = private_test_dir();
                let primary_src = db_path.join("conversations.sqlite3");
                assert!(
                    primary_src.is_file(),
                    "{label}: primary conversations.sqlite3 must exist before snapshot copy"
                );
                std::fs::copy(&primary_src, crash_dir.path().join("conversations.sqlite3"))
                    .unwrap();
                for suffix in ["-wal", "-shm"] {
                    let src = db_path.join(format!("conversations.sqlite3{suffix}"));
                    if src.exists() {
                        std::fs::copy(
                            &src,
                            crash_dir
                                .path()
                                .join(format!("conversations.sqlite3{suffix}")),
                        )
                        .unwrap();
                    }
                }
                let reopened = Store::open(crash_dir.path()).unwrap();
                assert!(
                    !reopened
                        .receiver_grants(&rec_a)
                        .unwrap()
                        .permits_category(&rec_a, DataCategory::LocalFilesDisclosure),
                    "{label}: crash snapshot must durably reflect revoked rec_a grant"
                );
            };
            assert_crash_snapshot_cleared("Cycle 1 (mark_draft_taints_for)");

            #[cfg(feature = "native-runtime")]
            {
                // Re-grant `rec_a` BEFORE Cycle 2 (`R32-P2-01`) so `set_preferences_atomic()`
                // independently proves durable revocation on its own crash snapshot!
                cx.update_window(win, |_, _, cx| {
                    app.update(cx, |s, _| {
                        let db = s.local.as_ref().unwrap();
                        db.grant_receiver_category(&rec_a, DataCategory::LocalFilesDisclosure)
                            .unwrap();
                        assert!(
                            db.receiver_grants(&rec_a)
                                .unwrap()
                                .permits_category(&rec_a, DataCategory::LocalFilesDisclosure)
                        );
                    });
                })
                .unwrap();
                let lock_in2 = Arc::new(Barrier::new(2));
                let lock_out2 = Arc::new(Barrier::new(2));
                let li2 = lock_in2.clone();
                let lo2 = lock_out2.clone();
                let sq2 = sqlite_file.clone();
                let locker2 = std::thread::spawn(move || {
                    let conn = rusqlite::Connection::open(&sq2).unwrap();
                    conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
                    li2.wait();
                    lo2.wait();
                    let _ = conn.execute_batch("ROLLBACK;");
                });
                lock_in2.wait();
                cx.update_window(win, |_, _, cx| {
                    app.update(cx, |s, _| {
                        let _ = s
                            .local
                            .as_ref()
                            .unwrap()
                            .quarantine_all_except_unresolved_minutes();
                        assert!(s.local.as_ref().unwrap().has_pending_unresolved_clears());
                    });
                })
                .unwrap();
                lock_out2.wait();
                locker2.join().unwrap();
                cx.update_window(win, |_, _, cx| {
                    app.update(cx, |s, _| {
                        let db = s.local.as_ref().unwrap();
                        db.set_preferences_atomic(&[("r30_pref_check", "ok")])
                            .unwrap();
                        assert!(
                            !db.has_pending_unresolved_clears(),
                            "R30-P1-02: set_preferences_atomic() MUST materialize pending clear!"
                        );
                    });
                })
                .unwrap();
                assert_crash_snapshot_cleared("Cycle 2 (set_preferences_atomic)");

                // Re-grant `rec_a` BEFORE Cycle 3 (`R32-P2-01`) so `expand_quick_with_taints()`
                // independently proves durable revocation on its own crash snapshot!
                cx.update_window(win, |_, _, cx| {
                    app.update(cx, |s, _| {
                        let db = s.local.as_ref().unwrap();
                        db.grant_receiver_category(&rec_a, DataCategory::LocalFilesDisclosure)
                            .unwrap();
                        assert!(
                            db.receiver_grants(&rec_a)
                                .unwrap()
                                .permits_category(&rec_a, DataCategory::LocalFilesDisclosure)
                        );
                    });
                })
                .unwrap();

                // Also verify Mini `expand_quick_with_taints()` materializes pending clears atomically!
                let lock_in3 = Arc::new(Barrier::new(2));
                let lock_out3 = Arc::new(Barrier::new(2));
                let li3 = lock_in3.clone();
                let lo3 = lock_out3.clone();
                let sq3 = sqlite_file.clone();
                let locker3 = std::thread::spawn(move || {
                    let conn = rusqlite::Connection::open(&sq3).unwrap();
                    conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
                    li3.wait();
                    lo3.wait();
                    let _ = conn.execute_batch("ROLLBACK;");
                });
                lock_in3.wait();
                cx.update_window(win, |_, _, cx| {
                    app.update(cx, |s, _| {
                        let _ = s
                            .local
                            .as_ref()
                            .unwrap()
                            .quarantine_all_except_unresolved_minutes();
                        assert!(s.local.as_ref().unwrap().has_pending_unresolved_clears());
                    });
                })
                .unwrap();
                lock_out3.wait();
                locker3.join().unwrap();
                cx.update_window(win, |_, _, cx| {
                    app.update(cx, |s, _| {
                        let db = s.local.as_ref().unwrap();
                        let _ = db
                            .expand_quick_with_taints(
                                "",
                                None,
                                "mini-expanded-draft",
                                &crate::store::taints::TaintSet::public(),
                            )
                            .unwrap();
                        assert!(
                            !db.has_pending_unresolved_clears(),
                            "R31: expand_quick_with_taints() MUST materialize pending clear atomically!"
                        );
                    });
                })
                .unwrap();
            }

            // Crash snapshot without manual flush or Remote save!
            {
                let crash_dir = private_test_dir();
                for suffix in ["", "-wal", "-shm"] {
                    let src = db_path.join(format!("conversations.sqlite3{suffix}"));
                    if src.exists() {
                        std::fs::copy(
                            &src,
                            crash_dir
                                .path()
                                .join(format!("conversations.sqlite3{suffix}")),
                        )
                        .unwrap();
                    }
                }
                let reopened = Store::open(crash_dir.path()).unwrap();
                assert!(
                    !reopened
                        .receiver_grants(&rec_a)
                        .unwrap()
                        .permits_category(&rec_a, DataCategory::LocalFilesDisclosure)
                );
                assert!(
                    reopened
                        .receiver_grants(&rec_m)
                        .unwrap()
                        .permits_category(&rec_m, DataCategory::LocalFilesDisclosure)
                );
            }
            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, _| {
                    s.local = None;
                });
            })
            .unwrap();
        }

        // Scenario 4 (`R30-P2 #1` — idle-unlock scheduled deferred timer regression):
        // Contended clear -> assert `deferred_flush_scheduled == true` -> release lock ->
        // advance GPUI clock with ZERO user writes and ZERO manual flush calls ->
        // timer fires automatically and durably persists revocation!
        {
            let dir = private_test_dir();
            let db_path = dir.path().to_path_buf();
            let sqlite_file = db_path.join("conversations.sqlite3");
            let (win, app) = fixture_with_store(cx, Store::open(&db_path).unwrap(), false);
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.base.update(cx, |i, cx| i.set_value(local_base, w, cx));
                    s.model.update(cx, |i, cx| i.set_value("local-a", w, cx));
                    s.settings(true, w, cx);
                    let db = s.local.as_ref().unwrap();
                    seed_pinned_minutes(db);
                    db.grant_receiver_category(&rec_a, DataCategory::LocalFilesDisclosure)
                        .unwrap();
                    db.grant_receiver_category(&rec_m, DataCategory::LocalFilesDisclosure)
                        .unwrap();
                });
            })
            .unwrap();

            let lock_in = Arc::new(Barrier::new(2));
            let lock_out = Arc::new(Barrier::new(2));
            let li = lock_in.clone();
            let lo = lock_out.clone();
            let sq = sqlite_file.clone();
            let locker = std::thread::spawn(move || {
                let conn = rusqlite::Connection::open(&sq).unwrap();
                conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
                li.wait();
                lo.wait();
                let _ = conn.execute_batch("ROLLBACK;");
            });
            lock_in.wait();
            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, cx| {
                    s.clear_connection(cx);
                    assert!(s.local.as_ref().unwrap().has_pending_unresolved_clears());
                    assert!(
                        s.deferred_flush_scheduled,
                        "R30-P2: Contended clear_connection MUST actually schedule deferred flush timer!"
                    );
                });
            })
            .unwrap();
            lock_out.wait();
            locker.join().unwrap();

            // Advance GPUI clock without ANY manual flush or DB write!
            cx.background_executor
                .advance_clock(std::time::Duration::from_millis(60));
            cx.run_until_parked();

            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, _| {
                    assert!(
                        !s.local.as_ref().unwrap().has_pending_unresolved_clears(),
                        "R30-P2: Scheduled deferred timer MUST reconcile idle unlock automatically!"
                    );
                });
            })
            .unwrap();
            {
                let crash_dir = private_test_dir();
                for suffix in ["", "-wal", "-shm"] {
                    let src = db_path.join(format!("conversations.sqlite3{suffix}"));
                    if src.exists() {
                        std::fs::copy(
                            &src,
                            crash_dir
                                .path()
                                .join(format!("conversations.sqlite3{suffix}")),
                        )
                        .unwrap();
                    }
                }
                let reopened = Store::open(crash_dir.path()).unwrap();
                assert!(
                    !reopened
                        .receiver_grants(&rec_a)
                        .unwrap()
                        .permits_category(&rec_a, DataCategory::LocalFilesDisclosure)
                );
                assert!(
                    reopened
                        .receiver_grants(&rec_m)
                        .unwrap()
                        .permits_category(&rec_m, DataCategory::LocalFilesDisclosure)
                );
            }
            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, _| {
                    s.local = None;
                });
            })
            .unwrap();
        }

        // Scenario 5 (`R30-P1-01` — keyboard `Quit` action dispatched during contention):
        // Dispatching the real `Quit` action while SQLite is locked MUST refuse exit;
        // once unlocked, dispatching `Quit` drains revocations durably and quits!
        {
            use gpui_kit::test::TestWindowExt;
            let dir = private_test_dir();
            let db_path = dir.path().to_path_buf();
            let sqlite_file = db_path.join("conversations.sqlite3");
            let (win, app) = fixture_with_store(cx, Store::open(&db_path).unwrap(), false);
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                app.update(cx, |s, cx| {
                    s.base.update(cx, |i, cx| i.set_value(local_base, w, cx));
                    s.model.update(cx, |i, cx| i.set_value("local-a", w, cx));
                    s.settings(true, w, cx);
                    let db = s.local.as_ref().unwrap();
                    seed_pinned_minutes(db);
                    db.grant_receiver_category(&rec_a, DataCategory::LocalFilesDisclosure)
                        .unwrap();
                    db.grant_receiver_category(&rec_m, DataCategory::LocalFilesDisclosure)
                        .unwrap();
                });
            })
            .unwrap();

            let lock_in = Arc::new(Barrier::new(2));
            let lock_out = Arc::new(Barrier::new(2));
            let li = lock_in.clone();
            let lo = lock_out.clone();
            let sq = sqlite_file.clone();
            let locker = std::thread::spawn(move || {
                let conn = rusqlite::Connection::open(&sq).unwrap();
                conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
                li.wait();
                lo.wait();
                let _ = conn.execute_batch("ROLLBACK;");
            });
            lock_in.wait();
            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, cx| {
                    s.clear_connection(cx);
                    s.notice.clear();
                    assert!(s.local.as_ref().unwrap().has_pending_unresolved_clears());
                });
            })
            .unwrap();
            cx.dispatch_action(win, crate::Quit);
            cx.run_until_parked();
            app.read_with(cx, |s, _| {
                assert!(
                    !s.quit_accepted_for_test,
                    "R30-P1-01: Real Quit action MUST NOT accept exit while pending revocation cannot commit!"
                );
                assert!(
                    s.notice.contains("退出"),
                    "R30-P1-01: Real Quit handler MUST report shutdown refusal notice, got {:?}",
                    s.notice
                );
                assert!(s.local.as_ref().unwrap().has_pending_unresolved_clears());
            });
            lock_out.wait();
            locker.join().unwrap();

            cx.dispatch_action(win, crate::Quit);
            cx.run_until_parked();
            app.read_with(cx, |s, _| {
                assert!(
                    s.quit_accepted_for_test,
                    "R30-P1-01: Real Quit action MUST commit revocations and accept exit once SQLite unlocks!"
                );
                assert!(!s.local.as_ref().unwrap().has_pending_unresolved_clears());
            });
            cx.update_window(win, |_, _, cx| {
                app.update(cx, |s, _| {
                    s.local = None;
                });
            })
            .unwrap();

            let reopened = Store::open(&db_path).unwrap();
            assert!(
                !reopened
                    .receiver_grants(&rec_a)
                    .unwrap()
                    .permits_category(&rec_a, DataCategory::LocalFilesDisclosure)
            );
            assert!(
                reopened
                    .receiver_grants(&rec_m)
                    .unwrap()
                    .permits_category(&rec_m, DataCategory::LocalFilesDisclosure)
            );
        }
    }
}
