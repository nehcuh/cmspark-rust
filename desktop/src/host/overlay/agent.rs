//! The compact editor owns only the draft and per-turn choices. Web and
//! application execution (including approval, receipts and stop) live in Workspace.
use super::*;
use crate::host::{
    desktop_web::{self, Ready},
    handoff::Destination,
};
use gpui_kit::base::Selectable;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum QuickIntent {
    Stop,
    Send(Delivery),
}

pub(super) struct WebReview {
    thread: String,
    generation: Arc<()>,
    model: String,
    peer: Option<(u64, u64)>,
    remote_epoch: u64,
    pub(super) task_mode_epoch: u64,
    ready: Ready,
    pub(super) suggested: bool,
}

impl WebReview {
    fn new(app: &Workspace, thread: &str, suggested: bool) -> Self {
        Self {
            thread: thread.to_owned(),
            generation: app.connection_state.generation.clone(),
            model: app.chosen.clone(),
            peer: app.host.web_connection(),
            remote_epoch: app.host.remote_epoch,
            task_mode_epoch: app.host.task_mode_epoch,
            ready: app.web_ready(),
            suggested,
        }
    }
    pub(super) fn current(&self, app: &Workspace, thread: &str) -> bool {
        self.thread == thread
            && self.model == app.chosen
            && Arc::ptr_eq(&self.generation, &app.connection_state.generation)
            && self.peer == app.host.web_connection()
            && self.remote_epoch == app.host.remote_epoch
            && self.task_mode_epoch == app.host.task_mode_epoch
            && self.ready == app.web_ready()
    }
}

impl Overlay {
    pub(super) fn reset_agent(&mut self) {
        self.web = None;
        self.models = None;
        #[cfg(target_os = "macos")]
        {
            self.app_picker = None;
        }
    }
    pub(super) fn app_selected(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.app_picker.is_some()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }
    pub(super) fn can_plan(&self, cx: &App) -> bool {
        self.quick
            && self.owns(cx)
            && !self.running(cx)
            && !self.waiting
            && !self.input_busy()
            && self.tools.is_none()
            && self.projects.is_none()
            && self.workspace.upgrade().is_some_and(|owner| {
                let s = owner.read(cx);
                s.studio.quick.thread == self.thread && !s.studio.migration.busy() && !s.linked()
            })
    }
    fn review_web(&mut self, suggested: bool, cx: &mut Context<Self>) {
        if !self.can_plan(cx) {
            return;
        }
        self.reset_agent();
        self.error.clear();
        if self.has_files(cx) {
            self.error = "网页操作不附带文件。请移除附件或仅发送对话。".into();
        } else if let Some(owner) = self.workspace.upgrade() {
            self.web = Some(WebReview::new(owner.read(cx), &self.thread, suggested));
        }
        cx.notify();
    }

