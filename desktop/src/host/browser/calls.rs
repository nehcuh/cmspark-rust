use super::{
    Events, error,
    tools::{Catalog, PageScope, Request, tab_id},
};
use async_channel::{Receiver, Sender, bounded};
use chrono::Utc;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use uuid::Uuid;

mod outbound;
const MAX_ACTIVE: usize = 32;
const EXECUTE: Duration = Duration::from_secs(15);
const DRAIN: Duration = Duration::from_secs(30);

type Reply = Result<Value, String>;
pub(in crate::host) type Dispatch = (Events, Receiver<Reply>);

enum Phase {
    Confirm(String),
    Execute,
    // No worker, preview, input, or other payload is retained after cancellation.
    Drain,
}

struct Pending {
    peer: u64,
    thread: String,
    tab: Option<u64>,
    invalidated: std::collections::HashSet<u64>,
    phase: Phase,
    start: Instant,
    deadline: Instant,
    work: Option<(Request, Sender<Reply>)>,
}

impl Pending {
    fn local(&self) -> bool {
        // Drain has no work left, but still holds a real browser tab.
        self.work
            .as_ref()
            .is_some_and(|(req, _)| req.local.is_some())
    }

    fn expired(&self, now: Instant) -> bool {
        self.deadline <= now || self.work.as_ref().is_some_and(|(_, tx)| tx.is_closed())
    }

    fn matches(&self, peer: u64, confirm: bool) -> bool {
        self.peer == peer && matches!(self.phase, Phase::Confirm(_)) == confirm
    }

    fn lock(&self, now: Instant, ms: i64) -> Option<Value> {
        let state = match self.phase {
            Phase::Confirm(_) => "SOFT_RESERVED",
            Phase::Execute => "HARD_HELD",
            Phase::Drain => "FORCE_RELEASING",
        };
        let start = ms - now.saturating_duration_since(self.start).as_millis() as i64;
        let end = ms + self.deadline.saturating_duration_since(now).as_millis() as i64;
        Some(
            json!({"tab_id":self.tab?, "state":state, "holder_thread_id":self.thread,
            "renewed_at":start, "idle_deadline":end, "hard_max_deadline":end,"lease_expires_at":end}),
        )
    }
}

#[derive(Default)]
pub(super) struct Calls {
    pub(super) memory: super::site::Memory,
    pub(super) approved: Option<super::super::fleet::Command>,
    pending: BTreeMap<String, Pending>,
    catalogs: BTreeMap<String, Catalog>,
}

fn automatic_tier(req: &Request) -> Option<crate::host::cruise::Tier> {
    use crate::host::cruise::Tier::{Browser, Full, Protocol};
    if req.capture.is_some() {
        return None;
    }
    if let Some(read) = req.local {
        return matches!(read, super::library::Read::Current).then_some(Full);
    }
    match req.name {
        "get_page_text" if req.params.get("review_comparison").is_none() => Some(Browser),
        "list_tabs"
        | "get_visible_page_structure"
        | "get_interactive_snapshot"
        | "get_element_info"
        | "wait_for"
        | "scroll"
        | "scroll_to"
        | "press_key"
        | "create_tab"
        | "close_tab"
        | "hover" => Some(Browser),
        "navigate" if req.params["open_article"] == true || req.mailto() => Some(Protocol),
        "navigate" => Some(Browser),
        "click" | "dblclick" | "select_option" | "drag_and_drop" | "type" | "fill_form" => {
            Some(Full)
        }
        _ => None,
    }
}

