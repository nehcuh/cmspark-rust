//! Persist the two preferences independently. Only a request to a supported
//! receiver is translated to a wire parameter.
use super::*;
use crate::inference::Effort;

pub(crate) const CHAT: &[Effort] = &[
    Effort::None,
    Effort::Minimal,
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::XHigh,
    Effort::Max,
];
const AUX: &[Effort] = &[Effort::Low, Effort::None];

pub(crate) fn label(e: Effort) -> &'static str {
    match e {
        Effort::None => "关闭",
        Effort::Minimal => "最低",
        Effort::Low => "轻度",
        Effort::Medium => "中等",
        Effort::High => "高",
        Effort::XHigh => "极高",
        Effort::Max => "最高",
    }
}

impl Workspace {
    fn set_effort(&mut self, auxiliary: bool, effort: Effort, cx: &mut Context<Self>) {
        if self.page != Page::Settings
            || self.host.pair_settings
            || self.studio.quitting
            || self.studio.migration.busy()
        {
            return;
        }
        let (Some(db), Some(e)) = (&self.local, &mut self.task_models) else {
            return;
        };
        let result = Self::write_effort(db, auxiliary, effort, &e.state["config_revision"]);
        let fresh = db.host_config(&json!({"type":"model.center.get"})).response;
        if fresh["type"] == "model.center.state" {
            e.state = fresh;
        }
        if result.is_ok() {
            self.host_config_changed();
        }
        self.notice = result.unwrap_or_else(|e| e);
        cx.notify();
    }

    pub(crate) fn write_effort(
        db: &crate::Store,
        auxiliary: bool,
        effort: Effort,
        revision: &serde_json::Value,
    ) -> crate::Result<String> {
        let key = if auxiliary {
            "auxiliary_reasoning_effort"
        } else {
            "reasoning_effort"
        };
        let reply=db.host_config(&json!({"type":"config.set","config_revision":revision,"config":{"llm":{(key):effort}}}));
        match name(&reply.response["type"]) {
            "config.updated" if reply.response["config"]["llm"][key] == json!(effort) => {
                Ok(format!(
                    "{}思考强度已保存为「{}」，下一次请求生效。",
                    if auxiliary {
                        "普通任务"
                    } else {
                        "主对话"
                    },
                    label(effort)
                ))
            }
            "config.conflict" => Err("配置已在其他窗口更改，未覆盖。请重新选择。".into()),
            _ => Err("思考强度保存失败，请检查本机配置。".into()),
        }
    }

    fn effort_options(&self, auxiliary: bool, selected: Effort, cx: &Context<Self>) -> Div {
        let (id, title, choices) = if auxiliary {
            ("aux-effort", "普通任务", AUX)
        } else {
            ("chat-effort", "主对话", CHAT)
        };
        h_flex()
            .gap_1()
            .flex_wrap()
            .child(div().w(px(76.)).child(title))
            .children(choices.iter().enumerate().map(|(i, &value)| {
                Button::new((id, i))
                    .small()
                    .when_else(value == selected, |b| b.primary(), |b| b.ghost())
                    .label(label(value))
                    .on_click(cx.listener(move |s, _, _, cx| s.set_effort(auxiliary, value, cx)))
            }))
    }

    pub(super) fn effort_settings(&self, cx: &Context<Self>) -> Div {
        let card = v_flex()
            .gap_2()
            .rounded(px(14.))
            .border_1()
            .border_color(cx.theme().border)
            .p_3()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("思考强度"));
        let Some((chat, auxiliary)) = self
            .local
            .as_ref()
            .and_then(|db| db.reasoning_efforts().ok())
        else {
            return card.child(muted("无法读取思考偏好。", cx));
        };
        let hint = self
            .active_endpoint()
            .ok()
            .filter(|_| !self.chosen.is_empty())
            .map(
                |ep| match ep.with_effort(chat, false).wire_effort(&self.chosen) {
                    Some(level) => format!("当前主对话请求使用「{}」。", label(level)),
                    None => "当前主对话由服务决定思考强度。".to_owned(),
                },
            )
            .unwrap_or_default();
        card.child(self.effort_options(false, chat, cx))
            .child(self.effort_options(true, auxiliary, cx))
            .child(muted(
                format!("{hint}纪要、纠错、待办和摘要默认轻度。翻译和画面理解按模型能力调整。"),
                cx,
            ))
    }
}

