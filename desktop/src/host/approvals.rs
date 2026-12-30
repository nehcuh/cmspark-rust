//! The two windows own different editors. Only the matching editor may make
//! a decision. Other pending requests are links, never fallback decisions.
use super::*;
use browser::{PendingConfirmationView, protocol_v2::ActionClass};

#[cfg(test)]
mod tests;

pub(crate) struct ConfirmationInbox {
    pub current: Option<PendingConfirmationView>,
    pub others: Vec<PendingConfirmationView>,
}

impl PendingConfirmationView {
    pub(crate) fn effect(&self) -> &'static str {
        if self.requires_takeover {
            return "敏感操作，需你在网页上完成";
        }
        if self.requires_image_review {
            return "发送截图前请在 Chrome 确认中心核对原图";
        }
        match self.tool_name {
            "list_tabs" if self.current_only => "仅核对 Chrome 当前窗口的活动网页",
            "list_tabs" => "向模型提供标签页标题和网站",
            "get_page_text" => "向模型发送网页正文",
            "get_interactive_snapshot" | "get_visible_page_structure" | "get_element_info" => {
                "向模型发送页面结构和控件信息"
            }
            "close_tab" => "关闭标签，未保存的内容可能丢失",
            "create_tab" => "打开新标签并访问目标网站",
            "screenshot" => "截取当前可见网页，发送前还需看图确认",
            "analyze_image" => "截取页面中的指定图片，发送前还需看图确认",
            "browser_download" => "获取下载内容，保存到本机还需确认",
            "downloads_find" => "检查本次指定的下载文件是否存在",
            "thread_recall" => "向模型发送本对话摘录",
            "browser_sources" => "向模型提供本对话的网页来源或摘录",
            "search_threads" => "向模型提供其他对话的检索摘要",
            "use_skill" => "向模型提供技能说明",
            "skill_install" => "保存技能模板，不自动启用",
            "record_experience" => "将经验写入本机知识库",
            "search_knowledge" => "向模型提供知识库检索结果",
            "draft_create" => "新建本对话的材料草稿",
            "draft_update" => "更改或删除草稿中的指定内容",
            "draft_read" | "draft_render" => "向模型提供材料草稿内容",
            "code_review_create" => "登记本次代码评审范围",
            "code_review_assess" => "保存模型评语，仍需人工核对",
            "code_review_read" | "code_review_render" => "向模型提供评审材料",
            "ask_user" => "允许表示答复肯定，可能记入任务板",
            "board_claim_intent" | "spawn_worker" => "发送任务说明，立即启动这项分工",
            "board_heartbeat_intent" => "延长当前步骤的执行时间",
            "spawn_expert_team" => "把任务说明交给多名助手并开始执行",
            "propose_expert_team" | "fleet_suggest_propose" => "生成分工建议，暂不启动任务",
            "worker_cancel" => "中断指定子任务",
            "worker_release" => "从工作列表移除子任务，保留对话记录",
            "collect_handback" => "将本次收取的报告内容交给当前模型",
            "cooperation_plan" => "核对分工或材料，暂不启动任务",
            "cooperation_review" => "保存模型对这版报告的复核意见",
            "board_complete" => "结束本次任务并关闭任务板",
            "list_tab_locks" => "向模型提供当前连接的标签占用情况",
            "board_read" | "list_workers" | "wait_workers" | "get_worker_status"
            | "cooperation_status" => "向模型提供任务信息和进度",
            "dblclick" | "drag_and_drop" => "操作网页控件，可能修改数据",
            "hover" => "移动到网页控件，可能触发页面响应",
            _ => match self.action_class {
                ActionClass::InputEdit => "填写或选择内容，网页可能立即保存",
                ActionClass::SubmitOrCommit => "操作可能提交表单或修改数据",
                ActionClass::NavigationNewUrl | ActionClass::SameOriginLinkFollow => "访问目标网页",
                ActionClass::ScrollAndRead => "浏览网页并向模型返回结果",
                ActionClass::ExternalProtocolOrDownload => "打开外部内容或下载文件",
                ActionClass::UnclassifiedDenyAutoCruise => "仅执行下方这一次请求",
            },
        }
    }
}