impl Calls {
    #[cfg(test)]
    pub fn dispatch(
        &mut self,
        peer: u64,
        thread: &str,
        tool: &str,
        args: Value,
    ) -> Result<Dispatch, String> {
        self.dispatch_scoped(peer, thread, tool, args, None, None)
    }
    pub fn dispatch_scoped(
        &mut self,
        peer: u64,
        thread: &str,
        tool: &str,
        args: Value,
        authority: Option<crate::host::cruise::Authority<'_>>,
        intent: Option<&crate::host::web_intent::Intent>,
    ) -> Result<Dispatch, String> {
        if self
            .catalogs
            .get(thread)
            .is_some_and(|c| c.outbound.is_some())
        {
            return Err("此页面属于外部助手任务，请重新选择。".into());
        }
        let catalog = self.catalogs.get(thread).filter(|c| c.peer == peer);
        let mut req = Request::new(catalog, tool, args)?;
        let pin = intent.and_then(|i| i.source.as_ref());
        if let Some(source) = pin
            && req.name != "list_tabs"
            && req.local.is_none()
        {
            if req.navigation_key.as_ref() != Some(source) || req.name == "create_tab" {
                return Err("请回到发送消息时的网页，重新核对目标。".into());
            }
            req.page_scope = PageScope::Current;
        }
        if intent.is_some_and(|i| i.task_window()) {
            if !crate::host::web_intent::window_tool(req.name) || req.tab.is_none() {
                return Err("任务窗口仅限操作已核对的网页。".into());
            }
            req.page_scope = PageScope::Task;
            req.preview
                .insert_str(0, "独立任务窗口 · 共用 Chrome 账号与站点数据\n");
        }
        if intent.is_some_and(|i| i.goal == crate::host::web_intent::Goal::Current)
            || pin.is_some() && req.name == "list_tabs"
        {
            match req.name {
                "list_tabs" => {
                    req.preview = "核对 Chrome 当前窗口的活动网页。仅使用标签编号与来源定位页面，不发送其他标签。".into();
                    req.navigation_key = pin.cloned();
                }
                "get_page_text" if req.params.get("review_comparison").is_none() => {}
                _ => return Err("本次仅读取当前网页。".into()),
            }
            req.params["current_only"] = json!(true);
        }
        self.enqueue(peer, thread, req, authority)
    }

    pub(super) fn open_requested(
        &mut self,
        peer: u64,
        thread: &str,
        target: &crate::host::web_intent::Target,
    ) -> Result<Dispatch, String> {
        if self
            .catalogs
            .get(thread)
            .is_some_and(|c| c.outbound.is_some())
        {
            return Err("此页面属于外部助手任务，请重新选择。".into());
        }
        // Never consume a cruise ticket here, even for a previously seen site.
        self.enqueue(peer, thread, Request::requested(target), None)
    }

    fn enqueue(
        &mut self,
        peer: u64,
        thread: &str,
        req: Request,
        authority: Option<crate::host::cruise::Authority<'_>>,
    ) -> Result<Dispatch, String> {
        if self.pending.values().any(|p| p.thread == thread) {
            return Err("本对话已有操作等待处理，请先完成或停止。".into());
        }
        let catalog = self.catalogs.get(thread).filter(|c| c.peer == peer);
        let allowed_site = authority.as_ref().is_some_and(|auth| {
            let source = req
                .tab
                .and_then(|id| catalog?.tabs.get(&id))
                .map(|t| t.origin.as_str());
            // Repeat the origin check on the normalized destination, even
            // when Request::new has already required a known HTTPS origin.
            let target = match req.name {
                "create_tab" => req.params["url"].as_str(),
                "navigate" if !req.mailto() => req.params["target_url"].as_str(),
                _ => None,
            };
            auth.state.within_scope(source, target)
        });
        let local = req.local.is_some();
        if self.pending.values().filter(|p| p.local() == local).count() >= MAX_ACTIVE {
            return Err(if local {
                "等待本机确认的任务过多，请先完成或停止。"
            } else {
                "已有浏览器操作等待处理，请先完成或停止。"
            }
            .into());
        }
        if let Some(tab) = req.tab {
            // Sockets have no trustworthy profile identifier. A reconnect or
            // another authenticated socket may refer to the same Chrome tab.
            // Serialize collisions conservatively, even during confirmation.
            if self.pending.values().any(|p| p.tab == Some(tab)) {
                return Err("该标签页正在确认、执行或等待已停止操作的回执，请稍后重试。".into());
            }
            if let Some(page) = catalog.and_then(|c| c.tabs.get(&tab)) {
                self.memory
                    .check(thread, &page.origin, &req, page.isolated_controls)?;
            }
            for c in self.catalogs.values_mut() {
                if let Some(t) = c.tabs.get_mut(&tab) {
                    t.snapshot = None;
                    if req.name == "close_tab" {
                        t.forget_claim();
                    }
                }
            }
        } else if req.local.is_none() {
            self.catalogs.remove(thread);
            let acquiring = self
                .pending
                .values()
                .filter(|p| p.tab.is_none() && !p.local())
                .count();
            if self.catalogs.len() + acquiring >= MAX_ACTIVE {
                return Err("当前打开的浏览器列表过多，请先结束其他任务。".into());
            }
        }
        let now = Instant::now();
        let timeout = req.deadline.saturating_duration_since(now).as_millis();
        if timeout == 0 {
            return Err("确认已超时，请重新观察页面。".into());
        }
        let (tx, rx) = bounded(1);
        // Classify only the validated request. Explicit approvals keep their
        // one-shot nonce and all responses use the same tab/receipt checks.
        if let Some(auth) = authority
            && req.outbound.is_none()
            && allowed_site
            && let Some(required) = automatic_tier(&req)
            && auth
                .state
                .consume(peer, Some(auth.ticket), required, &auth.live)
        {
            if let Some(read) = req.local {
                let _ = tx.try_send(read.run(auth.db, thread, &req.params));
                return Ok((vec![], rx));
            }
            let p = Pending {
                peer,
                thread: thread.into(),
                tab: req.tab,
                invalidated: Default::default(),
                phase: Phase::Execute,
                start: now,
                deadline: req.deadline,
                work: None,
            };
            return Ok((vec![self.issue(p, req, tx, now)], rx));
        }
        if req.mailto() {
            return Err("仅在桌面端批准「全自动+协议」后可使用邮件链接。".into());
        }
        Ok((self.confirm(peer, thread, req, tx, now, timeout), rx))
    }

