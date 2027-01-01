//! Desktop questions and replies belong to one conversation and project.
//! A new process receives history only through an explicit, reviewed selection.
use super::*;
use crate::store::acp_history::Entry as Turn;
use uuid::Uuid;
pub(super) mod context;
mod history;
mod proposal;

#[derive(Default)]
pub(super) struct Transcript {
    turns: std::collections::VecDeque<Turn>,
    scroll: gpui_kit::ScrollHandle,
    omitted: bool,
    pub(super) carry: Option<context::Carry>,
    inflight: Option<(u64, context::Carry)>,
    expanded: bool,
    confirm_clear: bool,
    diff_job: Option<u64>,
    pub(super) warning: Option<String>,
}

impl Transcript {
    pub(super) fn last_completed(&self, job: u64, connection: &str) -> bool {
        self.turns.back().is_some_and(|turn| {
            turn.job == job
                && turn.connection_id.as_deref() == Some(connection)
                && turn.response.is_some()
        })
    }
    pub(super) fn finish(
        &mut self,
        job: u64,
        runtime: &crate::runtime::Runtime,
        delivered: bool,
        db: Option<&Store>,
        owner: &agents::Owner,
    ) {
        let Some(turn) = self
            .turns
            .back_mut()
            .filter(|turn| turn.job == job && turn.status == "处理中")
        else {
            return;
        };
        let Some(activity) = runtime.acp.as_ref().filter(|a| a.job == job) else {
            return;
        };
        let snapshot = activity.desktop_snapshot();
        turn.tools = snapshot.lines;
        turn.status = match snapshot.outcome {
            Some("completed") if delivered && runtime.tool_output_job == Some(job) => {
                turn.response = runtime.tool_output.clone();
                "已完成"
            }
            Some("stopped") => "已停止",
            Some("denied") => "操作未获授权",
            _ if !activity.prompt_started() && turn.tools.is_empty() => "未发出",
            _ => "未完成",
        }
        .into();
        if let Some(db) = db
            && let Err(reason) = db.save_acp_entry(owner.thread, owner.project.as_deref(), turn)
        {
            self.warning = Some(format!("本轮结果仅本次可见。{reason}"));
        }
        if let Some((_, carry)) = self.inflight.take_if(|(id, _)| *id == job)
            && !delivered
        {
            self.carry = Some(carry);
        }
        self.scroll.scroll_to_bottom();
    }

    #[cfg(all(test, windows))]
    pub(super) fn len(&self) -> usize {
        self.turns.len()
    }

    #[cfg(all(test, windows))]
    pub(super) fn reveal_first(&self) {
        self.scroll.set_offset(Default::default());
    }

    pub(super) fn last_agent_name(&self) -> Option<&str> {
        self.turns.back().map(|v| v.name.as_str())
    }

    pub(super) fn completed_session(&self, session: &conversation::Selection) -> bool {
        self.turns.back().is_some_and(|v| {
            v.session == Some(session.ticket)
                && Some(v.job) == session.last_job
                && v.response.is_some()
                && v.status == "已完成"
        })
    }
    pub(super) fn unsent(&self, job: u64) -> bool {
        self.turns
            .iter()
            .any(|t| t.job == job && t.status == "未发出")
    }

    pub(super) fn has_turns(&self) -> bool {
        !self.turns.is_empty()
    }
}

impl Workspace {
    // The editor can hold a later question, and the user may be reading an
    // earlier answer. Only the submitted text of this desktop job belongs
    // on its approval. Never forward it in a panel status or tool event.
    pub(super) fn permission_turn(&self, job: u64) -> Option<&Turn> {
        let t = &self.studio.tools;
        if t.last_desktop_job != Some(job) || !self.dedicated_agent() {
            return None;
        }
        let db = self.local.as_ref()?;
        let owner = t.agent_owner.as_ref()?;
        let profile = t.profiles.selected.as_ref()?;
        let last = t.agent.transcript.turns.back()?;
        (last.job == job
            && last.status == "处理中"
            && last.response.is_none()
            && last.connection_id.as_deref() == Some(profile.connection_id())
            && db
                .with_nonblocking_busy_timeout_ref(agents::Owner::read)
                .ok()
                .as_ref()
                == Some(owner))
        .then_some(last)
    }

