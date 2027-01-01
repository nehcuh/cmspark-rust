//! Compact GPUI window for desktop quick chat and the paired overlay.
//! Only the paired route owns an extension composer lease.
use super::*;
use component::{
    Disableable,
    button::{Button, ButtonVariants},
    h_flex,
    input::Textarea,
    v_flex,
};
use uuid::Uuid;
mod agent;
#[cfg(test)]
mod agent_tests;
#[cfg(target_os = "macos")]
mod apps;
mod composer;
mod expand;
mod models;
mod tools;
use crate::{Delivery, Prepared};
use agent::{QuickIntent, WebReview};
mod files;
pub(crate) use files::prepare as prepare_local_files;
mod projects;
mod recent;
mod voice;
use component::Sizable;
use recent::icon;
const SPLIT_WIDTH: f32 = 674.;
const SIDEBAR_WIDTH: f32 = 264.;
const HISTORY_LIMIT: usize = 12;

use gpui_kit::{
    PromptButton, PromptLevel, ScrollHandle, base::TestSupportExt, prelude::FluentBuilder,
};
#[derive(PartialEq)]
enum Source {
    Desktop {
        delivery: Delivery,
        thread: String,
        files: Option<Uuid>,
        project: Option<(String, Option<i64>)>,
    },
    Panel {
        fingerprint: String,
        epoch: u64,
    },
}

pub(super) struct Consent {
    endpoint: inference::Endpoint,
    source: Source,
    model: String,
    draft: String,
    last: Option<String>,
    started: std::time::Instant,
}

impl Consent {
    fn check(
        approved: Option<Self>,
        source: Source,
        endpoint: &inference::Endpoint,
        model: &str,
        body: &str,
        last: impl FnOnce() -> Result<Option<String>>,
    ) -> Result<Option<Self>> {
        if let Some(a) = approved {
            if a.started.elapsed() > Duration::from_secs(60)
                || a.source != source
                || a.draft != body
                || a.last != last()?
                || a.model != model
                || !a.endpoint.same_connection(endpoint)
            {
                return Err("模型、授权或内容已变化，请重新核对。".into());
            }
        } else if endpoint.provider() != inference::Provider::Local {
            return Ok(Some(Self {
                endpoint: endpoint.clone(),
                source,
                model: model.into(),
                draft: body.into(),
                last: last()?,
                started: std::time::Instant::now(),
            }));
        }
        Ok(None)
    }
}
type RecentCache = Option<(String, usize, Vec<store::host_threads::Recent>, bool)>;

pub(crate) struct Overlay {
    quick: bool,
    web: Option<WebReview>,
    models: Option<models::Picker>,
    tools: Option<tools::Picker>,
    #[cfg(target_os = "macos")]
    app_picker: Option<crate::ui::app_turn::Picker>,
    recent: bool,
    compact_size: Option<Size<Pixels>>,
    import: Option<files::Import>,
    voice: Option<voice::Session>,
    projects: Option<projects::Picker>,
    history_limit: usize,
    recent_focus: FocusHandle,
    focus_handle: FocusHandle,
    recent_filter: Entity<InputState>,
    recent_page: usize,
    last_recent: std::cell::RefCell<RecentCache>,
    last_recent_idle: std::cell::Cell<Option<i64>>,
    waiting: bool,
    workspace: WeakEntity<Workspace>,
    token: Uuid,
    thread: String,
    pub(crate) input: Entity<TextareaState>,
    scroll: ScrollHandle,
    last_size: usize,
    plain_enter: bool,
    error: String,
    _subscriptions: Vec<Subscription>,
}
impl Workspace {
    pub(super) fn submit_overlay(
        &mut self,
        token: Uuid,
        thread: &str,
        body: &str,
        stop: bool,
        approved: Option<Consent>,
        cx: &mut Context<Self>,
    ) -> Result<Option<Consent>> {
        if self.studio.quitting
            || self
                .host
                .overlay
                .as_ref()
                .is_none_or(|(id, current)| *id != token || current != thread)
            || !self.host.browser.in_overlay(thread)
            || self.host.peers.is_empty()
        {
            return Err("浮窗已关闭，请返回侧栏。".into());
        }
        if stop {
            let active = {
                let db = self.local.as_ref().ok_or("对话不可用")?;
                db.run_ticket_for_public_id(thread)
            };
            if let Some((ticket, id)) = active {
                if !self
                    .host
                    .live
                    .get(&ticket)
                    .is_some_and(Live::extension_managed)
                {
                    return Err("请在主窗口停止该任务。".into());
                }
                let abort_res = self.abort_host_turn(ticket, id, None, true, true);
                self.reconcile_committed_deferred_not_dispatched(cx);
                self.ensure_deferred_flush_if_needed(cx);
                cx.notify();
                abort_res?;
            }
            return Ok(None);
        }
        let db = self.local.as_ref().ok_or("对话不可用")?;
        let id = db.host_id(thread, false)?;
        if body.trim().is_empty() {
            return Err("请输入消息".into());
        }
        if self.host.parsing_for(thread) {
            return Err("请等待附件传输完成。".into());
        }
        let scope = self.host_scope(id, &json!({"thread_id":thread}))?;
        if db.ticket_for(id).is_some() {
            return Err("本轮仍在生成，请先停止。".into());
        }
        if let Some(prompt) = Consent::check(
            approved,
            Source::Panel {
                fingerprint: scope.fingerprint,
                epoch: self.host.remote_epoch,
            },
            &scope.endpoint,
            &scope.model,
            body,
            || db.last_message_id(id),
        )? {
            return Ok(Some(prompt));
        }
        let db = self.local.as_mut().ok_or("对话不可用")?;
        let extra_taint = scope.context_taints;
        let req = db
            .host_begin_with_taint(id, body, None, None, extra_taint)?
            .with_reference(
                scope
                    .context
                    .as_ref()
                    .and_then(|ctx| ctx["content"].as_str()),
            );
        self.host.track(db, req.ticket, None, false);
        if let Some(live) = self.host.live.get_mut(&req.ticket) {
            live.overlay = true;
        }
        self.run_text_as(req, scope.endpoint, scope.model, vec![]);
        self.refresh(cx);
        cx.notify();
        Ok(None)
    }