    fn issue(
        &mut self,
        mut p: Pending,
        req: Request,
        tx: Sender<Reply>,
        now: Instant,
    ) -> (u64, Value) {
        let peer = p.peer;
        // Never reuse the confirmation id or any id supplied by the model.
        let call = Uuid::new_v4().to_string();
        let mut execute = json!({"type":"tool.execute","tool_call_id":call,
                        "tool_name":req.name,"params":req.params});
        match req.page_scope {
            PageScope::Current => execute["bound_current"] = json!(true),
            PageScope::Task => execute["bound_window"] = json!(true),
            PageScope::Standard => {}
        }
        if let Some(outbound) = &req.outbound {
            let _ = outbound.decision.set(super::Decision::Dispatched);
            execute["outbound"] = json!(true);
        }
        if let Some(key) = &req.navigation_key {
            execute["navigation_key"] = json!(key);
        }
        if let Some(scope) = &req.scope {
            execute["locator_scope"] = json!({"scope_id":scope,"thread_id":p.thread});
        }
        if let Some(execution) = &req.execution {
            execute["task_context"] = json!({"execution_id":execution,"thread_id":p.thread});
        }
        p.start = now;
        p.deadline = now + EXECUTE;
        p.phase = Phase::Execute;
        p.work = Some((req, tx));
        self.pending.insert(call, p);
        (peer, execute)
    }

