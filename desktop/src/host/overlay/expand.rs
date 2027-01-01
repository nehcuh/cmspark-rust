//! Explicit handoff. Move only the selected thread and reviewed draft.
//! Outstanding browser requests keep their original ticket and wire epoch.
use super::*;

impl Overlay {
    pub(super) fn expand_into_main(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).is_composing() {
            self.error = crate::ime::FINISH.into();
            cx.notify();
            return;
        }
        if !self.owns(cx)
            || self.waiting
            || self.input_busy()
            || self.projects.is_some()
            || self.models.is_some()
            || self.tools.is_some()
        {
            return;
        }
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        let main = owner.read(cx).studio.main_handle;
        let draft = self.input.read(cx).value().to_string();
        let result = main
            .update(cx, |_, window, cx| {
                owner.update(cx, |s, cx| s.take_compact_editor(self, &draft, window, cx))
            })
            .unwrap_or_else(|_| Err("主窗口不可用。".into()));
        match result {
            Ok(()) => w.remove_window(),
            Err(e) => {
                self.error = e;
                cx.notify();
            }
        }
    }
}

impl Workspace {
    fn take_compact_editor(
        &mut self,
        editor: &Overlay,
        draft: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if self.studio.quitting
            || self.studio.migration.busy()
            || self.studio.text_review.is_some()
            || self.archived
            || self.unread_draft
            || self.disconnected
            || self.panel != Panel::None
            || self.linked()
            || !self.can_leave_main_page(cx)
        {
            return Err("请先在主窗口完成当前操作，草稿仍在小窗。".into());
        }
        #[cfg(target_os = "macos")]
        if self.live_app().is_some() {
            return Err("应用操作需要保留当前确认窗口，请先完成或停止。".into());
        }
        let thread = editor.thread.as_str();
        // Save any unrelated editor before writing to another thread. Do not
        // stash again in choose_stashed, even when both windows show one row.
        self.stash(cx)?;
        let db = self.local.as_ref().ok_or("工作区已关闭。")?;
        let project = if editor.quick {
            let quick = &self.studio.quick;
            if quick.thread != thread || quick.token != Some(editor.token) {
                return Err("快速对话已切换。".into());
            }
            if quick.has_missing() {
                return Err("请重新选择附件，或明确选择不再附上这些文件。".into());
            }
            if self.studio.edits.picking.is_some() {
                return Err("草稿正在变化，请稍后再展开。".into());
            }
            if !thread.is_empty()
                && db.host_id(thread, false).is_ok_and(|id| {
                    self.studio.edits.files.contains_key(&id)
                        || self.studio.edits.missing.contains_key(&id)
                })
            {
                return Err("主窗口另有待发附件，已保留两份草稿。请先回主窗口处理。".into());
            }
            if !thread.is_empty() {
                if !quick.running(db) {
                    let tail = self.quick_tail(thread, cx).map_err(|reason| {
                        if reason == "主窗口有草稿" {
                            "两份草稿均已保留，请先处理主窗口的草稿。".to_owned()
                        } else {
                            reason
                        }
                    })?;
                    if Some(&tail) != quick.last_reply.as_ref() {
                        return Err("对话已更新，请重新打开后继续。".into());
                    }
                } else if db.last_message_id(db.host_id(thread, false)?)? != quick.last_reply {
                    return Err("当前回复已变化，请重新核对。".into());
                }
            }
            quick.project.as_ref().map(|p| (p.id.as_str(), p.revision))
        } else {
            if self.host.overlay.as_ref() != Some(&(editor.token, editor.thread.clone()))
                || !self.host.browser.in_overlay(thread)
                || self.host.parsing_for(thread)
                || db.ticket_for(db.host_id(thread, false)?).is_some()
            {
                return Err("请先完成侧栏的操作再展开。".into());
            }
            None
        };
        if thread.is_empty()
            && project.is_none()
            && draft.is_empty()
            && (!editor.quick || self.studio.quick.files.is_none())
        {
            // Opening the main window with no conversation should not create
            // a phantom history entry or clear its existing draft.
            self.studio.quick.release(editor.token);
            self.page(Page::Chat, window, cx);
            menu::raise(window, cx);
            return Ok(());
        }
        let quick_taints = editor.quick.then_some(&self.studio.quick.draft_taints);
        let row = db.expand_editor_draft(thread, project, draft, quick_taints)?;
        if project.is_some() {
            self.host.quick_projects_changed(db);
        }
        if !editor.quick {
            self.release_overlay(editor.token, cx);
        }
        if self.page != Page::Chat {
            self.page(Page::Chat, window, cx);
        }
        self.delivery_editor.cancel();
        self.notice.clear();
        self.choose_stashed(&row.to_string(), window, cx);
        if !self.local.as_ref().is_some_and(|db| db.selected == row) || self.unread_draft {
            return Err("主窗口没有打开该会话，请核对草稿。".into());
        }
        if let Some(web) = &editor.web
            && !self.sending()
        {
            self.host.web_draft = Some((self.id(), web.suggested));
        }
        if editor.quick {
            if let Some(files) = self.studio.quick.files.take() {
                self.studio.edits.files.insert(row, files);
                self.notice = "已转入草稿和附件，尚未发送。".into();
            }
            self.studio.quick.draft.clear();
            self.studio.quick.reset();
            self.studio.quick.release(editor.token);
        }
        self.search.update(cx, |i, cx| i.set_value("", window, cx));
        self.refresh(cx);
        self.list.update(cx, |list, cx| list.scroll_to_end(cx));
        menu::raise(window, cx);
        cx.notify();
        Ok(())
    }
}
