//! Model selection changes the existing desktop connection. The search
//! editor belongs to this window and never borrows Settings' draft fields.
use super::*;
use crate::ui::task_models::effort;
use component::input::Input;

pub(super) struct Picker {
    query: Entity<InputState>,
    _watch: Subscription,
}

impl Workspace {
    // A page switch cancels editors and approvals in the main window. Do
    // not abandon an in-progress settings form on a compact-window click.
    pub(in crate::host) fn can_leave_main_page(&self, cx: &App) -> bool {
        self.page != Page::Settings && self.main_editors_idle(cx)
    }

    pub(in crate::host) fn main_editors_idle(&self, cx: &App) -> bool {
        self.task_models.is_none()
            && self.studio.tools.plugin_idle()
            && !self.studio.minutes_setup.editing()
            && !self.review_unsaved(cx)
            && !self.studio.model_pending()
    }

    fn quick_model_ready(&self, token: Uuid, generation: &Arc<()>, cx: &App) -> bool {
        self.studio.quick.token == Some(token)
            && !self.studio.quitting
            && !self.studio.migration.busy()
            && !self.busy()
            && !self.linked()
            && self.local.is_some()
            && self.connection_state.request.is_none()
            && self.studio.text_review.is_none()
            && self.panel == Panel::None
            && self.page != Page::Settings
            && self.task_models.is_none()
            && self.endpoint == self.base.read(cx).value().trim()
            && self.chosen == self.model.read(cx).value().trim()
            && Arc::ptr_eq(&self.connection_state.generation, generation)
            && match self.connection_state.provider {
                inference::Provider::Local => {
                    self.secret.as_str() == self.key.read(cx).value().as_ref()
                }
                _ => self.approved(cx),
            }
    }
}

