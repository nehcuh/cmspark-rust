//! Pending questions live on disk. Only an explicit enqueue during a live,
//! directly approved turn can arm a FIFO for that exact process generation.
//! A completion event spends this grant once. Opening a thread never does.
use super::*;
use crate::store::acp_drafts::{Draft, Queued};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Queue {
    rows: Vec<Queued>,
    after: Option<(Uuid, u64)>,
}

impl Queue {
    pub(super) fn restore(&mut self, db: &Store, owner: &agents::Owner) -> Result<()> {
        self.after = None;
        self.rows = db.acp_queue(owner.thread, owner.project.as_deref())?;
        Ok(())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    fn can_arm(&self, generation: Uuid, job: u64) -> bool {
        self.is_empty() || self.after == Some((generation, job))
    }
}

impl Tools {
    fn queue_target(&self, job: u64) -> Option<Uuid> {
        let s = self.conversation.as_ref()?;
        (self.last_desktop_job == Some(job)
            && s.last_job == Some(job)
            && !s.once
            && s.direct == Some(self.agent.intent_label())
            && !s.choices.changed()
            && s.link.active()
            && !s.link.settings_changed()
            && self.agent.transcript.carry.is_none()
            && self.agent.transcript.warning.is_none()
            && self.agent.queue.can_arm(s.generation, job))
        .then_some(s.generation)
    }
}

impl Workspace {
    pub(super) fn enqueue_followup(
        &mut self,
        job: u64,
        goal: &str,
        allow_auto: bool,
        clicks: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if clicks != 1
            || !w.is_window_active()
            || self.panel != Panel::None
            || !self.dedicated_agent()
            || self.disconnected
            || self.studio.quitting
            || self.studio.migration.busy()
            || goal.trim().is_empty()
            || !self
                .running_acp_snapshot()
                .is_some_and(|v| v.job == job && !v.stopping)
        {
            return;
        }
        let Some(db) = &self.local else { return };
        let t = &mut self.studio.tools;
        let (Some(owner), Some(profile)) = (&t.agent_owner, &t.profiles.selected) else {
            return;
        };
        if t.last_desktop_job != Some(job)
            || t.pending.is_some()
            || t.agent.task.read(cx).value().as_str() != goal
            || t.agent.task.read(cx).is_composing()
            || t.agent.recipient.as_ref() != Some(profile)
            || t.agent.transcript.carry.is_some()
            || t.agent.transcript.warning.is_some()
        {
            return;
        }
        let after = t
            .queue_target(job)
            .filter(|_| allow_auto)
            .map(|id| (id, job));
        let result = (|| {
            if agents::Owner::read(db)?.ne(owner) || !profile.current_in(db) {
                return Err("连接或对话已变化，请先核对。".into());
            }
            let draft = Draft {
                goal: goal.to_string(),
                intent: t.agent.intent_label().into(),
                connection_id: Some(profile.connection_id().to_owned()),
                attempted: None,
            };
            // Move only the exact draft saved on Change. Writing it again
            // here could overwrite a newer edit made in a different window.
            db.enqueue_acp(
                owner.thread,
                owner.project.as_deref(),
                &draft,
                &profile.name,
            )
        })();
        match result {
            Ok(row) => {
                t.agent.queue.rows.push(row);
                t.agent.queue.after = after;
                t.agent.replace_question("", w, cx);
                t.agent.task.update(cx, |v, cx| v.focus(w, cx));
                self.notice.clear();
            }
            Err(e) => self.notice = format!("未加入队列，输入已保留。{e}"),
        }
        cx.notify();
    }

