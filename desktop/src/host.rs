//! Paired panel service. Only authenticated frames enter the GPUI event queue.
//! The journal and connection approvals remain owned by the desktop window.
use super::*;
use serde_json::json;
use std::collections::{HashSet, VecDeque};
use store::host_threads::Turn;

// The OS sheet may outlive its originating panel. A late response never
// authorizes a new request or holds an application job open indefinitely.
#[cfg(target_os = "macos")]
macro_rules! desktop_approval {
    ($prompt:expr,$cx:expr,$stop:expr,$deadline:expr) => {{
        let mut prompt = $prompt;
        loop {
            if $stop.load(std::sync::atomic::Ordering::Acquire)
                || std::time::Instant::now() >= $deadline
            {
                break false;
            }
            match prompt.try_recv() {
                Ok(Some(i)) => break i == 1,
                Err(_) => break false,
                Ok(None) => {
                    $cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await
                }
            }
        }
    }};
}
mod activity;
mod approvals;
#[cfg(target_os = "macos")]
pub(crate) mod apps;
mod attachment;
pub(crate) mod book;
mod browser;
mod chat_config;
pub(crate) mod control;
pub(crate) mod coordinator;
pub(crate) mod cruise;
mod desktop_input;
pub(crate) mod desktop_web;
pub(crate) mod env;
mod fleet;
pub(crate) use fleet::material_notice;
pub(crate) mod handoff;
mod history;
#[cfg(windows)]
#[path = "host/apps/windows/mod.rs"]
mod identities;
mod import;
mod remote_read;
pub(crate) mod research;
mod web_intent;
pub(crate) use import::read_minutes_file;
#[cfg(target_os = "macos")]
pub(crate) mod listener;
mod manage;
mod meetings;
pub(crate) mod mini;
pub(crate) mod outbound;
mod overlay;
pub(crate) use overlay::prepare_local_files;
mod plugins;
mod probe;
mod progress;
mod public_receipt;
mod resume;
mod routes;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tool_revocation;
pub(crate) mod uploads;
mod vault;
pub(crate) mod wire;

#[cfg(test)]
type ResearchFetchOverride =
    Arc<dyn Fn(&research::Page) -> Result<research::FetchedPage> + Send + Sync>;

type Outcome = Result<Value>;
pub(in crate::host) const GATE_PENDING: u8 = 0;
pub(in crate::host) const GATE_PREPARING: u8 = 1;
pub(in crate::host) const GATE_DISPATCHED: u8 = 2;
pub(in crate::host) const GATE_EXPIRED: u8 = 3;

/// Shared atomic terminal receipt outcome published by `Calls::handle_with_store`
/// BEFORE blocking SQLite persistence (`settle_verified_operation_by_id` / `note_page`)
/// so a concurrent worker active-clock deadline or observation-store error cannot
/// turn an already-verified browser execution into `OutcomeUnknown` (`R23-P2-05`, `R23-P2-06`).
pub(in crate::host) const TERMINAL_NONE: u8 = 0;
pub(in crate::host) const TERMINAL_OK: u8 = 1;
pub(in crate::host) const TERMINAL_FAILED: u8 = 2;
pub(in crate::host) const TERMINAL_DENIED: u8 = 3;
pub(in crate::host) const TERMINAL_NOT_DISPATCHED: u8 = 4;
pub(in crate::host) const TERMINAL_CONFIRMED_REJECTED: u8 = 5;

pub(in crate::host) fn encode_terminal_outcome(outcome: store::diagnostics::Outcome) -> Option<u8> {
    match outcome {
        store::diagnostics::Outcome::Ok => Some(TERMINAL_OK),
        store::diagnostics::Outcome::Failed => Some(TERMINAL_FAILED),
        store::diagnostics::Outcome::Denied => Some(TERMINAL_DENIED),
        store::diagnostics::Outcome::NotDispatched => Some(TERMINAL_NOT_DISPATCHED),
        store::diagnostics::Outcome::ConfirmedRejected => Some(TERMINAL_CONFIRMED_REJECTED),
        store::diagnostics::Outcome::Unknown => None,
    }
}

pub(in crate::host) fn decode_terminal_outcome(code: u8) -> Option<store::diagnostics::Outcome> {
    match code {
        TERMINAL_OK => Some(store::diagnostics::Outcome::Ok),
        TERMINAL_FAILED => Some(store::diagnostics::Outcome::Failed),
        TERMINAL_DENIED => Some(store::diagnostics::Outcome::Denied),
        TERMINAL_NOT_DISPATCHED => Some(store::diagnostics::Outcome::NotDispatched),
        TERMINAL_CONFIRMED_REJECTED => Some(store::diagnostics::Outcome::ConfirmedRejected),
        _ => None,
    }
}

/// Atomically cross the irreversible dispatch boundary. Returns `true` if this
/// call won the transition (`PENDING`/`PREPARING` -> `DISPATCHED`) or was
/// already `DISPATCHED` (multi-stage confirmation). Returns `false` if the
/// worker already expired/cancelled the call (`GATE_EXPIRED`) (P0-F).
pub(in crate::host) fn try_commit_dispatch_gate(gate: &std::sync::atomic::AtomicU8) -> bool {
    use std::sync::atomic::Ordering;
    loop {
        match gate.load(Ordering::Acquire) {
            GATE_EXPIRED => return false,
            GATE_DISPATCHED => return true,
            cur @ (GATE_PENDING | GATE_PREPARING) => {
                if gate
                    .compare_exchange(cur, GATE_DISPATCHED, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return true;
                }
            }
            _ => return false,
        }
    }
}

/// Atomically expire an undispatched call (`PENDING` or `PREPARING` -> `EXPIRED`).
/// Returns `true` iff the call was stopped BEFORE crossing the irreversible
/// dispatch boundary (`GATE_DISPATCHED`); returns `false` if dispatch already
/// committed (requiring `OutcomeUnknown` preservation) (P0-F).
pub(in crate::host) fn try_expire_dispatch_gate(gate: &std::sync::atomic::AtomicU8) -> bool {
    use std::sync::atomic::Ordering;
    loop {
        match gate.load(Ordering::Acquire) {
            GATE_EXPIRED => return true,
            GATE_DISPATCHED => return false,
            cur @ (GATE_PENDING | GATE_PREPARING) => {
                if gate
                    .compare_exchange(cur, GATE_EXPIRED, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return true;
                }
            }
            _ => return false,
        }
    }
}

