//! A native view of the same versioned model center used by the paired
//! panel. Editing a task never edits the main connection or its credentials.
use super::*;
pub(crate) mod effort;
use crate::store::host_config::ModelTask;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

const TASKS: [ModelTask; 5] = [
    ModelTask::ImageTranslation,
    ModelTask::Todo,
    ModelTask::Minutes,
    ModelTask::Visual,
    ModelTask::Translation,
];

impl ModelTask {
    fn label(self) -> &'static str {
        match self {
            Self::ImageTranslation => "截图翻译",
            Self::Todo => "截图提取待办",
            Self::Minutes => "会议纪要",
            Self::Visual => "会议画面理解",
            Self::Translation => "文字翻译",
        }
    }

    fn detail(self) -> &'static str {
        match self {
            Self::ImageTranslation if cfg!(target_os = "macos") => {
                "文字快译仅发送本机识别的文字。保留版式会发送截图，需要模型支持图片输入。"
            }
            Self::ImageTranslation => "翻译选中的截图并保留版式。请选择支持图片输入的模型。",
            Self::Todo => "从识别文字中提取待办，核对后再保存。不会将截图交给模型。",
            Self::Minutes => "用确认过的转写生成纪要。语音转写仍由会议页的语音模型负责。",
            Self::Visual => "理解经你确认的会议画面。请选择支持图片输入的模型。",
            Self::Translation => "用于快速翻译、会议转写翻译和字幕翻译。",
        }
    }

    fn binding(self, id: Option<&str>) -> Value {
        if self != Self::Translation {
            return json!({"kind":"bind","scope":self.scope(),"profile_id":id});
        }
        match id {
            Some(id) => {
                json!({"kind":"set_translation","mode":"profile","profile_id":id,"layout_receiver":"vision","layout_timeout_ms":null})
            }
            None => {
                json!({"kind":"set_translation","mode":"inherit","inherit_target":"chat","layout_receiver":"vision","layout_timeout_ms":null})
            }
        }
    }
}

pub(crate) struct Editor {
    state: Value,
    _base_change: Subscription,
    address: String,
    task: Option<ModelTask>,
    name: Entity<InputState>,
    base: Entity<InputState>,
    model: Entity<InputState>,
    listing: Option<Arc<AtomicBool>>,
    models: Option<(String, Vec<String>)>,
    remove: Option<String>,
}

