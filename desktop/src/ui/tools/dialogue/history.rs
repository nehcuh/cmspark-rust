//! Only explicit selections become input to a new process. Loading a thread
//! is local, does not attach an old session and does not replay a tool call.
use super::*;
use agents::Owner;
#[cfg(test)]
mod tests;

impl Transcript {
    pub(in crate::ui::tools) fn restore(&mut self, db: &Store, owner: &Owner) {
        match db.acp_history(owner.thread, owner.project.as_deref(), None) {
            Ok(rows) => {
                self.omitted = rows.len() > 20;
                self.turns = rows.into();
                if self.omitted {
                    self.turns.pop_front();
                }
                self.scroll.scroll_to_bottom();
                self.warning = None;
                self.confirm_clear = false;
            }
            Err(e) => self.warning = Some(format!("历史暂时无法读取。{e}")),
        }
    }
    pub(in crate::ui::tools) fn last_intent(&self) -> Option<String> {
        self.turns.back().map(|turn| turn.intent.clone())
    }
    pub(in crate::ui::tools) fn clear_carry(&mut self) {
        self.carry = None;
        self.inflight = None;
        self.expanded = false;
    }

    pub(in crate::ui::tools) fn sending(&mut self, job: u64) {
        self.inflight = self.carry.take().map(|v| (job, v));
        self.expanded = false;
    }

    fn earlier(&mut self, db: &Store, owner: &Owner, first: u64) -> Result<()> {
        if self.turns.front().map(|t| t.job) != Some(first) {
            return Ok(());
        }
        let rows = db.acp_history(owner.thread, owner.project.as_deref(), Some(first))?;
        self.omitted = rows.len() > 20;
        for row in rows.into_iter().rev().take(20) {
            self.turns.push_front(row);
        }
        Ok(())
    }
}

impl Workspace {
    pub(super) fn materialize_agent_thread(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let db = self.local.as_ref().ok_or("请重新打开对话。")?;
        let owner = Owner::read(db)?;
        if self.studio.tools.agent_owner.as_ref() != Some(&owner) {
            return Err("当前对话或项目已变化，请重新核对。".into());
        }
        if owner.thread != 0 {
            // Don't launch into a deleted or archived conversation.
            db.check_acp_thread(owner.thread, owner.project.as_deref())?;
            return Ok(());
        }
        self.stash(cx)?;
        let db = self.local.as_mut().unwrap();
        let project = match owner.project.as_deref() {
            Some(id) => Some((id, db.quick_projects()?.0)),
            None => None,
        };
        let id = db.new_acp_thread(project)?;
        db.move_acp_draft(owner.project.as_deref(), id)?;
        db.select(id)?;
        let tools = &mut self.studio.tools;
        tools.agent_owner = Some(Owner {
            thread: id,
            ..owner
        });
        if let Some(session) = &mut tools.conversation {
            session.thread = id;
        }
        self.load_draft(w, cx);
        self.refresh(cx);
        self.reveal_history_selection();
        Ok(())
    }

    pub(crate) fn refresh_panel_acp_history(&mut self, thread: i64, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        let Ok(project) = db.public_id(thread).and_then(|id| db.quick_project(&id)) else {
            return;
        };
        let t = &mut self.studio.tools;
        for (owner, form) in t
            .agent_owner
            .as_ref()
            .map(|k| (k, &mut t.agent))
            .into_iter()
            .chain(t.agent_drafts.iter_mut())
        {
            if owner.thread == thread
                && owner.project.as_deref() == project.as_ref().map(|p| p.0.as_str())
            {
                form.transcript.restore(db, owner);
            }
        }
        self.refresh_nonblocking(cx);
        cx.notify();
    }

    pub(in crate::ui) fn open_saved_agent_thread(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Chat
            || self.archived
            || !self.notice.is_empty()
            || !self.can_open_tool_settings()
        {
            return;
        }
        let Some(db) = &self.local else { return };
        if !db.lines.is_empty() || db.selected == 0 || !self.input.read(cx).value().is_empty() {
            return;
        }
        self.bind_agent_draft(w, cx);
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let Ok(owner) = Owner::read(db) else { return };
        let t = &self.studio.tools;
        if t.agent_owner.as_ref() != Some(&owner) {
            return;
        }
        if !t.agent.task.read(cx).value().is_empty()
            || !t.agent.queue.is_empty() && !t.agent.transcript.has_turns()
        {
            if let Some(recipient) = t.agent.recipient.clone().filter(|p| p.current_in(db)) {
                self.page(Page::Resources, w, cx);
                self.open_tool_mode(Mode::Agent, w, cx);
                let tools = &mut self.studio.tools;
                tools.select(Some(recipient), w, cx);
                tools.agent.task.update(cx, |field, cx| field.focus(w, cx));
            } else {
                self.show_agent_menu(w, cx);
            }
            return;
        }
        if db
            .acp_history(owner.thread, owner.project.as_deref(), None)
            .is_ok_and(|r| !r.is_empty())
        {
            self.page(Page::Resources, w, cx);
            self.open_agent_chat(w, cx);
        }
    }

