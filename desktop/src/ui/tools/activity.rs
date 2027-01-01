//! ACP reports are snapshots of one job. Render them directly so repeated
//! updates to a tool call replace its row instead of accumulating in the UI.
use super::*;
use crate::{
    acp::{Permission, Snapshot},
    store::jobs::Kind,
};

fn activity_lines(snapshot: &Snapshot, cx: &App) -> Div {
    v_flex()
        .gap_1()
        .min_w_0()
        .children(snapshot.lines.iter().map(|line| muted(line.clone(), cx)))
}

fn receipt_title(outcome: Option<&str>, has_result: bool) -> &'static str {
    match outcome {
        Some("completed") if has_result => "本轮已完成",
        Some("completed") => "本轮已结束，暂无答复可显示",
        Some("denied") => "本轮有操作未获授权",
        Some("stopped") => "本轮已停止",
        Some("failed") => "本轮未完成",
        _ => "尚未确认本轮结果",
    }
}

impl Workspace {
    pub(super) fn tool_response(&self) -> Option<&String> {
        let rt = &self.studio.runtime;
        let answer = rt.tool_output.as_ref()?;
        if let Some(activity) = &rt.acp
            && (rt.tool_output_job != Some(activity.job)
                || activity.snapshot().outcome != Some("completed")
                || answer.trim().is_empty())
        {
            return None;
        }
        Some(answer)
    }

    pub(super) fn running_acp_snapshot(&self) -> Option<Snapshot> {
        let rt = &self.studio.runtime;
        let run = rt.running().iter().find(|job| job.kind == Kind::Agent)?;
        let mut snapshot = rt
            .acp
            .as_ref()
            .filter(|a| a.job == run.id)?
            .desktop_snapshot();
        snapshot.stopping |= run.stopping();
        if snapshot.stopping || snapshot.outcome.is_some() {
            snapshot.pending = None;
        }
        Some(snapshot)
    }

    pub(in crate::ui) fn tool_approval_pending(&self) -> bool {
        // The tools service is exclusive. A launch review gives way to a
        // single file request once that same job is running.
        self.studio
            .tools
            .pending
            .as_ref()
            .is_some_and(|p| p.mode == Mode::Agent && p.review_pending())
            || self.plugin_awaiting_review()
            || self
                .running_acp_snapshot()
                .is_some_and(|s| s.pending.is_some())
    }

    pub(super) fn running_acp(&self, cx: &Context<Self>) -> Option<Div> {
        let snapshot = self.running_acp_snapshot()?;
        let permission = snapshot.pending.as_ref();
        let title = if snapshot.stopping {
            "停止请求已受理，正在等待本轮结束"
        } else if permission.is_some() {
            "等待你决定是否允许读取"
        } else {
            snapshot.phase.unwrap_or("智能体正在处理")
        };
        let dialogue = self.dialogue(Some(&snapshot), cx);
        Some(
            box_view(cx)
                .child(heading(
                    "activity",
                    0x247b72,
                    title,
                    snapshot.origin.clone(),
                    cx,
                ))
                .child(self.progress(Service::Tools, cx))
                .when_some(permission, |v, p| {
                    v.child(self.acp_permission(&snapshot, p, cx))
                })
                .when(dialogue.is_none(), |v| {
                    v.child(activity_lines(&snapshot, cx))
                        .when_some(snapshot.preview.clone(), |v, preview| {
                            v.child(self.acp_markdown(snapshot.job, &preview))
                        })
                })
                .children(dialogue),
        )
    }

