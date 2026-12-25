//! Private, sequential Chrome DevTools Protocol transport with optional
//! continuous background event pump for Phase 2A isolated headless Chrome:
//! - Layer 2 CDP `Fetch.enable` request-level anti-SSRF interception
//! - `1:1:1:1:1` Popup blocker (`Target.targetCreated` / `Target.attachedToTarget`)
//! - Layer 3 Continuous Proxy Attestation (`Network.responseReceived` vs `ProxyLedger`)
//! - Immediate fail-closed termination of Chrome on attestation violation, even
//!   while the browser is paused or under human takeover.

use super::{
    CLOSED, ControlCore, Deadline, DispatchHandoffError,
    handshake::{IsolationProfile, LaunchHandshake, PendingWorkerHandle, ProfileIdentity},
    proxy::{EgressPolicy, ProxyLedger, normalized_url_without_fragment},
    worker::Guard,
};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::{
    collections::{HashMap, HashSet},
    io::{self, Read, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
#[cfg(unix)]
type SendPipe = UnixStream;
#[cfg(unix)]
type Receive = UnixStream;
#[cfg(windows)]
use super::worker::{Receive, SendPipe};

const INVALID: &str = "浏览器返回了无法识别的消息，请重新打开。";
const MAX_REPLY: usize = 2 * 1024 * 1024;
const MAX_COMMAND: usize = 128 * 1024;
const MAX_PENDING_CALLERS: usize = 64;

static CHROME_SPAWN_ATTEMPTS: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub(crate) type PumpRecvHook = Arc<dyn Fn() + Send + Sync>;

/// Typed error for single-pass classified CDP transport calls (`R16-P1-01`):
/// separates transport/cancellation/takeover interruptions from caller-classified
/// semantic failures observed atomically under the `Navigation` lock.
pub(super) enum ClassifiedCallError<E> {
    Transport(String),
    Semantic(E),
}

/// Classify method-specific semantic probe failures inside an object-valued CDP
/// `result` (`R12-P1-12`) so a concurrent takeover arriving at the post-receive
/// barrier NEVER masks a received `WAIT_PROBE_FAILED` into resumable
/// `TAKEOVER_INTERRUPTED`, while preserving exact `ObserveError` semantics in callers!
fn is_semantic_probe_failure(
    method: &str,
    return_by_value: bool,
    result: &Value,
    nav: &Navigation,
) -> bool {
    match method {
        "Page.getFrameTree" => {
            if !nav.rejected_loaders.is_empty() {
                return true;
            }
            let Some(frame) = result.get("frameTree").and_then(|ft| ft.get("frame")) else {
                return true;
            };
            frame.get("unreachableUrl").is_some()
                || frame
                    .get("id")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
                || frame
                    .get("loaderId")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
                || frame
                    .get("url")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
        }
        "Page.createIsolatedWorld" => result
            .get("executionContextId")
            .and_then(Value::as_u64)
            .is_none(),
        "Runtime.callFunctionOn" => {
            if !nav.rejected_loaders.is_empty() {
                return true;
            }
            if result.get("exceptionDetails").is_some() {
                return true;
            }
            let Some(inner) = result.get("result").filter(|r| r.is_object()) else {
                return true;
            };
            if inner.get("value").and_then(Value::as_str) == Some("hidden") {
                return true;
            }
            if !return_by_value
                && inner.get("value").and_then(Value::as_str) != Some("loading")
                && inner.get("objectId").and_then(Value::as_str).is_none()
            {
                return true;
            }
            false
        }
        _ => false,
    }
}

fn initiate_send_pipe_close(send: &mut SendPipe) {
    #[cfg(windows)]
    {
        send.close_sender();
    }
    #[cfg(unix)]
    {
        let _ = send.shutdown(std::net::Shutdown::Write);
    }
}

fn close_send_pipe(send: &mut SendPipe) -> bool {
    #[cfg(windows)]
    {
        send.close_and_join()
    }
    #[cfg(unix)]
    {
        match send.shutdown(std::net::Shutdown::Both) {
            Ok(()) => true,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotConnected | io::ErrorKind::BrokenPipe
                ) =>
            {
                true
            }
            Err(_) => false,
        }
    }
}

// Follow the main frame only while observing the result of a user action.
// A history restore can stop loading *before* its frame commit arrives.
/// Atomic result of `Navigation::ready` so callers capture rejection and the
/// exact rejected `loaderId` under ONE mutex lock (`P1 #5`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum NavReady {
    Ready,
    Waiting,
    Rejected { loader: Option<String> },
}

/// Immutable navigation snapshot captured at CDP reply receipt (`R23-P1-03`) so
/// subsequent navigation events (e.g. a newer loader-B commit processed by the pump
/// before the consumer acquires the `Navigation` mutex) NEVER mask an already-received
/// semantic failure (oversized/invalid/cross-origin URL or `unreachableUrl`) into
/// `NavReady::Waiting` -> resumable `TAKEOVER_INTERRUPTED`, while live `Navigation`
/// continues to govern snapshot readiness and publication.
#[derive(Clone, Default)]
pub(super) struct ReceiptNavSnapshot {
    frame: String,
    started: bool,
    first_commit: Option<String>,
    committed: Option<String>,
    last_validated_doc: Option<(String, String)>,
}

impl ReceiptNavSnapshot {
    pub(super) fn matches_committed_or_initial_frame(
        &self,
        frame_id: &str,
        loader_id: &str,
        expected: Option<&str>,
    ) -> bool {
        if self.started {
            return false;
        }
        let frame_matches = self.frame.is_empty() || self.frame == frame_id;
        let committed_matches = self.committed.as_deref().is_none_or(|c| c == loader_id);
        let expected_matches =
            expected.is_none_or(|l| loader_id == l || self.first_commit.as_deref() == Some(l));
        frame_matches && committed_matches && expected_matches
    }

    pub(super) fn is_established_committed_frame(
        &self,
        frame_id: &str,
        loader_id: &str,
        expected: Option<&str>,
    ) -> bool {
        if self.started {
            return false;
        }
        let committed_match = self.committed.as_deref() == Some(loader_id);
        let validated_match = self
            .last_validated_doc
            .as_ref()
            .is_some_and(|(f, l)| f == frame_id && l == loader_id);
        if !committed_match && !validated_match {
            return false;
        }
        let frame_matches = self.frame.is_empty() || self.frame == frame_id;
        let expected_matches =
            expected.is_none_or(|l| loader_id == l || self.first_commit.as_deref() == Some(l));
        frame_matches && expected_matches
    }
}

#[derive(Default)]
pub(super) struct Navigation {
    frame: String,
    scheduled: bool,
    started: bool,
    document_request: bool,
    active_loader: Option<String>,
    /// Bounded queue of unsettled navigation rejections (`R18-P1-02`, `R19-P2-02`) so
    /// overlapping rejections (e.g. loader B stopping before loader A settles) NEVER
    /// overwrite or discard earlier/later rejection evidence.
    rejected_loaders: std::collections::VecDeque<Option<String>>,
    settled_rejected_loaders: std::collections::VecDeque<String>,
    suppressing_settled_load: bool,
    first_commit: Option<String>,
    committed: Option<String>,
    /// Last validated/committed `(frame_id, loader_id)` preserved independently of per-action
    /// `watch(frame)` resets (`R22-P1-03`) so non-navigating actions (e.g. `Scroll`) cannot
    /// erase committed-document identity before a subsequent `WaitFor` scheduled-navigation race!
    last_validated_doc: Option<(String, String)>,
    within_document: bool,
    /// Monotonic counter incremented on every `Page.navigatedWithinDocument` event for the
    /// tracked frame (`R23-P1-05`) so DOM capture can verify that no same-document query/hash
    /// change invalidated the `Page.getFrameTree` full URL before publication!
    within_document_seq: u64,
}

impl Navigation {
    pub(super) fn watch(&mut self, frame: &str) {
        let carried_validated = self.last_validated_doc.clone().filter(|(f, _)| f == frame);
        let carried_within_seq = self.within_document_seq;
        *self = Self {
            frame: frame.into(),
            last_validated_doc: carried_validated,
            within_document_seq: carried_within_seq,
            ..Self::default()
        };
    }

    pub(super) fn receipt_snapshot(&self) -> ReceiptNavSnapshot {
        ReceiptNavSnapshot {
            frame: self.frame.clone(),
            started: self.started,
            first_commit: self.first_commit.clone(),
            committed: self.committed.clone(),
            last_validated_doc: self.last_validated_doc.clone(),
        }
    }

    pub(super) fn within_document_seq(&self) -> u64 {
        self.within_document_seq
    }

    /// Snapshot current navigation identity `(within_document_seq, current_doc)` for binding
    /// a human-preview handoff URL (`R27-P1-06`).
    pub(super) fn human_preview_witness(&self) -> (u64, Option<(String, String)>) {
        let doc = if !self.frame.is_empty()
            && let Some(ref c) = self.committed
        {
            Some((self.frame.clone(), c.clone()))
        } else {
            self.last_validated_doc.clone()
        };
        (self.within_document_seq, doc)
    }

    /// Verify that a human-preview handoff URL witnessed at `(within_doc_seq, doc)` has not
    /// been invalidated by subsequent same-document navigation, document load, loader commit,
    /// or rejection (`R27-P1-06`).
    pub(super) fn is_human_preview_witness_still_current(
        &self,
        within_doc_seq: u64,
        doc: Option<&(String, String)>,
    ) -> bool {
        if self.within_document_seq != within_doc_seq {
            return false;
        }
        if self.started || self.document_request || !self.rejected_loaders.is_empty() {
            return false;
        }
        let (_, cur_doc) = self.human_preview_witness();
        if let Some((f, l)) = doc {
            if !self.frame.is_empty() && self.frame != *f {
                return false;
            }
            if self.committed.as_deref().is_some_and(|c| c != l) {
                return false;
            }
            if self.active_loader.as_deref().is_some_and(|a| a != l) {
                return false;
            }
            if cur_doc.as_ref().is_some_and(|(cf, cl)| cf != f || cl != l) {
                return false;
            }
        } else if cur_doc.is_some() {
            return false;
        }
        true
    }

    /// Verify that a previously cached coherent handoff URL witnessed at
    /// `(frame_id, loader_id, within_doc_seq)` has not been disproved by subsequent
    /// same-document navigation, document load, loader commit, or rejection (`R26-P1-07`).
    pub(super) fn is_url_witness_still_current(
        &self,
        frame_id: &str,
        loader_id: &str,
        within_doc_seq: u64,
    ) -> bool {
        if self.within_document_seq != within_doc_seq {
            return false;
        }
        if !self.frame.is_empty() && self.frame != frame_id {
            return false;
        }
        if self.committed.as_deref().is_some_and(|c| c != loader_id) {
            return false;
        }
        if self
            .last_validated_doc
            .as_ref()
            .is_some_and(|(f, l)| f != frame_id || l != loader_id)
        {
            return false;
        }
        if self.started
            || self.document_request
            || self
                .active_loader
                .as_deref()
                .is_some_and(|l| l != loader_id)
            || !self.rejected_loaders.is_empty()
        {
            return false;
        }
        true
    }

    pub(super) fn record_validated_document(&mut self, frame_id: &str, loader_id: &str) {
        if !frame_id.is_empty() && !loader_id.is_empty() {
            self.last_validated_doc = Some((frame_id.to_owned(), loader_id.to_owned()));
        }
    }

    fn record_settled_loader(&mut self, loader: String) {
        if self.settled_rejected_loaders.iter().any(|s| s == &loader) {
            return;
        }
        if self.settled_rejected_loaders.len() >= 16 {
            self.settled_rejected_loaders.pop_front();
        }
        self.settled_rejected_loaders.push_back(loader);
    }

    fn push_rejected_loader(&mut self, loader: Option<String>) {
        if self.rejected_loaders.iter().any(|r| r == &loader) {
            return;
        }
        if self.rejected_loaders.len() >= 16 {
            self.rejected_loaders.pop_front();
        }
        self.rejected_loaders.push_back(loader);
    }

    fn remove_rejected_loader(&mut self, loader: Option<&str>) {
        if let Some(l) = loader {
            self.rejected_loaders.retain(|r| r.as_deref() != Some(l));
        } else if let Some(pos) = self.rejected_loaders.iter().position(|r| r.is_none()) {
            self.rejected_loaders.remove(pos);
        }
    }