    fn confirm(
        &mut self,
        peer: u64,
        thread: &str,
        req: Request,
        tx: Sender<Reply>,
        now: Instant,
        timeout: u128,
    ) -> Events {
        // MinimalConfirm only shows the tool name. Require the existing Cockpit
        // review with the unabridged preview and a per-request manual code.
        let nonce = Uuid::new_v4().simple().to_string()[..6].to_ascii_uppercase();
        let id = Uuid::new_v4().to_string();
        // Stopping by confirmation ID is atomic. The UI must not send a second
        // abort that could race a new run on the same thread.
        let mut msg = json!({
            "type":"security.confirmation.request", "confirmation_id":id,
            "nonce_challenge":nonce, "tool_name":req.name, "thread_id":thread,
            "atomic_stop":true, "worker_id":thread, "worker_role_label":"浏览器任务",
            "requested_at":Utc::now().to_rfc3339(), "timeout_ms":timeout,
            "dangerous_apis":[req.name], "risk_score":90, "risk_level":"high",
            "risk_category":"browser", "auto_confirm_eligible":false,
            "code_preview":req.preview, "full_preview":req.preview
        });
        if req.params["task_window"] == true || req.page_scope == PageScope::Task {
            msg["browser_task_window"] = json!(true);
        }
        if let Some(assistant) = &req.outbound {
            msg["worker_role_label"] = json!(format!("外部助手 · {}", assistant.name));
        }
        if req.local.is_some() {
            msg["worker_role_label"] = json!("本机资料");
            msg["risk_category"] = json!("local_read");
        }
        if matches!(req.local, Some(super::library::Read::Evidence(op)) if op.writes()) {
            msg["worker_role_label"] = json!("记录材料或评语");
            msg["risk_category"] = json!("local_write");
        }
        if matches!(
            req.local,
            Some(super::library::Read::Install | super::library::Read::Experience)
        ) {
            msg["worker_role_label"] = json!("保存到本机资料库");
            msg["risk_category"] = json!("local_write");
        }
        if matches!(req.local, Some(super::library::Read::Fleet)) {
            msg["worker_role_label"] = json!("并行任务");
            msg["risk_category"] = json!("fleet");
        }
        if let Some(tab) = req.tab {
            msg["tab_id"] = json!(tab);
        }
        if let Some(proof) = req
            .capture
            .as_ref()
            .and_then(|review| review.proof.as_ref())
        {
            msg["require_image_review"] = json!(true);
            msg["native_preview"] = proof["ticket"].clone();
        }
        self.pending.insert(
            id,
            Pending {
                peer,
                thread: thread.into(),
                tab: req.tab,
                invalidated: Default::default(),
                phase: Phase::Confirm(nonce),
                start: now,
                deadline: req.deadline,
                work: Some((req, tx)),
            },
        );
        vec![(peer, msg)]
    }

    pub fn stop_target(&self, peer: u64, msg: &Value) -> Option<&str> {
        if msg["type"] != "security.confirmation.response" || msg["stop_thread"] != true {
            return None;
        }
        // A stop can still retire the exact pending turn at its deadline.
        // Never turn a stale confirmation into a stop of a successor.
        let p = self.pending.get(msg["confirmation_id"].as_str()?)?;
        let (_, tx) = p.work.as_ref()?;
        (p.matches(peer, true) && !tx.is_closed()).then_some(p.thread.as_str())
    }
    pub fn confirm_target(&self, peer: u64, msg: &Value) -> Option<(&str, &'static str)> {
        let p = self.pending.get(msg["confirmation_id"].as_str()?)?;
        let (req, _) = p.work.as_ref()?;
        (p.matches(peer, true) && !p.expired(Instant::now())).then_some((&p.thread, req.name))
    }

