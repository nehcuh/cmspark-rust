//! A connection is a destination. Choosing one can populate an editor, but
//! never approves a request, replays an operation or moves the main draft.
use super::*;
use crate::execution::profile::{self, Profile};
use uuid::Uuid;
mod setup;
pub(super) use setup::Setup;
#[cfg(test)]
mod tests;

pub(super) struct Chooser {
    id: Uuid,
    owner: agents::Owner,
    from_chat: bool,
    append: bool,
    entries: Vec<(Profile, Option<String>)>,
}

impl Tools {
    pub(crate) fn dismiss_agent_menu(&mut self) {
        self.chooser = None;
    }
}

fn preflight(entry: &Profile) -> Result<()> {
    if entry.disabled {
        return Err("连接已停用。可另存为本机连接或选择其他助手。".into());
    }
    // Only inspect local metadata and the saved binding. Do not start a
    // subprocess, read the credential store, or claim the user is logged in.
    entry.prepare(Mode::Agent, "核对本地连接", "").map(|_| ())
}

impl Workspace {
    pub(super) fn repair_selected_agent(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.dedicated_agent() || !self.tool_form_current() || self.panel != Panel::None {
            return;
        }
        let t = &self.studio.tools;
        if t.agent.task.read(cx).is_composing() {
            self.notice = crate::ime::FINISH.into();
            cx.notify();
            return;
        }
        let Some(entry) = t.profiles.selected.clone() else {
            return;
        };
        if t.conversation.is_some() {
            self.show_agent_menu(w, cx);
            return;
        }
        let issue = preflight(&entry).err();
        self.start_agent_setup(Some(entry.clone()), Some(entry), issue, w, cx);
    }

    pub(in crate::ui) fn show_agent_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let main = self.page == Page::Chat;
        if !self.tool_controls_available()
            || self.linked()
            || self.archived
            || (main && (self.sending() || self.unread_draft))
            || (!main && !self.dedicated_agent())
        {
            return;
        }
        if self.input.read(cx).is_composing()
            || self.studio.tools.agent.task.read(cx).is_composing()
        {
            self.notice = crate::ime::FINISH.into();
            cx.notify();
            return;
        }
        if main {
            self.bind_agent_draft(w, cx);
        }
        let Some(owner) = self.studio.tools.agent_owner.clone() else {
            return;
        };
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let profiles = match profile::list(db) {
            Ok(rows) => rows,
            Err(e) => {
                self.notice = e;
                cx.notify();
                return;
            }
        };
        let entries = profiles
            .into_iter()
            .filter(|p| p.mode() == Mode::Agent)
            .map(|p| {
                let problem = preflight(&p).err();
                (p, problem)
            })
            .collect();
        self.close_panel();
        self.notice.clear();
        self.panel = Panel::Agents;
        self.studio.tools.chooser = Some(Chooser {
            id: Uuid::new_v4(),
            owner,
            from_chat: main,
            append: false,
            entries,
        });
        w.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(in crate::ui) fn dismiss_agents(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.panel != Panel::Agents {
            return;
        }
        self.close_panel();
        if self.page == Page::Chat {
            self.input.update(cx, |v, cx| v.focus(w, cx));
        } else {
            self.studio
                .tools
                .agent
                .task
                .update(cx, |v, cx| v.focus(w, cx));
        }
        cx.notify();
    }

    fn pick_agent(
        &mut self,
        id: Uuid,
        index: Option<usize>,
        repair: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel != Panel::Agents
            || !self.tool_controls_available()
            || self.linked()
            || self.archived
        {
            return;
        }
        let t = &self.studio.tools;
        let Some(menu) = t.chooser.as_ref().filter(|m| m.id == id) else {
            return;
        };
        let main = menu.from_chat;
        if main && (self.page != Page::Chat || self.sending() || self.unread_draft)
            || !main && !self.dedicated_agent()
        {
            return;
        }
        if t.agent.task.read(cx).is_composing() || self.input.read(cx).is_composing() {
            self.notice = crate::ime::FINISH.into();
            cx.notify();
            return;
        }
        let Some(db) = self.local.as_ref() else {
            return;
        };
        if agents::Owner::read(db).ok().as_ref() != Some(&menu.owner)
            || t.agent_owner.as_ref() != Some(&menu.owner)
        {
            self.close_panel();
            self.notice = "对话或项目已更改，请重选外部助手。".into();
            cx.notify();
            return;
        }
        let row = match index {
            Some(i) => {
                let Some((entry, _)) = menu.entries.get(i) else {
                    return;
                };
                Some(entry.clone())
            }
            None => None,
        };
        if let Some(entry) = &row
            && !profile::list(db).is_ok_and(|v| v.contains(entry))
        {
            self.close_panel();
            self.notice = "连接已变化，请重选助手。草稿已保留。".into();
            cx.notify();
            return;
        }
        if !main
            && !repair
            && row == t.profiles.selected
            && row.as_ref().is_some_and(|p| preflight(p).is_ok())
        {
            self.dismiss_agents(w, cx);
            return;
        }
        let previous = t
            .profiles
            .selected
            .clone()
            .filter(|p| !main && p.mode() == Mode::Agent);
        let answer = t.agent.task.read(cx).value();
        let input = self.input.read(cx).value();
        let transfer = main
            && !input.trim().is_empty()
            && self.draft_taints.is_public()
            && (answer.is_empty() || menu.append && answer != input);
        if main {
            if let Err(reason) = self.stash(cx) {
                self.notice = reason;
                self.close_panel();
                cx.notify();
                return;
            }
            self.page(Page::Resources, w, cx);
            self.open_tool_mode(Mode::Agent, w, cx);
        } else {
            self.close_panel();
        }
        let tools = &mut self.studio.tools;
        if transfer {
            let text = if answer.is_empty() {
                input.to_string()
            } else {
                format!("{answer}\n\n{input}")
            };
            tools.agent.replace_question(text, w, cx);
        }
        let problem = row.as_ref().and_then(|p| preflight(p).err());
        if repair || row.is_none() || problem.is_some() {
            self.start_agent_setup(row, previous, problem, w, cx);
        } else {
            tools.select(row, w, cx);
            tools.agent.task.update(cx, |v, cx| v.focus(w, cx));
            self.notice.clear();
        }
        self.persist_agent_draft(cx);
        cx.notify();
    }

