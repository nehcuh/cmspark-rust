use super::*;
use crate::host::coordinator::TaskMode;
use crate::host::{desktop_web::Ready, handoff::Destination};
use component::switch::Switch;

/// The two composers offer the same persistent choices. An open Chrome page
/// belongs to the current message and has its own review and dismissal.
pub(crate) const COMPOSER_MODES: [(&str, &str, TaskMode, &str); 3] = [
    (
        "task-mode-auto",
        "quick-mode-auto",
        TaskMode::Auto,
        "按需查询公开资料。需要已登录的页面时先询问你",
    ),
    (
        "task-mode-public",
        "quick-mode-public",
        TaskMode::PublicBrowse,
        "只查公开网页。打开指定公开网址时使用独立后台浏览器，不带 Chrome 登录状态",
    ),
    (
        "task-mode-chat",
        "quick-mode-chat",
        TaskMode::ChatOnly,
        "仅与当前模型对话，不搜索或操作网页",
    ),
];

// Keep the choice local to this one card. A replacement approval must start
// at the receiver and the beginning of its own preview.
#[derive(IntoElement)]
struct ConfirmationDetails {
    id: String,
    receiver: String,
    url: Option<String>,
    preview: String,
}

impl RenderOnce for ConfirmationDetails {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let expanded = w.use_keyed_state(
            SharedString::from(format!("approval-details-{}", self.id)),
            cx,
            |_, _| false,
        );
        let open = *expanded.read(cx);
        let long = self.preview.lines().count() > 3
            || self.preview.chars().count()
                + self.receiver.chars().count()
                + self.url.as_ref().map_or(0, |s| s.chars().count())
                > 110;
        let height = if open && long {
            (w.viewport_size().height * 0.35).clamp(px(112.), px(300.))
        } else {
            px(90.)
        };
        let mut details = v_flex()
            .id("desktop-confirm-details")
            .test_support()
            .w_full()
            .max_h(height)
            .overflow_y_scroll()
            .gap_1()
            .child(
                div()
                    .id("desktop-confirm-receiver")
                    .test_support()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(cx.theme().secondary_foreground)
                    .child(format!("接收方 · {}", self.receiver)),
            );
        if let Some(url) = self.url {
            details = details.child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("目标页面 · {url}")),
            );
        }
        details = details.child(
            muted(self.preview, cx)
                .id("desktop-confirm-preview")
                .test_support()
                .flex_none()
                .text_size(px(12.))
                .line_height(px(18.)),
        );
        v_flex()
            .w_full()
            .when(long, |area| {
                area.child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("desktop-confirm-expand")
                                .xsmall()
                                .label(if open { "收起详情" } else { "展开详情" })
                                .on_click(move |_, _, cx| {
                                    expanded.update(cx, |value, cx| {
                                        *value = !*value;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(muted("在下方滚动查看完整请求", cx).text_size(px(11.5))),
                )
            })
            .child(details)
    }
}

impl Workspace {
    pub(crate) fn select_background_window(&mut self) {
        self.open_page_review();
        self.set_task_mode(TaskMode::MyChrome);
        self.host.task_window_for = Some(self.id());
    }

    pub(super) fn open_page_review(&mut self) {
        #[cfg(target_os = "macos")]
        {
            self.studio.mac.app_picker = None;
        }
        if matches!(
            self.host.task_mode,
            TaskMode::ChatOnly | TaskMode::PublicBrowse
        ) {
            self.set_task_mode(TaskMode::MyChrome);
        }
        self.host.task_window_for = None;
        self.host.web_draft = Some((self.id(), false));
        self.notice.clear();
    }

    pub(super) fn research_toggle(&self, short: bool, cx: &Context<Self>) -> Switch {
        let owner = self.id();
        // Represent direct-URL public browsing accurately even when all search providers
        // are disabled (`R5-P2-07`), so the user sees effective network capability and can
        // revoke direct browsing directly from the switch.
        let online_active = self.host.research_enabled || self.host.direct_browse_main;
        let direct_only = self.host.direct_browse_main && !self.host.research_enabled;
        let label = if direct_only {
            if short { "直连" } else { "直连浏览" }
        } else if short {
            "联网"
        } else {
            "自动联网"
        };
        let tip = if direct_only {
            "已授权公开网址直连浏览（未开启搜索引擎）。关闭此开关将撤销主窗口全部公开浏览授权。"
        } else {
            "普通对话中，模型自行判断是否搜索和阅读公开网页。无需预先打开网页，不读取 Chrome 登录页面。"
        };
        Switch::new("research-toggle")
            .small()
            .flex_none()
            .label(label)
            .accessibility_label(if direct_only {
                "直连浏览"
            } else {
                "自动联网"
            })
            .tooltip(tip)
            .checked(online_active)
            .disabled((!online_active && self.busy()) || self.studio.quitting)
            .on_change(cx.listener(move |s, enabled: &bool, w, cx| {
                let current_active = s.host.research_enabled || s.host.direct_browse_main;
                if s.page == Page::Chat
                    && s.local.is_some()
                    && !s.linked()
                    && s.id() == owner
                    && (!*enabled || !s.busy())
                    && !s.studio.quitting
                    && current_active != *enabled
                {
                    s.toggle_research(w, cx);
                }
            }))
    }

    /// Desktop inline basic approval card (`docs/ROADMAP.md §4 Phase 1B`):
    /// renders above the composer whenever the active conversation (or any active
    /// browser turn) has a pending `Phase::Confirm`, sharing atomic single-winner
    /// settlement with Chrome Cockpit.
    pub(super) fn approval_card(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let inbox = self.confirmation_inbox(self.desktop_confirmation_thread())?;
        let mut group = v_flex()
            .id("desktop-approval-card")
            .test_support()
            .w_full()
            .gap_1();
        if !inbox.others.is_empty() {
            let count = inbox.others.len();
            let mut links = v_flex()
                .id("desktop-confirm-others")
                .test_support()
                .w_full()
                .max_h(px(84.))
                .overflow_y_scroll()
                .gap_1();
            for other in inbox.others {
                let title = self.confirmation_title(&other.thread);
                let id = other.confirmation_id.clone();
                links = links.child(
                    h_flex()
                        .id(SharedString::from(format!("desktop-request-{id}")))
                        .w_full()
                        .flex_none()
                        .flex_wrap()
                        .gap_1()
                        .child(
                            Button::new(SharedString::from(format!(
                                "desktop-confirm-open-{}",
                                other.thread
                            )))
                            .small()
                            .label(format!("查看 · {title}"))
                            .on_click(cx.listener(
                                move |s, _, w, cx| {
                                    s.open_confirmation_origin(&id, w, cx);
                                },
                            )),
                        )
                        .child(muted(other.effect(), cx).text_size(px(12.))),
                );
            }
            group = group
                .child(
                    muted(format!("其他对话有 {count} 项待确认，打开原对话后处理"), cx)
                        .text_size(px(12.)),
                )
                .child(links);
        }
        let Some(item) = inbox.current else {
            return Some(group.into_any_element());
        };
        let title = self.confirmation_title(&item.thread);
        let effect = item.effect();
        let cid_allow = item.confirmation_id.clone();
        let cid_deny = item.confirmation_id.clone();
        let cid_stop = item.confirmation_id.clone();
        let primary = if item.requires_takeover {
            Button::new("desktop-confirm-takeover")
                .label("需人工接管")
                .disabled(true)
        } else if item.requires_image_review {
            Button::new("desktop-confirm-review-image")
                .label("在 Chrome 看图")
                .disabled(self.host.opening_view())
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.open_selected_image_review(&cid_allow, cx);
                }))
        } else {
            Button::new("desktop-confirm-allow")
                .label(if item.can_allow_page_reads {
                    "允许一次"
                } else {
                    "允许本次"
                })
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.resolve_selected_confirmation(&cid_allow, true, false, cx);
                }))
        };
        let dark = cx.theme().is_dark();
        let risk_color = if item.requires_takeover {
            semantic_danger(dark)
        } else {
            semantic_warning(dark)
        };
        let risk_badge_text = if item.requires_takeover {
            "需人工接管"
        } else if item.requires_image_review {
            "需看图核对"
        } else {
            "需确认"
        };
        let header = h_flex()
            .w_full()
            .gap_2()
            .flex_wrap()
            .items_center()
            .child(
                icon(if item.requires_takeover {
                    "triangle-alert"
                } else {
                    "shield"
                })
                .size(px(15.))
                .text_color(risk_color),
            )
            .child(
                div()
                    .id("desktop-confirm-risk-badge")
                    .test_support()
                    .flex_none()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(6.))
                    .bg(cx.theme().background)
                    .border_1()
                    .border_color(risk_color)
                    .text_color(risk_color)
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(risk_badge_text),
            )
            .child(
                div()
                    .id("desktop-confirm-header")
                    .test_support()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().text_size(px(12.)).child(effect))
            .child(div().flex_1())
            .child(primary.small().primary())
            .child(
                Button::new("desktop-confirm-deny")
                    .small()
                    .ghost()
                    .label("拒绝")
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.resolve_selected_confirmation(&cid_deny, false, false, cx);
                    })),
            )
            .child(
                Button::new("desktop-confirm-stop")
                    .small()
                    .ghost()
                    .label("停止本轮任务")
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.resolve_selected_confirmation(&cid_stop, false, true, cx);
                    })),
            );
        let card = v_flex()
            .id(SharedString::from(format!(
                "desktop-decision-{}",
                item.confirmation_id
            )))
            .test_support()
            .w_full()
            .rounded(px(14.))
            .border_2()
            .border_color(cx.theme().ring)
            .bg(cx.theme().accent)
            .gap_1p5()
            .px_3()
            .py_2p5()
            .child(header)
            .when(item.can_allow_page_reads, |card| {
                let id = item.confirmation_id.clone();
                card.child(h_flex().gap_2().flex_wrap().child(
                    Button::new("desktop-confirm-page-reads")
                        .small().ghost().label("本次任务连续读取此页")
                        .on_click(cx.listener(move |s, _, _, cx| s.allow_selected_page_reads(&id,cx)))
                ).child(muted("限此文档和接收模型，10 分钟内最多再读 12 次。换页、刷新或停止任务后失效。写入另行确认。",cx).text_size(px(12.))))
            })
            .when(item.can_combine_handback, |card| {
                let id = item.confirmation_id.clone();
                let scope = match item.material_handoff_step.as_deref() {
                    Some("A") => "步骤 A 仅交接下方变更清单。",
                    Some("B") => "步骤 B 仅交接下方测试记录。",
                    Some("C") => "步骤 C 仅交接下方验收规则。",
                    Some("D") => "步骤 D 仅交接下方原件字段、规则正文和已复核摘录，不授权发布。",
                    _ => "仅启动下方步骤。",
                };
                card.child(
                    h_flex().w_full().gap_2().flex_wrap().items_center()
                        .child(Button::new("desktop-launch-with-handback")
                            .small()
                            .label("启动并允许收取一次")
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.launch_with_handback(&id, cx);
                            })))
                        .child(div().flex_1().min_w(px(175.)).text_size(px(12.))
                            .child(format!("{scope}启动后 5 分钟内，下方模型可收取本次报告首段一次（最多 2000 字）。后续分页、重试、复核和结项仍需确认。")))
                )
            });
        // Render the immutable receiver bound to the pending confirmation (`P1-A`),
        // never substituting the current workspace selection.
        let receiver_label = item
            .receiver_label
            .unwrap_or_else(|| "尚未绑定模型接收方".to_owned());
        let card = card.child(ConfirmationDetails {
            id: item.confirmation_id,
            receiver: receiver_label,
            url: item.display_url,
            preview: item.preview,
        });
        Some(group.child(card).into_any_element())
    }

    pub(super) fn dedicated_web_target(&self, text: &str) -> bool {
        self.background_web_selected() || text.trim_start().starts_with("在任务窗口")
    }

    pub(super) fn web_strip(&self, cx: &Context<Self>) -> Option<Div> {
        let live = self.web_active();
        if !live && !self.web_open() {
            return None;
        }
        let ready = self.web_ready();
        let dedicated = self.dedicated_web_target(&self.input.read(cx).value());
        let title = if live {
            "网页任务进行中"
        } else if dedicated {
            match ready {
                Ready::Model => "后台窗口 · 待选模型",
                Ready::Connect => "后台窗口 · 待连接",
                Ready::Remote | Ready::Enable | Ready::Read => "后台窗口 · 待授权",
                Ready::Browser => "Chrome · 本轮后台窗口",
            }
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
                Ready::Connect => self.connection_action_label(),
                Ready::Remote | Ready::Read if dedicated => "交互授权",
                Ready::Remote => "阅读授权",
                Ready::Enable => "启用逐次确认",
                Ready::Read | Ready::Browser => "切换到 Chrome",
            }
        };
        let owner = self.id();
        let input = self.id();
        let draft = self.input.read(cx).value();
        let model = self.chosen.clone();
        let receiver = self.active_endpoint().ok();
        let switch =
            !live && ready == Ready::Browser && draft.trim_start().starts_with("在任务窗口");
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
                    Button::new("web-unset-explicit-window")
                        .small()
                        .ghost()
                        .label("移除任务窗口指令")
                        .disabled(self.input.read(cx).is_composing())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.input.read(cx).is_composing()
                                || !s.web_open()
                                || s.sending()
                                || s.web_ready() != Ready::Browser
                            {
                                return;
                            }
                            let text = s.input.read(cx).value();
                            if text.trim().starts_with("在任务窗口")
                                && let Some(next) = crate::host::desktop_web::switch_window(&text)
                            {
                                s.host.task_window_for = None;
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
                            .disabled(self.input.read(cx).is_composing())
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
                                    s.ensure_deferred_flush_if_needed(cx);
                                    s.broadcast_cruise();
                                    s.notice = s.host.status.clone();
                                }
                                Ready::Connect if s.host.peers.is_empty() => {
                                    s.connect_extension(cx)
                                }
                                Ready::Read if dedicated => {
                                    s.page(Page::Settings, w, cx);
                                    s.host.pair_settings = true;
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
        } else if ready == Ready::Connect && !self.host.peers.is_empty() {
            "请只保留一个已配对的 Chrome 侧栏，再继续这个问题。"
        } else if ready == Ready::Connect
            && self.host.server.is_some()
            && self.host.pair_copy_pending
            && !self.has_extension_binding()
        {
            "先不要粘贴。剪贴板恢复后，点「重新复制配对码」即可继续。"
        } else if ready == Ready::Connect
            && !self.has_extension_binding()
            && self.host.server.is_some()
        {
            "请把配对码粘贴到 Chrome 的 CMspark 侧栏。若已过期或剪贴板内容有变，请重新复制。"
        } else if ready == Ready::Connect && !self.has_extension_binding() {
            "点「配对并复制」，把配对码粘贴到 Chrome 的 CMspark 侧栏。问题会留在这里。"
        } else if dedicated && ready == Ready::Model {
            "请先选择支持工具的模型。后台窗口与日用 Chrome 共享登录和站点数据。"
        } else if dedicated && ready == Ready::Remote {
            "打开后台窗口需要浏览器交互权限。请先核对远程模型和接收方。"
        } else if dedicated && ready == Ready::Read {
            "当前远程授权只允许阅读已有网页。要打开后台窗口，请在浏览器扩展设置中核对交互权限，或改用本机模型。"
        } else if !ready.ready() {
            ready.hint()
        } else if dedicated {
            "例如「打开 https://example.com/，读取正文」。新窗口共享 Chrome 登录和站点数据，不切走当前页。接管该窗口会停止后续操作。"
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
            assert!(
                w.try_find("task-mode-chrome").is_none(),
                "当前页应按需引用，不能再有重复的常驻 Chrome 模式"
            );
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
                let req = s
                    .local
                    .as_mut()
                    .unwrap()
                    .begin_public_research("测试")
                    .unwrap();
                let task = s.host.coordinator.start_task(
                    "web-turn-main-research",
                    crate::host::research::ResearchSurface::Main,
                    crate::host::coordinator::TaskMode::Auto,
                    crate::host::coordinator::TrustDomain::PublicResearch,
                    &crate::store::taints::TaintSet::public(),
                    Some(req.cancel.clone()),
                );
                s.host.bind_coordinator_task(req.ticket, task.task_id);
                cx.notify();
            });
            w.render_frame(cx);
            // P0-09(C): Disabling/revoking Public Research MUST remain clickable while busy
            // and MUST immediately stop the active turn; enabling while busy remains locked!
            assert!(!w.find("research-toggle").disabled().unwrap_or(false));
            w.click("research-toggle", cx);
            assert!(!app.read(cx).host.research_enabled);
            assert!(!app.read(cx).busy());
            app.update(cx, |s, cx| {
                s.local.as_mut().unwrap().begin("测试2", false).unwrap();
                cx.notify();
            });
            w.render_frame(cx);
            assert_eq!(w.find("research-toggle").disabled(), Some(true));
            w.click("research-toggle", cx);
            assert!(!app.read(cx).host.research_enabled);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn background_choice_precedes_input_keeps_draft_and_is_one_turn(cx: &mut TestAppContext) {
        use crate::host::coordinator::TaskMode;
        let (win, app) = fixture(cx, true);
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("web-task-window", cx);
            w.render_frame(cx);
            assert!(app.read(cx).background_web_selected());
            assert!(app.read(cx).input.read(cx).value().is_empty());
            let ask = "打开 https://example.com/，读取正文";
            w.click("composer", cx);
            w.input(ask, cx);
            w.render_frame(cx);
            w.click("web-turn", cx);
            w.render_frame(cx);
            assert!(app.read(cx).web_open());
            assert!(!app.read(cx).background_web_selected());
            assert_eq!(app.read(cx).input.read(cx).value().as_str(), ask);
            w.click("web-task-window", cx);
            w.render_frame(cx);
            assert!(app.read(cx).background_web_selected());
            w.click("web-task-window", cx);
            w.render_frame(cx);
            assert!(!app.read(cx).web_open());
            assert_eq!(app.read(cx).host.task_mode, TaskMode::Auto);
            assert_eq!(app.read(cx).input.read(cx).value().as_str(), ask);
            w.click("web-task-window", cx);
            w.render_frame(cx);
            w.click("task-mode-chat", cx);
            assert!(!app.read(cx).background_web_selected());
            assert!(app.read(cx).host.task_window_for.is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn window_draft_stays_with_its_conversation_through_switches_and_restart(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = fixture(cx, false);
        let dir = private_test_dir();
        let body = "打开 https://example.com/，读取正文";
        cx.update_window(win, |_, w, cx| {
            let row = app.update(cx, |s, cx| {
                let mut db = Store::open(dir.path()).unwrap();
                let req = db.begin("ordinary", false).unwrap();
                db.finish(req.ticket, Err("interrupted".into())).unwrap();
                let row = db.selected.to_string();
                s.local = Some(db);
                s.choose(&row, w, cx);
                row
            });
            w.render_frame(cx);
            w.click("web-task-window", cx);
            w.click("composer", cx);
            w.input(body, cx);
            app.update(cx, |s, cx| {
                s.choose("0", w, cx);
                assert!(!s.web_open() && s.input.read(cx).value().is_empty());
                s.set_input("留在新对话".into(), w, cx);
                s.choose(&row, w, cx);
                assert!(s.background_web_selected());
                assert_eq!(s.input.read(cx).value().as_str(), body);
                s.clear_page_review();
                drop(s.local.take());
                s.local = Some(Store::open(dir.path()).unwrap());
                s.choose_stashed(&row, w, cx);
                assert!(s.background_web_selected());
                assert_eq!(s.input.read(cx).value().as_str(), body);
            });
            w.render_frame(cx);
            w.click("web-task-window", cx);
            app.update(cx, |s, cx| {
                s.choose("0", w, cx);
                assert_eq!(s.input.read(cx).value().as_str(), "留在新对话");
                assert!(!s.web_open());
                s.choose(&row, w, cx);
                assert_eq!(s.input.read(cx).value().as_str(), body);
                assert!(!s.web_open());
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn interrupted_web_tasks_reopen_as_drafts_even_after_restart(cx: &mut TestAppContext) {
        for (body, background) in [
            ("检查本页前三项", false),
            ("打开 https://example.com/，读取正文", true),
        ] {
            let (win, app) = fixture(cx, false);
            let dir = private_test_dir();
            let row = {
                let mut db = Store::open(dir.path()).unwrap();
                let req = db
                    .begin_web_with_taint(
                        body,
                        crate::store::taints::TaintSet::public(),
                        background,
                    )
                    .unwrap();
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
                assert_eq!(s.background_web_selected(), background);
                assert_eq!(s.count(), 2);
            })
            .unwrap();
        }
    }
}