    pub(crate) fn quick_delivery(
        &mut self,
        body: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Delivery> {
        if !self.can_plan(cx) {
            return None;
        }
        let owner = self.workspace.upgrade()?;
        let app = owner.read(cx);
        let mode = app.host.task_mode;
        match mode {
            crate::host::coordinator::TaskMode::ChatOnly => {
                self.web = None;
                return Some(Delivery::Text);
            }
            crate::host::coordinator::TaskMode::PublicBrowse => {
                self.web = None;
                if self.has_files(cx) {
                    self.error = "公开浏览不附带本地附件，请移除附件或切换到「仅对话」。".into();
                    cx.notify();
                    return None;
                }
                return Some(Delivery::PublicBrowse);
            }
            crate::host::coordinator::TaskMode::MyChrome => {
                if self.web.is_some() {
                    let was_suggested = self.web.as_ref().is_some_and(|w| w.suggested);
                    if !self.web.as_ref()?.current(app, &self.thread) {
                        self.review_web(was_suggested, cx);
                        self.error = "连接或模型已变化，请核对后重新发送。".into();
                        return None;
                    }
                    return Some(Delivery::Chrome);
                }
                self.review_web(false, cx);
                return None;
            }
            crate::host::coordinator::TaskMode::Auto => {}
        }
        // Reevaluate explicit offline veto on the current draft BEFORE reusing any stale
        // Chrome review (`R3-P1-06`, `P1-01`, `R4-P2-03`), routing attached files to `Text`!
        if crate::host::research::offline(body) {
            self.web = None;
            return Some(if self.has_files(cx) {
                Delivery::Text
            } else {
                Delivery::Automatic
            });
        }
        if self.web.is_some() {
            let was_suggested = self.web.as_ref().is_some_and(|w| w.suggested);
            if !self.web.as_ref()?.current(app, &self.thread) {
                self.review_web(was_suggested, cx);
                self.error = "连接或模型已变化，请核对后重新发送。".into();
                return None;
            }
            return Some(Delivery::Chrome);
        }
        #[cfg(target_os = "macos")]
        if self.app_selected() {
            return Some(Delivery::App);
        }
        if self.has_files(cx) {
            return Some(Delivery::Text);
        }
        // Match `CapabilityPolicy::decide` precedence verbatim (`P1-01`):
        // explicit offline veto ALWAYS takes precedence over Chrome escalation!
        if !crate::host::research::offline(body)
            && crate::host::coordinator::policy::prompt_requires_logged_in_chrome(body)
        {
            self.review_web(true, cx);
            return None;
        }
        #[cfg(target_os = "macos")]
        if Delivery::suggested(body, app.host.quick_research) == Delivery::App {
            self.open_quick_app_picker(w, cx);
            return None;
        }
        let _ = w;
        Some(Delivery::Automatic)
    }

    fn web_action(&mut self, expected: Ready, w: &mut Window, cx: &mut Context<Self>) {
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        if !self.can_plan(cx) || self.web.is_none() || owner.read(cx).web_ready() != expected {
            return;
        }
        match expected {
            Ready::Model => self.open_quick_models(w, cx),
            Ready::Enable => {
                owner.update(cx, |s, cx| {
                    if s.web_ready() == Ready::Enable {
                        s.toggle_host_tools();
                        s.ensure_deferred_flush_if_needed(cx);
                        s.broadcast_cruise();
                        cx.notify();
                    }
                });
                let was_suggested = self.web.as_ref().is_some_and(|w| w.suggested);
                self.review_web(was_suggested, cx);
            }
            Ready::Connect | Ready::Remote => self.show_settings(true, cx),
            Ready::Browser | Ready::Read => {
                owner.update(cx, |s, _| s.host.request_view(Destination::Browser))
            }
        }
    }

    pub(super) fn agent_bar(&self, running: bool, width: Pixels, cx: &Context<Self>) -> Div {
        let Some(owner) = self.workspace.upgrade() else {
            return div();
        };
        let app = owner.read(cx);
        let t = cx.theme();
        if running {
            // Pure in-memory ticket lookup (`R11-P1-10`): zero blocking SQLite reads during
            // Mini composer repaint even under `BEGIN EXCLUSIVE`!
            let ticket = app
                .local
                .as_ref()
                .and_then(|db| db.run_ticket_for_public_id(&self.thread).map(|(tk, _)| tk));
            let web = ticket
                .and_then(|k| app.host.live.get(&k))
                .is_some_and(Live::desktop_web);
            let mut status = ticket
                .and_then(|k| app.host.research_status.get(&k).copied())
                .unwrap_or("正在生成…")
                .to_owned();
            if web {
                status = "网页任务 · 请在 Chrome 核对操作".into();
            }
            #[cfg(target_os = "macos")]
            if let Some(active) = app.live_app().filter(|a| Some(a.ticket) == ticket) {
                status = format!("{} · {} · 等待操作回执", active.name, active.mode.tag());
            }
            return h_flex()
                .gap_1()
                .text_color(t.primary)
                .text_size(px(12.))
                .child(div().flex_1().min_w_0().truncate().child(status))
                .when(web, |v| {
                    v.child(
                        Button::new("quick-web-confirm")
                            .ghost()
                            .xsmall()
                            .label("确认中心")
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if s.running(cx) {
                                    let _ = s.workspace.update(cx, |app, _| {
                                        if ticket.and_then(|k| app.host.live.get(&k)).is_some_and(
                                            |r| r.desktop_web() && r.turn.thread == s.thread,
                                        ) {
                                            app.host.request_view(Destination::Confirm);
                                        }
                                    });
                                }
                            })),
                    )
                });
        }
        let locked = !self.can_plan(cx);
        let connected = app.host.quick_research || app.host.direct_browse_mini;
        let direct_only = app.host.direct_browse_mini && !app.host.quick_research;
        let web = self.web.is_some();
        let files = self.has_files(cx);
        let mut bar = h_flex()
            .gap_1()
            .flex_wrap()
            .w_full()
            .child(
                Button::new("quick-online")
                    .ghost()
                    .xsmall()
                    .label(if direct_only { "直连" } else { "联网" })
                    .selected(connected && !files)
                    .when(width > px(398.), |b| b.icon(icon("globe")))
                    .tooltip(if files {
                        "含附件的消息只发送给模型，不自动联网"
                    } else if direct_only {
                        "已授权公开网址直连浏览（未开启搜索引擎），点击可关闭快速对话公开浏览"
                    } else if connected {
                        "关闭快速对话的自动联网"
                    } else {
                        "允许模型自动搜索、读取公开网页"
                    })
                    .accessibility_label(if direct_only {
                        "直连浏览"
                    } else {
                        "自动联网"
                    })
                    .disabled(
                        locked
                            || files
                            || (!connected && (app.busy() || app.host.research_prompt.is_some())),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.can_plan(cx) && !s.has_files(cx) {
                            let _ = s.workspace.update(cx, |app, cx| {
                                let cur = app.host.quick_research || app.host.direct_browse_mini;
                                if cur == connected {
                                    app.toggle_desktop_research(Some(s.token), w, cx);
                                }
                            });
                        }
                    })),
            )
            .child(
                Button::new("quick-web")
                    .ghost()
                    .xsmall()
                    .selected(web)
                    .label("网页")
                    .tooltip("通过已连接的 Chrome 读取或操作网页")
                    .disabled(locked || files)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if !s.can_plan(cx) {
                            return;
                        }
                        if web {
                            s.web = None;
                            s.error.clear();
                            cx.notify();
                        } else {
                            let _ = s.workspace.update(cx, |app, cx| {
                                if matches!(
                                    app.host.task_mode,
                                    crate::host::coordinator::TaskMode::ChatOnly
                                        | crate::host::coordinator::TaskMode::PublicBrowse
                                ) {
                                    app.set_task_mode(crate::host::coordinator::TaskMode::MyChrome);
                                    cx.notify();
                                }
                            });
                            s.review_web(false, cx);
                        }
                    })),
            );
        #[cfg(target_os = "macos")]
        {
            let active = self.app_selected();
            bar = bar.child(
                Button::new("quick-app")
                    .ghost()
                    .xsmall()
                    .label("应用")
                    .selected(active)
                    .tooltip("选择一个本轮操作的 Mac 应用")
                    .disabled(locked || files)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if !s.can_plan(cx) {
                            return;
                        }
                        s.reset_agent();
                        s.error.clear();
                        if !active {
                            s.open_quick_app_picker(w, cx);
                        }
                        cx.notify();
                    })),
            );
        }
        for (id, label, skill) in [("quick-mcp", "MCP", false), ("quick-skill", "技能", true)] {
            bar = bar.child(
                Button::new(id)
                    .ghost()
                    .xsmall()
                    .label(label)
                    .disabled(locked)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.can_plan(cx) {
                            s.reset_agent();
                            s.show_tools(skill, w, cx);
                        }
                    })),
            );
        }
        let ready = app.web_ready();
        let text = self.input.read(cx).value();
        let only_text = web
            || self.app_selected()
            || (!files && (connected || Delivery::suggested(&text, false) != Delivery::Text));
        bar = bar.when(only_text, |row| {
            row.child(div().flex_1()).child(
                Button::new("quick-text-only")
                    .xsmall()
                    .ghost()
                    .label(if files { "仅对话" } else { "仅发文字" })
                    .tooltip("本轮不联网，不使用其他工具")
                    .disabled(locked || text.trim().is_empty())
                    .on_click(cx.listener(|s, _, w, cx| s.send_as(false, None, true, w, cx))),
            )
        });
        let current_mode = app.host.task_mode;
        let mut mode_row = h_flex().gap_1().flex_wrap().w_full();
        for (id, mode, label, tip) in [
            (
                "quick-mode-auto",
                crate::host::coordinator::TaskMode::Auto,
                "自动",
                "按内容自动选择纯对话、公开浏览或提示切换我的 Chrome",
            ),
            (
                "quick-mode-public",
                crate::host::coordinator::TaskMode::PublicBrowse,
                "公开浏览",
                "仅使用独立公开检索或隔离无头浏览器（零污染）",
            ),
            (
                "quick-mode-chrome",
                crate::host::coordinator::TaskMode::MyChrome,
                "我的 Chrome",
                "通过已连接的 Chrome 扩展读取或操作已登录页面",
            ),
            (
                "quick-mode-chat",
                crate::host::coordinator::TaskMode::ChatOnly,
                "仅对话",
                "纯对话模式：不调用网页搜索或浏览器工具（仍使用当前已配置的模型连接）",
            ),
        ] {
            let selected = current_mode == mode;
            mode_row = mode_row.child(
                Button::new(id)
                    .ghost()
                    .xsmall()
                    .label(label)
                    .selected(selected)
                    .tooltip(tip)
                    .disabled(locked)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if !s.can_plan(cx) {
                            return;
                        }
                        let _ = s.workspace.update(cx, |app, cx| {
                            app.set_task_mode(mode);
                            cx.notify();
                        });
                        if matches!(
                            mode,
                            crate::host::coordinator::TaskMode::Auto
                                | crate::host::coordinator::TaskMode::ChatOnly
                                | crate::host::coordinator::TaskMode::PublicBrowse
                        ) {
                            s.web = None;
                        } else if mode == crate::host::coordinator::TaskMode::MyChrome
                            && !s.has_files(cx)
                        {
                            s.review_web(false, cx);
                        }
                        s.error.clear();
                        cx.notify();
                    })),
            );
        }
        let area = v_flex().gap_1().child(mode_row).child(bar);
        if !web {
            return area;
        }
        let label = match ready {
            Ready::Model => "选择模型",
            Ready::Connect => "连接扩展",
            Ready::Enable => "启用逐次确认",
            Ready::Remote => "阅读授权",
            Ready::Read | Ready::Browser => "浏览器设置",
        };
        let title = match ready {
            Ready::Read => "只读 · 再次发送后在 Chrome 确认",
            Ready::Browser => "再次发送 · 每步在 Chrome 确认",
            Ready::Enable => "Chrome 已连接",
            Ready::Connect => "等待 Chrome 侧栏连接",
            Ready::Remote => "远程模型仅读取已打开页",
            Ready::Model => "未选择工具模型",
        };
        let dedicated = text.trim().starts_with("在任务窗口");
        area.child(
            h_flex()
                .w_full()
                .gap_1()
                .flex_wrap()
                .rounded(px(8.))
                .bg(t.accent)
                .px_2()
                .py_1()
                .child(div().text_size(px(12.)).text_color(t.primary).child(title))
                .child(div().flex_1())
                .when(
                    ready == Ready::Browser && desktop_web::switch_window(&text).is_some(),
                    |row| {
                        row.child(
                            Button::new("quick-web-window")
                                .ghost()
                                .xsmall()
                                .label(if dedicated {
                                    "普通标签"
                                } else {
                                    "独立任务窗口"
                                })
                                .disabled(locked)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if s.web.is_some()
                                        && s.can_plan(cx)
                                        && s.input.read(cx).value() == text
                                        && let Some(next) = desktop_web::switch_window(&text)
                                    {
                                        s.input.update(cx, |i, cx| {
                                            i.set_value(next, w, cx);
                                            i.focus(w, cx)
                                        });
                                    }
                                })),
                        )
                    },
                )
                .child(
                    Button::new("quick-web-action")
                        .xsmall()
                        .ghost()
                        .label(label)
                        .tooltip(ready.hint())
                        .disabled(locked)
                        .on_click(cx.listener(move |s, _, w, cx| s.web_action(ready, w, cx))),
                ),
        )
    }
}
