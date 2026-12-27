//! UI-only receipts, bound to the exact assistant message in each editor.
//! Do not put badges or original prompt text in model history.
use super::*;
use coordinator::{TaskMode, TrustDomain, VerificationState};
use store::diagnostics::RoutingReason;

pub(super) struct Receipt {
    thread: String,
    line: i64,
    reply: String,
    skipped: Option<RoutingReason>,
    visible: bool,
    requested: bool,
}

impl coordinator::TaskView {
    // Search candidates and successful tool calls are not evidence of having
    // read a page. Use the same rule for the reply, timeline and drawer.
    pub(crate) fn verified_public_source_count(&self) -> usize {
        self.evidence
            .iter()
            .filter(|e| {
                e.verification == VerificationState::Verified
                    && e.domain == self.domain
                    && !e.excerpt.trim().is_empty()
                    && (e.domain == TrustDomain::IsolatedCdp
                        || (e.domain == TrustDomain::PublicResearch && e.tool_name == "web_read"))
            })
            .map(|e| e.display_url.as_str())
            .filter(|url| !url.is_empty())
            .collect::<HashSet<_>>()
            .len()
    }
}

// Presentation only. Never infer authorization or routing from this hint.
fn asked_for_search(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    [
        "联网",
        "上网查",
        "网上查",
        "网上搜",
        "帮我搜",
        "搜一下",
        "查网页",
        "搜索网页",
        "公开资料",
        "公开查询",
        "公开来源",
        "检索公开",
        "查最新",
        "查一下最新",
        "https://",
        "search the web",
        "web search",
        "look up online",
        "search online",
    ]
    .iter()
    .any(|term| lower.contains(term))
}

fn skipped_label(reason: RoutingReason) -> &'static str {
    use RoutingReason::*;
    match reason {
        PublicResearchNonPublicContext => "本轮未查网页 · 原资料或重试内容不用于公开搜索",
        PublicResearchOfflineVeto => "本轮未查网页 · 消息要求不联网",
        PublicResearchDisabled => "本轮未查网页 · 尚未开启此入口的公开搜索",
        PublicResearchReceiverMismatch => "本轮未查网页 · 当前模型尚未获准公开搜索",
        TextOnlySelected => "本轮未查网页 · 仅对话",
        _ => "本轮未查网页 · 仅发送了文字对话",
    }
}

impl Host {
    pub(crate) fn remember_public_route(
        &mut self,
        db: &Store,
        ticket: u64,
        surface: research::ResearchSurface,
        skipped: Option<RoutingReason>,
    ) {
        let Ok(turn) = db.with_nonblocking_busy_timeout_ref(|db| db.host_turn(ticket)) else {
            return;
        };
        let (mode, enabled) = match surface {
            research::ResearchSurface::Main => (self.task_mode, self.research_enabled),
            research::ResearchSurface::Mini => (self.quick_task_mode, self.quick_research),
            research::ResearchSurface::Sidepanel => return,
        };
        let requested = mode == TaskMode::PublicBrowse
            || asked_for_search(turn.user["content"].as_str().unwrap_or_default());
        let visible = skipped.is_none()
            || (mode != TaskMode::ChatOnly
                && !matches!(
                    skipped,
                    Some(
                        RoutingReason::TextOnlySelected | RoutingReason::PublicResearchOfflineVeto
                    )
                )
                && (requested || enabled));
        // Keep the quiet turn as the latest marker. Otherwise the previous
        // private turn's "new public query" button leaks into ordinary chat.
        if self.public_receipts.len() >= 256 {
            self.public_receipts.pop_front();
        }
        self.public_receipts.push_back(Receipt {
            thread: turn.thread,
            line: turn.line,
            reply: turn.reply,
            skipped,
            visible,
            requested,
        });
    }

    pub(crate) fn offer_public_query(&self, thread: &str) -> bool {
        self.public_receipts
            .iter()
            .rev()
            .find(|r| r.thread == thread)
            .is_some_and(|r| {
                r.visible
                    && r.requested
                    && r.skipped == Some(RoutingReason::PublicResearchNonPublicContext)
            })
    }

