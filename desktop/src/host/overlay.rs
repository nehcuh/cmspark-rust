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
struct Overlay {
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
    recent_filter: Entity<InputState>,
    recent_page: usize,
    waiting: bool,
    workspace: WeakEntity<Workspace>,
    token: Uuid,
    thread: String,
    input: Entity<TextareaState>,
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
        let db = self.local.as_ref().ok_or("对话不可用")?;
        let id = db.host_id(thread, false)?;
        if stop {
            if let Some(ticket) = db.ticket_for(id) {
                if !self
                    .host
                    .live
                    .get(&ticket)
                    .is_some_and(Live::extension_managed)
                {
                    return Err("请在主窗口停止该任务。".into());
                }
                self.abort_host(ticket, id, None)?;
                cx.notify();
            }
            return Ok(None);
        }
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
        let mut req = db.host_begin(id, body, None, None)?;
        if let Some(ctx) = scope.context
            && let Some(last) = req.messages.last_mut()
        {
            last["content"] = json!(format!(
                "{}\n\n本轮用户请求\n{}",
                ctx["content"].as_str().unwrap_or_default(),
                body
            ));
        }
        self.host.track(db, req.ticket, None, false);
        if let Some(live) = self.host.live.get_mut(&req.ticket) {
            live.overlay = true;
        }
        self.run_text_as(req, scope.endpoint, scope.model, vec![]);
        self.refresh(cx);
        cx.notify();
        Ok(None)
    }

    fn submit_quick(
        &mut self,
        editor: &Overlay,
        body: &str,
        intent: QuickIntent,
        approved: Option<Consent>,
        cx: &mut Context<Self>,
    ) -> Result<Option<Consent>> {
        let (thread, token) = (editor.thread.as_str(), editor.token);
        let quick = &self.studio.quick;
        if self.studio.quitting || quick.token != Some(token) || quick.thread != thread {
            return Err("快速对话已切换。".into());
        }
        if intent == QuickIntent::Stop {
            let db = self.local.as_ref().ok_or("对话不可用")?;
            if quick.running(db) {
                let id = db.host_id(thread, false)?;
                let ticket = db.ticket_for(id).ok_or("本轮已结束")?;
                #[cfg(target_os = "macos")]
                if self.live_app().is_some_and(|a| a.ticket == ticket) {
                    self.stop_app(ticket, cx);
                    return Ok(None);
                }
                self.abort_host_turn(ticket, id, None, false)?;
                self.host.research_status.remove(&ticket);
                self.update_menu();
                cx.notify();
            }
            return Ok(None);
        }
        if (body.trim().is_empty() && quick.files.is_none()) || body.len() > 128 * 1024 {
            return Err("请输入消息或添加附件，文字限 128 KB。".into());
        }
        let last = self.quick_scope(cx)?;
        let endpoint = self.active_endpoint()?;
        let db = self.local.as_ref().ok_or("对话不可用")?;
        if let Some(files) = &quick.files {
            if db.upload_limits()? != files.limits {
                return Err("附件限额已更新，请重新选择文件。".into());
            }
            if endpoint.mentions_credential(&files.background)
                || files.names.iter().any(|v| endpoint.mentions_credential(v))
            {
                return Err("附件可能包含当前连接的密钥，未发送。".into());
            }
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
            Delivery::Automatic
                if self.research_allowed_for(Some(thread)) && !super::research::offline(body) =>
            {
                Prepared::Text
            }
            Delivery::Automatic => return Err("联网权限已变化，请重新核对本轮发送方式。".into()),
            Delivery::Chrome => {
                if !editor
                    .web
                    .as_ref()
                    .is_some_and(|web| web.current(self, thread))
                {
                    return Err("浏览器或模型已变化，请重新选择「网页」。".into());
                }
                Prepared::Chrome(self.quick_web_plan(&endpoint, thread, body)?)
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
        self.send_quick(body, endpoint, delivery, plan, cx)?;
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
                    if overlay.quick && matches!(e, InputEvent::Change) {
                        let _ = overlay.workspace.update(cx, |s, cx| {
                            if s.studio.quick.token == Some(overlay.token) {
                                s.studio.quick.draft = overlay.input.read(cx).value().to_string();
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
                        let plain = owner.read(cx).plain_enter;
                        if plain != overlay.plain_enter {
                            overlay.plain_enter = plain;
                            overlay
                                .input
                                .update(cx, |input, cx| input.set_submit_on_enter(plain, cx));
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
                    recent_filter,
                    recent_page: 0,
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
                    .is_none_or(|db| db.host_id(thread, false).ok() != Some(db.selected))
        })
    }
}
impl Overlay {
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
                    .is_some_and(|(id, _)| *id == self.token)
                && app.host.browser.in_overlay(&self.thread)
                && app
                    .local
                    .as_ref()
                    .is_some_and(|db| db.host_id(&self.thread, false).is_ok())
        })
    }
    fn running(&self, cx: &App) -> bool {
        self.workspace.upgrade().is_some_and(|owner| {
            owner.read(cx).local.as_ref().is_some_and(|db| {
                if self.quick {
                    return owner.read(cx).studio.quick.running(db);
                }
                db.host_id(&self.thread, false)
                    .ok()
                    .and_then(|id| db.ticket_for(id))
                    .is_some()
            })
        })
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
            || !self.owns(cx)
            || (!stop && (self.input_busy() || self.projects.is_some() || self.running(cx)))
        {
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
                let result = app.submit_quick(self, body.as_str(), intent, approved, cx);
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
        if self.tools.is_some() {
            return self.quick_tools(w, cx).into_any_element();
        }
        if self.models.is_some() {
            return self.quick_models(cx).into_any_element();
        }
        let size = w.viewport_size();
        let split = self.quick && self.recent && size.width >= px(SPLIT_WIDTH);
        if self.quick && self.recent && !split {
            // A manual resize must not hide the stop/cancel controls.
            if self.input_busy() || self.projects.is_some() || self.waiting {
                self.recent = false;
                self.compact_size = None;
            } else {
                return self.recent_view(false, cx).into_any_element();
            }
        }
        let mut title = "快速对话".to_owned();
        let mut body = Vec::new();
        let mut running = self.running(cx);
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
        if self.owns(cx)
            && let Some(owner) = self.workspace.upgrade()
            && let Some(db) = &owner.read(cx).local
            && let Ok(id) = db.host_id(&self.thread, false)
            && let Ok(history) = db.host_history(id)
        {
            if let Ok(row) = db.host_row(id)
                && let Some(alias) = row["alias"].as_str().filter(|s| !s.is_empty())
            {
                title = match row["mission_pack_name"].as_str() {
                    Some(name) => format!("{name} · {alias}"),
                    None => alias.into(),
                };
            }
            if !self.quick {
                running = db.ticket_for(id).is_some();
                destination = match owner
                    .read(cx)
                    .host_scope(id, &json!({"thread_id":self.thread}))
                {
                    Ok(scope) if scope.endpoint.provider() == inference::Provider::Local => {
                        format!("本机 · {}", scope.model)
                    }
                    Ok(scope) => format!("远程 · {} · {}", scope.model, scope.endpoint.base()),
                    Err(e) => e,
                };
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
                        let key =
                            gpui_kit::hash(&(self.thread.as_str(), entry["id"].as_str())) as usize;
                        let state = error.unwrap_or(if !user && running && text.is_empty() {
                            "live"
                        } else {
                            ""
                        });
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
                                        if !user && running && text.is_empty() && error.is_none() {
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
        if length != self.last_size {
            if self.last_size != usize::MAX {
                self.scroll.scroll_to_bottom();
            }
            self.last_size = length;
        }
        let theme = cx.theme();
        let frame = v_flex();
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
            frame = frame.child(div().flex_1().min_h_0().child(self.projects_view(cx)));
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
                .child(self.composer(running, destination, width, cx));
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