    pub(crate) fn stop_quick_active_turn(
        &mut self,
        _thread: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        // Resolve `(ticket, thread_row)` purely in memory BEFORE touching SQLite (`R9-P1-01`)
        // so even an EXCLUSIVE SQLite lock cannot prevent Mini Stop from cancelling immediately,
        // and strictly cancel ONLY Mini's own `quick.ticket` (never a foreign window's turn).
        let active_in_memory = {
            let db = self.local.as_ref().ok_or("对话不可用")?;
            let quick = &self.studio.quick;
            if quick.running(db) {
                quick
                    .ticket
                    .and_then(|tk| db.run_thread_for_ticket(tk).map(|row| (tk, row)))
            } else {
                None
            }
        };
        if let Some((ticket, id)) = active_in_memory {
            #[cfg(target_os = "macos")]
            if self.live_app().is_some_and(|a| a.ticket == ticket) {
                self.stop_app(ticket, cx);
                return Ok(());
            }
            let abort_res = self.abort_host_turn(ticket, id, None, true, true);
            self.host.research_status.remove(&ticket);
            self.reconcile_committed_deferred_not_dispatched(cx);
            self.ensure_deferred_flush_if_needed(cx);
            self.update_menu();
            cx.notify();
            abort_res?;
        }
        Ok(())
    }

    fn submit_quick(
        &mut self,
        editor: &Overlay,
        body: &str,
        intent: QuickIntent,
        explicit_text: bool,
        approved: Option<Consent>,
        cx: &mut Context<Self>,
    ) -> Result<Option<Consent>> {
        let (thread, token) = (editor.thread.as_str(), editor.token);
        if intent != QuickIntent::Stop
            && (self.host.research_consent_indeterminate
                || self.host.pending_research_flags_refresh)
        {
            self.sync_research_flags();
            if !self.host.research_consent_indeterminate
                && !self.host.pending_research_flags_refresh
            {
                cx.notify();
            }
        }
        let quick = &self.studio.quick;
        if self.studio.quitting || quick.token != Some(token) || quick.thread != thread {
            return Err("快速对话已切换。".into());
        }
        if intent == QuickIntent::Stop {
            self.stop_quick_active_turn(thread, cx)?;
            return Ok(None);
        }
        if (body.trim().is_empty() && quick.files.is_none()) || body.len() > 128 * 1024 {
            return Err("请输入消息或添加附件，文字限 128 KB。".into());
        }
        if quick.has_missing() {
            return Err("请重新选择附件，或明确选择不再附上这些文件。".into());
        }
        let last = self.quick_scope(cx)?;
        let endpoint = self.active_endpoint()?;
        let db = self.local.as_ref().ok_or("对话不可用")?;
        if let Some(files) = &quick.files {
            files.validate_for(db, &endpoint)?;
        }
        let project = if let Some(p) = &quick.project {
            let (revision, projects) = db.quick_projects()?;
            if revision != p.revision
                || !projects
                    .iter()
                    .any(|(id, name)| *id == p.id && *name == p.name)
            {
                return Err("项目已变化，请重新选择。".into());
            }
            Some((p.id.clone(), Some(revision)))
        } else if !thread.is_empty() {
            db.quick_project(thread)?.map(|(id, _)| (id, None))
        } else {
            None
        };
        let QuickIntent::Send(delivery) = intent else {
            return Err("请重新选择操作。".into());
        };
        if quick.files.is_some() && delivery != Delivery::Text {
            return Err("请先移除附件，或选择仅发送对话。".into());
        }
        let plan = match delivery {
            Delivery::Text => Prepared::Text,
            Delivery::Automatic => {
                let check_taints = self.compute_context_taints(
                    Some(thread),
                    &quick.draft_taints,
                    &crate::store::taints::TaintSet::public(),
                );
                let has_non_public =
                    quick.files.is_some() || self.thread_has_non_public_materials(Some(thread));
                match self.evaluate_task_route(
                    super::coordinator::TaskMode::Auto,
                    super::research::ResearchSurface::Mini,
                    body,
                    &endpoint,
                    &self.chosen,
                    &check_taints,
                    has_non_public,
                ) {
                    super::coordinator::RouteDecision::Execute {
                        domain: super::coordinator::TrustDomain::IsolatedCdp,
                        initial_public_url,
                        ..
                    } => Prepared::IsolatedCdp(initial_public_url),
                    super::coordinator::RouteDecision::Execute {
                        domain:
                            super::coordinator::TrustDomain::PublicResearch
                            | super::coordinator::TrustDomain::ChatOnly,
                        ..
                    } => Prepared::Text,
                    super::coordinator::RouteDecision::RequireChromeEscalation {
                        reason, ..
                    }
                    | super::coordinator::RouteDecision::Deny { reason, .. } => return Err(reason),
                    super::coordinator::RouteDecision::Execute { .. } => Prepared::Text,
                }
            }
            Delivery::PublicBrowse => {
                let check_taints = self.compute_context_taints(
                    Some(thread),
                    &quick.draft_taints,
                    &crate::store::taints::TaintSet::public(),
                );
                let has_non_public =
                    quick.files.is_some() || self.thread_has_non_public_materials(Some(thread));
                match self.evaluate_task_route(
                    super::coordinator::TaskMode::PublicBrowse,
                    super::research::ResearchSurface::Mini,
                    body,
                    &endpoint,
                    &self.chosen,
                    &check_taints,
                    has_non_public,
                ) {
                    super::coordinator::RouteDecision::Execute {
                        domain: super::coordinator::TrustDomain::IsolatedCdp,
                        initial_public_url,
                        ..
                    } => Prepared::IsolatedCdp(initial_public_url),
                    super::coordinator::RouteDecision::Execute {
                        domain: super::coordinator::TrustDomain::PublicResearch,
                        ..
                    } => Prepared::PublicResearch(None),
                    super::coordinator::RouteDecision::RequireChromeEscalation {
                        reason, ..
                    }
                    | super::coordinator::RouteDecision::Deny { reason, .. } => return Err(reason),
                    super::coordinator::RouteDecision::Execute { .. } => {
                        return Err("公开浏览模式无法使用非公开引擎。".into());
                    }
                }
            }
            Delivery::Chrome => {
                let Some(web) = editor.web.as_ref().filter(|web| web.current(self, thread)) else {
                    return Err("浏览器或模型已变化，请重新选择「当前页」。".into());
                };
                Prepared::Chrome(self.quick_web_plan(&endpoint, thread, body)?, web.suggested)
            }
            #[cfg(target_os = "macos")]
            Delivery::App => Prepared::App(self.quick_app_plan(
                &endpoint,
                editor.app_picker.as_ref().ok_or("请先选择应用。")?,
            )?),
        };
        let source = Source::Desktop {
            delivery,
            thread: thread.into(),
            files: quick.files.as_ref().map(|f| f.selection),
            project,
        };
        if let Some(prompt) =
            Consent::check(approved, source, &endpoint, &self.chosen, body, || Ok(last))?
        {
            return Ok(Some(prompt));
        }
        self.send_quick(body, endpoint, delivery, plan, explicit_text, cx)?;
        Ok(None)
    }
    pub(super) fn open_overlay(&mut self, thread: &str, cx: &mut Context<Self>) -> Result<()> {
        if let Some((_, current)) = &self.host.overlay
            && self.host.browser.in_overlay(current)
        {
            return Err("请先关闭已打开的对话浮窗".into());
        }
        let frames = self.host.browser.take_overlay(thread)?;
        self.host.send_all(frames);
        self.reap_loops();
        self.reap_workers(None);
        let token = Uuid::new_v4();
        let thread = thread.to_owned();
        self.host.overlay = Some((token, thread.clone()));
        self.open_compact_chat(token, thread, false, cx);
        Ok(())
    }