    pub(super) fn history_current(
        &mut self,
        owner: &Owner,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.tool_form_current()
            && self.studio.tools.mode == Mode::Agent
            && self.studio.tools.agent_owner.as_ref() == Some(owner)
            && self.agent_scope_current(w, cx)
    }

    pub(super) fn earlier_button(&self, owner: Owner, first: u64, cx: &Context<Self>) -> Button {
        Button::new("acp-earlier")
            .small()
            .ghost()
            .label("查看更早的对话")
            .on_click(cx.listener(move |s, _, w, cx| {
                if !s.history_current(&owner, w, cx) {
                    return;
                }
                let t = &mut s.studio.tools.agent.transcript;
                if let Some(db) = &s.local
                    && let Err(e) = t.earlier(db, &owner, first)
                {
                    s.notice = e
                }
                cx.notify()
            }))
    }

    pub(super) fn fork_button(&self, owner: Owner, job: u64, cx: &Context<Self>) -> Button {
        Button::new(("acp-fork", job as usize))
            .xsmall()
            .ghost()
            .icon(icon("git-branch").size(px(14.)))
            .label("从这里分叉")
            .tooltip("另开对话，保留同一会话到这一轮的问答。发送前可调整引用范围")
            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                if e.click_count() != 1 || !s.history_current(&owner, w, cx) {
                    return;
                }
                if let Err(error) = s.fork_agent(&owner, job, w, cx) {
                    s.notice = error;
                }
                cx.notify()
            }))
    }

    fn fork_agent(
        &mut self,
        owner: &Owner,
        job: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let t = &self.studio.tools;
        if t.agent.task.read(cx).is_composing() {
            return Err(crate::ime::FINISH.into());
        }
        let profile = t
            .profiles
            .selected
            .clone()
            .ok_or("请先选择新会话要使用的助手。")?;
        let history = &t.agent.transcript;
        let anchor = history
            .turns
            .iter()
            .find(|v| v.job == job && v.response.is_some())
            .ok_or("请选择一条已完成的回答。")?;
        let intent = anchor.intent.clone();
        self.stash(cx)?;
        let db = self.local.as_ref().ok_or("对话已关闭。")?;
        if !profile.current_in(db) {
            return Err("请重新核对助手和目录。".into());
        }
        let id = db.fork_acp_history(owner.thread, owner.project.as_deref(), job)?;
        self.choose_stashed(&id.to_string(), w, cx);
        if self.local.as_ref().is_none_or(|db| db.selected != id) {
            return Err("分支已保存在历史列表，请重新打开。".into());
        }
        if !self.history_query(cx).is_empty() && !self.search.read(cx).is_composing() {
            self.search
                .update(cx, |input, cx| input.set_value("", w, cx));
        }
        self.refresh(cx);
        self.reveal_history_selection();
        self.page(Page::Resources, w, cx);
        self.open_agent_chat(w, cx);
        let t = &mut self.studio.tools;
        if t.agent_owner.as_ref().is_none_or(|key| key.thread != id) {
            return Err("分支已保存，请重新打开核对。".into());
        }
        let destination = profile.connection_id().to_owned();
        t.select(Some(profile), w, cx);
        t.agent.match_intent(&intent);
        t.agent.task.update(cx, |input, cx| input.focus(w, cx));
        let h = &mut t.agent.transcript;
        let jobs =
            self.local
                .as_ref()
                .unwrap()
                .acp_context_jobs(id, owner.project.as_deref(), job)?;
        // A reused label does not identify the old program. Check the entire
        // quoted chain, including ancestors from other approved connections.
        if jobs.iter().all(|id| {
            h.turns
                .iter()
                .any(|v| v.job == *id && v.connection_id.as_deref() == Some(destination.as_str()))
        }) {
            h.carry = Some(context::Carry::for_history(&h.turns, &jobs)?);
        } else {
            self.notice =
                "已分叉。连接已变更或无法确认，历史仅在本机显示。需要时可手动引用。".into();
        }
        Ok(())
    }

    fn clear_agent_history(
        &mut self,
        owner: &Owner,
        last: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.history_current(owner, w, cx) {
            return;
        }
        let t = &mut self.studio.tools;
        let history = &mut t.agent.transcript;
        if history.turns.back().map(|t| t.job) != Some(last) {
            return;
        }
        if !history.confirm_clear {
            history.confirm_clear = true;
            cx.notify();
            return;
        }
        let Some(db) = &self.local else { return };
        if let Err(e) = db.clear_acp_history(owner.thread, owner.project.as_deref()) {
            self.notice = e;
        } else {
            *history = Transcript::default();
            t.conversation = None;
            t.reconnect = None;
            let rt = &mut self.studio.runtime;
            if rt.tool_output_job == Some(last) {
                rt.tool_output = None;
                rt.tool_output_job = None;
            }
            self.notice = "已清除本对话在当前项目中的 ACP 记录。".into();
        }
        cx.notify();
    }

    pub(super) fn history_controls(
        &self,
        owner: Owner,
        last: u64,
        disconnected: bool,
        cx: &Context<Self>,
    ) -> Div {
        let h = &self.studio.tools.agent.transcript;
        let confirm = h.confirm_clear;
        let carry = h.carry.as_ref();
        let completed = h
            .turns
            .iter()
            .rev()
            .find(|t| t.response.is_some())
            .map(|v| v.job);
        let can_carry = disconnected
            && self.studio.tools.profiles.selected.is_some()
            && self
                .studio
                .tools
                .conversation
                .as_ref()
                .is_none_or(|s| s.last_job.is_none())
            && completed.is_some();
        let row = h_flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .justify_between();
        if confirm {
            return row
                .child(muted(
                    "清除当前项目下这段对话的全部 ACP 记录并结束桌面会话？",
                    cx,
                ))
                .child(
                    Button::new("acp-keep")
                        .xsmall()
                        .ghost()
                        .label("取消")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.studio.tools.agent.transcript.confirm_clear = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("acp-delete")
                        .xsmall()
                        .label("确认清除")
                        .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                            if e.click_count() == 1 {
                                s.clear_agent_history(&owner, last, w, cx)
                            }
                        })),
                );
        }
        if let Some(c) = carry {
            let key = c.anchor();
            let count = c.selected();
            let expanded = h.expanded;
            let adjust = |name: &'static str, label: &'static str, n: usize, disabled: bool| {
                let k = owner.clone();
                Button::new(name)
                    .xsmall()
                    .ghost()
                    .label(label)
                    .disabled(disabled)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if !s.history_current(&k, w, cx) {
                            return;
                        }
                        let t = &mut s.studio.tools.agent.transcript;
                        if let Some(c) = &mut t.carry
                            && c.anchor() == key
                        {
                            if n == 0 {
                                t.clear_carry()
                            } else if n == usize::MAX {
                                t.expanded = !t.expanded
                            } else {
                                c.set_selected(n)
                            }
                            cx.notify()
                        }
                    }))
            };
            return v_flex()
                .gap_1()
                .child(
                    row.child(muted(format!("新会话 · 首问附带最近 {count} 轮问答"), cx))
                        .child(
                            h_flex()
                                .gap_1()
                                .when(c.count() > 1, |v| {
                                    v.child(adjust(
                                        "acp-less",
                                        "减少",
                                        count.saturating_sub(1),
                                        count == 1,
                                    ))
                                    .child(adjust(
                                        "acp-more",
                                        "增加",
                                        count + 1,
                                        count == c.count(),
                                    ))
                                })
                                .child(adjust(
                                    "acp-preview",
                                    if expanded { "收起" } else { "查看原文" },
                                    usize::MAX,
                                    false,
                                ))
                                .child(adjust("acp-detach", "取消引用", 0, false)),
                        ),
                )
                .when(expanded, |v| {
                    v.child(
                        div()
                            .id("acp-context-preview")
                            .max_h(px(178.))
                            .overflow_y_scroll()
                            .rounded(px(8.))
                            .p_2()
                            .bg(cx.theme().muted)
                            .children(c.pairs().enumerate().map(|(i, (question, answer))| {
                                v_flex()
                                    .id(("acp-quoted", i))
                                    .gap_1()
                                    .mb_2()
                                    .child(muted(format!("第 {} 问", i + 1), cx))
                                    .child(question.to_owned())
                                    .child(muted("答复", cx))
                                    .child(self.acp_markdown(key, answer))
                                    .when(answer.chars().nth(20_000).is_some(), |v| {
                                        v.child(muted(
                                            "回答过长，仅展示前 20,000 字。请减少引用范围。",
                                            cx,
                                        ))
                                    })
                            })),
                    )
                });
        }
        row.child(
            h_flex()
                .flex_wrap()
                .gap_1()
                .when(disconnected, |v| {
                    v.child(muted("本机记录 · 新会话默认不发历史", cx))
                })
                .when(can_carry, |v| {
                    let k = owner.clone();
                    v.child(
                        Button::new("acp-continue")
                            .xsmall()
                            .ghost()
                            .label(if completed == Some(last) {
                                "引用上次会话"
                            } else {
                                "引用上次已完成的问答"
                            })
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if !s.history_current(&k, w, cx) {
                                    return;
                                }
                                let h = &mut s.studio.tools.agent.transcript;
                                if h.turns.back().map(|t| t.job) != Some(last) {
                                    return;
                                }
                                let (Some(db), Some(anchor)) = (s.local.as_ref(), completed) else {
                                    return;
                                };
                                match db
                                    .acp_context_jobs(k.thread, k.project.as_deref(), anchor)
                                    .and_then(|jobs| context::Carry::for_history(&h.turns, &jobs))
                                {
                                    Ok(c) => h.carry = Some(c),
                                    Err(e) => s.notice = e,
                                }
                                cx.notify()
                            })),
                    )
                }),
        )
        .child(
            Button::new("clear-output")
                .xsmall()
                .ghost()
                .label("清除记录")
                .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                    if e.click_count() == 1 {
                        s.clear_agent_history(&owner, last, w, cx)
                    }
                })),
        )
    }
}