    pub(super) fn observe(&mut self, event: &Value) {
        if self.frame.is_empty() {
            return;
        }
        let params = &event["params"];
        let method = event["method"].as_str();
        if method == Some("Page.frameNavigated") && params["frame"]["id"] == self.frame {
            self.committed = params["frame"]["loaderId"].as_str().map(str::to_owned);
            if let Some(loader_id) = self.committed.as_deref()
                && !loader_id.is_empty()
            {
                self.last_validated_doc = Some((self.frame.clone(), loader_id.to_owned()));
            }
            if self.first_commit.is_none() {
                self.first_commit.clone_from(&self.committed);
            }
            self.started = self.committed.is_none();
            self.document_request = false;
            self.active_loader = None;
            // Preserve any unsettled rejection from another loader across subsequent frame
            // commits (`R18-P1-02`, `R19-P2-02`): only remove a rejection entry if that exact
            // rejected loader actually committed, or when explicitly settled / re-watched.
            if let Some(committed) = self.committed.clone() {
                self.remove_rejected_loader(Some(&committed));
            }
            self.suppressing_settled_load = false;
            self.scheduled = false;
        } else if params["frameId"] == self.frame {
            match method {
                Some("Page.frameScheduledNavigation") => self.scheduled = true,
                Some("Page.frameClearedScheduledNavigation") => self.scheduled = false,
                Some("Page.frameStartedNavigating") => {
                    let loader = params["loaderId"].as_str().map(str::to_owned);
                    if loader.as_deref().is_some_and(|l| {
                        self.settled_rejected_loaders
                            .iter()
                            .any(|settled| settled == l)
                    }) {
                        self.suppressing_settled_load = true;
                        return;
                    }
                    let is_doc =
                        params["navigationType"] == "differentDocument" && loader.is_some();
                    self.suppressing_settled_load = false;
                    self.started = true;
                    // Never discard an unsettled rejection when a newer navigation starts
                    // (`R18-P1-02`); `settle_observed_rejection` clears only the settled loader.
                    self.document_request = is_doc;
                    self.active_loader = if is_doc { loader } else { None };
                }
                Some("Page.frameStartedLoading") => {
                    if !self.suppressing_settled_load {
                        self.started = true;
                    }
                }
                Some("Page.frameStoppedLoading" | "Page.downloadWillBegin") => {
                    if self.suppressing_settled_load {
                        self.suppressing_settled_load = false;
                    } else if self.started && self.document_request {
                        let stopped_loader = self.active_loader.take();
                        self.push_rejected_loader(stopped_loader);
                        self.started = false;
                        self.document_request = false;
                    }
                }
                Some("Page.navigatedWithinDocument") => {
                    self.scheduled = false;
                    self.started = false;
                    self.document_request = false;
                    self.active_loader = None;
                    // Same-document hash/pushState navigation MUST NEVER erase an unsettled
                    // different-document rejection (`R18-P1-02`)!
                    self.suppressing_settled_load = false;
                    self.within_document = true;
                    self.within_document_seq = self.within_document_seq.wrapping_add(1);
                }
                _ => {}
            }
        }
    }

    /// Settle a rejection observed from `Navigation::ready` (`NavReady::Rejected`).
    /// Strictly correlates by `rejected_loader` and NEVER clears an independently
    /// started `active_loader` (e.g. if a newer `frameStartedNavigating(B)` arrived
    /// between `ready()` and settlement — `P1 #5`).
    pub(super) fn settle_observed_rejection(&mut self, loader: Option<&str>) {
        if let Some(l) = loader {
            self.record_settled_loader(l.to_owned());
            self.remove_rejected_loader(Some(l));
        } else {
            self.remove_rejected_loader(None);
        }
    }

    /// Settle a direct `Page.navigate` rejection (`isDownload` / `errorText`)
    /// which may complete BEFORE `frameStartedNavigating` or `frameStoppedLoading`
    /// arrives. Strictly correlates by `loaderId` when present, and NEVER clears
    /// an independently started `active_loader` when `loader` is `None` (`P1 #5`).
    pub(super) fn settle_direct_navigate_rejection(&mut self, loader: Option<&str>) {
        if let Some(l) = loader {
            self.record_settled_loader(l.to_owned());
            if self.active_loader.as_deref() == Some(l) {
                self.active_loader = None;
                self.started = false;
                self.document_request = false;
                self.suppressing_settled_load = true;
            }
            self.remove_rejected_loader(Some(l));
        } else {
            self.remove_rejected_loader(None);
        }
    }

    pub(super) fn changed(&self) -> bool {
        self.started || self.scheduled || self.within_document || self.committed.is_some()
    }

    /// Atomically verify `ready_atomic(frame, None) == NavReady::Ready` AND arm
    /// `watch(target_frame)` under ONE mutex lock so a concurrent CDP event from
    /// the background pump cannot be erased between readiness check and watch (`P1 #5`).
    #[cfg(test)]
    pub(super) fn watch_if_ready(&mut self, frame: &Value, target_frame: &str) -> bool {
        if self.ready_atomic(frame, None) != NavReady::Ready {
            return false;
        }
        self.watch(target_frame);
        true
    }

    pub(super) fn matches_committed_or_initial_frame(
        &self,
        frame_id: &str,
        loader_id: &str,
        expected: Option<&str>,
    ) -> bool {
        if self.started {
            return false;
        }
        let frame_matches = self.frame.is_empty() || self.frame == frame_id;
        let committed_matches = self.committed.as_deref().is_none_or(|c| c == loader_id);
        let expected_matches =
            expected.is_none_or(|l| loader_id == l || self.first_commit.as_deref() == Some(l));
        frame_matches && committed_matches && expected_matches
    }

    /// Returns `true` ONLY when `frame_id`/`loader_id` matches an already-established committed
    /// or previously validated main-frame document (`self.committed == Some(loader_id)` OR
    /// `self.last_validated_doc == Some((frame_id, loader_id))`) with no active different-document
    /// navigation in flight (`!self.started`) (`R21-P1-04`, `R22-P1-03`), preserving initial
    /// `about:blank` and actively loading navigation states.
    pub(super) fn is_established_committed_frame(
        &self,
        frame_id: &str,
        loader_id: &str,
        expected: Option<&str>,
    ) -> bool {
        if self.started {
            return false;
        }
        let committed_match = self.committed.as_deref() == Some(loader_id);
        let validated_match = self
            .last_validated_doc
            .as_ref()
            .is_some_and(|(f, l)| f == frame_id && l == loader_id);
        if !committed_match && !validated_match {
            return false;
        }
        let frame_matches = self.frame.is_empty() || self.frame == frame_id;
        let expected_matches =
            expected.is_none_or(|l| loader_id == l || self.first_commit.as_deref() == Some(l));
        frame_matches && expected_matches
    }

    pub(super) fn ready_atomic(&self, frame: &Value, expected: Option<&str>) -> NavReady {
        if let Some(loader) = self.rejected_loaders.front() {
            return NavReady::Rejected {
                loader: loader.clone(),
            };
        }
        if !self.waiting(frame)
            && expected.is_none_or(|loader| {
                frame["id"] == self.frame
                    && (frame["loaderId"] == loader || self.first_commit.as_deref() == Some(loader))
            })
        {
            NavReady::Ready
        } else {
            NavReady::Waiting
        }
    }

    #[cfg(test)]
    pub(super) fn ready(&self, frame: &Value, expected: Option<&str>) -> Result<bool, String> {
        match self.ready_atomic(frame, expected) {
            NavReady::Ready => Ok(true),
            NavReady::Waiting => Ok(false),
            NavReady::Rejected { .. } => Err(super::OPEN_FAILED.into()),
        }
    }

    fn waiting(&self, frame: &Value) -> bool {
        self.started
            || self.scheduled
            || self
                .committed
                .as_ref()
                .is_some_and(|id| frame["id"] != self.frame || frame["loaderId"] != *id)
    }
}

/// Shared runtime guard backing Layer 2 (`Fetch.enable` + Popup Blocker) and
/// Layer 3 (Continuous Proxy Attestation) inside the background CDP pump thread.
pub(super) struct IsolatedCdpGuard {
    pub(super) policy: EgressPolicy,
    pub(super) proxy_port: u16,
    pub(super) ledger: Arc<ProxyLedger>,
    pub(super) primary_context_id: Mutex<Option<String>>,
    pub(super) primary_target_id: Mutex<Option<String>>,
    pub(super) primary_session_id: Mutex<Option<String>>,
    pub(super) popups_blocked: AtomicU64,
    pub(super) fetch_denied: AtomicU64,
    pub(super) violation: Mutex<Option<String>>,
    pub(super) killed: AtomicBool,
}

impl IsolatedCdpGuard {
    pub(super) fn new(policy: EgressPolicy, proxy_port: u16, ledger: Arc<ProxyLedger>) -> Self {
        Self {
            policy,
            proxy_port,
            ledger,
            primary_context_id: Mutex::new(None),
            primary_target_id: Mutex::new(None),
            primary_session_id: Mutex::new(None),
            popups_blocked: AtomicU64::new(0),
            fetch_denied: AtomicU64::new(0),
            violation: Mutex::new(None),
            killed: AtomicBool::new(false),
        }
    }

    pub(super) fn bind_primary(&self, context_id: String, target_id: String, session_id: String) {
        *self
            .primary_context_id
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(context_id);
        *self
            .primary_target_id
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(target_id);
        *self
            .primary_session_id
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(session_id);
    }

    pub(super) fn violation(&self) -> Option<String> {
        self.violation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn popups_blocked(&self) -> u64 {
        self.popups_blocked.load(Ordering::Relaxed)
    }

    pub(super) fn fetch_denied(&self) -> u64 {
        self.fetch_denied.load(Ordering::Relaxed)
    }
}

pub(super) enum DispatchCallError {
    /// Rejected BEFORE mutating `in_flight_dispatched` / `Navigation` or sending
    /// any bytes to Chrome (`P1 #5`).
    BeforeSend(String),
    /// Failed AFTER committing dispatch and handing the command to Chrome transport.
    AfterSend(String),
}

type ReceiptNavSlots = Arc<Mutex<HashMap<u64, Arc<Mutex<Option<ReceiptNavSnapshot>>>>>>;

pub(crate) enum PumpCmd {
    Request {
        id: u64,
        session: Option<String>,
        payload: Vec<u8>,
        reply: mpsc::Sender<Result<Value, String>>,
    },
    #[cfg(test)]
    InjectEvent(Value),
    Shutdown,
}

struct DirectTransport {
    send: SendPipe,
    receive: Receive,
    pending: Vec<u8>,
    between_frames: bool,
}

struct PumpedTransport {
    cmd_tx: mpsc::Sender<PumpCmd>,
    closed: Arc<AtomicBool>,
    writer_closed: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    guard: Arc<IsolatedCdpGuard>,
    receipt_nav_slots: ReceiptNavSlots,
    #[cfg(test)]
    before_try_recv_hook: Option<PumpRecvHook>,
    #[cfg(test)]
    after_empty_before_deadline_hook: Option<PumpRecvHook>,
    #[cfg(test)]
    after_recv_hook: Option<PumpRecvHook>,
    #[cfg(test)]
    after_classify_hook: Option<PumpRecvHook>,
}

enum Transport {
    Direct(DirectTransport),
    Pumped(PumpedTransport),
}

pub(super) struct Pipe {
    // Declared after transport or dropped explicitly in shutdown_verified so CDP
    // closes before worker terminates Chrome.
    transport: Transport,
    guard: Guard,
    pub(super) navigation: Arc<Mutex<Navigation>>,
    id: u64,
    closed: bool,
}

/// Preserves ownership of any worker/Chrome/pipe resources created before a
/// startup failure so `Browser::open_isolated` ALWAYS routes post-spawn errors
/// through the verified §3.7 teardown path (`P0-01`/`P0-02`).
pub(super) struct SpawnFailure {
    pub(super) message: String,
    guard: Option<Guard>,
    send: Option<SendPipe>,
}

impl std::fmt::Debug for SpawnFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpawnFailure")
            .field("message", &self.message)
            .field("has_guard", &self.guard.is_some())
            .finish()
    }
}

impl SpawnFailure {
    pub(super) fn pre_spawn(message: String) -> Box<Self> {
        Box::new(Self {
            message,
            guard: None,
            send: None,
        })
    }

    pub(super) fn has_spawned_guard(&self) -> bool {
        self.guard.is_some()
    }

    pub(super) fn pid(&self) -> u32 {
        self.guard.as_ref().map(|g| g.pid).unwrap_or(0)
    }

    pub(super) fn profile_path(&self) -> PathBuf {
        self.guard
            .as_ref()
            .map(|g| g.profile.clone())
            .unwrap_or_default()
    }

    pub(super) fn profile_identity(&self) -> Option<ProfileIdentity> {
        self.guard.as_ref().and_then(|g| g.profile_identity)
    }

    pub(super) fn shutdown_chrome_and_worker(
        &mut self,
    ) -> (bool, bool, Option<PendingWorkerHandle>, Option<String>) {
        if let Some(send) = self.send.as_mut() {
            initiate_send_pipe_close(send);
        }
        if let Some(guard) = self.guard.as_mut() {
            guard.wait_process_exited()
        } else {
            (true, true, None, None)
        }
    }

    pub(super) fn close_cdp(&mut self) -> bool {
        match self.send.as_mut() {
            Some(send) => close_send_pipe(send),
            None => true,
        }
    }

