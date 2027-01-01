//! A single, explicitly requested browser turn from the native composer.
//! The Chrome panel routes confirmations. It does not own the editor or grant
//! access to its cruise, workspace, MCP, apps, fleet, or queued instructions.
use super::*;
use std::cell::Cell;
pub(super) mod steps;

#[cfg(target_os = "macos")]
pub(crate) use super::web_intent::suggests_app;
use super::web_intent::{Goal, Intent};

const NOT_CONNECTED: &str =
    "在桌面「设置 → 浏览器扩展」点「重连扩展」，再打开已配对的 Chrome 侧栏。问题会留在这里。";
const NO_MODEL: &str = "请先选择支持工具调用的模型。";
const TOOLS_OFF: &str = "启用后，主窗口、快速对话和已配对侧栏可申请使用浏览器工具。";
const READ_OFF: &str =
    "在「设置 → 浏览器扩展」核对本次远程模型，按需允许申请远程网页阅读或逐次确认操作浏览器。";

pub(crate) fn suggests_web(text: &str) -> bool {
    Intent::detect(text).is_some()
}

pub(crate) fn needs_chrome(text: &str, automatic: bool) -> bool {
    Intent::desktop_request(text).is_some_and(|intent| !automatic || intent.browser_bound())
}

pub(crate) fn switch_window(text: &str) -> Option<String> {
    let text = text.trim();
    if let Some(instruction) = text.strip_prefix("在任务窗口") {
        return Some(instruction.trim_start().into());
    }
    if text.is_empty() {
        return Some("在任务窗口打开 ".into());
    }
    Intent::desktop_request(text)?.target?;
    Some(format!("在任务窗口{text}"))
}

