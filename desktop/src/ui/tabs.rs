use super::*;

impl Workspace {
    fn pair_tab(&mut self, cx: &mut Context<Self>) {
        let saved = match self
            .local
            .as_ref()
            .map(|db| db.get("paired_extension"))
            .transpose()
        {
            Ok(value) => value.flatten().filter(|s| !s.is_empty()),
            Err(_) => {
                self.tabs.notice = "无法读取现有扩展绑定，请稍后重试。";
                cx.notify();
                return;
            }
        };
        let pinned = self
            .host
            .server
            .as_ref()
            .and_then(|s| s.extension_id())
            .or(saved.as_deref());
        match self.tabs.start(pinned) {
            Err(note) => self.tabs.notice = note,
            Ok((owner, updates)) => {
                self.copy_tab_invitation(cx);
                cx.spawn(async move |this, cx| {
                    while let Ok(update) = updates.recv().await {
                        if this
                            .update(cx, |s, cx| {
                                s.tabs.apply(owner, update);
                                cx.notify()
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    let _ = this.update(cx, |s, cx| {
                        if s.tabs.owner() == Some(owner) {
                            s.tabs.clear();
                            cx.notify()
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify()
    }

    fn copy_tab_invitation(&mut self, cx: &mut Context<Self>) {
        if let Some(code) = self.tabs.code() {
            self.tabs.notice = if clipboard::copy_text(code, cx) {
                "单页连接码已复制。请在 90 秒内粘贴到侧栏的「仅连接当前页」。"
            } else {
                "无法确认单页连接码已写入剪贴板。请先不要粘贴，稍后点「重新复制」。"
            };
        }
    }

    pub(super) fn tabs_card(&self, cx: &Context<Self>) -> Div {
        let tabs = &self.tabs;
        let mut card = v_flex()
            .w_full()
            .gap_2()
            .p_3()
            .rounded(px(14.))
            .border_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(badge("link", 0x5c57c9, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(15.))
                                    .child("仅分享当前标签页"),
                            )
                            .child(muted(
                                "只接收你在扩展侧栏选择的页面，内容不保存、不发给模型。",
                                cx,
                            )),
                    )
                    .when(tabs.owner().is_none(), |r| {
                        r.child(
                            Button::new("tab-pair")
                                .small()
                                .label("复制单页连接码")
                                .on_click(cx.listener(|s, _, _, cx| s.pair_tab(cx))),
                        )
                    }),
            );
        if let Some(owner) = tabs.owner() {
            card = card.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .when(tabs.code().is_some(), |row| {
                        row.child(
                            Button::new("tab-copy")
                                .small()
                                .primary()
                                .label("重新复制")
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if s.tabs.owner() == Some(owner) {
                                        s.copy_tab_invitation(cx);
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new("tab-cancel")
                            .small()
                            .ghost()
                            .label("断开并清除")
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if s.tabs.owner() == Some(owner) {
                                    s.tabs.clear();
                                    cx.notify()
                                }
                            })),
                    ),
            );
            if let Some(page) = tabs.page() {
                card = card
                    .child(muted(page.origin().to_owned(), cx))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(page.title().to_owned()),
                    )
                    .child(
                        div()
                            .id("selected-text")
                            .max_h(px(165.))
                            .overflow_y_scroll()
                            .p_3()
                            .rounded(px(10.))
                            .bg(cx.theme().muted)
                            .child(page.text().to_owned()),
                    )
                    .when(page.truncated(), |v| {
                        v.child(muted("正文较长，仅显示已分享的部分。", cx))
                    });
                for (index, label) in page.links().iter().enumerate() {
                    card = card.child(
                        h_flex()
                            .gap_2()
                            .child(div().min_w_0().flex_1().child(label.clone()))
                            .child(
                                Button::new(("selected-link", index))
                                    .small()
                                    .label("请求打开")
                                    .disabled(tabs.requested)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.tabs.request(owner, index);
                                        cx.notify()
                                    })),
                            ),
                    );
                }
            }
        }
        card.when(!tabs.notice.is_empty(), |v| v.child(muted(tabs.notice, cx)))
    }
}
