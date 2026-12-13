use super::*;

impl Workspace {
    fn pair_tab(&mut self, cx: &mut Context<Self>) {
        let id = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .unwrap_or_default();
        match self.tabs.start(id.trim()) {
            Err(note) => self.tabs.notice = note,
            Ok((owner, updates)) => {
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

    pub(super) fn tabs_card(&self, cx: &Context<Self>) -> Div {
        let tabs = &self.tabs;
        let mut card = v_flex()
            .w_full()
            .gap_3()
            .p_4()
            .rounded(px(16.))
            .border_1()
            .border_color(cx.theme().border)
            .child(
                h_flex().gap_3().child(badge("link", 0x5c57c9, cx)).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(16.))
                                .child("仅分享当前标签页"),
                        )
                        .child(muted(
                            "只接收你在扩展侧栏选择的页面，内容不保存、不发给模型。",
                            cx,
                        )),
                ),
            );
        if let (Some(owner), Some(id)) = (tabs.owner(), tabs.extension()) {
            card=card.child(h_flex().gap_2().flex_wrap()
                .child(muted(format!("本次扩展  {id}"),cx))
                .when(tabs.code().is_some(),|row|row.child(
                    Button::new("tab-copy").small().primary().label("复制连接码")
                        .on_click(cx.listener(move|s,_,_,cx|{
                            let tabs=&mut s.tabs;
                            if tabs.owner()==Some(owner) && let Some(code)=tabs.code(){
                                cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
                                tabs.notice="已复制，请粘贴到 Chrome 的 CMspark 侧栏。连接码只能用一次。";
                                cx.notify();
                            }
                        }))))
                .child(Button::new("tab-cancel").small().ghost().label("断开并清除")
                    .on_click(cx.listener(move|s,_,_,cx|{
                        if s.tabs.owner()==Some(owner){s.tabs.clear();cx.notify()}
                    }))));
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
        } else {
            card = card.child(
                h_flex()
                    .gap_3()
                    .child(muted("临时分享请在侧栏点「仅连接当前页」复制扩展 ID。连接整个工作区请点「配对」。", cx).flex_1())
                    .child(
                        Button::new("tab-pair")
                            .small()
                            .label("粘贴扩展 ID")
                            .on_click(cx.listener(|s, _, _, cx| s.pair_tab(cx))),
                    ),
            );
        }
        #[cfg(feature = "native-runtime")]
        if self.local.is_some() {
            card = v_flex()
                .gap_3()
                .child(
                    h_flex()
                        .gap_3()
                        .justify_between()
                        .child(muted(
                            if self.host.peers.is_empty() {
                                "连接 Chrome 扩展，使用本机工作区"
                            } else {
                                "Chrome 扩展已连接"
                            },
                            cx,
                        ))
                        .when(self.host.peers.is_empty(), |r| {
                            r.child(
                                Button::new("web-pair")
                                    .primary()
                                    .label("配对")
                                    .on_click(cx.listener(|s, _, _, cx| s.quick_pair(cx))),
                            )
                        }),
                )
                .child(card);
        }
        card.when(!tabs.notice.is_empty(), |v| v.child(muted(tabs.notice, cx)))
    }
}
