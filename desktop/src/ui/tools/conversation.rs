use super::*;
use crate::execution::Conversation;
use uuid::Uuid;

pub(super) struct Selection {
    ticket: Uuid,
    pub(super) thread: i64,
    pub(super) link: Conversation,
}

impl Workspace {
    pub(super) fn conversation_controls(&self, cx: &Context<Self>) -> Option<Div> {
        let tools = &self.studio.mac.tools;
        let p = tools.profiles.selected.as_ref()?;
        if p.http() {
            return None;
        }
        let current = tools.conversation.as_ref().map(|s| s.ticket);
        let selected = p.clone();
        let message = if current.is_some() {
            "逐次审批。切页、换对话、空闲 5 分钟或运行满 30 分钟会断开。"
        } else if p.mode() == Mode::Agent {
            "开启后保留智能体上下文，仍需逐次审批。"
        } else {
            "开启后沿用同一服务进程，每次仍核对工具目录。"
        };
        Some(
            h_flex()
                .w_full()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("tool-conversation")
                        .small()
                        .label(if current.is_some() {
                            "结束连续会话"
                        } else {
                            "开启连续会话"
                        })
                        .disabled(current.is_none() && !tools.current(self.local.as_ref()))
                        .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                            let tools = &mut s.studio.mac.tools;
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
                            let link = match Conversation::new(profile) {
                                Ok(link) => link,
                                Err(e) => {
                                    s.notice = e;
                                    cx.notify();
                                    return;
                                }
                            };
                            let ticket = Uuid::new_v4();
                            tools.conversation = Some(Selection {
                                ticket,
                                thread: db.selected,
                                link,
                            });
                            s.notice.clear();
                            cx.notify();
                            cx.spawn(async move |this, cx| {
                                loop {
                                    cx.background_executor().timer(Duration::from_secs(1)).await;
                                    if !this
                                        .update(cx, |s, cx| {
                                            let t = &mut s.studio.mac.tools;
                                            if t.conversation
                                                .as_ref()
                                                .is_none_or(|v| v.ticket != ticket)
                                            {
                                                return false;
                                            }
                                            if s.page == Page::Resources
                                                && t.show
                                                && !s.disconnected
                                                && !s.studio.quitting
                                                && !s.studio.mac.migration.busy()
                                                && t.current(s.local.as_ref())
                                            {
                                                return true;
                                            }
                                            t.cancel();
                                            s.notice = "工具会话已结束。".into();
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
                        })),
                )
                .child(muted(message, cx)),
        )
    }
}
