//! The saved assistant has a conversation surface. Launch configuration
//! stays in Settings and the manual setup flow.
use super::*;

impl Workspace {
    pub(in crate::ui) fn dedicated_agent(&self) -> bool {
        let t = &self.studio.tools;
        self.page == Page::Resources
            && self.local.is_some()
            && !self.studio.tool_settings
            && self.client.reader.is_none()
            && t.show
            && t.mode == Mode::Agent
            && t.hub.is_none()
            && (t.profiles.selected.is_some() || t.setup.is_some())
            && t.agent_owner.is_some()
            && (t.pending.is_some() || t.form_available() || t.setup.is_some())
            && self.plugin_review().is_none()
            && self.held_agent().is_none()
            && (!self.studio.runtime.busy(Service::Tools)
                || self
                    .studio
                    .runtime
                    .acp
                    .as_ref()
                    .is_some_and(|a| t.last_desktop_job == Some(a.job)))
    }

    pub(in crate::ui) fn agent_title(&self) -> String {
        let tools = &self.studio.tools;
        if tools.setup.is_some() {
            return "外部助手连接".into();
        }
        let Some(entry) = &tools.profiles.selected else {
            return "外部助手".into();
        };
        let root = entry
            .local_agent_directory()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy());
        root.map_or_else(
            || entry.name.clone(),
            |dir| format!("{}  /  {dir}", entry.name),
        )
    }

    pub(in crate::ui) fn agent_chat(
        &self,
        narrow: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = &self.studio.tools;
        let active = self.running_acp_snapshot();
        let live = active.as_ref();
        let direct = self.direct_turn();
        let session = t.conversation.is_some();
        let mut area = v_flex()
            .id("resources-scroll")
            .test_support()
            .mx_auto()
            .w_full()
            .max_w(px(810.))
            .flex_1()
            .min_h_0()
            .min_w_0()
            .px(if narrow { px(14.) } else { px(28.) })
            .pb_4()
            .gap_2()
            .text_size(px(15.))
            .line_height(px(24.));
        if t.pending.is_some() {
            return area.overflow_y_scroll().child(self.tools_view(cx));
        }
        if t.setup.is_some() {
            return area.overflow_y_scroll().child(self.setup_agent_view(cx));
        }
        if self.panel == Panel::Agents && t.chooser.is_some() {
            return area.items_center().child(self.agent_menu(cx));
        }
        if live.is_none() {
            area = area.child(
                h_flex()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .flex_none()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .child(
                                Button::new("acp-switch")
                                    .ghost()
                                    .small()
                                    .icon(icon("chevrons-up-down").size(px(14.)))
                                    .label("切换助手")
                                    .on_click(cx.listener(|s, _, w, cx| s.show_agent_menu(w, cx))),
                            )
                            .child(self.agent_project_button(cx))
                            .when(!session, |bar| {
                                bar.child(
                                    Button::new("acp-repair")
                                        .small()
                                        .ghost()
                                        .icon(icon("settings").size(px(14.)))
                                        .label("连接设置")
                                        .tooltip("查看程序、工作目录或修复连接")
                                        .on_click(cx.listener(|s, _, w, cx| {
                                            s.repair_selected_agent(w, cx)
                                        })),
                                )
                            }),
                    )
                    .when(session, |v| {
                        v.child(
                            h_flex()
                                .gap_2()
                                .child(div().size(px(7.)).rounded_full().bg(rgb(0x23886b)))
                                .child(muted(
                                    if direct.is_some() {
                                        "可直接追问"
                                    } else {
                                        "逐轮确认"
                                    },
                                    cx,
                                )),
                        )
                    })
                    .children(self.conversation_controls(cx)),
            );
        }
        if live.is_none()
            && let Some(hint) = crate::execution::agent_recovery(&self.notice)
        {
            area = area.child(muted(hint, cx));
        }
        if !t.agent.transcript.has_turns()
            && let Some(warning) = &t.agent.transcript.warning
        {
            area = area.child(muted(warning.clone(), cx));
        }
        if let Some(history) = self.dialogue(live, cx) {
            area = area.child(history);
        } else {
            let name = t
                .profiles
                .selected
                .as_ref()
                .map(|p| p.name.as_str())
                .unwrap_or("外部助手");
            area = area.child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .justify_center()
                    .items_center()
                    .gap_3()
                    .child(
                        icon("terminal")
                            .size(px(30.))
                            .text_color(cx.theme().primary),
                    )
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("与 {name} 对话")),
                    )
                    .child(muted(
                        "先说说你要做什么，发送前可以核对工作目录和请求内容。",
                        cx,
                    )),
            );
        }
        area = area.children(self.queue_rows(live, cx));
        if let Some(snap) = live {
            return area
                .when_some(snap.pending.as_ref(), |v, p| {
                    v.child(self.acp_permission(snap, p, cx))
                })
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .flex_none()
                        .p_2()
                        .child(muted(
                            if snap.stopping {
                                "正在停止…"
                            } else if snap.pending.is_some() {
                                "等你确认读取"
                            } else {
                                snap.phase.unwrap_or("等待助手回复")
                            },
                            cx,
                        ))
                        .child(self.progress(Service::Tools, cx)),
                )
                .when(!snap.stopping, |v| {
                    v.child(self.running_composer(snap.job, cx))
                });
        }
        let goal = t.agent.task.read(cx).value();
        let disabled = goal.trim().is_empty() || !t.current(self.local.as_ref());
        let resume = t.can_resume();
        let send = if let Some(owner) = direct {
            Button::new("acp-send")
                .primary()
                .label("发送追问")
                .tooltip(if cfg!(target_os = "macos") {
                    "⌘ Enter 发送追问"
                } else {
                    "Ctrl + Enter 发送追问"
                })
                .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                    s.submit_followup(owner, &goal, e.click_count(), w, cx)
                }))
        } else if resume {
            Button::new("acp-resume")
                .primary()
                .label("核对并接续")
                .tooltip("接续助手保留的上下文，只发送本次的新问题")
                .on_click(cx.listener(|s, _, w, cx| s.review_destination(true, w, cx)))
        } else {
            Button::new("prepare-process")
                .primary()
                .label("核对并发送")
                .accessibility_label("核对本次运行")
                .on_click(cx.listener(|s, _, w, cx| s.review_tool(w, cx)))
        };
        area.child(
            v_flex()
                .gap_2()
                .flex_none()
                .when_some(
                    t.agent.recovery(self.studio.runtime.acp.as_ref()),
                    |v, note| v.child(muted(note, cx)),
                )
                .children(self.agent_settings(cx))
                .children(self.access_menu(cx))
                .child(
                    v_flex()
                        .border_1()
                        .border_color(border_control(cx.theme().is_dark()))
                        .rounded(px(18.))
                        .bg(cx.theme().background)
                        .shadow_sm()
                        .p(px(11.))
                        .gap_2()
                        .child(
                            div().px_1().child(
                                Textarea::new(&t.agent.task)
                                    .appearance(false)
                                    .aria_label("智能体任务"),
                            ),
                        )
                        .child(
                            h_flex()
                                .justify_between()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .flex_wrap()
                                        .child(self.intent_switch(cx))
                                        .child(self.access_button(cx)),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .when(resume, |v| {
                                            v.child(
                                                Button::new("prepare-process")
                                                    .xsmall()
                                                    .ghost()
                                                    .label("另开会话")
                                                    .disabled(disabled)
                                                    .tooltip("另开会话，只发送输入框里的新问题")
                                                    .on_click(cx.listener(|s, _, w, cx| {
                                                        s.review_tool(w, cx)
                                                    })),
                                            )
                                        })
                                        .when(direct.is_some(), |v| {
                                            v.child(
                                                Button::new("prepare-process")
                                                    .xsmall()
                                                    .ghost()
                                                    .icon(icon("shield"))
                                                    .accessibility_label("核对本次运行")
                                                    .tooltip("查看这次发送的完整请求")
                                                    .disabled(disabled)
                                                    .on_click(cx.listener(|s, _, w, cx| {
                                                        s.review_tool(w, cx)
                                                    })),
                                            )
                                        })
                                        .child(
                                            send.disabled(disabled)
                                                .rounded(px(12.))
                                                .small()
                                                .icon(icon("arrow-up")),
                                        ),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .justify_between()
                        .flex_wrap()
                        .gap_1()
                        .px_1()
                        .child(muted(
                            if direct.is_some() {
                                if cfg!(target_os = "macos") {
                                    "⌘ Enter 发送 · Enter 换行"
                                } else {
                                    "Ctrl + Enter 发送 · Enter 换行"
                                }
                            } else if resume {
                                "接续将沿用原上下文，不重发已完成的任务"
                            } else if t.conversation.as_ref().is_some_and(|s| s.choices.changed()) {
                                "发送前核对新设置，草稿保留"
                            } else if t
                                .conversation
                                .as_ref()
                                .is_some_and(|s| s.link.settings_changed())
                            {
                                "助手更新了设置，请核对后继续"
                            } else if session {
                                "下一轮仍需确认"
                            } else {
                                "发送前确认 · 可选择连续对话"
                            },
                            cx,
                        ))
                        .child(muted("问答保存在本机", cx)),
                ),
        )
    }
}