    pub(super) fn verify_profile_absent(&self) -> (bool, Option<String>) {
        match self.guard.as_ref() {
            Some(guard) => guard.verify_profile_absent(),
            None => (true, None),
        }
    }
}

fn format_spawn_error(e: &io::Error) -> String {
    match e.kind() {
        #[cfg(target_os = "linux")]
        io::ErrorKind::NotFound => "请先安装系统版 Google Chrome 或 Chromium。仅允许系统所有、不可由普通用户改写的原生程序。".into(),
        #[cfg(target_os = "linux")]
        io::ErrorKind::Unsupported => "请在本机 X11 或 Wayland 图形会话中打开临时浏览器。".into(),
        #[cfg(target_os = "macos")]
        io::ErrorKind::NotFound => "请先在「应用程序」目录安装 Google Chrome。".into(),
        #[cfg(windows)]
        _ => {
            let _ = e;
            "无法启动临时浏览器，请确认 Program Files 中已安装 Google Chrome，且允许创建私有会话。".into()
        }
        #[cfg(unix)]
        _ => "无法启动临时 Chrome 窗口，请检查本机环境。".into(),
    }
}

impl Pipe {
    pub(super) fn launch() -> Result<Self, Box<SpawnFailure>> {
        let handshake = LaunchHandshake::new(IsolationProfile::HeadedUser, 0)
            .map_err(SpawnFailure::pre_spawn)?;
        Self::launch_with(handshake, None, |_| {})
    }

