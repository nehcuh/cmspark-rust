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

struct Overlay {
    workspace: WeakEntity<Workspace>,
    token: Uuid,
    thread: String,
    input: Entity<TextareaState>,
    error: String,
    _subscriptions: Vec<Subscription>,
}
impl Workspace {
    pub(super) fn open_overlay(&mut self, thread: &str, cx: &mut Context<Self>) -> Result<()> {
        if let Some((_, current)) = &self.host.overlay
            && self.host.browser.in_overlay(current)
        {
            return Err("请先关闭已打开的对话浮窗".into());
        }
        let frames = self.host.browser.take_overlay(thread)?;
        self.host.send_all(frames);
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
        let opened = gpui_kit::open_window(opts, cx, move |w, cx| {
            let input = cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(2, 5)
                    .submit_on_enter(true)
                    .placeholder("继续对话…")
            });
            cx.new(|cx: &mut Context<Overlay>| {
                let mut subs = vec![cx.subscribe_in(&input, w, |overlay, _, e, w, cx| {
                    if matches!(
                        e,
                        InputEvent::PressEnter {
                            shift: false,
                            secondary: false
                        }
                    ) {
                        overlay.submit(false, w, cx);
                    }
                })];
                if let Some(owner) = weak.upgrade() {
                    subs.push(cx.observe_in(&owner, w, |overlay, _, w, cx| {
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
                    token,
                    thread,
                    input,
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
        })
    }
    fn submit(&mut self, stop: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.owns(cx) {
            return;
        }
        let body = self.input.read(cx).value();
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        let result = owner.update(cx, |app, cx| -> Result<()> {
            let db = app.local.as_ref().ok_or("对话不可用")?;
            let id = db.host_id(&self.thread, false)?;
            if stop {
                if let Some(ticket) = db.ticket_for(id) {
                    app.abort_host(ticket, id, None)?;
                    cx.notify();
                }
                return Ok(());
            }
            if body.trim().is_empty() {
                return Err("请输入消息".into());
            }
            let endpoint = app.active_endpoint()?;
            if app.chosen.is_empty() || endpoint.provider() != inference::Provider::Local {
                return Err("请先在桌面启用本机模型".into());
            }
            let db = app.local.as_mut().ok_or("对话不可用")?;
            let req = db.host_begin(id, &body, None, None)?;
            app.host.track(db, req.ticket, None, false);
            app.run_text(req, endpoint);
            app.refresh(cx);
            cx.notify();
            Ok(())
        });
        match result {
            Err(e) => self.error = e,
            Ok(()) => {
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
        if self.owns(cx)
            && let Some(owner) = self.workspace.upgrade()
            && let Some(db) = &owner.read(cx).local
            && let Ok(id) = db.host_id(&self.thread, false)
            && let Ok(history) = db.host_history(id)
        {
            if let Ok(row) = db.host_row(id)
                && let Some(alias) = row["alias"].as_str().filter(|s| !s.is_empty())
            {
                title = alias.into();
            }
            running = db.ticket_for(id).is_some();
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
                                "本机模型 · 仅文字".into()
                            } else {
                                self.error.clone()
                            }),
                    )
                    .child(
                        Button::new("overlay-send")
                            .primary()
                            .disabled(!self.owns(cx))
                            .label(if running { "停止" } else { "发送" })
                            .on_click(cx.listener(move |s, _, w, cx| s.submit(running, w, cx))),
                    ),
            )
    }
}
