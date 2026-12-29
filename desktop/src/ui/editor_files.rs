//! The main composer owns an in-memory selection for each local row. A picker
//! or a delayed approval is valid only for the row and version it started on.
use super::*;
use crate::mini::chat::Files;
use crate::store::taints::{Receiver, TaintClass};
use gpui_kit::{PathPromptOptions, PromptButton, PromptLevel};
use uuid::Uuid;

pub(crate) struct Approval {
    row: i64,
    tail: Option<i64>,
    version: Uuid,
    text: String,
    model: String,
    endpoint: inference::Endpoint,
}

impl Workspace {
    pub(super) fn choose_main_files(&mut self, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        if self.studio.edits.picking.is_some()
            || self.sending()
            || self.archived
            || self.unread_draft
            || self.studio.quitting
            || self.studio.text_review.is_some()
        {
            return;
        }
        let (Ok(dir), Ok(limits)) = (db.directory(), db.upload_limits()) else {
            self.notice = "无法读取附件设置，请稍后再试。".into();
            cx.notify();
            return;
        };
        let dir = dir.to_owned();
        let row = db.selected;
        let original = self.studio.edits.files.get(&row).map(|f| f.selection);
        let token = Uuid::new_v4();
        self.studio.edits.picking = Some(token);
        let input = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(
                if original.is_some() {
                    "替换附件"
                } else {
                    "添加附件"
                }
                .into(),
            ),
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = match input.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => cx
                    .background_executor()
                    .spawn(async move {
                        crate::host::prepare_local_files(
                            &paths,
                            &dir,
                            limits,
                            &std::sync::atomic::AtomicBool::new(false),
                        )
                    })
                    .await
                    .map(Some),
                Ok(Ok(_)) => Ok(None),
                _ => Err("未能打开文件选择器。".to_owned()),
            };
            let _ = this.update(cx, |s, cx| {
                if s.studio.edits.picking != Some(token) {
                    return;
                }
                s.studio.edits.picking = None;
                cx.notify();
                let Some(db) = s.local.as_ref() else { return };
                if db.selected != row
                    || s.studio.quitting
                    || s.sending()
                    || s.archived
                    || s.studio.edits.files.get(&row).map(|f| f.selection) != original
                {
                    s.notice = "对话或附件已变化，请重新选择。".into();
                    return;
                }
                match result {
                    Ok(Some(batch)) => {
                        if let Err(e) = db.dismiss_files(row) {
                            s.notice = e;
                            return;
                        }
                        s.studio.edits.missing.remove(&row);
                        s.studio.edits.files.insert(row, batch);
                        s.notice.clear();
                    }
                    Ok(None) => {}
                    Err(e) => s.notice = e,
                }
            });
        })
        .detach();
    }

    pub(super) fn file_tray(&self, cx: &Context<Self>) -> Option<Div> {
        let row = self.local.as_ref()?.selected;
        if self.studio.edits.picking.is_some() {
            return Some(div().child("正在选择或读取附件…"));
        }
        if let Some(names) = self.studio.edits.missing.get(&row) {
            return Some(
                v_flex()
                    .gap_1()
                    .child(format!(
                        "请重新选择附件（{}），文件内容未保存。",
                        names.join("、")
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("reselect-main")
                                    .small()
                                    .label("重新选择")
                                    .on_click(cx.listener(|s, _, _, cx| s.choose_main_files(cx))),
                            )
                            .child(
                                Button::new("dismiss-main")
                                    .small()
                                    .ghost()
                                    .label("不再附上这些文件")
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if let Some(db) =
                                            s.local.as_ref().filter(|db| db.selected == row)
                                        {
                                            match db.dismiss_files(row) {
                                                Ok(()) => {
                                                    s.studio.edits.missing.remove(&row);
                                                    s.notice.clear();
                                                }
                                                Err(e) => s.notice = e,
                                            }
                                            cx.notify();
                                        }
                                    })),
                            ),
                    ),
            );
        }
        let files = self.studio.edits.files.get(&row)?;
        let version = files.selection;
        let mut tray = v_flex()
            .id("main-file-items")
            .max_h(px(108.))
            .overflow_y_scroll();
        for (index, name) in files.names.iter().enumerate() {
            let label = format!("移除 {name}");
            tray = tray.child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .child(icon("paperclip").size(px(15.)))
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .child(
                        Button::new(("file-remove", index))
                            .small()
                            .ghost()
                            .icon(icon("x"))
                            .tooltip(label.clone())
                            .accessibility_label(label)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if !s.local.as_ref().is_some_and(|db| db.selected == row) {
                                    return;
                                }
                                let mut batch = s.studio.edits.files.remove(&row);
                                if Files::remove(&mut batch, version, index) {
                                    s.notice.clear();
                                }
                                if let Some(batch) = batch {
                                    s.studio.edits.files.insert(row, batch);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        Some(
            v_flex()
                .text_size(px(13.))
                .gap_1()
                .child(tray)
                .child(muted("附件仅用于本轮对话，不会自动联网。", cx)),
        )
    }

    pub(crate) fn send_main_files(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
        approved: Option<Approval>,
    ) -> Result<()> {
        if self.studio.quitting
            || self.studio.migration.busy()
            || self.studio.edits.picking.is_some()
            || self.page != Page::Chat
            || self.archived
            || self.unread_draft
            || self.sending()
            || self.input.read(cx).is_composing()
            || !self.panel_owns_input()
            || self.linked()
        {
            return Err("窗口状态已变化，请重新核对草稿。".into());
        }
        if self.check_desktop_input()?.is_some() {
            return Err("此对话已关联其他资料。请在新对话中发送本轮附件。".into());
        }
        let endpoint = self.active_endpoint()?;
        let db = self.local.as_mut().ok_or("工作区已关闭。")?;
        let row = db.selected;
        let tail = db.lines.last().map(|l| l.id);
        let files = self
            .studio
            .edits
            .files
            .get(&row)
            .ok_or("请重新选择附件。")?;
        let text = self.input.read(cx).value().to_string();
        files.validate_for(db, &endpoint)?;
        let mut taints = self.draft_taints.clone();
        taints.union_with(&db.draft_taints()?);
        taints.insert(TaintClass::PrivateLocal);
        let visual = !files.pictures.is_empty();
        if visual {
            taints.insert(TaintClass::VisualFrames);
        }
        let receiver = Receiver::from_endpoint(&endpoint, &self.chosen);
        let display_len = format!("{}\n📎 {}", text, files.names.join(", ")).len();
        let prospective = db.preview_submit_taints(row, true, false, display_len, &taints, true)?;
        db.check_receiver_disclosure(&receiver, &prospective, visual)?;
        if let Some(a) = approved {
            if a.version != files.selection
                || a.text != text
                || a.row != row
                || a.tail != tail
                || a.model != self.chosen
                || !a.endpoint.same_connection(&endpoint)
            {
                return Err("附件、对话或接收方已变化，请重新核对。".into());
            }
        } else if endpoint.provider() != inference::Provider::Local {
            let id = Uuid::new_v4();
            let detail = format!(
                "{} · {}\n{}\n\n会发送问题、对话历史和这些附件的内容。",
                self.chosen,
                endpoint.base(),
                files.names.join("、")
            );
            let approval = Approval {
                row,
                tail,
                version: files.selection,
                text,
                endpoint,
                model: self.chosen.clone(),
            };
            self.studio.text_review = Some(id);
            let answer = w.prompt(
                PromptLevel::Warning,
                "将本轮附件发送给远程模型？",
                Some(&detail),
                &[PromptButton::cancel("取消"), PromptButton::new("发送附件")],
                cx,
            );
            let when = std::time::Instant::now();
            cx.spawn_in(w, async move |this, cx| {
                let yes = answer.await == Ok(1);
                let _ = crate::update_origin(&this, cx, |s, w, cx| {
                    if s.studio.text_review != Some(id) {
                        return;
                    }
                    s.studio.text_review = None;
                    if yes && when.elapsed().as_secs() >= 60 {
                        s.notice = "确认已过期，请重新核对。".into();
                    } else if yes && let Err(e) = s.send_main_files(w, cx, Some(approval)) {
                        s.notice = e;
                    }
                    cx.notify();
                });
            })
            .detach();
            return Ok(());
        }
        let grouping = db.selected == 0 && db.draft_project.is_some();
        let req = db.begin_main_files(&text, files, taints)?;
        if grouping {
            self.host.quick_projects_changed(db);
        }
        let pictures = self.studio.edits.files.remove(&row).unwrap().pictures;
        self.clear_page_review();
        self.dispatch_desktop_turn(
            req,
            endpoint,
            Prepared::Text,
            false,
            false,
            pictures,
            crate::host::research::ResearchSurface::Main,
            store::diagnostics::RoutingReason::TextOnlySelected,
        );
        self.set_input(String::new(), w, cx);
        self.sync_list(false, cx);
        self.list.update(cx, |l, cx| l.scroll_to_end(cx));
        self.search.update(cx, |s, cx| s.set_value("", w, cx));
        self.refresh(cx);
        self.reveal_history_selection();
        self.update_menu();
        Ok(())
    }

    pub(super) fn editor_quit_view(&self, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let cancel = Button::new("editor-return")
            .label("返回处理")
            .on_click(cx.listener(|s, _, _, cx| {
                s.studio.edits.quit_prompt = false;
                cx.notify();
            }));
        let finish = |save| {
            cx.listener(move |s: &mut Workspace, _: &gpui_kit::ClickEvent, _, cx| {
                s.studio.edits.quit_prompt = false;
                s.studio.edits.quit_save = Some(save);
                let ready = s.try_close(cx);
                s.studio.edits.quit_save = None;
                if ready {
                    cx.quit();
                } else {
                    cx.notify();
                }
            })
        };
        v_flex()
            .size_full()
            .bg(t.background)
            .text_color(t.foreground)
            .p_5()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("退出前，怎样处理未发送的草稿？"),
            )
            .child("可以保留所有 Mini 对话的文字和两端的附件文件名。")
            .child("附件内容和路径不保存，重开后需要重新选择。主窗口文字照常保存。")
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_center()
                    .gap_2()
                    .child(cancel)
                    .child(
                        Button::new("editor-discard")
                            .ghost()
                            .label("丢弃 Mini 草稿和待发附件并退出")
                            .on_click(finish(false)),
                    )
                    .child(
                        Button::new("editor-save")
                            .primary()
                            .label("保留并退出")
                            .on_click(finish(true)),
                    ),
            )
    }
}