    fn recover_question(
        &mut self,
        owner: &agents::Owner,
        job: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.history_current(owner, w, cx) {
            return;
        }
        let t = &mut self.studio.tools;
        let form = &mut t.agent;
        let Some(turn) = form.transcript.turns.iter().find(|v| v.job == job) else {
            return;
        };
        if form.task.read(cx).is_composing() || !form.task.read(cx).value().is_empty() {
            self.notice = "输入框里还有草稿，请先处理后再取回问题。".into();
            cx.notify();
            return;
        }
        // A prior question may belong to another program, even if the names match.
        let same_connection = t
            .profiles
            .selected
            .as_ref()
            .is_some_and(|p| turn.connection_id.as_deref() == Some(p.connection_id()));
        let same_session = |session: &conversation::Selection| {
            same_connection && turn.session == Some(session.ticket)
        };
        if let Some(session) = &mut t.conversation
            && !same_session(session)
        {
            session.direct = None;
        }
        if t.reconnect
            .as_ref()
            .is_some_and(|r| !same_session(&r.session))
        {
            t.reconnect = None;
        }
        self.notice = if !same_connection {
            "问题来自其他连接或旧记录。请核对当前助手、工作目录和已完成的步骤。".into()
        } else if turn.response.is_none() && turn.status != "未发出" {
            "已取回问题。请核对原任务结果，避免重复执行。".into()
        } else {
            String::new()
        };
        let (goal, intent) = (turn.goal.clone(), turn.intent.clone());
        form.match_intent(&intent);
        form.replace_question(goal, w, cx);
        form.task.update(cx, |v, cx| v.focus(w, cx));
        self.persist_agent_draft(cx);
        cx.notify();
    }

    pub(super) fn direct_turn(&self) -> Option<(Uuid, u64)> {
        let t = &self.studio.tools;
        let session = t.conversation.as_ref()?;
        let job = session.last_job?;
        let last = t.agent.transcript.turns.back()?;
        let rt = &self.studio.runtime;
        (t.mode == Mode::Agent
            && session.direct == Some(t.agent.intent_label())
            && !session.choices.changed()
            && session.link.active()
            && last.session == Some(session.ticket)
            && last.job == job
            && last.response.is_some()
            && rt.tool_output_job == Some(job)
            && self.tool_response().is_some()
            && t.profiles.selected.is_some()
            && t.current(self.local.as_ref()))
        .then_some((session.ticket, job))
    }

    pub(super) fn submit_followup(
        &mut self,
        owner: (Uuid, u64),
        goal: &str,
        clicks: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if clicks != 1
            || !w.is_window_active()
            || !self.tool_form_current()
            || self.direct_turn() != Some(owner)
            || !self.agent_scope_current(w, cx)
            || self.studio.tools.agent.task.read(cx).value().as_str() != goal
        {
            return;
        }
        let tools = &mut self.studio.tools;
        let result = tools.prepare(cx).and_then(|mut p| {
            tools
                .conversation
                .as_ref()
                .ok_or("会话已结束")?
                .link
                .require_resident(&mut p)?;
            tools
                .agent
                .review(&mut p, self.studio.runtime.acp.as_ref(), cx);
            Ok(p)
        });
        match result {
            Ok(mut p) => match self.bind_followup_access(&mut p) {
                Ok(()) => self.launch_prepared(p, true, w, cx),
                Err(e) => {
                    self.studio.tools.conversation = None;
                    self.notice = e;
                    cx.notify();
                }
            },
            Err(error) => {
                self.notice = error;
                cx.notify();
            }
        }
    }