impl Editor {
    fn cancel_lookup(&mut self) {
        if let Some(stop) = self.listing.take() {
            stop.store(true, Ordering::Release);
        }
    }
    fn profiles(&self) -> &[Value] {
        self.state["model_center"]["profiles"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    fn selected(&self, task: ModelTask) -> Option<&Value> {
        let center = &self.state["model_center"];
        let id = if task == ModelTask::Translation {
            if center["translation"]["mode"] == "local" {
                return Some(&center["translation"]["local"]);
            }
            &center["translation"]["profile_id"]
        } else {
            &center[format!("{}_profile_id", task.scope())]
        };
        self.profiles().iter().find(|p| p["id"] == *id)
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.cancel_lookup()
    }
}

fn name(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

impl Workspace {
    pub(super) fn open_task_models(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.host.chat_setup.is_some() || self.host.pair_settings || self.studio.general_settings
        {
            return;
        }
        let Some(db) = &self.local else { return };
        let state = db.host_config(&json!({"type":"model.center.get"})).response;
        if state["type"] != "model.center.state" {
            self.notice = "无法读取本机模型方案，请检查模型设置。".into();
        } else {
            let base = if inference::validate_base(&self.endpoint).is_ok() {
                self.endpoint.clone()
            } else {
                DEFAULT_BASE.into()
            };
            let address = base;
            let base = cx.new(|cx| InputState::new(w, cx).default_value(address.clone()));
            let change = cx.subscribe_in(&base, w, |s, input, event, w, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(e) = &mut s.task_models
                    && *input == e.base
                {
                    let address = input.read(cx).value().trim().to_owned();
                    if address != e.address {
                        e.address = address;
                        e.cancel_lookup();
                        e.models = None;
                        e.model.update(cx, |v, cx| v.set_value("", w, cx));
                        cx.notify();
                    }
                }
            });
            self.visual_preview.clear();
            self.task_models = Some(Editor {
                state,
                _base_change: change,
                address,
                task: None,
                remove: None,
                models: None,
                listing: None,
                base,
                model: cx.new(|cx| InputState::new(w, cx).placeholder("模型名称，可手动填写")),
                name: cx.new(|cx| InputState::new(w, cx).placeholder("方案名称，默认使用模型名称")),
            });
            self.notice.clear();
        }
        cx.notify();
    }

    fn save_task_action(&mut self, action: Value, cx: &mut Context<Self>) {
        let active_chat_fp = self.current_receiver().map(|r| r.fingerprint());
        let (Some(db), Some(editor)) = (&self.local, &mut self.task_models) else {
            return;
        };
        if self.page != Page::Settings
            || self.host.pair_settings
            || self.studio.quitting
            || self.studio.migration.busy()
        {
            self.notice = "当前无法修改模型方案，请稍后重试。".into();
            cx.notify();
            return;
        }
        let reply = db.host_config_for_active_chat(
            &json!({
                "type":"model.center.save","config_revision":editor.state["config_revision"],"action":action
            }),
            Some(active_chat_fp.as_deref()),
        );
        editor.remove = None;
        if reply.response["type"] == "model.center.state" {
            editor.state = reply.response;
            self.notice = match name(&action["kind"]) {
                "create" => "已添加本机方案。请选择要使用的方案。".into(),
                "remove" => "已移除本机方案。".into(),
                _ => {
                    editor.task = None;
                    editor.cancel_lookup();
                    "任务模型已更新，主对话连接保持不变。".into()
                }
            };
            self.host_config_changed();
            self.reconcile_receiver_transition(
                reply.model_changed,
                reply.minutes_changed,
                reply.old_pinned_minutes_fp,
                true,
                cx,
            );
        } else {
            self.notice = match name(&reply.response["error"]) {
                "CONFIG_REVISION_CONFLICT" => {
                    let state = db.host_config(&json!({"type":"model.center.get"})).response;
                    if state["type"] == "model.center.state" {
                        editor.state = state;
                    }
                    "模型配置已在别处更改，未覆盖。请核对最新方案后重试。"
                }
                "INVALID_TASK_MODEL_NAME" => "此任务不支持该模型名称，请检查长度和特殊字符。",
                "MODEL_PROFILE_NAME_IN_USE" => "方案名称已存在，请换一个名称。",
                "MODEL_PROFILE_IN_USE" => "仍有任务或对话在用这个方案，请先切换。",
                "MODEL_PROFILE_LIMIT" => "已达到 32 个方案，请先移除不用的方案。",
                _ => "未保存。请检查本机服务地址、方案名称和模型名称。",
            }
            .into();
        }
        cx.notify();
    }

    fn create_task_profile(&mut self, cx: &mut Context<Self>) {
        let Some(e) = &self.task_models else { return };
        let base = e.base.read(cx).value();
        let model = e.model.read(cx).value();
        let alias = e.name.read(cx).value();
        let model = model.trim();
        let alias = if alias.trim().is_empty() {
            model
        } else {
            alias.trim()
        };
        if inference::validate_base(base.trim()).is_err()
            || !store::host_config::valid_model(model)
            || [alias, model].iter().any(|v| {
                crate::library::policy::sensitive(&v.to_lowercase())
                    || self
                        .active_endpoint()
                        .is_ok_and(|ep| ep.mentions_credential(v))
            })
        {
            self.notice = "请填写本机服务地址和模型名称，勿包含密钥。".into();
            cx.notify();
            return;
        }
        self.save_task_action(json!({"kind":"create","name":alias,"provider":{"protocol":"openai","base_url":base.trim(),"model_name":model}}),cx)
    }

    fn list_task_models(&mut self, cx: &mut Context<Self>) {
        let Some(e) = &mut self.task_models else {
            return;
        };
        if e.listing.is_some() || self.studio.migration.busy() || self.studio.quitting {
            return;
        }
        let base = e.base.read(cx).value().trim().to_owned();
        let endpoint = match inference::Endpoint::local(&base, "") {
            Ok(endpoint) => endpoint,
            Err(msg) => {
                self.notice = msg;
                cx.notify();
                return;
            }
        };
        let stop = Arc::new(AtomicBool::default());
        e.listing = Some(stop.clone());
        e.models = None;
        self.notice.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let flag = stop.clone();
            let result = cx
                .background_executor()
                .spawn(async move { endpoint.models(flag) })
                .await;
            let _ = this.update(cx, |s, cx| {
                let Some(e) = &mut s.task_models else { return };
                if !e.listing.as_ref().is_some_and(|v| Arc::ptr_eq(v, &stop)) {
                    return;
                }
                e.listing = None;
                if e.base.read(cx).value().trim() == base {
                    match result {
                        Ok(list) if !list.is_empty() => e.models = Some((base, list)),
                        _ => s.notice = "未获取到模型，请检查本机服务或手动填写模型名称。".into(),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn task_model_settings(&self, form: Div, e: &Editor, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let header = h_flex()
            .gap_3()
            .child(
                tool("task-model-back", "arrow-left", "返回").on_click(cx.listener(
                    |s, _, _, cx| {
                        if let Some(e) = &mut s.task_models
                            && e.task.take().is_some()
                        {
                            e.cancel_lookup();
                            e.remove = None;
                        } else {
                            s.task_models = None
                        }
                        s.notice.clear();
                        cx.notify();
                    },
                )),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(20.))
                    .child(e.task.map(ModelTask::label).unwrap_or("任务模型")),
            );
        let form = form.child(header);
        let Some(task) = e.task else {
            let mut tasks = v_flex()
                .rounded(px(14.))
                .border_1()
                .border_color(t.border)
                .overflow_hidden();
            for (i, task) in TASKS.into_iter().enumerate() {
                let selected = e.selected(task);
                let label = selected
                    .map(|p| format!("{} · {}", name(&p["model_name"]), name(&p["base_url"])))
                    .unwrap_or_else(|| self.task_default(task));
                let (symbol, color) = match task {
                    ModelTask::ImageTranslation => ("scan-text", 0x376ab1),
                    ModelTask::Todo => ("check", 0x148266),
                    ModelTask::Minutes => ("audio-lines", 0x6d51c8),
                    ModelTask::Visual => ("layers", 0xbd6524),
                    ModelTask::Translation => ("message-square", 0x44729e),
                };
                tasks = tasks.child(
                    h_flex()
                        .gap_3()
                        .p_3()
                        .when(i != 0, |r| r.border_t_1().border_color(t.border))
                        .child(badge(symbol, color, cx))
                        .child(
                            v_flex()
                                .min_w_0()
                                .flex_1()
                                .gap_1()
                                .child(div().font_weight(FontWeight::MEDIUM).child(task.label()))
                                .child(
                                    muted(label, cx)
                                        .truncate()
                                        .when(selected.is_some(), |v| v.text_color(t.primary)),
                                ),
                        )
                        .child(
                            Button::new(("task-edit", i))
                                .small()
                                .label("更改")
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if let Some(e) = &mut s.task_models {
                                        e.task = Some(task);
                                    }
                                    s.notice.clear();
                                    cx.notify()
                                })),
                        ),
                );
            }
            return form
                .child(muted(
                    "不同任务可单独选择模型。复用同一方案时，只需配置一次。",
                    cx,
                ))
                .child(tasks)
                .child(self.effort_settings(cx))
                .child(muted(
                    "独立方案只连接本机服务，不携带主对话密钥。本机网关可能将内容转发到外部服务。",
                    cx,
                ));
        };

        let selected = e.selected(task);
        let mut choices = v_flex().gap_2().child(
            h_flex()
                .gap_2()
                .p_3()
                .rounded(px(10.))
                .bg(t.muted)
                .child(div().min_w_0().flex_1().child(self.task_default(task)))
                .child(
                    Button::new("task-default")
                        .small()
                        .label(if selected.is_none() {
                            "当前"
                        } else {
                            "恢复默认"
                        })
                        .disabled(selected.is_none())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.save_task_action(task.binding(None), cx)
                        })),
                ),
        );
        if let Some(p) = selected
            && p["id"].is_null()
        {
            choices = choices.child(muted(
                format!(
                    "正在使用 · {} · {}",
                    name(&p["model_name"]),
                    name(&p["base_url"])
                ),
                cx,
            ));
        }
        for (i, p) in e.profiles().iter().enumerate() {
            let id = name(&p["id"]).to_owned();
            let to_bind = id.clone();
            let current = selected.is_some_and(|s| s["id"] == p["id"]);
            let confirm = e.remove.as_ref() == Some(&id);
            choices = choices.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .p_3()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(if current { t.primary } else { t.border })
                    .child(
                        v_flex()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(name(&p["name"]).to_owned()),
                            )
                            .child(muted(
                                format!("{} · {}", name(&p["model_name"]), name(&p["base_url"])),
                                cx,
                            )),
                    )
                    .child(
                        Button::new(("task-use", i))
                            .small()
                            .disabled(current)
                            .label(if current { "使用中" } else { "选用" })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.save_task_action(task.binding(Some(&to_bind)), cx)
                            })),
                    )
                    .when(!current, |r| {
                        r.child(
                            Button::new(("task-remove", i))
                                .ghost()
                                .small()
                                .label(if confirm { "确认移除" } else { "移除" })
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if confirm {
                                        s.save_task_action(
                                            json!({"kind":"remove","profile_id":id}),
                                            cx,
                                        )
                                    } else if let Some(e) = &mut s.task_models {
                                        e.remove = Some(id.clone());
                                        cx.notify()
                                    }
                                })),
                        )
                    }),
            );
        }
        let mut add = v_flex()
            .gap_2()
            .p_4()
            .rounded(px(14.))
            .border_1()
            .border_color(t.border)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("添加本机方案"),
            )
            .child(muted(
                "填写兼容 OpenAI 的本机服务地址，例如 http://127.0.0.1:8000/v1。仅支持免密服务。",
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(Input::new(&e.base)))
                    .child(
                        Button::new("task-fetch")
                            .small()
                            .label(if e.listing.is_some() {
                                "获取中…"
                            } else {
                                "获取模型"
                            })
                            .disabled(e.listing.is_some())
                            .on_click(cx.listener(|s, _, _, cx| s.list_task_models(cx))),
                    ),
            )
            .child(Input::new(&e.model));
        if let Some((base, models)) = &e.models
            && e.base.read(cx).value().trim() == base
        {
            let mut results = v_flex()
                .id("task-options")
                .max_h(px(150.))
                .overflow_y_scroll();
            for (i, value) in models.iter().enumerate() {
                let value = value.clone();
                let listed_at = base.clone();
                results = results.child(
                    Button::new(("task-option", i))
                        .ghost()
                        .small()
                        .label(value.clone())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if let Some(e) = &mut s.task_models
                                && e.base.read(cx).value().trim() == listed_at
                                && e.models
                                    .as_ref()
                                    .is_some_and(|(base, _)| *base == listed_at)
                            {
                                e.model
                                    .update(cx, |m, cx| m.set_value(value.clone(), w, cx));
                                e.models = None;
                                cx.notify();
                            }
                        })),
                );
            }
            add = add.child(results);
        }
        form.child(muted(task.detail(), cx)).child(choices).child(
            add.child(Input::new(&e.name)).child(
                h_flex().justify_end().child(
                    Button::new("task-create")
                        .primary()
                        .label("保存方案")
                        .on_click(cx.listener(|s, _, _, cx| s.create_task_profile(cx))),
                ),
            ),
        )
    }

    fn task_default(&self, task: ModelTask) -> String {
        if task == ModelTask::Todo {
            return "Mini 手动核对 · 侧栏跟随本机主模型".into();
        }
        if self.chosen.is_empty() {
            return "跟随主对话 · 尚未配置".into();
        }
        if matches!(task, ModelTask::Visual | ModelTask::ImageTranslation)
            && self.connection_state.remote.is_some()
        {
            return "当前主连接为远程服务，需选本机方案".into();
        }
        format!("跟随主对话 · {}", self.chosen)
    }
}

