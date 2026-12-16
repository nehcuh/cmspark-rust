use super::*;
use crate::host::{desktop_web::Ready, handoff::Destination};
use component::switch::Switch;

impl Workspace {
    pub(super) fn research_toggle(&self, short: bool, cx: &Context<Self>) -> Switch {
        let owner = self.id();
        Switch::new("research-toggle")
            .small()
            .flex_none()
            .label(if short { "联网" } else { "自动联网" })
            .accessibility_label("自动联网")
            .tooltip("普通对话中，模型自行判断是否搜索和阅读公开网页。无需预先打开网页，不读取 Chrome 登录页面。")
            .checked(self.host.research_enabled)
            .disabled(self.busy() || self.studio.quitting)
            .on_change(cx.listener(move |s, enabled: &bool, w, cx| {
                if s.page == Page::Chat
                    && s.local.is_some()
                    && !s.linked()
                    && s.id() == owner
                    && !s.busy()
                    && !s.studio.quitting
                    && s.host.research_enabled != *enabled
                {
                    s.toggle_research(w, cx);
                }
            }))
    }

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
    use gpui_kit::{AppContext, TestAppContext, px, test::TestWindowExt};

    #[gpui_kit::test]
    fn auto_web_control_fits_beside_send_and_locks_while_busy(cx: &mut TestAppContext) {
        let (win, app) = fixture(cx, true);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.chosen = "long-model-name-with-a-large-context-window".into();
                s.host.research_enabled = true;
                cx.notify();
            });
            w.render_frame(cx);
            let mut edge = px(0.);
            for id in [
                "choose",
                "web-turn",
                #[cfg(target_os = "macos")]
                "application-turn",
                "use-prompt",
                "research-toggle",
                "submit",
            ] {
                let el = w.find(id);
                let b = el.bounds();
                assert!(
                    el.visible()
                        && b.left() >= edge
                        && b.right() <= px(440.)
                        && b.top() >= px(0.)
                        && b.bottom() <= px(460.),
                    "{id} {b:?}"
                );
                edge = b.right();
            }
            assert_eq!(w.find("research-toggle").checked(), Some(true));
            assert!(!w.find("research-toggle").disabled().unwrap_or(false));
            w.click("web-turn", cx);
            w.render_frame(cx);
            assert!(app.read(cx).web_open() && app.read(cx).host.research_enabled);
            w.click("web-turn", cx);
            app.update(cx, |s, cx| {
                assert!(!s.web_open());
                s.local.as_mut().unwrap().begin("测试", false).unwrap();
                cx.notify();
            });
            w.render_frame(cx);
            assert_eq!(w.find("research-toggle").disabled(), Some(true));
            w.click("research-toggle", cx);
            assert!(app.read(cx).host.research_enabled);
        })
        .unwrap();
    }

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
