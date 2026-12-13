use super::{
    Events, error,
    tools::{Catalog, Request, tab_id},
};
use async_channel::{Receiver, Sender, bounded};
use chrono::Utc;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use uuid::Uuid;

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
    pending: BTreeMap<String, Pending>,
    catalogs: BTreeMap<String, Catalog>,
}

impl Calls {
    pub fn dispatch(
        &mut self,
        peer: u64,
        thread: &str,
        tool: &str,
        args: Value,
    ) -> Result<Dispatch, String> {
        if self.pending.len() >= MAX_ACTIVE
            || self
                .pending
                .values()
                .any(|p| p.thread == thread && p.work.is_some())
        {
            return Err("已有浏览器操作等待处理，请先完成或停止。".into());
        }
        let catalog = self.catalogs.get(thread).filter(|c| c.peer == peer);
        let req = Request::new(catalog, tool, args)?;
        if let Some(tab) = req.tab {
            // The lock covers confirmation too. A stale dispatch cannot renew it.
            if self
                .pending
                .values()
                .any(|p| p.peer == peer && p.tab == Some(tab))
            {
                return Err("该标签页正在确认、执行或等待已停止操作的回执，请稍后重试。".into());
            }
            for c in self.catalogs.values_mut().filter(|c| c.peer == peer) {
                if let Some(t) = c.tabs.get_mut(&tab) {
                    t.snapshot = None;
                    if req.name == "close_tab" {
                        t.forget_claim();
                    }
                }
            }
        } else {
            self.catalogs.remove(thread);
            let acquiring = self.pending.values().filter(|p| p.tab.is_none()).count();
            if self.catalogs.len() + acquiring >= MAX_ACTIVE {
                return Err("当前打开的浏览器列表过多，请先结束其他任务。".into());
            }
        }
        let now = Instant::now();
        let timeout = req.deadline.saturating_duration_since(now).as_millis();
        if timeout == 0 {
            return Err("确认已超时，请重新观察页面。".into());
        }
        // MinimalConfirm only shows the tool name. Require the existing Cockpit
        // review with the unabridged preview and a per-request manual code.
        let nonce = Uuid::new_v4().simple().to_string()[..6].to_ascii_uppercase();
        let id = Uuid::new_v4().to_string();
        let mut msg = json!({
            "type":"security.confirmation.request", "confirmation_id":id,
            "nonce_challenge":nonce, "tool_name":req.name, "thread_id":thread,
            "requested_at":Utc::now().to_rfc3339(), "timeout_ms":timeout,
            "dangerous_apis":[req.name], "risk_score":90, "risk_level":"high",
            "risk_category":"browser", "auto_confirm_eligible":false,
            "code_preview":req.preview, "full_preview":req.preview
        });
        if let Some(tab) = req.tab {
            msg["tab_id"] = json!(tab);
        }
        let (tx, rx) = bounded(1);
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
        Ok((vec![(peer, msg)], rx))
    }

    pub fn stop_target(&self, peer: u64, msg: &Value) -> Option<&str> {
        if msg["type"] != "security.confirmation.response" || msg["stop_thread"] != true {
            return None;
        }
        let p = self.pending.get(msg["confirmation_id"].as_str()?)?;
        (p.matches(peer, true) && !p.expired(Instant::now())).then_some(&p.thread)
    }

    pub fn handle(&mut self, peer: u64, kind: &str, msg: &Value) -> Events {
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
                let Some((req, tx)) = p.work.take() else {
                    return vec![];
                }; // drain completed
                let now = Instant::now();
                if let Phase::Confirm(nonce) = &p.phase {
                    let approved = msg["approved"] == true
                        && msg["stop_thread"] != true
                        && msg["nonce_response"] == nonce.as_str()
                        && now < p.deadline
                        && !tx.is_closed();
                    let mut out = vec![(
                        peer,
                        json!({"type":"security.confirmation.resolved",
                        "confirmation_id":id,"approved":approved}),
                    )];
                    if !approved {
                        let _ = tx.try_send(Err("用户未授权本次操作，已取消。".into()));
                        return out;
                    }
                    // Never reuse the confirmation id or any id supplied by the model.
                    let call = Uuid::new_v4().to_string();
                    let mut execute = json!({"type":"tool.execute","tool_call_id":call,
                        "tool_name":req.name,"params":req.params});
                    if let Some(scope) = &req.scope {
                        execute["locator_scope"] = json!({"scope_id":scope,"thread_id":p.thread});
                    }
                    if let Some(execution) = &req.execution {
                        execute["task_context"] =
                            json!({"execution_id":execution,"thread_id":p.thread});
                    }
                    p.start = now;
                    p.deadline = now + EXECUTE;
                    p.phase = Phase::Execute;
                    p.work = Some((req, tx));
                    self.pending.insert(call, p);
                    out.push((peer, execute));
                    out
                } else {
                    if !tx.is_closed() && now < p.deadline {
                        let result = req.receipt(
                            msg,
                            peer,
                            &p.thread,
                            p.start,
                            &mut self.catalogs,
                            &p.invalidated,
                        );
                        if req.name == "close_tab"
                            && result.is_ok()
                            && let Some(id) = req.tab
                        {
                            self.revoke(peer, id, None);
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
                let (mut out, count, draining) = self.revoke(peer, tab, None);
                out.push((
                    peer,
                    json!({"type":"tab.force_release_result", "tab_id":tab,
                    "rejected_pending":count, "was_draining":draining,"fleet":self.fleet(peer)}),
                ));
                out
            }
            "tab.navigated" => tab_id(&msg["tabId"])
                .map_or_else(Vec::new, |id| self.revoke(peer, id, msg["url"].as_str()).0),
            _ => vec![],
        }
    }

    fn fleet(&self, peer: u64) -> Value {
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

    fn revoke(&mut self, peer: u64, tab: u64, url: Option<&str>) -> (Events, usize, bool) {
        for c in self.catalogs.values_mut().filter(|c| c.peer == peer) {
            c.tabs.remove(&tab);
        }
        for p in self
            .pending
            .values_mut()
            .filter(|p| p.peer == peer && matches!(p.phase, Phase::Execute))
        {
            // The browser announces a freshly created tab's first URL before
            // the task claim is returned. Only that exact URL is expected.
            let creating_other_url = p.work.as_ref().is_some_and(|(req, _)| {
                req.name == "create_tab" && req.params["url"].as_str() != url
            });
            if (p.tab.is_none() || creating_other_url) && p.invalidated.len() < 128 {
                p.invalidated.insert(tab);
            }
        }
        let mut count = 0;
        let mut draining = false;
        let events = self.cancel(|p| {
            if p.peer != peer {
                return false;
            }
            if p.tab == Some(tab) {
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
        assert_eq!(expire(&mut c)[0].1["type"], "security.confirmation.expired");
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
            "result":{"success":true,"data":[{"id":1,"url":"https://ex.test"}]}}),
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
