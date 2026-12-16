//! A single, explicitly requested browser turn from the native composer.
//! The Chrome panel routes confirmations. It does not own the editor or grant
//! access to its cruise, workspace, MCP, apps, fleet, or queued instructions.
use super::*;
use std::cell::Cell;

#[cfg(target_os = "macos")]
pub(crate) use super::web_intent::suggests_app;
use super::web_intent::{Goal, Intent};
pub(crate) mod market;
use market::MarketSource;

const NOT_CONNECTED: &str = "在「设置 → 浏览器扩展」连接已配对扩展，再打开一个 Chrome 侧栏。";
const NO_MODEL: &str = "请先选择支持工具调用的模型。";
const TOOLS_OFF: &str = "启用后，主窗口和已配对侧栏可申请使用浏览器工具。";
const READ_OFF: &str = "远程模型仅支持阅读。请在浏览器扩展设置中授权远程网页阅读。";

pub(crate) fn suggests_web(text: &str) -> bool {
    market::source(text) != MarketSource::Other || Intent::detect(text).is_some()
}

/// A suggested source belongs only to this exact question. Selecting it
/// must not rewrite the user's draft, text-only prompt, or saved history.
pub(crate) struct Draft {
    thread: String,
    question: Option<String>,
    current: bool,
}

impl Draft {
    pub(crate) fn new(thread: String, text: &str) -> Self {
        Self {
            thread,
            question: (market::source(text) != MarketSource::Other).then(|| text.to_owned()),
            current: false,
        }
    }
}

pub(crate) fn switch_window(text: &str) -> Option<String> {
    let text = text.trim();
    if let Some(instruction) = text.strip_prefix("在任务窗口") {
        return Some(instruction.trim_start().into());
    }
    if text.is_empty() {
        return Some("在任务窗口打开 ".into());
    }
    match market::source(text) {
        MarketSource::Address => (),
        MarketSource::Other => {
            Intent::detect(text)?.target?;
        }
        _ => return None,
    }
    Some(format!("在任务窗口{text}"))
}

#[derive(Default)]
pub(super) struct Receipts {
    success: Cell<bool>,
    denied: Cell<bool>,
    failed: Cell<bool>,
    observed: Cell<bool>,
    acted: Cell<Option<u64>>,
    goal: Option<Goal>,
}