#[cfg(test)]
mod tests {
    use crate::{Page, inference::Effort, store::host_config::ModelTask, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    #[gpui_kit::test]
    fn meeting_request_uses_the_users_auxiliary_choice_on_the_wire(cx: &mut TestAppContext) {
        use std::io::Write;
        let (window, app) = fixture(cx, false);
        for (index, expected) in [(0, "low"), (1, "none")] {
            let (base, server) = crate::inference::tests::serve(move |socket, _, body| {
                let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(request["model"], "group/never-stuck");
                assert_eq!(request["reasoning_effort"], expected);
                let frame = serde_json::json!({"choices":[{"delta":{"content":"ok"}}]});
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {frame}\n\ndata: [DONE]\n\n").unwrap();
            });
            let model = cx
                .update_window(window, |_, w, cx| {
                    app.update(cx, |s, cx| {
                        s.endpoint = base.clone();
                        s.connection_state = crate::connection::State::new(base.into());
                        s.chosen = "group/never-stuck".into();
                        s.page(Page::Settings, w, cx);
                        s.open_task_models(w, cx);
                        if index == 1 {
                            s.set_effort(true, Effort::None, cx);
                        }
                        s.task_target(ModelTask::Minutes).unwrap()
                    })
                })
                .unwrap();
            assert_eq!(
                model
                    .complete("test", serde_json::json!("synthetic"), Default::default())
                    .unwrap(),
                "ok"
            );
            server.join().unwrap();
        }
    }

    #[gpui_kit::test]
    fn changing_chat_effort_never_overrides_ordinary_work(cx: &mut TestAppContext) {
        let (w, app) = fixture(cx, false);
        cx.update_window(w, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.chosen = "group/never-stuck".into();
                s.page(Page::Settings, w, cx);
                s.open_task_models(w, cx);
            });
            let ordinary = |s: &crate::Workspace, task| {
                let m = s.task_target(task).unwrap();
                m.endpoint.wire_effort(&m.name)
            };
            w.render_frame(cx);
            w.click(("chat-effort", 4usize), cx);
            let s = app.read(cx);
            assert_eq!(
                s.local.as_ref().unwrap().reasoning_efforts().unwrap(),
                (Effort::High, Effort::Low)
            );
            let before = s.task_target(ModelTask::Minutes).unwrap();
            assert_eq!(ordinary(s, ModelTask::Minutes), Some(Effort::Low));
            assert_eq!(ordinary(s, ModelTask::Todo), Some(Effort::Low));
            assert_eq!(ordinary(s, ModelTask::Translation), None);
            assert_eq!(ordinary(s, ModelTask::ImageTranslation), None);
            assert_eq!(ordinary(s, ModelTask::Visual), Some(Effort::None));
            assert_eq!(
                s.chat_endpoint(s.active_endpoint().unwrap())
                    .unwrap()
                    .wire_effort(&s.chosen),
                None
            );
            w.render_frame(cx);
            w.click(("aux-effort", 1usize), cx);
            let s = app.read(cx);
            assert_eq!(
                s.local.as_ref().unwrap().reasoning_efforts().unwrap(),
                (Effort::High, Effort::None)
            );
            assert_eq!(ordinary(s, ModelTask::Minutes), Some(Effort::None));
            assert!(!s.unchanged_task_target(&before, ModelTask::Minutes));
        })
        .unwrap();
    }
}