    pub(crate) fn public_receipt(
        &self,
        thread: &str,
        line: Option<i64>,
        reply: Option<&str>,
    ) -> Option<String> {
        let r = self.public_receipts.iter().rev().find(|r| {
            r.thread == thread && (line == Some(r.line) || reply == Some(r.reply.as_str()))
        })?;
        if !r.visible {
            return None;
        }
        if let Some(reason) = r.skipped {
            return Some(skipped_label(reason).into());
        }
        let view = self
            .coordinator
            .task_view(self.task_id_for_message(thread, r.line)?)?;
        if view.thread_id != thread
            || !matches!(
                view.domain,
                TrustDomain::PublicResearch | TrustDomain::IsolatedCdp
            )
        {
            return None;
        }
        // With Auto enabled the public model may simply answer a greeting.
        // No tool use and no failure means there is nothing to report.
        if !r.requested
            && view.domain == TrustDomain::PublicResearch
            && view.steps.is_empty()
            && view.evidence.is_empty()
            && (view.status.is_active() || view.status == coordinator::TaskStatus::Completed)
        {
            return None;
        }
        let n = view.verified_public_source_count();
        Some(if n > 0 {
            format!("本轮已读 {n} 个公开来源")
        } else if view.status.is_active() {
            "正在处理公开查询 · 暂无已读来源".into()
        } else if view.login_wall_detected {
            "网页需要登录 · 未取得公开正文".into()
        } else {
            "本轮没有已核实的网页正文".into()
        })
    }
}