    pub(super) fn launch_with(
        handshake: LaunchHandshake,
        isolated: Option<Arc<IsolatedCdpGuard>>,
        on_worker_pid: impl FnOnce(u32),
    ) -> Result<Self, Box<SpawnFailure>> {
        let (guard, send, receive) = Self::spawn(handshake, on_worker_pid)?;

        let navigation = Arc::new(Mutex::new(Navigation::default()));
        let transport = if let Some(iso) = isolated {
            let (cmd_tx, cmd_rx) = mpsc::channel();
            let closed = Arc::new(AtomicBool::new(false));
            let writer_closed = Arc::new(AtomicBool::new(false));
            let closed_bg = closed.clone();
            let writer_closed_bg = writer_closed.clone();
            let nav_bg = navigation.clone();
            let iso_bg = iso.clone();
            let receipt_nav_slots: ReceiptNavSlots = Arc::new(Mutex::new(HashMap::new()));
            let receipt_slots_bg = receipt_nav_slots.clone();
            let killer = guard.channel_killer();
            // Wrap `send` in an `Option` inside `Arc<Mutex<...>>` ONLY during spawn
            // so if thread creation fails we recover `send` and `guard` intact for
            // verified §3.7 teardown (`P0-01`/`P0-02`)!
            let send_slot = Arc::new(Mutex::new(Some(send)));
            let send_bg = send_slot.clone();
            let handle =
                match thread::Builder::new()
                    .name("chrome-cdp-pump".into())
                    .spawn(move || {
                        let Some(send) = send_bg.lock().unwrap_or_else(|e| e.into_inner()).take()
                        else {
                            return;
                        };
                        run_cdp_pump(
                            send,
                            receive,
                            cmd_rx,
                            nav_bg,
                            iso_bg,
                            receipt_slots_bg,
                            closed_bg,
                            writer_closed_bg,
                            killer,
                        );
                    }) {
                    Ok(h) => h,
                    Err(_) => {
                        let recovered_send =
                            send_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                        return Err(Box::new(SpawnFailure {
                            message: "无法启动 CDP 持续隔离事件泵".into(),
                            guard: Some(guard),
                            send: recovered_send,
                        }));
                    }
                };
            Transport::Pumped(PumpedTransport {
                cmd_tx,
                closed,
                writer_closed,
                handle: Some(handle),
                guard: iso,
                receipt_nav_slots,
                #[cfg(test)]
                before_try_recv_hook: None,
                #[cfg(test)]
                after_empty_before_deadline_hook: None,
                #[cfg(test)]
                after_recv_hook: None,
                #[cfg(test)]
                after_classify_hook: None,
            })
        } else {
            Transport::Direct(DirectTransport {
                send,
                receive,
                pending: Vec::new(),
                between_frames: true,
            })
        };

        Ok(Self {
            transport,
            guard,
            navigation,
            id: 0,
            closed: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn spawn_attempts() -> u64 {
        CHROME_SPAWN_ATTEMPTS.load(Ordering::SeqCst)
    }

    fn spawn(
        handshake: LaunchHandshake,
        on_worker_pid: impl FnOnce(u32),
    ) -> Result<(Guard, SendPipe, Receive), Box<SpawnFailure>> {
        CHROME_SPAWN_ATTEMPTS.fetch_add(1, Ordering::SeqCst);
        #[cfg(windows)]
        {
            Guard::launch(handshake, on_worker_pid).map_err(|err| {
                Box::new(SpawnFailure {
                    message: format_spawn_error(&err.io),
                    guard: err.guard,
                    send: err.send,
                })
            })
        }
        #[cfg(unix)]
        {
            let pre_err = |io: io::Error| SpawnFailure::pre_spawn(format_spawn_error(&io));
            let (send, input) = UnixStream::pair().map_err(pre_err)?;
            let (receive, output) = UnixStream::pair().map_err(pre_err)?;
            send.set_nonblocking(true).map_err(pre_err)?;
            receive.set_nonblocking(true).map_err(pre_err)?;
            match Guard::launch(input, output, handshake, on_worker_pid) {
                Ok(guard) => Ok((guard, send, receive)),
                Err(err) => {
                    let has_guard = err.guard.is_some();
                    Err(Box::new(SpawnFailure {
                        message: format_spawn_error(&err.io),
                        guard: err.guard,
                        send: if has_guard { Some(send) } else { None },
                    }))
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn new_synthetic_pumped(cmd_tx: mpsc::Sender<PumpCmd>) -> Self {
        let ledger = Arc::new(super::proxy::ProxyLedger::new());
        let guard = Arc::new(IsolatedCdpGuard::new(EgressPolicy::Public, 0, ledger));
        Self {
            transport: Transport::Pumped(PumpedTransport {
                cmd_tx,
                closed: Arc::new(AtomicBool::new(false)),
                writer_closed: Arc::new(AtomicBool::new(false)),
                handle: None,
                guard,
                receipt_nav_slots: Arc::new(Mutex::new(HashMap::new())),
                #[cfg(test)]
                before_try_recv_hook: None,
                #[cfg(test)]
                after_empty_before_deadline_hook: None,
                #[cfg(test)]
                after_recv_hook: None,
                #[cfg(test)]
                after_classify_hook: None,
            }),
            guard: Guard::dummy_for_test(),
            navigation: Arc::new(Mutex::new(Navigation::default())),
            id: 0,
            closed: false,
        }
    }

    #[cfg(all(test, windows))]
    pub(super) fn new_synthetic_direct(
        tx: Option<mpsc::SyncSender<Vec<u8>>>,
    ) -> (Self, std::fs::File) {
        let (receive, recv_writer) = Receive::synthetic_pair();
        (
            Self {
                transport: Transport::Direct(DirectTransport {
                    send: SendPipe::from_sync_sender(tx),
                    receive,
                    pending: Vec::new(),
                    between_frames: true,
                }),
                guard: Guard::dummy_for_test(),
                navigation: Arc::new(Mutex::new(Navigation::default())),
                id: 0,
                closed: false,
            },
            recv_writer,
        )
    }

    #[cfg(test)]
    pub(super) fn set_before_try_recv_hook(&mut self, hook: Option<PumpRecvHook>) {
        if let Transport::Pumped(p) = &mut self.transport {
            p.before_try_recv_hook = hook;
        }
    }

    #[cfg(test)]
    pub(super) fn set_after_empty_before_deadline_hook(&mut self, hook: Option<PumpRecvHook>) {
        if let Transport::Pumped(p) = &mut self.transport {
            p.after_empty_before_deadline_hook = hook;
        }
    }

    #[cfg(test)]
    pub(super) fn set_after_recv_hook(&mut self, hook: Option<PumpRecvHook>) {
        if let Transport::Pumped(p) = &mut self.transport {
            p.after_recv_hook = hook;
        }
    }

    #[cfg(test)]
    pub(super) fn set_after_classify_hook(&mut self, hook: Option<PumpRecvHook>) {
        if let Transport::Pumped(p) = &mut self.transport {
            p.after_classify_hook = hook;
        }
    }

    pub(super) fn is_pumped(&self) -> bool {
        matches!(self.transport, Transport::Pumped(_))
    }

    pub(super) fn alive(&mut self) -> bool {
        if self.closed {
            return false;
        }
        if let Transport::Pumped(ref p) = self.transport
            && (p.closed.load(Ordering::Acquire) || p.guard.killed.load(Ordering::Acquire))
        {
            return false;
        }
        self.guard.alive()
    }

    pub(super) fn violation(&self) -> Option<String> {
        match &self.transport {
            Transport::Pumped(p) => p.guard.violation(),
            Transport::Direct(_) => None,
        }
    }

    pub(super) fn isolated_guard(&self) -> Option<&Arc<IsolatedCdpGuard>> {
        match &self.transport {
            Transport::Pumped(p) => Some(&p.guard),
            Transport::Direct(_) => None,
        }
    }

    pub(super) fn nav_settle_observed_rejection(&mut self, loader: Option<&str>) {
        self.navigation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settle_observed_rejection(loader);
    }

    pub(super) fn nav_settle_direct_navigate_rejection(&mut self, loader: Option<&str>) {
        self.navigation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settle_direct_navigate_rejection(loader);
    }

    pub(super) fn nav_watch(&mut self, frame: &str) {
        self.navigation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .watch(frame);
    }

    pub(super) fn nav_changed(&self) -> bool {
        self.navigation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .changed()
    }

    #[cfg(test)]
    pub(super) fn nav_ready(&self, frame: &Value, expected: Option<&str>) -> NavReady {
        self.navigation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ready_atomic(frame, expected)
    }

    pub(super) fn nav_ready_with_within_doc_seq(
        &self,
        frame: &Value,
        expected: Option<&str>,
    ) -> (NavReady, u64) {
        let nav = self.navigation.lock().unwrap_or_else(|e| e.into_inner());
        (nav.ready_atomic(frame, expected), nav.within_document_seq())
    }

    pub(super) fn request(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        deadline: &Deadline<'_>,
    ) -> Result<Value, String> {
        match self.request_classified_inner(
            session,
            method,
            params,
            deadline,
            true,
            |result, _nav, _receipt| Ok::<Value, std::convert::Infallible>(result.clone()),
        ) {
            Ok(v) => Ok(v),
            Err(ClassifiedCallError::Transport(e)) => Err(e),
            Err(ClassifiedCallError::Semantic(never)) => match never {},
        }
    }

    pub(super) fn request_classified<T, E>(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        deadline: &Deadline<'_>,
        classify: impl FnOnce(&Value, &Navigation, &ReceiptNavSnapshot) -> Result<T, E>,
    ) -> Result<T, ClassifiedCallError<E>> {
        self.request_classified_inner(session, method, params, deadline, false, classify)
    }

    fn request_classified_inner<T, E>(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        deadline: &Deadline<'_>,
        use_default_probe_check: bool,
        classify: impl FnOnce(&Value, &Navigation, &ReceiptNavSnapshot) -> Result<T, E>,
    ) -> Result<T, ClassifiedCallError<E>> {
        deadline.check().map_err(ClassifiedCallError::Transport)?;
        if let Some(reason) = self.violation() {
            self.closed = true;
            return Err(ClassifiedCallError::Transport(reason));
        }
        if self.closed {
            return Err(ClassifiedCallError::Transport(CLOSED.into()));
        }
        self.id += 1;
        let id = self.id;
        let return_by_value = params.get("returnByValue").and_then(Value::as_bool) == Some(true);
        let mut value = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            value["sessionId"] = s.into();
        }
        let mut payload = serde_json::to_vec(&value)
            .map_err(|_| ClassifiedCallError::Transport(INVALID.into()))?;
        if payload.len() > MAX_COMMAND {
            return Err(ClassifiedCallError::Transport(
                "输入内容过长，请精简。".into(),
            ));
        }
        payload.push(0);

        match &mut self.transport {
            Transport::Direct(direct) => {
                // After an incomplete write or lost response the state is unknown.
                // Retire the connection, never replay a click or fill.
                self.closed = true;
                direct.between_frames = false;
                let mut bytes = payload.as_slice();
                while !bytes.is_empty() {
                    deadline.check().map_err(ClassifiedCallError::Transport)?;
                    match direct.send.write(bytes) {
                        Ok(0) => return Err(ClassifiedCallError::Transport(CLOSED.into())),
                        Ok(n) => bytes = &bytes[n..],
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            deadline.pause().map_err(ClassifiedCallError::Transport)?
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => return Err(ClassifiedCallError::Transport(CLOSED.into())),
                    }
                }
                direct.between_frames = true;
                let response = direct_reply(direct, &self.navigation, id, session, deadline)
                    .map_err(ClassifiedCallError::Transport)?;
                self.closed = false;
                if response.get("error").is_some() {
                    deadline
                        .check_cancel_or_timeout()
                        .map_err(ClassifiedCallError::Transport)?;
                    return Err(ClassifiedCallError::Transport(
                        "浏览器未能完成该操作，请核对窗口并重新读取。".into(),
                    ));
                }
                let Some(result) = response.get("result").filter(|r| r.is_object()) else {
                    deadline
                        .check_cancel_or_timeout()
                        .map_err(ClassifiedCallError::Transport)?;
                    return Err(ClassifiedCallError::Transport(INVALID.into()));
                };
                let (classified, default_sem_fail) = {
                    let nav = self.navigation.lock().unwrap_or_else(|e| e.into_inner());
                    let receipt = nav.receipt_snapshot();
                    let c = classify(result, &nav, &receipt);
                    let dsf = use_default_probe_check
                        && is_semantic_probe_failure(method, return_by_value, result, &nav);
                    (c, dsf)
                };
                match classified {
                    Err(sem) => {
                        deadline
                            .check_cancel_or_timeout()
                            .map_err(ClassifiedCallError::Transport)?;
                        Err(ClassifiedCallError::Semantic(sem))
                    }
                    Ok(val) => {
                        if default_sem_fail {
                            deadline
                                .check_cancel_or_timeout()
                                .map_err(ClassifiedCallError::Transport)?;
                        } else {
                            // Recheck cancellation/deadline/takeover after a valid reply completes
                            // so cancellation or takeover arriving during validation wait is never
                            // ignored (`P1 #5`).
                            deadline.check().map_err(ClassifiedCallError::Transport)?;
                        }
                        Ok(val)
                    }
                }
            }
            Transport::Pumped(pumped) => {
                if pumped.closed.load(Ordering::Acquire) {
                    self.closed = true;
                    return Err(ClassifiedCallError::Transport(
                        pumped.guard.violation().unwrap_or_else(|| CLOSED.into()),
                    ));
                }
                let (reply_tx, reply_rx) = mpsc::channel();
                let receipt_nav_slot = Arc::new(Mutex::new(None));
                pumped
                    .receipt_nav_slots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id, receipt_nav_slot.clone());
                if pumped
                    .cmd_tx
                    .send(PumpCmd::Request {
                        id,
                        session: session.map(str::to_owned),
                        payload,
                        reply: reply_tx,
                    })
                    .is_err()
                {
                    pumped
                        .receipt_nav_slots
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    self.closed = true;
                    return Err(ClassifiedCallError::Transport(
                        pumped.guard.violation().unwrap_or_else(|| CLOSED.into()),
                    ));
                }
                #[cfg(test)]
                if let Some(hook) = pumped.before_try_recv_hook.as_ref() {
                    hook();
                }
                loop {
                    if let Some(reason) = pumped.guard.violation() {
                        self.closed = true;
                        return Err(ClassifiedCallError::Transport(reason));
                    }
                    // Dequeue any ALREADY-QUEUED reply BEFORE checking takeover (`R12-P1-12`):
                    // if Chrome's pump already delivered an error/malformed/semantic-failure
                    // reply before takeover occurred, we MUST preserve `WAIT_PROBE_FAILED`!
                    // Interrupting while empty leaves the background pump synchronized by id.
                    let received = match reply_rx.try_recv() {
                        Ok(item) => Some(item),
                        Err(mpsc::TryRecvError::Empty) => {
                            #[cfg(test)]
                            if let Some(hook) = pumped.after_empty_before_deadline_hook.as_ref() {
                                hook();
                            }
                            match deadline.check() {
                                Ok(()) => match reply_rx.recv_timeout(Duration::from_millis(10)) {
                                    Ok(item) => Some(item),
                                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                                        self.closed = true;
                                        return Err(ClassifiedCallError::Transport(
                                            pumped
                                                .guard
                                                .violation()
                                                .unwrap_or_else(|| CLOSED.into()),
                                        ));
                                    }
                                },
                                Err(e) if e == super::TAKEOVER_INTERRUPTED => {
                                    // Atomic takeover boundary check (`R13-P1-01`): re-poll
                                    // `reply_rx` AFTER observing takeover is active so a failed
                                    // CDP response queued between initial `Empty` and takeover
                                    // can NEVER be masked into a resumable takeover! Stop and
                                    // timeout retain strict precedence above.
                                    match reply_rx.try_recv() {
                                        Ok(item) => Some(item),
                                        Err(mpsc::TryRecvError::Empty) => {
                                            return Err(ClassifiedCallError::Transport(e));
                                        }
                                        Err(mpsc::TryRecvError::Disconnected) => {
                                            self.closed = true;
                                            return Err(ClassifiedCallError::Transport(
                                                pumped
                                                    .guard
                                                    .violation()
                                                    .unwrap_or_else(|| CLOSED.into()),
                                            ));
                                        }
                                    }
                                }
                                Err(e) => return Err(ClassifiedCallError::Transport(e)),
                            }
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            self.closed = true;
                            return Err(ClassifiedCallError::Transport(
                                pumped.guard.violation().unwrap_or_else(|| CLOSED.into()),
                            ));
                        }
                    };
                    let Some(item) = received else {
                        continue;
                    };
                    match item {
                        Ok(frame) => {
                            // Capture receipt-time navigation identity BEFORE `after_recv_hook`
                            // (or use the exact pump-captured snapshot in production) (`R23-P1-03`),
                            // so a newer navigation commit arriving before classification NEVER
                            // masks an already-received semantic failure!
                            let nav_at_receipt = receipt_nav_slot
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .take()
                                .unwrap_or_else(|| {
                                    self.navigation
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .receipt_snapshot()
                                });
                            pumped
                                .receipt_nav_slots
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&id);
                            #[cfg(test)]
                            if let Some(hook) = pumped.after_recv_hook.as_ref() {
                                hook();
                            }
                            // Classify top-level CDP errors, malformed envelopes, AND typed
                            // semantic probe failures atomically under ONE `Navigation` lock
                            // BEFORE takeover (`R11-P1-12`, `R12-P1-12`, `R16-P1-01`): Stop
                            // (`cancelled`) and deadline expiry still win, while concurrent
                            // takeover or a subsequent `frameStartedNavigating` MUST NOT mask
                            // a classified semantic failure into resumable `TAKEOVER_INTERRUPTED`!
                            if frame.get("error").is_some() {
                                deadline
                                    .check_cancel_or_timeout()
                                    .map_err(ClassifiedCallError::Transport)?;
                                return Err(ClassifiedCallError::Transport(
                                    "浏览器未能完成该操作，请核对窗口并重新读取。".into(),
                                ));
                            }
                            let Some(result) = frame.get("result").filter(|r| r.is_object()) else {
                                deadline
                                    .check_cancel_or_timeout()
                                    .map_err(ClassifiedCallError::Transport)?;
                                return Err(ClassifiedCallError::Transport(INVALID.into()));
                            };
                            let (classified, default_sem_fail) = {
                                let nav = self.navigation.lock().unwrap_or_else(|e| e.into_inner());
                                let c = classify(result, &nav, &nav_at_receipt);
                                let dsf = use_default_probe_check
                                    && is_semantic_probe_failure(
                                        method,
                                        return_by_value,
                                        result,
                                        &nav,
                                    );
                                (c, dsf)
                            };
                            #[cfg(test)]
                            if let Some(hook) = pumped.after_classify_hook.as_ref() {
                                hook();
                            }
                            return match classified {
                                Err(sem) => {
                                    deadline
                                        .check_cancel_or_timeout()
                                        .map_err(ClassifiedCallError::Transport)?;
                                    Err(ClassifiedCallError::Semantic(sem))
                                }
                                Ok(val) => {
                                    if default_sem_fail {
                                        deadline
                                            .check_cancel_or_timeout()
                                            .map_err(ClassifiedCallError::Transport)?;
                                    } else {
                                        // Recheck cancellation/deadline/takeover after a valid reply
                                        // completes so cancellation or takeover arriving while a
                                        // validation reply was pending never advances into mutating
                                        // dispatch (`P1 #5`).
                                        deadline.check().map_err(ClassifiedCallError::Transport)?;
                                    }
                                    Ok(val)
                                }
                            };
                        }
                        Err(err) => {
                            self.closed = true;
                            return Err(ClassifiedCallError::Transport(err));
                        }
                    }
                }
            }
        }
    }

    /// Dispatch a mutating CDP command using **transport acceptance** (successful
    /// pump enqueue on `Pumped`, or first positive-byte OS write `Ok(n > 0)` on
    /// `Direct`) as the exact atomic dispatch boundary (`P1 #5`):
    /// - `precheck_nav` takes `&Navigation` (immutable) so `Navigation` is NEVER
    ///   mutated before acceptance.
    /// - `control.commit_dispatched_if_accepted` flips `in_flight_dispatched = true`
    ///   and `nav.watch(watch_frame)` runs ONLY AFTER transport acceptance succeeds.
    /// - Any proven zero-acceptance failure (`SendError`, `WouldBlock`/`Interrupted`
    ///   with cancellation/deadline before byte 0, `Ok(0)`, or first-write I/O error)
    ///   leaves `ControlCore`, `Navigation`, `self.id`, and caller `selection` untouched
    ///   and returns `DispatchCallError::BeforeSend`.
    /// - Any failure AFTER enqueue or partial transmission (`n > 0` bytes written)
    ///   returns `DispatchCallError::AfterSend` so callers fail closed as `OutcomeUnknown`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_mutating<F>(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        deadline: &Deadline<'_>,
        control: &ControlCore,
        expected_gen: u64,
        watch_frame: &str,
        precheck_nav: F,
    ) -> Result<Value, DispatchCallError>
    where
        F: Fn(&Navigation) -> Result<(), String>,
    {
        self.dispatch_mutating_for_state(
            session,
            method,
            params,
            deadline,
            control,
            super::BrowserControlState::AgentControlled,
            expected_gen,
            Some(watch_frame),
            precheck_nav,
        )
    }

    /// Dispatch a human-takeover mutating CDP command through the EXACT same atomic
    /// transport-acceptance boundary as automated mutations (`R7-P0-02`, `R7-P1-01`),
    /// enforcing `HumanControlled` + exact `expected_gen` + caller `deadline` right
    /// at enqueue/first-byte acceptance so expired or superseded takeover commands
    /// execute ZERO mutations and accepted commands with lost acks fail closed as
    /// `OutcomeUnknown`.
    pub(super) fn dispatch_human_mutating(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        deadline: &Deadline<'_>,
        control: &ControlCore,
        expected_gen: u64,
    ) -> Result<Value, DispatchCallError> {
        self.dispatch_mutating_for_state(
            session,
            method,
            params,
            deadline,
            control,
            super::BrowserControlState::HumanControlled,
            expected_gen,
            None,
            |_| Ok(()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_mutating_for_state<F>(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        deadline: &Deadline<'_>,
        control: &ControlCore,
        expected_state: super::BrowserControlState,
        expected_gen: u64,
        watch_frame: Option<&str>,
        precheck_nav: F,
    ) -> Result<Value, DispatchCallError>
    where
        F: Fn(&Navigation) -> Result<(), String>,
    {
        enum DirectFirstWriteError {
            WouldBlock,
            Interrupted,
            Fatal(String),
        }

        deadline.check().map_err(DispatchCallError::BeforeSend)?;
        if let Some(reason) = self.violation() {
            self.closed = true;
            return Err(DispatchCallError::BeforeSend(reason));
        }
        if self.closed {
            return Err(DispatchCallError::BeforeSend(CLOSED.into()));
        }
        if let Transport::Pumped(pumped) = &self.transport
            && pumped.closed.load(Ordering::Acquire)
        {
            self.closed = true;
            return Err(DispatchCallError::BeforeSend(
                pumped.guard.violation().unwrap_or_else(|| CLOSED.into()),
            ));
        }
        let next_id = self.id + 1;
        let mut value = json!({"id": next_id, "method": method, "params": params});
        if let Some(s) = session {
            value["sessionId"] = s.into();
        }
        let mut payload = serde_json::to_vec(&value)
            .map_err(|_| DispatchCallError::BeforeSend(INVALID.into()))?;
        if payload.len() > MAX_COMMAND {
            return Err(DispatchCallError::BeforeSend(
                "输入内容过长，请精简。".into(),
            ));
        }
        payload.push(0);

        match &mut self.transport {
            Transport::Direct(direct) => {
                let mut bytes = payload.as_slice();
                // Phase A: Zero bytes accepted by the pipe so far. Every rejection,
                // WouldBlock/Interrupted cancellation, or byte-0 I/O failure proves
                // zero bytes reached Chrome -> preserve ControlCore, Navigation,
                // self.id, between_frames, and caller selection (`BeforeSend`).
                loop {
                    let mut nav = self.navigation.lock().unwrap_or_else(|e| e.into_inner());
                    precheck_nav(&nav).map_err(DispatchCallError::BeforeSend)?;
                    match control.commit_dispatched_for_state_if_accepted(
                        expected_state,
                        expected_gen,
                        deadline,
                        || match direct.send.write(bytes) {
                            Ok(0) => Err(DirectFirstWriteError::Fatal(CLOSED.into())),
                            Ok(n) => Ok(n),
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                                Err(DirectFirstWriteError::WouldBlock)
                            }
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                                Err(DirectFirstWriteError::Interrupted)
                            }
                            Err(_) => Err(DirectFirstWriteError::Fatal(CLOSED.into())),
                        },
                    ) {
                        Ok(n) => {
                            // First positive byte accepted (`n > 0`): `in_flight_dispatched`
                            // is already latched `true` under `control.inner`. Arm
                            // `nav.watch` under the same `Navigation` lock before moving
                            // into fail-closed Phase B.
                            #[cfg(test)]
                            if expected_state == super::BrowserControlState::HumanControlled {
                                super::record_test_human_input_dispatch();
                            }
                            if let Some(frame) = watch_frame {
                                nav.watch(frame);
                            }
                            drop(nav);
                            self.id = next_id;
                            self.closed = true;
                            direct.between_frames = false;
                            bytes = &bytes[n..];
                            break;
                        }
                        Err(DispatchHandoffError::Blocked(reason)) => {
                            return Err(DispatchCallError::BeforeSend(reason));
                        }
                        Err(DispatchHandoffError::Transport(DirectFirstWriteError::WouldBlock)) => {
                            drop(nav);
                            deadline.pause().map_err(DispatchCallError::BeforeSend)?;
                        }
                        Err(DispatchHandoffError::Transport(
                            DirectFirstWriteError::Interrupted,
                        )) => {
                            drop(nav);
                            deadline.check().map_err(DispatchCallError::BeforeSend)?;
                        }
                        Err(DispatchHandoffError::Transport(DirectFirstWriteError::Fatal(
                            reason,
                        ))) => {
                            drop(nav);
                            self.closed = true;
                            return Err(DispatchCallError::BeforeSend(reason));
                        }
                    }
                }
                // Phase B: At least 1 byte has been written to Chrome. Any subsequent
                // cancellation, timeout, partial-write error, or reply failure MUST
                // fail closed as `AfterSend` (`OutcomeUnknown`).
                let id = self.id;
                while !bytes.is_empty() {
                    deadline.check().map_err(DispatchCallError::AfterSend)?;
                    match direct.send.write(bytes) {
                        Ok(0) => return Err(DispatchCallError::AfterSend(CLOSED.into())),
                        Ok(n) => bytes = &bytes[n..],
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            deadline.pause().map_err(DispatchCallError::AfterSend)?;
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => return Err(DispatchCallError::AfterSend(CLOSED.into())),
                    }
                }
                direct.between_frames = true;
                let response = direct_reply(direct, &self.navigation, id, session, deadline)
                    .map_err(DispatchCallError::AfterSend)?;
                self.closed = false;
                if response.get("error").is_some() {
                    return Err(DispatchCallError::AfterSend(
                        "浏览器未能完成该操作，请核对窗口并重新读取。".into(),
                    ));
                }
                response
                    .get("result")
                    .filter(|r| r.is_object())
                    .cloned()
                    .ok_or_else(|| DispatchCallError::AfterSend(INVALID.into()))
            }
            Transport::Pumped(pumped) => {
                let (reply_tx, reply_rx) = mpsc::channel();
                // Atomically check read-only `Navigation` readiness, validate `ControlCore`
                // (`AgentControlled` + generation + !cancel + !expired), enqueue to the
                // unbounded non-blocking pump channel, and flip `in_flight_dispatched = true`
                // + `nav.watch(watch_frame)` ONLY if `cmd_tx.send` returns `Ok(())`.
                {
                    let mut nav = self.navigation.lock().unwrap_or_else(|e| e.into_inner());
                    precheck_nav(&nav).map_err(DispatchCallError::BeforeSend)?;
                    let cmd = PumpCmd::Request {
                        id: next_id,
                        session: session.map(str::to_owned),
                        payload,
                        reply: reply_tx,
                    };
                    match control.commit_dispatched_for_state_if_accepted(
                        expected_state,
                        expected_gen,
                        deadline,
                        || pumped.cmd_tx.send(cmd),
                    ) {
                        Ok(()) => {
                            #[cfg(test)]
                            if expected_state == super::BrowserControlState::HumanControlled {
                                super::record_test_human_input_dispatch();
                            }
                            if let Some(frame) = watch_frame {
                                nav.watch(frame);
                            }
                        }
                        Err(DispatchHandoffError::Blocked(reason)) => {
                            return Err(DispatchCallError::BeforeSend(reason));
                        }
                        Err(DispatchHandoffError::Transport(_send_err)) => {
                            drop(nav);
                            self.closed = true;
                            return Err(DispatchCallError::BeforeSend(
                                pumped.guard.violation().unwrap_or_else(|| CLOSED.into()),
                            ));
                        }
                    }
                }
                self.id = next_id;
                let response = loop {
                    if let Some(reason) = pumped.guard.violation() {
                        self.closed = true;
                        return Err(DispatchCallError::AfterSend(reason));
                    }
                    deadline.check().map_err(DispatchCallError::AfterSend)?;
                    match reply_rx.recv_timeout(Duration::from_millis(10)) {
                        Ok(Ok(frame)) => break frame,
                        Ok(Err(err)) => {
                            self.closed = true;
                            return Err(DispatchCallError::AfterSend(err));
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            self.closed = true;
                            return Err(DispatchCallError::AfterSend(
                                pumped.guard.violation().unwrap_or_else(|| CLOSED.into()),
                            ));
                        }
                    }
                };
                if response.get("error").is_some() {
                    return Err(DispatchCallError::AfterSend(
                        "浏览器未能完成该操作，请核对窗口并重新读取。".into(),
                    ));
                }
                response
                    .get("result")
                    .filter(|r| r.is_object())
                    .cloned()
                    .ok_or_else(|| DispatchCallError::AfterSend(INVALID.into()))
            }
        }
    }

    #[cfg(test)]
    pub(super) fn inject_event_for_test(&mut self, frame: Value) -> Result<(), String> {
        match &self.transport {
            Transport::Pumped(p) => p
                .cmd_tx
                .send(PumpCmd::InjectEvent(frame))
                .map_err(|_| CLOSED.into()),
            Transport::Direct(_) => Err("direct pipe does not have background pump".into()),
        }
    }

    /// Step 1 of literal §3.7 deterministic teardown (`docs/ROADMAP.md:179`):
    /// initiate Chrome closure, sever the supervisor control channel, and confirm
    /// Chrome process + supervisor worker exit FIRST (`P1-01`, `P1-02`).
    pub(super) fn request_shutdown_and_wait_chrome(
        &mut self,
    ) -> (bool, bool, Option<PendingWorkerHandle>, Option<String>) {
        self.closed = true;
        match &mut self.transport {
            Transport::Direct(d) => {
                if d.between_frames {
                    let _ = d
                        .send
                        .write_all(b"{\"id\":0,\"method\":\"Browser.close\"}\0");
                }
                initiate_send_pipe_close(&mut d.send);
            }
            Transport::Pumped(p) => {
                let _ = p.cmd_tx.send(PumpCmd::Shutdown);
            }
        }
        self.guard.wait_process_exited()
    }

    /// Step 3 of literal §3.7 teardown (executed AFTER Chrome exit AND filtering
    /// proxy shutdown): join the CDP pump thread and Windows pipe writer thread
    /// to confirm complete CDP channel closure (`P1-02`).
    pub(super) fn join_cdp_transport(&mut self) -> bool {
        match &mut self.transport {
            Transport::Direct(d) => close_send_pipe(&mut d.send),
            Transport::Pumped(p) => {
                let pump_joined = match p.handle.take() {
                    Some(h) => h.join().is_ok(),
                    None => true,
                };
                pump_joined && p.writer_closed.load(Ordering::Acquire)
            }
        }
    }

    /// Step 4 (FINAL) of literal §3.7 teardown: parent-side fallible verification
    /// that the ephemeral profile directory no longer exists (`P1-01`, `P1-02`).
    pub(super) fn verify_profile_absent(&self) -> (bool, Option<String>) {
        self.guard.verify_profile_absent()
    }

    pub(super) fn profile_path(&self) -> PathBuf {
        self.guard.profile.clone()
    }

    pub(super) fn profile_identity(&self) -> Option<ProfileIdentity> {
        self.guard.profile_identity
    }

    #[cfg(test)]
    pub(super) fn profile(&self) -> &std::path::Path {
        &self.guard.profile
    }

    pub(super) fn pid(&self) -> u32 {
        self.guard.pid
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        match &mut self.transport {
            Transport::Direct(d) => {
                if d.between_frames {
                    let _ = d
                        .send
                        .write_all(b"{\"id\":0,\"method\":\"Browser.close\"}\0");
                }
                initiate_send_pipe_close(&mut d.send);
            }
            Transport::Pumped(p) => {
                let _ = p.cmd_tx.send(PumpCmd::Shutdown);
            }
        }
        self.guard.signal_shutdown();
        match &mut self.transport {
            Transport::Direct(d) => {
                let _ = close_send_pipe(&mut d.send);
            }
            Transport::Pumped(p) => {
                if let Some(h) = p.handle.take() {
                    let _ = h.join();
                }
            }
        }
    }
}

fn direct_reply(
    direct: &mut DirectTransport,
    navigation: &Arc<Mutex<Navigation>>,
    expected_id: u64,
    session: Option<&str>,
    deadline: &Deadline<'_>,
) -> Result<Value, String> {
    let mut buf = [0u8; 16384];
    let mut scanned = 0;
    loop {
        deadline.check()?;
        if let Some(size) = direct.pending[scanned..].iter().position(|c| *c == 0) {
            let end = scanned + size;
            if end > MAX_REPLY {
                return Err(INVALID.into());
            }
            let frame: Value =
                serde_json::from_slice(&direct.pending[..end]).map_err(|_| INVALID)?;
            direct.pending.drain(..=end);
            scanned = 0;
            if let Some(id) = frame.get("id") {
                if id.as_u64() != Some(expected_id) || frame["sessionId"].as_str() != session {
                    return Err(INVALID.into());
                }
                return Ok(frame);
            }
            if frame["sessionId"].as_str() == session {
                navigation
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .observe(&frame);
            }
            match frame["method"].as_str() {
                Some(
                    "Target.detachedFromTarget" | "Inspector.detached" | "Inspector.targetCrashed",
                ) => return Err(CLOSED.into()),
                Some(_) => continue,
                None => return Err(INVALID.into()),
            }
        }
        scanned = direct.pending.len();
        if scanned > MAX_REPLY {
            return Err(INVALID.into());
        }
        match direct.receive.read(&mut buf) {
            Ok(0) => return Err(CLOSED.into()),
            Ok(n) => direct.pending.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => deadline.pause()?,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(CLOSED.into()),
        }
    }
}

#[cfg(windows)]
type ControlChannelHandle = Arc<Mutex<Option<std::fs::File>>>;
#[cfg(unix)]
type ControlChannelHandle = Arc<Mutex<Option<UnixStream>>>;

fn write_all_nonblocking(send: &mut SendPipe, mut bytes: &[u8]) -> Result<(), ()> {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !bytes.is_empty() {
        if std::time::Instant::now() >= deadline {
            return Err(());
        }
        match send.write(bytes) {
            Ok(0) => return Err(()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(()),
        }
    }
    Ok(())
}

const INTERNAL_OP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum InternalOp {
    FetchDecision,
    ClosePopup {
        target_id: String,
    },
    ChildEnable {
        child_session: String,
        is_fetch: bool,
    },
    ChildResume,
}

#[derive(Clone, Debug)]
struct PendingInternalOp {
    op: InternalOp,
    expected_session: Option<String>,
    sent_at: Instant,
}

#[derive(Clone, Debug)]
struct TrackedRequest {
    url: String,
    started_at: Instant,
    proxy_token: Option<String>,
}

#[derive(Clone, Debug)]
struct TrackedWs {
    url: String,
    created_at: Instant,
}

#[derive(Clone, Copy, Debug, Default)]
struct ChildSetupState {
    network_ok: bool,
    fetch_ok: bool,
    waiting_for_debugger: bool,
}

#[derive(Default)]
pub(super) struct PumpProtocolState {
    next_internal_id: u64,
    next_proxy_token: u64,
    internal_ops: HashMap<u64, PendingInternalOp>,
    child_setups: HashMap<String, ChildSetupState>,
    closed_popups: HashSet<String>,
    in_flight_requests: HashMap<(Option<String>, String), TrackedRequest>,
    pending_fetch_tokens: HashMap<(Option<String>, String), (String, Instant)>,
    locally_blocked_requests: HashMap<(Option<String>, String), Instant>,
    ws_urls: HashMap<(Option<String>, String), TrackedWs>,
}

impl PumpProtocolState {
    pub(super) fn new() -> Self {
        Self {
            next_internal_id: 1_000_000_000,
            ..Self::default()
        }
    }

    fn queue_internal(
        &mut self,
        op: InternalOp,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<(u64, Vec<u8>), String> {
        let id = self.next_internal_id;
        self.next_internal_id = self.next_internal_id.saturating_add(1);
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = s.into();
        }
        let mut payload = serde_json::to_vec(&msg).map_err(|_| INVALID.to_owned())?;
        payload.push(0);
        self.internal_ops.insert(
            id,
            PendingInternalOp {
                op,
                expected_session: session.map(str::to_owned),
                sent_at: Instant::now(),
            },
        );
        Ok((id, payload))
    }

    /// Enforce a confirmation deadline on all mandatory internal CDP commands (`P1 #6`).
    pub(super) fn check_overdue_internal_ops(&self, timeout: Duration) -> Result<(), String> {
        let now = Instant::now();
        for pending in self.internal_ops.values() {
            if now.saturating_duration_since(pending.sent_at) > timeout {
                return Err("隔离浏览器强制 CDP 控制指令确认超时，立即终止浏览器".into());
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn age_internal_ops_for_test(&mut self, age: Duration) {
        let older = Instant::now().checked_sub(age).unwrap_or_else(Instant::now);
        for pending in self.internal_ops.values_mut() {
            pending.sent_at = older;
        }
    }

    /// Handle the CDP response to an internal security/isolation command (`P1 #6`).
    /// Enforces confirmation deadline BEFORE removing/accepting any reply,
    /// validates expected `sessionId`, requires explicit `result` object (and
    /// `result.success == true` for `ClosePopup`), never increments on errors,
    /// and gates `Runtime.runIfWaitingForDebugger` on confirmed `Network.enable`
    /// + `Fetch.enable`.
    pub(super) fn handle_internal_reply(
        &mut self,
        id: u64,
        frame: &Value,
        guard: &Arc<IsolatedCdpGuard>,
    ) -> Result<(bool, Vec<Vec<u8>>), String> {
        // Enforce deadline BEFORE accepting/removing any pending internal op so
        // an overdue reply can NEVER be silently accepted (`P1 #6`).
        self.check_overdue_internal_ops(INTERNAL_OP_TIMEOUT)?;
        let Some(pending) = self.internal_ops.remove(&id) else {
            return Ok((false, Vec::new()));
        };
        if frame["sessionId"].as_str() != pending.expected_session.as_deref() {
            return Err(format!(
                "隔离浏览器内部 CDP 响应 sessionId 不匹配 (expected={:?}, got={:?})，立即终止浏览器",
                pending.expected_session.as_deref(),
                frame["sessionId"].as_str()
            ));
        }
        let err_msg = frame
            .get("error")
            .map(|e| e["message"].as_str().unwrap_or("unknown CDP error"));
        let has_result_obj = frame.get("result").is_some_and(Value::is_object);
        let benign_gone = err_msg.is_some_and(|m| {
            let l = m.to_ascii_lowercase();
            l.contains("target closed")
                || l.contains("no target with given id")
                || l.contains("session with given id not found")
                || l.contains("invalid interceptionid")
                || l.contains("cannot find context")
        });

        let mut follow_ups = Vec::new();
        match pending.op {
            InternalOp::ClosePopup { target_id } => {
                if let Some(msg) = err_msg {
                    if !benign_gone {
                        return Err(format!(
                            "强制关闭未授权弹窗目标 ({target_id}) 失败 ({msg})，立即终止浏览器"
                        ));
                    }
                    // Target already disappeared; do NOT count as our confirmed close (`P1 #6`).
                } else if has_result_obj && frame["result"]["success"].as_bool() == Some(true) {
                    guard.popups_blocked.fetch_add(1, Ordering::Relaxed);
                } else {
                    return Err(format!(
                        "强制关闭未授权弹窗目标 ({target_id}) 未返回 success=true，立即终止浏览器"
                    ));
                }
            }
            InternalOp::ChildEnable {
                child_session,
                is_fetch,
            } => {
                if let Some(msg) = err_msg {
                    self.child_setups.remove(&child_session);
                    if !benign_gone {
                        return Err(format!(
                            "子目标 ({child_session}) 强制隔离拦截启用失败 ({msg})，立即终止浏览器"
                        ));
                    }
                } else if !has_result_obj {
                    self.child_setups.remove(&child_session);
                    return Err(format!(
                        "子目标 ({child_session}) 隔离启用响应缺少 result 对象，立即终止浏览器"
                    ));
                } else if let Some(state) = self.child_setups.get_mut(&child_session) {
                    if is_fetch {
                        state.fetch_ok = true;
                    } else {
                        state.network_ok = true;
                    }
                    if state.network_ok && state.fetch_ok {
                        let waiting = state.waiting_for_debugger;
                        self.child_setups.remove(&child_session);
                        if waiting {
                            let (_, payload) = self.queue_internal(
                                InternalOp::ChildResume,
                                Some(&child_session),
                                "Runtime.runIfWaitingForDebugger",
                                json!({}),
                            )?;
                            follow_ups.push(payload);
                        }
                    }
                }
            }
            InternalOp::FetchDecision | InternalOp::ChildResume => {
                if let Some(msg) = err_msg {
                    if !benign_gone {
                        return Err(format!(
                            "隔离浏览器关键 CDP 控制指令失败 ({msg})，立即终止浏览器"
                        ));
                    }
                } else if !has_result_obj {
                    return Err(
                        "隔离浏览器关键 CDP 控制指令响应缺少 result 对象，立即终止浏览器".into(),
                    );
                }
            }
        }
        Ok((true, follow_ups))
    }

    /// Process an inbound CDP event frame, returning any outbound internal CDP
    /// command payloads to send or `Err(reason)` to fail closed and kill Chrome.
    pub(super) fn handle_event(
        &mut self,
        frame: &Value,
        navigation: &Arc<Mutex<Navigation>>,
        guard: &Arc<IsolatedCdpGuard>,
    ) -> Result<Vec<Vec<u8>>, String> {
        let Some(method) = frame["method"].as_str() else {
            return Err(INVALID.into());
        };
        let event_session = frame["sessionId"].as_str();
        let session_key = event_session.map(str::to_owned);
        let primary_session = guard
            .primary_session_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let primary_target = guard
            .primary_target_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        if primary_session.is_some() && event_session == primary_session.as_deref() {
            navigation
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .observe(frame);
        }

        let mut outbound = Vec::new();
        let params = &frame["params"];
        match method {
            // Layer 2: Request-level CDP Fetch interception (`urlPattern: "*"`, `requestStage: "Request"`).
            "Fetch.requestPaused" => {
                if let Some(req_id) = params["requestId"].as_str() {
                    let raw_url = params["request"]["url"].as_str().unwrap_or("");
                    let is_document = params["resourceType"].as_str() == Some("Document");
                    let (cmd_method, cmd_params) = match guard
                        .policy
                        .check_cdp_request_url(raw_url, is_document)
                    {
                        Ok(()) => {
                            let is_plain_http =
                                raw_url.len() >= 7 && raw_url[..7].eq_ignore_ascii_case("http://");
                            if is_plain_http && let Some(net_id) = params["networkId"].as_str() {
                                // Attach a unique per-request correlation header for
                                // plain-HTTP requests (stripped by our FilteringProxy
                                // before upstream forwarding) so attestation and
                                // `loadingFailed` cancellation are strictly 1-to-1 with
                                // zero URL/time-window ambiguity (`P1 #7`).
                                self.next_proxy_token = self.next_proxy_token.saturating_add(1);
                                let token = format!("cmsp-{}", self.next_proxy_token);
                                let net_key = (session_key.clone(), net_id.to_owned());
                                if let Some(tracked) = self.in_flight_requests.get_mut(&net_key) {
                                    tracked.proxy_token = Some(token.clone());
                                } else {
                                    // Never mass-clear outstanding pending Fetch tokens:
                                    // prune expired (>30s) entries first, and fail closed
                                    // if >=512 live un-correlated tokens are simultaneously
                                    // outstanding (`P1 #7`).
                                    if self.pending_fetch_tokens.len() >= 512 {
                                        self.pending_fetch_tokens.retain(|_, (_, ts)| {
                                            ts.elapsed() <= Duration::from_secs(30)
                                        });
                                        if self.pending_fetch_tokens.len() >= 512 {
                                            return Err(
                                                "未关联 Fetch 请求令牌表已满，触发安全中止".into(),
                                            );
                                        }
                                    }
                                    self.pending_fetch_tokens
                                        .insert(net_key, (token.clone(), Instant::now()));
                                }
                                let mut hdrs = Vec::new();
                                if let Some(obj) = params["request"]["headers"].as_object() {
                                    for (k, v) in obj {
                                        if !k.starts_with(':')
                                            && !k.eq_ignore_ascii_case("x-cmspark-proxy-req")
                                            && let Some(val) = v.as_str()
                                        {
                                            hdrs.push(json!({"name": k, "value": val}));
                                        }
                                    }
                                }
                                hdrs.push(json!({
                                    "name": "X-CMspark-Proxy-Req",
                                    "value": token
                                }));
                                (
                                    "Fetch.continueRequest",
                                    json!({"requestId": req_id, "headers": hdrs}),
                                )
                            } else {
                                ("Fetch.continueRequest", json!({"requestId": req_id}))
                            }
                        }
                        Err(_) => {
                            guard.fetch_denied.fetch_add(1, Ordering::Relaxed);
                            if let Some(net_id) = params["networkId"].as_str() {
                                if self.locally_blocked_requests.len() >= 512 {
                                    self.locally_blocked_requests
                                        .retain(|_, ts| ts.elapsed() <= Duration::from_secs(30));
                                    if self.locally_blocked_requests.len() >= 512 {
                                        return Err("本地拦截请求跟踪表已满，触发安全中止".into());
                                    }
                                }
                                self.locally_blocked_requests.insert(
                                    (session_key.clone(), net_id.to_owned()),
                                    Instant::now(),
                                );
                            }
                            (
                                "Fetch.failRequest",
                                json!({"requestId": req_id, "errorReason": "BlockedByClient"}),
                            )
                        }
                    };
                    let (_, payload) = self.queue_internal(
                        InternalOp::FetchDecision,
                        event_session,
                        cmd_method,
                        cmd_params,
                    )?;
                    outbound.push(payload);
                }
            }
            // 1:1:1:1:1 Popup Blocker: send `Target.closeTarget` and count ONLY after
            // Chrome confirms `result.success == true` (`P1 #6`).
            "Target.targetCreated" => {
                let ctx = params["targetInfo"]["browserContextId"].as_str();
                let url = params["targetInfo"]["url"].as_str().unwrap_or("");
                let primary_ctx = guard
                    .primary_context_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let external_component_ext = primary_ctx.is_some()
                    && ctx.is_some()
                    && ctx != primary_ctx.as_deref()
                    && url.starts_with("chrome-extension://");
                if let (Some(primary), Some(tid), Some(kind)) = (
                    primary_target.as_deref(),
                    params["targetInfo"]["targetId"].as_str(),
                    params["targetInfo"]["type"].as_str(),
                ) && tid != primary
                    && (kind == "page"
                        || (!external_component_ext
                            && matches!(kind, "background_page" | "webview")))
                    && self.closed_popups.insert(tid.to_owned())
                {
                    let (_, payload) = self.queue_internal(
                        InternalOp::ClosePopup {
                            target_id: tid.to_owned(),
                        },
                        None,
                        "Target.closeTarget",
                        json!({"targetId": tid}),
                    )?;
                    outbound.push(payload);
                }
            }
            "Target.attachedToTarget" => {
                let child_session = params["sessionId"].as_str();
                let tid = params["targetInfo"]["targetId"].as_str();
                let kind = params["targetInfo"]["type"].as_str();
                let ctx = params["targetInfo"]["browserContextId"].as_str();
                let url = params["targetInfo"]["url"].as_str().unwrap_or("");
                let waiting = params["waitingForDebugger"].as_bool().unwrap_or(false);
                let primary_ctx = guard
                    .primary_context_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                // Fail-closed context scoping (`P1 #6`): missing `browserContextId`
                // is ALWAYS treated as in-scope for mandatory interception; ONLY a
                // confirmed `chrome-extension://` target in a DIFFERENT explicit
                // context is exempted from isolated-context interception.
                let external_component_ext = primary_ctx.is_some()
                    && ctx.is_some()
                    && ctx != primary_ctx.as_deref()
                    && url.starts_with("chrome-extension://");
                if let (Some(primary), Some(tid), Some(kind)) =
                    (primary_target.as_deref(), tid, kind)
                {
                    if tid != primary
                        && (kind == "page"
                            || (!external_component_ext
                                && matches!(kind, "background_page" | "webview")))
                    {
                        if self.closed_popups.insert(tid.to_owned()) {
                            let (_, payload) = self.queue_internal(
                                InternalOp::ClosePopup {
                                    target_id: tid.to_owned(),
                                },
                                None,
                                "Target.closeTarget",
                                json!({"targetId": tid}),
                            )?;
                            outbound.push(payload);
                        }
                    } else if !external_component_ext
                        && matches!(
                            kind,
                            "iframe" | "worker" | "shared_worker" | "service_worker"
                        )
                        && let Some(cs) = child_session
                    {
                        // Gate `Runtime.runIfWaitingForDebugger` on CONFIRMED
                        // completion of BOTH `Network.enable` and `Fetch.enable`!
                        self.child_setups.insert(
                            cs.to_owned(),
                            ChildSetupState {
                                network_ok: false,
                                fetch_ok: false,
                                waiting_for_debugger: waiting,
                            },
                        );
                        let (_, p1) = self.queue_internal(
                            InternalOp::ChildEnable {
                                child_session: cs.to_owned(),
                                is_fetch: false,
                            },
                            Some(cs),
                            "Network.enable",
                            json!({}),
                        )?;
                        let (_, p2) = self.queue_internal(
                            InternalOp::ChildEnable {
                                child_session: cs.to_owned(),
                                is_fetch: true,
                            },
                            Some(cs),
                            "Fetch.enable",
                            json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]}),
                        )?;
                        outbound.push(p1);
                        outbound.push(p2);
                    } else if waiting
                        && external_component_ext
                        && let Some(cs) = child_session
                    {
                        let (_, payload) = self.queue_internal(
                            InternalOp::ChildResume,
                            Some(cs),
                            "Runtime.runIfWaitingForDebugger",
                            json!({}),
                        )?;
                        outbound.push(payload);
                    } else if waiting
                        && tid == primary
                        && let Some(cs) = child_session
                    {
                        let (_, payload) = self.queue_internal(
                            InternalOp::ChildResume,
                            Some(cs),
                            "Runtime.runIfWaitingForDebugger",
                            json!({}),
                        )?;
                        outbound.push(payload);
                    } else if waiting {
                        // Never unconditionally resume an unrecognized/unmonitored waiting target!
                        return Err(format!(
                            "检测到未受控等待目标 (type={kind}, id={tid})，拒绝放行并终止浏览器"
                        ));
                    }
                }
            }
            // Layer 3: Strict Session + RequestId + URL + Timestamp Proxy Attestation (`P1 #7`).
            "Network.requestWillBeSent" => {
                let req_id = params["requestId"].as_str();
                if params.get("redirectResponse").is_some_and(Value::is_object) {
                    let tracked = req_id.and_then(|id| {
                        self.in_flight_requests
                            .get(&(session_key.clone(), id.to_owned()))
                    });
                    attest_response_object(&params["redirectResponse"], tracked, guard)?;
                }
                if let (Some(id), Some(url)) = (req_id, params["request"]["url"].as_str()) {
                    if self.in_flight_requests.len() >= 2048 {
                        return Err("未结算网络请求跟踪表已满，触发安全中止".into());
                    }
                    let key = (session_key, id.to_owned());
                    let proxy_token = self.pending_fetch_tokens.remove(&key).map(|(tok, _)| tok);
                    self.in_flight_requests.insert(
                        key,
                        TrackedRequest {
                            url: url.to_owned(),
                            started_at: Instant::now(),
                            proxy_token,
                        },
                    );
                }
            }
            "Network.responseReceived" => {
                let tracked = params["requestId"].as_str().and_then(|id| {
                    self.in_flight_requests
                        .remove(&(session_key, id.to_owned()))
                });
                let resp = &params["response"];
                attest_response_object(resp, tracked.as_ref(), guard)?;
            }
            "Network.loadingFailed" => {
                if let Some(id) = params["requestId"].as_str() {
                    let key = (session_key, id.to_owned());
                    let locally_blocked = self.locally_blocked_requests.remove(&key).is_some();
                    let pending_tok = self.pending_fetch_tokens.remove(&key).map(|(tok, _)| tok);
                    if let Some(tracked) = self.in_flight_requests.remove(&key)
                        && !locally_blocked
                    {
                        if let Some(tok) = tracked.proxy_token.or(pending_tok) {
                            guard.ledger.revoke_failed_http_token(&tok);
                        } else {
                            guard
                                .ledger
                                .revoke_failed_http_url(&tracked.url, tracked.started_at);
                        }
                    } else if let Some(tok) = pending_tok
                        && !locally_blocked
                    {
                        guard.ledger.revoke_failed_http_token(&tok);
                    }
                }
            }
            "Network.webSocketCreated" => {
                if let (Some(req_id), Some(url)) =
                    (params["requestId"].as_str(), params["url"].as_str())
                {
                    let http_equiv = url
                        .replacen("wss://", "https://", 1)
                        .replacen("ws://", "http://", 1);
                    guard.policy.check_cdp_request_url(&http_equiv, false)?;
                    if self.ws_urls.len() >= 256 {
                        self.ws_urls
                            .retain(|_, ws| ws.created_at.elapsed() <= Duration::from_secs(30));
                        if self.ws_urls.len() >= 256 {
                            return Err("未结算 WebSocket 跟踪表已满，触发安全中止".into());
                        }
                    }
                    self.ws_urls.insert(
                        (session_key, req_id.to_owned()),
                        TrackedWs {
                            url: url.to_owned(),
                            created_at: Instant::now(),
                        },
                    );
                }
            }
            "Network.webSocketHandshakeResponseReceived" => {
                let Some(req_id) = params["requestId"].as_str() else {
                    return Err("WebSocket 握手响应缺少 requestId，触发代理途经核验失败".into());
                };
                let Some(ws) = self.ws_urls.remove(&(session_key, req_id.to_owned())) else {
                    return Err(
                        "检测到未登记或跨会话的 WebSocket 握手响应，触发代理途经核验失败".into(),
                    );
                };
                guard.ledger.attest_websocket_url(&ws.url, ws.created_at)?;
            }
            "Target.detachedFromTarget" => {
                if params["sessionId"].as_str() == primary_session.as_deref()
                    || primary_session.is_none()
                {
                    return Err(CLOSED.into());
                }
            }
            "Inspector.detached" | "Inspector.targetCrashed"
                if event_session == primary_session.as_deref() || primary_session.is_none() =>
            {
                return Err(CLOSED.into());
            }
            _ => {}
        }
        Ok(outbound)
    }
}

fn send_outbound_batch(send: &mut SendPipe, payloads: Vec<Vec<u8>>) -> Result<(), String> {
    for payload in payloads {
        if write_all_nonblocking(send, &payload).is_err() {
            return Err(CLOSED.into());
        }
    }
    Ok(())
}

fn sever_control_channel(killer: &ControlChannelHandle) {
    #[cfg(windows)]
    {
        drop(killer.lock().unwrap_or_else(|e| e.into_inner()).take());
    }
    #[cfg(unix)]
    {
        if let Some(ch) = killer.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = ch.shutdown(std::net::Shutdown::Both);
        }
    }
}

struct ActiveCaller {
    id: u64,
    session: Option<String>,
    reply: mpsc::Sender<Result<Value, String>>,
}

/// Dedicated background CDP I/O loop for isolated headless sessions.
/// Continuously processes `Fetch.requestPaused`, `Target.targetCreated`,
/// `Target.attachedToTarget`, and `Network.responseReceived` (Continuous Proxy
/// Attestation) even while the caller is idle, paused, or in human takeover.
#[allow(clippy::too_many_arguments)]
fn run_cdp_pump(
    mut send: SendPipe,
    mut receive: Receive,
    cmd_rx: mpsc::Receiver<PumpCmd>,
    navigation: Arc<Mutex<Navigation>>,
    guard: Arc<IsolatedCdpGuard>,
    receipt_nav_slots: ReceiptNavSlots,
    closed: Arc<AtomicBool>,
    writer_closed: Arc<AtomicBool>,
    killer: ControlChannelHandle,
) {
    run_cdp_pump_inner(
        &mut send,
        &mut receive,
        &cmd_rx,
        &navigation,
        &guard,
        &receipt_nav_slots,
        &closed,
        &killer,
    );
    closed.store(true, Ordering::Release);
    let ok = close_send_pipe(&mut send);
    writer_closed.store(ok, Ordering::Release);
}

#[allow(clippy::too_many_arguments)]
fn run_cdp_pump_inner(
    send: &mut SendPipe,
    receive: &mut Receive,
    cmd_rx: &mpsc::Receiver<PumpCmd>,
    navigation: &Arc<Mutex<Navigation>>,
    guard: &Arc<IsolatedCdpGuard>,
    receipt_nav_slots: &ReceiptNavSlots,
    closed: &Arc<AtomicBool>,
    killer: &ControlChannelHandle,
) {
    let mut pending: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16384];
    let mut pending_callers: HashMap<u64, ActiveCaller> = HashMap::new();
    let mut proto = PumpProtocolState::new();

    let drain_callers = |callers: &mut HashMap<u64, ActiveCaller>, msg: &str| {
        for (_, caller) in callers.drain() {
            let _ = caller.reply.send(Err(msg.to_owned()));
        }
    };

    let fail_and_kill = |reason: String,
                         send: &mut SendPipe,
                         callers: &mut HashMap<u64, ActiveCaller>,
                         guard: &Arc<IsolatedCdpGuard>,
                         closed: &Arc<AtomicBool>,
                         killer: &ControlChannelHandle| {
        {
            let mut slot = guard.violation.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                *slot = Some(reason.clone());
            }
        }
        guard.killed.store(true, Ordering::Release);
        closed.store(true, Ordering::Release);
        let _ = write_all_nonblocking(send, b"{\"id\":0,\"method\":\"Browser.close\"}\0");
        sever_control_channel(killer);
        drain_callers(callers, &reason);
    };

    loop {
        let mut did_work = false;
        // 1. Drain outbound commands from the owning `Browser`.
        while let Ok(cmd) = cmd_rx.try_recv() {
            did_work = true;
            match cmd {
                PumpCmd::Shutdown => {
                    closed.store(true, Ordering::Release);
                    let _ =
                        write_all_nonblocking(send, b"{\"id\":0,\"method\":\"Browser.close\"}\0");
                    drain_callers(&mut pending_callers, CLOSED);
                    return;
                }
                PumpCmd::Request {
                    id,
                    session,
                    payload,
                    reply,
                } => {
                    if let Some(reason) = guard.violation() {
                        let _ = reply.send(Err(reason));
                        return;
                    }
                    if pending_callers.len() >= MAX_PENDING_CALLERS {
                        fail_and_kill(
                            INVALID.into(),
                            send,
                            &mut pending_callers,
                            guard,
                            closed,
                            killer,
                        );
                        return;
                    }
                    if write_all_nonblocking(send, &payload).is_err() {
                        closed.store(true, Ordering::Release);
                        let _ = reply.send(Err(CLOSED.into()));
                        drain_callers(&mut pending_callers, CLOSED);
                        return;
                    }
                    pending_callers.insert(id, ActiveCaller { id, session, reply });
                }
                #[cfg(test)]
                PumpCmd::InjectEvent(frame) => {
                    match proto
                        .handle_event(&frame, navigation, guard)
                        .and_then(|batch| send_outbound_batch(send, batch))
                    {
                        Ok(()) => {}
                        Err(reason) => {
                            fail_and_kill(
                                reason,
                                send,
                                &mut pending_callers,
                                guard,
                                closed,
                                killer,
                            );
                            return;
                        }
                    }
                }
            }
        }

        // 2. Read available bytes from Chrome CDP stdout pipe.
        loop {
            match receive.read(&mut buf) {
                Ok(0) => {
                    closed.store(true, Ordering::Release);
                    let msg = guard.violation().unwrap_or_else(|| CLOSED.into());
                    drain_callers(&mut pending_callers, &msg);
                    return;
                }
                Ok(n) => {
                    did_work = true;
                    pending.extend_from_slice(&buf[..n]);
                    if pending.len() > MAX_REPLY * 2 {
                        fail_and_kill(
                            INVALID.into(),
                            send,
                            &mut pending_callers,
                            guard,
                            closed,
                            killer,
                        );
                        return;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    closed.store(true, Ordering::Release);
                    let msg = guard.violation().unwrap_or_else(|| CLOSED.into());
                    drain_callers(&mut pending_callers, &msg);
                    return;
                }
            }
        }

        // 3. Process all complete `\0`-delimited CDP frames (enforcing internal
        // confirmation deadlines BEFORE accepting any incoming frame — `P1 #6`).
        while let Some(end) = pending.iter().position(|c| *c == 0) {
            if let Err(reason) = proto.check_overdue_internal_ops(INTERNAL_OP_TIMEOUT) {
                fail_and_kill(reason, send, &mut pending_callers, guard, closed, killer);
                return;
            }
            did_work = true;
            if end > MAX_REPLY {
                fail_and_kill(
                    INVALID.into(),
                    send,
                    &mut pending_callers,
                    guard,
                    closed,
                    killer,
                );
                return;
            }
            let frame_res: Result<Value, _> = serde_json::from_slice(&pending[..end]);
            pending.drain(..=end);
            let Ok(frame) = frame_res else {
                fail_and_kill(
                    INVALID.into(),
                    send,
                    &mut pending_callers,
                    guard,
                    closed,
                    killer,
                );
                return;
            };

            if let Some(id_val) = frame.get("id") {
                let Some(id) = id_val.as_u64() else {
                    fail_and_kill(
                        INVALID.into(),
                        send,
                        &mut pending_callers,
                        guard,
                        closed,
                        killer,
                    );
                    return;
                };
                match proto.handle_internal_reply(id, &frame, guard) {
                    Ok((true, follow_ups)) => {
                        if let Err(reason) = send_outbound_batch(send, follow_ups) {
                            fail_and_kill(
                                reason,
                                send,
                                &mut pending_callers,
                                guard,
                                closed,
                                killer,
                            );
                            return;
                        }
                        continue;
                    }
                    Ok((false, _)) => {}
                    Err(reason) => {
                        fail_and_kill(reason, send, &mut pending_callers, guard, closed, killer);
                        return;
                    }
                }
                if let Some(caller) = pending_callers.remove(&id) {
                    if caller.id == id && frame["sessionId"].as_str() == caller.session.as_deref() {
                        // Snapshot navigation identity RIGHT AT REPLY RECEIPT before reading
                        // any subsequent CDP event from Chrome (`R23-P1-03`)!
                        if let Some(slot) = receipt_nav_slots
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id)
                        {
                            let snap = navigation
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .receipt_snapshot();
                            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(snap);
                        }
                        let _ = caller.reply.send(Ok(frame));
                    } else {
                        let _ = caller.reply.send(Err(INVALID.into()));
                        closed.store(true, Ordering::Release);
                        drain_callers(&mut pending_callers, INVALID);
                        return;
                    }
                }
                continue;
            }

            match proto
                .handle_event(&frame, navigation, guard)
                .and_then(|batch| send_outbound_batch(send, batch))
            {
                Ok(()) => {}
                Err(reason) => {
                    fail_and_kill(reason, send, &mut pending_callers, guard, closed, killer);
                    return;
                }
            }
        }

        if let Err(reason) = proto.check_overdue_internal_ops(INTERNAL_OP_TIMEOUT) {
            fail_and_kill(reason, send, &mut pending_callers, guard, closed, killer);
            return;
        }

        if !did_work {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
pub(super) fn test_attest_response_object(
    req_url: Option<&str>,
    resp: &Value,
) -> Result<(), String> {
    let ledger = Arc::new(super::proxy::ProxyLedger::new());
    let guard = Arc::new(IsolatedCdpGuard::new(EgressPolicy::Public, 12345, ledger));
    let tracked = req_url.map(|u| TrackedRequest {
        url: u.to_owned(),
        started_at: Instant::now(),
        proxy_token: None,
    });
    attest_response_object(resp, tracked.as_ref(), &guard)
}

fn attest_response_object(
    resp: &Value,
    tracked: Option<&TrackedRequest>,
    guard: &Arc<IsolatedCdpGuard>,
) -> Result<(), String> {
    let Some(url) = resp["url"].as_str().filter(|s| !s.is_empty()) else {
        return Err("Network.responseReceived 缺少有效响应 URL，触发持续代理核验失败".into());
    };
    let remote_ip = resp["remoteIPAddress"].as_str();
    let remote_port = resp["remotePort"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok());
    // Service-worker responses are NEVER treated as safe cache hits: they MUST
    // satisfy request/session/URL correlation and fresh proxy forwarding evidence (`P1 #7`).
    let from_cache = resp["fromDiskCache"].as_bool().unwrap_or(false)
        || resp["fromPrefetchCache"].as_bool().unwrap_or(false);
    let lower = url.to_ascii_lowercase();
    let is_local = lower.starts_with("data:")
        || lower == "about:blank"
        || lower.starts_with("about:")
        || lower.starts_with("blob:");
    let started_at = if is_local || from_cache {
        tracked.map(|t| t.started_at)
    } else {
        let Some(req) = tracked else {
            let safe_url = crate::host::coordinator::sanitize_display_url_str(url);
            return Err(format!(
                "持续代理途经核验失败 [PROXY_ATTESTATION_MISSING_REQUEST]：远端响应 {safe_url} 缺少同会话请求记录，已立即终止浏览器。"
            ));
        };
        let req_norm = normalized_url_without_fragment(&req.url);
        let resp_norm = normalized_url_without_fragment(url);
        if req_norm.is_none() || req_norm != resp_norm {
            let safe_resp = crate::host::coordinator::sanitize_display_url_str(url);
            let safe_req = crate::host::coordinator::sanitize_display_url_str(&req.url);
            return Err(format!(
                "持续代理途经核验失败 [PROXY_ATTESTATION_URL_MISMATCH]：远端响应 ({safe_resp}) 与登记请求 ({safe_req}) 不一致，已立即终止浏览器。"
            ));
        }
        Some(req.started_at)
    };
    let expected_token = if is_local || from_cache {
        None
    } else {
        tracked.and_then(|t| t.proxy_token.as_deref())
    };
    guard.ledger.attest_cdp_response_with_token(
        url,
        remote_ip,
        remote_port,
        guard.proxy_port,
        from_cache,
        started_at,
        expected_token,
    )
}

#[test]
fn only_a_confirmed_main_frame_commit_can_supersede_the_requested_loader() {
    let mut nav = Navigation::default();
    nav.watch("top");
    let frame = |id: &str, loader: &str| json!({"id":id,"loaderId":loader});
    let commit = |id: &str, loader: &str| json!({"method":"Page.frameNavigated","params":{"frame":frame(id,loader)}});
    let expected = Some("requested");
    let next = frame("top", "next");
    assert!(!nav.ready(&next, expected).unwrap());
    nav.observe(&commit("child", "requested"));
    nav.observe(&commit("top", "next"));
    assert!(!nav.ready(&next, expected).unwrap());
    nav.watch("top");
    nav.observe(&commit("top", "requested"));
    nav.observe(&commit("top", "next"));
    assert!(!nav.ready(&frame("top", "requested"), expected).unwrap());
    assert!(!nav.ready(&frame("child", "next"), expected).unwrap());
    assert!(nav.ready(&next, expected).unwrap());
}

#[test]
fn a_stopped_provisional_document_never_authorizes_a_read_of_the_previous_page() {
    let mut nav = Navigation::default();
    let old = json!({"id":"top","loaderId":"previous"});
    let start = |kind: &str| {
        json!({"method":"Page.frameStartedNavigating","params":{
            "frameId":"top","loaderId":"pending","navigationType":kind
        }})
    };
    let stop = |id: &str| json!({"method":"Page.frameStoppedLoading","params":{"frameId":id}});
    nav.watch("top");
    nav.observe(&start("differentDocument"));
    nav.observe(&stop("child"));
    assert!(!nav.ready(&old, None).unwrap());
    nav.observe(&stop("top"));
    assert_eq!(nav.ready(&old, None).unwrap_err(), super::OPEN_FAILED);
    nav.watch("top");
    nav.observe(&start("historyDifferentDocument"));
    nav.observe(&stop("top"));
    assert!(!nav.ready(&old, None).unwrap());
}

#[test]
fn navigation_waits_for_the_main_frame_commit_and_its_loader() {
    let mut nav = Navigation::default();
    nav.watch("top");
    let event = |method: &str| json!({"method":method, "params":{"frameId":"top"}});
    let old = json!({"id":"top","loaderId":"old"});
    let new = json!({"id":"top","loaderId":"new"});
    nav.observe(&json!({"method":"Page.frameScheduledNavigation","params":{"frameId":"child"}}));
    assert!(!nav.changed());
    nav.observe(&event("Page.frameScheduledNavigation"));
    assert!(nav.waiting(&old));
    nav.observe(&event("Page.frameClearedScheduledNavigation"));
    assert!(!nav.changed());
    nav.observe(&event("Page.frameStartedLoading"));
    nav.observe(&event("Page.frameStoppedLoading"));
    nav.observe(
        &json!({"method":"Page.frameNavigated","params":{"frame":{"id":"child","loaderId":"new"}}}),
    );
    assert!(nav.waiting(&old));
    nav.observe(&json!({"method":"Page.frameNavigated","params":{"frame":new}}));
    assert!(nav.waiting(&old));
    assert!(!nav.waiting(&new));

    nav.watch("top");
    assert!(!nav.changed());
    nav.observe(&event("Page.frameStartedNavigating"));
    nav.observe(&event("Page.navigatedWithinDocument"));
    assert!(nav.changed());
    assert!(!nav.waiting(&old));
}

#[test]
fn settled_navigation_rejection_handles_late_stop_and_preserves_newer_scheduled_nav() {
    let old = json!({"id":"top","loaderId":"old"});
    let start_doc = |loader: &str| {
        json!({"method":"Page.frameStartedNavigating","params":{
            "frameId":"top","loaderId":loader,"navigationType":"differentDocument"
        }})
    };
    let ev = |method: &str| json!({"method":method,"params":{"frameId":"top"}});

    // Ordering A: Direct `Page.navigate` rejection settles BEFORE `frameStoppedLoading`.
    let mut nav = Navigation::default();
    nav.watch("top");
    nav.observe(&start_doc("loader-direct-1"));
    nav.settle_direct_navigate_rejection(Some("loader-direct-1"));
    nav.observe(&ev("Page.frameStartedLoading"));
    nav.observe(&ev("Page.frameStoppedLoading"));
    assert_eq!(nav.ready_atomic(&old, None), NavReady::Ready);

    // Ordering A2: Direct `Page.navigate` settles `loader-direct-2` even BEFORE
    // `frameStartedNavigating(loader-direct-2)` arrives.
    let mut nav = Navigation::default();
    nav.watch("top");
    nav.settle_direct_navigate_rejection(Some("loader-direct-2"));
    nav.observe(&start_doc("loader-direct-2"));
    nav.observe(&ev("Page.frameStartedLoading"));
    nav.observe(&ev("Page.frameStoppedLoading"));
    assert_eq!(nav.ready_atomic(&old, None), NavReady::Ready);

    // Ordering B: A newer `Page.frameScheduledNavigation` arrives BEFORE settling
    // an earlier rejected navigation -> clearing the earlier rejection MUST NOT
    // erase the newer `scheduled` state!
    let mut nav = Navigation::default();
    nav.watch("top");
    nav.observe(&start_doc("loader-204"));
    nav.observe(&ev("Page.frameStoppedLoading"));
    assert_eq!(
        nav.ready_atomic(&old, None),
        NavReady::Rejected {
            loader: Some("loader-204".into())
        }
    );
    nav.observe(&ev("Page.frameScheduledNavigation"));
    nav.settle_observed_rejection(Some("loader-204"));
    assert_eq!(nav.ready_atomic(&old, None), NavReady::Waiting);
    assert!(nav.waiting(&old));

    // Ordering C (Race Interleaving — `P1 #5`):
    // 1. `ready_atomic()` atomically captures `Rejected { loader: Some("loader-A") }`.
    // 2. Before settlement runs, pump observes `frameStartedNavigating("loader-B")`.
    // 3. Settling `loader-A` (or even loaderless `None`) MUST NOT clear active
    //    `loader-B` or allow `resume()` to read the stale document before B commits!
    let mut nav = Navigation::default();
    nav.watch("top");
    nav.observe(&start_doc("loader-A"));
    nav.observe(&ev("Page.frameStoppedLoading"));
    let observed = nav.ready_atomic(&old, None);
    assert_eq!(
        observed,
        NavReady::Rejected {
            loader: Some("loader-A".into())
        }
    );
    nav.observe(&start_doc("loader-B"));
    nav.settle_observed_rejection(Some("loader-A"));
    nav.settle_observed_rejection(None);
    nav.settle_direct_navigate_rejection(None);
    // Active loader B MUST remain waiting — NOT cleared or marked settled!
    assert_eq!(nav.ready_atomic(&old, None), NavReady::Waiting);
    assert!(nav.waiting(&old));
    // Atomic `watch_if_ready` MUST fail without erasing active loader B (`P1 #5`).
    assert!(!nav.watch_if_ready(&old, "top"));
    assert_eq!(nav.ready_atomic(&old, None), NavReady::Waiting);
    // And if B commits later, it transitions cleanly to Ready on B's frame,
    // after which `watch_if_ready` succeeds atomically.
    let frame_b = json!({"id":"top","loaderId":"loader-B"});
    nav.observe(&json!({"method":"Page.frameNavigated","params":{"frame":frame_b}}));
    assert_eq!(nav.ready_atomic(&frame_b, None), NavReady::Ready);
    assert!(nav.watch_if_ready(&frame_b, "top"));
}