    // Called only by the delivery pump, never during a render or a timer.
    pub(crate) fn advance_acp_queue(&mut self, job: u64, w: &mut Window, cx: &mut Context<Self>) {
        let t = &mut self.studio.tools;
        let Some((generation, _)) = t.agent.queue.after.take_if(|(_, prev)| *prev == job) else {
            return;
        };
        let Some(item) = t.agent.queue.rows.first().cloned() else {
            return;
        };
        let Some(owner) = t.agent_owner.clone() else {
            return;
        };
        let Some(session) = &t.conversation else {
            return;
        };
        let ticket = session.ticket;
        if session.generation != generation
            || item.claimed
            || session.last_job != Some(job)
            || t.last_desktop_job != Some(job)
            || t.agent.intent_label() != item.intent
            || t.agent.transcript.carry.is_some()
            || t.agent.transcript.warning.is_some()
            || !t.agent.transcript.completed_session(session)
            || t.profiles
                .selected
                .as_ref()
                .is_none_or(|p| p.connection_id() != item.connection_id)
            || session.link.settings_changed()
            || self.direct_turn() != Some((ticket, job))
            || self.panel != Panel::None
            || !self.dedicated_agent()
            || !self.tool_form_current()
        {
            return;
        }
        let result = self.send_queued(&owner, &item, generation, w, cx);
        if let Err(e) = result {
            self.notice = format!("排队已暂停。{e}");
        }
        cx.notify();
    }

    fn send_queued(
        &mut self,
        owner: &agents::Owner,
        item: &Queued,
        generation: Uuid,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let db = self.local.as_ref().ok_or("工作区已关闭")?;
        if agents::Owner::read(db)?.ne(owner) {
            return Err("对话或项目已变化。".into());
        }
        let t = &self.studio.tools;
        let prompt = t.agent.prompt_for(&item.goal)?;
        let mut p = t.prepare_target(Some(&prompt), cx)?;
        t.conversation
            .as_ref()
            .ok_or("会话已结束")?
            .link
            .require_resident(&mut p)?;
        p.review_task(&item.intent, &item.goal, "");
        self.bind_followup_access(&mut p)?;
        let (thread, project) = (owner.thread, owner.project.as_deref());
        // Mark before starting the worker. A crash in the gap leaves an
        // explicitly uncertain item, never another automatically runnable one.
        db.claim_acp(thread, project, item)?;
        let queue = &mut self.studio.tools.agent.queue;
        queue.rows[0].claimed = true;
        let claimed = queue.rows[0].clone();
        let launched = self.start_turn(p, true, Some(&item.goal), w, cx);
        let db = self.local.as_ref().ok_or("工作区已关闭")?;
        let queue = &mut self.studio.tools.agent.queue;
        match launched {
            None => {
                db.release_acp(thread, project, item.id)?;
                queue.rows[0].claimed = false;
                Err(self.notice.clone())
            }
            Some((_, false)) => Err("本轮已启动，记录未保存，请先核对执行结果。".into()),
            Some((next, true)) => {
                db.remove_acp(thread, project, &claimed)?;
                queue.rows.remove(0);
                if !queue.is_empty() {
                    queue.after = Some((generation, next));
                }
                Ok(())
            }
        }
    }

    fn take_queued(
        &mut self,
        owner: &agents::Owner,
        row: &Queued,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dedicated_agent() || !w.is_window_active() || self.panel != Panel::None {
            return;
        }
        let t = &mut self.studio.tools;
        let Some(db) = &self.local else { return };
        if t.pending.is_some()
            || t.agent_owner.as_ref() != Some(owner)
            || agents::Owner::read(db).ok().as_ref() != Some(owner)
            || !t.agent.queue.rows.contains(row)
        {
            return;
        }
        // Pressing Take always stops dispatch, even if the editor is occupied.
        let authorized = t.agent.queue.after.is_some_and(|(generation, job)| {
            t.queue_target(job) == Some(generation)
                && self
                    .studio
                    .runtime
                    .running()
                    .iter()
                    .any(|v| v.id == job && !v.stopping())
        });
        t.agent.queue.after = None;
        if t.agent.task.read(cx).is_composing() || !t.agent.task.read(cx).value().is_empty() {
            self.notice = "已暂停排队，草稿和消息均已保留。请先处理输入框里的草稿。".into();
        } else if self.studio.runtime.busy(Service::Tools)
            && (t.agent.intent_label() != row.intent
                || row.claimed
                || t.profiles
                    .selected
                    .as_ref()
                    .is_none_or(|p| p.connection_id() != row.connection_id))
        {
            self.notice = "请等当前任务结束后取回这条消息。".into();
        } else if let Err(e) = db.take_acp(owner.thread, owner.project.as_deref(), row) {
            self.notice = format!("已暂停排队，消息仍在。{e}");
        } else {
            let same = t
                .profiles
                .selected
                .as_ref()
                .is_some_and(|p| p.connection_id() == row.connection_id);
            if (!authorized || !same || row.claimed)
                && let Some(session) = &mut t.conversation
            {
                session.direct = None;
            }
            if !same {
                t.reconnect = None;
            }
            t.agent.queue.rows.retain(|v| v.id != row.id);
            t.agent.transcript.clear_carry();
            t.agent.match_intent(&row.intent);
            t.agent.replace_question(row.goal.clone(), w, cx);
            t.agent.task.update(cx, |v, cx| v.focus(w, cx));
            self.notice = if row.claimed {
                "执行结果待核对。请检查历史和文件，避免重复发送。".into()
            } else if !same {
                format!("原接收方为 {}，请核对当前连接。", row.name)
            } else if !t.agent.queue.is_empty() {
                "其余消息已暂停，可逐条取回。".into()
            } else {
                String::new()
            };
        }
        cx.notify();
    }