    pub(super) fn approve_launch(
        &mut self,
        ticket: Uuid,
        direct: bool,
        clicks: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Resources
            || !self.studio.tools.show
            || !w.is_window_active()
            || self.disconnected
            || self.studio.quitting
            || self.studio.migration.busy()
            || self.studio.runtime.busy(Service::Tools)
            || clicks != 1
            || !self.agent_scope_current(w, cx)
        {
            return;
        }
        let Some(mut p) = self
            .studio
            .tools
            .pending
            .take_if(|p| p.can_confirm(ticket, clicks))
        else {
            return;
        };
        if !self.studio.tools.current(self.local.as_ref()) {
            self.notice = "连接已变化，请重新选择。".into();
            self.studio.tools.cancel();
            self.load_profiles();
            cx.notify();
            return;
        }
        // Revalidate the draft before opening a session or saving any project
        // grant. A late editor event can invalidate even a one-shot review.
        if p.mode == Mode::Agent && !self.studio.tools.agent.review_current(ticket, cx) {
            self.studio.tools.discard_agent_review();
            self.notice = "问题已变化，未发送，也未保存本次权限。草稿已保留，请重新核对。".into();
            cx.notify();
            return;
        }
        let resume = p.resume.is_some();
        if direct || resume {
            let tools = &self.studio.tools;
            if p.mode != Mode::Agent || tools.profiles.selected.is_none() {
                self.notice = "连接已变化，请重新核对。".into();
                cx.notify();
                return;
            }
            if resume && !tools.can_resume() {
                self.notice = crate::protocol::ACP_RESUME.into();
                cx.notify();
                return;
            }
            if tools.conversation.is_none()
                && let Err(e) = self.start_conversation(Some(&mut p), cx)
            {
                self.notice = e;
                cx.notify();
                return;
            }
        }
        if resume
            && !direct
            && let Some(session) = &mut self.studio.tools.conversation
        {
            session.once = true;
        }
        if let Err(reason) = self.confirm_access(&mut p) {
            self.studio.tools.conversation = None;
            self.notice = reason;
            cx.notify();
            return;
        }
        self.launch_prepared(p, direct, w, cx)
    }

    fn launch_prepared(
        &mut self,
        p: Prepared,
        direct: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let agent = p.mode == Mode::Agent;
        if agent && !self.studio.tools.agent.review_current(p.ticket, cx) {
            self.notice = "任务已变化，请重新核对。".into();
            cx.notify();
            return;
        }
        if agent && let Err(error) = self.materialize_agent_thread(w, cx) {
            self.studio.tools.conversation = None;
            self.notice = error;
            cx.notify();
            return;
        }
        self.start_turn(p, direct, None, w, cx);
    }

    // A queued turn already owns its text. Never stage it in the live editor,
    // which may contain the next draft or an unfinished IME composition.
    pub(super) fn start_turn(
        &mut self,
        p: Prepared,
        direct: bool,
        queued: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(u64, bool)> {
        let agent = p.mode == Mode::Agent;
        self.studio.tools.reconnect = None;
        self.notice.clear();
        self.run_task(Request::Execute(Box::new(p)), cx);
        if !agent {
            return None;
        }
        let t = &mut self.studio.tools;
        let run = self
            .studio
            .runtime
            .running()
            .iter()
            .find(|run| run.kind == crate::store::jobs::Kind::Agent);
        let Some(job) = run.map(|run| run.id) else {
            // Never carry a newly approved resume into a different submission.
            if let Some(session) = &mut t.conversation {
                session.direct = None;
                if session.last_job.is_none() {
                    t.conversation = None;
                }
            }
            return None;
        };
        let quoted = t
            .agent
            .transcript
            .carry
            .as_ref()
            .map(|v| v.selected_jobs().to_vec())
            .unwrap_or_default();
        if queued.is_none() {
            t.agent.submitted(job);
        }
        if let Some(session) = &mut t.conversation {
            session.choices = Default::default();
            session.last_job = Some(job);
            session.direct = direct.then_some(t.agent.intent_label());
        }
        t.last_desktop_job = Some(job);
        let turn = Turn {
            job,
            session: t.conversation.as_ref().map(|s| s.ticket),
            connection_id: t
                .profiles
                .selected
                .as_ref()
                .map(|p| p.connection_id().to_owned()),
            name: t
                .profiles
                .selected
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "ACP 助手".into()),
            intent: t.agent.intent_label().into(),
            goal: queued
                .map(str::to_owned)
                .unwrap_or_else(|| t.agent.task.read(cx).value().to_string()),
            tools: vec![],
            response: None,
            status: "处理中".into(),
        };
        let history = &mut t.agent.transcript;
        history.confirm_clear = false;
        let saved = match (&t.agent_owner, &self.local) {
            (Some(owner), Some(db)) => db.record_acp_launch(
                owner.thread,
                owner.project.as_deref(),
                &turn,
                &quoted,
                queued.is_none(),
            ),
            _ => Err("对话已关闭。".into()),
        };
        let durable = saved.is_ok();
        if let Err(reason) = saved {
            history.warning = Some(format!("本轮记录未能保存。{reason}"));
        }
        while history.turns.len() >= 20 {
            history.turns.pop_front();
            history.omitted = true;
        }
        history.turns.push_back(turn);
        history.scroll.scroll_to_bottom();
        if queued.is_none() {
            self.persist_agent_draft(cx);
            if durable && self.dedicated_agent() {
                self.studio.tools.agent.task.update(cx, |v, cx| {
                    v.set_value("", w, cx);
                    if w.is_window_active() {
                        v.focus(w, cx);
                    }
                });
            }
        }
        self.refresh_nonblocking(cx);
        Some((job, durable))
    }