    #[cfg(test)]
    pub fn handle(&mut self, peer: u64, kind: &str, msg: &Value) -> Events {
        self.handle_with_store(peer, kind, msg, None)
    }
    pub fn handle_with_store(
        &mut self,
        peer: u64,
        kind: &str,
        msg: &Value,
        db: Option<&crate::store::Store>,
    ) -> Events {
        match kind {
            "security.confirmation.response" | "tool.result" => {
                let confirmation = kind == "security.confirmation.response";
                let key = if confirmation {
                    "confirmation_id"
                } else {
                    "tool_call_id"
                };
                let Some(id) = msg[key].as_str() else {
                    return vec![];
                };
                if !self
                    .pending
                    .get(id)
                    .is_some_and(|p| p.matches(peer, confirmation))
                {
                    return vec![];
                }
                // Do not consume legitimate calls on wrong-peer or wrong-kind frames.
                let mut p = self.pending.remove(id).unwrap();
                let Some((mut req, tx)) = p.work.take() else {
                    return vec![];
                }; // drain completed
                let now = Instant::now();
                if let Phase::Confirm(nonce) = &p.phase {
                    let current = msg.get("stop_thread").is_none_or(|v| v == false)
                        && now < p.deadline
                        && !tx.is_closed();
                    let approved = current
                        && msg["approved"] == true
                        && (!req.capture.as_ref().is_some_and(|r| r.proof.is_some())
                            || msg["image_reviewed"] == true)
                        && msg["nonce_response"] == nonce.as_str();
                    let mut out = vec![(
                        peer,
                        json!({"type":"security.confirmation.resolved",
                        "confirmation_id":id,"approved":approved}),
                    )];
                    if !approved {
                        // Only an explicit single refusal may produce a final
                        // tool-free response. Stops and malformed frames fail.
                        let reply = if current && msg["approved"] == false {
                            if let Some(outbound) = &req.outbound {
                                let _ = outbound.decision.set(super::Decision::Denied);
                            }
                            Ok(json!({"success":false,"error_code":"user_denied"}))
                        } else {
                            Err("本次确认未通过，已取消操作。".into())
                        };
                        let _ = tx.try_send(reply);
                        return out;
                    }
                    if matches!(req.local, Some(super::library::Read::Fleet)) {
                        self.approved = Some(super::super::fleet::Command {
                            thread: p.thread,
                            peer,
                            tool: req.name,
                            args: req.params,
                            reply: tx,
                        });
                        return out;
                    }
                    if let Some(read) = req.local {
                        let reply = db
                            .ok_or_else(|| "本机资料不可用。".to_string())
                            .and_then(|db| read.run(db, &p.thread, &req.params));
                        if matches!(
                            read,
                            super::library::Read::Install | super::library::Read::Experience
                        ) && reply.is_ok()
                            && let Some(db) = db
                            && let Ok(list) =
                                db.panel_list(matches!(read, super::library::Read::Install))
                        {
                            out.push((peer, list));
                        }
                        // The panel needs a handle to launch the dedicated report tab.
                        // Never broadcast a report or re-send the original arguments.
                        if matches!(read,super::library::Read::Evidence(op) if op.shows_handle())
                            && let Ok(result) = &reply
                        {
                            let call = Uuid::new_v4().to_string();
                            out.push((
                                peer,
                                json!({"type":"tool.start", "thread_id":p.thread,
                               "tool_call_id":call, "tool_name":req.name,"params":{}}),
                            ));
                            out.push((peer, json!({"type":"tool.result", "thread_id":p.thread,
                               "tool_call_id":call,"tool_name":req.name, "result":{"success":true,"data":{
                               "review_id":result["data"]["review_id"],"identity_state":"requested_only",
                               "coverage":"unknown","review_ready":false,"native_review":true}}})));
                        }
                        let _ = tx.try_send(reply);
                        return out;
                    }
                    out.push(self.issue(p, req, tx, now));
                    out
                } else {
                    if !tx.is_closed() && now < p.deadline {
                        let mut result = req.receipt(
                            msg,
                            peer,
                            &p.thread,
                            p.start,
                            &mut self.catalogs,
                            &p.invalidated,
                        );
                        if let Some(tab) = req.tab
                            && let Some(page) = self
                                .catalogs
                                .get(&p.thread)
                                .filter(|c| c.peer == peer && c.deadline > now)
                                .and_then(|c| c.tabs.get(&tab))
                        {
                            self.memory.record(&p.thread, &page.origin, &req, msg);
                        }
                        if (req.name == "navigate" || (req.name == "close_tab" && result.is_ok()))
                            && let Some(id) = req.tab
                        {
                            if result.is_ok() {
                                self.memory.thaw(&p.thread, id);
                            }
                            self.revoke(id, None, None, false);
                        }
                        if (req
                            .capture
                            .as_ref()
                            .is_some_and(|review| review.proof.is_none())
                            || (req.name == "browser_download"
                                && req.params.get("native_download").is_none()))
                            && let Ok(data) = result
                        {
                            // No picture in a WS confirmation or broadcast. The
                            // Cockpit reads its own preview privately from Chrome.
                            let catalog = &self.catalogs[&p.thread];
                            let tab = data["tabId"].as_u64().expect("validated tab");
                            let origin = &catalog.tabs[&tab].origin;
                            if let Some(review) = &mut req.capture {
                                req.params = json!({"tabId":tab,"native_preview":data["ticket"]});
                                req.preview = review.review(data, tab, origin);
                            } else {
                                req.request_save(&data, tab, origin);
                            }
                            req.deadline = catalog.deadline.min(now + Duration::from_secs(45));
                            let timeout = req.deadline.saturating_duration_since(now).as_millis();
                            if timeout == 0 {
                                let _ = tx.try_send(Err("页面授权已到期。".into()));
                                return vec![];
                            }
                            return self.confirm(peer, &p.thread, req, tx, now, timeout);
                        }
                        if req.outbound.is_none()
                            && matches!(req.name, "create_tab" | "close_tab" | "get_page_text")
                            && let (Ok(value), Some(db), Some(execution)) =
                                (&mut result, db, req.execution.as_deref())
                            && let Err(e) = db.note_page(
                                &p.thread,
                                execution,
                                id,
                                req.name,
                                &mut value["data"],
                                msg["result"]["data"]["threats_removed"]
                                    .as_array()
                                    .is_some_and(Vec::is_empty),
                            )
                        {
                            result = Err(e);
                        }
                        if result
                            .as_ref()
                            .is_ok_and(|value| value["data"].get("approved_comparison").is_some())
                        {
                            result = Err("比较记录未获本机确认。".into());
                        }
                        if tx.try_send(result).is_err() {
                            self.catalogs.remove(&p.thread);
                        }
                    }
                    vec![]
                }
            }
            "fleet.status" => vec![(peer, self.fleet(peer))],
            "tab.force_release" => {
                let Some(tab) = tab_id(&msg["tab_id"]) else {
                    return vec![(peer, error("INVALID_TAB_ID"))];
                };
                let (mut out, count, draining) = self.revoke(tab, Some(peer), None, false);
                out.push((
                    peer,
                    json!({"type":"tab.force_release_result", "tab_id":tab,
                    "rejected_pending":count, "was_draining":draining,"fleet":self.fleet(peer)}),
                ));
                out
            }
            "tab.navigated" => tab_id(&msg["tabId"]).map_or_else(Vec::new, |id| {
                if msg["outbound_only"] == true {
                    self.revoke(id, Some(peer), None, true).0
                } else {
                    self.revoke(id, None, msg["url"].as_str().map(|url| (peer, url)), false)
                        .0
                }
            }),
            _ => vec![],
        }
    }

