//! A scoped confirmation keeps a different conversation selected in the other
//! window (or a newer removal of the same conversation) out of the action.
use super::*;
use crate::store::host_threads::Recycled;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(crate) struct Trash {
    entries: Vec<Recycled>,
    confirming: Option<Recycled>,
    pub(crate) undo: Option<Recycled>,
}

impl Workspace {
    pub(super) fn open_recycle(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.panel == Panel::Trash {
            self.page(Page::Chat, w, cx);
            return;
        }
        if let Err(e) = self.stash(cx) {
            self.notice = e;
            cx.notify();
            return;
        }
        self.page(Page::Chat, w, cx);
        self.panel = Panel::Trash;
        self.trash = Trash::default();
        self.refresh_recycle();
        w.focus(&self.focus_handle, cx);
        cx.notify();
    }

    // Called only on navigation or a desktop/extension mutation, never in render.
    pub(crate) fn refresh_recycle(&mut self) {
        let Some(db) = &self.local else { return };
        match self.panel {
            Panel::UndoTrash => {
                if let Some(entry) = &self.trash.undo
                    && let Ok(rows) = db.recycled(Some(entry.id))
                    && rows.first() != Some(entry)
                {
                    self.trash.undo = None;
                    self.panel = Panel::None;
                    self.notice = "回收站已在其他窗口更新。".into();
                }
            }
            Panel::Trash => match db.recycled(None) {
                Ok(rows) => {
                    if self
                        .trash
                        .confirming
                        .as_ref()
                        .is_some_and(|item| !rows.contains(item))
                    {
                        self.trash.confirming = None;
                        self.notice = "回收站已变动，已取消永久删除。".into();
                    }
                    self.trash.entries = rows;
                }
                Err(e) => self.notice = e,
            },
            _ => {}
        }
    }

    pub(super) fn apply_recycle(
        &mut self,
        entry: &Recycled,
        hard: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let valid = match self.panel {
            Panel::UndoTrash => !hard && self.trash.undo.as_ref() == Some(entry),
            Panel::Trash => {
                self.trash.entries.contains(entry)
                    && (!hard || self.trash.confirming.as_ref() == Some(entry))
            }
            _ => false,
        };
        if !valid {
            return;
        }
        let result = (|| -> Result<()> {
            // Restore opens the original conversation. Stash the current one first.
            if !hard {
                self.stash(cx)?;
            }
            self.host.ensure_desktop_removable(&entry.public)?;
            let db = self.local.as_ref().ok_or("工作区已关闭")?;
            let children = db.removal_children(entry.id, hard)?;
            db.change_recycled(entry, hard)?;
            for ticket in db.take_retired_repair_tickets() {
                self.host.op_ledger.clear_ticket(ticket);
            }
            if hard {
                self.host.forget_thread(&entry.public);
            }
            let mode = if hard { "hard" } else { "restore" };
            self.host.workers_changed(db, children, mode);
            self.host.list_changed(db, entry.public.clone(), mode);
            self.trash.confirming = None;
            self.trash.undo = None;
            if hard {
                self.forget_editor_drafts(&entry.public, entry.id);
                self.notice = "已永久删除这段对话。".into();
                self.refresh_recycle();
                self.refresh(cx);
            } else {
                self.archived = false;
                self.search.update(cx, |q, cx| q.set_value("", w, cx));
                self.refresh(cx);
                self.notice = "已恢复对话。".into();
                self.choose_stashed(&entry.id.to_string(), w, cx);
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.trash.confirming = None;
            self.notice = e;
            self.refresh_recycle();
        }
        cx.notify();
    }

    pub(super) fn recycle_view(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let rows = &self.trash.entries;
        v_flex()
            .flex_1()
            .min_h_0()
            .px_5()
            .gap_2()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(muted("恢复后回到最近对话，原有消息和草稿会保留。", cx).flex_1())
                    .child(
                        Button::new("leave-trash")
                            .small()
                            .label("返回")
                            .on_click(cx.listener(|s, _, w, cx| s.page(Page::Chat, w, cx))),
                    ),
            )
            .when(rows.is_empty(), |v| {
                v.child(muted("回收站为空", cx).mt_5().mx_auto())
            })
            .child(
                v_flex()
                    .id("recycle-list")
                    .overflow_y_scroll()
                    .min_h_0()
                    .pb_5()
                    .children(rows.iter().map(|entry| self.recycle_row(entry, cx))),
            )
    }

    fn recycle_row(&self, entry: &Recycled, cx: &Context<Self>) -> impl IntoElement + use<> {
        let date = chrono::DateTime::from_timestamp_millis(entry.stamp)
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        let detail = format!(
            "{date} 删除 · {} 条消息{}{}{}",
            entry.messages,
            if entry.acp_turns > 0 {
                format!(" · {} 轮 ACP", entry.acp_turns)
            } else {
                String::new()
            },
            if entry.workers > 0 {
                format!(" · {} 个子任务", entry.workers)
            } else {
                String::new()
            },
            if entry.draft { " · 有草稿" } else { "" }
        );
        let key = entry.id as usize;
        let restore = entry.clone();
        let purge = entry.clone();
        let confirming = self.trash.confirming.as_ref() == Some(entry);
        v_flex()
            .flex_none()
            .py_3()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(145.))
                            .child(div().truncate().child(entry.title.clone()))
                            .child(muted(detail, cx))
                            .child(muted(format!("#{}", entry.public), cx).truncate()),
                    )
                    .when(!confirming, |row| {
                        row.child(
                            Button::new(("restore-trash", key))
                                .small()
                                .label("恢复")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.apply_recycle(&restore, false, w, cx)
                                })),
                        )
                        .child(
                            Button::new(("purge-trash", key))
                                .small()
                                .ghost()
                                .label("永久删除")
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.trash.confirming = Some(purge.clone());
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(confirming, |v| {
                let confirmed = entry.clone();
                v.child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            muted("永久删除这段对话、草稿和关联子任务？删除后无法恢复。", cx)
                                .flex_1(),
                        )
                        .child(Button::new("cancel-purge").small().label("取消").on_click(
                            cx.listener(|s, _, _, cx| {
                                s.trash.confirming = None;
                                cx.notify();
                            }),
                        ))
                        .child(
                            Button::new("confirm-purge")
                                .small()
                                .danger()
                                .label("确认永久删除")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.apply_recycle(&confirmed, true, w, cx)
                                })),
                        ),
                )
            })
    }
}
