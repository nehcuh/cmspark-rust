//! Only the local task text and intent travel across agent choices. The
//! selected executable, working directory and approval belong to one launch.
use super::*;
use crate::execution::profile::panel::agent_prompt;
use crate::store::acp_drafts::Draft;

#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(in crate::ui::tools) struct Owner {
    pub(in crate::ui::tools) thread: i64,
    pub(in crate::ui::tools) project: Option<String>,
}

impl Owner {
    pub(in crate::ui::tools) fn read(db: &Store) -> Result<Self> {
        let thread = db.selected;
        let project = if thread == 0 {
            db.draft_project.clone()
        } else {
            db.quick_project(&db.public_id(thread)?)?
        };
        Ok(Self {
            thread,
            project: project.map(|p| p.0),
        })
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Intent {
    #[default]
    General,
    Review,
    Draft,
}

impl Intent {
    fn label(self) -> &'static str {
        match self {
            Self::General => "普通任务",
            Self::Review => "请求仅审查",
            Self::Draft => "起草修改",
        }
    }
}

#[derive(PartialEq, Eq)]
struct Snapshot {
    goal: gpui_kit::SharedString,
    intent: Intent,
    connection_id: Option<String>,
    carry: Option<dialogue::context::Carry>,
}

pub(in crate::ui::tools) struct AgentForm {
    pub(in crate::ui::tools) task: Entity<TextareaState>,
    pub(in crate::ui::tools) queue: queue::Queue,
    pub(in crate::ui::tools) transcript: dialogue::Transcript,
    // Only a hint to restore a still-current choice. Never carries an approval.
    pub(in crate::ui::tools) recipient: Option<crate::execution::profile::Profile>,
    intent: Intent,
    review: Option<(Uuid, Snapshot)>,
    submitted: Option<(u64, Snapshot)>,
    retry_save: Option<gpui_kit::Task<()>>,
    _edit: Subscription,
    _submit: Subscription,
    _ime: Subscription,
}

impl AgentForm {
    pub(in crate::ui::tools) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let task = cx.new(|cx| {
            TextareaState::new(w, cx)
                .placeholder("给外部助手发消息…")
                .auto_grow(1, 6)
        });
        let edit = cx.subscribe(&task, |s, field, event, cx| {
            let form = &mut s.studio.tools.agent;
            if form.task == field && matches!(event, InputEvent::Change) {
                // A later edit is a new draft even if the user types the same text.
                form.review = None;
                if form.submitted.take().is_some() {
                    // A failed predecessor must not attach its quotes to a
                    // completely different question typed during execution.
                    form.transcript.clear_carry();
                }
                s.persist_agent_draft(cx);
                cx.notify();
            }
        });
        let view = cx.weak_entity();
        let submit = w.subscribe(&task, cx, move |field, event: &InputEvent, w, cx| {
            if !matches!(
                event,
                InputEvent::PressEnter {
                    secondary: true,
                    shift: false
                }
            ) {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let input = &s.studio.tools.agent.task;
                if input != &field || input.read(cx).is_composing() || s.panel != Panel::None {
                    return;
                }
                let goal = input.read(cx).value();
                if goal.trim().is_empty() {
                    return;
                }
                if let Some(live) = s.running_acp_snapshot() {
                    s.enqueue_followup(live.job, &goal, true, 1, w, cx);
                } else if let Some(owner) = s.direct_turn() {
                    s.submit_followup(owner, &goal, 1, w, cx);
                }
            });
        });
        Self {
            _ime: crate::ime::protect(&task, cx),
            _submit: submit,
            queue: Default::default(),
            task,
            recipient: None,
            intent: Intent::General,
            review: None,
            submitted: None,
            retry_save: None,
            transcript: Default::default(),
            _edit: edit,
        }
    }

    // Programmatic multiline replacements reset the caret to the beginning
    // without emitting Change. A transferred question is a new unsent draft.
    pub(in crate::ui::tools) fn replace_question(
        &mut self,
        text: impl Into<gpui_kit::SharedString>,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        self.review = None;
        self.submitted = None;
        self.task.update(cx, |input, cx| {
            use component::input::RopeExt;
            let question: gpui_kit::SharedString = text.into();
            input.set_value(question, w, cx);
            let end = input.text().offset_to_position(input.text().len());
            input.set_cursor_position(end, w, cx);
            input.set_scroll_y_f64(f64::from(f32::MIN), cx);
        });
    }

    fn snapshot(&self, cx: &App) -> Snapshot {
        Snapshot {
            goal: self.task.read(cx).value(),
            intent: self.intent,
            connection_id: self
                .recipient
                .as_ref()
                .map(|p| p.connection_id().to_owned()),
            carry: self.transcript.carry.clone(),
        }
    }

    fn save(&self, db: &Store, owner: &Owner, cx: &App) -> Result<()> {
        let field = self.task.read(cx);
        if field.is_composing() {
            return Ok(());
        }
        let goal = field.value();
        // While the editor is temporarily empty, the attempted draft stays
        // on disk until the receipt or the user's first real edit.
        if goal.is_empty() && self.submitted.is_some() {
            return Ok(());
        }
        let connection_id = self
            .recipient
            .as_ref()
            .map(|p| p.connection_id().to_owned());
        let attempted = self
            .submitted
            .as_ref()
            .filter(|(_, prior)| {
                prior.goal == goal
                    && prior.intent == self.intent
                    && prior.connection_id == connection_id
            })
            .map(|(job, _)| *job);
        db.save_acp_draft(
            owner.thread,
            owner.project.as_deref(),
            &Draft {
                goal: goal.to_string(),
                intent: self.intent.label().into(),
                connection_id,
                attempted,
            },
        )
    }

    fn restore_draft(
        &mut self,
        db: &Store,
        draft: Draft,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        self.replace_question(draft.goal, w, cx);
        self.match_intent(&draft.intent);
        self.recipient = draft.connection_id.and_then(|id| {
            crate::execution::profile::list(db)
                .ok()?
                .into_iter()
                .find(|p| p.mode() == Mode::Agent && !p.disabled && p.connection_id() == id)
        });
        if let Some(job) = draft.attempted {
            self.submitted = Some((job, self.snapshot(cx)));
        }
    }

    pub(in crate::ui::tools) fn match_intent(&mut self, label: &str) {
        self.intent = [Intent::Review, Intent::Draft]
            .into_iter()
            .find(|v| v.label() == label)
            .unwrap_or_default();
    }

    pub(in crate::ui::tools) fn general(&self) -> bool {
        self.intent == Intent::General
    }

    pub(in crate::ui::tools) fn intent_label(&self) -> &'static str {
        self.intent.label()
    }

    pub(in crate::ui::tools) fn prompt(&self, cx: &App) -> Result<String> {
        let task = self.task.read(cx);
        if task.is_composing() {
            return Err(crate::ime::FINISH.into());
        }
        let goal = task.value();
        if goal.trim().is_empty() {
            return Err("请先填写智能体任务。".into());
        }
        let current = self.prompt_for(&goal)?;
        match &self.transcript.carry {
            Some(history) => history.prompt(&current),
            None => Ok(current),
        }
    }

    pub(in crate::ui::tools) fn prompt_for(&self, goal: &str) -> Result<String> {
        Ok(match self.intent {
            Intent::General => goal.to_string(),
            Intent::Review | Intent::Draft => agent_prompt(goal, self.intent == Intent::Draft)?,
        })
    }

    pub(in crate::ui::tools) fn recovery(
        &self,
        activity: Option<&crate::acp::Activity>,
    ) -> Option<&'static str> {
        self.submitted.as_ref().map(|_| self.retry_notice(activity))
    }

    fn retry_notice(&self, activity: Option<&crate::acp::Activity>) -> &'static str {
        if let Some((job, _)) = &self.submitted
            && (self.transcript.unsent(*job)
                || activity.is_some_and(|a| {
                    a.job == *job && !a.prompt_started() && a.snapshot().outcome == Some("failed")
                }))
        {
            return "上次问题未发出。请核对连接和助手设置后继续。";
        }
        let outcome = self.submitted.as_ref().and_then(|(job, _)| {
            activity
                .filter(|a| a.job == *job)
                .and_then(|a| a.snapshot().outcome)
        });
        match outcome {
            Some("denied") => "上次有操作未获授权。请核对已执行的步骤，再决定是否重新发送。",
            Some("stopped") => "上次已停止。请核对已执行的步骤，再决定是否重新发送。",
            Some("failed") => "上次未完成。请核对已执行的步骤，再决定是否重新发送。",
            _ => "上次结果未确认。请先核对已发生的改动，再决定是否重新发送。",
        }
    }

    pub(in crate::ui::tools) fn review(
        &mut self,
        prepared: &mut Prepared,
        activity: Option<&crate::acp::Activity>,
        cx: &App,
    ) {
        let draft = self.snapshot(cx);
        let mut warning = String::new();
        if self
            .submitted
            .as_ref()
            .is_some_and(|(_, prior)| prior.goal == draft.goal)
        {
            warning.push_str(self.retry_notice(activity));
            warning.push('\n');
        }
        if let Some(carry) = &draft.carry {
            warning.push_str(&carry.note());
            warning.push('\n');
        }
        prepared.review_task(self.intent.label(), &draft.goal, &warning);
        self.review = Some((prepared.ticket, draft));
    }

    pub(in crate::ui::tools) fn cancel_review(&mut self) {
        self.review = None;
    }

    pub(in crate::ui::tools) fn review_current(&self, ticket: Uuid, cx: &App) -> bool {
        !self.task.read(cx).is_composing()
            && self
                .review
                .as_ref()
                .is_some_and(|(id, task)| *id == ticket && *task == self.snapshot(cx))
    }

    pub(in crate::ui::tools) fn submitted(&mut self, job: u64) {
        if let Some((_, draft)) = self.review.take() {
            self.submitted = Some((
                job,
                Snapshot {
                    carry: None,
                    ..draft
                },
            ));
            self.transcript.sending(job);
        }
    }
}