    pub(crate) fn open_compact_chat(
        &mut self,
        token: Uuid,
        thread: String,
        quick: bool,
        cx: &mut Context<Self>,
    ) {
        let draft = quick.then(|| self.studio.quick.draft.clone());
        let weak = cx.weak_entity();
        let opts = WindowOptions {
            show: !cfg!(feature = "snapshot"),
            titlebar: Some(TitlebarOptions {
                title: Some("CMspark · 快速对话".into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                if quick {
                    size(px(490.), px(574.))
                } else {
                    size(px(432.), px(518.))
                },
                cx,
            ))),
            window_min_size: Some(size(px(345.), px(332.))),
            ..Default::default()
        };
        let plain_enter = self.plain_enter;
        let opened = gpui_kit::open_window(opts, cx, move |w, cx| {
            let recent_filter =
                cx.new(|cx| InputState::new(w, cx).placeholder("搜索 ID、标题、项目、分组或标签"));
            let input = cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(2, 5)
                    .submit_on_enter(plain_enter)
                    .placeholder(if quick {
                        "输入消息，或添加附件…"
                    } else {
                        "继续对话…"
                    })
            });
            if let Some(draft) = draft.filter(|s| !s.is_empty()) {
                input.update(cx, |i, cx| i.set_value(draft, w, cx));
            }
            cx.new(|cx: &mut Context<Overlay>| {
                let mut subs = vec![cx.subscribe_in(&input, w, |overlay, _, e, w, cx| {
                    if overlay.quick
                        && matches!(e, InputEvent::Change)
                        && !overlay.input.read(cx).is_composing()
                    {
                        if overlay.error == crate::ime::FINISH {
                            overlay.error.clear();
                        }
                        let _ = overlay.workspace.update(cx, |s, cx| {
                            if s.studio.quick.token == Some(overlay.token) {
                                // Retain `draft_taints` across live edits/deletes so Ctrl+Z
                                // undo cannot restore private text as public (R3-P0-01).
                                s.studio
                                    .quick
                                    .edit_draft(overlay.input.read(cx).value().to_string());
                                s.checkpoint_mini_later(cx);
                            }
                        });
                        cx.notify();
                    }
                    if matches!(
                        e,
                        InputEvent::PressEnter {
                            shift: false,
                            secondary
                        } if *secondary!=overlay.plain_enter
                    ) {
                        let running = overlay.running(cx);
                        if !overlay.quick || !running {
                            overlay.submit(running, None, w, cx);
                        }
                    }
                })];
                subs.push(crate::ime::protect(&input, cx));
                subs.push(crate::ime::observe(&input, cx));
                if quick {
                    subs.push(
                        cx.subscribe_in(&recent_filter, w, |overlay, _, event, _, cx| {
                            if matches!(event, InputEvent::Change) {
                                overlay.recent_page = 0;
                                overlay.error.clear();
                                cx.notify();
                            }
                        }),
                    );
                }
                if let Some(owner) = weak.upgrade() {
                    subs.push(cx.observe_in(&owner, w, |overlay, owner, w, cx| {
                        let (plain, mode, mode_epoch) = {
                            let s = owner.read(cx);
                            (
                                s.plain_enter,
                                s.host.quick_task_mode,
                                s.host.quick_mode_epoch,
                            )
                        };
                        if plain != overlay.plain_enter {
                            overlay.plain_enter = plain;
                            overlay
                                .input
                                .update(cx, |input, cx| input.set_submit_on_enter(plain, cx));
                        }
                        // Only a change to this composer's intent invalidates its review.
                        if mode != crate::host::coordinator::TaskMode::MyChrome
                            && overlay
                                .web
                                .as_ref()
                                .is_some_and(|r| r.task_mode_epoch != mode_epoch)
                        {
                            overlay.web = None;
                        }
                        if !overlay.owns(cx) {
                            w.remove_window();
                        } else {
                            cx.notify();
                        }
                    }));
                }
                let owner = weak.clone();
                subs.push(cx.on_release(move |_, cx| {
                    cx.defer(move |cx| {
                        let _ = owner.update(cx, |app, cx| {
                            if quick {
                                #[cfg(target_os = "macos")]
                                if app.studio.quick.token == Some(token)
                                    && let Some(db) = app.local.as_ref()
                                    && app.studio.quick.running(db)
                                    && let Ok(row) = db.host_id(&app.studio.quick.thread, false)
                                    && let Some(ticket) = db.ticket_for(row)
                                    && app.live_app().is_some_and(|active| active.ticket == ticket)
                                {
                                    app.stop_app(ticket, cx);
                                }
                                app.studio.quick.release(token);
                            } else {
                                app.release_overlay(token, cx);
                            }
                        });
                    });
                }));
                input.update(cx, |i, cx| i.focus(w, cx));
                Overlay {
                    quick,
                    web: None,
                    models: None,
                    tools: None,
                    #[cfg(target_os = "macos")]
                    app_picker: None,
                    recent: false,
                    compact_size: None,
                    import: None,
                    voice: None,
                    projects: None,
                    history_limit: HISTORY_LIMIT,
                    recent_focus: cx.focus_handle(),
                    focus_handle: cx.focus_handle().tab_stop(false),
                    recent_filter,
                    recent_page: 0,
                    last_recent: std::cell::RefCell::new(None),
                    last_recent_idle: std::cell::Cell::new(None),
                    workspace: weak,
                    waiting: false,
                    token,
                    thread,
                    input,
                    plain_enter,
                    scroll: ScrollHandle::new(),
                    last_size: 0,
                    error: String::new(),
                    _subscriptions: subs,
                }
            })
        });
        cx.spawn(async move |this, cx| match opened.await {
            Err(_) => {
                let _ = this.update(cx, |s, cx| {
                    if quick {
                        s.studio.quick.release(token);
                    } else {
                        s.release_overlay(token, cx);
                    }
                    s.notice = "无法打开对话浮窗".into();
                });
            }
            Ok((handle, view)) => {
                let _ = handle.update(cx, |_, w, cx| {
                    if !view.read(cx).owns(cx) {
                        w.remove_window();
                    } else if quick {
                        let _ = view.read(cx).workspace.clone().update(cx, |s, _| {
                            s.studio.quick.window = Some(handle);
                        });
                        if !cfg!(feature = "snapshot") {
                            menu::raise(w, cx);
                        }
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }
    pub(super) fn drop_overlay(&mut self) {
        self.host.overlay = None;
        let frames = self.host.browser.disconnect(0);
        self.host.send_all(frames);
    }
    fn release_overlay(&mut self, token: Uuid, cx: &mut Context<Self>) {
        if self
            .host
            .overlay
            .as_ref()
            .is_some_and(|(id, _)| *id == token)
        {
            self.drop_overlay();
            cx.notify();
        }
    }
    pub fn panel_owns_input(&self) -> bool {
        self.host.overlay.as_ref().is_none_or(|(_, thread)| {
            !self.host.browser.in_overlay(thread)
                || self
                    .local
                    .as_ref()
                    .is_none_or(|db| db.selected_public_id_cached() != Some(thread.as_str()))
        })
    }
}
impl Overlay {
    #[cfg(test)]
    pub(crate) fn new_for_test(
        workspace: WeakEntity<Workspace>,
        token: Uuid,
        thread: String,
        quick: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextareaState::new(w, cx));
        let recent_filter = cx.new(|cx| InputState::new(w, cx));
        Self {
            quick,
            web: None,
            models: None,
            tools: None,
            #[cfg(target_os = "macos")]
            app_picker: None,
            recent: false,
            compact_size: None,
            import: None,
            voice: None,
            projects: None,
            history_limit: HISTORY_LIMIT,
            recent_focus: cx.focus_handle(),
            focus_handle: cx.focus_handle().tab_stop(false),
            recent_filter,
            recent_page: 0,
            last_recent: std::cell::RefCell::new(None),
            last_recent_idle: std::cell::Cell::new(None),
            waiting: false,
            workspace,
            token,
            thread,
            input,
            scroll: ScrollHandle::new(),
            last_size: 0,
            plain_enter: true,
            error: String::new(),
            _subscriptions: Vec::new(),
        }
    }
    #[cfg(test)]
    pub(crate) fn show_recent_for_test(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.show_recent(w, cx);
    }
    #[cfg(test)]
    pub(crate) fn trigger_stop_for_test(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.submit(true, None, w, cx);
    }
    #[cfg(test)]
    pub(crate) fn is_running_for_test(&self, cx: &App) -> bool {
        self.running(cx)
    }
    #[cfg(test)]
    pub(crate) fn owns_for_test(&self, cx: &App) -> bool {
        self.owns(cx)
    }
    fn owns(&self, cx: &App) -> bool {
        self.workspace.upgrade().is_some_and(|owner| {
            let app = owner.read(cx);
            if self.quick {
                return !app.studio.quitting && app.studio.quick.token == Some(self.token);
            }
            !app.studio.quitting
                && app
                    .host
                    .overlay
                    .as_ref()
                    .is_some_and(|(id, th)| *id == self.token && th == &self.thread)
                && app.host.browser.in_overlay(&self.thread)
                && app.local.as_ref().is_some_and(|db| {
                    db.run_ticket_for_public_id(&self.thread).is_some()
                        || db.with_nonblocking_busy_timeout_ref(|db| {
                            match db.host_id(&self.thread, false) {
                                Ok(_) => true,
                                // Treat transient SQLite contention as still owned (`R11-P2-01`)
                                // so the production observer never closes the overlay and discards
                                // a user's draft after Stop removes the active ticket!
                                Err(e) => {
                                    e.contains("database is locked")
                                        || e.contains("database is busy")
                                }
                            }
                        })
                })
        })
    }
    fn owns_stop(&self, cx: &App) -> bool {
        // Pure in-memory Stop ownership check (ZERO SQLite I/O — `R10-P1-01`) so
        // `BEGIN EXCLUSIVE` can NEVER cause the overlay Stop button or shortcut to exit early!
        self.workspace.upgrade().is_some_and(|owner| {
            let app = owner.read(cx);
            if self.quick {
                return !app.studio.quitting && app.studio.quick.token == Some(self.token);
            }
            !app.studio.quitting
                && app
                    .host
                    .overlay
                    .as_ref()
                    .is_some_and(|(id, th)| *id == self.token && th == &self.thread)
                && app.host.browser.in_overlay(&self.thread)
                && app.local.is_some()
        })
    }
    fn running_ticket(&self, cx: &App) -> Option<u64> {
        // Keep Stop available even while the database is locked.
        let owner = self.workspace.upgrade()?;
        let app = owner.read(cx);
        let db = app.local.as_ref()?;
        if self.quick {
            let quick = &app.studio.quick;
            return quick.ticket.filter(|_| quick.running(db));
        }
        db.run_ticket_for_public_id(&self.thread)
            .map(|(ticket, _)| ticket)
    }
    fn running(&self, cx: &App) -> bool {
        self.running_ticket(cx).is_some()
    }
    #[cfg(test)]
    pub(crate) fn web_review_active_for_test(&self) -> bool {
        self.web.is_some()
    }

    fn submit(
        &mut self,
        stop: bool,
        approved: Option<Consent>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.send_as(stop, approved, false, w, cx);
    }

    fn resolve_own_confirmation(
        &mut self,
        id: &str,
        allow: bool,
        stop: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.owns_stop(cx) {
            return;
        }
        if let Some(owner) = self.workspace.upgrade() {
            let current = owner.update(cx, |app, cx| {
                if (!self.quick || app.studio.quick.thread == self.thread)
                    && !self.thread.is_empty()
                    && !app.disconnected
                    && app
                        .host
                        .pending_confirmations(Some(&self.thread))
                        .iter()
                        .any(|item| item.confirmation_id == id)
                {
                    app.resolve_desktop_confirmation_click(id, allow, stop, cx);
                    true
                } else {
                    false
                }
            });
            if !current {
                self.error = "请求已处理、已过期或连接与对话已变化，请重新核对。".into();
            }
            cx.notify();
        }
    }

    /// Unified inline approval card mirrored in Mini Quick Chat (`DESIGN.md:66,118`),
    /// sharing the exact same single-winner settlement path as the main window.
    fn approval_card(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let owner = self.workspace.upgrade()?;
        let app = owner.read(cx);
        let active_thread = (!self.thread.is_empty()
            && self.owns_stop(cx)
            && (!self.quick || app.studio.quick.thread == self.thread)
            && !app.disconnected)
            .then_some(self.thread.as_str());
        let inbox = app.confirmation_inbox(active_thread)?;
        let mut group = v_flex()
            .id("mini-approval-card")
            .test_support()
            .w_full()
            .flex_none()
            .gap_1();
        let count = inbox.others.len();
        if count > 0 {
            let mut links = v_flex()
                .id("mini-confirm-others")
                .test_support()
                .w_full()
                .max_h(px(if inbox.current.is_some() { 46. } else { 96. }))
                .overflow_y_scroll()
                .gap_1();
            for other in inbox.others {
                let title = app.confirmation_title(&other.thread);
                let id = other.confirmation_id.clone();
                links = links.child(
                    v_flex()
                        .id(SharedString::from(format!("mini-request-{id}")))
                        .flex_none()
                        .child(
                            Button::new(SharedString::from(format!(
                                "mini-confirm-open-{}",
                                other.thread
                            )))
                            .xsmall()
                            .label(format!("主窗口查看 · {title}"))
                            .on_click(cx.listener(
                                move |s, _, _, cx| {
                                    let Some(owner) = s.workspace.upgrade() else {
                                        return;
                                    };
                                    let main = owner.read(cx).studio.main_handle;
                                    if main
                                        .update(cx, |_, w, cx| {
                                            owner.update(cx, |app, cx| {
                                                app.open_confirmation_origin(&id, w, cx)
                                            });
                                            menu::raise(w, cx);
                                        })
                                        .is_err()
                                    {
                                        s.error = "主窗口不可用，尚未处理请求。".into();
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                        .child(div().text_size(px(11.5)).child(other.effect())),
                );
            }
            group = group
                .child(
                    div()
                        .text_size(px(11.5))
                        .child(format!("其他对话有 {count} 项待确认")),
                )
                .child(links);
        }
        let Some(item) = inbox.current else {
            return Some(group.into_any_element());
        };
        let title = app.confirmation_title(&item.thread);
        let effect = item.effect();
        let cid_allow = item.confirmation_id.clone();
        let cid_deny = item.confirmation_id.clone();
        let cid_stop = item.confirmation_id.clone();
        let allow_disabled = item.requires_takeover || item.requires_image_review;
        let allow_label = if item.requires_takeover {
            "需人工接管"
        } else if item.requires_image_review {
            "请在确认中心看图"
        } else {
            "允许本次"
        };
        let t = cx.theme();
        let dark = t.is_dark();
        let risk_color = if item.requires_takeover {
            crate::ui::semantic_danger(dark)
        } else {
            crate::ui::semantic_warning(dark)
        };
        // Render the immutable receiver bound to the pending confirmation (`P1-A`),
        // never substituting the current workspace selection.
        let receiver_label = item
            .receiver_label
            .unwrap_or_else(|| "尚未绑定模型接收方".to_owned());
        let risk_badge_text = if item.requires_takeover {
            "需人工接管"
        } else if item.requires_image_review {
            "需看图核对"
        } else {
            "需确认"
        };
        let mut card = v_flex()
            .id(SharedString::from(format!(
                "mini-decision-{}",
                item.confirmation_id
            )))
            .test_support()
            .flex_none()
            .w_full()
            .rounded(px(14.))
            .border_2()
            .border_color(t.ring)
            .bg(t.accent)
            .gap_1()
            .px_2p5()
            .py_2()
            .child(
                h_flex()
                    .w_full()
                    .gap_1p5()
                    .flex_wrap()
                    .items_center()
                    .child(
                        icon(if item.requires_takeover {
                            "triangle-alert"
                        } else {
                            "shield"
                        })
                        .size(px(14.))
                        .text_color(risk_color),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(6.))
                            .bg(t.background)
                            .border_1()
                            .border_color(risk_color)
                            .text_color(risk_color)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(risk_badge_text),
                    )
                    .child(
                        div()
                            .id("mini-confirm-header")
                            .test_support()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(div().text_size(px(11.5)).child(effect)),
            );
        // Place immutable receiver FIRST inside the bounded scrollable details region
        // (`P1-A`, `P2-D`, `R4-P2-3`) so it is immediately visible at scroll=0 while even an
        // arbitrarily long wrapping receiver/URL/preview can NEVER push the 3 approval buttons
        // out of the minimum `345x332` viewport.
        let scroll_hint = if item.preview.lines().count() > 2 || item.preview.chars().count() > 72 {
            " · 滚动查看详情"
        } else {
            ""
        };
        let mut details = v_flex()
            .id("mini-confirm-details")
            .test_support()
            .w_full()
            .max_h(px(if count == 0 { 88. } else { 48. }))
            .overflow_y_scroll()
            .gap_1()
            .child(
                div()
                    .id("mini-confirm-receiver")
                    .test_support()
                    .flex_none()
                    .line_height(px(16.))
                    .text_size(px(11.5))
                    .text_color(t.secondary_foreground)
                    .child(format!("接收方 · {receiver_label}{scroll_hint}")),
            );
        if let Some(url) = item.display_url {
            details = details.child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .line_height(px(17.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("目标页面 · {url}")),
            );
        }
        details = details.child(
            div()
                .flex_none()
                .text_size(px(11.5))
                .text_color(t.secondary_foreground)
                .child(item.preview),
        );
        card = card.child(details).child(
            h_flex()
                .w_full()
                .flex_none()
                .gap_1()
                .flex_wrap()
                .justify_end()
                .child(
                    Button::new("mini-confirm-allow")
                        .xsmall()
                        .primary()
                        .disabled(allow_disabled)
                        .label(allow_label)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if !allow_disabled {
                                s.resolve_own_confirmation(&cid_allow, true, false, cx);
                            }
                        })),
                )
                .child(
                    Button::new("mini-confirm-deny")
                        .xsmall()
                        .ghost()
                        .label("拒绝")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.resolve_own_confirmation(&cid_deny, false, false, cx);
                        })),
                )
                .child(
                    Button::new("mini-confirm-stop")
                        .xsmall()
                        .ghost()
                        .label("停止本轮任务")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.resolve_own_confirmation(&cid_stop, false, true, cx);
                        })),
                ),
        );
        Some(group.child(card).into_any_element())
    }

    fn send_as(
        &mut self,
        stop: bool,
        approved: Option<Consent>,
        text_only: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.waiting
            || self.models.is_some()
            || self.tools.is_some()
            || (if stop {
                !self.owns_stop(cx)
            } else {
                !self.owns(cx)
            })
            || (!stop && (self.input_busy() || self.projects.is_some() || self.running(cx)))
        {
            return;
        }
        if !stop && self.input.read(cx).is_composing() {
            self.error = crate::ime::FINISH.into();
            cx.notify();
            return;
        }
        let body = self.input.read(cx).value();
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        let intent = if !self.quick || stop {
            QuickIntent::Stop
        } else if text_only {
            QuickIntent::Send(Delivery::Text)
        } else {
            let Some(delivery) = self.quick_delivery(&body, w, cx) else {
                return;
            };
            QuickIntent::Send(delivery)
        };
        let result = owner.update(cx, |app, cx| {
            if self.quick {
                let result = app.submit_quick(self, body.as_str(), intent, text_only, approved, cx);
                self.thread.clone_from(&app.studio.quick.thread);
                result
            } else {
                app.submit_overlay(self.token, &self.thread, body.as_str(), stop, approved, cx)
            }
        });
        match result {
            Err(e) => self.error = e,
            Ok(Some(grant)) => {
                self.waiting = true;
                let files = if self.quick {
                    owner
                        .read(cx)
                        .studio
                        .quick
                        .files
                        .as_ref()
                        .map(|f| {
                            format!(
                                "\n本轮还会发送 {} 份附件的内容和文件名。\n{}",
                                f.names.len(),
                                f.names.join("、")
                            )
                        })
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let answer = w.prompt(
                    PromptLevel::Warning,
                    "发送给远程模型？",
                    Some(&format!(
                        "{}将发送至 {} · {}。{files}",
                        if intent == QuickIntent::Send(Delivery::Chrome) {
                            "本条消息、历史和经确认的已打开网页内容"
                        } else if intent == QuickIntent::Send(Delivery::Automatic) {
                            "本条消息、历史和按需检索的公开网页摘录"
                        } else if self.quick {
                            "本条消息和此对话的历史记录"
                        } else {
                            "本条消息、对话历史和所选资料"
                        },
                        grant.endpoint.base(),
                        grant.model
                    )),
                    &[
                        PromptButton::cancel("保留草稿"),
                        PromptButton::new("允许本次发送"),
                    ],
                    cx,
                );
                cx.spawn_in(w, async move |this, cx| {
                    let ok = answer.await == Ok(1);
                    let _ = this.update_in(cx, |s, w, cx| {
                        s.waiting = false;
                        if ok {
                            s.send_as(false, Some(grant), text_only, w, cx);
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Ok(None) => {
                self.error.clear();
                if !stop {
                    self.reset_agent();
                    self.input.update(cx, |i, cx| i.set_value("", w, cx));
                }
            }
        }
        cx.notify();
    }
}
impl Render for Overlay {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Pending approvals take priority over every secondary Mini view (`P1-03`, `DESIGN.md:71,129,134`).
        let pending_approval = self.approval_card(cx);
        let has_pending_approval = pending_approval.is_some();
        let focus_handle = self.focus_handle.clone();
        let wrap_secondary =
            |panel: AnyElement, approval: Option<AnyElement>, cx: &Context<Self>| {
                let t = cx.theme();
                v_flex()
                    .tab_group()
                    .track_focus(&focus_handle)
                    .size_full()
                    .bg(t.background)
                    .text_color(t.foreground)
                    .on_key_down(cx.listener(|_, ev: &gpui_kit::KeyDownEvent, w, cx| {
                        if ev.keystroke.key == "tab"
                            && !ev.keystroke.modifiers.control
                            && !ev.keystroke.modifiers.alt
                            && !ev.keystroke.modifiers.platform
                        {
                            if ev.keystroke.modifiers.shift {
                                w.focus_prev(cx);
                            } else {
                                w.focus_next(cx);
                            }
                            cx.stop_propagation();
                        }
                    }))
                    .when_some(approval, |v, card| {
                        v.child(div().flex_none().p_3().pb_0().child(card))
                    })
                    .child(div().flex_1().min_h_0().child(panel))
                    .into_any_element()
            };
        if self.tools.is_some() {
            return wrap_secondary(
                self.quick_tools(w, cx).into_any_element(),
                pending_approval,
                cx,
            );
        }
        if self.models.is_some() {
            return wrap_secondary(
                self.quick_models(cx).into_any_element(),
                pending_approval,
                cx,
            );
        }
        let running = self.running(cx);
        let size = w.viewport_size();
        let split = self.quick && self.recent && size.width >= px(SPLIT_WIDTH);
        if self.quick && self.recent && !split {
            // A manual resize must never hide the Stop button or a pending approval card (`P1-03`).
            if self.input_busy()
                || self.projects.is_some()
                || self.waiting
                || running
                || has_pending_approval
            {
                self.recent = false;
                self.compact_size = None;
            } else {
                return wrap_secondary(
                    self.recent_view(false, cx).into_any_element(),
                    pending_approval,
                    cx,
                );
            }
        }
        let mut title = "快速对话".to_owned();
        let mut body = Vec::new();
        let mut running = running;
        let mut destination = "请先在主窗口选择模型".to_owned();
        let t = cx.theme();
        let mut length = 0;
        if self.quick
            && let Some(owner) = self.workspace.upgrade()
        {
            let app = owner.read(cx);
            if !app.chosen.is_empty() {
                destination = app.destination();
            }
            if self.thread.is_empty() {
                body.push(
                    v_flex()
                        .id("quick-welcome")
                        .test_support()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .child(img(app.cat.clone()).size(px(72.)))
                        .child(
                            div()
                                .text_size(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("今天想聊点什么？"),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.muted_foreground)
                                .child("对话会自动保存在历史记录中"),
                        )
                        .into_any_element(),
                );
            }
        }
        if self.owns_stop(cx)
            && let Some(owner) = self.workspace.upgrade()
            && let Some(db) = &owner.read(cx).local
        {
            if !self.quick {
                running = db.run_ticket_for_public_id(&self.thread).is_some();
            }
            // Nonblocking SQLite render reads (`R10-P1-04`): never stall GPUI repaint for 5s
            // while an external connection holds `BEGIN EXCLUSIVE`!
            let rendered = db.with_nonblocking_busy_timeout_ref(|db| {
                let id = db.host_id(&self.thread, false).ok()?;
                let history = db.host_history(id).ok()?;
                let row = db.host_row(id).ok();
                let scope_dest = if !self.quick {
                    Some(
                        match owner
                            .read(cx)
                            .host_scope(id, &json!({"thread_id": self.thread}))
                        {
                            Ok(scope)
                                if scope.endpoint.provider() == inference::Provider::Local =>
                            {
                                format!("本机 · {}", scope.model)
                            }
                            Ok(scope) => {
                                format!("远程 · {} · {}", scope.model, scope.endpoint.base())
                            }
                            Err(e) => e,
                        },
                    )
                } else {
                    None
                };
                Some((history, row, scope_dest))
            });
            if let Some((history, row, scope_dest)) = rendered {
                if let Some(row) = row
                    && let Some(alias) = row["alias"].as_str().filter(|s| !s.is_empty())
                {
                    title = match row["mission_pack_name"].as_str() {
                        Some(name) => format!("{name} · {alias}"),
                        None => alias.into(),
                    };
                }
                if let Some(dest) = scope_dest {
                    destination = dest;
                }
                if let Some(list) = history["messages"].as_array() {
                    if self.quick && list.len() > self.history_limit {
                        body.push(
                            h_flex()
                                .justify_center()
                                .child(
                                    Button::new("quick-older")
                                        .small()
                                        .ghost()
                                        .label("查看更早的消息")
                                        .on_click(cx.listener(|s, _, _, cx| {
                                            s.history_limit = s.history_limit.saturating_add(20);
                                            s.scroll.set_offset(point(px(0.), px(0.)));
                                            s.last_size = usize::MAX;
                                            cx.notify()
                                        })),
                                )
                                .into_any_element(),
                        );
                    }
                    for entry in list.iter().rev().take(self.history_limit).rev() {
                        let user = entry["role"] == "user";
                        let text = entry["content"].as_str().unwrap_or("");
                        length += text.len() + 1;
                        let error = entry["error"].as_str();
                        if self.quick {
                            let key = gpui_kit::hash(&(self.thread.as_str(), entry["id"].as_str()))
                                as usize;
                            let state = error.unwrap_or(if !user && running && text.is_empty() {
                                "live"
                            } else {
                                ""
                            });
                            if !user
                                && let Some(status) = owner.read(cx).host.public_receipt(
                                    &self.thread,
                                    None,
                                    entry["id"].as_str(),
                                )
                            {
                                body.push(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(t.muted_foreground)
                                        .child(status)
                                        .into_any_element(),
                                );
                            }
                            body.push(
                                owner
                                    .read(cx)
                                    .conversation_line(key, (user, text, state), true, cx)
                                    .into_any_element(),
                            );
                            continue;
                        }
                        body.push(
                            v_flex()
                                .w_full()
                                .gap_1()
                                .flex_shrink_0()
                                .when(user, |v| v.items_end())
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(t.muted_foreground)
                                        .child(if user { "你" } else { "CMspark" }),
                                )
                                .child(
                                    div()
                                        .max_w_full()
                                        .line_height(px(21.))
                                        .when(user, |v| v.rounded_lg().px_3().py_2().bg(t.accent))
                                        .child(
                                            if !user
                                                && running
                                                && text.is_empty()
                                                && error.is_none()
                                            {
                                                "正在思考…".to_owned()
                                            } else {
                                                text.to_owned()
                                            },
                                        ),
                                )
                                .when_some(error, |v, e| {
                                    v.child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(t.muted_foreground)
                                            .child(e.to_owned()),
                                    )
                                })
                                .into_any_element(),
                        );
                    }
                }
            }
        }
        if length != self.last_size {
            if self.last_size != usize::MAX {
                self.scroll.scroll_to_bottom();
            }
            self.last_size = length;
        }
        let theme = cx.theme();
        let frame = v_flex()
            .tab_group()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|_, ev: &gpui_kit::KeyDownEvent, w, cx| {
                if ev.keystroke.key == "tab"
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.alt
                    && !ev.keystroke.modifiers.platform
                {
                    if ev.keystroke.modifiers.shift {
                        w.focus_prev(cx);
                    } else {
                        w.focus_next(cx);
                    }
                    cx.stop_propagation();
                }
            }));
        #[cfg(target_os = "macos")]
        let frame = frame.on_action(cx.listener(|_, _: &CloseWorkspace, w, _| w.remove_window()));
        let width = size.width - if split { px(SIDEBAR_WIDTH) } else { px(0.) };
        let mut frame = frame
            .flex_1()
            .min_w_0()
            .h_full()
            .p_4()
            .gap_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.header(title, split, running, cx));
        if self.projects.is_some() {
            frame = frame
                .children(pending_approval)
                .child(div().flex_1().min_h_0().child(self.projects_view(cx)));
        } else {
            #[cfg(target_os = "macos")]
            let app_strip = self.quick_app_strip(w, cx);
            #[cfg(not(target_os = "macos"))]
            let app_strip: Option<Div> = None;
            frame = frame
                .child(
                    app_strip
                        .map(IntoElement::into_any_element)
                        .unwrap_or_else(|| {
                            v_flex()
                                .id("overlay-body")
                                .test_support()
                                .flex_1()
                                .gap_3()
                                .min_h_0()
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .text_size(px(14.))
                                .children(body)
                                .into_any_element()
                        }),
                )
                .children(pending_approval)
                .child(self.composer(running, destination, width, w, cx));
        }
        h_flex()
            .size_full()
            .when(split, |row| {
                row.child(
                    div()
                        .w(px(SIDEBAR_WIDTH))
                        .h_full()
                        .flex_none()
                        .child(self.recent_view(true, cx)),
                )
            })
            .child(frame)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Consent, Delivery, Source, inference};
    use std::time::Duration;

    #[test]
    fn quick_consent_is_bound_to_the_exact_editor_revision_and_endpoint() {
        let provider = inference::Provider::OpenAi;
        let remote =
            inference::Endpoint::confirm_remote(provider, provider.default_base(), "synthetic")
                .unwrap();
        let desktop = |thread: &str, files, project| Source::Desktop {
            delivery: Delivery::Text,
            thread: thread.into(),
            files,
            project,
        };
        let quick = || desktop("thread", None, None);
        let check = |approval, source, body: &str, last: &str| {
            Consent::check(approval, source, &remote, "example", body, || {
                Ok(Some(last.to_owned()))
            })
        };
        let prompt = || check(None, quick(), "prompt", "reply").unwrap().unwrap();
        assert!(
            check(Some(prompt()), quick(), "prompt", "reply")
                .unwrap()
                .is_none()
        );
        assert!(check(Some(prompt()), quick(), "edited", "reply").is_err());
        assert!(check(Some(prompt()), quick(), "prompt", "new").is_err());
        assert!(
            check(
                Some(prompt()),
                desktop("other", None, None),
                "prompt",
                "reply"
            )
            .is_err()
        );
        assert!(
            check(
                Some(prompt()),
                Source::Panel {
                    fingerprint: "thread".into(),
                    epoch: 0
                },
                "prompt",
                "reply"
            )
            .is_err()
        );
        let batch = super::Uuid::new_v4();
        let first = || desktop("thread", Some(batch), Some(("project".into(), Some(1))));
        let grant = || check(None, first(), "prompt", "reply").unwrap().unwrap();
        for changed in [
            desktop(
                "thread",
                Some(super::Uuid::new_v4()),
                Some(("project".into(), Some(1))),
            ),
            desktop("thread", Some(batch), Some(("project".into(), Some(2)))),
            desktop("thread", Some(batch), None),
        ] {
            assert!(check(Some(grant()), changed, "prompt", "reply").is_err());
        }
        let mut stale = prompt();
        stale.started -= Duration::from_secs(61);
        assert!(check(Some(stale), quick(), "prompt", "reply").is_err());
        let revoked = prompt();
        remote.revoke();
        assert!(check(Some(revoked), quick(), "prompt", "reply").is_err());
    }
}