    pub(in crate::ui) fn agent_menu(&self, cx: &Context<Self>) -> Div {
        let t = &self.studio.tools;
        let Some(menu) = t.chooser.as_ref() else {
            return div();
        };
        let id = menu.id;
        let mut list = v_flex()
            .id("agent-picker-rows")
            .overflow_y_scroll()
            .min_h_0()
            .max_h(px(250.))
            .gap_1();
        for (i, (entry, problem)) in menu.entries.iter().enumerate() {
            let name = entry.name.clone();
            let root = entry
                .local_agent_directory()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let selected = !menu.from_chat && t.profiles.selected.as_ref() == Some(entry);
            let state = if problem.is_some() {
                "需修复"
            } else if selected {
                "当前"
            } else {
                ""
            };
            let caption = if state.is_empty() {
                name.clone()
            } else {
                format!("{name}  ·  {state}")
            };
            let label = if problem.is_some() {
                format!("修复 {name}")
            } else {
                format!("选择 {name}")
            };
            list = list.child(
                h_flex()
                    .gap_1()
                    .flex_none()
                    .min_w_0()
                    .child(
                        Button::new(("acp-pick", i))
                            .ghost()
                            .flex_1()
                            .min_w_0()
                            .justify_start()
                            .h(px(52.))
                            .accessibility_label(label)
                            .tooltip(format!("{name} · {root}"))
                            .icon(
                                icon(if problem.is_some() {
                                    "circle-alert"
                                } else if selected {
                                    "check"
                                } else {
                                    "terminal"
                                })
                                .size(px(16.)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(caption),
                                    )
                                    .child(muted(root, cx).truncate().text_size(px(12.))),
                            )
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.pick_agent(id, Some(i), false, w, cx)
                            })),
                    )
                    .child(
                        Button::new(("acp-configure", i))
                            .ghost()
                            .small()
                            .icon(icon("settings"))
                            .accessibility_label(format!("配置 {name}"))
                            .tooltip("查看或修复连接")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.pick_agent(id, Some(i), true, w, cx)
                            })),
                    ),
            );
        }
        let task = t.agent.task.read(cx).value();
        let input = self.input.read(cx).value();
        let mut card = v_flex()
            .w_full()
            .max_w(px(472.))
            .max_h_full()
            .min_h_0()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(px(14.))
            .shadow_lg()
            .occlude()
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if menu.from_chat {
                                "交给外部助手"
                            } else {
                                "切换外部助手"
                            }),
                    )
                    .child(
                        Button::new("close-agents")
                            .ghost()
                            .xsmall()
                            .icon(icon("x"))
                            .accessibility_label("关闭助手列表")
                            .on_click(cx.listener(|s, _, w, cx| s.dismiss_agents(w, cx))),
                    ),
            );
        if menu.from_chat && !input.trim().is_empty() {
            if !self.draft_taints.is_public() {
                card = card.child(muted(
                    "主对话包含受保护的材料，已保留原稿。请单独填写给外部助手的任务。",
                    cx,
                ));
            } else if !task.is_empty() && task != input {
                card = card.child(
                    Button::new("agent-append")
                        .small()
                        .ghost()
                        .label(if menu.append {
                            "已选追加主窗口文字 · 取消追加"
                        } else {
                            "保留助手原稿 · 另追加主窗口文字"
                        })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(m) = s.studio.tools.chooser.as_mut().filter(|m| m.id == id)
                            {
                                m.append = !m.append;
                                cx.notify();
                            }
                        })),
                );
            } else {
                card = card.child(muted(
                    "仅带入输入框文字。原稿保留，不附网页、附件或历史。",
                    cx,
                ));
            }
        } else if t.conversation.is_some() {
            card = card.child(muted(
                "更换助手或修改连接会结束当前会话，保留问题和本机记录。",
                cx,
            ));
        }
        card.when(menu.entries.is_empty(), |v| {
            v.child(muted("还没有保存的助手。可查找本机程序或手动选择。", cx))
        })
        .child(list)
        .child(
            Button::new("agent-add")
                .ghost()
                .small()
                .icon(icon("plus"))
                .label("添加外部助手")
                .on_click(cx.listener(move |s, _, w, cx| s.pick_agent(id, None, true, w, cx))),
        )
    }
}
