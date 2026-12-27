//! One-shot prompts insert text. A scene or expert is scoped to this chat.
use super::*;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Assistants,
    Prompts,
    Scenes,
    Experts,
}
impl Workspace {
    fn select_template(
        &mut self,
        selection: Option<&Value>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut attempt = || -> Result<()> {
            if self.archived
                || self.studio.quitting
                || !self.panel_owns_input()
                || self.studio.runtime.busy(store::jobs::Service::Tools)
            {
                return Err("请先回到可编辑的对话，等当前操作结束后再切换。".into());
            }
            let db = self.local.as_mut().ok_or("本机工作区尚未就绪")?;
            if db.selected != 0 && !self.host.template_idle(&db.public_id(db.selected)?) {
                return Err("本对话还有任务或待确认的操作。".into());
            }
            db.choose_pack(selection)?;
            if db.selected != 0 {
                self.host.updated(db, db.selected);
            }
            Ok(())
        };
        match attempt() {
            Ok(()) => self.page(Page::Chat, w, cx),
            Err(e) => {
                self.notice = e;
                cx.notify();
            }
        }
    }

    pub(super) fn template_badge(&self, narrow: bool, cx: &Context<Self>) -> Div {
        // Nonblocking SQLite read (`R10-P1-04`) so GPUI header repaints never stall for
        // rusqlite's 5s busy timeout while another connection holds BEGIN EXCLUSIVE.
        let Some((id, name)) = self.local.as_ref().and_then(|db| {
            db.with_nonblocking_busy_timeout_ref(|db| db.current_pack().ok().flatten())
        }) else {
            return div();
        };
        let tab = if self
            .local
            .as_ref()
            .and_then(|db| db.with_nonblocking_busy_timeout_ref(|db| db.pack(&id).ok()))
            .is_some_and(|p| p["kind"] == "expert")
        {
            Tab::Experts
        } else {
            Tab::Scenes
        };
        let t = cx.theme();
        div().child(
            h_flex()
                .id("chat-template")
                .test_support()
                .gap_1p5()
                .cursor_pointer()
                .rounded(px(9.))
                .px_2()
                .py_1()
                .bg(t.accent)
                .text_color(t.primary)
                .hover(|s| s.bg(t.muted))
                .child(icon("layers").size(px(14.)))
                .child(
                    div()
                        .max_w(px(if narrow { 69. } else { 148. }))
                        .truncate()
                        .text_size(px(13.))
                        .child(name),
                )
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.library_tab = tab;
                    s.page(Page::Library, w, cx)
                })),
        )
    }

    pub(super) fn template_view(&self, area: Div, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let Some(db) = &self.local else {
            return area;
        };
        let mut tabs = h_flex().gap_1().p_1().rounded(px(13.)).bg(t.muted);
        for (tab, id, text) in [
            (Tab::Assistants, "tab-assistants", "助手"),
            (Tab::Prompts, "tab-prompts", "常用指令"),
            (Tab::Scenes, "tab-scenes", "场景"),
            (Tab::Experts, "tab-experts", "专家"),
        ] {
            let active = self.library_tab == tab;
            tabs = tabs.child(
                h_flex()
                    .id(id)
                    .test_support()
                    .flex_1()
                    .justify_center()
                    .rounded(px(10.))
                    .h(px(34.))
                    .cursor_pointer()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .when_else(
                        active,
                        |e| e.bg(t.background).shadow_sm().text_color(t.primary),
                        |e| {
                            e.text_color(t.muted_foreground)
                                .hover(|s| s.text_color(t.foreground))
                        },
                    )
                    .child(text)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.library_tab == tab {
                            return;
                        }
                        s.delivery_editor.cancel();
                        s.library_tab = tab;
                        s.notice.clear();
                        cx.notify();
                    })),
            );
        }
        let mut view = area.child(tabs);
        if self.library_tab == Tab::Assistants {
            return self.assistants_view(view, cx);
        }
        let active = match db.current_pack() {
            Ok(v) => v,
            Err(_) => return view.child(muted("无法读取对话模板，请重新打开本机工作区。", cx)),
        };
        if let Some((_, name)) = &active {
            view = view.child(
                h_flex()
                    .rounded(px(12.))
                    .px_3()
                    .py_2()
                    .gap_2()
                    .bg(t.accent)
                    .text_color(t.primary)
                    .child(icon("layers").size(px(16.)))
                    .child(
                        div()
                            .text_size(px(14.))
                            .flex_1()
                            .truncate()
                            .child(format!("使用中 · {name}")),
                    )
                    .child(
                        Button::new("template-clear")
                            .ghost()
                            .small()
                            .label("退出模板")
                            .on_click(cx.listener(|s, _, w, cx| s.select_template(None, w, cx))),
                    ),
            );
        }
        if self.library_tab == Tab::Prompts {
            return self.prompt_view(view, cx);
        }
        let expert = self.library_tab == Tab::Experts;
        view = view.child(muted(
            if expert {
                "选择一位专家，让这段对话从相应的专业视角回答。"
            } else {
                "按任务选择工作方式。模板从下一条消息起生效，随时可以退出。"
            },
            cx,
        ));
        let mut items = match db.packs() {
            Ok(v) => v,
            Err(_) => return view.child(muted("暂时无法读取模板。", cx)),
        };
        items.retain(|p| (p["kind"] == "expert") == expert);
        items.sort_by_key(|p| {
            (
                !p["apply_blocked"].is_null() || p["disabled"] == true,
                p["origin"] != "user",
            )
        });
        for (idx, p) in items.into_iter().enumerate() {
            let name = p["name"].as_str().unwrap_or_default().to_owned();
            let summary = p["description"].as_str().unwrap_or_default().to_owned();
            let selected = active.as_ref().is_some_and(|(id, _)| p["id"] == *id);
            let (image, tint) = match p["id"].as_str().unwrap_or_default() {
                "expert-architect" => ("layers", 0x6750cc),
                "expert-qa" => ("list-checks", 0x168577),
                "expert-project-manager" | "meeting-minutes" => ("clipboard-list", 0x4f74c9),
                "expert-product-manager" => ("lightbulb", 0xb47429),
                "expert-developer" => ("cpu", 0x665ac9),
                "expert-ops" | "expert-sre" => ("globe", 0x317f93),
                _ if expert => ("lightbulb", 0x387a86),
                _ => ("panels-top-left", 0x6959c8),
            };
            let blocked = if p["disabled"] == true {
                Some("已停用")
            } else {
                p["apply_blocked"].as_str()
            };
            let mut copy = v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(15.))
                        .child(name),
                )
                .child(muted(summary, cx).line_height(px(21.)));
            if let Some(reason) = blocked {
                copy = copy.child(muted(reason.to_owned(), cx));
            }
            let mut row = h_flex()
                .gap_3()
                .p_3()
                .rounded(px(14.))
                .border_1()
                .border_color(if selected { t.ring } else { t.border })
                .child(badge(image, tint, cx))
                .child(copy);
            if blocked.is_none() {
                row = row.child(
                    Button::new(("template-choose", idx))
                        .small()
                        .ghost()
                        .label(if selected { "重新应用" } else { "选用" })
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.select_template(Some(&p), w, cx)),
                        ),
                );
            }
            view = view.child(row);
        }
        view
    }
}