#[derive(Default)]
pub(super) struct Receipts {
    success: Cell<bool>,
    denied: Cell<bool>,
    failed: Cell<bool>,
    observed: Cell<bool>,
    acted: Cell<Option<u64>>,
    readback_only: Cell<bool>,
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
                        let acted =
                            matches!(name, "click" | "dblclick" | "navigate" | "activate_link")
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
                    Some(Goal::Open) => matches!(name, "create_tab" | "navigate" | "activate_link"),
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
    pub(super) fn readback_only(&self) -> bool {
        self.readback_only.get()
    }
    // Only a verified open can reach this checkpoint. Re-use the original
    // budget and approval checks, and never imply that a write is permitted.
    pub(super) fn window_checkpoint(&self, round: usize, tab: u64) -> inference::FinalResponseGate {
        use inference::FinalResponseGate::{Commit, Replan};
        if self.denied()
            || self.failed.get()
            || self.has_success()
            || self.readback_only()
            || !matches!(self.goal, Some(Goal::Act { readback: true, .. }))
        {
            return Commit;
        }
        let pending = if self.acted.get() == Some(tab) {
            self.readback_only.set(true);
            format!(
                "宿主核对：已收到标签页 {tab} 的操作回执，尚未读回结果。只可调用 get_page_text，tabId={tab}。不得重复点击、填写或提交。依据正文说明结果，不确定时明确说明待核实。"
            )
        } else if round == 1 && self.acted.get().is_none() {
            format!(
                "宿主核对：仅已打开指定的任务窗口，尚未观察页面。请先调用 get_interactive_snapshot，tabId={tab}，仅处理原请求。若需要登录、授权或目标不明确，停止并说明。"
            )
        } else {
            return Commit;
        };
        Replan {
            approval_wait: std::time::Duration::ZERO,
            injected_user_message: Some(pending),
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
        let answer = result.map_err(|e| {
            if e == crate::inference::OUTCOME_UNKNOWN_NOTICE
                || e == crate::store::diagnostics::OUTCOME_UNKNOWN_STOP
            {
                crate::store::diagnostics::OUTCOME_UNKNOWN_STOP.to_owned()
            } else {
                format!("网页任务中断 · {e}")
            }
        })?;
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
    pub(crate) background: bool,
    peer: u64,
    epoch: u64,
    remote: Option<remote_read::Grant>,
    remote_browser: Option<remote_read::Grant>,
    single_tab_granted: bool,
    tools: Vec<Value>,
}

impl WebTurn {
    // Apply the explicit choice to the intent, not to the user's draft.
    // Check again against the actual stored instruction when binding the run.
    fn intent(&self, text: &str) -> Result<Intent> {
        let intent = Intent::desktop(text);
        if self.background || text.trim().starts_with("在任务窗口") {
            if super::research::offline(text) || intent.target.is_none() {
                return Err("后台窗口需要明确的打开指令，例如「打开 https://example.com/，读取正文」。要使用已有网页，请改选「当前页」。".into());
            }
            return intent.in_task_window();
        }
        Ok(intent)
    }
}

#[cfg(test)]
impl WebTurn {
    pub(crate) fn tools_for_test(&self) -> &[Value] {
        &self.tools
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
            || plan
                .remote_browser
                .is_some_and(|grant| self.remote_browser_grant(plan.peer) != Some(grant))
        {
            return Err("网页任务的连接或授权已变化。".into());
        }
        let turn = db.host_turn(ticket)?;
        let body = turn.user["content"].as_str().unwrap_or_default();
        let intent = plan.intent(body)?;
        let single_tab_live = plan.single_tab_granted
            || self
                .browser
                .has_live_single_tab_grant(plan.peer, &turn.thread);
        intent.check_with_single_tab(
            &plan.tools,
            plan.remote.is_none() || plan.remote_browser.is_some(),
            single_tab_live,
        )?;
        self.track(db, ticket, Some(plan.peer), false);
        let run = self
            .live
            .get_mut(&ticket)
            .ok_or("网页任务未能绑定到当前对话。")?;
        run.web_intent = Some(intent);
        run.desktop_web_epoch = Some(plan.epoch);
        run.remote_read = plan.remote;
        run.remote_browser = plan.remote_browser;
        Ok(())
    }
}

impl Workspace {
    pub(crate) fn plan_web_submission(
        &self,
        endpoint: &inference::Endpoint,
        text: &str,
    ) -> Result<WebTurn> {
        let mut plan = self.web_plan(endpoint)?;
        plan.background = self.background_web_selected();
        self.validate_web_plan(plan, text)
    }

    pub(super) fn quick_web_plan(
        &self,
        endpoint: &inference::Endpoint,
        thread: &str,
        text: &str,
    ) -> Result<WebTurn> {
        self.validate_web_plan(self.web_plan_for(endpoint, Some(thread))?, text)
    }

    fn validate_web_plan(&self, plan: WebTurn, text: &str) -> Result<WebTurn> {
        // Reject unavailable actions while the user can still edit the draft.
        // bind_web rechecks permissions against the stored turn and live peer.
        plan.intent(text)?.check_with_single_tab(
            &plan.tools,
            plan.remote.is_none() || plan.remote_browser.is_some(),
            plan.single_tab_granted,
        )?;
        Ok(plan)
    }

    pub(super) fn reap_web_connections(&mut self, cx: &mut Context<Self>) {
        // Always run the comprehensive non-blocking disconnect sweep before
        // entering SQLite teardown so sidepanel/research workers on a dropped
        // peer never wait behind a contending desktop-web reaper (`R16-P1-03`).
        self.sweep_disconnected_cancels(None);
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
        // Signal all stale desktop-web tickets non-blockingly BEFORE any SQLite teardown
        // can contend on locks (`R15-P1-03`, `R24-P1-04`).
        if let Some(db) = self.local.as_ref() {
            for &(ticket, _) in &stale {
                db.signal_stop_ticket(ticket);
                self.host
                    .op_ledger
                    .claim_in_flight_uncertain_in_memory(Some(ticket));
            }
        }
        let mut any_deferred = false;
        for (ticket, row) in stale {
            // Use nonblocking terminal settlement (`R24-P1-04`) so an unrelated stale
            // desktop-web ticket can NEVER stall `host_event` (e.g. an incoming authenticated
            // `task_loop.stop` or `chat.abort`) behind SQLite's 5-second busy timeout!
            match self.abort_host_turn(ticket, row, None, true, true) {
                Err(e) if e == "stale_ticket" => (),
                Err(e) if e.contains("database is locked") || e.contains("database is busy") => {
                    any_deferred = true;
                }
                Err(_) => {
                    self.notice =
                        "扩展已断开，任务的停止状态未能保存或核实。请重新打开会话检查。".into()
                }
                Ok(()) => (),
            }
            if self.notice.is_empty() && self.local.as_ref().is_some_and(|db| db.selected == row) {
                self.notice = "Chrome 连接已变化，网页任务已停止。请只保留一个已配对侧栏。".into();
            }
        }
        if any_deferred {
            self.ensure_deferred_flush_if_needed(cx);
        }
        self.refresh_nonblocking(cx);
        if !any_deferred
            && !self
                .local
                .as_ref()
                .is_some_and(Store::is_write_busy_nonblocking)
        {
            self.sync_list(false, cx);
        }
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
        } else if self.remote_browser_enabled() {
            Ready::Browser
        } else if self.remote_read_enabled() {
            Ready::Read
        } else {
            Ready::Remote
        }
    }

    pub(crate) fn web_plan(&self, endpoint: &inference::Endpoint) -> Result<WebTurn> {
        self.web_plan_for(endpoint, None)
    }

    fn web_plan_for(&self, endpoint: &inference::Endpoint, quick: Option<&str>) -> Result<WebTurn> {
        let state = self.web_ready();
        if !state.ready() {
            return Err(state.hint().into());
        }
        let (peer, epoch) = self.host.web_connection().ok_or(NOT_CONNECTED)?;
        let db = self.local.as_ref().ok_or("请先打开本机工作区。")?;
        let row_id = match quick {
            Some("") => 0,
            Some(thread) => db.host_id(thread, false)?,
            None => db.selected,
        };
        let mut thread_public: Option<String> = None;
        let row = if row_id != 0 {
            let id = db.public_id(row_id)?;
            self.host
                .browser
                .gate(peer, &id)
                .map_err(|_| "请先将对话交还侧栏。")?;
            thread_public = Some(id);
            db.host_row(row_id)?
        } else if quick.is_some() {
            json!({})
        } else {
            db.draft_materials()?.unwrap_or_else(|| json!({}))
        };
        if row["execution_policy"]
            .as_str()
            .is_some_and(|p| p != "default")
        {
            return Err("当前对话有专属执行策略，请回到原侧栏。".into());
        }
        let (remote, remote_browser, mut tools) =
            if endpoint.provider() == inference::Provider::Local && state == Ready::Browser {
                (None, None, self.host.browser.tools_for_peer(peer))
            } else if self.remote_browser_enabled()
                && state == Ready::Browser
                && (row["config_override"].is_null() || row["config_override"] == json!({}))
                && self.active_endpoint()?.same_connection(endpoint)
            {
                (
                    None,
                    Some(self.host.remote_browser_grant(peer).ok_or(READ_OFF)?),
                    self.host.browser.tools_for_peer(peer),
                )
            } else if state == Ready::Read
                && (row["config_override"].is_null() || row["config_override"] == json!({}))
                && self.active_endpoint()?.same_connection(endpoint)
            {
                (
                    Some(self.host.reader(peer).ok_or(READ_OFF)?),
                    None,
                    remote_read::definitions_for_peer(&self.host.browser, peer),
                )
            } else {
                return Err("接收模型已变化，请重新核对。".into());
            };
        tools.retain(|v| {
            v["function"]["name"]
                .as_str()
                .is_some_and(|n| store::packs::permits(&row, n))
        });
        let single_tab_granted = thread_public
            .as_deref()
            .is_some_and(|id| self.host.browser.has_live_single_tab_grant(peer, id));
        if !single_tab_granted && !tools.iter().any(|t| t["function"]["name"] == "list_tabs") {
            return Err("当前模板未允许列出 Chrome 标签页，且未授权单标签页。请授权单标签页或改用不限制网页工具的对话。".into());
        }
        Ok(WebTurn {
            background: false,
            peer,
            epoch,
            remote,
            remote_browser,
            single_tab_granted,
            tools,
        })
    }

    pub(crate) fn start_web(
        &mut self,
        req: store::Request,
        endpoint: inference::Endpoint,
        plan: WebTurn,
        surface: crate::host::research::ResearchSurface,
        suggested: bool,
    ) {
        let ticket = req.ticket;
        let Some(db) = &mut self.local else { return };
        if let Err(e) = self.host.bind_web(db, ticket, &plan) {
            // A socket may have changed during begin_web. No worker owns this
            // ticket, so commit the exact bind error BEFORE setting `req.cancel`
            // (so `Store::finish_inner` preserves the bind failure reason instead
            // of overwriting it with generic `"已停止生成"`), then mark cancelled.
            let finish_res = db.finish(ticket, Err(e));
            req.cancel.store(true, std::sync::atomic::Ordering::Release);
            if let Err(error) = finish_res {
                db.discard_cancelled_ticket(ticket);
                self.notice = error;
            }
            return;
        }
        let entry_surface = surface.entry_surface();
        let routing_reason = if suggested {
            crate::store::diagnostics::RoutingReason::ChromeSuggested
        } else {
            crate::store::diagnostics::RoutingReason::ChromeExplicitOrBound
        };
        if let Some(run) = self.host.live.get_mut(&ticket) {
            run.entry_surface = entry_surface;
            run.delivery_mode = crate::store::diagnostics::DeliveryMode::Chrome;
            run.routing_reason = routing_reason;
        }
        let _ = db.record_diagnostic(
            Some(ticket),
            &crate::store::diagnostics::DiagnosticEvent {
                entry_surface,
                delivery_mode: crate::store::diagnostics::DeliveryMode::Chrome,
                routing_reason,
                stage: crate::store::diagnostics::DiagnosticStage::Route,
                toolset_version: "v1",
                provider: endpoint.provider().protocol(),
                round: 0,
                error_code: "none",
                tool_category: "none",
                tool_name_for_digest: None,
            },
        );
        self.run_with_tools(req, endpoint, plan.tools, self.chosen.clone());
    }

    pub(crate) fn web_active(&self) -> bool {
        self.local
            .as_ref()
            .and_then(|db| db.ticket_for(db.selected))
            .and_then(|ticket| self.host.live.get(&ticket))
            .is_some_and(Live::desktop_web)
    }

    pub(crate) fn background_web_selected(&self) -> bool {
        self.web_open() && self.host.task_window_for.as_deref() == Some(self.id().as_str())
    }

    pub(crate) fn web_open(&self) -> bool {
        self.host
            .web_draft
            .as_ref()
            .is_some_and(|(id, _)| id == self.id().as_str())
            && self.local.is_some()
            && !self.linked()
    }

    pub(crate) fn submit_web(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Chat && self.local.is_some() && !self.linked() {
            self.submit_reviewed(false, w, cx, None, crate::Delivery::Chrome);
        }
    }
}

#[cfg(test)]
mod quick_tests;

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
    fn early_answer_can_only_request_the_missing_step_and_cannot_replay_a_click() {
        use crate::inference::FinalResponseGate::{Commit, Replan};
        let intent = super::Intent::act_for_test(true);
        let receipts = Receipts::for_intent(Some(&intent));
        assert!(matches!(receipts.window_checkpoint(1, 4), Replan { .. }));
        assert!(matches!(receipts.window_checkpoint(2, 4), Commit));
        receipts.observe("click", Some(4), &Ok(json!({"success":true})));
        assert!(matches!(receipts.window_checkpoint(3, 5), Commit));
        assert!(matches!(receipts.window_checkpoint(3, 4), Replan { .. }));
        assert!(receipts.readback_only());
        assert!(matches!(receipts.window_checkpoint(4, 4), Commit));
        receipts.observe(
            "get_page_text",
            Some(4),
            &Ok(json!({"success":true,"data":{"tab_id":4,"text":"receipt"}})),
        );
        assert!(receipts.has_success());
        let denied = Receipts::for_intent(Some(&intent));
        denied.observe(
            "get_interactive_snapshot",
            Some(4),
            &Ok(json!({"success":false,"error_code":"user_denied"})),
        );
        assert!(matches!(denied.window_checkpoint(1, 4), Commit));
    }
    #[test]
    fn dedicated_turn_rejects_missing_ambiguous_and_current_tab_destinations() {
        let plan = super::WebTurn {
            background: true,
            peer: 1,
            epoch: 1,
            remote: None,
            remote_browser: None,
            single_tab_granted: false,
            tools: vec![],
        };
        for text in [
            "总结当前页",
            "打开",
            "打开 https://example.com/ 和 https://example.org/",
            "列出标签页",
        ] {
            assert!(plan.intent(text).is_err(), "{text}");
        }
        let task = plan.intent("打开 https://example.com/，读取正文").unwrap();
        assert!(task.task_window());
        assert_eq!(task.target.unwrap().address(), "https://example.com/");
    }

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
                assert_eq!(plan.tools, s.host.browser.tools_for_peer(peer));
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