    pub(super) fn fleet(&self, peer: u64) -> Value {
        let ts = Utc::now();
        let now = Instant::now();
        let locks: Vec<_> = self
            .pending
            .values()
            .filter(|p| p.peer == peer)
            .filter_map(|p| p.lock(now, ts.timestamp_millis()))
            .collect();
        json!({"type":"fleet.status","at":ts.to_rfc3339(),"workers":[],"worker_count":0,
            "locks":locks,"lock_count":locks.len()})
    }

    // A manual release applies only to the caller. Navigation and confirmed
    // closure invalidate all collisions without sharing another peer's fleet.
    fn revoke(
        &mut self,
        tab: u64,
        owner: Option<u64>,
        opening: Option<(u64, &str)>,
        outbound_only: bool,
    ) -> (Events, usize, bool) {
        let applies =
            |peer, outbound| owner.is_none_or(|id| id == peer) && (!outbound_only || outbound);
        for c in self
            .catalogs
            .values_mut()
            .filter(|c| applies(c.peer, c.outbound.is_some()))
        {
            c.tabs.remove(&tab);
        }
        for p in self
            .pending
            .values_mut()
            .filter(|p| applies(p.peer, p.outbound()) && matches!(p.phase, Phase::Execute))
        {
            // The browser announces a freshly created tab's first URL before
            // the task claim is returned. Only that exact URL is expected.
            let creating_other_url = p.work.as_ref().is_some_and(|(req, _)| {
                let expected = match req.name {
                    "create_tab" => &req.params["url"],
                    "navigate" if req.params["open_article"] == true => &req.params["target_url"],
                    _ => return false,
                };
                !opening.is_some_and(|(peer, url)| peer == p.peer && expected == url)
            });
            let listing = p.tab.is_none()
                && p.work
                    .as_ref()
                    .is_none_or(|(req, _)| req.name != "create_tab");
            if (listing || creating_other_url) && p.invalidated.len() < 128 {
                p.invalidated.insert(tab);
            }
        }
        let mut count = 0;
        let mut draining = false;
        let events = self.cancel(|p| {
            if !applies(p.peer, p.outbound()) {
                return false;
            }
            if p.tab == Some(tab) {
                // Grants and snapshots have already been revoked above. Retain
                // only the pending receipt for the exact approved navigation.
                if matches!(p.phase, Phase::Execute)
                    && opening.is_some_and(|(peer, url)| {
                        peer == p.peer
                            && p.work.as_ref().is_some_and(|(req, _)| {
                                req.name == "navigate"
                                    && req.params["open_article"] != true
                                    && req.params["target_url"] == url
                            })
                    })
                {
                    return false;
                }
                count += usize::from(p.work.is_some());
                draining = !matches!(p.phase, Phase::Confirm(_));
                true
            } else {
                // A list already in flight may still contain the pre-navigation page.
                p.invalidated.len() >= 128
            }
        });
        (events, count, draining)
    }

