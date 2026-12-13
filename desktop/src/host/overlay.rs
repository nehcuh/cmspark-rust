//! Compact GPUI window for the paired extension's overlay.shell.open.
//! A lease is minted by the desktop. Chrome cannot impersonate the window.
use super::*;
use component::{
    Disableable,
    button::{Button, ButtonVariants},
    h_flex,
    input::Textarea,
    v_flex,
};
use uuid::Uuid;

use gpui_kit::{PromptButton, PromptLevel};
pub(super) struct Consent {
    endpoint: inference::Endpoint,
    fingerprint: String,
    model: String,
    draft: String,
    last: Option<String>,
    epoch: u64,
    started: std::time::Instant,
}
struct Overlay {
    waiting: bool,
    workspace: WeakEntity<Workspace>,
    token: Uuid,
    thread: String,
    input: Entity<TextareaState>,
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
        if let Some(a) = approved {
            if a.started.elapsed() > Duration::from_secs(60)
                || a.epoch != self.host.remote_epoch
                || a.draft != body
                || a.last != db.last_message_id(id)?
                || a.model != scope.model
                || a.fingerprint != scope.fingerprint
                || !a.endpoint.same_connection(&scope.endpoint)
            {
                return Err("模型、授权或内容已变化，请重新核对。".into());
            }
        } else if scope.endpoint.provider() != inference::Provider::Local {
            return Ok(Some(Consent {
                endpoint: scope.endpoint,
                model: scope.model,
                fingerprint: scope.fingerprint,
                draft: body.to_string(),
                last: db.last_message_id(id)?,
                epoch: self.host.remote_epoch,
                started: std::time::Instant::now(),
            }));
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
        let weak = cx.weak_entity();
        let opts = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("CMspark · 快速对话".into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(432.), px(518.)),
                cx,
            ))),
            window_min_size: Some(size(px(345.), px(332.))),
            ..Default::default()
        };
        let plain_enter = self.plain_enter;
        let opened = gpui_kit::open_window(opts, cx, move |w, cx| {
            let input = cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(2, 5)
                    .submit_on_enter(plain_enter)
                    .placeholder("继续对话…")
            });
            cx.new(|cx: &mut Context<Overlay>| {
                let mut subs = vec![cx.subscribe_in(&input, w, |overlay, _, e, w, cx| {
                    if matches!(
                        e,
                        InputEvent::PressEnter {
                            shift: false,
                            secondary
                        } if *secondary!=overlay.plain_enter
                    ) {
                        overlay.submit(overlay.running(cx), None, w, cx);
                    }
                })];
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
                        let _ = owner.update(cx, |app, cx| app.release_overlay(token, cx));
                    });
                }));
                input.update(cx, |i, cx| i.focus(w, cx));
                Overlay {
                    workspace: weak,
                    waiting: false,
                    token,
                    thread,
                    input,
                    plain_enter,
                    error: String::new(),
                    _subscriptions: subs,
                }
            })
        });
        cx.spawn(async move |this, cx| match opened.await {
            Err(_) => {
                let _ = this.update(cx, |s, cx| {
                    s.release_overlay(token, cx);
                    s.notice = "无法打开对话浮窗".into();
                });
            }
            Ok((handle, view)) => {
                let _ = handle.update(cx, |_, w, cx| {
                    if !view.read(cx).owns(cx) {
                        w.remove_window();
                    }
                });
            }
        })
        .detach();
        cx.notify();
        Ok(())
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
        if self.waiting || !self.owns(cx) {
            return;
        }
        let body = self.input.read(cx).value();
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        let result = owner.update(cx, |app, cx| {
            app.submit_overlay(self.token, &self.thread, body.as_str(), stop, approved, cx)
        });
        match result {
            Err(e) => self.error = e,
            Ok(Some(grant)) => {
                self.waiting = true;
                let answer = w.prompt(
                    PromptLevel::Warning,
                    "发送给远程模型？",
                    Some(&format!(
                        "本条消息、对话历史和所选资料将发送至 {} · {}。",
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
                            s.submit(false, Some(grant), w, cx);
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Ok(None) => {
                self.error.clear();
                if !stop {
                    self.input.update(cx, |i, cx| i.set_value("", w, cx));
                }
            }
        }
        cx.notify();
    }
}
impl Render for Overlay {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut title = "快速对话".to_owned();
        let mut body = String::new();
        let mut running = false;
        let mut destination = "模型未就绪".to_owned();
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
            if let Some(list) = history["messages"].as_array() {
                for entry in list.iter().rev().take(12).rev() {
                    let name = if entry["role"] == "user" {
                        "你"
                    } else {
                        "CMspark"
                    };
                    let text = entry["content"].as_str().unwrap_or("");
                    body.push_str(&format!("{name}\n{text}\n\n"));
                }
            }
        }
        let theme = cx.theme();
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        Button::new("overlay-return")
                            .ghost()
                            .label("交还侧栏")
                            .on_click(cx.listener(|_, _, w, _| w.remove_window())),
                    ),
            )
            .child(
                div()
                    .id("overlay-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .text_size(px(14.))
                    .child(body),
            )
            .child(Textarea::new(&self.input))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(if self.error.is_empty() {
                                destination
                            } else {
                                self.error.clone()
                            }),
                    )
                    .child(
                        Button::new("overlay-send")
                            .primary()
                            .disabled(self.waiting || !self.owns(cx))
                            .label(if running { "停止" } else { "发送" })
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.submit(running, None, w, cx)),
                            ),
                    ),
            )
    }
}