    pub(super) fn acp_permission(
        &self,
        snapshot: &Snapshot,
        permission: &Permission,
        cx: &Context<Self>,
    ) -> Div {
        let job = snapshot.job;
        let ticket = permission.ticket;
        let turn = self.permission_turn(job);
        let decide = |allow| {
            cx.listener(move |s, e: &ClickEvent, w, cx| {
                s.answer_acp(job, ticket, allow, e.click_count(), w, cx);
            })
        };
        v_flex()
            .flex_none()
            .min_w_0()
            .gap_2()
            .p_3()
            .rounded(px(10.))
            .bg(cx.theme().muted)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                "{} · #{} · {}",
                permission.label, job, snapshot.origin
            )))
            .when_some(turn, |v, t| {
                v.child(
                    div()
                        .id(("acp-read-question", job as usize))
                        .test_support()
                        .min_w_0()
                        .max_h(px(50.))
                        .overflow_y_scroll()
                        .child(format!("本轮问题  {} · {}  {}", t.name, t.intent, t.goal)),
                )
            })
            .child(
                v_flex()
                    .id(("acp-read-scope", gpui_kit::hash(&ticket) as usize))
                    .gap_1()
                    .max_h(px(144.))
                    .overflow_y_scroll()
                    .child(format!("文件  {}", permission.target))
                    .child(muted(
                        format!(
                            "工作目录  {}",
                            crate::execution::display_local_path(&snapshot.root)
                        ),
                        cx,
                    )),
            )
            .child(muted(
                "只允许这一次读取，不记住选择。外部程序仍以当前账户权限运行。",
                cx,
            ))
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("acp-refuse")
                            .small()
                            .label("拒绝并结束本轮")
                            .on_click(decide(false)),
                    )
                    .child(
                        Button::new("acp-allow-once")
                            .small()
                            .primary()
                            .label("仅允许本次读取")
                            .disabled(!permission.ready)
                            .on_click(decide(true)),
                    ),
            )
    }

    pub(super) fn acp_receipt(&self, chrome_session: bool, cx: &Context<Self>) -> Option<Div> {
        let rt = &self.studio.runtime;
        let snapshot = rt.acp.as_ref()?.desktop_snapshot();
        let tools = &self.studio.tools;
        if tools.mode != Mode::Agent && !snapshot.origin.starts_with("Chrome") {
            return None;
        }
        let has_result = self.tool_response().is_some();
        let can_follow_up = tools.conversation.as_ref().is_some_and(|session| {
            session.last_job == Some(snapshot.job)
                && session.link.active()
                && self
                    .local
                    .as_ref()
                    .is_some_and(|db| db.selected == session.thread)
        });
        let title = receipt_title(snapshot.outcome, has_result);
        Some(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("{title} · #{}", snapshot.job)),
                )
                .child(muted(snapshot.origin.clone(), cx))
                .when(!chrome_session, |v| {
                    v.child(muted(
                        if can_follow_up {
                            "会话仍在，可继续追问。"
                        } else {
                            "未保留可追问的会话。"
                        },
                        cx,
                    ))
                })
                .when(
                    snapshot.outcome == Some("failed") && !rt.tool_status.is_empty(),
                    |v| v.child(muted(rt.tool_status.clone(), cx)),
                )
                .when(snapshot.outcome == Some("stopped"), |v| {
                    v.child(muted("已发生的外部操作不会自动撤销，请核对实际结果。", cx))
                })
                .child(activity_lines(&snapshot, cx)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Mode, Page, receipt_title};
    use crate::{acp::Activity, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    #[test]
    fn acp_completion_needs_a_matching_result() {
        assert_eq!(receipt_title(Some("completed"), true), "本轮已完成");
        assert!(!receipt_title(Some("completed"), false).contains("已完成"));
        for outcome in [None, Some("failed"), Some("stopped"), Some("denied")] {
            assert!(!receipt_title(outcome, true).contains("已完成"));
        }
    }

    #[gpui_kit::test]
    fn acp_only_shows_actions_for_this_jobs_successful_result(cx: &mut TestAppContext) {
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Resources, w, cx);
                s.studio.tools.mode = Mode::Agent;
                s.studio.tools.show = true;
            });
            for (state, job, text, mode, visible) in [
                ("completed", 1, "本轮结果", Mode::Agent, true),
                ("completed", 1, "本轮结果", Mode::List, false),
                ("completed", 2, "旧任务", Mode::Agent, false),
                ("completed", 1, " ", Mode::Agent, false),
                ("denied", 1, "未获准", Mode::Agent, false),
                ("failed", 1, "执行失败", Mode::Agent, false),
                ("stopped", 1, "已停止", Mode::Agent, false),
            ] {
                app.update(cx, |s, cx| {
                    s.studio.tools.mode = mode;
                    let activity =
                        Activity::new(1, "桌面".into(), "project".into(), Default::default());
                    activity.finish(state);
                    let rt = &mut s.studio.runtime;
                    rt.acp = Some(activity);
                    rt.tool_output = Some(text.into());
                    rt.tool_output_job = Some(job);
                    cx.notify();
                });
                w.render_frame(cx);
                assert_eq!(w.try_find("tool-to-draft").is_some(), visible, "{state}");
                assert_eq!(w.try_find("clear-output").is_some(), visible, "{state}");
                assert!(w.try_find("acp-allow-once").is_none());
            }
        })
        .unwrap();
    }
}