impl Workspace {
    pub(crate) fn new_public_query(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.linked()
            || self.disconnected
            || self.unread_draft
            || self.studio.quitting
            || self.archived
            || self.page != Page::Chat
            || !self.can_leave_main_page(cx)
            || self.local.is_none()
            || self.sending()
        {
            self.notice = "请先回到主窗口对话并完成当前操作，原草稿已保留。".into();
            cx.notify();
            return;
        }
        // A generic fresh chat can already contain an unsent private draft.
        // Make an explicit new row and keep both existing editors untouched.
        let mut open = || -> Result<i64> {
            self.stash(cx)?;
            let db = self.local.as_ref().ok_or("工作区已关闭。")?;
            let created = db.host_create(&json!({"alias":"公开查询"}))?;
            db.host_id(
                created["thread"]["id"].as_str().ok_or("新对话不可用。")?,
                false,
            )
        };
        match open() {
            Err(error) => self.notice = error,
            Ok(row) => {
                self.choose_stashed(&row.to_string(), w, cx);
                if self.local.as_ref().is_some_and(|db| db.selected == row) && !self.unread_draft {
                    self.set_task_mode(TaskMode::PublicBrowse);
                    self.refresh_nonblocking(cx);
                    self.notice =
                        "请自行输入可公开的关键词，核对后再发送。未带入原文、历史或附件。".into();
                    self.input.update(cx, |i, cx| i.focus(w, cx));
                }
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{RoutingReason, TaskMode, TrustDomain, VerificationState, research, store};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    #[gpui_kit::test]
    fn public_receipt_quiet_chat_supersedes_the_previous_query_in_both_editors(
        cx: &mut TestAppContext,
    ) {
        use RoutingReason::{
            PublicResearchDisabled as Disabled, PublicResearchNonPublicContext as Private,
            TextOnlySelected as Text,
        };
        use research::ResearchSurface::{Main, Mini};
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, _, cx| {
            app.update(cx, |s, _| {
                let db = s.local.as_mut().unwrap();
                s.host.task_mode = TaskMode::Auto;
                s.host.research_enabled = false;
                let mut turn = |surface, prompt: &str, reason, quick_mode, enabled| {
                    s.host.quick_task_mode = quick_mode;
                    s.host.quick_research = enabled;
                    let req = db.begin(prompt, false).unwrap();
                    let turn = db.host_turn(req.ticket).unwrap();
                    s.host
                        .remember_public_route(db, req.ticket, surface, Some(reason));
                    let visible = s
                        .host
                        .public_receipt(&turn.thread, None, Some(&turn.reply))
                        .is_some();
                    db.delta(req.ticket, "完整回复");
                    db.finish(req.ticket, Ok(())).unwrap();
                    (visible, s.host.offer_public_query(&turn.thread))
                };
                use TaskMode::{Auto, ChatOnly};
                let quiet = (false, false);
                let note = (true, false);
                let recover = (true, true);
                assert_eq!(
                    turn(Main, "请联网查公开资料", Private, Auto, false),
                    recover
                );
                assert_eq!(turn(Main, "桌面接力验收", Disabled, Auto, false), quiet);
                assert_eq!(turn(Main, "请查一下最新公告", Disabled, Auto, false), note);
                assert_eq!(turn(Mini, "帮我搜公开资料", Private, Auto, false), recover);
                assert_eq!(turn(Mini, "继续桌面验收", Private, Auto, false), quiet);
                assert_eq!(turn(Mini, "分析资料", Private, Auto, true), note);
                assert_eq!(turn(Mini, "联网", Private, ChatOnly, true), quiet);
                assert_eq!(turn(Main, "联网", Text, Auto, true), quiet);
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn public_receipt_counts_verified_reads_not_search_candidates(cx: &mut TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, _, cx| {
            app.update(cx, |s, _| {
                let db = s.local.as_mut().unwrap();
                let req = db.begin_public_research("公开查询").unwrap();
                let turn = db.host_turn(req.ticket).unwrap();
                s.host
                    .remember_public_route(db, req.ticket, research::ResearchSurface::Mini, None);
                let task = s.host.coordinator.start_task(
                    &turn.thread,
                    research::ResearchSurface::Mini,
                    TaskMode::PublicBrowse,
                    TrustDomain::PublicResearch,
                    &store::taints::TaintSet::public(),
                    None,
                );
                s.host.bind_coordinator_task_for_message(
                    req.ticket,
                    &turn.thread,
                    Some(turn.line),
                    task.task_id.clone(),
                );
                for (tool, path, state) in [
                    ("web_search", "candidate", VerificationState::Observed),
                    ("web_read", "one", VerificationState::Verified),
                    ("web_read", "one", VerificationState::Verified),
                    ("web_read", "two", VerificationState::Verified),
                ] {
                    s.host.coordinator.record_evidence(
                        &task.task_id,
                        TrustDomain::PublicResearch,
                        tool,
                        &format!("https://example.org/{path}"),
                        "来源",
                        "合成正文",
                        state,
                        None,
                        store::taints::TaintSet::public(),
                    );
                }
                let receipt = s.host.public_receipt(&turn.thread, None, Some(&turn.reply));
                assert_eq!(receipt.as_deref(), Some("本轮已读 2 个公开来源"));
                assert_eq!(
                    receipt,
                    s.host.public_receipt(&turn.thread, Some(turn.line), None)
                );
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn public_receipt_binds_each_reply_and_starts_blank_without_sending(cx: &mut TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            let original = app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let req = db
                    .begin("请联网核对公开资料，以下是保密原文", false)
                    .unwrap();
                let turn = db.host_turn(req.ticket).unwrap();
                s.host.remember_public_route(
                    db,
                    req.ticket,
                    research::ResearchSurface::Main,
                    Some(RoutingReason::PublicResearchNonPublicContext),
                );
                let badge = s
                    .host
                    .public_receipt(&turn.thread, Some(turn.line), None)
                    .unwrap();
                assert!(badge.contains("本轮未查网页"));
                assert_eq!(
                    s.host.public_receipt(&turn.thread, None, Some(&turn.reply)),
                    Some(badge)
                );
                assert!(
                    s.host
                        .public_receipt("other", None, Some(&turn.reply))
                        .is_none()
                );
                assert!(
                    s.host
                        .public_receipt(&turn.thread, Some(turn.line + 1), None)
                        .is_none()
                );
                db.delta(req.ticket, "模型原答");
                db.finish(req.ticket, Ok(())).unwrap();
                let row = db.selected;
                s.chosen = "local-model".into();
                s.set_input("未发的私人草稿".into(), w, cx);
                s.studio.quick.draft = "小窗草稿".into();
                cx.notify();
                row
            });
            w.render_frame(cx);
            w.click("new-public-query", cx);
            w.render_frame(cx);
            let s = app.read(cx);
            let db = s.local.as_ref().unwrap();
            assert_ne!(db.selected, original);
            assert!(db.lines.is_empty() && s.input.read(cx).value().is_empty());
            assert!(s.draft_taints.is_public() && db.draft_taints().unwrap().is_public());
            assert_eq!(s.host.task_mode, TaskMode::PublicBrowse);
            assert_eq!(s.studio.quick.draft, "小窗草稿");
            assert!(db.ticket_for(db.selected).is_none());
            app.update(cx, |s, cx| s.choose(&original.to_string(), w, cx));
            assert_eq!(
                app.read(cx).input.read(cx).value().as_ref(),
                "未发的私人草稿"
            );
        })
        .unwrap();
    }
}
