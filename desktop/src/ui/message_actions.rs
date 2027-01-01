//! A message action belongs to the displayed turn, even if a second window
//! changes the active conversation before the click is delivered.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
struct MessageTarget {
    thread: i64,
    index: usize,
    line: i64,
    user: bool,
    revision: u64,
    review_scope: bool,
}

impl Workspace {
    fn message_target(&self, index: usize) -> Option<MessageTarget> {
        let db = self.local.as_ref()?;
        let line = db.lines.get(index)?;
        if self.page != Page::Chat
            || self.archived
            || db.selected == 0
            || !line.state.is_empty()
            || line.body.trim().is_empty()
        {
            return None;
        }
        let first = if line.user {
            index
        } else {
            index.checked_sub(1)?
        };
        let [question, reply] = db.lines.get(first..first + 2)? else {
            return None;
        };
        if !question.user || reply.user || reply.state == "live" {
            return None;
        }
        Some(MessageTarget {
            thread: db.selected,
            index,
            line: line.id,
            user: line.user,
            revision: gpui_kit::hash(&(
                question.id,
                &question.body,
                question.taints.to_mask(),
                reply.id,
                &reply.body,
                &reply.state,
                reply.taints.to_mask(),
            )),
            review_scope: question.body.contains("\n📎 ")
                || reply.desktop_web
                || reply.desktop_app
                || reply.public_query,
        })
    }

