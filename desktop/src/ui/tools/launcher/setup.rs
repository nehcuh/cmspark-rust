use super::*;

pub(in crate::ui::tools) struct Setup {
    pub(in crate::ui::tools) original: Option<Profile>,
    back: Option<Profile>,
    carry: Option<dialogue::context::Carry>,
    owner: agents::Owner,
    pub(in crate::ui::tools) problem: Option<String>,
    discover: bool,
    alternatives: Vec<Profile>,
}

impl Setup {
    pub(in crate::ui::tools) fn replaceable(&self) -> Option<&Profile> {
        self.original
            .as_ref()
            .filter(|p| !p.shared && !p.disabled && !p.authenticated())
    }
}

impl Workspace {
    pub(super) fn start_agent_setup(
        &mut self,
        original: Option<Profile>,
        back: Option<Profile>,
        problem: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = &mut self.studio.tools;
        let Some(owner) = t.agent_owner.clone() else {
            return;
        };
        let discover = original.is_none();
        let carry = t.agent.transcript.carry.take();
        t.select(None, w, cx);
        if let Some((program, root, args)) = original.as_ref().and_then(Profile::agent_config) {
            t.program = Some(program.to_owned());
            t.directory = Some(root.to_owned());
            t.arguments
                .update(cx, |v, cx| v.set_value(args.to_owned(), w, cx));
        }
        let alternatives = t
            .profiles
            .rows
            .iter()
            .filter(|p| {
                !discover
                    && p.mode() == Mode::Agent
                    && !p.authenticated()
                    && Some(*p) != original.as_ref()
                    && preflight(p).is_ok()
            })
            .take(4)
            .cloned()
            .collect();
        t.setup = Some(Setup {
            alternatives,
            original,
            back,
            carry,
            owner,
            problem,
            discover,
        });
        self.notice.clear();
        if discover {
            self.discover_agents(cx);
        }
        cx.notify();
    }

    pub(in crate::ui::tools) fn agent_setup_current(&self) -> bool {
        let t = &self.studio.tools;
        let Some(state) = &t.setup else { return false };
        self.page == Page::Resources
            && t.mode == Mode::Agent
            && t.conversation.is_none()
            && t.show
            && t.agent_owner.as_ref() == Some(&state.owner)
            && self
                .local
                .as_ref()
                .is_some_and(|db| agents::Owner::read(db).ok().as_ref() == Some(&state.owner))
    }

    fn leave_agent_setup(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.tool_form_current() || !self.agent_setup_current() {
            return;
        }
        let t = &mut self.studio.tools;
        if t.agent.task.read(cx).is_composing() {
            self.notice = crate::ime::FINISH.into();
            cx.notify();
            return;
        }
        let Some(state) = t.setup.take() else { return };
        let back = state
            .back
            .filter(|p| self.local.as_ref().is_some_and(|db| p.current_in(db)));
        t.select(back, w, cx);
        if t.profiles.selected.is_some() {
            t.agent.transcript.carry = state.carry;
        }
        self.notice.clear();
        if t.profiles.selected.is_some() {
            t.agent.task.update(cx, |v, cx| v.focus(w, cx));
        } else {
            self.page(Page::Chat, w, cx);
            self.show_agent_menu(w, cx);
        }
        cx.notify();
    }