impl Overlay {
    pub(super) fn show_settings(&mut self, browser: bool, cx: &mut Context<Self>) {
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        let main = owner.read(cx).studio.main_handle;
        let opened = main
            .update(cx, |_, w, cx| {
                owner.update(cx, |s, cx| {
                    let allowed = !s.studio.quitting
                        && !s.studio.migration.busy()
                        && s.studio.text_review.is_none()
                        && s.panel == Panel::None
                        && !s.busy()
                        && s.can_leave_main_page(cx);
                    if allowed {
                        s.page(Page::Settings, w, cx);
                        s.host.pair_settings = browser;
                        cx.notify();
                    }
                    menu::raise(w, cx);
                    allowed
                })
            })
            .unwrap_or(false);
        if !opened {
            self.error = "请先在主窗口完成当前操作。".into();
        }
        cx.notify();
    }
    pub(super) fn open_quick_models(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_plan(cx) {
            return;
        }
        self.reset_agent();
        let query = cx.new(|cx| InputState::new(w, cx).placeholder("搜索模型，或输入完整模型 ID"));
        let watch = cx.subscribe_in(&query, w, |s, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                s.error.clear();
                cx.notify();
            }
        });
        w.focus(&query.read(cx).focus_handle(cx), cx);
        self.models = Some(Picker {
            query,
            _watch: watch,
        });
        self.error.clear();
        cx.notify();
    }
    fn close_models(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.models = None;
        self.error.clear();
        self.input.update(cx, |i, cx| i.focus(w, cx));
        cx.notify();
    }
    fn pick_model(
        &mut self,
        model: Option<String>,
        generation: &Arc<()>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        if self.models.is_none() || !self.can_plan(cx) {
            return;
        }
        let main = owner.read(cx).studio.main_handle;
        let selected = model.is_some();
        let result = main
            .update(cx, |_, window, cx| {
                owner.update(cx, |app, cx| -> Result<()> {
                    if !app.quick_model_ready(self.token, generation, cx) {
                        return Err("当前连接或任务已变化，请在主窗口核对模型。".into());
                    }
                    if let Some(name) = model {
                        if name.is_empty()
                            || name.len() > 512
                            || name.chars().any(char::is_control)
                            || app.active_endpoint()?.mentions_credential(&name)
                        {
                            return Err("请核对模型 ID，勿输入密钥。".into());
                        }
                        let previous = app.chosen.clone();
                        app.model
                            .update(cx, |i, cx| i.set_value(name.clone(), window, cx));
                        app.update_connection(true, false, window, cx);
                        if app.chosen != name {
                            app.model
                                .update(cx, |i, cx| i.set_value(previous, window, cx));
                            return Err("模型未切换，请在主窗口检查连接。".into());
                        }
                    } else {
                        app.settings(false, window, cx);
                    }
                    cx.notify();
                    Ok(())
                })
            })
            .unwrap_or_else(|_| Err("主窗口已关闭。".into()));
        match result {
            Err(e) => self.error = e,
            Ok(()) if selected => self.close_models(w, cx),
            Ok(()) => self.error.clear(),
        }
        cx.notify();
    }
    pub(super) fn quick_models(&self, cx: &Context<Self>) -> Div {
        let (Some(picker), Some(owner)) = (&self.models, self.workspace.upgrade()) else {
            return div();
        };
        let app = owner.read(cx);
        let token = app.connection_state.generation.clone();
        let ready = app.quick_model_ready(self.token, &token, cx);
        let query = picker.query.read(cx).value().trim().to_owned();
        let filter = query.to_lowercase();
        let t = cx.theme();
        let mut panel = v_flex()
            .size_full()
            .p_4()
            .gap_2()
            .bg(t.background)
            .text_color(t.foreground)
            .child(
                h_flex()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("模型与思考"))
                    .child(
                        Button::new("quick-model-back")
                            .small()
                            .ghost()
                            .label("返回")
                            .on_click(cx.listener(|s, _, w, cx| s.close_models(w, cx))),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.secondary_foreground)
                    .child("主窗口与快速对话共用，下一次发送生效。"),
            )
            .child(div().text_size(px(13.)).truncate().child(app.destination()));
        if let Some(db) = &app.local
            && let Ok((selected, _)) = db.reasoning_efforts()
            && let Ok(revision) = db.host_config_revision()
        {
            panel = panel.child(h_flex().flex_wrap().gap_1().children(
                effort::CHAT.iter().enumerate().map(|(i, &level)| {
                    let revision = revision.clone();
                    Button::new(("quick-effort", i))
                        .xsmall()
                        .label(effort::label(level))
                        .when_else(level == selected, |b| b.primary(), |b| b.ghost())
                        .disabled(!ready)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if !s.can_plan(cx) || s.models.is_none() {
                                return;
                            }
                            let saved = s.workspace.update(cx, |a, cx| -> Result<()> {
                                if a.busy()
                                    || a.studio.quitting
                                    || a.studio.migration.busy()
                                    || a.studio.quick.token != Some(s.token)
                                {
                                    return Err("请先完成当前任务。".into());
                                }
                                Workspace::write_effort(
                                    a.local.as_ref().ok_or("工作区已关闭")?,
                                    false,
                                    level,
                                    &json!(revision),
                                )?;
                                a.host_config_changed();
                                cx.notify();
                                Ok(())
                            });
                            s.error = saved.ok().and_then(Result::err).unwrap_or_default();
                            cx.notify();
                        }))
                }),
            ));
        }
        let generation = token.clone();
        let action = if app.page != Page::Settings && app.connection_state.request.is_some() {
            "读取中…"
        } else {
            "获取模型"
        };
        let list = v_flex()
            .id("quick-model-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_1()
            .children(
                app.committed_model_catalog()
                    .iter()
                    .enumerate()
                    .filter(|(_, name)| name.to_lowercase().contains(&filter))
                    .take(100)
                    .map(|(idx, name)| {
                        let token = token.clone();
                        let name = name.clone();
                        Button::new(("quick-model", idx))
                            .small()
                            .ghost()
                            .justify_start()
                            .icon(icon(if app.chosen == name { "check" } else { "cpu" }))
                            .child(div().truncate().min_w_0().child(name.clone()))
                            .disabled(!ready)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.workspace.upgrade().is_some_and(|a| {
                                    a.read(cx).committed_model_catalog().get(idx) == Some(&name)
                                }) {
                                    s.pick_model(Some(name.clone()), &token, w, cx);
                                }
                            }))
                    }),
            );
        let hint = if !self.error.is_empty() {
            self.error.clone()
        } else if app.page == Page::Settings {
            "请先在主窗口保存或取消连接草稿。".to_owned()
        } else if !ready && app.connection_state.request.is_none() {
            "请先完成当前操作，或在主窗口核对模型配置。".into()
        } else {
            app.connection.clone()
        };
        panel
            .child(
                h_flex()
                    .gap_1()
                    .child(Input::new(&picker.query).small().flex_1())
                    .child(
                        Button::new("quick-model-fetch")
                            .small()
                            .label(action)
                            .disabled(!ready)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.pick_model(None, &generation, w, cx)
                            })),
                    ),
            )
            .child(list)
            .when(!hint.is_empty(), |v| {
                v.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.secondary_foreground)
                        .child(hint),
                )
            })
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        Button::new("quick-model-settings")
                            .ghost()
                            .small()
                            .label("配置服务")
                            .on_click(cx.listener(|s, _, _, cx| s.show_settings(false, cx))),
                    )
                    .child(
                        Button::new("quick-model-manual")
                            .small()
                            .primary()
                            .label("使用此 ID")
                            .disabled(!ready || query.is_empty())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.models
                                    .as_ref()
                                    .is_some_and(|m| m.query.read(cx).value().trim() == query)
                                {
                                    s.pick_model(Some(query.clone()), &token, w, cx);
                                }
                            })),
                    ),
            )
    }
}