#[cfg(test)]
mod tests {
    use super::{ModelTask, TASKS};
    use crate::{Page, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    #[gpui_kit::test]
    fn settings_persists_each_receiver_without_switching_chat(cx: &mut TestAppContext) {
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.chosen = "chat".into();
                s.page(Page::Settings, w, cx);
            });
            w.render_frame(cx);
            w.click("task-models", cx);
            w.render_frame(cx);
            w.click(("task-edit", 0usize), cx);
            w.render_frame(cx);
            app.update(cx, |s, cx| {
                let e = s.task_models.as_ref().unwrap();
                e.base
                    .update(cx, |v, cx| v.set_value("http://127.0.0.1:7981/v1", w, cx));
                e.model.update(cx, |v, cx| v.set_value("local-task", w, cx));
            });
            w.render_frame(cx);
            w.click("task-create", cx);
            for (i, task) in TASKS.into_iter().enumerate() {
                w.render_frame(cx);
                if i != 0 {
                    w.click(("task-edit", i), cx);
                    w.render_frame(cx);
                }
                w.click(("task-use", 0usize), cx);
                let s = app.read(cx);
                let pinned = s.pinned_task(task).unwrap().expect("saved receiver");
                assert_eq!(pinned.name, "local-task");
                assert_eq!(pinned.endpoint.base(), "http://127.0.0.1:7981/v1");
                assert_eq!(s.chosen, "chat");
                assert_eq!(s.local_mini_model("ask").unwrap().name, "chat");
                assert_eq!(s.local_mini_model("layout").unwrap().name, "local-task");
                if task != ModelTask::Translation {
                    assert_eq!(s.local_mini_model("text").unwrap().name, "chat");
                }
            }
            w.render_frame(cx);
            w.click("task-model-back", cx);
            w.render_frame(cx);
            w.click("task-models", cx);
            w.render_frame(cx);
            for task in TASKS {
                assert!(
                    app.read(cx)
                        .task_models
                        .as_ref()
                        .unwrap()
                        .selected(task)
                        .is_some()
                );
            }
            w.click(("task-edit", 0usize), cx);
            w.render_frame(cx);
            let old = app.read(cx).local_mini_model("layout").unwrap();
            w.click("task-default", cx);
            let s = app.read(cx);
            assert!(!s.unchanged_task_target(&old, ModelTask::ImageTranslation));
            assert_eq!(s.local_mini_model("layout").unwrap().name, "chat");
            assert_eq!(s.local_mini_model("text").unwrap().name, "local-task");
            assert_eq!(
                s.task_target(ModelTask::Minutes).unwrap().name,
                "local-task"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn incompatible_todo_model_is_rejected_before_binding(cx: &mut TestAppContext) {
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Settings, w, cx);
                s.open_task_models(w, cx);
                let e = s.task_models.as_ref().unwrap();
                e.model
                    .update(cx, |v, cx| v.set_value("a".repeat(161), w, cx));
                e.name.update(cx, |v, cx| v.set_value("short", w, cx));
                s.create_task_profile(cx);
                let id = s.task_models.as_ref().unwrap().profiles()[0]["id"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                s.save_task_action(ModelTask::Todo.binding(Some(&id)), cx);
                assert!(s.notice.contains("不支持"));
                assert!(s.pinned_task(ModelTask::Todo).unwrap().is_none());
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn stale_desktop_choice_does_not_overwrite_panel_change(cx: &mut TestAppContext) {
        let (window, app) = fixture(cx, false);
        cx.update_window(window,|_,w,cx|{
            app.update(cx,|s,cx|{
                s.page(Page::Settings,w,cx);
                s.open_task_models(w,cx);
                let e=s.task_models.as_ref().unwrap();
                e.model.update(cx,|v,cx|v.set_value("one",w,cx));
                s.create_task_profile(cx);
                let id=s.task_models.as_ref().unwrap().profiles()[0]["id"].clone();
                let db=s.local.as_ref().unwrap();
                let saved=db.host_config(&serde_json::json!({"type":"model.center.save","config_revision":db.host_config_revision().unwrap(),"action":{"kind":"bind","scope":"meeting_minutes","profile_id":id}}));
                assert_eq!(saved.response["type"],"model.center.state");
                s.save_task_action(ModelTask::Minutes.binding(None),cx);
                assert!(s.notice.contains("未覆盖"));
                assert_eq!(s.task_target(ModelTask::Minutes).unwrap().name,"one");
                assert!(s.task_models.as_ref().unwrap().selected(ModelTask::Minutes).is_some());
            });
        }).unwrap();
    }
}