    pub(in crate::ui::tools) fn setup_agent_view(&self, cx: &Context<Self>) -> Div {
        let t = &self.studio.tools;
        let state = t.setup.as_ref().unwrap();
        let mut panel = v_flex().gap_3().p_2().w_full().min_w_0();
        let form = self.profile_editing(cx);
        let title = state.original.as_ref().map_or_else(
            || "添加外部助手".to_string(),
            |p| format!("修复连接 · {}", p.name),
        );
        if form.is_none() {
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        Button::new("acp-setup-back")
                            .small()
                            .ghost()
                            .label(if state.back.is_some() {
                                "返回对话"
                            } else {
                                "返回助手列表"
                            })
                            .on_click(cx.listener(|s, _, w, cx| s.leave_agent_setup(w, cx))),
                    ),
            );
        }
        let text = t.agent.task.read(cx).value();
        if !text.is_empty() {
            panel = panel.child(
                h_flex()
                    .gap_2()
                    .rounded(px(9.))
                    .bg(cx.theme().muted)
                    .p_2()
                    .child(muted("待发送", cx))
                    .child(div().min_w_0().flex_1().truncate().child(text)),
            );
        }
        if let Some(form) = form {
            return panel.child(form);
        }
        if let Some(error) = &state.problem {
            let next = crate::execution::agent_recovery(error).unwrap_or(error);
            panel = panel.child(
                div()
                    .rounded(px(9.))
                    .bg(cx.theme().accent)
                    .p_3()
                    .child(next.to_owned()),
            );
        }
        let path =
            |id: &'static str, caption: &'static str, kind: ToolPath, item: &Option<PathBuf>| {
                let value = item
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "尚未选择".into());
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_3()
                            .justify_between()
                            .child(div().font_weight(FontWeight::MEDIUM).child(caption))
                            .child(
                                Button::new(id)
                                    .small()
                                    .ghost()
                                    .icon(icon("folder-open"))
                                    .label(if item.is_some() {
                                        "更换"
                                    } else {
                                        "选择…"
                                    })
                                    .accessibility_label(format!("选择{caption}"))
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        if s.agent_setup_current() {
                                            s.choose_tool_path(kind, w, cx)
                                        }
                                    })),
                            ),
                    )
                    .child(muted(value, cx))
            };
        panel = panel.child(path("pick-program", "程序", ToolPath::Program, &t.program));
        if !state.discover {
            // No profile credential, directory or previous permission is copied.
            let mut shortcuts = h_flex().gap_1().flex_wrap();
            for (i, p) in state.alternatives.iter().cloned().enumerate() {
                shortcuts = shortcuts.child(
                    Button::new(("acp-reuse-program", i))
                        .small()
                        .ghost()
                        .label(format!("使用 {} 的程序", p.name))
                        .tooltip("仅填入程序和启动参数，工作目录保持不变")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if !s.agent_setup_current()
                                || !s.tool_form_current()
                                || !s.local.as_ref().is_some_and(|db| p.current_in(db))
                            {
                                return;
                            }
                            if let Err(e) = preflight(&p) {
                                s.notice = e;
                                cx.notify();
                                return;
                            }
                            let Some((program, _, args)) = p.agent_config() else {
                                return;
                            };
                            let tools = &mut s.studio.tools;
                            tools.picker = None;
                            tools.program = Some(program.to_owned());
                            tools
                                .arguments
                                .update(cx, |v, cx| v.set_value(args.to_owned(), w, cx));
                            tools.setup.as_mut().unwrap().problem = None;
                            s.notice.clear();
                            cx.notify();
                        })),
                );
            }
            panel = panel.child(
                shortcuts.child(
                    Button::new("acp-discover")
                        .small()
                        .ghost()
                        .label("查找本机助手")
                        .on_click(cx.listener(|s, _, _, cx| {
                            if s.agent_setup_current() && s.tool_form_current() {
                                s.studio.tools.setup.as_mut().unwrap().discover = true;
                                s.discover_agents(cx);
                            }
                        })),
                ),
            );
        } else {
            panel = panel.child(self.agent_choices(cx));
        }
        panel
            .child(path(
                "pick-cwd",
                "工作目录",
                ToolPath::Directory,
                &t.directory,
            ))
            .child(
                v_flex()
                    .gap_1()
                    .child(div().child("启动参数"))
                    .child(Textarea::new(&t.arguments).aria_label("启动参数")),
            )
            .child(muted(
                if state.original.is_some() && state.replaceable().is_none() {
                    "此连接涉及共享、凭据或停用状态。更改会另存为本机连接，原连接不变。"
                } else {
                    "只检查本机配置，保存后回到草稿。首次运行时再确认。"
                },
                cx,
            ))
            .child(
                h_flex().justify_end().child(
                    Button::new("profile-new")
                        .primary()
                        .label("核对连接")
                        .disabled(
                            t.program.is_none() || t.directory.is_none() || t.picker.is_some(),
                        )
                        .on_click(cx.listener(|s, _, w, cx| {
                            if s.agent_setup_current() && s.tool_form_current() {
                                if s.studio.tools.arguments.read(cx).is_composing() {
                                    s.notice = crate::ime::FINISH.into();
                                    cx.notify();
                                    return;
                                }
                                s.edit_profile(w, cx)
                            }
                        })),
                ),
            )
    }
}