impl Tools {
    pub(crate) fn has_agent_draft(&self, thread: i64, cx: &App) -> bool {
        self.agent_owner
            .iter()
            .map(|k| (k, &self.agent))
            .chain(self.agent_drafts.iter())
            .any(|(key, form)| {
                key.thread == thread && {
                    let text = form.task.read(cx);
                    text.is_composing() || !text.value().is_empty() || !form.queue.is_empty()
                }
            })
    }

    pub(crate) fn forget_agent_draft(
        &mut self,
        thread: i64,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        self.agent_drafts.retain(|key, _| key.thread != thread);
        if self
            .agent_owner
            .as_ref()
            .is_some_and(|key| key.thread == thread)
        {
            if self.mode == Mode::Agent {
                self.select(None, w, cx);
            }
            self.agent_owner = None;
            self.agent = AgentForm::new(w, cx);
        }
    }

    pub(crate) fn record_agent_result(
        &mut self,
        job: u64,
        rt: &crate::runtime::Runtime,
        delivered: bool,
        db: Option<&Store>,
    ) {
        if self.last_desktop_job != Some(job) {
            return;
        }
        if let Some(owner) = &self.agent_owner {
            self.agent.transcript.finish(job, rt, delivered, db, owner);
        }
        for (owner, draft) in &mut self.agent_drafts {
            draft.transcript.finish(job, rt, delivered, db, owner);
        }
        if self
            .conversation
            .as_ref()
            .is_some_and(|s| s.once && s.last_job == Some(job))
        {
            self.conversation = None;
        }
        if delivered
            && let Some(session) = &mut self.conversation
            && session.link.settings_changed()
        {
            session.direct = None;
        }
        if !delivered {
            if self.agent.transcript.carry.is_some() {
                self.conversation = None;
            } else if let Some(session) = &mut self.conversation {
                session.direct = None;
            }
        }
    }

