//! Only the local task text and intent travel across agent choices. The
//! selected executable, working directory and approval belong to one launch.
use super::*;
use crate::execution::profile::panel::agent_prompt;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(in crate::ui::tools) struct Owner {
    thread: i64,
    project: Option<String>,
}

impl Owner {
    fn read(db: &Store) -> Result<Self> {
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
}

pub(in crate::ui::tools) struct AgentForm {
    pub(super) task: Entity<TextareaState>,
    intent: Intent,
    review: Option<(Uuid, Snapshot)>,
    submitted: Option<(u64, Snapshot)>,
    _edit: Subscription,
}

impl AgentForm {
    pub(in crate::ui::tools) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let task = cx.new(|cx| TextareaState::new(w, cx).auto_grow(1, 6));
        let edit = cx.subscribe(&task, |s, field, event, cx| {
            let form = &mut s.studio.tools.agent;
            if form.task == field && matches!(event, InputEvent::Change) {
                // A later edit is a new draft even if the user types the same text.
                form.review = None;
                form.submitted = None;
                cx.notify();
            }
        });
        Self {
            task,
            intent: Intent::General,
            review: None,
            submitted: None,
            _edit: edit,
        }
    }

    fn snapshot(&self, cx: &App) -> Snapshot {
        Snapshot {
            goal: self.task.read(cx).value(),
            intent: self.intent,
        }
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
        match self.intent {
            Intent::General => Ok(goal.to_string()),
            Intent::Review | Intent::Draft => agent_prompt(&goal, self.intent == Intent::Draft),
        }
    }

    pub(in crate::ui::tools) fn review(&mut self, prepared: &mut Prepared, cx: &App) {
        let draft = self.snapshot(cx);
        let mut title =
            crate::execution::profile::panel::agent_heading(self.intent.label(), &draft.goal);
        if self
            .submitted
            .as_ref()
            .is_some_and(|(_, prior)| prior.goal == draft.goal)
        {
            title.push_str("上次结果未确认。请先核对已发生的改动，再决定是否重新发送。\n");
        }
        prepared.preview.insert_str(0, &title);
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
            self.submitted = Some((job, draft));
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
                    text.is_composing() || !text.value().is_empty()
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

    pub(crate) fn finish_agent_task(
        &mut self,
        job: u64,
        delivered: bool,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        // Chrome can submit a different job through this same runtime. Failed,
        // stopped or unconfirmed jobs leave the original draft in the editor.
        if !delivered {
            return;
        }
        if let Some(form) = std::iter::once(&mut self.agent)
            .chain(self.agent_drafts.values_mut())
            .find(|form| form.submitted.as_ref().is_some_and(|(id, _)| *id == job))
            && let Some((_, draft)) = form.submitted.take()
            && draft == form.snapshot(cx)
            && !form.task.read(cx).is_composing()
        {
            form.task.update(cx, |v, cx| v.set_value("", w, cx));
        }
    }
}

impl Workspace {
    // Bind on navigation and recheck on both preview and approval. A project
    // may also be changed from another window while the preview is open.
    pub(crate) fn bind_agent_draft(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(db) = self.local.as_ref() else {
            return false;
        };
        let next = db.with_nonblocking_busy_timeout_ref(Owner::read).ok();
        let tools = &mut self.studio.tools;
        if tools.agent_owner == next {
            return next.is_some();
        }
        if tools.mode == Mode::Agent {
            tools.select(None, w, cx);
        }
        let editor = next
            .as_ref()
            .and_then(|k| tools.agent_drafts.remove(k))
            .unwrap_or_else(|| AgentForm::new(w, cx));
        let prior = std::mem::replace(&mut tools.agent, editor);
        if let Some(owner) = tools.agent_owner.take()
            && !prior.task.read(cx).value().is_empty()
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
        let options = [Intent::General, Intent::Review, Intent::Draft];
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("智能体任务"))
                    .children(options.into_iter().enumerate().map(|(i, intent)| {
                        Button::new(("agent-intent", i))
                            .small()
                            .label(intent.label())
                            .when_else(intent == form.intent, |b| b.primary(), |b| b.ghost())
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if s.tool_form_current() && s.studio.tools.mode == Mode::Agent {
                                    s.studio.tools.agent.intent = intent;
                                    s.notice.clear();
                                    cx.notify();
                                }
                            }))
                    })),
            )
            .child(Textarea::new(&form.task).aria_label("智能体任务"))
            .when(form.intent != Intent::General, |v| {
                v.child(muted(match form.intent {
                    Intent::Review => "请助手只审查并说明问题，不修改文件。这项请求无法限制程序本身的权限。",
                    _ => "请助手只返回修改建议和差异，不写入文件。这项请求无法限制程序本身的权限。",
                }, cx))
            })
            .when(form.submitted.is_some(), |v| {
                v.child(muted("草稿已保留。上次结果未确认，请核对后再决定是否重新发送。", cx))
            })
    }
}
