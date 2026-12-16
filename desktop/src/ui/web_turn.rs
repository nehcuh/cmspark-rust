use super::*;
use crate::host::{
    desktop_web::{
        Ready,
        market::{self, MarketSource},
    },
    handoff::Destination,
};

impl Workspace {
    pub(super) fn web_strip(&self, cx: &Context<Self>) -> Option<Div> {
        let live = self.web_active();
        if !live && !self.web_open() {
            return None;
        }
        let ready = self.web_ready();
        let title = if live {
            "网页任务进行中"
        } else {
            match ready {
                Ready::Model => "Chrome · 待选模型",
                Ready::Connect => "Chrome · 待连接",
                Ready::Remote | Ready::Enable => "Chrome · 待授权",
                Ready::Read => "Chrome · 只读",
                Ready::Browser => "Chrome · 本轮逐次确认",
            }
        };
        let action = if live {
            "确认中心"
        } else {
            match ready {
                Ready::Model => "选择模型",
                Ready::Connect | Ready::Remote => "扩展设置",
                Ready::Enable => "启用逐次确认",
                Ready::Read | Ready::Browser => "切换到 Chrome",
            }
        };
        let owner = self.id();
        let input = self.id();
        let draft = self.input.read(cx).value();
        let source = market::source(&draft);
        let needs_source = !live && source == MarketSource::Missing;
        let current = self.market_current(&draft);
        let model = self.chosen.clone();
        let receiver = self.active_endpoint().ok();
        let dedicated = draft.trim().starts_with("在任务窗口");
        let switch = !live
            && ready == Ready::Browser
            && crate::host::desktop_web::switch_window(&draft).is_some();
        let row = h_flex()
            .w_full()
            .gap_2()
            .flex_wrap()
            .child(icon("globe").size(px(15.)).text_color(cx.theme().primary))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().flex_1())
            .when(needs_source, |row| {
                let thread = self.id();
                let before = draft.clone();
                row.child(
                    Button::new("web-market-current")
                        .small()
                        .disabled(!ready.ready())
                        .label(if current {
                            "取消当前页"
                        } else {
                            "用当前页"
                        })
                        .tooltip("发送后须在 Chrome 确认读取。此处只选择来源。")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if !s.web_open()
                                || !s.web_ready().ready()
                                || s.id() != thread
                                || s.sending()
                                || s.page != Page::Chat
                                || s.unread_draft
                                || s.archived
                                || s.studio.quitting
                                || s.input.read(cx).value() != before
                            {
                                return;
                            }
                            s.toggle_market_current(&before);
                            s.notice.clear();
                            cx.notify();
                        })),
                )
            })
            .when(switch, |row| {
                row.child(
                    Button::new("web-task-window")
                        .small()
                        .ghost()
                        .label(if dedicated {
                            "改用普通标签"
                        } else {
                            "独立任务窗口"
                        })
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if !s.web_open() || s.sending() || s.web_ready() != Ready::Browser {
                                return;
                            }
                            let text = s.input.read(cx).value();
                            if text.trim().starts_with("在任务窗口") == dedicated
                                && let Some(next) = crate::host::desktop_web::switch_window(&text)
                            {
                                s.input.update(cx, |q, cx| {
                                    q.set_value(next, w, cx);
                                    q.focus(w, cx)
                                });
                                cx.notify();
                            }
                        })),
                )
            })
            .when(
                !live && !self.input.read(cx).value().trim().is_empty(),
                |r| {
                    r.child(
                        Button::new("web-text-only")
                            .small()
                            .ghost()
                            .label("仅发文字")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.web_open()
                                    && s.id() == input
                                    && !s.sending()
                                    && s.page == Page::Chat
                                    && s.input.read(cx).value() == draft
                                    && s.chosen == model
                                    && match (&receiver, s.active_endpoint()) {
                                        (Some(prev), Ok(next)) => prev.same_connection(&next),
                                        (None, Err(_)) => true,
                                        _ => false,
                                    }
                                {
                                    s.submit_reviewed(false, w, cx, None, Delivery::Text);
                                }
                            })),
                    )
                },
            )
            .child(
                Button::new("web-action")
                    .small()
                    .label(action)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if owner != s.id() || live != s.web_active() {
                            return;
                        }
                        if live {
                            s.host.request_view(Destination::Confirm);
                        } else if s.web_open() && ready == s.web_ready() {
                            match ready {
                                Ready::Model => s.open_model_picker(w, cx),
                                Ready::Enable => {
                                    s.toggle_host_tools();
                                    s.broadcast_cruise();
                                    s.notice = s.host.status.clone();
                                }
                                Ready::Remote | Ready::Connect => {
                                    s.page(Page::Settings, w, cx);
                                    s.host.pair_settings = true;
                                }
                                Ready::Browser | Ready::Read => {
                                    s.host.request_view(Destination::Browser)
                                }
                            }
                        }
                        cx.notify();
                    })),
            );
        let hint = if live {
            "请在 Chrome 确认中心核对操作。停止后，已执行的操作不会撤回。"
        } else if !ready.ready() {
            ready.hint()
        } else if ready == Ready::Read
            && matches!(source, MarketSource::Address | MarketSource::InvalidAddress)
        {
            "远程模型仅读取已打开的网页。请在 Chrome 打开行情页，删去网址指令后选择「用当前页」。"
        } else if source == MarketSource::InvalidAddress {
            "请用「读取 https://域名/路径，」指定公开行情页，或删去网址指令后选择「用当前页」。"
        } else if current || source == MarketSource::Current {
            match ready {
                Ready::Read => {
                    "请保持行情页为 Chrome 当前页，在确认中心核对站点。确认后正文会发给远程模型。"
                }
                _ => {
                    "请保持行情页为 Chrome 当前页，在确认中心核对站点。确认后正文会发给当前模型，本机服务也可能转发。"
                }
            }
        } else if needs_source {
            match ready {
                Ready::Read => {
                    "请在 Chrome 打开行情页，点「用当前页」。远程模型仅读取已打开的网页。"
                }
                _ => {
                    "请在 Chrome 打开行情页，点「用当前页」。也可在问题前加「读取 https://域名/路径，」。"
                }
            }
        } else if dedicated {
            "请指定 HTTPS 地址。任务窗口共享登录及站点数据，切入该窗口会停止后续操作。"
        } else {
            ready.hint()
        };
        Some(
            v_flex()
                .w_full()
                .rounded(px(12.))
                .bg(cx.theme().accent)
                .gap_1()
                .px_3()
                .py_2()
                .child(row)
                .child(muted(hint, cx).text_size(px(12.)).line_height(px(18.))),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::{Store, store::private_test_dir, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    #[gpui_kit::test]
    fn interrupted_web_tasks_reopen_as_drafts_even_after_restart(cx: &mut TestAppContext) {
        let (win, app) = fixture(cx, false);
        let dir = private_test_dir();
        let body = "检查本页前三项";
        let row = {
            let mut db = Store::open(dir.path()).unwrap();
            let req = db.begin_web(body).unwrap();
            assert!(db.stop_thread(db.selected).unwrap());
            assert!(req.cancel.load(std::sync::atomic::Ordering::Acquire));
            db.selected
        };
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let mut db = Store::open(dir.path()).unwrap();
                db.select(row).unwrap();
                assert!(db.lines.last().unwrap().desktop_web);
                assert!(db.begin(body, true).is_err());
                s.local = Some(db);
                s.choose(&row.to_string(), w, cx);
            });
            w.render_frame(cx);
            assert_eq!(w.find("retry").label(), Some("重新编辑网页任务"));
            w.click("retry", cx);
            w.render_frame(cx);
            let s = app.read(cx);
            assert!(!s.sending() && s.web_open() && !s.host.tools);
            assert_eq!(s.input.read(cx).value().as_str(), body);
            assert_eq!(s.count(), 2);
        })
        .unwrap();
    }
}