    pub(crate) fn finish_agent_task(
        &mut self,
        job: u64,
        delivered: bool,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        // Chrome can submit a different job through this same runtime. Failed,
        // stopped or unconfirmed jobs leave the original draft in the editor.
        let Some(form) = std::iter::once(&mut self.agent)
            .chain(self.agent_drafts.values_mut())
            .find(|form| form.submitted.as_ref().is_some_and(|(id, _)| *id == job))
        else {
            return;
        };
        let empty = form.task.read(cx).value().is_empty();
        if !delivered {
            if empty
                && !form.task.read(cx).is_composing()
                && let Some((_, draft)) = &form.submitted
            {
                let goal = draft.goal.clone();
                form.task.update(cx, |v, cx| v.set_value(goal, w, cx));
            }
            return;
        }
        if let Some((_, draft)) = form.submitted.take()
            && (empty || draft == form.snapshot(cx))
            && !form.task.read(cx).is_composing()
        {
            if !empty {
                form.task.update(cx, |v, cx| v.set_value("", w, cx));
            }
            if self
                .conversation
                .as_ref()
                .is_some_and(|s| s.last_job == Some(job) && s.direct.is_some())
                && w.is_window_active()
                && self.show
            {
                form.task.update(cx, |v, cx| v.focus(w, cx));
            }
        }
    }
}