impl Receipts {
    pub(super) fn for_intent(intent: Option<&Intent>) -> Self {
        Self {
            goal: intent.map(|i| i.goal),
            ..Default::default()
        }
    }
    pub(super) fn observe(&self, name: &str, tab: Option<u64>, reply: &Outcome) {
        match reply {
            Ok(v) if v["success"] == true => {
                self.observed.set(true);
                let read = name == "get_page_text"
                    && v["data"]["text"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty());
                let matches = match self.goal {
                    None => true,
                    Some(Goal::Read | Goal::Current) => {
                        read || matches!(name, "screenshot" | "analyze_image")
                    }
                    Some(Goal::Act { click, readback }) => {
                        let acted = matches!(name, "click" | "dblclick" | "navigate")
                            || (!click
                                && matches!(
                                    name,
                                    "type"
                                        | "scroll"
                                        | "scroll_to"
                                        | "press_key"
                                        | "select_option"
                                        | "drag_and_drop"
                                        | "fill_form"
                                        | "close_tab"
                                ));
                        if acted {
                            self.acted.set(tab);
                            self.success.set(false);
                        }
                        if readback {
                            read && self.acted.get().is_some_and(|id| v["data"]["tab_id"] == id)
                        } else {
                            acted
                        }
                    }
                    Some(Goal::List) => name == "list_tabs",
                    Some(Goal::Open) => matches!(name, "create_tab" | "navigate"),
                    Some(Goal::Browse) => browser::tools()
                        .iter()
                        .any(|t| t["function"]["name"] == name),
                };
                if matches {
                    self.success.set(true);
                }
            }
            Ok(v) if v["error_code"] == "user_denied" => self.denied.set(true),
            _ => self.failed.set(true),
        }
    }
    pub(super) fn denied(&self) -> bool {
        self.denied.get()
    }
    pub(super) fn has_success(&self) -> bool {
        self.success.get() && !self.denied()
    }
    pub(super) fn finish<T>(&self, result: Result<T>) -> Result<T> {
        if self.denied.get() {
            return Err("网页任务已拒绝，后续请求已停止。已执行的操作不会撤回。".into());
        }
        let answer = result.map_err(|e| format!("网页任务中断 · {e}"))?;
        if self.has_success() {
            Ok(answer)
        } else if self.observed.get() {
            let reason = match self.goal {
                Some(Goal::Read | Goal::Current) => {
                    "未取得网页正文或画面。请核对目标标签，确认模型支持读取网页后再试。"
                }
                Some(Goal::Act { .. }) if self.acted.get().is_some() => {
                    "已执行网页动作，但未能在同一标签读取后续结果。请核对页面，不要重复提交。"
                }
                Some(Goal::Act { .. }) => {
                    "未取得网页操作回执。请确认已打开正确页面，并选择支持工具调用的模型。"
                }
                Some(Goal::Open) => {
                    "未确认打开目标页。请直接发送「打开 https://域名/路径」，或自行在 Chrome 打开后继续。"
                }
                _ => "未取得所需的网页回执。请核对 Chrome 页面及工具权限。",
            };
            Err(reason.into())
        } else if self.failed.get() {
            Err("网页任务未取得成功回执。请核对 Chrome 确认中心和目标标签页。".into())
        } else {
            Err("网页任务未执行。模型没有请求工具，请选择支持工具调用的模型。".into())
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Ready {
    Model,
    Connect,
    Enable,
    Remote,
    Read,
    Browser,
}

impl Ready {
    pub(crate) fn hint(self) -> &'static str {
        match self {
            Self::Model => NO_MODEL,
            Self::Connect => NOT_CONNECTED,
            Self::Enable => TOOLS_OFF,
            Self::Remote => READ_OFF,
            Self::Read => "只读已打开的网页。每次确认后，结果会发送给远程模型。",
            Self::Browser => {
                "可直接说「打开 https://域名/路径」。每步在 Chrome 确认，结果发给当前模型。本机服务也可能转发。"
            }
        }
    }
    pub(crate) fn ready(self) -> bool {
        matches!(self, Self::Browser | Self::Read)
    }
}

pub(crate) struct WebTurn {
    peer: u64,
    epoch: u64,
    remote: Option<remote_read::Grant>,
    tools: Vec<Value>,
    current_question: Option<String>,
}

impl WebTurn {
    fn checked_intent(&self, body: &str) -> crate::Result<Intent> {
        if self.current_question.as_deref().is_some_and(|q| q != body) {
            return Err("问题已变化，请重新选择网页。".into());
        }
        let intent = market::intent(body, self.current_question.is_some())?;
        if body.trim().starts_with("在任务窗口") && !intent.task_window() {
            return Err("任务窗口需要明确的 HTTPS 地址或支持的站点名称。".into());
        }
        intent.check(&self.tools, self.remote.is_none())?;
        Ok(intent)
    }
}

impl Host {
    // Only authenticated extension sockets count. Internal overlay and tray
    // surfaces are local to the window and do not obtain a wire epoch.
    pub(super) fn web_connection(&self) -> Option<(u64, u64)> {
        let peer = self.single_panel()?;
        Some((peer, self.server.as_ref()?.exclusive_epoch(peer)?))
    }

    fn bind_web(&mut self, db: &Store, ticket: u64, plan: &WebTurn) -> Result<()> {
        if self.web_connection() != Some((plan.peer, plan.epoch))
            || plan
                .remote
                .is_some_and(|grant| self.reader(plan.peer) != Some(grant))
        {
            return Err("网页任务的连接或授权已变化。".into());
        }
        let turn = db.host_turn(ticket)?;
        let body = turn.user["content"].as_str().unwrap_or_default();
        let intent = plan.checked_intent(body)?;
        self.track(db, ticket, Some(plan.peer), false);
        let run = self
            .live
            .get_mut(&ticket)
            .ok_or("网页任务未能绑定到当前对话。")?;
        run.web_intent = Some(intent);
        run.desktop_web_epoch = Some(plan.epoch);
        run.remote_read = plan.remote;
        Ok(())
    }
}

impl Workspace {
    pub(super) fn reap_web_connections(&mut self, cx: &mut Context<Self>) {
        if !self.host.live.values().any(Live::desktop_web) {
            return;
        }
        let current = self.host.web_connection();
        let stale = self
            .host
            .live
            .iter()
            .filter_map(|(&ticket, run)| {
                let epoch = run.desktop_web_epoch?;
                current
                    .is_none_or(|(peer, active)| run.peer != Some(peer) || active != epoch)
                    .then_some((ticket, run.turn.row))
            })
            .collect::<Vec<_>>();
        if stale.is_empty() {
            return;
        }
        for (ticket, row) in stale {
            self.stop_disconnected_turn(ticket, row);
            if self.notice.is_empty() && self.local.as_ref().is_some_and(|db| db.selected == row) {
                self.notice = "Chrome 连接已变化，网页任务已停止。请只保留一个已配对侧栏。".into();
            }
        }
        self.refresh(cx);
        self.sync_list(false, cx);
        cx.notify();
    }

    pub(crate) fn web_ready(&self) -> Ready {
        if self.chosen.is_empty() || self.active_endpoint().is_err() {
            Ready::Model
        } else if self.host.web_connection().is_none() {
            Ready::Connect
        } else if self.local_host_tools() {
            if self.host.tools {
                Ready::Browser
            } else {
                Ready::Enable
            }
        } else if self.remote_read_enabled() {
            Ready::Read
        } else {
            Ready::Remote
        }
    }

    pub(crate) fn web_plan(&self, endpoint: &inference::Endpoint) -> Result<WebTurn> {
        let state = self.web_ready();
        if !state.ready() {
            return Err(state.hint().into());
        }
        let (peer, epoch) = self.host.web_connection().ok_or(NOT_CONNECTED)?;
        let db = self.local.as_ref().ok_or("请先打开本机工作区。")?;
        let row = if db.selected != 0 {
            let id = db.public_id(db.selected)?;
            self.host
                .browser
                .gate(peer, &id)
                .map_err(|_| "请先将对话交还侧栏。")?;
            db.host_row(db.selected)?
        } else {
            db.draft_materials()?.unwrap_or_else(|| json!({}))
        };
        if row["execution_policy"]
            .as_str()
            .is_some_and(|p| p != "default")
        {
            return Err("当前对话有专属执行策略，请回到原侧栏。".into());
        }
        let (remote, mut tools) =
            if endpoint.provider() == inference::Provider::Local && state == Ready::Browser {
                (None, browser::tools())
            } else if state == Ready::Read
                && (row["config_override"].is_null() || row["config_override"] == json!({}))
                && self.active_endpoint()?.same_connection(endpoint)
            {
                (
                    Some(self.host.reader(peer).ok_or(READ_OFF)?),
                    remote_read::definitions(),
                )
            } else {
                return Err("接收模型已变化，请重新核对。".into());
            };
        tools.retain(|v| {
            v["function"]["name"]
                .as_str()
                .is_some_and(|n| store::packs::permits(&row, n))
        });
        if !tools.iter().any(|t| t["function"]["name"] == "list_tabs") {
            return Err("当前模板未允许列出 Chrome 标签页。请改用不限制网页工具的对话。".into());
        }
        Ok(WebTurn {
            peer,
            epoch,
            remote,
            tools,
            current_question: self
                .host
                .web_draft
                .as_ref()
                .filter(|draft| draft.current && draft.thread == self.id())
                .and_then(|draft| draft.question.clone()),
        })
    }

    pub(crate) fn plan_web_submission(
        &self,
        endpoint: &inference::Endpoint,
        text: &str,
    ) -> Result<WebTurn> {
        let plan = self.web_plan(endpoint)?;
        // Reject unavailable tools or destinations before creating a turn.
        // bind_web checks again against the actual stored body and peer.
        plan.checked_intent(text)?;
        Ok(plan)
    }

    pub(crate) fn start_web(
        &mut self,
        req: store::Request,
        endpoint: inference::Endpoint,
        plan: WebTurn,
    ) {
        let ticket = req.ticket;
        let Some(db) = &mut self.local else { return };
        if let Err(e) = self.host.bind_web(db, ticket, &plan) {
            // A socket may have changed during begin_web. No worker owns this
            // ticket, so always retire it here, even if the UI queue is full.
            req.cancel.store(true, std::sync::atomic::Ordering::Release);
            if let Err(error) = db.finish(ticket, Err(e)) {
                db.discard_cancelled_ticket(ticket);
                self.notice = error;
            }
            return;
        }
        self.run_with_tools(req, endpoint, plan.tools, self.chosen.clone());
    }

    pub(crate) fn web_active(&self) -> bool {
        self.local
            .as_ref()
            .and_then(|db| db.ticket_for(db.selected))
            .and_then(|ticket| self.host.live.get(&ticket))
            .is_some_and(Live::desktop_web)
    }

    pub(crate) fn web_open(&self) -> bool {
        self.host
            .web_draft
            .as_ref()
            .is_some_and(|draft| draft.thread == self.id())
            && self.local.is_some()
            && !self.linked()
    }

    pub(crate) fn reset_edited_web_draft(&mut self, cx: &App) {
        if let Some(draft) = &self.host.web_draft
            && let Some(question) = &draft.question
            && self.input.read(cx).value().as_str() != question
        {
            self.host.web_draft = None;
        }
    }

    pub(crate) fn market_current(&self, text: &str) -> bool {
        self.host.web_draft.as_ref().is_some_and(|draft| {
            draft.current && draft.thread == self.id() && draft.question.as_deref() == Some(text)
        })
    }

    pub(crate) fn toggle_market_current(&mut self, text: &str) {
        if market::source(text) == MarketSource::Missing {
            let mut draft = Draft::new(self.id(), text);
            draft.current = !self.market_current(text);
            self.host.web_draft = Some(draft);
        }
    }

    pub(crate) fn can_send_web(&self, text: &str) -> bool {
        let ready = self.web_ready();
        ready.ready()
            && match market::source(text) {
                MarketSource::Missing => self.market_current(text),
                MarketSource::InvalidAddress => false,
                MarketSource::Address => ready == Ready::Browser,
                _ => true,
            }
    }

    pub(crate) fn submit_web(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Chat && self.local.is_some() && !self.linked() {
            let text = self.input.read(cx).value();
            if market::source(&text) != MarketSource::Other && !self.can_send_web(&text) {
                return;
            }
            self.submit_reviewed(false, w, cx, None, crate::Delivery::Chrome);
        }
    }
}

#[cfg(test)]
#[path = "desktop_web/tests.rs"]
mod lifecycle;

#[cfg(test)]
mod tests {
    use super::{Ready, Receipts, suggests_web};
    use crate::{Page, host::wire, store::private_test_dir, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, px, test::TestWindowExt};
    use serde_json::json;

    #[test]
    fn task_window_toggle_preserves_explicit_target_and_removes_no_other_text() {
        let raw = "打开 GitHub，查看今日动态";
        let selected = super::switch_window(raw).unwrap();
        assert!(super::Intent::desktop(&selected).task_window());
        assert_eq!(super::switch_window(&selected).as_deref(), Some(raw));
        assert!(super::switch_window("总结当前网页").is_none());
        assert!(super::Intent::panel("在任务窗口点击链接", &[], true, true).is_err());
    }

    #[test]
    fn click_and_read_requires_the_right_action_then_nonempty_text_on_the_same_tab() {
        let intent = super::Intent::detect("点击当前网页里的 Apply 按钮，然后读取结果").unwrap();
        let r = Receipts::for_intent(Some(&intent));
        let success = Ok(json!({"success":true}));
        let read = |id, text: &str| Ok(json!({"success":true,"data":{"text":text,"tab_id":id}}));
        r.observe("get_page_text", Some(4), &read(4, "before"));
        r.observe("scroll", Some(4), &success);
        assert!(!r.has_success());
        r.observe("click", Some(4), &success);
        r.observe("get_page_text", Some(4), &read(4, ""));
        r.observe("get_page_text", Some(9), &read(9, "wrong"));
        assert!(!r.has_success());
        r.observe("get_page_text", Some(4), &read(4, "after"));
        assert!(r.has_success());
        r.observe("click", Some(4), &success);
        assert!(!r.has_success());
    }

    #[test]
    fn prose_is_neither_authority_nor_evidence() {
        assert!(suggests_web("  使用 Computer Use 查看前三项"));
        assert!(suggests_web("通过 computer_use 查看页面"));
        assert!(!suggests_web("请解释 computer use 的含义"));
        assert!(!suggests_web("普通问题"));
        let r = Receipts::default();
        assert!(!r.has_success());
        assert!(r.finish(Ok(())).unwrap_err().contains("没有请求工具"));
        r.observe("list_tabs", None, &Ok(json!({"success":false})));
        assert!(r.finish(Ok(())).unwrap_err().contains("未取得"));
        r.observe("list_tabs", None, &Ok(json!({"success":true})));
        assert!(r.has_success());
        assert_eq!(r.finish(Ok(3)), Ok(3));
        assert!(
            r.finish::<()>(Err("已断开".into()))
                .unwrap_err()
                .contains("已断开")
        );
        r.observe(
            "list_tabs",
            None,
            &Ok(json!({"success":false,"error_code":"user_denied"})),
        );
        assert!(!r.has_success());
        assert!(r.finish(Ok(())).unwrap_err().contains("已拒绝"));
    }

    #[gpui_kit::test]
    fn market_ask_waits_for_a_source_even_when_chrome_is_ready(cx: &mut TestAppContext) {
        let (window, app) = fixture(cx, true);
        let temp = private_test_dir();
        let (server, _socket, peer, _rx) = wire::fixture::paired(temp.path(), false);
        cx.update_window(window, |_, w, cx| {
            let text = "帮我查看下今天大盘运行情况";
            app.update(cx, |s, cx| {
                s.page(Page::Settings, w, cx);
                s.model.update(cx, |e, cx| e.set_value("mock-model", w, cx));
                s.settings(true, w, cx);
                s.page(Page::Chat, w, cx);
                s.host.server = Some(server);
                s.host.peers.insert(peer);
                s.host.browser.connect(peer, "panel", "first");
                s.toggle_host_tools();
                assert_eq!(s.web_ready(), Ready::Browser);
            });
            w.render_frame(cx);
            w.click("composer", cx);
            w.input(text, cx);
            w.click("submit", cx);
            w.render_frame(cx);
            assert!(app.read(cx).web_open());
            assert_eq!(w.find("submit").disabled(), Some(true));
            for id in [
                "web-market-current",
                "web-text-only",
                "web-action",
                "composer",
                "submit",
            ] {
                let el = w.find(id);
                let b = el.bounds();
                assert!(
                    el.visible()
                        && b.top() >= px(0.)
                        && b.bottom() <= px(460.)
                        && b.right() <= px(440.),
                    "{id} {b:?}"
                );
            }
            app.update(cx, |s, cx| {
                s.submit(false, w, cx);
                assert_eq!(s.input.read(cx).value().as_str(), text);
                assert!(!s.sending());
                assert_eq!(s.count(), 0);
            });
            w.click("web-market-current", cx);
            w.render_frame(cx);
            assert!(!w.find("submit").disabled().unwrap_or(false));
            app.update(cx, |s, cx| {
                let draft = s.input.read(cx).value();
                assert_eq!(draft.as_str(), text);
                assert!(s.market_current(text));
                let plan = s
                    .plan_web_submission(&s.active_endpoint().unwrap(), text)
                    .unwrap();
                assert_eq!(
                    plan.checked_intent(text).unwrap().goal,
                    super::Goal::Current
                );
                assert!(plan.checked_intent("其他问题").is_err());
                assert!(!s.sending());
                assert_eq!(s.count(), 0);
            });
            w.click("web-market-current", cx);
            w.render_frame(cx);
            assert_eq!(w.find("submit").disabled(), Some(true));
            w.click("web-market-current", cx);
            w.render_frame(cx);
            w.click("composer", cx);
            w.input("，不用联网", cx);
            assert!(app.read(cx).input.read(cx).value().contains("不用联网"));
        })
        .unwrap();
        // Deliver the input change subscription before the next frame.
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            assert!(!app.read(cx).web_open());
            app.update(cx, |s, cx| {
                s.fresh(w, cx);
                assert!(!s.web_open());
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn explicit_web_turn_needs_a_model_one_panel_and_authorization(cx: &mut TestAppContext) {
        let (window, app) = fixture(cx, true);
        let temp = private_test_dir();
        let (server, _socket, peer, rx) = wire::fixture::paired(temp.path(), false);
        cx.update_window(window, |_, w, cx| {
            let text = "使用 Computer Use 查看前三项";
            w.render_frame(cx);
            w.click("composer", cx);
            w.input(text, cx);
            w.click("submit", cx);
            w.render_frame(cx);
            assert!(app.read(cx).web_open());
            assert_eq!(w.find("web-action").label(), Some("选择模型"));
            for id in [
                "web-action",
                "web-text-only",
                "submit",
                "web-turn",
                "choose",
                "composer",
            ] {
                let el = w.find(id);
                let b = el.bounds();
                assert!(
                    el.visible()
                        && b.top() >= px(0.)
                        && b.bottom() <= px(460.)
                        && b.right() <= px(440.),
                    "{id} {b:?}"
                );
            }
            app.update(cx, |s, cx| {
                assert_eq!(s.count(), 0);
                s.page(Page::Settings, w, cx);
                s.model.update(cx, |e, cx| e.set_value("mock-model", w, cx));
                s.settings(true, w, cx);
                s.page(Page::Chat, w, cx);
                assert_eq!(s.web_ready(), Ready::Connect);
                s.submit_web(w, cx);
                assert_eq!(s.input.read(cx).value().as_str(), text);
                s.host.server = Some(server);
                s.host.peers.insert(peer);
                s.host.browser.connect(peer, "panel", "first");
                assert_eq!(s.web_ready(), Ready::Enable);
                s.submit_web(w, cx);
                assert!(!s.host.tools);
                assert_eq!(s.count(), 0);
                assert_eq!(s.input.read(cx).value().as_str(), text);
            });
            w.render_frame(cx);
            assert_eq!(w.find("submit").disabled(), Some(true));
            w.click("web-action", cx);
            w.render_frame(cx);
            assert!(!w.find("submit").disabled().unwrap_or(false));
            app.update(cx, |s, cx| {
                assert_eq!(s.web_ready(), Ready::Browser);
                assert_eq!(s.count(), 0);
                let dest = s.active_endpoint().unwrap();
                let plan = s.web_plan(&dest).unwrap();
                assert_eq!(plan.peer, peer);
                assert!(plan.remote.is_none());
                assert!(
                    plan.tools
                        .iter()
                        .any(|t| t["function"]["name"] == "get_page_text")
                );
                assert_eq!(plan.tools, crate::host::browser::tools());
                let (_second, other) =
                    wire::fixture::connect(s.host.server.as_ref().unwrap(), &rx, false);
                assert_eq!(s.web_ready(), Ready::Connect);
                s.host.peers.insert(other);
                s.host.browser.connect(other, "panel", "other");
                assert_eq!(s.web_ready(), Ready::Connect);
                s.submit_web(w, cx);
                assert_eq!(s.input.read(cx).value().as_str(), text);
                assert_eq!(s.count(), 0);
                s.fresh(w, cx);
                assert!(!s.web_open());
            });
        })
        .unwrap();
    }
}