    pub(super) fn running_composer(&self, job: u64, cx: &Context<Self>) -> Div {
        let t = &self.studio.tools;
        let field = t.agent.task.read(cx);
        let goal = field.value();
        let auto = t.queue_target(job).is_some();
        let disabled =
            goal.trim().is_empty() || field.is_composing() || t.agent.transcript.warning.is_some();
        v_flex()
            .flex_none()
            .gap_1()
            .p_2()
            .border_1()
            .border_color(border_control(cx.theme().is_dark()))
            .rounded(px(16.))
            .child(
                Textarea::new(&t.agent.task)
                    .appearance(false)
                    .aria_label("智能体任务"),
            )
            .child(
                h_flex()
                    .justify_between()
                    .gap_1()
                    .flex_wrap()
                    .child(muted(
                        if auto {
                            "本轮成功后按顺序发送，可取回"
                        } else {
                            "仅保存在本机，取回后核对发送"
                        },
                        cx,
                    ))
                    .child(
                        Button::new("acp-enqueue")
                            .small()
                            .primary()
                            .rounded(px(10.))
                            .disabled(disabled)
                            .label(if auto { "排队发送" } else { "存为待发" })
                            .tooltip(if cfg!(target_os = "macos") {
                                "⌘ Enter 追加到队尾"
                            } else {
                                "Ctrl + Enter 追加到队尾"
                            })
                            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                s.enqueue_followup(job, &goal, auto, e.click_count(), w, cx)
                            })),
                    ),
            )
    }

    pub(super) fn queue_rows(
        &self,
        live: Option<&crate::acp::Snapshot>,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let t = &self.studio.tools;
        let queue = &t.agent.queue;
        if queue.is_empty() {
            return None;
        }
        let owner = t.agent_owner.clone()?;
        let auto = live.is_some_and(|snap| !snap.stopping && t.queue_target(snap.job).is_some());
        let title = if auto {
            "排队中"
        } else {
            "待发 · 已暂停"
        };
        let list = v_flex()
            .id("acp-queue")
            .max_h(px(108.))
            .overflow_y_scroll()
            .children(queue.rows.iter().enumerate().map(|(i, row)| {
                let original = owner.clone();
                let item = row.clone();
                let label = if row.claimed {
                    "核对是否已执行"
                } else {
                    title
                };
                let line = format!(
                    "{label} {} · {}  {}",
                    i + 1,
                    row.name,
                    row.goal.replace(['\r', '\n'], " ")
                );
                h_flex()
                    .gap_2()
                    .flex_none()
                    .items_center()
                    .child(div().min_w_0().flex_1().truncate().text_sm().child(line))
                    .child(
                        Button::new(("acp-take", row.id as usize))
                            .xsmall()
                            .ghost()
                            .label("取回")
                            .tooltip("移回空输入框并暂停后续消息")
                            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                if e.click_count() == 1 {
                                    s.take_queued(&original, &item, w, cx)
                                }
                            })),
                    )
            }));
        Some(
            v_flex()
                .flex_none()
                .px_2()
                .bg(cx.theme().secondary)
                .rounded(px(10.))
                .child(list),
        )
    }
}
