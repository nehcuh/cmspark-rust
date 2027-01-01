//! Recover only the diff that was actually returned for this turn. A history
//! entry is never a live patch review or an authorization to touch a file.
use super::*;
use crate::execution::patch::Draft;
use agents::Owner;

fn proposal(turn: &Turn) -> Option<&str> {
    if turn.intent != "起草修改" || turn.status != "已完成" {
        return None;
    }
    let text = turn.response.as_deref()?;
    let (_, block) = text.split_once("```diff")?;
    // Use the same single-fence, hunk and path validation as live proposals.
    // Preserve the original line endings for copying, including the final one.
    Draft::parse(text)?;
    let (_, content) = block.split_once('\n')?;
    Some(content.split_once("```")?.0)
}

impl Workspace {
    fn current_history_diff(&self, owner: &Owner, job: u64) -> Option<&str> {
        let t = &self.studio.tools;
        if self.page != Page::Resources
            || !t.show
            || t.mode != Mode::Agent
            || t.agent_owner.as_ref() != Some(owner)
            || Owner::read(self.local.as_ref()?).ok().as_ref() != Some(owner)
        {
            return None;
        }
        proposal(t.agent.transcript.turns.iter().find(|v| v.job == job)?)
    }

    pub(super) fn history_diff(
        &self,
        owner: Owner,
        turn: &Turn,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let diff = proposal(turn)?;
        let job = turn.job;
        let expanded = self.studio.tools.agent.transcript.diff_job == Some(job);
        let original = owner.clone();
        let toggle = Button::new(("acp-history-diff", job as usize))
            .small()
            .ghost()
            .icon(icon(if expanded {
                "chevron-down"
            } else {
                "chevron-right"
            }))
            .label(if expanded {
                "收起历史差异"
            } else {
                "查看历史差异"
            })
            .on_click(cx.listener(move |s, _, _, cx| {
                if s.current_history_diff(&original, job).is_none() {
                    return;
                }
                let history = &mut s.studio.tools.agent.transcript;
                history.diff_job = (history.diff_job != Some(job)).then_some(job);
                if history.diff_job.is_some() && history.turns.back().is_some_and(|t| t.job == job)
                {
                    history.scroll.scroll_to_bottom();
                }
                cx.notify();
            }));
        let bar = h_flex().flex_wrap().gap_2().child(toggle);
        if !expanded {
            return Some(bar);
        }
        let copy = Button::new(("acp-copy-diff", job as usize))
            .xsmall()
            .ghost()
            .icon(icon("copy"))
            .label("复制差异")
            .tooltip("仅复制这次起草的完整 diff")
            .on_click(cx.listener(move |s, _, _, cx| {
                if s.studio.tools.agent.transcript.diff_job != Some(job) {
                    return;
                }
                let Some(text) = s.current_history_diff(&owner, job) else {
                    return;
                };
                s.notice = if crate::ui::clipboard::copy_text(text, cx) {
                    "已复制这次起草的差异。"
                } else {
                    crate::ui::clipboard::RETRY
                }
                .into();
                cx.notify();
            }));
        Some(
            v_flex()
                .min_w_0()
                .gap_1()
                .child(bar.child(copy))
                .child(muted(
                    "仅供核对。未检查当前文件，历史差异不能直接应用。",
                    cx,
                ))
                .child(
                    div()
                        .id(("acp-history-diff-text", job as usize))
                        .min_w_0()
                        .max_h(px(280.))
                        .overflow_y_scroll()
                        .rounded(px(9.))
                        .p_3()
                        .bg(cx.theme().muted)
                        .font_family(if cfg!(target_os = "macos") {
                            "Menlo"
                        } else if cfg!(windows) {
                            "Consolas"
                        } else {
                            "monospace"
                        })
                        .text_size(px(12.5))
                        .line_height(px(18.))
                        .child(profiles::diff_preview(diff, cx.theme().is_dark())),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Turn, proposal};

    const BODY: &str = "--- a/export.py\n+++ b/export.py\n@@ -3 +3 @@\n-    return amount + 7\n+    return amount - 7\n";

    fn answer(body: &str) -> Turn {
        Turn {
            job: 42,
            session: None,
            name: "test".into(),
            connection_id: None,
            intent: "起草修改".into(),
            goal: "起草折扣修改".into(),
            tools: vec![],
            response: Some(format!("说明\n```diff\n{body}```\n结束")),
            status: "已完成".into(),
        }
    }

    #[test]
    fn original_diff_survives_a_truncated_preview_and_preserves_crlf() {
        let mut turn = answer(BODY);
        let preview = turn.response.as_mut().unwrap();
        preview.insert_str(0, &"长".repeat(20_001));
        *preview = preview.replace('\n', "\r\n");
        let expected = BODY.replace('\n', "\r\n");
        assert_eq!(proposal(&turn), Some(expected.as_str()));
    }

    #[test]
    fn only_a_completed_draft_with_one_valid_diff_has_history_actions() {
        let mut turn = answer(BODY);
        assert_eq!(proposal(&turn), Some(BODY));
        turn.intent = "请求仅审查".into();
        assert!(proposal(&turn).is_none());
        turn.intent = "起草修改".into();
        turn.status = "处理中".into();
        assert!(proposal(&turn).is_none());
        assert!(proposal(&answer("没有差异\n")).is_none());
        assert!(proposal(&answer(&BODY.replace("export.py", "../export.py"))).is_none());
        assert!(proposal(&answer(&format!("{BODY}```\n```diff\n{BODY}"))).is_none());
    }
}
