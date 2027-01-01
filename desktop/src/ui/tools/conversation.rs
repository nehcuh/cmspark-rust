use super::*;
use crate::execution::Conversation;
use uuid::Uuid;

pub(super) struct Selection {
    pub(super) access: Option<access::Grant>,
    pub(super) choices: settings::Choices,
    pub(super) ticket: Uuid,
    pub(super) generation: Uuid,
    pub(super) direct: Option<&'static str>,
    pub(super) thread: i64,
    pub(super) link: Conversation,
    pub(super) last_job: Option<u64>,
    pub(super) once: bool,
}

pub(super) struct Reconnect {
    pub(super) session: Selection,
    owner: agents::Owner,
    intent: &'static str,
}

impl Tools {
    pub(super) fn can_resume(&self) -> bool {
        self.reconnect.as_ref().is_some_and(|r| {
            self.mode == Mode::Agent
                && self.conversation.is_none()
                && self.agent_owner.as_ref() == Some(&r.owner)
                && self.agent.intent_label() == r.intent
                && self.agent.transcript.carry.is_none()
                && self.agent.transcript.completed_session(&r.session)
                && r.session.link.resumable()
        })
    }
}

impl Workspace {
    pub(super) fn start_conversation(
        &mut self,
        attach: Option<&mut Prepared>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let tools = &mut self.studio.tools;
        let db = self.local.as_ref().ok_or("工作区已关闭")?;
        let profile = tools.profiles.selected.as_ref().ok_or("请先选择连接")?;
        if !tools.plugin_idle() || !tools.current(Some(db)) {
            return Err("连接已变化，请重新核对。".into());
        }
        let requested = attach.as_ref().and_then(|p| p.resume);
        let (link, ticket, prior) = if let Some(ticket) = requested {
            if !tools.can_resume() {
                return Err(crate::protocol::ACP_RESUME.into());
            }
            let original = tools
                .reconnect
                .take()
                .filter(|r| r.session.ticket == ticket)
                .ok_or(crate::protocol::ACP_RESUME)?;
            (
                original.session.link.resume(profile)?,
                ticket,
                Some(original.session),
            )
        } else {
            (Conversation::new(profile)?, Uuid::new_v4(), None)
        };
        if let Some(p) = attach {
            link.attach(p)?;
            if let Some(session) = prior {
                session.bind_settings(p)?;
            }
        }
        tools.reconnect = None;
        let generation = Uuid::new_v4();
        tools.conversation = Some(Selection {
            access: None,
            choices: Default::default(),
            generation,
            ticket,
            thread: db.selected,
            link,
            last_job: None,
            once: false,
            direct: None,
        });
        self.notice.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if !this
                    .update(cx, |s, cx| {
                        let t = &mut s.studio.tools;
                        if let Some(r) = t
                            .reconnect
                            .as_ref()
                            .filter(|r| r.session.generation == generation)
                        {
                            if r.session.link.resumable() {
                                return true;
                            }
                            t.reconnect = None;
                            if t.pending.as_ref().and_then(|p| p.resume) == Some(ticket) {
                                t.discard_agent_review();
                            }
                            s.notice =
                                "接续已过期。草稿和历史仍在，可选择需要的问答另开会话。".into();
                            cx.notify();
                            return false;
                        }
                        if t.conversation
                            .as_ref()
                            .is_none_or(|v| v.generation != generation)
                        {
                            return false;
                        }
                        if s.page == Page::Resources
                            && t.show
                            && !s.disconnected
                            && !s.studio.quitting
                            && !s.studio.migration.busy()
                            && t.current(s.local.as_ref())
                        {
                            if t.mode == Mode::Agent
                                && let Some(session) = &mut t.conversation
                            {
                                let usage = session.link.settings().usage;
                                if session.choices.usage != usage {
                                    session.choices.usage = usage;
                                    cx.notify();
                                }
                            }
                            return true;
                        }
                        if s.studio.runtime.busy(Service::Tools) {
                            return true;
                        }
                        let offer = if t.mode == Mode::Agent
                            && s.page == Page::Resources
                            && !s.disconnected
                            && !s.studio.quitting
                            && !s.studio.migration.busy()
                            && t.profiles.selected.as_ref().is_some_and(|p| {
                                s.local.as_ref().is_some_and(|db| p.current_in(db))
                            }) {
                            t.conversation
                                .take()
                                .filter(|v| {
                                    !v.once
                                        && !v.access.as_ref().is_some_and(access::Grant::elevated)
                                        && v.link.resumable()
                                        && t.agent.transcript.completed_session(v)
                                })
                                .zip(t.agent_owner.clone())
                                .map(|(session, owner)| Reconnect {
                                    session,
                                    owner,
                                    intent: t.agent.intent_label(),
                                })
                        } else {
                            None
                        };
                        t.cancel();
                        t.reconnect = offer;
                        if t.reconnect.is_some() {
                            s.notice =
                                "连接已断开，已完成的任务不会重发。可在 5 分钟内接续，或另开会话。"
                                    .into();
                            cx.notify();
                            return true;
                        }
                        if t.mode != Mode::Agent {
                            s.notice = "工具会话已结束。".into();
                        } else if s.notice.is_empty() {
                            s.notice =
                                "会话已结束。原记录和草稿已保留，下次发送将另开会话。".into();
                        }
                        cx.notify();
                        false
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        Ok(())
    }

    pub(super) fn conversation_controls(&self, cx: &Context<Self>) -> Option<Div> {
        let tools = &self.studio.tools;
        let p = tools.profiles.selected.as_ref()?;
        if p.http() {
            return None;
        }
        let current = tools.conversation.as_ref().map(|s| s.ticket);
        let selected = p.clone();
        let message = if tools
            .conversation
            .as_ref()
            .is_some_and(|s| s.direct.is_some())
        {
            "可直接追问 · 换页或空闲 5 分钟后结束，最长 30 分钟"
        } else if current.is_some() {
            "逐次审批。切页、换对话、空闲 5 分钟或运行满 30 分钟会断开。"
        } else if p.mode() == Mode::Agent {
            "可在首次发送时选择直接追问，或先开启逐轮确认的会话。"
        } else {
            "开启后沿用同一服务进程，每次仍核对工具目录。"
        };
        Some(
            h_flex()
                .when(!self.dedicated_agent(), |bar| bar.w_full())
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("tool-conversation")
                        .small()
                        .ghost()
                        .tooltip(message)
                        .label(if current.is_some() {
                            "结束连续会话"
                        } else if self.dedicated_agent() {
                            "逐轮确认模式"
                        } else {
                            "开启连续会话"
                        })
                        .disabled(current.is_none() && !tools.current(self.local.as_ref()))
                        .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                            let tools = &mut s.studio.tools;
                            if !w.is_window_active()
                                || e.click_count() != 1
                                || s.page != Page::Resources
                                || !tools.show
                                || s.studio.quitting
                                || s.studio.runtime.busy(Service::Tools)
                                || tools.conversation.as_ref().map(|v| v.ticket) != current
                            {
                                return;
                            }
                            if tools.conversation.take().is_some() {
                                cx.notify();
                                return;
                            }
                            let Some(db) = s.local.as_ref() else { return };
                            let Some(profile) = &tools.profiles.selected else {
                                return;
                            };
                            if &selected != profile
                                || !tools.plugin_idle()
                                || !tools.current(Some(db))
                            {
                                return;
                            }
                            if let Err(error) = s.start_conversation(None, cx) {
                                s.notice = error;
                                cx.notify();
                            }
                        })),
                )
                .when(!self.dedicated_agent(), |v| v.child(muted(message, cx))),
        )
    }
}