impl Workspace {
    pub(crate) fn persist_agent_draft(&mut self, cx: &mut Context<Self>) {
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let t = &mut self.studio.tools;
        let Some(owner) = t.agent_owner.clone() else {
            return;
        };
        let form = &mut t.agent;
        form.retry_save = None;
        if form.save(db, &owner, cx).is_ok() {
            return;
        }
        // Never block the editor on a busy database. Retry the *current*
        // text of the same form, even if it has moved to a parked project.
        let field = form.task.clone();
        form.retry_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(240))
                .await;
            let _ = this.update(cx, |s, cx| {
                let Some(db) = s.local.as_ref() else { return };
                let t = &s.studio.tools;
                let form = if t.agent_owner.as_ref() == Some(&owner) {
                    Some(&t.agent)
                } else {
                    t.agent_drafts.get(&owner)
                };
                if let Some(form) = form.filter(|v| v.task == field)
                    && form.save(db, &owner, cx).is_err()
                {
                    s.notice = "外部助手草稿暂时只保留在此窗口，请勿退出。".into();
                    cx.notify();
                }
            });
        }));
    }

    // Bind on navigation and recheck on both preview and approval. A project
    // may also be changed from another window while the preview is open.
    pub(crate) fn bind_agent_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(db) = self.local.as_ref() else {
            return false;
        };
        let mut next = db.with_nonblocking_busy_timeout_ref(Owner::read).ok();
        let tools = &mut self.studio.tools;
        if tools.agent_owner == next {
            return next.is_some();
        }
        if tools.mode == Mode::Agent {
            tools.select(None, w, cx);
        }
        let cached = next.as_ref().and_then(|k| tools.agent_drafts.remove(k));
        let mut editor = if let Some(form) = cached {
            form
        } else {
            let mut form = AgentForm::new(w, cx);
            if let Some(owner) = &next {
                match db.acp_draft(owner.thread, owner.project.as_deref()) {
                    Ok(Some(draft)) => form.restore_draft(db, draft, w, cx),
                    Ok(None) => (),
                    Err(_) => {
                        next = None;
                        self.notice = "暂时无法读取外部助手草稿，请重试。".into();
                    }
                }
            }
            form
        };
        if let Some(owner) = &next
            && let Err(e) = editor.queue.restore(db, owner)
        {
            self.notice = format!("未能读取待发消息。{e}");
            next = None;
        }
        if let Some(owner) = &next
            && !editor.transcript.has_turns()
        {
            editor.transcript.restore(db, owner);
            if editor.task.read(cx).value().is_empty()
                && let Some(intent) = editor.transcript.last_intent()
            {
                editor.match_intent(&intent);
            }
        }
        let prior = std::mem::replace(&mut tools.agent, editor);
        if let Some(owner) = tools.agent_owner.take()
            && (!prior.task.read(cx).value().is_empty()
                || prior.transcript.has_turns()
                || !prior.queue.is_empty())
        {
            tools.agent_drafts.insert(owner, prior);
        }
        tools.agent_owner = next;
        false
    }

    pub(in crate::ui::tools) fn agent_scope_current(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.studio.tools.mode != Mode::Agent || self.bind_agent_draft(w, cx) {
            return true;
        }
        self.notice = "当前对话或项目已变化，请重新核对任务和连接。".into();
        cx.notify();
        false
    }

    pub(in crate::ui::tools) fn agent_task_form(&self, cx: &Context<Self>) -> Div {
        if self.studio.tools.agent_owner.is_none() {
            return v_flex()
                .gap_1()
                .child(muted("暂时无法确认当前对话和项目，已保留原草稿。", cx))
                .child(
                    Button::new("agent-reload-draft")
                        .small()
                        .label("重试")
                        .on_click(cx.listener(|s, _, w, cx| {
                            if s.tool_form_current() && s.studio.tools.mode == Mode::Agent {
                                s.bind_agent_draft(w, cx);
                                cx.notify();
                            }
                        })),
                );
        }
        let form = &self.studio.tools.agent;
        v_flex().gap_1()
            .children(self.agent_settings(cx))
            .child(self.intent_switch(cx))
            .child(Textarea::new(&form.task).aria_label("智能体任务"))
            .when(form.intent != Intent::General && self.direct_turn().is_none(), |v| {
                v.child(muted(match form.intent {
                    Intent::Review => "请助手只审查并说明问题，不修改文件。这项请求无法限制程序本身的权限。",
                    _ => "请助手只返回修改建议和差异，不写入文件。这项请求无法限制程序本身的权限。",
                }, cx))
            })
            .when(form.submitted.is_some(), |v| {
                v.child(muted(format!("草稿已保留。{}", form.retry_notice(self.studio.runtime.acp.as_ref())), cx))
            })
    }

    pub(in crate::ui::tools) fn intent_switch(&self, cx: &Context<Self>) -> Div {
        let form = &self.studio.tools.agent;
        let options = [Intent::General, Intent::Review, Intent::Draft];
        h_flex()
            .gap_1()
            .flex_wrap()
            .children(options.into_iter().enumerate().map(|(i, intent)| {
                Button::new(("agent-intent", i))
                    .xsmall()
                    .rounded(px(9.))
                    .label(match intent {
                        Intent::General => "对话",
                        Intent::Review => "审查",
                        Intent::Draft => "起草",
                    })
                    .tooltip(intent.label())
                    .when_else(intent == form.intent, |b| b.primary(), |b| b.ghost())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.tool_form_current() && s.studio.tools.mode == Mode::Agent {
                            if intent != s.studio.tools.agent.intent {
                                s.studio.tools.access_intent_changed();
                                if let Some(session) = &mut s.studio.tools.conversation {
                                    session.direct = None;
                                }
                            }
                            s.studio.tools.agent.intent = intent;
                            s.notice.clear();
                            s.persist_agent_draft(cx);
                            cx.notify();
                        }
                    }))
            }))
    }
}