    pub(super) fn acp_markdown(&self, job: u64, text: &str) -> Div {
        // Never resolve links, local files or remote images from an external
        // executable. Copying remains available for the exact source text.
        let fallback = self.cat.clone();
        div().min_w_0().w_full().line_height(px(25.)).child(
            TextView::markdown(
                ("acp-markdown", job as usize),
                text.chars().take(20000).collect::<String>(),
            )
            .image_source(move |_| fallback.clone().into())
            .link(|_, _| None)
            .selectable(true)
            .scrollable(false),
        )
    }

    pub(super) fn dialogue(
        &self,
        live: Option<&crate::acp::Snapshot>,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let tools = &self.studio.tools;
        let rt = &self.studio.runtime;
        let history = &tools.agent.transcript;
        let last = history.turns.back()?;
        if tools.mode != Mode::Agent
            || tools.agent_owner.is_none()
            || live.is_some_and(|snap| snap.job != last.job)
        {
            return None;
        }
        let id = last.job;
        let owner = tools.agent_owner.clone()?;
        let session = tools.conversation.as_ref().map(|s| s.ticket);
        let dedicated = self.dedicated_agent();
        let help = (dedicated
            && live.is_none()
            && last.status == "未发出"
            && rt.acp.as_ref().is_some_and(|a| a.job == id)
            && tools.last_desktop_job == Some(id)
            && tools
                .profiles
                .selected
                .as_ref()
                .is_some_and(|p| last.connection_id.as_deref() == Some(p.connection_id())))
        .then(|| crate::execution::agent_recovery(&rt.tool_status))
        .flatten();
        let scroll = v_flex()
            .id("acp-thread")
            .gap_4()
            .pt_2()
            .pb_3()
            .min_w_0()
            .min_h_0()
            .when_else(
                dedicated,
                |v| v.flex_1(),
                |v| v.max_h(px(if live.is_some() { 260. } else { 300. })),
            )
            .overflow_y_scroll()
            .track_scroll(&history.scroll)
            .when(history.omitted && live.is_none(), |v| {
                v.child(self.earlier_button(owner.clone(), history.turns[0].job, cx))
            })
            .children(history.turns.iter().enumerate().map(|(i, turn)| {
                let current = live.filter(|l| l.job == turn.job);
                let separated = i > 0
                    && (turn.session.is_none() || history.turns[i - 1].session != turn.session);
                let lines = current.map_or(&turn.tools, |s| &s.lines);
                let answer = current
                    .and_then(|s| s.preview.as_deref())
                    .or(turn.response.as_deref());
                let status = current.map_or(turn.status.as_str(), |s| s.phase.unwrap_or("处理中"));
                v_flex()
                    .id(("acp-turn", turn.job as usize))
                    .gap_2()
                    .min_w_0()
                    .flex_shrink_0()
                    .when(separated, |v| v.child(muted("新会话", cx)))
                    .child(
                        h_flex().justify_end().child(
                            div()
                                .max_w(relative(0.84))
                                .min_w_0()
                                .rounded(px(16.))
                                .rounded_br(px(5.))
                                .px_4()
                                .py_2()
                                .bg(cx.theme().accent)
                                .child(turn.goal.clone()),
                        ),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(turn.name.clone()),
                            )
                            .child(muted(format!("{} · {status}", turn.intent), cx)),
                    )
                    .children(lines.iter().map(|line| muted(line.clone(), cx)))
                    .when_some(answer, |v, text| {
                        v.child(self.acp_markdown(turn.job, text))
                            .when(text.chars().nth(20000).is_some(), |v| {
                                v.child(muted("仅预览前 20,000 字，复制可获取全文。", cx))
                            })
                    })
                    .when_some(turn.response.as_ref(), |v, text| {
                        let thread = owner.clone();
                        let job = turn.job;
                        v.child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    Clipboard::new(("copy-acp-answer", turn.job as usize))
                                        .value(text.clone()),
                                )
                                .when(live.is_none(), |v| {
                                    let original = thread.clone();
                                    v.child(self.fork_button(thread, job, cx)).child(
                                        Button::new(("acp-reuse", job as usize))
                                            .xsmall()
                                            .ghost()
                                            .label("再问一次")
                                            .tooltip("将这一轮的问题放回输入框，可编辑后再发送")
                                            .on_click(cx.listener(move |s, _, w, cx| {
                                                s.recover_question(&original, job, w, cx);
                                            })),
                                    )
                                })
                                .when(
                                    turn.job == id
                                        && rt.tool_output_job == Some(id)
                                        && tools.last_desktop_job == Some(id),
                                    |v| {
                                        v.child(
                                            Button::new("tool-to-draft")
                                                .small()
                                                .ghost()
                                                .label("加入对话草稿")
                                                .disabled(text.len() > 128 * 1024)
                                                .on_click(cx.listener(move |s, _, w, cx| {
                                                    if s.studio.runtime.tool_output_job == Some(id)
                                                        && let Some(value) =
                                                            s.tool_response().cloned()
                                                    {
                                                        s.append_reference(
                                                            "程序返回内容",
                                                            &value,
                                                            w,
                                                            cx,
                                                        );
                                                    }
                                                })),
                                        )
                                    },
                                ),
                        )
                    })
                    .when_some(self.history_diff(owner.clone(), turn, cx), |v, diff| {
                        v.child(diff)
                    })
                    .when(turn.response.is_none() && live.is_none(), |v| {
                        let original = owner.clone();
                        let job = turn.job;
                        v.child(
                            Button::new(("acp-recover", job as usize))
                                .xsmall()
                                .ghost()
                                .label("取回问题")
                                .tooltip("需要先核对已执行的步骤，取回后不会自动发送")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.recover_question(&original, job, w, cx);
                                })),
                        )
                    })
                    .when(
                        turn.job == id
                            && help.is_none()
                            && turn.status != "已完成"
                            && current.is_none()
                            && !rt.tool_status.is_empty()
                            && rt.acp.as_ref().is_some_and(|a| a.job == id),
                        |v| {
                            v.child(muted(rt.tool_status.clone(), cx)).when_some(
                                crate::execution::agent_recovery(&rt.tool_status),
                                |v, help| v.child(muted(help, cx)),
                            )
                        },
                    )
            }));
        let disconnected = session.is_none() || session != last.session;
        Some(
            v_flex()
                .gap_1()
                .when(dedicated, |v| v.flex_1().min_h_0())
                .child(scroll)
                .when_some(help, |v, hint| {
                    v.child(div().flex_none().child(muted(hint, cx)))
                })
                .when_some(history.warning.as_ref(), |v, warning| {
                    v.child(muted(warning.clone(), cx))
                })
                .when(live.is_none(), |v| {
                    v.child(self.history_controls(owner, id, disconnected, cx))
                }),
        )
    }
}