    pub fn disconnect(&mut self, peer: u64) {
        self.catalogs.retain(|_, c| c.peer != peer);
        self.cancel(|p| p.peer == peer);
    }

    pub fn stop(&mut self, thread: &str) -> Events {
        self.catalogs.remove(thread);
        self.cancel(|p| p.thread == thread)
    }

    pub(super) fn site_busy(&self, peer: u64, thread: &str) -> bool {
        self.pending.values().any(|p| {
            p.thread == thread
                || (p.peer == peer && !p.local() && matches!(p.phase, Phase::Confirm(_)))
        })
    }

    pub(super) fn busy_for(&self, thread: &str) -> bool {
        self.pending.values().any(|p| p.thread == thread)
    }
    pub(super) fn busy(&self) -> bool {
        !self.pending.is_empty()
    }
    pub fn tick(&mut self) -> Events {
        let now = Instant::now();
        self.catalogs.retain(|_, c| c.deadline > now);
        self.pending
            .retain(|_, p| p.work.is_some() || p.deadline > now);
        self.cancel(|p| p.expired(now))
    }

    fn cancel(&mut self, mut matches: impl FnMut(&Pending) -> bool) -> Events {
        let now = Instant::now();
        let mut events = vec![];
        self.pending.retain(|id, p| {
            if !matches(p) {
                return true;
            }
            let Some((_, tx)) = p.work.take() else {
                return true;
            };
            if matches!(p.phase, Phase::Confirm(_)) {
                let _ = tx.try_send(Err("操作已停止或确认超时，未向浏览器发送指令。".into()));
                events.push((
                    p.peer,
                    json!({"type":"security.confirmation.expired","confirmation_id":id}),
                ));
                return false;
            }
            let _ = tx.try_send(Err(
                "操作已发出但等待已结束，请人工检查结果，勿自动重试。".into()
            ));
            // BrowserBridge has no in-flight cancel RPC. A reply only unlocks
            // the tab after cancellation and can never settle another worker.
            if p.tab.is_none() {
                return false;
            }
            p.phase = Phase::Drain;
            p.start = now;
            p.deadline = now + DRAIN;
            true
        });
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_approval_and_browser_limits_are_independent_but_thread_exclusion_is_shared() {
        for local_first in [true, false] {
            let mut c = Calls::default();
            let mut receivers = Vec::new();
            let mut dispatch = |c: &mut Calls, local: bool, thread: &str| {
                let (name, args) = if local {
                    ("search_threads", json!({"query":"fixture"}))
                } else {
                    ("list_tabs", json!({}))
                };
                let (prompts, rx) = c.dispatch(1, thread, name, args)?;
                assert_eq!(prompts[0].1["auto_confirm_eligible"], false);
                receivers.push(rx);
                Ok::<_, String>(())
            };
            for local in [local_first, !local_first] {
                for n in 0..MAX_ACTIVE {
                    let id = format!("{local}-{n}");
                    dispatch(&mut c, local, &id).unwrap();
                    assert!(c.site_busy(1, &id));
                    assert!(dispatch(&mut c, !local, &id).is_err());
                }
                let error = dispatch(&mut c, local, "overflow").unwrap_err();
                assert_eq!(error.contains("本机"), local);
                assert_eq!(c.site_busy(1, "other"), !local || !local_first);
                assert!(!c.site_busy(2, "other"));
            }
            assert_eq!(c.pending.len(), 2 * MAX_ACTIVE);
            c.disconnect(1);
            assert!(!c.busy());
            assert!(receivers.iter().all(|r| r.try_recv().unwrap().is_err()));
        }
    }

    #[test]
    fn drained_tab_holds_only_a_browser_slot_and_never_blocks_an_unrelated_local_approval() {
        let mut c = Calls::default();
        let execute = |c: &mut Calls, prompt: &Value| {
            c.handle(1,"security.confirmation.response",&json!({"approved":true,
                "confirmation_id":prompt["confirmation_id"],"nonce_response":prompt["nonce_challenge"]}))
                .pop().unwrap().1
        };
        for n in 1..=MAX_ACTIVE {
            let id = format!("page-{n}");
            let (prompt, rx) = c.dispatch(1, &id, "list_tabs", json!({})).unwrap();
            let call = execute(&mut c, &prompt[0].1);
            c.handle(1,"tool.result",&json!({"tool_call_id":call["tool_call_id"],
                "result":{"success":true,"data":[{"id":n,"url":"https://ex.test","navigation_key":"a".repeat(64)}]}}));
            assert!(rx.try_recv().unwrap().is_ok());
            let (prompt, rx) = c
                .dispatch(1, &id, "get_page_text", json!({"tabId":n}))
                .unwrap();
            assert_eq!(execute(&mut c, &prompt[0].1)["type"], "tool.execute");
            c.stop(&id);
            assert!(rx.try_recv().unwrap().is_err());
        }
        assert!(c.pending.values().all(|p| matches!(p.phase, Phase::Drain)));
        assert!(c.dispatch(1, "other", "list_tabs", json!({})).is_err());
        assert!(c.dispatch(1, "page-1", "list_workers", json!({})).is_err());
        let (_, fleet) = c.dispatch(1, "fleet", "list_workers", json!({})).unwrap();
        let (_, read) = c
            .dispatch(1, "docs", "search_knowledge", json!({"query":"topic"}))
            .unwrap();
        assert!(c.site_busy(1, "docs") && c.site_busy(1, "fleet"));
        assert!(!c.site_busy(1, "other"));
        assert_eq!(c.fleet(1)["lock_count"], MAX_ACTIVE);
        c.stop("fleet");
        assert!(fleet.try_recv().unwrap().is_err());
        assert!(read.try_recv().is_err());
    }

    #[test]
    fn monotonic_deadlines_block_late_approval_and_expire_drain_without_a_reply() {
        let mut c = Calls::default();
        let (prompt, rx) = c.dispatch(1, "a", "list_tabs", json!({})).unwrap();
        let approve = |msg: &Value| {
            json!({"type":"security.confirmation.response","approved":true,
            "confirmation_id":msg["confirmation_id"],"nonce_response":msg["nonce_challenge"]})
        };
        let expire = |c: &mut Calls| {
            c.pending.values_mut().next().unwrap().deadline = Instant::now();
            c.tick()
        };
        c.pending.values_mut().next().unwrap().deadline = Instant::now();
        let stop = json!({"type":"security.confirmation.response","confirmation_id":prompt[0].1["confirmation_id"],"approved":false,"stop_thread":true});
        assert!(c.confirm_target(1, &stop).is_none());
        assert_eq!(c.stop_target(1, &stop), Some("a"));
        assert!(c.stop_target(2, &stop).is_none());
        assert_eq!(expire(&mut c)[0].1["type"], "security.confirmation.expired");
        assert!(c.stop_target(1, &stop).is_none());
        let late = approve(&prompt[0].1);
        assert!(
            c.handle(1, late["type"].as_str().unwrap(), &late)
                .is_empty()
        );
        assert!(rx.try_recv().unwrap().is_err());
        let (prompt, rx) = c.dispatch(1, "a", "list_tabs", json!({})).unwrap();
        let call = c
            .handle(1, "security.confirmation.response", &approve(&prompt[0].1))
            .pop()
            .unwrap()
            .1;
        c.handle(
            1,
            "tool.result",
            &json!({"tool_call_id":call["tool_call_id"],
            "result":{"success":true,"data":[{"id":1,"url":"https://ex.test","navigation_key":"a".repeat(64)}]}}),
        );
        assert!(rx.try_recv().unwrap().is_ok());
        let (prompt, rx) = c
            .dispatch(1, "a", "get_page_text", json!({"tabId":1}))
            .unwrap();
        c.handle(1, "security.confirmation.response", &approve(&prompt[0].1));
        assert!(expire(&mut c).is_empty());
        assert!(rx.try_recv().unwrap().is_err());
        assert_eq!(c.fleet(1)["locks"][0]["state"], "FORCE_RELEASING");
        assert!(expire(&mut c).is_empty());
        assert!(c.pending.is_empty());
    }
}