/// Bounded channel submission polling `cancel` and `deadline` so channel
/// backpressure can never escape the cumulative active-time budget (R3-P1-03).
pub(crate) fn send_bounded<T>(
    tx: &async_channel::Sender<T>,
    mut msg: T,
    cancel: &std::sync::atomic::AtomicBool,
    deadline: std::time::Instant,
) -> std::result::Result<(), &'static str> {
    use std::sync::atomic::Ordering;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err("工具请求已停止");
        }
        if std::time::Instant::now() >= deadline {
            return Err("本轮执行时间超出时间上限，已停止。");
        }
        match tx.try_send(msg) {
            Ok(()) => return Ok(()),
            Err(async_channel::TrySendError::Closed(_)) => return Err("窗口已关闭"),
            Err(async_channel::TrySendError::Full(returned)) => {
                msg = returned;
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// Single canonical predicate classifying error messages that represent unresolved
/// side-effect uncertainty (`R15-P1-03`), shared by `main.rs` and `host.rs` so ordinary
/// pre-dispatch errors such as `"未确认打开网页"` are never misclassified as `OutcomeUnknown`!
pub(crate) fn is_uncertain_error_text(e: &str) -> bool {
    e.contains(store::diagnostics::OUTCOME_UNKNOWN_STOP)
        || e.contains("未确认外站文档")
        || e.contains("未取得可信终态回执")
        || e.contains("未确认终态")
}

/// Authoritative production settlement classifier shared by the tool worker
/// loop and integration tests (§5 #4, R7-P0-03): maps a raw executor result,
/// dispatch status, and verified-release flag to `(uncertain_write, OpOutcome)`.
pub(in crate::host) fn settle_tool_outcome(
    name: &str,
    dispatched: bool,
    verified_release: bool,
    value: &Result<Value>,
) -> (bool, store::diagnostics::Outcome) {
    use store::diagnostics::Outcome as OpOutcome;
    let side_effect = inference::is_side_effect_tool(name);
    let proven_not_dispatched = match value {
        Ok(v) => matches!(
            inference::classify_settled_receipt_for_tool(v, Some(name)),
            inference::ReceiptClassification::ProvenNotDispatched
        ),
        Err(_) => false,
    };
    let verified_article_rollback = matches!(name, "navigate" | "navigate_article")
        && matches!(value, Err(e) if e == "TASK_TAB_ROLLED_BACK");
    let uncertain_write = dispatched
        && side_effect
        && !verified_release
        && !proven_not_dispatched
        && !verified_article_rollback
        && match value {
            Ok(v) => match inference::classify_settled_receipt_for_tool(v, Some(name)) {
                inference::ReceiptClassification::VerifiedSuccess
                | inference::ReceiptClassification::ProvenNotDispatched => false,
                inference::ReceiptClassification::ContradictoryOrUnknown => {
                    !(v["error_code"] == "user_denied"
                        && v["disclosure_denied"] == true
                        && v["effect_verified"] == true)
                }
            },
            Err(_) => true,
        };
    let outcome = if uncertain_write {
        OpOutcome::Unknown
    } else if verified_release {
        // Executor already completed and was settled durably on transition to Stage::Release (R3-P1-06).
        OpOutcome::Ok
    } else if proven_not_dispatched {
        match value {
            Ok(v) if v["error_code"] == "user_denied" => OpOutcome::Denied,
            _ => OpOutcome::NotDispatched,
        }
    } else if verified_article_rollback {
        // Confirmed article rollback is a verified authoritative rejection that must
        // remove its dispatch marker consistently while remaining distinct from generic
        // `Outcome::Failed` (`R14-P1-03`).
        OpOutcome::ConfirmedRejected
    } else {
        match value {
            Ok(v) if v["success"] == true => OpOutcome::Ok,
            Ok(v) if v["error_code"] == "user_denied" => OpOutcome::Denied,
            _ => OpOutcome::Failed,
        }
    };
    (uncertain_write, outcome)
}

/// Single cumulative active-time clock carried across channel send, GPUI prep,
/// approval, journaling, execution, and multi-stage confirmations (P1-03).
/// Active time pauses ONLY while an explicit human approval prompt is open.
pub(crate) struct ActiveClock {
    deadline: std::sync::Mutex<std::time::Instant>,
    approval_paused_since: std::sync::Mutex<Option<std::time::Instant>>,
    approval_wait_ms: std::sync::atomic::AtomicU64,
}

impl ActiveClock {
    pub(crate) fn new(deadline: std::time::Instant) -> Self {
        Self {
            deadline: std::sync::Mutex::new(deadline),
            approval_paused_since: std::sync::Mutex::new(None),
            approval_wait_ms: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub(crate) fn begin_approval(&self) {
        let mut paused = self
            .approval_paused_since
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if paused.is_none() {
            *paused = Some(std::time::Instant::now());
        }
    }

    pub(crate) fn end_approval(&self) -> Duration {
        let paused = self
            .approval_paused_since
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let Some(since) = paused else {
            return Duration::ZERO;
        };
        let wait = since.elapsed();
        self.advance_for_approval(wait);
        wait
    }

    pub(crate) fn add_approval_wait(&self, wait: Duration) {
        let mut paused = self
            .approval_paused_since
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *paused = None;
        drop(paused);
        self.advance_for_approval(wait);
    }

    fn advance_for_approval(&self, wait: Duration) {
        if !wait.is_zero() {
            let mut d = self.deadline.lock().unwrap_or_else(|e| e.into_inner());
            *d = d.checked_add(wait).unwrap_or(*d);
            let ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
            self.approval_wait_ms
                .fetch_add(ms, std::sync::atomic::Ordering::AcqRel);
        }
    }

    pub(crate) fn in_approval(&self) -> bool {
        self.approval_paused_since
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub(crate) fn remaining_active(&self) -> Duration {
        let paused = *self
            .approval_paused_since
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let deadline = *self.deadline.lock().unwrap_or_else(|e| e.into_inner());
        let now = paused.unwrap_or_else(std::time::Instant::now);
        deadline.saturating_duration_since(now)
    }

    pub(crate) fn is_expired(&self) -> bool {
        !self.in_approval() && self.remaining_active().is_zero()
    }

    pub(crate) fn approval_wait(&self) -> Duration {
        Duration::from_millis(
            self.approval_wait_ms
                .load(std::sync::atomic::Ordering::Acquire),
        )
    }
}

pub(crate) struct ToolRequest {
    ticket: u64,
    name: String,
    args: Value,
    reply: async_channel::Sender<Result<async_channel::Receiver<Outcome>>>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    sent_to_executor: Arc<std::sync::atomic::AtomicBool>,
    effect_verified_release: Arc<std::sync::atomic::AtomicBool>,
    op_id: Arc<std::sync::atomic::AtomicI64>,
    approval_wait_ms: Arc<std::sync::atomic::AtomicU64>,
    dispatch_gate: Arc<std::sync::atomic::AtomicU8>,
    stage_gate: Arc<std::sync::Mutex<Arc<std::sync::atomic::AtomicU8>>>,
    terminal_outcome: Arc<std::sync::atomic::AtomicU8>,
    active_clock: Arc<ActiveClock>,
}

pub(crate) struct PreflightBatchRequest {
    ticket: u64,
    calls: Vec<(String, Value)>,
    task_window: Option<Option<u64>>,
    reply: async_channel::Sender<std::result::Result<(), Vec<Option<inference::PreflightDenial>>>>,
}

pub(crate) struct RecheckDisclosureRequest {
    ticket: u64,
    receiver: store::taints::Receiver,
    local_disclosure_approved: bool,
    reply: async_channel::Sender<Result<()>>,
}

impl Host {
    pub(crate) fn generation_origin(
        &self,
        ticket: u64,
    ) -> Option<(store::diagnostics::EntrySurface, bool)> {
        self.live
            .get(&ticket)
            .map(|run| (run.entry_surface, run.worker.is_some()))
    }
}

#[cfg(test)]
impl Host {
    pub(crate) fn set_remote_for_test(
        &mut self,
        endpoint: inference::Endpoint,
        model: &str,
        peer: u64,
    ) {
        self.remote = Some((endpoint, model.to_owned(), peer));
    }

    pub(crate) fn insert_live_for_test(
        &mut self,
        db: &Store,
        ticket: u64,
        peer: u64,
        receiver: store::taints::Receiver,
        loop_next: Option<Value>,
    ) {
        self.track(db, ticket, Some(peer), false);
        if let Some(run) = self.live.get_mut(&ticket) {
            run.receiver = Some(receiver);
            run.feedback.next = loop_next;
        }
    }

    pub(crate) fn enable_remote_browser_for_test(
        &mut self,
        peer: u64,
        endpoint: &inference::Endpoint,
        model: &str,
    ) {
        self.remote = Some((endpoint.clone(), model.to_owned(), peer));
        self.remote_epoch = 1;
        self.remote_browser = Some(remote_read::Grant::for_test(peer));
    }

    pub(in crate::host) fn track_remote_browser_intent_for_test(
        &mut self,
        db: &Store,
        ticket: u64,
        peer: u64,
        intent: web_intent::Intent,
    ) {
        self.track(db, ticket, Some(peer), false);
        if let Some(run) = self.live.get_mut(&ticket) {
            run.remote_browser = self.remote_browser;
            run.web_intent = Some(intent);
        }
    }

    pub(crate) fn dispatch_tool_for_test(
        &mut self,
        db: &Store,
        ticket: u64,
        name: &str,
        args: Value,
        reply: async_channel::Sender<Result<async_channel::Receiver<Outcome>>>,
    ) {
        let gate = Arc::new(std::sync::atomic::AtomicU8::new(GATE_PENDING));
        let call = ToolRequest {
            ticket,
            name: name.to_owned(),
            args,
            reply,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sent_to_executor: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            effect_verified_release: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            op_id: Arc::new(std::sync::atomic::AtomicI64::new(0)),
            approval_wait_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            dispatch_gate: gate.clone(),
            stage_gate: Arc::new(std::sync::Mutex::new(gate)),
            terminal_outcome: Arc::new(std::sync::atomic::AtomicU8::new(TERMINAL_NONE)),
            active_clock: Arc::new(ActiveClock::new(
                std::time::Instant::now() + Duration::from_secs(30),
            )),
        };
        self.dispatch(db, call);
    }

    pub(crate) fn enqueue_for_test(&mut self, thread: &str, peer: u64, frame: Value) {
        self.queued
            .entry(thread.to_owned())
            .or_default()
            .push_back((peer, frame));
    }

    pub(crate) fn queued_for_test(&self, thread: &str) -> Option<&VecDeque<(u64, Value)>> {
        self.queued.get(thread)
    }

    pub(crate) fn mark_live_tools_offered_for_test(&mut self, ticket: u64) {
        if let Some(run) = self.live.get_mut(&ticket) {
            run.tools_offered = true;
        }
    }

    pub(crate) fn mark_live_desktop_web_for_test(&mut self, ticket: u64, epoch: u64) {
        if let Some(run) = self.live.get_mut(&ticket) {
            run.desktop_web_epoch = Some(epoch);
        }
    }

    pub(crate) fn set_live_web_intent_act_for_test(&mut self, ticket: u64, readback: bool) {
        if let Some(run) = self.live.get_mut(&ticket) {
            run.web_intent = Some(web_intent::Intent::act_for_test(readback));
        }
    }

    pub(in crate::host) fn set_intent_for_test(&mut self, ticket: u64, intent: web_intent::Intent) {
        if let Some(run) = self.live.get_mut(&ticket) {
            run.web_intent = Some(intent);
        }
    }

    pub(crate) fn set_live_worker_page_read_for_test(
        &mut self,
        ticket: u64,
        parent: &str,
        peer: u64,
        step: u8,
    ) {
        self.claim_board(parent, peer);
        let revision = self.browser.revision(parent).unwrap_or(0);
        if let Some(run) = self.live.get_mut(&ticket) {
            self.browser.track_worker(&run.turn.thread, parent, peer);
            run.worker = Some(fleet::Owner::page_read_for_test(parent, revision, step));
        }
    }

    pub(crate) fn claim_board_for_test(&mut self, public: &str, peer: u64) {
        self.claim_board(public, peer);
    }

    pub(crate) fn bind_real_fleet_lease_for_test(&mut self, ticket: u64, peer: u64, public: &str) {
        self.claim_board(public, peer);
        let rev = self.browser.revision(public);
        if let Some(run) = self.live.get_mut(&ticket) {
            run.fleet_revision = rev;
        }
    }

    pub(crate) fn live_pending_len_for_test(&self, ticket: u64) -> Option<usize> {
        self.live.get(&ticket).map(|run| run.pending.len())
    }

    pub(crate) fn arm_cruise_for_test(
        &mut self,
        ticket: u64,
        peer: u64,
        model: &str,
        endpoint: &str,
        tier: cruise::Tier,
        remaining: u32,
    ) {
        let epoch = self
            .server
            .as_ref()
            .and_then(|s| s.exclusive_epoch(peer))
            .expect("peer must be exclusive authenticated wire peer");
        let grant_id = self
            .cruise
            .arm_for_test(peer, model, endpoint, epoch, tier, remaining);
        if let Some(run) = self.live.get_mut(&ticket) {
            run.cruise_ticket = Some(grant_id);
        }
    }

    pub(crate) fn set_remote_read_for_test(&mut self, peer: u64, ticket: u64) {
        let grant = remote_read::Grant::for_test(peer);
        self.remote_read = Some(grant);
        if let Some(run) = self.live.get_mut(&ticket) {
            run.remote_read = Some(grant);
        }
    }

    pub(crate) fn insert_probe_for_test(
        &mut self,
        peer: u64,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        self.probes.insert(peer, probe::Running::for_test(stop));
    }

    pub(crate) fn insert_digest_for_test(
        &mut self,
        peer: u64,
        thread_id: &str,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        self.digests.insert_running_for_test(peer, thread_id, stop);
    }

    pub(crate) fn insert_mini_for_test(
        &mut self,
        peer: u64,
        id: &str,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        self.mini.insert_job_for_test(peer, id, stop);
    }

    pub(crate) fn progress_tools_for_test(row: &Value, shadow: bool) -> Vec<Value> {
        progress::definitions(row, shadow).collect()
    }
}

pub(crate) fn browser_tool_allowed_in_chrome_domain(name: &str) -> bool {
    name == "browser_sources"
        || browser::tools()
            .iter()
            .any(|t| t["function"]["name"].as_str() == Some(name))
        || remote_read::definitions()
            .iter()
            .any(|t| t["function"]["name"].as_str() == Some(name))
}

pub(in crate::host) fn chrome_domain_tool_names() -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    out.insert("browser_sources".to_owned());
    for t in browser::tools()
        .into_iter()
        .chain(remote_read::definitions())
    {
        if let Some(name) = t["function"]["name"].as_str() {
            out.insert(name.to_owned());
        }
    }
    for local in browser::local_tools() {
        if let Some(name) = local["function"]["name"].as_str() {
            out.remove(name);
        }
    }
    out
}

pub(in crate::host) fn local_domain_tool_names() -> std::collections::BTreeSet<String> {
    let chrome = chrome_domain_tool_names();
    let mut out = std::collections::BTreeSet::new();
    for t in browser::local_tools()
        .into_iter()
        .chain(fleet::definitions())
    {
        if let Some(name) = t["function"]["name"].as_str()
            && !chrome.contains(name)
        {
            out.insert(name.to_owned());
        }
    }
    out
}

#[cfg(test)]
pub(crate) fn browser_tools_for_test() -> Vec<Value> {
    browser::tools()
}

#[cfg(test)]
pub(crate) fn fleet_and_local_tools_for_test() -> Vec<Value> {
    let mut all = browser::local_tools();
    all.extend(fleet::definitions());
    all
}

#[cfg(test)]
impl ToolRequest {
    pub(crate) fn op_id_for_test(&self) -> Arc<std::sync::atomic::AtomicI64> {
        self.op_id.clone()
    }

    pub(crate) fn new_for_test(
        ticket: u64,
        name: &str,
        args: Value,
        reply: async_channel::Sender<Result<async_channel::Receiver<Outcome>>>,
    ) -> Self {
        Self::new_with_deadline_for_test(
            ticket,
            name,
            args,
            reply,
            std::time::Instant::now() + Duration::from_secs(120),
        )
    }

    pub(crate) fn new_with_deadline_for_test(
        ticket: u64,
        name: &str,
        args: Value,
        reply: async_channel::Sender<Result<async_channel::Receiver<Outcome>>>,
        active_deadline: std::time::Instant,
    ) -> Self {
        let gate = Arc::new(std::sync::atomic::AtomicU8::new(GATE_PENDING));
        Self {
            ticket,
            name: name.to_owned(),
            args,
            reply,
            cancel: Arc::default(),
            sent_to_executor: Arc::default(),
            effect_verified_release: Arc::default(),
            op_id: Arc::default(),
            approval_wait_ms: Arc::default(),
            stage_gate: Arc::new(std::sync::Mutex::new(gate.clone())),
            dispatch_gate: gate,
            terminal_outcome: Arc::new(std::sync::atomic::AtomicU8::new(TERMINAL_NONE)),
            active_clock: Arc::new(ActiveClock::new(active_deadline)),
        }
    }

    pub(crate) fn new_with_gate_for_test(
        ticket: u64,
        name: &str,
        args: Value,
        reply: async_channel::Sender<Result<async_channel::Receiver<Outcome>>>,
        dispatch_gate: Arc<std::sync::atomic::AtomicU8>,
        active_deadline: std::time::Instant,
    ) -> Self {
        Self {
            ticket,
            name: name.to_owned(),
            args,
            reply,
            cancel: Arc::default(),
            sent_to_executor: Arc::default(),
            effect_verified_release: Arc::default(),
            op_id: Arc::default(),
            approval_wait_ms: Arc::default(),
            stage_gate: Arc::new(std::sync::Mutex::new(dispatch_gate.clone())),
            dispatch_gate,
            terminal_outcome: Arc::new(std::sync::atomic::AtomicU8::new(TERMINAL_NONE)),
            active_clock: Arc::new(ActiveClock::new(active_deadline)),
        }
    }
}

#[cfg(test)]
impl PreflightBatchRequest {
    pub(crate) fn new_for_test(
        ticket: u64,
        calls: Vec<(String, Value)>,
        reply: async_channel::Sender<
            std::result::Result<(), Vec<Option<inference::PreflightDenial>>>,
        >,
    ) -> Self {
        Self {
            ticket,
            calls,
            task_window: None,
            reply,
        }
    }

    pub(crate) fn new_task_window_for_test(
        ticket: u64,
        calls: Vec<(String, Value)>,
        opened_tab: Option<u64>,
        reply: async_channel::Sender<
            std::result::Result<(), Vec<Option<inference::PreflightDenial>>>,
        >,
    ) -> Self {
        Self {
            ticket,
            calls,
            task_window: Some(opened_tab),
            reply,
        }
    }
}

#[cfg(test)]
impl RecheckDisclosureRequest {
    pub(crate) fn new_for_test(
        ticket: u64,
        receiver: store::taints::Receiver,
        local_disclosure_approved: bool,
        reply: async_channel::Sender<Result<()>>,
    ) -> Self {
        Self {
            ticket,
            receiver,
            local_disclosure_approved,
            reply,
        }
    }
}

pub(crate) fn extract_tool_evidence_provenance(
    tool: &str,
    value: &std::result::Result<Value, String>,
) -> (Option<String>, Option<String>, Option<String>) {
    let Ok(v) = value else {
        return (None, None, None);
    };
    let str_at = |ptr: &str| {
        v.pointer(ptr)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let tab_array = || {
        v.get("data")
            .and_then(Value::as_array)
            .or_else(|| v.get("tabs").and_then(Value::as_array))
            .or_else(|| v.pointer("/data/tabs").and_then(Value::as_array))
    };
    let primary_tab = || {
        tab_array().and_then(|tabs| {
            tabs.iter()
                .find(|t| t["active"] == true)
                .or_else(|| tabs.first())
        })
    };
    let raw_url = str_at("/display_url")
        .or_else(|| str_at("/url"))
        .or_else(|| str_at("/data/display_url"))
        .or_else(|| str_at("/data/url"))
        .map(str::to_owned)
        .or_else(|| {
            let origin = str_at("/origin")
                .or_else(|| str_at("/data/origin"))
                .or_else(|| str_at("/provenance/target/origin"))?;
            let path = str_at("/path")
                .or_else(|| str_at("/data/path"))
                .or_else(|| str_at("/provenance/target/path"))
                .unwrap_or("");
            Some(format!("{origin}{path}"))
        })
        .or_else(|| {
            primary_tab().and_then(|tab| {
                tab.get("display_url")
                    .or_else(|| tab.get("url"))
                    .or_else(|| tab.get("origin"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        });
    let url = raw_url.map(|u| coordinator::sanitize_display_url_str(&u));
    let title = str_at("/title")
        .or_else(|| str_at("/data/title"))
        .or_else(|| {
            if tool == "list_tabs" {
                primary_tab()
                    .and_then(|tab| tab.get("title").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            } else {
                None
            }
        })
        .map(|s| {
            crate::store::host_search::redact(s)
                .0
                .chars()
                .take(200)
                .collect()
        });
    let raw_text = str_at("/text")
        .or_else(|| str_at("/data/text"))
        .or_else(|| str_at("/content"))
        .or_else(|| str_at("/data/content"))
        .map(str::to_owned)
        .or_else(|| {
            if tool == "list_tabs" {
                tab_array().map(|tabs| {
                    let active_title = tabs
                        .iter()
                        .find(|t| t["active"] == true)
                        .and_then(|t| t.get("title").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let first_title = tabs
                        .first()
                        .and_then(|t| t.get("title").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    match (active_title, first_title) {
                        (Some(t), _) => {
                            format!("已读取 {} 个标签页元信息（当前活动页：{t}）", tabs.len())
                        }
                        (None, Some(t)) => {
                            format!("已读取 {} 个标签页元信息（首个页：{t}）", tabs.len())
                        }
                        (None, None) => format!("已读取 {} 个标签页元信息", tabs.len()),
                    }
                })
            } else {
                None
            }
        });
    let excerpt = raw_text.map(|raw| {
        let clean = crate::store::host_search::redact(&raw).0;
        let mut out = String::new();
        for (idx, ch) in clean.chars().enumerate() {
            if idx >= 400 {
                out.push('…');
                break;
            }
            if !ch.is_control() || matches!(ch, '\n' | '\t') {
                out.push(ch);
            }
        }
        out
    });
    (url, title, excerpt)
}

fn is_chrome_source_tool(name: &str) -> bool {
    name == "browser_sources"
        || browser::tools()
            .iter()
            .any(|t| t["function"]["name"] == name)
        || remote_read::definitions()
            .iter()
            .any(|t| t["function"]["name"] == name)
}

// Match the visible switch names. Never ask for every category just to retry.
const TOOL_GRANT_GUIDANCE: &str = "当前模型接收方尚未授权所需工具的外发类别。请到「设置 → 浏览器扩展」核对模型和地址。分派任务或读取本机资料需「本机文件外发」，读取 Chrome 当前页请核对「标签元数据外发」和「已登录 Chrome 外发」。只开启本次需要且你愿意授权的类别，再回原对话重新发送。";

pub(in crate::host) fn tool_required_categories(
    name: &str,
) -> &'static [store::taints::DataCategory] {
    // This proposal only returns a fixed receipt. It does not read sources,
    // claim work or grant access. Keep the fleet artifact / thread checks
    // below, including their original disclosures on existing boards.
    if name == "fleet_suggest_propose" {
        &[]
    } else if name == "list_tabs" {
        &[store::taints::DataCategory::TabMetadataDisclosure]
    } else if matches!(name, "screenshot" | "analyze_image") {
        &[
            store::taints::DataCategory::LoggedInChromeRead,
            store::taints::DataCategory::VisualFrames,
        ]
    } else if is_chrome_source_tool(name) {
        &[store::taints::DataCategory::LoggedInChromeRead]
    } else {
        &[store::taints::DataCategory::LocalFilesDisclosure]
    }
}

pub(in crate::host) fn tool_taint_set(name: &str) -> store::taints::TaintSet {
    let mut taints = store::taints::TaintSet::public();
    for &cat in tool_required_categories(name) {
        match cat {
            store::taints::DataCategory::LocalFilesDisclosure => {
                taints.insert(store::taints::TaintClass::PrivateLocal);
            }
            store::taints::DataCategory::TabMetadataDisclosure => {
                taints.insert(store::taints::TaintClass::TabMetadata);
            }
            store::taints::DataCategory::LoggedInChromeRead => {
                taints.insert(store::taints::TaintClass::LoggedInChrome);
            }
            store::taints::DataCategory::VisualFrames => {
                taints.insert(store::taints::TaintClass::VisualFrames);
            }
            store::taints::DataCategory::PublicResearch => {}
        }
    }
    taints
}

pub(in crate::host) fn check_tool_authorization(
    db: &Store,
    receiver: &store::taints::Receiver,
    thread_row: i64,
    name: &str,
    args: &Value,
) -> std::result::Result<store::taints::TaintSet, String> {
    if progress::is_control(name) {
        return Ok(store::taints::TaintSet::public());
    }
    let grants = db.receiver_grants(receiver)?;
    for cat in tool_required_categories(name) {
        if !grants.permits_category(receiver, *cat) {
            return Err(format!(
                "当前模型接收方尚未授权「{}」，已阻止外发。",
                cat.label()
            ));
        }
    }
    let mut taints = tool_taint_set(name);
    if let Some(op) = store::host_threads::reviews::catalog::operation_for_name(name) {
        let ev_taints = db.evidence_operation_taints(thread_row, op, args)?;
        db.check_receiver_disclosure(receiver, &ev_taints, false)
            .map_err(str::to_owned)?;
        taints.union_with(&ev_taints);
    }
    if matches!(
        name,
        "board_read"
            | "cooperation_status"
            | "cooperation_plan"
            | "cooperation_review"
            | "board_complete"
            | "board_claim_intent"
            | "board_heartbeat_intent"
            | "spawn_worker"
            | "spawn_expert_team"
            | "wait_workers"
            | "fleet_suggest_propose"
    ) || (name == "ask_user" && args["record_fact"] == true)
    {
        let fleet_taints = db.fleet_artifact_taints(thread_row)?;
        db.check_receiver_disclosure(receiver, &fleet_taints, false)
            .map_err(str::to_owned)?;
        taints.union_with(&fleet_taints);
    }
    if name == "use_skill"
        && let Some(skill_name) = args["name"].as_str()
    {
        let skill_taints = db.document_taints(true, skill_name)?;
        db.check_receiver_disclosure(receiver, &skill_taints, false)
            .map_err(str::to_owned)?;
        taints.union_with(&skill_taints);
    }
    if name == "thread_recall" {
        let recalled = db.thread_taint_union(thread_row)?;
        db.check_receiver_disclosure(receiver, &recalled, false)
            .map_err(str::to_owned)?;
        taints.union_with(&recalled);
    } else if matches!(name, "collect_handback" | "get_worker_status")
        && let Some(worker_id) = args["worker_id"].as_str()
    {
        let worker_row = db.owned_worker(thread_row, worker_id)?;
        let worker_taints = db.thread_taint_union(worker_row)?;
        db.check_receiver_disclosure(receiver, &worker_taints, false)
            .map_err(str::to_owned)?;
        taints.union_with(&worker_taints);
    } else if matches!(name, "list_workers" | "wait_workers") {
        for worker in db.workers(Some(thread_row))? {
            if let Some(worker_id) = worker["id"].as_str()
                && let Ok(worker_row) = db.owned_worker(thread_row, worker_id)
            {
                let worker_taints = db.thread_taint_union(worker_row)?;
                db.check_receiver_disclosure(receiver, &worker_taints, false)
                    .map_err(str::to_owned)?;
                taints.union_with(&worker_taints);
            }
        }
    }
    Ok(taints)
}
struct Live {
    turn: Turn,
    // The sidebar can be filtered while this turn awaits confirmation.
    approval_title: Option<String>,
    peer: Option<u64>,
    mcp: Option<plugins::McpGrant>,
    fleet_revision: Option<u64>,
    material_scope: store::fleet::MaterialScope,
    board_closed: bool,
    worker: Option<fleet::Owner>,
    overlay: bool,
    tools_offered: bool,
    desktop_web_epoch: Option<u64>,
    web_intent: Option<web_intent::Intent>,
    cruise_ticket: Option<uuid::Uuid>,
    workspace_read: Option<uuid::Uuid>,
    remote_read: Option<remote_read::Grant>,
    remote_browser: Option<remote_read::Grant>,
    receiver: Option<store::taints::Receiver>,
    accumulated_categories: std::collections::BTreeSet<store::taints::DataCategory>,
    entry_surface: store::diagnostics::EntrySurface,
    delivery_mode: store::diagnostics::DeliveryMode,
    routing_reason: store::diagnostics::RoutingReason,
    #[cfg(target_os = "macos")]
    launch: Option<(uuid::Uuid, apps::Scope)>,
    pending: String,
    files: Vec<String>,
    upload_client_id: Option<String>,
    /// Originating `(tab_id, origin_peer_instance)` of the latest dispatched browser side-effect
    /// Originating browser `(tab_id, client_instance_id, navigation_key)` of the LATEST
    /// side-effect dispatched on this turn, overwritten on every side-effect dispatch (cleared
    /// to `None` for tab-less ops like `create_tab`, MCP, Fleet, and macOS app launch,
    /// `R45-P1-06`, `R46-P1-08`, `R46-P1-09`, `R48-P1-08`, `R48-P1-10`).
    last_dispatched_target: Option<(i64, String, Option<String>)>,
    coordinator_task_id: Option<String>,
    coordinator_steps: HashMap<
        i64,
        (
            u64,
            std::time::Instant,
            Option<String>,
            store::taints::TaintSet,
        ),
    >,
    feedback: progress::Feedback,
    page_reads: browser::PageReads,
}

impl Live {
    fn desktop_web(&self) -> bool {
        self.desktop_web_epoch.is_some()
    }

    // A browser turn from the desktop depends on the extension for confirmations
    // and cancellation, without transferring the right to edit or enqueue.
    fn depends_on_extension(&self) -> bool {
        self.peer.is_some() || self.overlay
    }

    fn extension_managed(&self) -> bool {
        !self.desktop_web() && self.depends_on_extension()
    }
}

type ToolEvidenceHint = (Option<String>, Option<String>, Option<String>);
/// Synchronized lifecycle state for a single SQLite-journaled isolated browser operation
/// keyed by immutable `op_id` (`R5-P1-01`, `R5-P1-02`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum IsolatedOpPhase {
    InFlight,
    Verified(store::diagnostics::Outcome),
    UncertainClaimed,
}

#[derive(Clone, Debug)]
struct IsolatedOpEntry {
    ticket: u64,
    tool: String,
    phase: IsolatedOpPhase,
}

/// Shared atomic ledger synchronizing isolated op reservation, verified disposition
/// publication, and Stop / shutdown / revocation uncertainty promotion under ONE mutex.
#[cfg(test)]
type PublishHookSlot = Arc<std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

#[derive(Default)]
struct IsolatedOpLedgerState {
    entries: HashMap<i64, IsolatedOpEntry>,
    /// Bounded tombstone list of `op_id`s whose `UncertainClaimed` disposition was already
    /// durably persisted by Stop and retired via `clear_ticket` (`R10-P1-06`). Prevents a
    /// delayed worker `finish_op(..., Ok)` from hitting `None` and falsely reporting `Verified`!
    retired_uncertain: std::collections::VecDeque<i64>,
}

impl IsolatedOpLedgerState {
    fn mark_retired_uncertain(&mut self, op_id: i64) {
        if !self.retired_uncertain.contains(&op_id) {
            if self.retired_uncertain.len() >= 1024 {
                self.retired_uncertain.pop_front();
            }
            self.retired_uncertain.push_back(op_id);
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct IsolatedOpLedger {
    inner: Arc<std::sync::Mutex<IsolatedOpLedgerState>>,
    #[cfg(test)]
    before_publish_hook: PublishHookSlot,
}

impl IsolatedOpLedger {
    #[cfg(test)]
    pub(crate) fn set_before_publish_hook_for_test(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self
            .before_publish_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(hook);
    }
    pub(crate) fn register_in_flight(&self, op_id: i64, ticket: u64, tool: &str) {
        if op_id <= 0 {
            return;
        }
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.retired_uncertain.retain(|&id| id != op_id);
        st.entries.entry(op_id).or_insert_with(|| IsolatedOpEntry {
            ticket,
            tool: tool.to_owned(),
            phase: IsolatedOpPhase::InFlight,
        });
    }

    /// Atomically transition `op_id` to a verified non-unknown disposition (or `UncertainClaimed`
    /// for `Outcome::Unknown`). If Stop already won and claimed uncertainty while the op was in
    /// flight (even if `clear_ticket` already retired the entry after durable SQLite commit,
    /// `R10-P1-06`), preserves `UncertainClaimed` except for `NotDispatched` (mathematically
    /// proven never dispatched). Returns `true` if verified settlement won.
    pub(crate) fn publish_outcome(
        &self,
        op_id: i64,
        ticket: u64,
        tool: &str,
        outcome: store::diagnostics::Outcome,
    ) -> bool {
        if op_id <= 0 {
            return false;
        }
        #[cfg(test)]
        {
            let hook = self
                .before_publish_hook
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(h) = hook {
                h();
            }
        }
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if outcome == store::diagnostics::Outcome::Unknown {
            st.entries.insert(
                op_id,
                IsolatedOpEntry {
                    ticket,
                    tool: tool.to_owned(),
                    phase: IsolatedOpPhase::UncertainClaimed,
                },
            );
            return false;
        }
        if st.retired_uncertain.contains(&op_id) {
            if outcome == store::diagnostics::Outcome::NotDispatched {
                st.retired_uncertain.retain(|&id| id != op_id);
                return true;
            }
            return false;
        }
        match st.entries.get_mut(&op_id) {
            Some(entry) if entry.phase == IsolatedOpPhase::UncertainClaimed => {
                if outcome == store::diagnostics::Outcome::NotDispatched {
                    entry.phase = IsolatedOpPhase::Verified(outcome);
                    true
                } else {
                    false
                }
            }
            Some(entry) => {
                entry.phase = IsolatedOpPhase::Verified(outcome);
                true
            }
            None => {
                st.entries.insert(
                    op_id,
                    IsolatedOpEntry {
                        ticket,
                        tool: tool.to_owned(),
                        phase: IsolatedOpPhase::Verified(outcome),
                    },
                );
                true
            }
        }
    }

    /// Atomically drain all `Verified` ops and transition all remaining `InFlight` ops to
    /// `UncertainClaimed` for `ticket_filter` (`None` = all tickets).
    #[allow(clippy::type_complexity)]
    pub(crate) fn reconcile_for_stop(
        &self,
        ticket_filter: Option<u64>,
    ) -> (
        Vec<(i64, u64, String, store::diagnostics::Outcome)>,
        Vec<(i64, u64, String)>,
    ) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut verified = Vec::new();
        let mut uncertain = Vec::new();
        let mut remove_ids = Vec::new();
        for (&op_id, entry) in st.entries.iter_mut() {
            if ticket_filter.is_some_and(|t| entry.ticket != t) {
                continue;
            }
            match entry.phase {
                IsolatedOpPhase::Verified(outcome) => {
                    verified.push((op_id, entry.ticket, entry.tool.clone(), outcome));
                    remove_ids.push(op_id);
                }
                IsolatedOpPhase::InFlight => {
                    entry.phase = IsolatedOpPhase::UncertainClaimed;
                    uncertain.push((op_id, entry.ticket, entry.tool.clone()));
                }
                IsolatedOpPhase::UncertainClaimed => {
                    uncertain.push((op_id, entry.ticket, entry.tool.clone()));
                }
            }
        }
        for id in remove_ids {
            st.entries.remove(&id);
        }
        (verified, uncertain)
    }

    /// Drain only already-verified ops without claiming in-flight ops uncertain (for `Event::Done`).
    pub(crate) fn drain_verified(
        &self,
        ticket_filter: Option<u64>,
    ) -> Vec<(i64, u64, String, store::diagnostics::Outcome)> {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut verified = Vec::new();
        let mut remove_ids = Vec::new();
        for (&op_id, entry) in st.entries.iter() {
            if ticket_filter.is_some_and(|t| entry.ticket != t) {
                continue;
            }
            if let IsolatedOpPhase::Verified(outcome) = entry.phase {
                verified.push((op_id, entry.ticket, entry.tool.clone(), outcome));
                remove_ids.push(op_id);
            }
        }
        for id in remove_ids {
            st.entries.remove(&id);
        }
        verified
    }

    /// Atomically claim any `InFlight` ops for `ticket_filter` as `UncertainClaimed` in memory
    /// without touching SQLite (for non-blocking GPUI Stop & Destroy, `R5-P1-03`).
    pub(crate) fn claim_in_flight_uncertain_in_memory(&self, ticket_filter: Option<u64>) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for entry in st.entries.values_mut() {
            if ticket_filter.is_some_and(|t| entry.ticket != t) {
                continue;
            }
            if entry.phase == IsolatedOpPhase::InFlight {
                entry.phase = IsolatedOpPhase::UncertainClaimed;
            }
        }
    }

    pub(crate) fn clear_ticket(&self, ticket: u64) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let retired_ids: Vec<i64> = st
            .entries
            .iter()
            .filter_map(|(&op_id, entry)| {
                (entry.ticket == ticket && entry.phase == IsolatedOpPhase::UncertainClaimed)
                    .then_some(op_id)
            })
            .collect();
        for op_id in retired_ids {
            st.mark_retired_uncertain(op_id);
        }
        st.entries.retain(|_, entry| entry.ticket != ticket);
    }

    /// Remove settled entries for `ticket` while preserving `UncertainClaimed` (`R8-P0-05`).
    pub(crate) fn clear_settled_for_ticket(&self, ticket: u64) {
        self.clear_settled_for_ticket_with_mode(ticket, false);
    }

    /// Remove settled entries for `ticket` while preserving `UncertainClaimed` (and, when
    /// `keep_in_flight` is true because terminal persistence failed/exhausted, preserving
    /// unresolved `InFlight` isolated mutations until terminal repair completes — `R14-P1-01`).
    pub(crate) fn clear_settled_for_ticket_with_mode(&self, ticket: u64, keep_in_flight: bool) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.entries.retain(|_, entry| {
            entry.ticket != ticket
                || entry.phase == IsolatedOpPhase::UncertainClaimed
                || (keep_in_flight && entry.phase == IsolatedOpPhase::InFlight)
        });
    }

    pub(crate) fn has_uncertain_for_ticket(&self, ticket: u64) -> bool {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.entries
            .values()
            .any(|entry| entry.ticket == ticket && entry.phase == IsolatedOpPhase::UncertainClaimed)
    }

    pub(crate) fn has_unresolved_or_uncertain_for_ticket(&self, ticket: u64) -> bool {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.entries.values().any(|entry| {
            entry.ticket == ticket
                && matches!(
                    entry.phase,
                    IsolatedOpPhase::InFlight
                        | IsolatedOpPhase::UncertainClaimed
                        | IsolatedOpPhase::Verified(store::diagnostics::Outcome::Unknown)
                )
        })
    }

    pub(crate) fn is_uncertain_claimed(&self, op_id: i64) -> bool {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.entries
            .get(&op_id)
            .is_some_and(|e| e.phase == IsolatedOpPhase::UncertainClaimed)
            || st.retired_uncertain.contains(&op_id)
    }

    pub(crate) fn remove_op(&self, op_id: i64) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.entries.remove(&op_id);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingReceiverRevocation {
    /// Revoke ALL `DataCategory` grants with `grant_gen <= cutoff_gen` (or all existing grants
    /// when `cutoff_gen == None`) for every receiver EXCEPT `keep_fps` (`R25-P1-02`, `R26-P1-04`,
    /// `R26-P1-05`, `R28-P1-02`).
    #[allow(dead_code)]
    AllExcept {
        keep_fps: Vec<String>,
        cutoff_gen: Option<u64>,
        quarantine_id: Option<u64>,
    },
    /// Revoke ALL `DataCategory` grants with `grant_gen <= cutoff_gen` (or all existing grants
    /// when `cutoff_gen == None`) for every receiver EXCEPT the persisted pinned Minutes receiver
    /// resolved inside SQLite once unlocked (`R27-P1-02`, `R28-P1-01`, `R28-P1-02`, `R28-P1-03`).
    AllExceptPersistedMinutes {
        cutoff_gen: Option<u64>,
        quarantine_id: Option<u64>,
    },
    /// Revoke ALL `DataCategory` grants with `grant_gen <= cutoff_gen` (or all existing grants
    /// when `cutoff_gen == None`) for one specific receiver fingerprint (`R26-P1-05`, `R28-P1-02`).
    ForFingerprint {
        fingerprint: String,
        cutoff_gen: Option<u64>,
        quarantine_id: Option<u64>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct PendingRestrictiveConsent {
    pub(crate) consent: research::ResearchConsent,
    /// `true` if a durable revocation quarantine was ALREADY active before this transient
    /// contention retry was queued (`R11-P1-02`, `R11-P1-03`).
    pub(crate) had_durable_quarantine_before: bool,
    /// `true` when this pending restrictive retry stems from an emergency global revocation
    /// while `Sidepanel` was active (`R19-P1-02`): automatic deferred repair MUST persist
    /// `scope='sidepanel_emergency'` instead of clearing Sidepanel quarantine!
    pub(crate) preserve_sidepanel_emergency: bool,
}

type PendingToolEvidenceMap = Arc<std::sync::Mutex<HashMap<i64, ToolEvidenceHint>>>;

pub struct Host {
    pub(crate) extension: String,
    pub pair_advanced: bool,
    pub pair_settings: bool,
    pub review_legacy_grants: bool,
    pub(crate) chat_setup: Option<(u64, inference::Provider)>,
    pairing_notice: Option<String>,
    pub(crate) pair_copy_pending: bool,
    pub(crate) pair_visible_until: Option<std::time::Instant>,
    pub server: Option<wire::Server>,
    pub status: String,
    pub tools: bool,
    pub(crate) web_draft: Option<(String, bool)>,
    pub(crate) task_window_for: Option<String>,
    pub(crate) research_enabled: bool,
    pub(super) quick_research: bool,
    pub(crate) direct_browse_main: bool,
    pub(crate) direct_browse_mini: bool,
    pub(crate) research_consent: research::ResearchConsent,
    pub(crate) research_consent_live: Arc<std::sync::RwLock<research::ResearchConsent>>,
    pub(crate) research_revocation_quarantine: bool,
    /// `true` when an emergency global revocation interrupted a scoped consent that still
    /// included `Sidepanel` (`R16-P1-05`, `R18-P1-06`): blocks silent Sidepanel fallback into
    /// `MyChrome` without retaining revoked receiver/surface preferences in `research_consent`!
    pub(crate) sidepanel_quarantined_after_revocation_failure: bool,
    /// `true` when `scope='sidepanel_emergency'` still needs to be persisted durably in SQLite
    /// (`R21-P1-02`): unrelated Settings edits (e.g. enabling Main alone) MUST carry/enforce this
    /// obligation atomically and NEVER discharge it; only durable persistence or explicit Sidepanel
    /// resolution clears it!
    pub(crate) pending_sidepanel_emergency_persistence: bool,
    /// `true` when startup `ResearchConsent::load_checked` hit a transient SQLite error so
    /// in-memory consent is indeterminate (`R17-P1-04`): MUST reload durable preference and
    /// grants before permitting any Sidepanel fallback into authenticated `MyChrome`!
    pub(crate) research_consent_indeterminate: bool,
    pub(crate) pending_restrictive_research_consent: Option<PendingRestrictiveConsent>,
    pub(crate) pending_research_flags_refresh: bool,
    #[cfg(test)]
    pub(crate) after_finish_outcome_before_host_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    pub(crate) after_stop_finish_before_retire_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(crate) pending_loop_stops: VecDeque<(String, u64)>,
    pub(crate) pending_category_revocations:
        VecDeque<(store::taints::Receiver, store::taints::DataCategory)>,
    pub(crate) pending_receiver_grant_revocations: VecDeque<PendingReceiverRevocation>,
    pub(crate) pending_empty_pref_cleanup: bool,
    pub(crate) server_generation: u64,
    pub(crate) pending_pairing_id: Option<(u64, String)>,
    pub(crate) pending_config_broadcast: bool,
    #[cfg(test)]
    pub(crate) before_sync_research_flags_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    pub(crate) deferred_flush_delays_ms: Vec<u64>,
    pub(in crate::host) next_loop_generation: u64,
    pub(in crate::host) loop_generation_by_thread: HashMap<String, u64>,
    pub(crate) last_known_minutes_receiver: std::cell::RefCell<Option<store::taints::Receiver>>,
    #[cfg(test)]
    pub(crate) research_fetch_override: Option<ResearchFetchOverride>,
    #[cfg(test)]
    pub(crate) isolated_launcher_override: Option<coordinator::runtime::BrowserLauncher>,
    pub(crate) coordinator: coordinator::TaskCoordinator,
    pub(crate) research_workers_in_flight: Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) task_mode: coordinator::TaskMode,
    pub(crate) mode_before_page: Option<coordinator::TaskMode>,
    pub(crate) quick_task_mode: coordinator::TaskMode,
    pub(crate) quick_mode_epoch: u64,
    pub(crate) ticket_coordinator_tasks: HashMap<u64, String>,
    pub(crate) message_coordinator_tasks: HashMap<(String, i64), String>,
    pub(crate) op_coordinator_tasks: HashMap<i64, String>,
    op_coordinator_order: VecDeque<i64>,
    pub(crate) pending_tool_evidence: PendingToolEvidenceMap,
    pub(crate) op_ledger: IsolatedOpLedger,
    pub(in crate::host) receiver_grant_epoch: Arc<std::sync::atomic::AtomicU64>,
    pub(crate) research_prompt: Option<uuid::Uuid>,
    pub(crate) research_status: HashMap<u64, &'static str>,
    pub(crate) research_recovery: research::Recovery,
    public_receipts: VecDeque<public_receipt::Receipt>,
    pub(crate) cruise: cruise::State,
    pub(crate) digests: manage::Digests,
    probes: HashMap<u64, probe::Running>,
    suggestions: HashMap<u64, probe::semantic::Proposal>,
    context_reviews: HashMap<u64, routes::ContextReview>,
    remote: Option<(inference::Endpoint, String, u64)>,
    cruise_watchers: HashSet<u64>,
    remote_epoch: u64,
    remote_read: Option<remote_read::Grant>,
    remote_browser: Option<remote_read::Grant>,
    pub peers: HashSet<u64>,
    handoff: Option<handoff::Pending>,
    pub(crate) handoff_status: String,
    board_editors: HashMap<String, (u64, u64, uuid::Uuid)>,
    followup_key: ring::hmac::Key,
    advice: fleet::Advice,
    briefs: fleet::brief_run::Sessions,
    live: HashMap<u64, Live>,
    loops: HashMap<String, progress::Permit>,
    queued: HashMap<String, VecDeque<(u64, Value)>>,
    browser: browser::Browser,
    history: history::Exports,
    activity: activity::State,
    mini: mini::State,
    pub(crate) env: env::Queue,
    pub(crate) book: book::Book,
    #[cfg(target_os = "macos")]
    pub(crate) apps: apps::Apps,
    #[cfg(windows)]
    identity: Option<identities::Pending>,
    pub(crate) meetings: meetings::Meetings,
    plugins: plugins::State,
    import: Option<import::Pending>,
    notes: Option<manage::obsidian::Pending>,
    pub resume: bool,
    pub(crate) keep_running: bool,
    pub(crate) controller: Option<control::Server>,
    pub(crate) outbound: outbound::State,
    uploads: uploads::Uploads,
    parsing: HashMap<String, attachment::Pending>,
    overlay: Option<(uuid::Uuid, String)>,
    ticker: Option<Task<()>>,
}

impl Host {
    pub(crate) fn signal_nonblocking_cancels(&mut self) {
        self.meetings.cancel_assistant_model_jobs();
        self.probes.values().for_each(|p| p.cancel());
        self.digests.stop(None);
        self.mini.signal_stop();
        self.coordinator.signal_cancel_all();
    }

    pub(crate) fn has_auxiliary_model_work(&self) -> bool {
        !self.probes.is_empty() || self.digests.busy() || self.mini.has_active()
    }

    fn cancel_queue(&mut self, id: &str, reason: &str) -> bool {
        let Some(queue) = self.queued.remove(id) else {
            return false;
        };
        for (peer, m) in queue {
            self.response(
                peer,
                &m,
                json!({
                    "type": "chat.error",
                    "thread_id": id,
                    "error": reason,
                    "secondary_request": true
                }),
            );
        }
        true
    }
    fn cancel_queues(&mut self) {
        for id in self.queued.keys().cloned().collect::<Vec<_>>() {
            self.cancel_queue(&id, "cancelled");
        }
    }
    pub fn new(local: Option<&Store>) -> Self {
        let (
            research_consent,
            research_consent_indeterminate,
            sidepanel_emergency,
            pending_sidepanel_emergency_persistence,
            pending_empty_pref_cleanup,
        ) = match local {
            Some(db) => match research::ResearchConsent::load_checked_with_state(db) {
                Ok((consent, sidepanel_emergency, needs_persistence, needs_empty_pref_cleanup)) => {
                    (
                        consent,
                        false,
                        sidepanel_emergency,
                        needs_persistence,
                        needs_empty_pref_cleanup,
                    )
                }
                Err(_) => (
                    research::ResearchConsent {
                        v2: true,
                        ..Default::default()
                    },
                    true,
                    false,
                    false,
                    false,
                ),
            },
            None => (
                research::ResearchConsent::default(),
                false,
                false,
                false,
                false,
            ),
        };
        // Restoring a conversation database alone does not restore the
        // pairing file. Keep the saved extension restriction for pair(), but
        // do not offer a reconnect that can only fail with "请先配对".
        let extension = local
            .filter(|s| !matches!(s.directory().and_then(wire::key::remembered), Ok(None)))
            .and_then(|s| s.get("paired_extension").ok().flatten())
            .unwrap_or_default();
        Self {
            extension,
            pair_advanced: false,
            pair_settings: false,
            review_legacy_grants: false,
            chat_setup: None,
            pairing_notice: None,
            pair_copy_pending: false,
            pair_visible_until: None,
            server: None,
            status: String::new(),
            tools: false,
            web_draft: None,
            task_window_for: None,
            // Each surface derives its own enabled state independently.
            research_enabled: research_consent
                .surfaces
                .contains(&research::ResearchSurface::Main),
            quick_research: research_consent
                .surfaces
                .contains(&research::ResearchSurface::Mini),
            direct_browse_main: research_consent
                .surfaces
                .contains(&research::ResearchSurface::Main),
            direct_browse_mini: research_consent
                .surfaces
                .contains(&research::ResearchSurface::Mini),
            research_consent_live: Arc::new(std::sync::RwLock::new(research_consent.clone())),
            research_revocation_quarantine: false,
            sidepanel_quarantined_after_revocation_failure: sidepanel_emergency,
            pending_sidepanel_emergency_persistence,
            research_consent_indeterminate,
            pending_restrictive_research_consent: None,
            pending_research_flags_refresh: research_consent_indeterminate,
            #[cfg(test)]
            after_finish_outcome_before_host_hook: None,
            #[cfg(test)]
            after_stop_finish_before_retire_hook: None,
            pending_loop_stops: VecDeque::new(),
            pending_category_revocations: VecDeque::new(),
            pending_receiver_grant_revocations: VecDeque::new(),
            pending_empty_pref_cleanup,
            server_generation: 0,
            pending_pairing_id: None,
            pending_config_broadcast: false,
            #[cfg(test)]
            before_sync_research_flags_hook: None,
            #[cfg(test)]
            deferred_flush_delays_ms: Vec::new(),
            next_loop_generation: 0,
            loop_generation_by_thread: HashMap::new(),
            last_known_minutes_receiver: std::cell::RefCell::new(None),
            research_consent,
            #[cfg(test)]
            research_fetch_override: None,
            #[cfg(test)]
            isolated_launcher_override: None,
            coordinator: coordinator::TaskCoordinator::new(),
            research_workers_in_flight: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            task_mode: coordinator::TaskMode::Auto,
            mode_before_page: None,
            quick_task_mode: coordinator::TaskMode::Auto,
            quick_mode_epoch: 0,
            ticket_coordinator_tasks: HashMap::new(),
            message_coordinator_tasks: HashMap::new(),
            op_coordinator_tasks: HashMap::new(),
            op_coordinator_order: VecDeque::new(),
            pending_tool_evidence: Arc::new(std::sync::Mutex::new(HashMap::new())),
            op_ledger: IsolatedOpLedger::default(),
            receiver_grant_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            research_prompt: None,
            research_status: HashMap::new(),
            research_recovery: Default::default(),
            public_receipts: VecDeque::new(),
            cruise: Default::default(),
            digests: Default::default(),
            probes: Default::default(),
            suggestions: Default::default(),
            context_reviews: Default::default(),
            remote: None,
            cruise_watchers: HashSet::new(),
            remote_epoch: 0,
            remote_read: None,
            remote_browser: None,
            peers: HashSet::new(),
            handoff: None,
            handoff_status: String::new(),
            board_editors: Default::default(),
            advice: Default::default(),
            briefs: Default::default(),
            followup_key: ring::hmac::Key::new(
                ring::hmac::HMAC_SHA256,
                uuid::Uuid::new_v4().as_bytes(),
            ),
            live: HashMap::new(),
            loops: HashMap::new(),
            queued: HashMap::new(),
            browser: browser::Browser::new(),
            history: Default::default(),
            activity: Default::default(),
            mini: Default::default(),
            env: Default::default(),
            book: Default::default(),
            #[cfg(target_os = "macos")]
            apps: Default::default(),
            #[cfg(windows)]
            identity: None,
            meetings: Default::default(),
            resume: false,
            keep_running: false,
            controller: None,
            outbound: Default::default(),
            plugins: Default::default(),
            import: None,
            notes: None,
            uploads: Default::default(),
            parsing: HashMap::new(),
            overlay: None,
            ticker: None,
        }
    }
    pub(crate) fn active(&self, peer: u64) -> bool {
        self.server.as_ref().is_some_and(|s| s.active(peer))
    }
    pub(crate) fn owns_live_peer(&self, ticket: u64, peer: u64) -> bool {
        self.live.get(&ticket).is_some_and(|r| r.peer == Some(peer))
    }
    pub(crate) fn send(&self, peer: u64, msg: Value) {
        if let Some(server) = &self.server
            && !server.send(peer, msg)
        {
            server.disconnect(peer);
        }
    }
    #[cfg(test)]
    pub(crate) fn set_live_receiver_for_test(
        &mut self,
        ticket: u64,
        receiver: store::taints::Receiver,
    ) {
        if let Some(run) = self.live.get_mut(&ticket) {
            run.receiver = Some(receiver);
        }
    }

    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    pub(super) fn browser_dispatch_for_test(
        &mut self,
        peer: u64,
        thread: &str,
        tool: &str,
        args: Value,
    ) -> std::result::Result<
        (
            Vec<(u64, Value)>,
            async_channel::Receiver<std::result::Result<Value, String>>,
        ),
        String,
    > {
        self.browser.dispatch(peer, thread, tool, args)
    }

    #[cfg(test)]
    pub(super) fn handle_browser_for_test(&mut self, peer: u64, msg: &Value) -> Vec<(u64, Value)> {
        self.browser.handle(peer, msg)
    }

    #[cfg(test)]
    pub(super) fn set_pending_confirmation_receiver_for_test(
        &mut self,
        thread: &str,
        receiver: crate::store::taints::Receiver,
        display_url: Option<String>,
        preview: Option<String>,
    ) {
        self.browser
            .set_pending_receiver_for_test(thread, receiver, display_url, preview);
    }

    pub(crate) fn pending_confirmations(
        &self,
        thread: Option<&str>,
    ) -> Vec<browser::PendingConfirmationView> {
        let mut items = self.browser.pending_confirmations(thread);
        // A socket can drop before its disconnect event reaches either editor.
        items.retain(|item| self.active(item.peer));
        items
    }

    pub(crate) fn in_flight_side_effect(&self, thread: &str) -> Option<&'static str> {
        self.browser
            .in_flight_side_effect(thread)
            .or_else(|| self.plugins.in_flight_mcp(thread))
    }
    pub(super) fn record_dispatched_frames(
        &mut self,
        db: &Store,
        frames: &[(u64, Value)],
    ) -> Result<()> {
        let mut to_record = Vec::new();
        for (peer, frame) in frames {
            if frame["type"] == "tool.execute"
                && let Some(call_id) = frame["tool_call_id"].as_str()
                && let Some(tool_name) = frame["tool_name"].as_str()
            {
                let Some(thread) = self.browser.thread_for_call_id(call_id).map(str::to_owned)
                else {
                    continue;
                };
                let outbound = frame["outbound"] == true;
                // Stage 1 of 2-stage `browser_download` or v2 read-only resolve (`activate_link`
                // `phase=="resolve"` / `press_key` `phase=="resolve_enter"`) only inspects metadata
                // (read-only); Stage 2/3 is the actual side effect (`R20-P2-06`).
                let is_stage1_readonly = (tool_name == "browser_download"
                    && frame["params"].get("native_download").is_none())
                    || (tool_name == "activate_link" && frame["params"]["phase"] == "resolve")
                    || (tool_name == "press_key" && frame["params"]["phase"] == "resolve_enter");
                let side_effect = !is_stage1_readonly && inference::is_side_effect_tool(tool_name);
                let tab_id = frame["params"]["tabId"]
                    .as_i64()
                    .or_else(|| frame["params"]["tab_id"].as_i64())
                    .filter(|&id| id > 0);
                let origin_peer = self.browser.peer_instance(*peer).map(str::to_owned);
                let navigation_key = frame["navigation_key"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                to_record.push((
                    call_id.to_owned(),
                    thread,
                    tool_name.to_owned(),
                    outbound,
                    side_effect,
                    tab_id,
                    origin_peer,
                    navigation_key,
                ));
            }
        }
        for (
            call_id,
            thread,
            tool_name,
            outbound,
            side_effect,
            tab_id,
            origin_peer,
            navigation_key,
        ) in &to_record
        {
            let side_effect = *side_effect;
            let tab_id = *tab_id;
            let persisted = if *outbound {
                // Authenticate outbound binding against the active outbound lease
                // and journal against the durable `outbound_dispatched` table (R3-P1-08).
                if self.outbound.owns_thread(thread) {
                    db.record_outbound_dispatched(call_id, thread, tool_name, side_effect)
                } else {
                    Err("未找到有效的外部助手授权租约，已阻止派发。".to_owned())
                }
            } else {
                db.mark_pending_dispatched_for_thread_with_tab(
                    thread,
                    tool_name,
                    side_effect,
                    if side_effect { tab_id } else { None },
                    if side_effect {
                        origin_peer.as_deref()
                    } else {
                        None
                    },
                    if side_effect {
                        navigation_key.as_deref()
                    } else {
                        None
                    },
                )
            };
            if let Err(e) = persisted {
                for (abort_id, _, _, _, _, _, _, _) in &to_record {
                    self.browser.abort_unsent_call(abort_id, &e);
                }
                return Err(e);
            }
            if !*outbound
                && side_effect
                && let Some(run) = self.live.values_mut().find(|r| r.turn.thread == *thread)
            {
                // Always overwrite (including `None` for tab-less side effects like `create_tab`)
                // so a later uncertain op can NEVER inherit an earlier succeeded op's tab ID (`R46-P1-08`).
                run.last_dispatched_target = tab_id.and_then(|tid| {
                    origin_peer
                        .clone()
                        .map(|inst| (tid, inst, navigation_key.clone()))
                });
            }
        }
        Ok(())
    }
    fn send_all(&self, events: Vec<(u64, Value)>) {
        for (peer, value) in events {
            if peer != 0 {
                self.send(peer, value);
            }
        }
    }
    pub(crate) fn broadcast(&self, msg: Value) {
        for &peer in &self.peers {
            self.send(peer, msg.clone());
        }
    }
    fn response(&self, peer: u64, m: &Value, mut reply: Value) {
        if let Some(id) = m["id"].as_str().filter(|s| s.len() <= 256) {
            reply["id"] = json!(id);
        }
        self.send(peer, reply);
    }
    pub fn updated(&self, db: &Store, id: i64) {
        let _ = self.broadcast_update_with_title(db, id);
    }
    fn broadcast_update_with_title(&self, db: &Store, id: i64) -> Option<String> {
        if !self.peers.is_empty()
            && let Ok(row) = db.host_row(id)
        {
            let title = row["alias"].as_str().map(str::to_owned);
            self.broadcast(json!({"type":"thread.updated","thread":row}));
            return title;
        }
        None
    }
    pub(crate) fn ensure_desktop_removable(&self, id: &str) -> Result<()> {
        self.ensure_removable(id)?;
        if !self.template_idle(id) || !self.turn_writer(id, 0) {
            return Err("请先结束这段对话中进行的任务或附件传输。".into());
        }
        Ok(())
    }
    pub(crate) fn ensure_removable(&self, id: &str) -> Result<()> {
        if self.briefs.busy(id) {
            return Err("请先在任务板停止按材料交付。".into());
        }
        if self
            .overlay
            .as_ref()
            .is_some_and(|(_, thread)| thread == id)
            || self.browser.in_overlay(id)
        {
            return Err("请先在快速对话浮窗中保留草稿并交还侧栏。".into());
        }
        if self.plugins.busy_for(id) || self.parsing_for(id) {
            return Err("请先结束此对话中的程序调用或附件传输。".into());
        }
        Ok(())
    }
    // Authenticated panels share the user's workspace. Only the writer
    // holding this board's current composer lease may change or destroy it.
    pub(super) fn board_editor(&self, public: &str, peer: u64) -> bool {
        self.board_editors
            .get(public)
            .is_none_or(|(owner, rev, _)| {
                *owner == peer
                    || !self.peers.contains(owner)
                    || self
                        .browser
                        .revision(public)
                        .is_some_and(|current| current != *rev)
            })
    }
    // Hold the writer while the first turn is in flight, before a board
    // exists. Native overlay turns have their own composer lease.
    fn turn_writer(&self, public: &str, peer: u64) -> bool {
        self.live.values().all(|run| {
            run.turn.thread != public
                || run.worker.is_some()
                || run.overlay
                || run.peer.is_none_or(|p| p == peer || !self.active(p))
        }) && self
            .queued
            .get(public)
            .is_none_or(|q| q.iter().all(|(p, _)| *p == peer))
            && self.parsing.get(public).is_none_or(|p| p.peer == peer)
            && self.uploads.stage_owner(public).is_none_or(|p| p == peer)
    }
    fn claim_board(&mut self, public: &str, peer: u64) {
        if let Some(rev) = self.browser.revision(public) {
            self.board_editors
                .insert(public.to_owned(), (peer, rev, uuid::Uuid::new_v4()));
        }
    }
    fn release_editor(&mut self, id: &str) {
        if let Some((peer, _, _)) = self.board_editors.remove(id) {
            self.send(
                peer,
                json!({"type":"fleet.followup.invalidated","thread_id":id}),
            );
        }
        self.browser.forget_parent_grants(id);
        if self
            .browser
            .reconnect
            .as_ref()
            .is_some_and(|r| r.parent == id)
        {
            self.cancel_reconnect();
        }
    }
    fn expire_editors(&mut self) {
        let stale: Vec<_> = self
            .board_editors
            .iter()
            .filter(|(id, (_, rev, _))| self.browser.revision(id) != Some(*rev))
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            self.release_editor(&id);
        }
    }
    pub(crate) fn forget_thread(&mut self, id: &str) {
        self.browser.forget_site(id);
        self.advice.forget(id);
        self.release_editor(id);
        self.cancel_upload_for(id);
        self.digests.stop_thread(id);
        self.loops.remove(id);
        self.plugins.stop_thread(id);
        let frames = self.browser.stop(id);
        self.send_all(frames);
        self.cancel_queue(id, "queued_predecessor_failed");
        if self
            .overlay
            .as_ref()
            .is_some_and(|(_, thread)| thread == id)
        {
            self.overlay = None;
            let frames = self.browser.disconnect(0);
            self.send_all(frames);
        }
    }
    pub(crate) fn workers_changed(&mut self, db: &Store, children: Vec<String>, mode: &str) {
        for key in children {
            if mode == "restore" {
                if let Ok(id) = db.host_id(&key, false)
                    && let Ok(row) = db.host_row(id)
                    && row["worker_released_at"].is_null()
                {
                    self.updated(db, id);
                }
            } else {
                self.forget_thread(&key);
                if mode == "hard" {
                    self.browser.forget_worker(&key);
                }
                self.broadcast(json!({"type":"thread.deleted","thread_id":key,"mode":mode}));
            }
        }
    }
    pub fn list_changed(&self, db: &Store, prior: String, mode: &str) {
        if mode != "restore" {
            self.broadcast(json!({"type":"thread.deleted","thread_id":prior,"mode":mode}));
        }
        if !self.peers.is_empty()
            && let Ok(rows) = db.host_list(&Value::Null)
        {
            self.broadcast(rows);
        }
    }
    pub fn track(&mut self, db: &Store, ticket: u64, peer: Option<u64>, retry: bool) {
        if self.server.is_none() {
            return;
        }
        if let Ok(turn) = db.host_turn(ticket) {
            self.digests.stop_thread(&turn.thread);
            let approval_title = self.broadcast_update_with_title(db, turn.row);
            if retry {
                for &p in &self.peers {
                    if let Ok(history) =
                        db.host_history_for_peer(turn.row, self.browser.peer_instance(p))
                    {
                        self.send(p, history);
                    }
                }
            } else {
                self.broadcast(turn.user.clone());
            }
            self.live.insert(
                ticket,
                Live {
                    turn,
                    approval_title,
                    peer,
                    mcp: None,
                    fleet_revision: None,
                    material_scope: Default::default(),
                    board_closed: false,
                    worker: None,
                    overlay: false,
                    tools_offered: false,
                    desktop_web_epoch: None,
                    web_intent: None,
                    cruise_ticket: None,
                    workspace_read: None,
                    remote_read: None,
                    remote_browser: None,
                    receiver: None,
                    accumulated_categories: std::collections::BTreeSet::new(),
                    entry_surface: if peer.is_some() {
                        store::diagnostics::EntrySurface::Sidepanel
                    } else {
                        store::diagnostics::EntrySurface::Main
                    },
                    delivery_mode: if peer.is_some() {
                        store::diagnostics::DeliveryMode::PanelTools
                    } else {
                        store::diagnostics::DeliveryMode::Text
                    },
                    routing_reason: if peer.is_some() {
                        store::diagnostics::RoutingReason::PanelToolsEnabled
                    } else {
                        store::diagnostics::RoutingReason::TextOnlySelected
                    },
                    #[cfg(target_os = "macos")]
                    launch: None,
                    pending: String::new(),
                    files: vec![],
                    upload_client_id: None,
                    last_dispatched_target: None,
                    coordinator_task_id: None,
                    coordinator_steps: HashMap::new(),
                    feedback: Default::default(),
                    page_reads: Default::default(),
                },
            );
        }
    }
    pub fn token(&mut self, ticket: u64, data: String) {
        if let Some(run) = self.live.get_mut(&ticket) {
            run.pending.push_str(&data);
            if run.pending.len() >= 32 * 1024 {
                self.flush(ticket);
            }
        }
    }
    fn flush(&mut self, ticket: u64) {
        let Some(run) = self.live.get_mut(&ticket) else {
            return;
        };
        if !run.pending.is_empty() {
            let message = json!({"type":"chat.token","thread_id":run.turn.thread,"content":std::mem::take(&mut run.pending)});
            self.broadcast(message);
        }
    }
    pub(crate) fn bind_coordinator_task(&mut self, ticket: u64, task_id: String) {
        self.ticket_coordinator_tasks
            .insert(ticket, task_id.clone());
        if let Some(run) = self.live.get_mut(&ticket) {
            run.coordinator_task_id = Some(task_id);
        }
    }

    /// Bind a coordinator task BOTH to its active `ticket` AND permanently in memory to
    /// its originating `(thread_public_id, assistant_line_id)` so subsequent text-only
    /// turns in the same thread NEVER inherit an earlier turn's inline evidence (`P1-02`).
    pub(crate) fn bind_coordinator_task_for_message(
        &mut self,
        ticket: u64,
        thread_id: &str,
        line_id: Option<i64>,
        task_id: String,
    ) {
        if let Some(lid) = line_id {
            self.message_coordinator_tasks
                .insert((thread_id.to_owned(), lid), task_id.clone());
        }
        self.bind_coordinator_task(ticket, task_id);
    }

    pub(crate) fn task_id_for_message(&self, thread_id: &str, line_id: i64) -> Option<&str> {
        self.message_coordinator_tasks
            .get(&(thread_id.to_owned(), line_id))
            .map(String::as_str)
    }

    pub(crate) fn coordinator_task_id_for_ticket(&self, ticket: u64) -> Option<&str> {
        self.ticket_coordinator_tasks
            .get(&ticket)
            .map(String::as_str)
            .or_else(|| {
                self.live
                    .get(&ticket)
                    .and_then(|r| r.coordinator_task_id.as_deref())
            })
    }

    #[cfg(test)]
    pub fn finished(
        &mut self,
        db: &Store,
        ticket: u64,
        result: &Result<Option<inference::CacheRead>>,
        commit: &Result<bool>,
    ) -> Option<String> {
        self.finished_with_line(db, ticket, None, result, commit, false)
    }

    #[cfg(test)]
    pub fn finished_with_line(
        &mut self,
        db: &Store,
        ticket: u64,
        line_id: Option<i64>,
        result: &Result<Option<inference::CacheRead>>,
        commit: &Result<bool>,
        cancelled_before_commit: bool,
    ) -> Option<String> {
        self.finished_with_line_and_outcome(
            db,
            ticket,
            line_id,
            result,
            commit,
            cancelled_before_commit,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finished_with_line_and_outcome(
        &mut self,
        db: &Store,
        ticket: u64,
        line_id: Option<i64>,
        result: &Result<Option<inference::CacheRead>>,
        commit: &Result<bool>,
        cancelled_before_commit: bool,
        committed_body: Option<&str>,
        committed_uncertain: Option<bool>,
    ) -> Option<String> {
        self.flush(ticket);
        self.plugins.retire_mcp(ticket);
        let mapped_tid = self.ticket_coordinator_tasks.remove(&ticket);
        let orig_err = result.as_ref().err();
        // Single authoritative cancellation decision frozen BEFORE SQLite commit (`R15-P1-03`):
        // a peer backpressure drop during `self.flush(ticket)` setting `task.cancel` AFTER
        // SQLite already committed `Completed` MUST NOT contradict SQLite and wire `chat.done`!
        let explicitly_stopped = cancelled_before_commit
            || orig_err.is_some_and(|e| {
                e == inference::CANCELLED || e == "已停止生成" || e == "网页任务已停止。"
            });
        let Some(run) = self.live.remove(&ticket) else {
            // Standalone desktop mode (no extension server): settle the bound `TaskCoordinator`
            // task authoritatively against SQLite's committed `FinishOutcome` + in-memory
            // operation uncertainty (`P1-16`, `R3-P1-04`, `R15-P1-03`, `R19-P1-04`), NEVER
            // letting a subsequent post-commit diagnostic query error contradict a committed
            // SQLite outcome!
            if let Some(tid) = mapped_tid.as_deref() {
                let db_uncertain = match committed_uncertain {
                    Some(true) => true,
                    Some(false) => {
                        line_id.is_some_and(|line| db.has_dispatched_or_uncertain_in_memory(line))
                            || self
                                .op_ledger
                                .has_unresolved_or_uncertain_for_ticket(ticket)
                    }
                    None => line_id.is_some_and(|line| match db.has_uncertain_operation(line) {
                        Ok(v) => v,
                        Err(e)
                            if e.contains("database is locked")
                                || e.contains("database is busy") =>
                        {
                            db.has_dispatched_or_uncertain_in_memory(line)
                                || self
                                    .op_ledger
                                    .has_unresolved_or_uncertain_for_ticket(ticket)
                        }
                        Err(_) => true,
                    }),
                };
                let view = self.coordinator.task_view(tid);
                let already_uncertain = view.as_ref().is_some_and(|v| v.outcome_unknown);
                let had_login_wall = view.as_ref().is_some_and(|v| {
                    v.login_wall_detected
                        || v.status == coordinator::TaskStatus::AwaitingLoginEscalation
                });
                let uncertain = db_uncertain
                    || already_uncertain
                    || orig_err.is_some_and(|e| is_uncertain_error_text(e));
                let terminal_ok = matches!(commit, Ok(true))
                    && result.is_ok()
                    && !uncertain
                    && !explicitly_stopped;
                if uncertain {
                    self.coordinator.finish_task_with_mode(
                        tid,
                        coordinator::TaskStatus::OutcomeUnknown,
                        store::diagnostics::OUTCOME_UNKNOWN_STOP,
                        true,
                    );
                } else if terminal_ok && had_login_wall {
                    self.coordinator.finish_task_with_mode(
                        tid,
                        coordinator::TaskStatus::AwaitingLoginEscalation,
                        "检测到登录页或验证码表单。可在 Chrome 侧栏继续，或点「当前页」核对要使用的标签页。",
                        false,
                    );
                } else if terminal_ok {
                    self.coordinator.finish_task_with_mode(
                        tid,
                        coordinator::TaskStatus::Completed,
                        "任务已完成。",
                        false,
                    );
                } else {
                    let is_cancelled = explicitly_stopped || matches!(commit, Ok(false));
                    let err_summary = if explicitly_stopped {
                        "已停止生成".to_owned()
                    } else if commit.is_err() {
                        "回复保存失败，请重新打开会话".to_owned()
                    } else {
                        orig_err.cloned().unwrap_or_else(|| "任务已停止".into())
                    };
                    self.coordinator.finish_task_with_mode(
                        tid,
                        if is_cancelled {
                            coordinator::TaskStatus::Stopped
                        } else {
                            coordinator::TaskStatus::Failed
                        },
                        err_summary,
                        false,
                    );
                }
            }
            return None;
        };
        let id = run.turn.thread.as_str();
        let frames = self.browser.stop(id);
        self.send_all(frames);
        let reply = if matches!(commit, Ok(true)) && result.is_ok() && !explicitly_stopped {
            let body_res = match committed_body {
                Some(body) => Ok(body.to_owned()),
                None => db.host_reply(&run.turn),
            };
            body_res.map(|body|json!({"type":"chat.done","thread_id":id,"message_id":run.turn.reply,"content":body,"finish_reason":"stop"}))
        } else {
            Err(if commit.is_err() {
                // Preserve any original uncertain-operation notice even when SQLite finish failed (`R19-P1-07`).
                if let Some(orig) = orig_err.filter(|e| is_uncertain_error_text(e)) {
                    orig.clone()
                } else if explicitly_stopped {
                    "已停止生成".to_owned()
                } else {
                    "回复保存失败，请重新打开会话".to_owned()
                }
            } else {
                orig_err.cloned().unwrap_or_else(|| "任务已停止".into())
            })
        };
        // Derive uncertainty authoritatively from SQLite's committed `FinishOutcome` +
        // independently established in-memory operation uncertainty (`R19-P1-04`), querying
        // `db.has_uncertain_operation` ONLY when SQLite did not commit (`committed_uncertain.is_none()`).
        let db_uncertain = match committed_uncertain {
            Some(true) => true,
            Some(false) => {
                db.has_dispatched_or_uncertain_in_memory(run.turn.line)
                    || self
                        .op_ledger
                        .has_unresolved_or_uncertain_for_ticket(ticket)
                    || self.in_flight_side_effect(id).is_some()
            }
            None => match db.has_uncertain_operation(run.turn.line) {
                Ok(v) => v,
                Err(e) if e.contains("database is locked") || e.contains("database is busy") => {
                    db.has_dispatched_or_uncertain_in_memory(run.turn.line)
                        || self
                            .op_ledger
                            .has_unresolved_or_uncertain_for_ticket(ticket)
                        || self.in_flight_side_effect(id).is_some()
                }
                Err(_) => true,
            },
        };
        let uncertain = db_uncertain
            || orig_err.is_some_and(|e| is_uncertain_error_text(e))
            || reply.as_ref().is_err_and(|e| is_uncertain_error_text(e));
        let terminal_ok = reply.is_ok() && !uncertain && !explicitly_stopped;
        if let Some(tid) = run.coordinator_task_id.as_deref().or(mapped_tid.as_deref()) {
            let had_login_wall = self.coordinator.task_view(tid).is_some_and(|v| {
                v.login_wall_detected
                    || v.status == coordinator::TaskStatus::AwaitingLoginEscalation
            });
            if uncertain {
                self.coordinator.finish_task_with_mode(
                    tid,
                    coordinator::TaskStatus::OutcomeUnknown,
                    store::diagnostics::OUTCOME_UNKNOWN_STOP,
                    true,
                );
            } else if terminal_ok && had_login_wall {
                self.coordinator.finish_task_with_mode(
                    tid,
                    coordinator::TaskStatus::AwaitingLoginEscalation,
                    "检测到登录页或验证码表单。可在 Chrome 侧栏继续，或点「当前页」核对要使用的标签页。",
                    false,
                );
            } else if terminal_ok {
                self.coordinator.finish_task_with_mode(
                    tid,
                    coordinator::TaskStatus::Completed,
                    "任务已完成。",
                    false,
                );
            } else {
                let err_summary = reply
                    .as_ref()
                    .err()
                    .cloned()
                    .unwrap_or_else(|| "任务未完成。".into());
                let is_cancelled = explicitly_stopped || matches!(commit, Ok(false));
                self.coordinator.finish_task_with_mode(
                    tid,
                    if is_cancelled {
                        coordinator::TaskStatus::Stopped
                    } else {
                        coordinator::TaskStatus::Failed
                    },
                    err_summary,
                    false,
                );
            }
        }
        if let Err(e) = self.finish_progress(
            db,
            &run,
            terminal_ok,
            result.as_ref().ok().and_then(|r| *r).map_or(0, |r| r.input),
        ) {
            self.status = e;
            self.loops.remove(id);
            self.cancel_queue(id, "queued_predecessor_failed");
        }
        if uncertain {
            let err_text = reply
                .err()
                .unwrap_or_else(|| store::diagnostics::OUTCOME_UNKNOWN_STOP.to_owned());
            let base_frame = json!({
                "type": "chat.error",
                "thread_id": id,
                "message_id": run.turn.reply,
                "error": err_text,
                "interrupted": true,
                "outcome_unknown": true,
            });
            // Scope `outcome_unknown_tab_id` STRICTLY to the exact uncertain operation's
            // originating browser profile (`R46-P1-08`, `R46-P1-09`) — never broadcast one
            // profile's integer tab ID to another Chrome profile!
            let db_target = db.uncertain_operation_target(run.turn.line);
            for &p in &self.peers {
                let mut frame = base_frame.clone();
                if let Some((tab_id, Some(ref origin_inst), ref nav_key)) = db_target
                    && self.browser.peer_instance(p) == Some(origin_inst.as_str())
                {
                    frame["outcome_unknown_tab_id"] = json!(tab_id);
                    if let Some(nk) = nav_key {
                        frame["outcome_unknown_navigation_key"] = json!(nk);
                    }
                }
                self.send(p, frame);
            }
        } else {
            let terminal_frame = reply.unwrap_or_else(|e| {
                json!({
                    "type": "chat.error",
                    "thread_id": id,
                    "message_id": run.turn.reply,
                    "error": e,
                    "interrupted": true,
                })
            });
            self.broadcast(terminal_frame);
        }
        if !run.files.is_empty()
            && let Some(peer) = run.peer
        {
            let mut uploaded = json!({"type":"file.uploaded","thread_id":id,"files":run.files});
            if let Some(cid) = run.upload_client_id.as_deref() {
                uploaded["client_message_id"] = json!(cid);
            }
            self.send(peer, uploaded);
        }
        self.updated(db, run.turn.row);
        if !terminal_ok {
            self.cancel_queue(id, "queued_predecessor_failed");
            return None;
        }
        Some(run.turn.thread)
    }
    pub(crate) fn bind_peer_cancel(
        &self,
        peer: u64,
        cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> bool {
        if let Some(server) = &self.server
            && let Some(ok) = server.bind_cancel_if_known(peer, std::sync::Arc::clone(cancel))
        {
            return ok;
        }
        if !self.peers.contains(&peer) {
            cancel.store(true, std::sync::atomic::Ordering::Release);
            return false;
        }
        true
    }
    pub fn retire(&mut self, ticket: u64) {
        self.retire_request(ticket, None, false, None);
    }

    /// Drain any verified non-unknown isolated browser operation settlements recorded by
    /// worker threads into SQLite BEFORE terminal `finish()` runs, deferring to
    /// `Store::defer_verified_settlement` on transient SQLite lock contention (`R4-P1-02`, `R5-P1-01`).
    pub(crate) fn flush_verified_isolated_ops(
        &self,
        db: &store::Store,
        ticket_filter: Option<u64>,
    ) {
        let pending = self.op_ledger.drain_verified(ticket_filter);
        for (op_id, ticket, tool, outcome) in pending {
            if outcome == store::diagnostics::Outcome::Unknown {
                continue;
            }
            if db
                .finish_operation_by_id(op_id, ticket, &tool, outcome)
                .is_err()
            {
                db.defer_verified_settlement(op_id, &tool, outcome);
            }
        }
    }

    /// Centralized atomic reconciliation for EVERY Stop / model switch / revocation /
    /// quit path (`R5-P1-01`, `R5-P1-02`):
    /// 1. Atomically drains verified dispositions AND transitions any still-in-flight ops
    ///    to `UncertainClaimed` under ONE `IsolatedOpLedger` lock.
    /// 2. Persists verified dispositions into SQLite (falling back to `defer_verified_settlement`
    ///    so `Store::finish`'s atomic `BEGIN IMMEDIATE` flushes them before uncertainty promotion).
    /// 3. Promotes every `UncertainClaimed` op by immutable `op_id`, returning `true` if any
    ///    uncertainty write failed due to SQLite error/contention.
    pub(crate) fn reconcile_isolated_ops_for_stop(
        &self,
        db: &store::Store,
        ticket_filter: Option<u64>,
    ) -> bool {
        let (verified, uncertain) = self.op_ledger.reconcile_for_stop(ticket_filter);
        for (op_id, ticket, tool, outcome) in verified {
            if outcome == store::diagnostics::Outcome::Unknown {
                continue;
            }
            if db
                .finish_operation_by_id(op_id, ticket, &tool, outcome)
                .is_err()
            {
                db.defer_verified_settlement(op_id, &tool, outcome);
            }
        }
        let mut mark_failed = false;
        for (op_id, ticket, tool) in uncertain {
            if db
                .mark_operation_uncertain_by_id(op_id, ticket, &tool)
                .is_err()
            {
                mark_failed = true;
            }
        }
        mark_failed
    }

    /// Retain immutable `op_id -> task_id` identity across ticket retirement (`R7-P1-08`)
    /// so late `NotDispatched` proofs after `Stop` can still reconcile the originating
    /// coordinator task's `OutcomeUnknown` flag.
    pub(crate) fn record_op_coordinator_task(&mut self, op_id: i64, task_id: String) {
        if op_id <= 0 {
            return;
        }
        if !self.op_coordinator_tasks.contains_key(&op_id) {
            self.op_coordinator_order.push_back(op_id);
        }
        self.op_coordinator_tasks.insert(op_id, task_id);
        while self.op_coordinator_order.len() > 512 {
            if let Some(oldest) = self.op_coordinator_order.pop_front() {
                self.op_coordinator_tasks.remove(&oldest);
            }
        }
    }

    pub(crate) fn op_coordinator_task(&self, op_id: i64) -> Option<String> {
        self.op_coordinator_tasks.get(&op_id).cloned()
    }

    pub(crate) fn remove_op_coordinator_task(&mut self, op_id: i64) {
        self.op_coordinator_tasks.remove(&op_id);
    }

    /// Settle a tracked Chrome/Sidepanel tool call into `TaskCoordinator` steps,
    /// sanitized `EvidenceStore`, and `TaintSet` union (`P1-04`, `R4-P2-05`, `R7-P1-11`).
    pub(crate) fn settle_coordinator_tool_receipt(
        &mut self,
        ticket: u64,
        tool: &str,
        outcome: store::diagnostics::Outcome,
        op_id: Option<i64>,
        extra_taints: Option<store::taints::TaintSet>,
    ) {
        let Some(op_id) = op_id else {
            return;
        };
        // Always drain `pending_tool_evidence` FIRST so late receipts after retirement
        // NEVER leak retained page excerpts in memory (`R4-P2-05`)!
        let (provenance_url, provenance_title, provenance_excerpt) = self
            .pending_tool_evidence
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&op_id)
            .unwrap_or((None, None, None));
        let Some(run) = self.live.get_mut(&ticket) else {
            return;
        };
        let Some(coord_tid) = run.coordinator_task_id.clone() else {
            return;
        };
        let Some((step_id, started_at, url_hint, mut taints)) =
            run.coordinator_steps.remove(&op_id)
        else {
            return;
        };
        if let Some(extra) = extra_taints {
            taints.union_with(&extra);
        }
        let verification = match outcome {
            store::diagnostics::Outcome::Ok => coordinator::VerificationState::Verified,
            store::diagnostics::Outcome::Denied
            | store::diagnostics::Outcome::Failed
            | store::diagnostics::Outcome::NotDispatched
            | store::diagnostics::Outcome::ConfirmedRejected => {
                coordinator::VerificationState::Observed
            }
            store::diagnostics::Outcome::Unknown => coordinator::VerificationState::OutcomeUnknown,
        };
        let domain = if browser_tool_allowed_in_chrome_domain(tool) {
            coordinator::TrustDomain::LoggedInChrome
        } else {
            coordinator::TrustDomain::LocalTools
        };
        let elapsed_ms = started_at.elapsed().as_millis() as u64;
        self.coordinator
            .complete_step(&coord_tid, step_id, verification, elapsed_ms, None);
        self.coordinator.record_taints(&coord_tid, &taints);
        let default_url = if domain == coordinator::TrustDomain::LocalTools {
            format!("local-tool/{tool}")
        } else {
            "chrome-session".to_owned()
        };
        let url_display = provenance_url.or(url_hint).unwrap_or(default_url);
        let title_display = provenance_title.unwrap_or_else(|| tool.to_owned());
        let excerpt = if outcome == store::diagnostics::Outcome::Unknown {
            store::diagnostics::OUTCOME_UNKNOWN_STOP.to_owned()
        } else if let Some(real_excerpt) = provenance_excerpt.filter(|s| !s.trim().is_empty()) {
            real_excerpt
        } else {
            match outcome {
                store::diagnostics::Outcome::Ok => format!("工具 {tool} 执行已核验"),
                store::diagnostics::Outcome::Denied => format!("工具 {tool} 已被拒绝"),
                store::diagnostics::Outcome::NotDispatched => format!("工具 {tool} 未派发"),
                store::diagnostics::Outcome::Failed
                | store::diagnostics::Outcome::ConfirmedRejected => {
                    format!("工具 {tool} 未完成")
                }
                store::diagnostics::Outcome::Unknown => {
                    store::diagnostics::OUTCOME_UNKNOWN_STOP.to_owned()
                }
            }
        };
        self.coordinator.record_evidence(
            &coord_tid,
            domain,
            tool,
            &url_display,
            &title_display,
            &excerpt,
            verification,
            None,
            taints,
        );
        if outcome == store::diagnostics::Outcome::Unknown {
            self.coordinator.latch_outcome_unknown(
                &coord_tid,
                1,
                store::diagnostics::OUTCOME_UNKNOWN_STOP,
            );
        }
    }
    pub(crate) fn retire_uncertain_with_target(
        &mut self,
        ticket: u64,
        uncertain: bool,
        authoritative_target: Option<Option<store::diagnostics::OperationTarget>>,
    ) {
        self.retire_request(ticket, None, uncertain, authoritative_target);
    }
    #[cfg(test)]
    pub(crate) fn retire_uncertain(&mut self, ticket: u64, uncertain: bool) {
        self.retire_request(ticket, None, uncertain, None);
    }
    #[cfg(test)]
    pub(crate) fn seed_live_run_for_test(
        &mut self,
        ticket: u64,
        thread: &str,
        peer: u64,
        cached_target: Option<(i64, String, Option<String>)>,
    ) {
        self.live.insert(
            ticket,
            Live {
                approval_title: None,
                turn: Turn {
                    row: 1,
                    line: 1,
                    thread: thread.to_owned(),
                    reply: format!("reply-{ticket}"),
                    user: json!({"type":"chat.user","thread_id":thread}),
                },
                peer: Some(peer),
                mcp: None,
                fleet_revision: None,
                material_scope: Default::default(),
                board_closed: false,
                worker: None,
                overlay: false,
                tools_offered: false,
                desktop_web_epoch: None,
                web_intent: None,
                cruise_ticket: None,
                workspace_read: None,
                remote_read: None,
                remote_browser: None,
                receiver: None,
                accumulated_categories: std::collections::BTreeSet::new(),
                entry_surface: store::diagnostics::EntrySurface::Sidepanel,
                delivery_mode: store::diagnostics::DeliveryMode::PanelTools,
                routing_reason: store::diagnostics::RoutingReason::PanelToolsEnabled,
                #[cfg(target_os = "macos")]
                launch: None,
                pending: String::new(),
                files: vec![],
                upload_client_id: None,
                last_dispatched_target: cached_target,
                coordinator_task_id: None,
                coordinator_steps: HashMap::new(),
                feedback: Default::default(),
                page_reads: Default::default(),
            },
        );
    }
    fn release_ticket(&mut self, ticket: u64) -> Option<Live> {
        self.research_status.remove(&ticket);
        self.plugins.retire_mcp(ticket);
        #[cfg(target_os = "macos")]
        self.apps.cancel(ticket);
        let run = self.live.remove(&ticket);
        if let Some(ref r) = run
            && !r.coordinator_steps.is_empty()
        {
            let mut ev = self
                .pending_tool_evidence
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for op_id in r.coordinator_steps.keys() {
                ev.remove(op_id);
            }
        }
        run
    }
    fn retire_request(
        &mut self,
        ticket: u64,
        request: Option<(u64, &Value)>,
        uncertain: bool,
        authoritative_target: Option<Option<store::diagnostics::OperationTarget>>,
    ) {
        let mapped_tid = self.ticket_coordinator_tasks.remove(&ticket);
        if let Some(run) = self.release_ticket(ticket) {
            if let Some(tid) = run.coordinator_task_id.as_deref().or(mapped_tid.as_deref()) {
                if uncertain {
                    self.coordinator.finish_task(
                        tid,
                        coordinator::TaskStatus::OutcomeUnknown,
                        store::diagnostics::OUTCOME_UNKNOWN_STOP,
                    );
                } else {
                    self.coordinator.finish_task(
                        tid,
                        coordinator::TaskStatus::Stopped,
                        "网页任务已停止。",
                    );
                }
            }
            let id = &run.turn.thread;
            if !run.files.is_empty()
                && let Some(peer) = run.peer
            {
                let mut uploaded = json!({"type":"file.uploaded","thread_id":id,"files":run.files});
                if let Some(cid) = run.upload_client_id.as_deref() {
                    uploaded["client_message_id"] = json!(cid);
                }
                self.send(peer, uploaded);
            }
            self.cancel_queue(id, "queued_predecessor_failed");
            let frames = self.browser.stop(id);
            self.send_all(frames);
            // Emit ONE authoritative terminal frame keyed by the durable reply ID (`R18-P2-02`).
            let mut msg = json!({
                "type": "chat.aborted",
                "thread_id": id,
                "message_id": run.turn.reply,
                "stopped": true,
                "cancelled": true,
                "cancelled_upload": false,
            });
            if uncertain {
                msg["outcome_unknown"] = json!(true);
                msg["interrupted"] = json!(true);
                msg["warning"] = json!(store::diagnostics::OUTCOME_UNKNOWN_STOP);
            }
            // Prefer authoritative SQLite lookup for the exact uncertain operation (`R47-P1-08`, `R48-P1-08`):
            // when SQLite proves the uncertain op has NO browser tab (`Some(None)`, e.g. MCP,
            // Fleet, macOS app launch, or tab-less `create_tab`), NEVER fall back to an earlier
            // browser op's cached tab ID!
            let effective_target: Option<(i64, String, Option<String>)> = match authoritative_target
            {
                Some(Some((tid, Some(inst), nk))) => Some((tid, inst, nk)),
                Some(_) => None,
                None => run.last_dispatched_target,
            };
            for &p in &self.peers {
                let mut peer_msg = msg.clone();
                if uncertain
                    && let Some((tab_id, ref origin_inst, ref nav_key)) = effective_target
                    && self.browser.peer_instance(p) == Some(origin_inst.as_str())
                {
                    peer_msg["outcome_unknown_tab_id"] = json!(tab_id);
                    if let Some(nk) = nav_key {
                        peer_msg["outcome_unknown_navigation_key"] = json!(nk);
                    }
                }
                if let Some((_, m)) = request.filter(|(owner, _)| *owner == p) {
                    self.response(p, m, peer_msg);
                } else {
                    self.send(p, peer_msg);
                }
            }
        } else if let Some(tid) = mapped_tid.as_deref() {
            if uncertain {
                self.coordinator.finish_task(
                    tid,
                    coordinator::TaskStatus::OutcomeUnknown,
                    store::diagnostics::OUTCOME_UNKNOWN_STOP,
                );
            } else {
                self.coordinator
                    .finish_task(tid, coordinator::TaskStatus::Stopped, "任务已停止。");
            }
        }
    }
    #[allow(dead_code)]
    pub fn retire_all(&mut self) {
        self.retire_all_with_store(None);
    }
    pub(crate) fn retire_all_with_store(&mut self, db: Option<&Store>) {
        self.suggestions.clear();
        self.probes.clear();
        self.digests.stop(None);
        self.cancel_upload();
        self.cancel_queues();
        for ticket in self.live.keys().copied().collect::<Vec<_>>() {
            let (thread, line_id) = self
                .live
                .get(&ticket)
                .map(|r| (Some(r.turn.thread.clone()), Some(r.turn.line)))
                .unwrap_or((None, None));
            let uncertain = db.is_some_and(|s| {
                line_id
                    .map(|line| s.has_uncertain_operation(line).unwrap_or(true))
                    .unwrap_or_else(|| s.has_uncertain_for_ticket(ticket))
            }) || thread
                .as_deref()
                .and_then(|t| self.in_flight_side_effect(t))
                .is_some();
            let authoritative_target = if uncertain {
                match (db, line_id) {
                    (Some(s), Some(line)) => s.uncertain_operation_target_result(line).ok(),
                    _ => None,
                }
            } else {
                None
            };
            self.retire_request(ticket, None, uncertain, authoritative_target);
        }
    }
    pub fn close(&mut self) {
        self.pair_copy_pending = false;
        self.pair_visible_until = None;
        self.outbound_abort("BROWSER_DISCONNECTED");
        self.suggestions.clear();
        self.probes.clear();
        self.env.revoke(None);
        self.digests.revoke();
        self.remote = None;
        self.remote_read = None;
        self.remote_browser = None;
        self.cruise_watchers.clear();
        self.cancel_upload();

        self.activity.stop();
        // A desktop tool can still be running with the browser disconnected.
        self.mini.reset_panel();
        self.handoff = None;
        self.handoff_status.clear();
        #[cfg(target_os = "macos")]
        {
            self.apps = Default::default();
        }
        #[cfg(windows)]
        self.cancel_identity();
        self.meetings.reset();
        self.plugins = Default::default();
        if let Some(mut server) = self.server.take() {
            server.stop();
        }
        // Invalidate any superseded deferred pairing-ID flush bound to the closed server
        // (`R26-P2-02`) and clear deferred config broadcasts belonging to dropped peers.
        self.server_generation = self.server_generation.wrapping_add(1);
        self.pending_pairing_id = None;
        self.pending_config_broadcast = false;
        self.board_editors.clear();
        self.cancel_queues();
        self.peers.clear();
        self.overlay = None;
        self.browser = browser::Browser::new();
        self.live.clear();
        self.history = Default::default();
        self.loops.clear();
        self.ticker = None;
        self.tools = false;
        self.cruise.reset();
    }
}

impl Workspace {
    pub(crate) fn preflight_batch_event(&mut self, req: PreflightBatchRequest) {
        let unavailable = |msg: &str| {
            Err(vec![
                Some(inference::PreflightDenial::Unavailable(
                    msg.to_owned()
                ));
                req.calls.len()
            ])
        };
        let live_cruise = self.validate_cruise();
        // Fail CLOSED whenever store, live run, or receiver is unavailable (R3-P1-05).
        let Some(db) = &self.local else {
            let _ = req
                .reply
                .try_send(unavailable("本机存储不可用，已阻止本批次工具执行。"));
            return;
        };
        let Some(run) = self.host.live.get(&req.ticket) else {
            let _ = req
                .reply
                .try_send(unavailable("任务状态已结束，已阻止本批次工具执行。"));
            return;
        };
        let Some(receiver) = run.receiver.as_ref() else {
            let _ = req
                .reply
                .try_send(unavailable("接收方授权上下文缺失，已阻止本批次工具执行。"));
            return;
        };
        let thread_row = run.turn.row;
        let thread_public = run.turn.thread.clone();
        let run_peer = run.peer;
        let run_receiver = run.receiver.clone();
        let material_scope = run.material_scope.clone();
        let run_web_intent = run.web_intent.clone();
        let run_desktop_web_epoch = run.desktop_web_epoch;
        let run_worker_is_some = run.worker.is_some();
        let mut sim_board_closed = run.board_closed;
        let mut sim_worker_page_step = run.worker.as_ref().and_then(|o| o.preflight_page_step());
        let requested_create_allowed = run.remote_read.is_none()
            && run.worker.is_none()
            && !run.overlay
            && !run.feedback.started();
        let host_row = match db.host_row(thread_row) {
            Ok(row) => row,
            Err(e) => {
                let _ = req.reply.try_send(unavailable(&e));
                return;
            }
        };
        let cruise_eligible = run.worker.is_none()
            && !run.overlay
            && !run.desktop_web()
            && run.remote_read.is_none()
            && host_row["config_override"] == json!({});
        let mut sim_cruise = if cruise_eligible
            && let Some(peer) = run_peer
            && let Some(binding) = live_cruise
                .as_ref()
                .filter(|b| b.still_exclusive(&self.host))
        {
            self.host
                .cruise
                .preflight_snapshot(peer, run.cruise_ticket, Some(binding))
        } else {
            None
        };
        let mut denials = Vec::with_capacity(req.calls.len());
        let mut any_denied = false;
        // Wrap ALL local SQLite tool simulations (Fleet, board/cooperation, evidence
        // reviews/drafts, local learning/skills, and 48-row observation eviction) in
        // one rolled-back SQLite `SAVEPOINT preflight_batch` (`PreflightGuard`). Abort
        // immediately if transaction ownership is lost and explicitly verify rollback
        // + autocommit restoration BEFORE replying (`R22-P1-01`..`09`, `R23-P0-01`).
        let preflight_guard = match db.begin_preflight() {
            Ok(guard) => guard,
            Err(reason) => {
                let denials = req
                    .calls
                    .iter()
                    .map(|_| Some(inference::PreflightDenial::InvalidArguments(reason.clone())))
                    .collect();
                let _ = req.reply.try_send(Err(denials));
                return;
            }
        };
        let mut control_state = progress::ControlPreflightState::default();
        let mut browser_state = self.host.browser.preflight_state(run_peer, &thread_public);
        #[cfg(target_os = "macos")]
        let mut sim_host_app_launches: u64 = 0;
        let mut tx_lost_reason: Option<String> = None;
        for (idx, (name, args)) in req.calls.iter().enumerate() {
            if !preflight_guard.transaction_active() {
                tx_lost_reason = Some("预检外层事务已被中止，已阻止本批次执行。".into());
                break;
            }
            if sim_board_closed {
                any_denied = true;
                denials.push(Some(inference::PreflightDenial::InvalidArguments(
                    "任务板已结项，本轮不再执行工具。".into(),
                )));
                continue;
            }
            if control_state.is_blocked() {
                any_denied = true;
                denials.push(Some(inference::PreflightDenial::InvalidArguments(
                    "同批次前序步骤已声明阻塞并暂停任务，请勿继续附带其他工具调用。".into(),
                )));
                continue;
            }
            if let Some(opened) = req.task_window
                && (!web_intent::window_tool(name)
                    || opened.is_none()
                    || args["tabId"].as_u64() != opened)
            {
                any_denied = true;
                denials.push(Some(inference::PreflightDenial::InvalidArguments(
                    "任务窗口仅限操作已核对的网页。".into(),
                )));
                continue;
            }
            if let Some(epoch) = run_desktop_web_epoch
                && (run_peer.is_none_or(|p| self.host.web_connection() != Some((p, epoch)))
                    || !browser::tools()
                        .iter()
                        .any(|t| t["function"]["name"] == *name))
            {
                any_denied = true;
                denials.push(Some(inference::PreflightDenial::InvalidArguments(
                    "网页任务的连接或工具范围已变化。".into(),
                )));
                continue;
            }
            if let Err(reason) = check_tool_authorization(db, receiver, thread_row, name, args) {
                any_denied = true;
                denials.push(Some(inference::PreflightDenial::ReceiverGrantMissing(
                    reason,
                )));
                continue;
            }
            if run_worker_is_some {
                let permitted = if let Some(owner) = self
                    .host
                    .live
                    .get(&req.ticket)
                    .and_then(|r| r.worker.as_ref())
                    && let Some(peer) = run_peer
                {
                    if args.get("review_comparison").is_some() {
                        Ok(false)
                    } else {
                        owner.permits_read(&self.host, db, peer, &thread_public, name)
                    }
                } else {
                    Ok(false)
                };
                if !matches!(permitted, Ok(true)) {
                    any_denied = true;
                    denials.push(Some(inference::PreflightDenial::InvalidArguments(
                        "WORKER_READ_ONLY".into(),
                    )));
                    continue;
                }
                if let Some(step) = sim_worker_page_step {
                    let next_step = match (step, name.as_str()) {
                        (0, "list_tabs") => Some(1),
                        (1, "get_page_text") => Some(2),
                        _ => None,
                    };
                    if let Some(next) = next_step {
                        sim_worker_page_step = Some(next);
                    } else {
                        any_denied = true;
                        denials.push(Some(inference::PreflightDenial::InvalidArguments(
                            "WORKER_READ_ONLY".into(),
                        )));
                        continue;
                    }
                }
            } else if host_row["execution_policy"] == "plan_readonly" {
                any_denied = true;
                denials.push(Some(inference::PreflightDenial::InvalidArguments(
                    "loop_off".into(),
                )));
                continue;
            }
            if !store::packs::permits(&host_row, name) {
                any_denied = true;
                denials.push(Some(inference::PreflightDenial::InvalidArguments(
                    "此对话没有授权该工具".into(),
                )));
                continue;
            }
            if progress::is_control(name) {
                if let Err(reason) = self.host.validate_control_preflight(
                    db,
                    req.ticket,
                    name,
                    args,
                    idx,
                    &mut control_state,
                ) {
                    any_denied = true;
                    denials.push(Some(inference::PreflightDenial::InvalidArguments(reason)));
                    continue;
                }
            } else {
                if matches!(name.as_str(), "workspace_list_dir" | "workspace_read_file")
                    && let Err(reason) = self
                        .host
                        .validate_workspace_read_preflight(db, req.ticket, name, args)
                {
                    any_denied = true;
                    denials.push(Some(inference::PreflightDenial::InvalidArguments(reason)));
                    if !preflight_guard.transaction_active() {
                        tx_lost_reason = Some("预检外层事务已被中止，已阻止本批次执行。".into());
                        break;
                    }
                    continue;
                }
                if name.starts_with("mcp_")
                    && let Err(reason) =
                        self.host.validate_mcp_preflight(db, req.ticket, name, args)
                {
                    any_denied = true;
                    denials.push(Some(inference::PreflightDenial::InvalidArguments(reason)));
                    if !preflight_guard.transaction_active() {
                        tx_lost_reason = Some("预检外层事务已被中止，已阻止本批次执行。".into());
                        break;
                    }
                    continue;
                }
                #[cfg(target_os = "macos")]
                if name == "host_app" {
                    let app_check: Result<()> = (|| {
                        let peer = run_peer.ok_or("浏览器连接或授权已失效")?;
                        self.host
                            .browser
                            .gate(peer, &thread_public)
                            .map_err(|_| "对话已交接。")?;
                        let (grant, scope) = self
                            .host
                            .live
                            .get(&req.ticket)
                            .and_then(|r| r.launch.as_ref())
                            .ok_or("未授权启动应用。")?;
                        self.host.apps.validate_preflight(
                            peer,
                            *grant,
                            scope,
                            args,
                            sim_host_app_launches,
                        )
                    })();
                    if let Err(reason) = app_check {
                        any_denied = true;
                        denials.push(Some(inference::PreflightDenial::InvalidArguments(reason)));
                        if !preflight_guard.transaction_active() {
                            tx_lost_reason =
                                Some("预检外层事务已被中止，已阻止本批次执行。".into());
                            break;
                        }
                        continue;
                    }
                    sim_host_app_launches = sim_host_app_launches.saturating_add(1);
                }
                if let Err(reason) = browser_state.validate_and_advance(
                    db,
                    thread_row,
                    idx,
                    name,
                    args,
                    run_receiver.as_ref(),
                    run_web_intent.as_ref(),
                    requested_create_allowed,
                    &mut sim_cruise,
                ) {
                    any_denied = true;
                    denials.push(Some(inference::PreflightDenial::InvalidArguments(reason)));
                    if !preflight_guard.transaction_active() {
                        tx_lost_reason = Some("预检外层事务已被中止，已阻止本批次执行。".into());
                        break;
                    }
                    continue;
                }
                if let Err(reason) = fleet::validate_preflight(
                    db,
                    &self.host,
                    thread_row,
                    run_peer,
                    run_receiver.as_ref(),
                    &material_scope,
                    name,
                    args,
                    &mut browser_state,
                ) {
                    any_denied = true;
                    denials.push(Some(inference::PreflightDenial::InvalidArguments(reason)));
                    if !preflight_guard.transaction_active() {
                        tx_lost_reason = Some("预检外层事务已被中止，已阻止本批次执行。".into());
                        break;
                    }
                    continue;
                }
                if name == "board_complete" {
                    sim_board_closed = true;
                }
                self.host.simulate_receipt_preflight(
                    db,
                    req.ticket,
                    name,
                    args,
                    &mut control_state,
                );
            }
            if !preflight_guard.transaction_active() {
                tx_lost_reason = Some("预检外层事务已被中止，已阻止本批次执行。".into());
                break;
            }
            denials.push(None);
        }
        let rollback_res = preflight_guard.rollback_and_verify();
        let outcome = if let Err(reason) = rollback_res {
            Err(req
                .calls
                .iter()
                .map(|_| Some(inference::PreflightDenial::InvalidArguments(reason.clone())))
                .collect())
        } else if let Some(reason) = tx_lost_reason {
            Err(req
                .calls
                .iter()
                .map(|_| Some(inference::PreflightDenial::InvalidArguments(reason.clone())))
                .collect())
        } else if any_denied {
            Err(denials)
        } else {
            Ok(())
        };
        let _ = req.reply.try_send(outcome);
    }

    /// Revalidate the current turn's accumulated persisted taints and tool
    /// disclosure categories against `receiver_grants` immediately before each
    /// outbound model HTTP request (R3-P1-05). Fails closed on DB error or revocation.
    pub(crate) fn recheck_disclosure_event(&mut self, req: RecheckDisclosureRequest) {
        let outcome = (|| -> Result<()> {
            let db = self
                .local
                .as_ref()
                .ok_or("本地存储不可用，已阻止发送模型请求。")?;
            let mut taints = db.active_line_taints_for_ticket(req.ticket)?;
            if req.local_disclosure_approved {
                taints.remove(store::taints::TaintClass::PrivateLocal);
            }
            db.check_receiver_disclosure(&req.receiver, &taints, false)
                .map_err(str::to_owned)?;
            let grants = db.receiver_grants(&req.receiver)?;
            if let Some(run) = self.host.live.get(&req.ticket) {
                for &cat in &run.accumulated_categories {
                    if !grants.permits_category(&req.receiver, cat) {
                        return Err(format!(
                            "当前模型接收方的「{}」授权已被撤销，已阻止继续发送模型请求。",
                            cat.label()
                        ));
                    }
                }
            }
            Ok(())
        })();
        let _ = req.reply.try_send(outcome);
    }

    // Event::Tool and Event::ToolReceipt share a FIFO. Only calls from
    // run_with_tools have that lifecycle (including a final cancellation).
    pub(crate) fn dispatch_tool_event(&mut self, call: ToolRequest) {
        // Atomic PENDING -> PREPARING claim check with active clock & cancel
        // BEFORE creating any operation row or sending any wire frame (P0-F).
        if call.cancel.load(std::sync::atomic::Ordering::Acquire)
            || call.active_clock.is_expired()
            || call
                .dispatch_gate
                .compare_exchange(
                    GATE_PENDING,
                    GATE_PREPARING,
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Acquire,
                )
                .is_err()
        {
            let _ = call
                .reply
                .try_send(Err("本轮执行时间超出时间上限，未向执行器派发。".into()));
            return;
        }
        let live = self.validate_cruise();
        let Some(db) = &mut self.local else { return };
        let mut started_op: Option<(u64, String, i64, Arc<std::sync::atomic::AtomicI64>)> = None;
        if !progress::is_control(&call.name) {
            let taints = if let Some(run) = self.host.live.get(&call.ticket)
                && let Some(receiver) = run.receiver.as_ref()
            {
                match check_tool_authorization(db, receiver, run.turn.row, &call.name, &call.args) {
                    Ok(t) => t,
                    Err(reason) => {
                        let _ = call.reply.try_send(Err(reason));
                        return;
                    }
                }
            } else {
                tool_taint_set(&call.name)
            };
            // Mandatory fail-closed taint persistence BEFORE operation start/dispatch (NEW-P0-01).
            if let Err(e) = db.add_line_taints(call.ticket, &taints) {
                let _ = call.reply.try_send(Err(e));
                return;
            }
            if let Some(run) = self.host.live.get_mut(&call.ticket) {
                for &cat in tool_required_categories(&call.name) {
                    run.accumulated_categories.insert(cat);
                }
                for cat in taints.required_categories() {
                    run.accumulated_categories.insert(cat);
                }
                if let Some(coord_tid) = run.coordinator_task_id.as_deref() {
                    self.host.coordinator.record_taints(coord_tid, &taints);
                }
            }
            match db.start_operation(call.ticket, &call.name) {
                Ok(op_id) => {
                    call.op_id
                        .store(op_id, std::sync::atomic::Ordering::Release);
                    if let Some(run) = self.host.live.get_mut(&call.ticket)
                        && let Some(coord_tid) = run.coordinator_task_id.clone()
                    {
                        let url_hint = call
                            .args
                            .get("url")
                            .and_then(Value::as_str)
                            .map(coordinator::sanitize_display_url_str);
                        if let Some(sid) = self.host.coordinator.begin_step(
                            &coord_tid,
                            &call.name,
                            &call.name,
                            url_hint.clone(),
                        ) {
                            run.coordinator_steps.insert(
                                op_id,
                                (sid, std::time::Instant::now(), url_hint, taints.clone()),
                            );
                        }
                        self.host.record_op_coordinator_task(op_id, coord_tid);
                    }
                    started_op = Some((call.ticket, call.name.clone(), op_id, call.op_id.clone()));
                }
                Err(e) => {
                    let _ = call.reply.try_send(Err(e));
                    return;
                }
            }
        }
        let launch = matches!(call.name.as_str(), "spawn_worker" | "board_claim_intent")
            .then(|| (call.ticket, call.op_id.clone()));
        let mut handback = None;
        let dispatched = self.host.dispatch_checked(db, call, live, &mut handback);
        if !dispatched && let Some((ticket, name, op_id, cell)) = started_op {
            self.host.settle_coordinator_tool_receipt(
                ticket,
                &name,
                store::diagnostics::Outcome::Failed,
                Some(op_id),
                None,
            );
            let _ = db.finish_operation_by_id(
                op_id,
                ticket,
                &name,
                store::diagnostics::Outcome::Failed,
            );
            cell.store(0, std::sync::atomic::Ordering::Release);
        }
        if let Some(command) = handback {
            self.execute_fleet(command, fleet::HandbackChoice::Use);
        } else if dispatched && let Some((ticket, op)) = launch {
            self.offer_handback(ticket, &op);
        }
    }
}

impl Host {
    /// Single unified final dispatch procedure shared by BOTH immediate
    /// (`Host::dispatch_checked`) and post-approval (`host/routes.rs`) wire
    /// execution (P0-06, P1-03):
    /// 1. Persist durable SQLite dispatch journal rows FIRST.
    /// 2. For every `tool.execute` frame, revalidate cancellation & remaining
    ///    active clock, then atomically commit the current stage's dispatch
    ///    gate (`PREPARING -> DISPATCHED`).
    /// 3. If any frame lost the race during journaling, abort it unsent, clean
    ///    up its unsent journal row, and exclude it from wire transmission.
    /// 4. Only after the gate commits, latch `sent_to_executor` and outbound
    ///    `Decision::Dispatched`, tighten execution budget, and send on wire.
    pub(in crate::host) fn commit_prepared_frames(
        &mut self,
        db: &Store,
        frames: Vec<(u64, Value)>,
    ) -> Result<()> {
        let mut execute_meta: Vec<(String, String, bool)> = Vec::new();
        for (_, frame) in &frames {
            if frame["type"] == "tool.execute"
                && let Some(call_id) = frame["tool_call_id"].as_str()
            {
                execute_meta.push((
                    call_id.to_owned(),
                    frame["tool_name"].as_str().unwrap_or_default().to_owned(),
                    frame["outbound"] == true,
                ));
            }
        }
        self.record_dispatched_frames(db, &frames)?;
        let mut blocked_ids = HashSet::new();
        for (call_id, tool_name, outbound) in &execute_meta {
            let outbound_invalid = *outbound
                && self
                    .browser
                    .thread_for_call_id(call_id)
                    .is_none_or(|t| !self.owns_active_outbound_lease(t));
            let committed = if outbound_invalid {
                Err((None, "外部助手请求已取消或过期，未向执行器派发。"))
            } else {
                self.browser.commit_prepared_frame(call_id)
            };
            match committed {
                Ok(()) => {}
                Err((op_id_opt, reason)) => {
                    self.browser.abort_unsent_call(call_id, reason);
                    if *outbound {
                        db.settle_unsent_outbound_dispatch(call_id);
                    } else if let Some(op_id) = op_id_opt {
                        db.settle_unsent_dispatch(op_id, tool_name);
                    }
                    blocked_ids.insert(call_id.clone());
                }
            }
        }
        let filtered: Vec<(u64, Value)> = frames
            .into_iter()
            .filter(|(_, frame)| {
                !(frame["type"] == "tool.execute"
                    && frame["tool_call_id"]
                        .as_str()
                        .is_some_and(|cid| blocked_ids.contains(cid)))
            })
            .collect();
        self.send_all(filtered);
        if !blocked_ids.is_empty() && blocked_ids.len() == execute_meta.len() {
            return Err("本轮执行时间超出时间上限，未向执行器派发。".into());
        }
        Ok(())
    }

    #[cfg(test)]
    fn dispatch(&mut self, db: &Store, call: ToolRequest) {
        let _ = self.dispatch_checked(db, call, None, &mut None);
    }
    fn dispatch_checked(
        &mut self,
        db: &Store,
        mut call: ToolRequest,
        live: Option<cruise::Binding>,
        handback: &mut Option<fleet::Command>,
    ) -> bool {
        let answer = (|| {
            let run = self.live.get(&call.ticket).ok_or("任务已结束")?;
            if run.board_closed {
                return Err("任务板已结项，本轮不再执行工具。".into());
            }
            let peer = run
                .peer
                .filter(|p| {
                    self.active(*p)
                        && (self.tools || run.remote_read.is_some() || run.remote_browser.is_some())
                })
                .ok_or("浏览器连接或授权已失效")?;
            if let Some(epoch) = run.desktop_web_epoch
                && (self.web_connection() != Some((peer, epoch))
                    || !browser::tools()
                        .iter()
                        .any(|t| t["function"]["name"] == call.name))
            {
                return Err("网页任务的连接或工具范围已变化。".into());
            }
            let remote_notice = if let Some(grant) = run.remote_read {
                Some(self.remote_preview(grant, peer, &call.name, &call.args)?)
            } else if let Some(grant) = run.remote_browser {
                Some(self.remote_browser_preview(grant, peer, &call.name)?)
            } else {
                None
            };
            let row = db.host_row(run.turn.row)?;
            if let Some(owner) = &run.worker {
                if call.args.get("review_comparison").is_some()
                    || !owner.permits_read(self, db, peer, &run.turn.thread, &call.name)?
                    || !owner.begin_read(&call.name)
                {
                    return Err("WORKER_READ_ONLY".into());
                }
            } else if row["execution_policy"] == "plan_readonly" {
                return Err("loop_off".into());
            }
            if !store::packs::permits(&row, &call.name) {
                return Err("此对话没有授权该工具".into());
            }
            if call.name == "create_tab"
                && let Some(target) = run.web_intent.as_ref().and_then(|i| i.target.as_ref())
            {
                if run.remote_read.is_some()
                    || run.worker.is_some()
                    || run.overlay
                    || run.feedback.started()
                    || call.args != json!({"url":target.address()})
                {
                    return Err("请重新核对打开目标。".into());
                }
                let (mut frames, rx) =
                    self.browser
                        .open_requested(peer, &run.turn.thread, target)?;
                self.browser.attach_telemetry(
                    &run.turn.thread,
                    call.cancel.clone(),
                    call.sent_to_executor.clone(),
                    call.op_id.clone(),
                    call.active_clock.clone(),
                    run.receiver.clone(),
                    Some(call.dispatch_gate.clone()),
                    Some(call.stage_gate.clone()),
                    call.terminal_outcome.clone(),
                );
                if let Some(notice) = remote_notice {
                    self.browser
                        .attach_remote_notice(&run.turn.thread, notice.clone());
                    for (_, frame) in &mut frames {
                        if frame["type"] == "security.confirmation.request" {
                            let text = format!(
                                "{notice}\n{}",
                                frame["full_preview"].as_str().unwrap_or_default()
                            );
                            frame["worker_role_label"] = json!("发送到远程模型");
                            frame["full_preview"] = json!(text);
                            frame["code_preview"] = json!(text);
                        }
                    }
                }
                self.browser.mark_inline_review(&mut frames);
                self.commit_prepared_frames(db, frames)?;
                return Ok(rx);
            }
            if call.name == "fleet_suggest_propose" {
                return self.propose_parallel(db, &call, peer);
            }
            if progress::is_control(&call.name) {
                return self.progress_control(db, &call);
            }
            if run.feedback.next.is_some() && !self.valid_permit(&run.turn.thread, peer) {
                return Err("loop_off".into());
            }
            if matches!(
                call.name.as_str(),
                "workspace_list_dir" | "workspace_read_file"
            ) {
                return self.dispatch_workspace_read(db, &call);
            }
            if call.name.starts_with("mcp_") {
                // `sent_to_executor` is latched in `mcp::Prompt::approve` ONLY when
                // transitioning from `Stage::Prepare` to `Stage::Running`.
                return self.dispatch_mcp(db, &call);
            }
            #[cfg(target_os = "macos")]
            if call.name == "host_app" {
                self.browser
                    .gate(peer, &run.turn.thread)
                    .map_err(|_| "对话已交接。")?;
                // Clone owned launch grant+scope BEFORE mutating `self.live` below so the
                // macOS branch compiles cleanly with zero E0502 borrow conflict (`R49-P1-09`).
                let (grant, scope) = run.launch.clone().ok_or("未授权启动应用。")?;
                // Separate pre-launch validation + AppKit probe from the irreversible
                // launch boundary BEFORE journaling dispatch or committing `dispatch_gate` (`R30-P1-03`, `R31-P1-03`).
                let prepared = self.apps.prepare_launch(peer, grant, &scope, &call.args)?;
                let launches_new = prepared.will_launch_new_process();
                let mark_unsent = |db: &Store, call: &ToolRequest| {
                    db.settle_unsent_dispatch(
                        call.op_id.load(std::sync::atomic::Ordering::Acquire),
                        &call.name,
                    );
                    if let Some(code) =
                        encode_terminal_outcome(store::diagnostics::Outcome::NotDispatched)
                    {
                        call.terminal_outcome
                            .store(code, std::sync::atomic::Ordering::Release);
                    }
                };
                if launches_new {
                    db.mark_pending_dispatched_for_ticket(call.ticket, &call.name, true)?;
                    // Clear any prior cached browser target once a macOS application launch
                    // side effect dispatches so cancellation during launch verification can
                    // NEVER inherit an earlier browser tab ID (`R48-P1-08`).
                    if let Some(live) = self.live.get_mut(&call.ticket) {
                        live.last_dispatched_target = None;
                    }
                    if call.cancel.load(std::sync::atomic::Ordering::Acquire)
                        || call.active_clock.is_expired()
                        || !try_commit_dispatch_gate(&call.dispatch_gate)
                    {
                        mark_unsent(db, &call);
                        return Err("本轮执行时间超出时间上限，未向执行器派发。".into());
                    }
                    let res = self.apps.commit_launch(
                        call.ticket,
                        peer,
                        grant,
                        &scope,
                        &call.args,
                        prepared,
                    );
                    if res.is_ok() {
                        call.sent_to_executor
                            .store(true, std::sync::atomic::Ordering::Release);
                    } else {
                        // `commit_launch` only returns `Err` prior to `openApplicationAtURL`;
                        // settle journal, gate, quota, and worker terminal_outcome consistently.
                        mark_unsent(db, &call);
                    }
                    return res;
                }
                // Already-running app: `commit_launch` performs NO OS launch or activation
                // (read-only verification of existing PID). Do NOT journal as an irreversible
                // side-effect dispatch so an exiting existing process never becomes `OutcomeUnknown` (`R32-P2-01`).
                if call.cancel.load(std::sync::atomic::Ordering::Acquire)
                    || call.active_clock.is_expired()
                    || call
                        .dispatch_gate
                        .load(std::sync::atomic::Ordering::Acquire)
                        == GATE_EXPIRED
                {
                    mark_unsent(db, &call);
                    return Err("本轮执行时间超出时间上限，未向执行器派发。".into());
                }
                let res =
                    self.apps
                        .commit_launch(call.ticket, peer, grant, &scope, &call.args, prepared);
                if res.is_err() {
                    mark_unsent(db, &call);
                }
                return res;
            }
            fleet::prepare(
                db,
                run.turn.row,
                &mut call,
                run.receiver.as_ref(),
                &run.material_scope,
            )?;
            // A launch can include explicit consent for this exact worker's
            // first report. Validate the ordinary request and attach telemetry
            // below before taking it off the prompt path.
            let handback_worker = if call.name == "collect_handback"
                && let Some(worker) = call.args["worker_id"].as_str()
                && let Some(grant) = self
                    .browser
                    .take_handback_once(worker, peer, &run.turn.thread)
                && grant.epoch_matches(self)
                && grant.permits(db, run, worker, &call.args)
            {
                Some(worker.to_owned())
            } else {
                None
            };
            // No delegated, transferred or separately bound turn inherits a grant.
            let authority = run
                .cruise_ticket
                .filter(|_| {
                    run.worker.is_none()
                        && !run.overlay
                        && !run.desktop_web()
                        && run.remote_read.is_none()
                        && run.remote_browser.is_none()
                        && row["config_override"] == json!({})
                })
                // A socket can connect while the database checks above run.
                .zip(live.filter(|binding| binding.still_exclusive(self)))
                .map(|(ticket, live)| cruise::Authority {
                    ticket,
                    live,
                    state: &mut self.cruise,
                    db,
                });
            let (mut frames, rx) = self.browser.dispatch_chat(
                peer,
                &run.turn.thread,
                &call.name,
                call.args.take(),
                authority,
                run.web_intent.as_ref(),
            )?;
            self.browser.attach_telemetry(
                &run.turn.thread,
                call.cancel.clone(),
                call.sent_to_executor.clone(),
                call.op_id.clone(),
                call.active_clock.clone(),
                run.receiver.clone(),
                Some(call.dispatch_gate.clone()),
                Some(call.stage_gate.clone()),
                call.terminal_outcome.clone(),
            );
            if let Some(worker) = handback_worker
                && let Some(command) =
                    self.browser
                        .prepared_handback(&frames, peer, &run.turn.thread, &worker)
            {
                *handback = Some(command);
                return Ok(rx);
            }
            if let Some(notice) = remote_notice {
                self.browser
                    .attach_remote_notice(&run.turn.thread, notice.clone());
                for (_, frame) in &mut frames {
                    if frame["type"] == "security.confirmation.request" {
                        let text = format!(
                            "{notice}\n{}",
                            frame["full_preview"].as_str().unwrap_or_default()
                        );
                        frame["worker_role_label"] = json!("发送到远程模型");
                        frame["full_preview"] = json!(text);
                        frame["code_preview"] = json!(text);
                    }
                }
            }
            if let Some(owner) = &run.worker {
                for (_, frame) in &mut frames {
                    if frame["type"] == "security.confirmation.request" {
                        let parent = &owner.parent;
                        let role = crate::store::host_search::redact(
                            row["worker_role_label"].as_str().unwrap_or("分析助手"),
                        )
                        .0;
                        frame["parent_thread_id"] = json!(parent);
                        let scope = if matches!(call.name.as_str(), "get_page_text" | "list_tabs") {
                            "网页阅读"
                        } else {
                            "本机资料"
                        };
                        frame["worker_role_label"] = json!(format!("{scope} · {role}"));
                        let preview = format!(
                            "主对话 {parent} · 子任务 {role}（{}）\n{}",
                            run.turn.thread,
                            frame["full_preview"].as_str().unwrap_or_default()
                        );
                        frame["code_preview"] = json!(preview);
                        frame["full_preview"] = json!(preview);
                    }
                }
            } else if !run.overlay {
                self.browser.mark_inline_review(&mut frames);
                if run.remote_read.is_none()
                    && !run.web_intent.as_ref().is_some_and(|i| i.single_read())
                {
                    self.browser
                        .prepare_page_reads(&mut frames, &run.page_reads);
                }
            }
            self.commit_prepared_frames(db, frames)?;
            Ok(rx)
        })();
        let ok = answer.is_ok();
        let _ = call.reply.try_send(answer);
        ok
    }
}

impl Workspace {
    pub fn enable_host(&mut self, port: u16, cx: &mut Context<Self>) -> Result<()> {
        self.open_host(port, false, cx)
    }
    fn open_host(&mut self, port: u16, restoring: bool, cx: &mut Context<Self>) -> Result<()> {
        if self.host.server.is_some() || self.studio.quitting {
            return Err("请先关闭当前配对".into());
        }
        let db = self.local.as_ref().ok_or("请使用独立版本")?;
        let extension = self.host.extension.trim();
        let service = if restoring {
            wire::Server::resume(db.directory()?, port, extension, self.tx.clone())?
        } else if extension.is_empty() {
            wire::Server::first_on_port(
                db.directory()?,
                port,
                db.get("paired_extension")?.as_deref(),
                self.tx.clone(),
            )?
        } else {
            wire::Server::selected_port(db.directory()?, port, extension, self.tx.clone())?
        };
        self.start_host(service, cx)
    }

    pub fn reopen_host(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let db = self.local.as_ref().ok_or("请使用独立版本")?;
        let (id, port, _) = wire::key::remembered(db.directory()?)?.ok_or("请先配对")?;
        if !wire::PAIRING_PORTS.contains(&port) || self.host.extension != id {
            return Err("扩展或端口已变化，请重新配对。".into());
        }
        self.open_host(port, true, cx)
    }

    pub(crate) fn replace_extension(&mut self, cx: &mut Context<Self>) -> Result<()> {
        if self.studio.quitting || !self.has_extension_binding() {
            return Err("连接状态已变化，请重新核对。".into());
        }
        self.close_host(false)?;
        let db = self.local.as_ref().ok_or("请使用独立版本")?;
        let service = wire::Server::replace_extension(db.directory()?, self.tx.clone())?;
        self.start_host(service, cx)
    }

    pub fn pair_extension(&mut self, cx: &mut Context<Self>) -> Result<()> {
        if self.studio.quitting {
            return Err("工作区正在关闭".into());
        }
        if self.host.server.as_ref().is_some_and(wire::Server::expired) {
            self.close_host(false)?;
            if self.has_extension_binding() {
                return Err("更换扩展的配对码已过期，请再次点「更换扩展」。".into());
            }
        }
        if self.host.server.is_some() {
            return Ok(());
        }
        let db = self.local.as_ref().ok_or("请使用独立版本")?;
        let service = wire::Server::pair(
            db.directory()?,
            db.get("paired_extension")?.as_deref(),
            self.tx.clone(),
        )?;
        self.start_host(service, cx)
    }

    fn start_host(&mut self, service: wire::Server, cx: &mut Context<Self>) -> Result<()> {
        let db = self.local.as_ref().ok_or("请使用独立版本")?;
        let extension = service.extension_id();
        if !service.moving_port()
            && let Some(saved) = db.get("restore_paired_extension")?
            && !saved.is_empty()
            && extension.is_none_or(|id| saved != format!("{}:{}", id, service.port()))
        {
            db.set("restore_paired_extension", "")?;
            self.host.resume = false;
        }
        if let Some(id) = extension {
            db.set("paired_extension", id)?;
            self.host.extension = id.to_owned();
        }
        self.host.pair_advanced = false;
        self.host.server_generation = self.host.server_generation.wrapping_add(1);
        self.host.pending_pairing_id = None;
        self.host.server = Some(service);
        self.host.pair_copy_pending = false;
        self.host.pair_visible_until = None;
        for ticket in db.live_tickets() {
            self.host.track(db, ticket, None, true);
        }
        self.host.status = "请将配对码粘贴到 Chrome 扩展侧栏。".into();
        self.host.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(60))
                    .await;
                if this.update(cx, Workspace::run_host_tick_once).is_err() {
                    break;
                }
            }
        }));
        Ok(())
    }

    /// Complete single iteration of the production 60 ms host tick (`R27-P1-07`, `R28`):
    /// runs the ENTIRE ticker callback end-to-end while keeping disconnect, loop-reaper,
    /// worker-reaper, and UI refresh paths strictly nonblocking under SQLite `BEGIN EXCLUSIVE`
    /// so queued Stop requests are never delayed by 5s timeouts.
    pub(crate) fn run_host_tick_once(&mut self, cx: &mut Context<Self>) {
        if self
            .host
            .pair_visible_until
            .is_some_and(|end| end <= std::time::Instant::now())
        {
            self.host.pair_visible_until = None;
            cx.notify();
        }
        if self.host.server.as_ref().is_some_and(wire::Server::expired) {
            let moving = self
                .host
                .server
                .as_ref()
                .is_some_and(wire::Server::moving_port);
            let _ = self.close_host(false);
            self.host.status = if moving {
                "新端口的配对码已过期。原配对已保留，可重连原扩展。"
            } else if self.has_extension_binding() {
                "更换扩展的配对码已过期。可重连原扩展，或在设置中再次点「更换扩展」。"
            } else {
                "配对码已过期，点击「配对」重新生成。"
            }
            .into();
            if self.notice.is_empty() {
                self.announce_pairing(self.host.status.clone());
            }
            cx.notify();
            return;
        }
        let gone = self
            .host
            .peers
            .iter()
            .filter(|p| !self.host.active(**p))
            .copied()
            .collect::<Vec<_>>();
        if !gone.is_empty() {
            self.signal_disconnect_cancels(&gone);
        }
        self.reap_web_connections(cx);
        for t in self.host.live.keys().copied().collect::<Vec<_>>() {
            self.host.flush(t);
        }
        self.poll_meetings(cx);
        self.poll_outbound(None, cx);
        #[cfg(target_os = "macos")]
        self.app_tick(cx);
        #[cfg(windows)]
        self.host.expire_identity();
        self.plugin_tick(cx);
        if self.host.expire_handoff() {
            cx.notify();
        }
        self.host.expire_upload();
        #[cfg(target_os = "macos")]
        self.tick_window_scan(cx);
        self.host.expire_history();
        self.host
            .suggestions
            .retain(|_, proposal| proposal.active());
        self.reap_loops_nonblocking();
        self.reap_workers_nonblocking(None);
        self.validate_cruise();
        if self.host.cruise.changed_since_tick() {
            self.broadcast_cruise();
            cx.notify();
        }
        let frames = self.host.browser.tick();
        if frames
            .iter()
            .any(|(_, frame)| frame["type"] == "security.confirmation.expired")
        {
            cx.notify();
        }
        self.host.send_all(frames);
        let gone = self
            .host
            .peers
            .iter()
            .filter(|p| !self.host.active(**p))
            .copied()
            .collect::<Vec<_>>();
        for peer in gone {
            self.host_disconnected(peer);
            self.ensure_deferred_flush_if_needed(cx);
            self.refresh_nonblocking(cx);
            cx.notify();
        }
        self.ensure_deferred_flush_if_needed(cx);
    }
    /// Non-blocking atomic cancellation sweep executed BEFORE any disconnect reaper,
    /// remote-read teardown, or SQLite loop persistence so no affected live ticket can
    /// continue running while another teardown contends on SQLite locks (`R15-P1-03`).
    fn signal_disconnect_cancels(&mut self, disconnecting_peers: &[u64]) {
        let all_gone = self
            .host
            .peers
            .iter()
            .all(|p| disconnecting_peers.contains(p));
        for &p in disconnecting_peers {
            if let Some(probe) = self.host.probes.get(&p) {
                probe.cancel();
            }
            self.host.digests.stop(Some(p));
            self.host.mini.signal_peer_stop(p);
        }
        if all_gone {
            self.host.probes.values().for_each(|p| p.cancel());
            self.host.digests.stop(None);
            self.host.mini.signal_peer_stops();
        }
        let current_web = self.host.web_connection();
        let revoking_remote_read =
            self.host.remote_read.is_some() && !disconnecting_peers.is_empty();
        if let Some(db) = self.local.as_ref() {
            for (&ticket, r) in &self.host.live {
                let peer_gone = r.peer.is_some_and(|p| disconnecting_peers.contains(&p));
                let web_stale = r.desktop_web_epoch.is_some_and(|epoch| {
                    current_web.is_none_or(|(p, active)| r.peer != Some(p) || active != epoch)
                });
                let remote_affected = revoking_remote_read && r.remote_read.is_some();
                if peer_gone
                    || (all_gone && r.depends_on_extension())
                    || web_stale
                    || remote_affected
                {
                    db.signal_stop_ticket(ticket);
                }
            }
        }
    }
    /// Collect all peers whose real wire socket has already dropped (even if an
    /// earlier `Update::Frame` is processed before `Update::Disconnect`) plus any
    /// explicit disconnecting peer, and run the non-blocking cancellation sweep
    /// BEFORE any blocking SQLite reaper runs (`R16-P1-03`).
    pub(super) fn sweep_disconnected_cancels(&mut self, extra_peer: Option<u64>) {
        let mut disconnecting: Vec<u64> = self
            .host
            .peers
            .iter()
            .copied()
            .filter(|p| {
                self.host
                    .server
                    .as_ref()
                    .is_some_and(|srv| srv.was_disconnected(*p))
            })
            .collect();
        if let Some(p) = extra_peer
            && !disconnecting.contains(&p)
        {
            disconnecting.push(p);
        }
        if !disconnecting.is_empty() {
            self.signal_disconnect_cancels(&disconnecting);
        }
    }
    pub(in crate::host) fn host_disconnected(&mut self, peer: u64) {
        self.host.briefs.disconnect(peer);
        if let Some(srv) = self.host.server.as_ref() {
            srv.forget_disconnected(peer);
        }
        if !self.host.peers.contains(&peer) {
            return;
        }
        // Complete non-blocking ticket-scoped cancellation BEFORE `revoke_remote_read()`
        // or `stop_loops()` can contend on SQLite locks (R14-P1-02, R15-P1-03).
        self.signal_disconnect_cancels(&[peer]);
        if !self.host.peers.remove(&peer) {
            return;
        }
        self.host
            .board_editors
            .retain(|_, (owner, _, _)| *owner != peer);
        self.host.probes.remove(&peer);
        self.host.outbound_abort("BROWSER_DISCONNECTED");
        self.host.cruise_watchers.remove(&peer);
        self.host.chat_setup.take_if(|(owner, _)| *owner == peer);
        self.host.cruise.reset();
        let mailto_revoked = self.host.browser.revoke_pending_mailto();
        self.host.send_all(mailto_revoked);
        self.revoke_remote_read_nonblocking();
        self.revoke_remote_browser_nonblocking();
        self.host.expire_handoff();
        self.host.activity.disconnect(peer);
        self.host.mini.disconnect(peer);
        self.host.suggestions.remove(&peer);
        self.host.history.disconnect(peer);
        self.host.meetings.disconnect(peer);
        #[cfg(target_os = "macos")]
        self.host.apps.disconnect(peer);
        #[cfg(windows)]
        self.host.disconnect_identity(peer);
        self.host.plugins.disconnect(peer);
        self.host.disconnect_notes(peer);
        self.host.cancel_import(peer, None);
        self.host.env.revoke(Some(peer));
        self.host.uploads.disconnect(peer);
        self.host.digests.stop(Some(peer));
        if self.host.peers.is_empty() {
            self.host.probes.values().for_each(|p| p.cancel());
            self.host.digests.stop(None);
            self.host.mini.signal_peer_stops();
        }
        // Signal affected live turns BEFORE persisting loop stop state to SQLite so
        // in-flight workers observe cancellation even if DB writes contend on locks (R14-P1-02).
        if let Some(db) = self.local.as_ref() {
            let all_peers_gone = self.host.peers.is_empty();
            for (&ticket, r) in &self.host.live {
                if r.peer == Some(peer) || (all_peers_gone && r.depends_on_extension()) {
                    db.signal_stop_ticket(ticket);
                }
            }
            db.with_nonblocking_busy_timeout_ref(|db| self.host.stop_loops(db, Some(peer)));
        }
        self.host.parsing.retain(|_, p| p.peer != peer);
        self.host.context_reviews.remove(&peer);
        if self.host.peers.is_empty() {
            if self.host.server.is_some() {
                self.host.status = "扩展已断开，等待重新连接。".into();
                self.clear_pairing_notice();
            }
            // The paired overlay belongs to this session. Independent desktop
            // turns own neither an extension peer nor the overlay lease.
            self.stop_extension_turns_inner(true);
            self.host.pending_config_broadcast = false;
            self.drop_overlay();
            self.host.remote_epoch = self.host.remote_epoch.wrapping_add(1);
            self.host.remote = None;
            self.host.tools = false;
        }
        let events = self.host.browser.disconnect(peer);
        self.host.send_all(events);
        self.publish_cruise_to_watchers();
        self.host.queued.retain(|_, q| {
            q.retain(|(p, _)| *p != peer);
            !q.is_empty()
        });
        for (ticket, id) in self
            .host
            .live
            .iter()
            .filter(|(_, r)| r.peer == Some(peer))
            .map(|(t, r)| (*t, r.turn.row))
            .collect::<Vec<_>>()
        {
            match self.abort_host_turn(ticket, id, None, true, true) {
                Err(e) if e == "stale_ticket" => (),
                Err(e) if e.contains("database is locked") || e.contains("database is busy") => (),
                Err(_) => {
                    self.notice =
                        "扩展已断开，任务的停止状态未能保存或核实。请重新打开会话检查。".into()
                }
                Ok(()) => (),
            }
        }
    }
    #[cfg_attr(not(test), allow(dead_code))]
    fn stop_disconnected_turn(&mut self, ticket: u64, row: i64) {
        match self.abort_host(ticket, row, None) {
            // This task already ended or was replaced before the socket closed.
            Err(e) if e == "stale_ticket" => (),
            Err(_) => {
                self.notice =
                    "扩展已断开，任务的停止状态未能保存或核实。请重新打开会话检查。".into()
            }
            Ok(()) => (),
        }
    }
    pub fn close_host(&mut self, rotate: bool) -> Result<()> {
        self.clear_pairing_notice();
        self.host.env.revoke(None);
        self.stop_extension_turns();
        // Invalidate the startup grant before attempting rotation. In case of
        // a crash or failed replacement we cannot resume with the old key.
        let moving = self
            .host
            .server
            .as_ref()
            .is_some_and(wire::Server::moving_port);
        let opted_in = self.host.resume && !moving;
        let clear = if opted_in {
            self.set_host_resume(false)
        } else {
            Ok(())
        };
        let rotated = if rotate {
            self.host
                .server
                .as_mut()
                .ok_or_else(|| "连接已关闭".to_owned())
                .and_then(wire::Server::rotate)
        } else {
            Ok(())
        };
        for p in self.host.peers.clone() {
            self.host_disconnected(p);
        }
        self.host.remote_epoch = self.host.remote_epoch.wrapping_add(1);
        self.host.remote = None;
        self.host.tools = false;
        self.drop_overlay();
        self.host.digests.revoke();
        if let Err(e) = rotated {
            self.host.close();
            if clear.is_err() {
                return Err(format!(
                    "换码和取消自动连接均失败，已停止监听。旧码可能仍有效，重启前请先取消自动连接。{e}"
                ));
            }
            return Err(format!(
                "更换配对码失败，已停止监听并关闭自动连接。旧码可能仍有效。{e}"
            ));
        }
        if rotate && opted_in && clear.is_ok() && self.set_host_resume(true).is_err() {
            self.host.status = "旧码已撤销。请复制新码并重新启用自动连接。".into();
            return Ok(());
        }
        if rotate {
            self.host.status = "旧配对码和已连接的扩展均已撤销。请重新复制配对码。".into();
        } else {
            self.host.close();
            self.host.status = if moving {
                "已取消端口切换。原配对已保留，可重连原扩展。"
            } else {
                "已关闭扩展连接。"
            }
            .into();
            clear.map_err(|_| "连接已关闭，但未能取消下次自动连接。请检查磁盘后重试。")?;
        }
        Ok(())
    }
    fn sync_pairing_id_nonblocking(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let id = self
            .host
            .server
            .as_ref()
            .and_then(wire::Server::extension_id)
            .ok_or("请重新配对")?
            .to_owned();
        self.host.extension.clone_from(&id);
        let db = self.local.as_ref().ok_or("请使用独立版")?;
        // Use nonblocking `busy_timeout = 0` (`R25-P1-06`) so a real `Update::Connect` or
        // `Update::Enrolled` ahead of a queued `task_loop.stop` NEVER stalls behind SQLite's
        // 5-second busy timeout! On `SQLITE_BUSY`, defer persisting `paired_extension` via
        // `pending_pairing_id` and schedule deferred reconciliation.
        let res: Result<()> = db.with_nonblocking_busy_timeout_ref(|db| {
            // Startup approval is scoped to the old port. Never carry it
            // over to a different endpoint or invalidate it on cancellation.
            if self.host.resume
                && let Some(server) = self.host.server.as_ref()
                && db.get("restore_paired_extension")?.as_deref()
                    != Some(&format!("{id}:{}", server.port()))
            {
                db.set("restore_paired_extension", "")?;
                self.host.resume = false;
            }
            if db.get("paired_extension")?.as_deref() != Some(id.as_str()) {
                db.set("paired_extension", &id)?;
            }
            Ok(())
        });
        let srv_gen = self.host.server_generation;
        match res {
            Ok(()) => {
                if self
                    .host
                    .pending_pairing_id
                    .as_ref()
                    .is_some_and(|(g, ext)| *g == srv_gen || ext == &id)
                {
                    self.host.pending_pairing_id = None;
                }
                Ok(())
            }
            Err(e) if e.contains("database is locked") || e.contains("database is busy") => {
                self.host.pending_pairing_id = Some((srv_gen, id));
                self.ensure_deferred_flush_if_needed(cx);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    pub(crate) fn announce_pairing(&mut self, status: String) {
        self.host.status.clone_from(&status);
        self.notice.clone_from(&status);
        self.host.pairing_notice = Some(status);
    }

    fn clear_pairing_notice(&mut self) -> bool {
        if self.host.pairing_notice.take().as_ref() != Some(&self.notice) {
            return false;
        }
        self.notice.clear();
        true
    }

    fn pairing_status(&mut self, status: &str) {
        self.host.pair_copy_pending = false;
        self.host.pair_visible_until = None;
        // Enrollment may finish before the panel opens its working socket.
        // Update only the banner owned by this pairing attempt.
        if self.clear_pairing_notice() {
            self.announce_pairing(status.into());
        } else {
            self.host.status = status.into();
        }
    }

    pub fn host_event(&mut self, update: wire::Update, w: &mut Window, cx: &mut Context<Self>) {
        if self.studio.quitting {
            return;
        }
        // Signal all affected tickets non-blockingly BEFORE `reap_web_connections` can
        // block on SQLite teardown — including when an ordinary queued `Update::Frame`
        // arrives after a socket has already dropped (`R15-P1-03`, `R16-P1-03`).
        let explicit = match &update {
            wire::Update::Disconnect(p) => Some(*p),
            _ => None,
        };
        self.sweep_disconnected_cancels(explicit);
        // The handshake lock is authoritative even when a confirmation frame
        // beats a second socket's Connect to the UI queue.
        self.reap_web_connections(cx);
        match update {
            wire::Update::Enrolled(id)
                if self.host.peers.is_empty()
                    && self
                        .host
                        .server
                        .as_ref()
                        .and_then(wire::Server::extension_id)
                        == Some(id.as_str()) =>
            {
                let status = if self.sync_pairing_id_nonblocking(cx).is_ok() {
                    "扩展身份已验证。若侧栏未连上，请再次粘贴原配对码。"
                } else {
                    "扩展身份已验证，但未能保存连接设置。请检查本机存储。"
                };
                self.pairing_status(status);
                cx.notify();
            }
            wire::Update::Connect {
                peer,
                surface,
                client_instance_id,
            } if self.host.active(peer) => {
                self.host.peers.insert(peer);
                let lost_remote = self.host.peers.len() > 1 && self.host.remote.is_some();
                if self.host.peers.len() > 1 {
                    self.host.outbound_abort("AMBIGUOUS_BROWSER");
                    if lost_remote {
                        self.reset_host_remote_nonblocking();
                    } else {
                        self.host.cruise.reset();
                        let mailto_revoked = self.host.browser.revoke_pending_mailto();
                        self.host.send_all(mailto_revoked);
                        self.revoke_remote_read_nonblocking();
                        self.revoke_remote_browser_nonblocking();
                    }
                    self.publish_cruise_to_watchers();
                }
                self.host
                    .browser
                    .connect(peer, surface, &client_instance_id);
                #[cfg(target_os = "macos")]
                {
                    self.revoke_conflicting_preview();
                    self.tick_window_scan(cx);
                }
                self.host.expire_reconnect();
                self.host.send(peer, json!({"type":"connected"}));
                self.host.send(
                    peer,
                    json!({"type":"computer.state","coordinateEnabled":false}),
                );
                if lost_remote {
                    self.host_config_changed_nonblocking(cx);
                }
                let status = if self.sync_pairing_id_nonblocking(cx).is_ok() {
                    "Chrome 扩展已连接。"
                } else {
                    "已连接。暂时无法保存自动连接设置。"
                };
                self.ensure_deferred_flush_if_needed(cx);
                self.pairing_status(status);
                cx.notify();
            }
            wire::Update::Disconnect(p) => {
                self.host_disconnected(p);
                self.ensure_deferred_flush_if_needed(cx);
                self.refresh_nonblocking(cx);
            }
            wire::Update::Frame(p, m, _credit)
                if self.host.active(p) && self.host.peers.contains(&p) =>
            {
                if m.get("native_expected_context").is_some()
                    || m.get("native_loop_generation").is_some()
                {
                    self.host
                        .response(p, &m, json!({"type":"error","error":"reserved_field"}));
                    return;
                }
                self.handle_host(p, m, w, cx);
                self.poll_outbound(Some(w), cx);
            }
            _ => {}
        }
    }
    pub fn drain_host(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        self.drain_host_with_attempt(id, 0, w, cx);
    }

    pub(crate) fn drain_host_with_attempt(
        &mut self,
        id: &str,
        attempt: u8,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.host.queued.get(id).is_none_or(VecDeque::is_empty) {
            return;
        }
        if self.host.live.values().any(|r| r.turn.thread == id) {
            return;
        }
        // Avoid stalling GPUI or failing the dequeued successor under a prolonged SQLite lock
        // (`R19-P2-03`, Round 20 P2): probe non-blockingly first, defer off-thread up to 120
        // attempts, and if still locked after exhaustion fail closed non-blockingly without
        // blocking GPUI for 5s!
        if self
            .local
            .as_ref()
            .is_some_and(Store::is_write_busy_nonblocking)
        {
            if attempt < 120 {
                let settlement_tx = self.settlement_tx.clone();
                let thread_id = id.to_owned();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    let _ = settlement_tx.try_send(crate::SettlementEnvelope {
                        ticket: 0,
                        expected_primary: 0,
                        event: Event::DrainHostRetry {
                            thread_id,
                            attempt: attempt.saturating_add(1),
                        },
                    });
                });
                return;
            }
            self.host.cancel_queue(id, "queued_storage_busy");
            return;
        }
        while let Some((p, m)) = self.host.queued.get_mut(id).and_then(|q| q.pop_front()) {
            // Discard automatic task-loop continuations whose originating loop generation has
            // already been stopped or superseded (`R21-P1-05`) instead of running them as an
            // ordinary unguarded turn!
            if let Some(expected_gen) = m.get("native_loop_generation").and_then(Value::as_u64) {
                let live_gen = self.host.loops.get(id).map(|permit| permit.loop_generation);
                if live_gen != Some(expected_gen) {
                    continue;
                }
            }
            if self.host.active(p) {
                self.handle_host(p, m, w, cx);
            }
            if self.host.live.values().any(|r| r.turn.thread == id) {
                return;
            }
            if let Some(db) = &self.local {
                let _ = self.host.stop_progress(db, id);
            }
            self.host.cancel_queue(id, "queued_predecessor_failed");
            return;
        }
        if self.host.queued.get(id).is_some_and(VecDeque::is_empty) {
            self.host.queued.remove(id);
        }
    }
}

impl Workspace {
    pub(crate) fn local_host_tools(&self) -> bool {
        self.connection_state.provider == inference::Provider::Local
            && self.connection_state.remote.is_none()
    }

    pub fn toggle_host_tools(&mut self) {
        if !self.host.tools {
            if !self.local_host_tools()
                || !self
                    .host
                    .server
                    .as_ref()
                    .is_some_and(|s| s.extension_id().is_some())
            {
                self.host.status = "请先配对扩展并切换到本机模型。".into();
                return;
            }
            self.host.tools = true;
            self.host.status = "已允许本机模型逐次申请工具。".into();
            return;
        }

        // No authorization may survive an error while saving the interruption.
        // Closing a tool turn is narrower than a user stopping a whole board.
        self.host.tools = false;
        self.host.browser.revoke_handbacks();
        self.host.cruise.reset();
        let mailto_revoked = self.host.browser.revoke_pending_mailto();
        self.host.send_all(mailto_revoked);
        #[cfg(target_os = "macos")]
        self.revoke_launch_grant();
        let linked = self
            .host
            .live
            .iter()
            .filter(|(_, run)| run.tools_offered)
            .map(|(&ticket, run)| (ticket, run.turn.row))
            .collect::<Vec<_>>();
        // Signal affected tool runs BEFORE persisting loop stop state to SQLite so
        // background workers observe cancellation even if DB writes contend on locks (R14-P1-02).
        if let Some(db) = self.local.as_ref() {
            for &(ticket, _) in &linked {
                db.signal_stop_ticket(ticket);
            }
        }
        let mut failed = if let Some(db) = self.local.as_ref() {
            // Nonblocking loop stop (`R11-P1-07`): clears every in-memory permit immediately
            // without stalling GPUI for 5s under `BEGIN EXCLUSIVE` / `BEGIN IMMEDIATE`.
            db.with_nonblocking_busy_timeout_ref(|db| self.host.stop_loops(db, None))
        } else {
            std::mem::take(&mut self.host.loops).len()
        };
        for (ticket, row) in linked {
            if self
                .abort_host_turn(ticket, row, None, false, true)
                .is_err()
            {
                failed += 1;
            }
        }
        if failed > 0 {
            self.host.status =
                format!("工具权限已关闭。{failed} 项停止状态未能保存或核实，请重新打开会话检查。");
            self.notice = self.host.status.clone();
        } else {
            self.host.status = "浏览器工具已关闭，已停止使用工具的任务。".into();
        }
    }
    fn stop_extension_turns(&mut self) {
        self.stop_extension_turns_inner(false);
    }
    fn stop_extension_turns_inner(&mut self, nonblocking: bool) {
        self.host.browser.revoke_handbacks();
        self.host.remote_read = None;
        self.host.remote_browser = None;
        for (peer, id) in self.host.mini.cancel() {
            self.host
                .mini_result(peer, &id, Err("快速操作已停止。".into()));
        }
        #[cfg(target_os = "macos")]
        self.revoke_launch_grant();
        self.host.probes.values().for_each(|p| p.cancel());
        self.host.digests.stop(None);
        if let Some(db) = self.local.as_ref() {
            for (&ticket, r) in &self.host.live {
                if r.depends_on_extension() {
                    db.signal_stop_ticket(ticket);
                }
            }
        }
        self.host.cancel_upload();
        if let Some(db) = self.local.as_ref() {
            if nonblocking {
                db.with_nonblocking_busy_timeout_ref(|db| self.host.stop_loops(db, None));
            } else {
                self.host.stop_loops(db, None);
            }
        }
        self.host.cancel_queues();
        let tickets = self
            .host
            .live
            .iter()
            .filter(|(_, r)| r.depends_on_extension())
            .map(|(&ticket, r)| (ticket, r.turn.row))
            .collect::<Vec<_>>();
        for (ticket, row) in tickets {
            if nonblocking {
                let _ = self.abort_host_turn(ticket, row, None, true, true);
            } else {
                self.stop_disconnected_turn(ticket, row);
            }
        }
    }
    fn run_with_tools(
        &mut self,
        request: store::Request,
        endpoint: inference::Endpoint,
        mut tools: Vec<Value>,
        model: String,
    ) {
        let ticket = request.ticket;
        let receiver = store::taints::Receiver::from_endpoint(&endpoint, &model);
        let (entry_surface, delivery_mode, routing_reason) = self
            .host
            .live
            .get(&ticket)
            .map(|run| (run.entry_surface, run.delivery_mode, run.routing_reason))
            .unwrap_or((
                store::diagnostics::EntrySurface::Sidepanel,
                store::diagnostics::DeliveryMode::PanelTools,
                store::diagnostics::RoutingReason::PanelToolsEnabled,
            ));
        if let Some(db) = &self.local {
            let mut checked_taints = request.taints.clone();
            if request.local_disclosure_approved {
                checked_taints.remove(store::taints::TaintClass::PrivateLocal);
            }
            if let Err(reason) = db.check_receiver_disclosure(&receiver, &checked_taints, false) {
                let _ = db.record_diagnostic(
                    Some(ticket),
                    &store::diagnostics::DiagnosticEvent {
                        entry_surface,
                        delivery_mode,
                        routing_reason,
                        stage: store::diagnostics::DiagnosticStage::Validation,
                        toolset_version: "v1",
                        provider: endpoint.provider().protocol(),
                        round: 0,
                        error_code: "receiver_grant_missing",
                        tool_category: "none",
                        tool_name_for_digest: None,
                    },
                );
                self.fail_ticket_now(ticket, reason.to_owned());
                return;
            }
            // Filter advertised tools by receiver grants so unauthorized tools
            // (e.g. screenshot without VisualFrames) are never offered (NEW-P1-04).
            // Fail CLOSED on grant-store read errors (R3-P1-05).
            let grants = match db.receiver_grants(&receiver) {
                Ok(g) => g,
                Err(e) => {
                    let _ = db.record_diagnostic(
                        Some(ticket),
                        &store::diagnostics::DiagnosticEvent {
                            entry_surface,
                            delivery_mode,
                            routing_reason,
                            stage: store::diagnostics::DiagnosticStage::Validation,
                            toolset_version: "v1",
                            provider: endpoint.provider().protocol(),
                            round: 0,
                            error_code: "receiver_grant_store_error",
                            tool_category: "none",
                            tool_name_for_digest: None,
                        },
                    );
                    self.fail_ticket_now(
                        ticket,
                        format!("读取接收方外发授权失败，已阻止发起模型请求：{e}"),
                    );
                    return;
                }
            };
            let had_tools = !tools.is_empty();
            tools.retain(|t| {
                let Some(name) = t["function"]["name"].as_str() else {
                    return false;
                };
                progress::is_control(name)
                    || tool_required_categories(name)
                        .iter()
                        .all(|cat| grants.permits_category(&receiver, *cat))
            });
            if had_tools && tools.is_empty() {
                let _ = db.record_diagnostic(
                    Some(ticket),
                    &store::diagnostics::DiagnosticEvent {
                        entry_surface,
                        delivery_mode,
                        routing_reason,
                        stage: store::diagnostics::DiagnosticStage::Validation,
                        toolset_version: "v1",
                        provider: endpoint.provider().protocol(),
                        round: 0,
                        error_code: "receiver_grant_missing",
                        tool_category: "none",
                        tool_name_for_digest: None,
                    },
                );
                self.fail_ticket_now(ticket, TOOL_GRANT_GUIDANCE.into());
                return;
            }
        }
        if let Some(run) = self.host.live.get_mut(&ticket) {
            run.tools_offered = true;
            run.receiver = Some(receiver.clone());
        }
        let local_disclosure_approved = request.local_disclosure_approved;
        if model == self.chosen && endpoint.base() == self.endpoint {
            self.cache.pending.insert(ticket);
        }
        let intent = self
            .host
            .live
            .get(&ticket)
            .and_then(|run| run.web_intent.clone());
        let guided = intent.is_some();
        let is_list_goal = matches!(
            intent.as_ref().map(|i| i.goal),
            Some(web_intent::Goal::List)
        );
        // Gate single-tab prompt injection on receiver-authorized Chrome page tools
        // surviving disclosure filtering so a receiver without `LoggedInChromeRead`
        // never receives tab IDs or `display_url`, and never substitute single-tab
        // authorization for an explicit `Goal::List` all-tabs enumeration request
        // (`docs/ROADMAP.md §3.3B(5), §3.3C`).
        let has_chrome_page_tool = tools.iter().any(|t| {
            t["function"]["name"]
                .as_str()
                .is_some_and(|n| n != "list_tabs" && is_chrome_source_tool(n))
        });
        let single_tab_grant = if has_chrome_page_tool && !is_list_goal {
            self.host.live.get(&ticket).and_then(|run| {
                run.peer
                    .and_then(|p| self.host.browser.single_tab_grant_info(p, &run.turn.thread))
            })
        } else {
            None
        };
        let single_tab_granted = single_tab_grant.is_some();
        // Revalidate the active web intent against the FINAL receiver-filtered toolset
        // so e.g. `Goal::List` fails closed when `TabMetadataDisclosure` removed `list_tabs`.
        if let Some(ref active_intent) = intent {
            let full_browser = self
                .host
                .live
                .get(&ticket)
                .is_none_or(|run| run.remote_read.is_none());
            if let Err(err) =
                active_intent.check_with_single_tab(&tools, full_browser, single_tab_granted)
            {
                self.fail_ticket_now(ticket, err);
                return;
            }
        }
        let chrome = (tools.iter().any(|t| t["function"]["name"] == "list_tabs")
            || single_tab_granted)
            && self
                .host
                .live
                .get(&ticket)
                .is_some_and(|run| run.worker.is_none() && !run.overlay);
        // Per `docs/ROADMAP.md §3.3B`: injecting a single-tab grant's tab ID and
        // `display_url` into the model prompt already exposes `LoggedInChrome` context
        // even if the model answers without invoking a tool. Persist the taint
        // fail-closed BEFORE spawning the model call so the resulting assistant row
        // can never leak into future public-research history.
        if chrome && single_tab_granted {
            let chrome_taint =
                store::taints::TaintSet::singleton(store::taints::TaintClass::LoggedInChrome);
            let persisted = self
                .local
                .as_mut()
                .ok_or_else(|| {
                    "本地数据库不可用，已阻止注入已登录 Chrome 单标签上下文。".to_owned()
                })
                .and_then(|db| db.add_line_taints(ticket, &chrome_taint));
            if let Err(err) = persisted {
                self.fail_ticket_now(ticket, err);
                return;
            }
            if let Some(run) = self.host.live.get_mut(&ticket) {
                run.accumulated_categories
                    .insert(store::taints::DataCategory::LoggedInChromeRead);
            }
        }
        // Apply task-window restriction and final catalog classification BEFORE
        // registering the coordinator task so `TrustDomain` and initial taints
        // ALWAYS match the exact final authorized catalog sent to the model (`P1-05`, `P1-18`).
        let task = intent.as_ref().is_some_and(web_intent::Intent::task_window);
        if task {
            tools.retain(|t| {
                t["function"]["name"]
                    .as_str()
                    .is_some_and(web_intent::window_tool)
            });
        }
        let had_final_tools = !tools.is_empty();
        let (final_tools, final_domain, final_domain_taints) =
            coordinator::policy::CapabilityPolicy::filter_and_classify_panel_tools(tools);
        tools = final_tools;
        if had_final_tools && tools.is_empty() {
            self.fail_ticket_now(
                ticket,
                "当前可用工具均不符合安全域策略，已拒绝执行。".into(),
            );
            return;
        }
        {
            let mut initial_taints = request.taints.clone();
            if let Some(db) = self.local.as_ref()
                && let Some(run) = self.host.live.get(&ticket)
                && let Ok(hist) = db.thread_taint_union(run.turn.row)
            {
                initial_taints.union_with(&hist);
            }
            initial_taints.union_with(&final_domain_taints);
            if chrome && single_tab_granted {
                initial_taints.insert(store::taints::TaintClass::LoggedInChrome);
            }
            let thread_public = self
                .host
                .live
                .get(&ticket)
                .map(|r| r.turn.thread.clone())
                .or_else(|| {
                    self.local
                        .as_ref()
                        .and_then(|db| db.host_turn(ticket).ok().map(|t| t.thread))
                })
                .unwrap_or_else(|| format!("ticket-{ticket}"));
            let coord_surface = match entry_surface {
                store::diagnostics::EntrySurface::Main
                | store::diagnostics::EntrySurface::Outbound => research::ResearchSurface::Main,
                store::diagnostics::EntrySurface::Mini => research::ResearchSurface::Mini,
                store::diagnostics::EntrySurface::Sidepanel => research::ResearchSurface::Sidepanel,
            };
            let coord_mode = if final_domain == coordinator::TrustDomain::LoggedInChrome {
                coordinator::TaskMode::MyChrome
            } else {
                coordinator::TaskMode::Auto
            };
            let coord_handle = self.host.coordinator.start_task_with_sink(
                thread_public.clone(),
                coord_surface,
                coord_mode,
                final_domain,
                &initial_taints,
                Some(request.cancel.clone()),
                Some(self.coordinator_task_sink(ticket)),
            );
            let line_id = self
                .local
                .as_ref()
                .and_then(|db| db.run_row_for_ticket(ticket));
            self.host.bind_coordinator_task_for_message(
                ticket,
                &thread_public,
                line_id,
                coord_handle.task_id,
            );
        }
        let pending_tool_evidence = self.host.pending_tool_evidence.clone();
        let request_usage = self.request_usage;
        let provider_slug = endpoint.provider().protocol();
        let chat_endpoint = self.chat_endpoint(endpoint);
        let tx = self.tx.clone();
        let settlement_tx = self.settlement_tx.clone();
        std::thread::spawn(move || {
            use crate::store::diagnostics::DiagnosticEvent;
            use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
            let cancel = request.cancel;
            let primary_sent = std::cell::Cell::new(0u64);
            let used_fallback = std::cell::Cell::new(false);
            let endpoint = match chat_endpoint {
                Ok(endpoint) => endpoint,
                Err(e) => {
                    let _ = crate::send_guaranteed_settlement(
                        &tx,
                        &settlement_tx,
                        ticket,
                        &primary_sent,
                        &used_fallback,
                        Event::Done(ticket, Err(e)),
                        std::time::Instant::now() + Duration::from_millis(500),
                    );
                    return;
                }
            };
            let receipts = desktop_web::Receipts::for_intent(intent.as_ref());
            let final_text = std::cell::RefCell::new(String::new());
            let dispatch_detailed = |name: &str,
                                     mut args: Value,
                                     remaining_active: Duration|
             -> inference::DispatchOutcome {
                final_text.borrow_mut().clear();
                let tab = args["tabId"].as_u64();
                if matches!(name, "screenshot" | "analyze_image") {
                    // Pin the preview to this exact model invocation. A tool cannot
                    // supply its own receiver or route a picture to a remote endpoint.
                    if endpoint.provider() != inference::Provider::Local
                        || !args.is_object()
                        || args.get("__receiver").is_some()
                    {
                        return inference::DispatchOutcome::FailedBeforeDispatch {
                            error: "仅可向当前本机模型提交已查看的截图。".into(),
                        };
                    }
                    args["__receiver"] = json!([model, endpoint.base()]);
                }
                let sent_to_executor = Arc::new(AtomicBool::new(false));
                let effect_verified_release = Arc::new(AtomicBool::new(false));
                let op_id_cell = Arc::new(AtomicI64::new(0));
                let approval_wait_ms = Arc::new(AtomicU64::new(0));
                let dispatch_gate = Arc::new(std::sync::atomic::AtomicU8::new(GATE_PENDING));
                let stage_gate = Arc::new(std::sync::Mutex::new(dispatch_gate.clone()));
                let terminal_outcome = Arc::new(std::sync::atomic::AtomicU8::new(TERMINAL_NONE));
                let call_start = std::time::Instant::now();
                let active_deadline = call_start + remaining_active;
                let active_clock = Arc::new(ActiveClock::new(active_deadline));
                let expire_current_gates = || -> bool {
                    // Always expire the active stage's gate: Stage 1 shares `dispatch_gate`,
                    // while Stage 2 (2-stage download/screenshot save) replaces `stage_gate`
                    // with `next_gate` so Stage 1's committed gate cannot taint an unsent Stage 2 (`R19-P2-06`).
                    let current = stage_gate.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    try_expire_dispatch_gate(&current)
                };
                let (reply, rx) = async_channel::bounded(1);
                if let Err(reason) = send_bounded(
                    &tx,
                    Event::Tool(ToolRequest {
                        ticket,
                        name: name.to_owned(),
                        args,
                        reply,
                        cancel: cancel.clone(),
                        sent_to_executor: sent_to_executor.clone(),
                        effect_verified_release: effect_verified_release.clone(),
                        op_id: op_id_cell.clone(),
                        approval_wait_ms: approval_wait_ms.clone(),
                        dispatch_gate: dispatch_gate.clone(),
                        stage_gate: stage_gate.clone(),
                        terminal_outcome: terminal_outcome.clone(),
                        active_clock: active_clock.clone(),
                    }),
                    &cancel,
                    active_deadline,
                ) {
                    return inference::DispatchOutcome::FailedBeforeDispatch {
                        error: reason.into(),
                    };
                }
                let mut dispatched_on_timeout = false;
                let recv_bounded =
                    |chan: &async_channel::Receiver<Result<async_channel::Receiver<Outcome>>>,
                     dispatched_timeout: &mut bool|
                     -> Result<Result<async_channel::Receiver<Outcome>>> {
                        loop {
                            match chan.try_recv() {
                                Ok(v) => return Ok(v),
                                Err(async_channel::TryRecvError::Closed) => {
                                    if !expire_current_gates() {
                                        *dispatched_timeout = true;
                                    }
                                    return Err("工具请求已停止".into());
                                }
                                Err(async_channel::TryRecvError::Empty) => {
                                    if cancel.load(Ordering::Acquire) {
                                        if !expire_current_gates() {
                                            *dispatched_timeout = true;
                                        }
                                        return Err("工具请求已停止".into());
                                    }
                                    if active_clock.is_expired() {
                                        // Atomically expire PENDING or PREPARING so a
                                        // delayed GPUI pump can NEVER cross the last
                                        // irreversible dispatch step after timeout (P0-F).
                                        if !expire_current_gates() {
                                            *dispatched_timeout = true;
                                        }
                                        return Err("本轮执行时间超出时间上限，已停止。".into());
                                    }
                                    std::thread::sleep(Duration::from_millis(5));
                                }
                            }
                        }
                    };
                let value: Outcome = (|| {
                    let result_rx = recv_bounded(&rx, &mut dispatched_on_timeout)??;
                    let wait_phase_start = std::time::Instant::now();
                    loop {
                        match result_rx.try_recv() {
                            Ok(v) => return v,
                            Err(async_channel::TryRecvError::Closed) => {
                                if !expire_current_gates() {
                                    dispatched_on_timeout = true;
                                }
                                return Err("工具已停止".into());
                            }
                            Err(async_channel::TryRecvError::Empty) => {
                                if cancel.load(Ordering::Acquire) {
                                    if !expire_current_gates() {
                                        dispatched_on_timeout = true;
                                    }
                                    return Err("工具已停止".into());
                                }
                                // Active accounting is suspended ONLY during measured human
                                // approval prompts (`active_clock.in_approval()`) or after
                                // verified Stage::Release completion — NEVER merely because
                                // `sent_to_executor == false` (P1-03).
                                let paused_for_human = active_clock.in_approval()
                                    || effect_verified_release.load(Ordering::Acquire);
                                if !paused_for_human && active_clock.is_expired() {
                                    if !expire_current_gates() {
                                        dispatched_on_timeout = true;
                                    }
                                    return Err("本轮执行时间超出时间上限，已停止。".into());
                                }
                                if paused_for_human
                                    && wait_phase_start.elapsed() > Duration::from_secs(180)
                                {
                                    if !expire_current_gates() {
                                        dispatched_on_timeout = true;
                                    }
                                    return Err("工具等待超时，已停止。".into());
                                }
                                std::thread::sleep(Duration::from_millis(5));
                            }
                        }
                    }
                })();
                let current_gate_state = stage_gate
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .load(Ordering::Acquire);
                let dispatched = sent_to_executor.load(Ordering::Acquire)
                    || current_gate_state == GATE_DISPATCHED
                    || dispatched_on_timeout;
                let verified_release = effect_verified_release.load(Ordering::Acquire);
                let raw_op_id = op_id_cell.load(Ordering::Acquire);
                let op_id = (raw_op_id > 0).then_some(raw_op_id);
                let approval_wait = active_clock.approval_wait().max(Duration::from_millis(
                    approval_wait_ms.load(Ordering::Acquire),
                ));
                let side_effect = inference::is_side_effect_tool(name);
                // If MCP already transitioned to Stage::Release (verified terminal
                // completion), a disconnect/close during disclosure review is NOT
                // OutcomeUnknown (P1-05).
                let value = if verified_release && value.is_err() {
                    Ok(json!({
                        "success": false,
                        "error_code": "user_denied",
                        "disclosure_denied": true,
                        "dispatched": true,
                        "effect_verified": true,
                    }))
                } else {
                    value
                };
                let published_terminal =
                    decode_terminal_outcome(terminal_outcome.load(Ordering::Acquire));
                let (uncertain_write, outcome) = if let Some(verified) = published_terminal {
                    (false, verified)
                } else {
                    settle_tool_outcome(name, dispatched, verified_release, &value)
                };
                if !progress::is_control(name) && op_id.is_some() {
                    if let Some(id) = op_id {
                        let prov = extract_tool_evidence_provenance(name, &value);
                        if prov.0.is_some() || prov.1.is_some() || prov.2.is_some() {
                            pending_tool_evidence
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(id, prov);
                        }
                    }
                    // Cap primary settlement wait strictly at the remaining active
                    // wall-clock budget (no synthetic 250ms floor); `send_guaranteed_settlement`
                    // immediately falls back to the causal unbounded settlement queue on
                    // expiry so terminal delivery and ordering stay intact (`R33-P1-03`).
                    let receipt_deadline =
                        std::time::Instant::now() + active_clock.remaining_active();
                    if crate::send_guaranteed_settlement(
                        &tx,
                        &settlement_tx,
                        ticket,
                        &primary_sent,
                        &used_fallback,
                        Event::ToolReceipt(ticket, name.to_owned(), outcome, op_id),
                        receipt_deadline,
                    )
                    .is_err()
                    {
                        return if uncertain_write
                            || (dispatched
                                && side_effect
                                && !verified_release
                                && published_terminal.is_none())
                        {
                            inference::DispatchOutcome::OutcomeUnknown {
                                notice: inference::OUTCOME_UNKNOWN_NOTICE.to_owned(),
                            }
                        } else {
                            inference::DispatchOutcome::FailedBeforeDispatch {
                                error: "工作区已退出".into(),
                            }
                        };
                    }
                }
                if guided {
                    receipts.observe(name, tab, &value);
                    // A refusal ends a routed web task at the receipt.
                    if receipts.denied() {
                        return inference::DispatchOutcome::FailedBeforeDispatch {
                            error: "网页操作已拒绝".into(),
                        };
                    }
                }
                if uncertain_write {
                    return inference::DispatchOutcome::OutcomeUnknown {
                        notice: inference::OUTCOME_UNKNOWN_NOTICE.to_owned(),
                    };
                }
                match value {
                    Ok(v) => inference::DispatchOutcome::Completed {
                        value: v,
                        approval_wait,
                    },
                    Err(e) => inference::DispatchOutcome::FailedBeforeDispatch { error: e },
                }
            };
            let browse_budget = inference::ToolBudget::browse();
            // Single shared active wall-clock deadline carried through direct open,
            // non-guided `emit`, AND buffered guided final delivery (`R31-P1-04`, `R32-P1-02`).
            let latest_active_deadline =
                std::cell::Cell::new(std::time::Instant::now() + browse_budget.max_wall_clock);
            let result = (|| {
                // This is a one-shot action bound to the typed destination.
                // No model or page text can choose the new site's address.
                let mut messages = request.messages;
                let mut opened = None;
                let mut initial_tool_calls = 0usize;
                let mut initial_side_effect_actions = 0usize;
                let mut initial_active_elapsed = Duration::ZERO;
                if let Some(target) = intent.as_ref().and_then(|i| i.target.as_ref()) {
                    if cancel.load(std::sync::atomic::Ordering::Acquire) {
                        return Err("已停止打开网页。".into());
                    }
                    let create_start = std::time::Instant::now();
                    let create_outcome = dispatch_detailed(
                        "create_tab",
                        json!({"url":target.address()}),
                        browse_budget.max_wall_clock,
                    );
                    let (receipt, approval_wait) = match create_outcome {
                        inference::DispatchOutcome::Completed {
                            value,
                            approval_wait,
                        } => (value, approval_wait),
                        inference::DispatchOutcome::OutcomeUnknown { notice } => {
                            return Err(notice);
                        }
                        inference::DispatchOutcome::ConfirmedRejected { reason } => {
                            return Err(reason);
                        }
                        inference::DispatchOutcome::FailedBeforeDispatch { .. } => {
                            return Err(if target.task_window() {
                                "无法确认任务窗口，目标可能重定向或已被接手。请在 Chrome 核对登录和地址，勿重复执行。"
                            } else {
                                "未确认打开网页。请核对 Chrome 后台标签和扩展版本，勿重复操作。"
                            }
                            .into());
                        }
                    };
                    initial_tool_calls += 1;
                    initial_side_effect_actions += 1;
                    initial_active_elapsed = initial_active_elapsed
                        .saturating_add(create_start.elapsed().saturating_sub(approval_wait));
                    latest_active_deadline.set(
                        std::time::Instant::now()
                            + browse_budget
                                .max_wall_clock
                                .saturating_sub(initial_active_elapsed),
                    );
                    let id = receipt["data"]["id"]
                        .as_u64()
                        .ok_or("未收到打开网页的回执。")?;
                    if cancel.load(std::sync::atomic::Ordering::Acquire) {
                        return Err("网页任务已停止。".into());
                    }
                    if intent
                        .as_ref()
                        .is_some_and(|i| i.goal == web_intent::Goal::Open)
                    {
                        if initial_active_elapsed >= browse_budget.max_wall_clock
                            || std::time::Instant::now() >= latest_active_deadline.get()
                        {
                            return Err(inference::WALL_CLOCK_EXCEEDED.into());
                        }
                        let place = if target.task_window() {
                            "任务窗口"
                        } else {
                            "后台标签页"
                        };
                        let shown =
                            crate::host::browser::protocol_v2::redact_display_url(target.address())
                                .unwrap_or_else(|| target.address().to_owned());
                        match send_bounded(
                            &tx,
                            Event::Chunk(
                                ticket,
                                format!("Chrome 已在{place} #{id} 打开 {shown}。"),
                            ),
                            &cancel,
                            (std::time::Instant::now() + Duration::from_millis(500))
                                .min(latest_active_deadline.get()),
                        ) {
                            Ok(()) => {
                                primary_sent.set(primary_sent.get().saturating_add(1));
                            }
                            Err(err)
                                if err == inference::WALL_CLOCK_EXCEEDED
                                    || std::time::Instant::now()
                                        >= latest_active_deadline.get() =>
                            {
                                return Err(inference::WALL_CLOCK_EXCEEDED.into());
                            }
                            Err(_) if !cancel.load(Ordering::Acquire) => {
                                return Err(crate::QUEUE_OVERFLOW_OUTPUT_LOSS.into());
                            }
                            Err(_) => {}
                        }
                        return Ok(None);
                    }
                    opened = Some(id);
                }
                let tx_recheck = tx.clone();
                let cancel_recheck = cancel.clone();
                latest_active_deadline.set(
                    std::time::Instant::now()
                        + browse_budget
                            .max_wall_clock
                            .saturating_sub(initial_active_elapsed),
                );
                let recheck_receiver = receiver.clone();
                let recheck_disclosure = |round: usize, remaining_active: Duration| -> Result<()> {
                    latest_active_deadline.set(std::time::Instant::now() + remaining_active);
                    // Round 1 was synchronously verified on the GPUI thread
                    // right before spawning this worker, with zero tools run
                    // yet; recheck before Round 2+ and post-read single_read (0).
                    if round == 1 {
                        return Ok(());
                    }
                    let deadline = std::time::Instant::now() + remaining_active;
                    let (reply, rx) = async_channel::bounded(1);
                    send_bounded(
                        &tx_recheck,
                        Event::RecheckDisclosure(RecheckDisclosureRequest {
                            ticket,
                            receiver: recheck_receiver.clone(),
                            local_disclosure_approved,
                            reply,
                        }),
                        &cancel_recheck,
                        deadline,
                    )
                    .map_err(str::to_owned)?;
                    loop {
                        match rx.try_recv() {
                            Ok(res) => return res,
                            Err(async_channel::TryRecvError::Closed) => {
                                return Err("外发授权校验已中断，已阻止发送模型请求。".into());
                            }
                            Err(async_channel::TryRecvError::Empty) => {
                                if cancel_recheck.load(Ordering::Acquire) {
                                    return Err("请求已停止。".into());
                                }
                                if std::time::Instant::now() >= deadline {
                                    return Err("本轮执行时间超出时间上限，已停止。".into());
                                }
                                std::thread::sleep(Duration::from_millis(5));
                            }
                        }
                    }
                };
                if intent.as_ref().is_some_and(|i| i.single_read()) {
                    let read_remaining = browse_budget
                        .max_wall_clock
                        .saturating_sub(initial_active_elapsed);
                    let read_start = std::time::Instant::now();
                    let read_approval_wait = std::cell::Cell::new(Duration::ZERO);
                    let dispatch_single = |name: &str, args: Value| -> Outcome {
                        let rem = read_remaining.saturating_sub(
                            read_start
                                .elapsed()
                                .saturating_sub(read_approval_wait.get()),
                        );
                        if rem.is_zero() {
                            return Err("本轮执行时间超出时间上限，已停止。".into());
                        }
                        match dispatch_detailed(name, args, rem) {
                            inference::DispatchOutcome::Completed {
                                value,
                                approval_wait,
                            } => {
                                read_approval_wait
                                    .set(read_approval_wait.get().saturating_add(approval_wait));
                                Ok(value)
                            }
                            inference::DispatchOutcome::OutcomeUnknown { notice, .. } => {
                                Err(notice)
                            }
                            inference::DispatchOutcome::ConfirmedRejected { reason } => Err(reason),
                            inference::DispatchOutcome::FailedBeforeDispatch { error, .. } => {
                                Err(error)
                            }
                        }
                    };
                    let direct_tab =
                        opened.or_else(|| single_tab_grant.as_ref().map(|(id, _, _)| *id));
                    web_intent::prepare_read(&mut messages, direct_tab, &cancel, dispatch_single)?;
                    let used = initial_active_elapsed.saturating_add(
                        read_start
                            .elapsed()
                            .saturating_sub(read_approval_wait.get()),
                    );
                    let stream_rem = browse_budget.max_wall_clock.saturating_sub(used);
                    if stream_rem.is_zero() {
                        return Err("本轮执行时间超出时间上限，已停止。".into());
                    }
                    // Compute ONE absolute deadline BEFORE disclosure recheck and
                    // reuse it without renewal for the model stream (P1-03).
                    let stream_deadline = std::time::Instant::now() + stream_rem;
                    recheck_disclosure(
                        0,
                        stream_deadline.saturating_duration_since(std::time::Instant::now()),
                    )?;
                    if std::time::Instant::now() >= stream_deadline {
                        return Err("本轮执行时间超出时间上限，已停止。".into());
                    }
                    let tx_chunk = tx.clone();
                    let cancel_chunk = cancel.clone();
                    let chunks_dropped = std::cell::Cell::new(false);
                    let mut single_res = endpoint.stream_measured_with_deadline(
                        &model,
                        messages,
                        cancel.clone(),
                        request_usage,
                        stream_deadline,
                        |chunk| {
                            if send_bounded(
                                &tx_chunk,
                                Event::Chunk(ticket, chunk),
                                &cancel_chunk,
                                stream_deadline,
                            )
                            .is_ok()
                            {
                                primary_sent.set(primary_sent.get().saturating_add(1));
                            } else if !cancel_chunk.load(Ordering::Acquire) {
                                chunks_dropped.set(true);
                            }
                        },
                    );
                    if single_res.is_ok() && chunks_dropped.get() && !cancel.load(Ordering::Acquire)
                    {
                        single_res = Err(crate::QUEUE_OVERFLOW_OUTPUT_LOSS.into());
                    }
                    return single_res;
                }
                if chrome {
                    let st_ref = single_tab_grant
                        .as_ref()
                        .map(|(id, _, du)| (*id, du.as_str()));
                    web_intent::guide(&mut messages, intent.as_ref(), opened, st_ref);
                }
                let steps = std::cell::RefCell::new(desktop_web::steps::WindowSteps::default());
                let tx_preflight = tx.clone();
                let cancel_preflight = cancel.clone();
                let preflight_batch = |batch: &[(String, Value)],
                                       remaining_active: Duration|
                 -> std::result::Result<
                    (),
                    Vec<Option<inference::PreflightDenial>>,
                > {
                    // Clear any buffered guided-task preamble as soon as a tool proposal
                    // reaches preflight (even if the batch is rejected and retried without
                    // calling `dispatch_detailed`) (`R30-P2-05`).
                    final_text.borrow_mut().clear();
                    if task {
                        let steps = steps.borrow();
                        let mut proposed = std::collections::HashSet::new();
                        let denials=batch.iter().map(|(name,args)| {
                            match steps.pending(name,args) {
                                Ok(Some(step)) => if proposed.insert(step) {None} else {
                                    Some(inference::PreflightDenial::InvalidArguments(
                                        "同一批不能重复操作同一个控件。请每次只请求一步并核对回执。".into()))
                                },
                                Ok(None) => None,
                                Err(reason) => Some(inference::PreflightDenial::InvalidArguments(reason.into())),
                            }
                        }).collect::<Vec<_>>();
                        if denials.iter().any(Option::is_some) {
                            return Err(denials);
                        }
                    }
                    if receipts.readback_only()
                        && (batch.len() != 1
                            || batch[0].0 != "get_page_text"
                            || batch[0].1["tabId"].as_u64() != opened)
                    {
                        return Err(vec![
                            Some(inference::PreflightDenial::InvalidArguments(
                                "操作已有回执，仅可读回原标签页正文。".into()
                            ));
                            batch.len()
                        ]);
                    }
                    let deadline = std::time::Instant::now() + remaining_active;
                    latest_active_deadline.set(deadline);
                    let (reply, rx) = async_channel::bounded(1);
                    if let Err(reason) = send_bounded(
                        &tx_preflight,
                        Event::PreflightBatch(PreflightBatchRequest {
                            ticket,
                            calls: batch.to_vec(),
                            task_window: task.then_some(opened),
                            reply,
                        }),
                        &cancel_preflight,
                        deadline,
                    ) {
                        // Fail CLOSED on closed/cancelled/timed-out channel (R3-P1-03, R3-P1-05).
                        return Err(vec![
                            Some(inference::PreflightDenial::Unavailable(
                                reason.into()
                            ));
                            batch.len()
                        ]);
                    }
                    loop {
                        match rx.try_recv() {
                            Ok(res) => return res,
                            Err(async_channel::TryRecvError::Closed) => {
                                return Err(vec![
                                    Some(inference::PreflightDenial::Unavailable(
                                        "工具预检已中断，已阻止本批次执行。".into()
                                    ));
                                    batch.len()
                                ]);
                            }
                            Err(async_channel::TryRecvError::Empty) => {
                                if cancel_preflight.load(Ordering::Acquire) {
                                    return Err(vec![
                                        Some(inference::PreflightDenial::Unavailable(
                                            "工具请求已停止。".into()
                                        ));
                                        batch.len()
                                    ]);
                                }
                                if std::time::Instant::now() >= deadline {
                                    return Err(vec![
                                        Some(inference::PreflightDenial::Unavailable(
                                            "工具执行已达到单轮时间上限，已停止继续执行。".into()
                                        ));
                                        batch.len()
                                    ]);
                                }
                                std::thread::sleep(Duration::from_millis(5));
                            }
                        }
                    }
                };
                let scoped_dispatch = |name: &str,
                                       args: Value,
                                       remaining_active: Duration|
                 -> inference::DispatchOutcome {
                    if task
                        && ((receipts.readback_only() && name != "get_page_text")
                            || !web_intent::window_tool(name)
                            || opened.is_none()
                            || args["tabId"].as_u64() != opened)
                    {
                        return inference::DispatchOutcome::FailedBeforeDispatch {
                            error: "任务窗口仅限操作已核对的网页。".into(),
                        };
                    }
                    let step = if task {
                        match steps.borrow().pending(name, &args) {
                            Ok(key) => key,
                            Err(reason) => {
                                return inference::DispatchOutcome::FailedBeforeDispatch {
                                    error: reason.into(),
                                };
                            }
                        }
                    } else {
                        None
                    };
                    let out = dispatch_detailed(name, args, remaining_active);
                    if let inference::DispatchOutcome::Completed {
                        approval_wait,
                        value,
                    } = &out
                    {
                        if task && let Some(tab) = opened {
                            steps.borrow_mut().observe(name, tab, step, value);
                        }
                        latest_active_deadline.set(
                            latest_active_deadline
                                .get()
                                .checked_add(*approval_wait)
                                .unwrap_or_else(|| std::time::Instant::now() + remaining_active),
                        );
                    }
                    out
                };
                let tx_diag = tx.clone();
                let mut budget = browse_budget;
                budget.initial_tool_calls = initial_tool_calls;
                budget.initial_side_effect_actions = initial_side_effect_actions;
                budget.initial_active_elapsed = initial_active_elapsed;
                budget.resume_window_request = task && opened.is_some();
                let chunks_dropped = std::cell::Cell::new(false);
                let chunk_wall_clock_hit = std::cell::Cell::new(false);
                let mut result = endpoint.tool_exchange::<true>(
                    &model,
                    messages,
                    cancel.clone(),
                    tools,
                    budget,
                    |round, remaining| {
                        recheck_disclosure(round, remaining)?;
                        Ok(inference::BeforeRoundUpdate::default())
                    },
                    preflight_batch,
                    scoped_dispatch,
                    |chunk| {
                        if guided {
                            final_text.borrow_mut().push_str(&chunk);
                        } else {
                            let active_deadline = latest_active_deadline.get();
                            match send_bounded(
                                &tx,
                                Event::Chunk(ticket, chunk),
                                &cancel,
                                (std::time::Instant::now() + Duration::from_secs(2))
                                    .min(active_deadline),
                            ) {
                                Ok(()) => {
                                    primary_sent.set(primary_sent.get().saturating_add(1));
                                }
                                Err(err)
                                    if err == inference::WALL_CLOCK_EXCEEDED
                                        || std::time::Instant::now() >= active_deadline =>
                                {
                                    chunk_wall_clock_hit.set(true);
                                }
                                Err(_) if !cancel.load(Ordering::Acquire) => {
                                    chunks_dropped.set(true);
                                }
                                Err(_) => {}
                            }
                        }
                    },
                    |diag| {
                        let _ = tx_diag.try_send(Event::Diagnostic(
                            Some(ticket),
                            DiagnosticEvent {
                                entry_surface,
                                delivery_mode,
                                routing_reason,
                                stage: diag.stage,
                                toolset_version: "v1",
                                provider: provider_slug,
                                round: diag.round,
                                error_code: diag.error_code,
                                tool_category: diag.tool_category,
                                tool_name_for_digest: diag.tool_name_for_digest,
                            },
                        ));
                    },
                    |round, _| {
                        if task
                            && round < budget.max_rounds
                            && let Some(tab) = opened
                        {
                            Ok(receipts.window_checkpoint(round, tab))
                        } else {
                            Ok(inference::FinalResponseGate::Commit)
                        }
                    },
                );
                if result.is_ok() && chunk_wall_clock_hit.get() && !cancel.load(Ordering::Acquire) {
                    result = Err(inference::WALL_CLOCK_EXCEEDED.into());
                } else if result.is_ok() && chunks_dropped.get() && !cancel.load(Ordering::Acquire)
                {
                    result = Err(crate::QUEUE_OVERFLOW_OUTPUT_LOSS.into());
                }
                if task && let Err(error) = &result {
                    if error == inference::TIMED_OUT || inference::interrupted_request(error) {
                        return Err("模型连接中断或超时，已停止续做，未重放网页操作。请在原窗口核对结果，只继续未完成的步骤。".into());
                    }
                    if matches!(
                        error.as_str(),
                        inference::CANCELLED | inference::OUTCOME_UNKNOWN_NOTICE
                    ) {
                        return result;
                    }
                    return Err("任务窗口未取得完整回执。若页面未响应、需要登录或人工操作，请接手核对，勿重复提交。".into());
                }
                result
            })();
            let result = if guided {
                let mut outcome = receipts.finish(result);
                // Never show a model preamble that preceded an unapproved step.
                let text = final_text.into_inner();
                if outcome.is_ok()
                    && !text.is_empty()
                    && !cancel.load(std::sync::atomic::Ordering::Acquire)
                {
                    let active_deadline = latest_active_deadline.get();
                    if std::time::Instant::now() >= active_deadline {
                        outcome = Err(inference::WALL_CLOCK_EXCEEDED.into());
                    } else {
                        match send_bounded(
                            &tx,
                            Event::Chunk(ticket, text),
                            &cancel,
                            (std::time::Instant::now() + Duration::from_secs(2))
                                .min(active_deadline),
                        ) {
                            Ok(()) => {
                                primary_sent.set(primary_sent.get().saturating_add(1));
                            }
                            Err(err)
                                if err == inference::WALL_CLOCK_EXCEEDED
                                    || std::time::Instant::now() >= active_deadline =>
                            {
                                outcome = Err(inference::WALL_CLOCK_EXCEEDED.into());
                            }
                            Err(_) if !cancel.load(std::sync::atomic::Ordering::Acquire) => {
                                outcome = Err(crate::QUEUE_OVERFLOW_OUTPUT_LOSS.into());
                            }
                            Err(_) => {}
                        }
                    }
                }
                outcome
            } else {
                result
            };
            let _ = crate::send_guaranteed_settlement(
                &tx,
                &settlement_tx,
                ticket,
                &primary_sent,
                &used_fallback,
                Event::Done(ticket, result),
                (std::time::Instant::now() + Duration::from_secs(2))
                    .min(latest_active_deadline.get()),
            );
        });
    }
}

impl Workspace {
    fn single_remote_peer(&self) -> Option<u64> {
        let &peer = self.host.peers.iter().next()?;
        (self.host.peers.len() == 1
            && self.host.active(peer)
            && self.host.browser.unique_panel(peer))
        .then_some(peer)
    }
    pub fn host_remote(&self) -> bool {
        self.host
            .remote
            .as_ref()
            .is_some_and(|(endpoint, model, peer)| {
                Some(*peer) == self.single_remote_peer()
                    && model == &self.chosen
                    && self
                        .active_endpoint()
                        .is_ok_and(|current| current.same_connection(endpoint))
            })
    }
    pub(crate) fn resolve_desktop_confirmation_click(
        &mut self,
        confirmation_id: &str,
        approved: bool,
        stop_thread: bool,
        cx: &mut Context<Self>,
    ) {
        self.resolve_desktop_decision(confirmation_id, approved, stop_thread, false, false, cx);
    }

    fn resolve_desktop_decision(
        &mut self,
        confirmation_id: &str,
        approved: bool,
        stop_thread: bool,
        combine: bool,
        reads: bool,
        cx: &mut Context<Self>,
    ) {
        self.validate_cruise();
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let (events, stopped_thread) = self.host.browser.resolve_desktop_choice(
            confirmation_id,
            approved,
            stop_thread,
            reads,
            Some(db),
        );
        if let Some(target) = stopped_thread {
            // Resolve active turn & signal in-memory cancellation + child workers BEFORE
            // any SQLite lookup (`R11-P1-09`) so `BEGIN EXCLUSIVE` can NEVER stall or skip
            // whole-turn cancellation from the inline approval card's Stop button!
            let target_run = self
                .host
                .live
                .iter()
                .find(|(_, r)| r.turn.thread == target)
                .map(|(&tk, r)| (tk, r.turn.row))
                .or_else(|| db.run_ticket_for_public_id(&target))
                .or_else(|| {
                    db.with_nonblocking_busy_timeout_ref(|db| {
                        db.host_id(&target, false)
                            .ok()
                            .and_then(|id| db.ticket_for(id).map(|tk| (tk, id)))
                    })
                });
            if let Some((ticket, _)) = target_run {
                db.signal_cancel_in_memory(ticket);
                self.host
                    .op_ledger
                    .claim_in_flight_uncertain_in_memory(Some(ticket));
                if let Some(tid) = self.host.ticket_coordinator_tasks.get(&ticket).cloned() {
                    self.host.coordinator.signal_cancel(&tid);
                }
            }
            self.host.coordinator.signal_cancel_for_thread(&target);
            self.host.send_all(events);
            if let Some((ticket, row_id)) = target_run {
                let _ = self.abort_host_turn(ticket, row_id, None, true, true);
            } else {
                self.reap_workers_nonblocking(Some(&target));
            }
            self.ensure_deferred_flush_if_needed(cx);
            self.refresh_nonblocking(cx);
            self.sync_list(false, cx);
            cx.notify();
            return;
        }
        if let Err(e) = self.host.commit_prepared_frames(db, events) {
            self.notice = e;
        }
        if let Some(command) = self.host.browser.take_approved() {
            if combine
                && approved
                && !stop_thread
                && fleet::can_combine_handback(command.tool, &command.args)
            {
                self.execute_fleet(command, fleet::HandbackChoice::Grant);
                self.refresh(cx);
            } else {
                self.run_fleet_command(command, cx);
            }
        }
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn reset_host_remote(&mut self) {
        self.reset_host_remote_inner(false);
    }

    pub(crate) fn reset_host_remote_nonblocking(&mut self) {
        self.reset_host_remote_inner(true);
    }

    fn reset_host_remote_inner(&mut self, nonblocking: bool) {
        self.host.cruise.reset();
        let mailto_revoked = self.host.browser.revoke_pending_mailto();
        self.host.send_all(mailto_revoked);
        // Changing to a remote provider also retires the local tool grant.
        if !self.local_host_tools() {
            self.host.tools = false;
        }
        self.host.digests.revoke();
        self.host.remote_epoch = self.host.remote_epoch.wrapping_add(1);
        self.host.remote = None;
        self.host.remote_read = None;
        self.host.remote_browser = None;
        self.stop_extension_turns_inner(nonblocking);
    }
    pub fn toggle_host_remote(&mut self, cx: &mut Context<Self>) {
        if self.host_remote() {
            self.host.remote_epoch = self.host.remote_epoch.wrapping_add(1);
            self.host.remote = None;
            self.stop_extension_turns();
            self.host.status = "已撤销扩展联网权限，扩展任务已停止。".into();
        } else if let Some(peer) = self.single_remote_peer()
            && self.approved(cx)
            && !self.chosen.is_empty()
            && let Ok(endpoint) = self.active_endpoint()
            && endpoint.provider() != inference::Provider::Local
        {
            self.host.remote = Some((endpoint, self.chosen.clone(), peer));
            self.host.status = "仅本次连接允许发送到已确认的模型。".into();
        } else {
            self.host.status = "请先启用这个远程模型，并只保留一个配对侧栏。".into();
        }
        self.host_config_changed();
        cx.notify();
    }
}