    fn message_action_blocker(&self) -> Option<&'static str> {
        if self.disconnected || self.studio.quitting || self.studio.migration.busy() {
            Some("暂时无法新建分支")
        } else if self.sending() {
            Some("请等待当前对话完成或停止后再分叉")
        } else if self.panel != Panel::None {
            Some("请先完成当前选择")
        } else if self.unread_draft || !self.panel_owns_input() {
            Some("请先在主窗口恢复当前草稿")
        } else if self.studio.edits.picking.is_some() || self.studio.text_review.is_some() {
            Some("请先完成附件选择或本次发送确认")
        } else {
            None
        }
    }

    pub(super) fn message_actions(&self, this: Entity<Workspace>, index: usize, cx: &App) -> Div {
        let row = h_flex().gap_0p5();
        let Some(target) = self.message_target(index) else {
            return row;
        };
        let blocked = self.message_action_blocker();
        let action = |edit, id: &'static str, glyph, label: &'static str, hint: &'static str| {
            let owner = this.downgrade();
            Button::new((id, index))
                .ghost()
                .small()
                .icon(icon(glyph).size(px(15.)))
                .text_color(cx.theme().muted_foreground)
                .accessibility_label(label)
                .tooltip(blocked.unwrap_or(hint))
                .disabled(blocked.is_some())
                .on_click(move |e, w, cx| {
                    if e.click_count() > 1 {
                        return;
                    }
                    let _ = owner.update(cx, |s, cx| s.branch_from_message(target, edit, w, cx));
                })
        };
        if target.user {
            row.child(action(
                true,
                "message-edit",
                "pencil",
                "编辑并分叉",
                "编辑并分叉 · 在新对话里修改这条问题，原对话不变",
            ))
        } else {
            row.child(action(
                true,
                "message-reanswer",
                "refresh-cw",
                "重新回答",
                "重新回答 · 在新对话里核对上一问，再发送",
            ))
            .child(action(
                false,
                "message-fork",
                "git-branch",
                "从这里分叉",
                "从这里分叉 · 带上这条回答和之前的对话继续",
            ))
        }
    }

    fn branch_from_message(
        &mut self,
        target: MessageTarget,
        edit: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.message_target(target.index) != Some(target)
            || self.message_action_blocker().is_some()
        {
            return;
        }
        let created = self.stash(cx).and_then(|()| {
            let db = self.local.as_ref().ok_or("当前对话已关闭。")?;
            if !self.host.template_idle(&db.public_id(target.thread)?) {
                return Err("请先完成当前对话中待处理的任务，再分叉。".into());
            }
            // The store checks pending and dispatched actions against the
            // actual paired reply inside the branch transaction.
            db.branch_message(target.thread, target.line, edit)
        });
        let id = match created {
            Ok(id) => id,
            Err(e) => {
                self.notice = e;
                cx.notify();
                return;
            }
        };
        self.notice.clear();
        self.delivery_editor.cancel();
        self.choose_stashed(&id.to_string(), w, cx);
        self.refresh(cx);
        if self.local.as_ref().is_some_and(|db| db.selected == id) {
            // The matching question can now be an unsent draft, which
            // history search intentionally does not index.
            if !self.rows.iter().any(|row| row.id == id)
                && !self.search.read(cx).is_composing()
                && !self.history_query(cx).is_empty()
            {
                self.search.update(cx, |s, cx| s.set_value("", w, cx));
                self.refresh(cx);
            }
            self.reveal_history_selection();
            if edit && target.review_scope && self.notice.is_empty() {
                self.notice = "已将问题放入新分支的草稿。请重新核对附件和操作范围。".into();
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use crate::Store;
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    fn turn(db: &mut Store, question: &str, answer: &str) {
        let ticket = db.begin(question, false).unwrap().ticket;
        db.delta(ticket, answer);
        db.finish(ticket, Ok(())).unwrap();
    }

    #[gpui_kit::test]
    fn history_actions_open_an_independent_branch_and_keep_the_original_draft(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            let source = app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                turn(db, "报价", "100");
                turn(db, "折后呢？", "90");
                let source = db.selected;
                s.refresh(cx);
                s.sync_list(true, cx);
                s.set_input("原对话未发送的草稿".into(), w, cx);
                s.search.update(cx, |i, cx| i.set_value("折后呢", w, cx));
                s.refresh(cx);
                source
            });
            for (id, index, retained, draft) in [
                ("message-edit", 2usize, 2, "折后呢？"),
                ("message-reanswer", 3, 2, "折后呢？"),
                ("message-fork", 3, 4, ""),
            ] {
                w.render_frame(cx);
                w.render_frame(cx);
                w.click((id, index), cx);
                app.update(cx, |s, cx| {
                    let db = s.local.as_ref().unwrap();
                    assert_ne!(db.selected, source, "{}", s.notice);
                    assert_eq!(db.lines.len(), retained);
                    assert_eq!(s.input.read(cx).value().as_str(), draft);
                    assert!(!db.busy());
                    assert!(s.rows.iter().any(|row| row.id == db.selected));
                    s.choose(&source.to_string(), w, cx);
                    let db = s.local.as_ref().unwrap();
                    assert_eq!(db.lines.len(), 4);
                    assert_eq!(db.lines[3].body, "90");
                    assert_eq!(s.input.read(cx).value().as_str(), "原对话未发送的草稿");
                });
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn stale_action_cannot_replace_another_threads_draft_or_a_changed_turn(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                turn(db, "问题 A", "回答 A");
                let stale = s.message_target(1).unwrap();
                let db = s.local.as_mut().unwrap();
                db.select(0).unwrap();
                turn(db, "问题 B", "回答 B");
                let selected = db.selected;
                s.set_input("保留 B".into(), w, cx);
                s.branch_from_message(stale, true, w, cx);
                let changed = s.message_target(1).unwrap();
                s.local.as_mut().unwrap().lines[1].body.push('！');
                s.branch_from_message(changed, false, w, cx);
                let db = s.local.as_ref().unwrap();
                assert_eq!(db.selected, selected);
                assert_eq!(db.list("", false).unwrap().len(), 2);
                assert_eq!(s.input.read(cx).value().as_str(), "保留 B");
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn editing_the_question_cannot_replay_an_interrupted_browser_action(cx: &mut TestAppContext) {
        use crate::store::{diagnostics::Outcome, taints::TaintSet};
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let ticket = db
                    .begin_web_with_taint("点击一次提交", TaintSet::public(), true)
                    .unwrap()
                    .ticket;
                let op = db.start_operation(ticket, "click").unwrap();
                db.mark_operation_dispatched_by_id(op, "click", true)
                    .unwrap();
                db.finish_operation(ticket, "click", Outcome::Unknown)
                    .unwrap();
                let thread = db.selected;
                db.stop_thread(thread).unwrap();
                db.select(thread).unwrap();
                s.set_input("先查询回执".into(), w, cx);
                let question = s.message_target(0).unwrap();
                s.branch_from_message(question, true, w, cx);
                let db = s.local.as_ref().unwrap();
                assert_eq!(db.selected, thread);
                assert_eq!(db.list("", false).unwrap().len(), 1);
                assert_eq!(s.input.read(cx).value().as_str(), "先查询回执");
                assert!(!s.notice.is_empty());
                assert!(!db.busy());
            });
        })
        .unwrap();
    }
}
