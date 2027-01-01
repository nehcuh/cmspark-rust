use super::*;

#[derive(Clone, PartialEq, Eq)]
struct Address {
    owner: agents::Owner,
    connection: String,
    session: Option<Uuid>,
    general: bool,
}

impl Workspace {
    fn access_address(&self) -> Option<Address> {
        let t = &self.studio.tools;
        Some(Address {
            owner: t.agent_owner.clone()?,
            connection: t.profiles.selected.as_ref()?.connection_id().to_owned(),
            session: t.conversation.as_ref().map(|v| v.generation),
            general: t.agent.general(),
        })
    }

    fn access_ready(&self, address: &Address, w: &Window, cx: &App) -> bool {
        w.is_window_active()
            && self.dedicated_agent()
            && self.panel == Panel::None
            && self.tool_form_current()
            && self.access_address().as_ref() == Some(address)
            && self.studio.tools.current(self.local.as_ref())
            && !self.studio.tools.agent.task.read(cx).is_composing()
            && self
                .local
                .as_ref()
                .is_some_and(|db| agents::Owner::read(db).ok().as_ref() == Some(&address.owner))
    }

    pub(in crate::ui::tools) fn access_button(&self, cx: &Context<Self>) -> Button {
        let t = &self.studio.tools;
        let addr = self.access_address();
        let saved = self
            .local
            .as_ref()
            .and_then(|db| t.saved_policy(db).ok().flatten());
        let choice = t.effective_choice(saved);
        let scope = if choice.project {
            " · 项目"
        } else if t.access.staged.is_some() && t.conversation.is_none() {
            " · 待确认"
        } else if choice.policy != Policy::Ask && t.conversation.is_some() {
            " · 本次会话"
        } else {
            ""
        };
        Button::new("acp-access")
            .xsmall()
            .ghost()
            .icon(icon("shield").size(px(13.)))
            .label(format!("权限 · {}{scope}", choice.policy.label()))
            .tooltip("查看工具权限、授权范围或撤销项目信任")
            .disabled(addr.is_none())
            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                if e.click_count() != 1 || !addr.as_ref().is_some_and(|a| s.access_ready(a, w, cx))
                {
                    return;
                }
                let t = &mut s.studio.tools;
                t.access.open = !t.access.open;
                cx.notify();
            }))
    }

    pub(in crate::ui::tools) fn access_menu(&self, cx: &Context<Self>) -> Option<Div> {
        let t = &self.studio.tools;
        if !t.access.open {
            return None;
        }
        let address = self.access_address()?;
        let saved = t.saved_policy(self.local.as_ref()?).ok().flatten();
        let current = t.effective_choice(saved);
        let mut choices = h_flex().gap_1().flex_wrap();
        for (i, policy) in [Policy::Ask, Policy::Read, Policy::Auto, Policy::Never]
            .into_iter()
            .enumerate()
        {
            let owner = address.clone();
            let unsupported = policy.general_only() && !owner.general;
            choices = choices.child(
                Button::new(("acp-policy", i))
                    .small()
                    .rounded(px(9.))
                    .label(policy.label())
                    .disabled(unsupported)
                    .tooltip(if unsupported {
                        "仅在普通对话可选"
                    } else {
                        policy.description()
                    })
                    .when_else(policy == current.policy, |b| b.primary(), |b| b.ghost())
                    .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                        if e.click_count() != 1 || unsupported || !s.access_ready(&owner, w, cx) {
                            return;
                        }
                        let t = &mut s.studio.tools;
                        if !t.access.open {
                            return;
                        }
                        if policy != current.policy {
                            t.conversation = None;
                            t.reconnect = None;
                            t.access.staged = Some(policy);
                            s.notice.clear();
                        }
                        t.access.open = false;
                        t.agent.task.update(cx, |v, cx| v.focus(w, cx));
                        cx.notify();
                    })),
            );
        }
        let hint = if t.conversation.is_some() {
            "更改权限会结束当前进程，保留历史和草稿。下一轮重新核对。"
        } else if address.owner.project.is_none() {
            "项目外只对本次生效。选择项目后，可在发送前记住权限。"
        } else if !address.general {
            "审查和起草只提供读取授权。切回对话可选更多权限。"
        } else {
            "本次选择在发送前确认。可同时信任当前项目里的这个连接。"
        };
        let mut card = v_flex()
            .flex_none()
            .gap_1()
            .p_2()
            .rounded(px(10.))
            .bg(cx.theme().muted)
            .child(choices)
            .child(muted(current.policy.description(), cx))
            .child(muted(hint, cx));
        if let Some(stored) = saved {
            let project = self.selected_project_name().unwrap_or("本项目");
            card = card.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .justify_between()
                    .child(muted(format!("{project} · 已记住{}", stored.label()), cx))
                    .child(
                        Button::new("acp-revoke")
                            .xsmall()
                            .ghost()
                            .label("撤销项目信任")
                            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                if e.click_count() != 1
                                    || !s.access_ready(&address, w, cx)
                                    || !s.studio.tools.access.open
                                {
                                    return;
                                }
                                let Some(project) = address.owner.project.as_deref() else {
                                    return;
                                };
                                let db = s.local.as_ref().unwrap();
                                let t = &mut s.studio.tools;
                                if t.saved_policy(db).ok().flatten() != Some(stored) {
                                    return;
                                }
                                t.conversation = None;
                                t.reconnect = None;
                                t.access.reset();
                                s.notice = match db.set_acp_trust(
                                    project,
                                    &address.connection,
                                    "",
                                    None,
                                ) {
                                    Ok(()) => "已撤销本项目对此助手的信任。历史和草稿保留。".into(),
                                    Err(e) => format!("未能撤销，请重试。{e}"),
                                };
                                cx.notify();
                            })),
                    ),
            );
        }
        Some(card)
    }

    pub(in crate::ui::tools) fn access_review(&self, p: &Prepared, cx: &Context<Self>) -> Div {
        let t = &self.studio.tools;
        let ticket = p.ticket;
        let Some(review) = t.access.review.as_ref().filter(|r| r.ticket == ticket) else {
            return muted(p.approval_scope(), cx);
        };
        let choice = review.grant.choice;
        let project = self
            .selected_project_name()
            .unwrap_or("当前项目")
            .to_owned();
        let mut card = v_flex().gap_1();
        if choice.policy == Policy::Ask {
            return card.child(muted(p.approval_scope(), cx));
        }
        let label = if choice.project {
            format!("已信任 · {project}")
        } else if review.remember {
            format!("本项目 · {project}")
        } else {
            "仅本次会话".into()
        };
        let mut row = h_flex().justify_between().gap_2().flex_wrap().child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("{} · {label}", choice.policy.label())),
        );
        if !choice.project
            && review.grant.project.is_some()
            && review.previous != Some(choice.policy)
        {
            row = row.child(
                Switch::new("acp-remember")
                    .small()
                    .label(if review.previous.is_some() {
                        "替换本项目权限"
                    } else {
                        "记住本项目"
                    })
                    .checked(review.remember)
                    .on_change(cx.listener(move |s, value: &bool, w, cx| {
                        if !w.is_window_active() {
                            return;
                        }
                        let t = &mut s.studio.tools;
                        if t.pending.as_ref().is_some_and(|p| p.ticket == ticket)
                            && let Some(r) = t.access.review.as_mut().filter(|r| r.ticket == ticket)
                        {
                            r.remember = *value;
                            cx.notify();
                        }
                    })),
            );
        }
        card = card
            .child(row)
            .child(muted(choice.policy.description(), cx));
        if review.grant.project.is_some() {
            card = card.child(muted(
                "项目信任仅限此连接和工作目录。新进程仍需确认，可从「权限」撤销。",
                cx,
            ));
        }
        card.child(muted(
            "90 秒内确认。外部程序仍可使用当前账户的系统权限。",
            cx,
        ))
    }
}