impl Workspace {
    pub(crate) fn desktop_confirmation_thread(&self) -> Option<&str> {
        if self.page != Page::Chat || self.archived || self.disconnected || self.studio.quitting {
            return None;
        }
        self.local.as_ref()?.selected_public_id_cached()
    }

    // Rendering and stopping must stay nonblocking during SQLite contention.
    pub(crate) fn confirmation_inbox(&self, active: Option<&str>) -> Option<ConfirmationInbox> {
        let mut others = self.host.pending_confirmations(None);
        if others.is_empty() {
            return None;
        }
        let current = others
            .iter()
            .position(|item| active == Some(item.thread.as_str()))
            .map(|index| others.remove(index));
        Some(ConfirmationInbox { current, others })
    }

    pub(crate) fn confirmation_title(&self, thread: &str) -> String {
        let row = self.rows.iter().find(|r| r.public_id == thread);
        let live = self
            .host
            .live
            .values()
            .find(|run| run.turn.thread == thread);
        let title = row
            .map(|r| r.title.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                live.and_then(|run| run.approval_title.as_deref())
                    .map(str::trim)
            })
            .filter(|s| !s.is_empty())
            .unwrap_or("原对话");
        let short = title.split_whitespace().collect::<Vec<_>>().join(" ");
        // # searches by prefix. Keep the shortest unambiguous searchable ID,
        // including runs hidden by the current sidebar filter.
        let mut length = 6;
        for other in self.host.live.values().map(|r| r.turn.thread.as_str()) {
            if other != thread {
                let shared = thread
                    .bytes()
                    .zip(other.bytes())
                    .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
                    .count();
                length = length.max(shared + 1);
            }
        }
        let mut code = thread.chars().take(length.min(12)).collect::<String>();
        if length > 12
            && let Some(number) = live.map(|run| run.turn.row).or_else(|| row.map(|r| r.id))
        {
            code = format!(
                "{} · 第{number}号",
                thread.chars().take(6).collect::<String>()
            );
        }
        let prefix: String = short
            .chars()
            .take(if length > 6 { 12 } else { 18 })
            .collect();
        format!(
            "#{code} · {prefix}{}",
            if prefix == short { "" } else { "…" }
        )
    }

    pub(crate) fn open_confirmation_origin(
        &mut self,
        confirmation_id: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self.try_open_confirmation_origin(confirmation_id, w, cx);
        if let Err(message) = result {
            self.notice = message;
        }
        cx.notify();
    }

    fn try_open_confirmation_origin(
        &mut self,
        confirmation_id: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let item = self
            .host
            .pending_confirmations(None)
            .into_iter()
            .find(|item| item.confirmation_id == confirmation_id)
            .ok_or("该请求已处理或已过期。")?;
        // This path saves the main draft with a nonblocking timeout instead
        // of calling stash(). Its value may still include uncommitted pinyin.
        if self.input.read(cx).is_composing() {
            return Err(crate::ime::FINISH.into());
        }
        // Trial consent is bound to the assistant editor. Leaving its page
        // invalidates the next step, even if the stop flag is left untouched.
        if self.page == Page::Library && self.delivery_editor.stop.is_some() {
            return Err("助手正在试跑。请在 Chrome 确认中心处理，或等试跑结束再切换。".into());
        }
        if self.studio.quitting
            || self.disconnected
            || self.linked()
            || self.unread_draft
            || self.studio.migration.busy()
            || self.studio.text_review.is_some()
            || !self.main_editors_idle(cx)
        {
            return Err("请先在主窗口完成当前编辑，再返回对话查看请求。".into());
        }
        // Settings opens a draft even when the user only visits the Chrome tab.
        // choose_stashed discards that draft, so check the hidden fields as well.
        if self.page == Page::Settings {
            if self.host.book.busy
                || self.host.research_prompt.is_some()
                || self.host.outbound.adding.is_some()
                || self.connection_state.request.is_some()
            {
                return Err("请先完成或取消当前设置操作，再查看请求。".into());
            }
            let same_credentials = match self.connection_state.provider {
                inference::Provider::Local => {
                    self.secret.as_str() == self.key.read(cx).value().as_ref()
                }
                _ => self.editing_active_approval(cx),
            };
            if !same_credentials
                || self.form_provider() != self.connection_state.provider
                || self.endpoint != self.base.read(cx).value().trim()
                || self.chosen != self.model.read(cx).value().trim()
            {
                return Err(
                    "模型设置有未保存的更改。请在「模型」中保存或放弃更改，再查看请求。".into(),
                );
            }
        }
        // The sidebar can be filtered or show archives. Resolve the complete
        // public identity on click, never an index, title or displayed suffix.
        let db = self.local.as_ref().ok_or("本机工作区不可用。")?;
        let row = db
            .with_nonblocking_busy_timeout_ref(|db| db.host_id(&item.thread, false))
            .map_err(|_| "暂时无法打开原对话。请重试或在 Chrome 确认中心核对请求，尚未批准。")?;
        if self.desktop_confirmation_thread() != Some(item.thread.as_str()) {
            // Following an approval must not cancel an assistant trial in another
            // editor. A busy database must not freeze the other window either.
            let draft = self.input.read(cx).value();
            db.with_nonblocking_busy_timeout_ref(|db| {
                db.save_editor_draft(&draft, &self.draft_taints, self.background_web_selected())
            })
            .map_err(|_| "当前草稿暂时无法保存，已保留在原对话。请稍后重试。")?;
            self.notice.clear();
            self.choose_stashed(&row.to_string(), w, cx);
            if self
                .local
                .as_ref()
                .and_then(|db| db.selected_public_id_cached())
                != Some(item.thread.as_str())
                || !self.notice.is_empty()
            {
                return Err(if self.notice.is_empty() {
                    "未能切换到原对话，尚未批准。".into()
                } else {
                    self.notice.clone()
                });
            }
        } else {
            self.close_panel();
            self.drawer = false;
        }
        self.archived = false;
        self.refresh_nonblocking(cx);
        self.notice.clear();
        Ok(())
    }

    pub(crate) fn open_selected_image_review(&mut self, id: &str, cx: &mut Context<Self>) {
        // Re-check the exact request after the click. Never fall back to the
        // first card in a different thread or resolve a guard on the desktop.
        let image = self.desktop_confirmation_thread().and_then(|thread| {
            self.host
                .pending_confirmations(Some(thread))
                .into_iter()
                .find(|item| {
                    item.confirmation_id == id
                        && item.requires_image_review
                        && !item.requires_takeover
                })
        });
        self.notice = match image {
            Some(item) => self
                .host
                .request_image_review(item.peer, id)
                .err()
                .unwrap_or_default(),
            None => "截图请求已处理、已过期或对话已变化，请重新核对。".into(),
        };
        cx.notify();
    }

    pub(crate) fn launch_with_handback(&mut self, id: &str, cx: &mut Context<Self>) {
        let matches = self.desktop_confirmation_thread().is_some_and(|thread| {
            self.host
                .pending_confirmations(Some(thread))
                .iter()
                .any(|item| {
                    item.confirmation_id == id
                        && item.can_combine_handback
                        && self.handback_available(thread, item.peer)
                })
        });
        if matches {
            self.resolve_desktop_decision(id, true, false, true, false, cx);
        } else {
            self.notice = "请求已失效，或材料、连接、接收模型已变化。未启动，请重新核对。".into();
            cx.notify();
        }
    }

    pub(crate) fn allow_selected_page_reads(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.desktop_confirmation_thread().is_some_and(|thread| {
            self.host
                .pending_confirmations(Some(thread))
                .iter()
                .any(|item| item.confirmation_id == id && item.can_allow_page_reads)
        }) {
            self.resolve_desktop_decision(id, true, false, false, true, cx);
        } else {
            self.notice = "本次读取请求已变化，请重新核对。".into();
            cx.notify();
        }
    }

    pub(crate) fn resolve_selected_confirmation(
        &mut self,
        id: &str,
        allow: bool,
        stop: bool,
        cx: &mut Context<Self>,
    ) {
        let matches = self.desktop_confirmation_thread().is_some_and(|thread| {
            self.host
                .pending_confirmations(Some(thread))
                .iter()
                .any(|item| item.confirmation_id == id)
        });
        if matches {
            self.resolve_desktop_confirmation_click(id, allow, stop, cx);
        } else {
            self.notice = "请求已处理、已过期或连接与对话已变化，请重新核对。".into();
            cx.notify();
        }
    }
}
