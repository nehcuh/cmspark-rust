//! Standalone browser engine supporting both legacy user-operated windows and
//! Phase 2A isolated `--headless=new` background Chrome (`docs/ROADMAP.md`
//! §§3.6–3.7):
//! - Never joins the extension channel, discovers existing tabs, or accepts a
//!   program name, arbitrary selector, or arbitrary script.
//! - Layer 1: OS Enterprise Policy Precheck (`policy.rs`)
//! - Layer 2: CDP `Fetch.enable` + Exclusive Local Filtering Proxy with PID-tree
//!   socket ownership verification and zero direct fallback (`proxy.rs`, `pipe.rs`)
//! - Layer 3: Continuous Proxy Attestation (`Network.responseReceived` vs `ProxyLedger`)
//! - Strict `1:1:1:1:1` exclusive ownership + popup blocker + deterministic
//!   `DestructionReceipt` (`CleanupFailed` error propagation, never swallowed).

mod dom;
pub mod handshake;
pub(crate) mod ip;
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TestNavigationHandle(Arc<std::sync::Mutex<pipe::Navigation>>);

#[cfg(test)]
impl TestNavigationHandle {
    pub(crate) fn watch(&self, frame: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .watch(frame);
    }

    pub(crate) fn observe(&self, event: &Value) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .observe(event);
    }

    pub(crate) fn is_rejected_for_test(
        &self,
        frame: &Value,
        expected_loader: Option<&str>,
    ) -> bool {
        matches!(
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .ready_atomic(frame, None),
            pipe::NavReady::Rejected { ref loader } if loader.as_deref() == expected_loader
        )
    }

    pub(crate) fn settle_observed_rejection_for_test(&self, loader: Option<&str>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settle_observed_rejection(loader);
    }
}

#[cfg(test)]
mod phase2a_tests;
mod pipe;
pub mod policy;
pub mod proxy;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(unix)]
mod worker;
#[cfg(windows)]
#[path = "browser/windows.rs"]
mod worker;

const FLAGS: &[&str] = &[
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-default-apps",
    "--disable-background-networking",
    // Returning to the workbench can cover the entire Chrome window.
    // Keep occlusion from suspending it, but retain document.hidden
    // checks for minimized windows and inactive tabs.
    "--disable-backgrounding-occluded-windows",
    "--disable-component-update",
    "--disable-extensions",
    "--disable-sync",
    "--disable-notifications",
    "--no-startup-window",
];

use handshake::{
    DestructionError, DestructionReceipt, IsolationProfile, LaunchHandshake, SessionSlot,
};
#[cfg(test)]
pub(crate) use pipe::PumpCmd;
use pipe::{DispatchCallError, IsolatedCdpGuard, NavReady, Pipe};
use policy::PolicyPrecheckOverride;
use proxy::{EgressPolicy, FilteringProxy};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use url::Url;
pub use worker::run_worker_if_requested;

const CLOSED: &str = "临时浏览器已关闭，请重新打开。";
const INVALID: &str = "请填写完整的 HTTP 或 HTTPS 网页地址，不能包含账号或密码。";
const OTHER_ORIGIN: &str = "已跳转到其他网站，暂不读取。请核对并手动打开目标网址。";
const OPEN_FAILED: &str = "网页未成功打开，请检查地址或网络。";
const HIDDEN: &str = "临时 Chrome 页面不可见，请恢复该窗口并重新读取。";
const STALE: &str = "页面内容或选项已变化，请重新读取后再操作。";
const TIMEOUT: &str = "浏览器响应超时，请核对操作结果。";
const CANCELLED: &str = "已停止浏览器任务。";
const PAUSED_ERR: &str = "当前浏览器处于暂停或人工接管状态，请先恢复后再执行自动化操作。";
const TAKEOVER_INTERRUPTED: &str =
    "任务已被暂停或人工接管，正在执行的浏览器操作已中断，请核对页面状态。";
const OUTCOME_UNKNOWN_BLOCKED: &str = "上一笔浏览器副作用操作结果未确认 (OutcomeUnknown)，禁止自动重试或继续写操作，请人工核对并恢复后再继续。";
pub(crate) const WAIT_PROBE_FAILED_ERR: &str = "等待页面状态变化时页面探测失败。";
const TTL: Duration = Duration::from_secs(30);

/// Typed isolated browser launch error preserving rollback `DestructionReceipt` or
/// `DestructionError::CleanupFailed` so `TaskCoordinator` never mistakes a failed
/// startup rollback for `NoBrowserResource` (`P1-11`).
#[derive(Debug)]
pub(crate) enum LaunchError {
    PreSpawn(String),
    RollbackCleaned {
        launch_error: String,
        receipt: DestructionReceipt,
    },
    RollbackCleanupFailed {
        launch_error: String,
        cleanup_error: DestructionError,
    },
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PreSpawn(msg)
            | Self::RollbackCleaned {
                launch_error: msg, ..
            } => f.write_str(msg),
            Self::RollbackCleanupFailed {
                launch_error,
                cleanup_error,
            } => write!(f, "{launch_error}；并且回滚清理失败: {cleanup_error}"),
        }
    }
}
const MAX_WAIT_MS: u64 = 15_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Navigate(String),
    Read,
    Back,
    Click(u64),
    Fill(u64, String),
    /// Bounded isolated viewport scroll (`delta_x`, `delta_y` clamped to ±4000).
    Scroll {
        delta_x: i32,
        delta_y: i32,
    },
    /// Bounded isolated wait (capped at 15s) optionally matching visible page text
    /// without accepting any arbitrary CSS selector.
    WaitFor {
        text_contains: Option<String>,
        timeout_ms: u64,
    },
    /// Bounded visible text extraction with redacted display URL.
    ExtractText {
        max_chars: usize,
    },
    /// Focused Enter submission on a snapshotted, verified non-sensitive editable control.
    PressEnter(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserControlState {
    AgentControlled,
    /// Covers both `pause()` and `take_over()` per `docs/ROADMAP.md` §3.7.
    HumanControlled,
    Closed,
}

#[cfg(test)]
static TEST_HUMAN_INPUT_DISPATCHES: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub(super) fn record_test_human_input_dispatch() {
    TEST_HUMAN_INPUT_DISPATCHES.fetch_add(1, Ordering::Release);
}

#[cfg(test)]
pub(crate) fn test_human_input_dispatches() -> u64 {
    TEST_HUMAN_INPUT_DISPATCHES.load(Ordering::Acquire)
}

#[cfg(test)]
type WaitErrHook = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
pub(crate) fn test_pipe_attest_response_object(
    req_url: Option<&str>,
    resp: &Value,
) -> Result<(), String> {
    pipe::test_attest_response_object(req_url, resp)
}

/// Successful human takeover interaction outcome carrying BOTH the freshly captured
/// view AND definitive mutation-dispatch disposition (`R9-P1-08`) so a no-op `GoBack`
/// on empty history settles its reserved operation as `NotDispatched` rather than `Ok`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HumanInteractOutcome {
    pub view: HumanTargetView,
    pub dispatched_mutation: bool,
}

/// Typed human takeover interaction error distinguishing pre-dispatch rejections,
/// post-acceptance `OutcomeUnknown`, pre-mutation preview failure, and confirmed
/// writes followed by preview capture failure (`R7-P0-02`, `R7-P1-01`, `R8-P1-03`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HumanInteractError {
    FailedBeforeDispatch(String),
    OutcomeUnknown { generation: u64, reason: String },
    PreviewFailedBeforeMutation(String),
    PreviewFailedAfterConfirmedAction(String),
}

impl fmt::Display for HumanInteractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FailedBeforeDispatch(msg)
            | Self::OutcomeUnknown { reason: msg, .. }
            | Self::PreviewFailedBeforeMutation(msg)
            | Self::PreviewFailedAfterConfirmedAction(msg) => f.write_str(msg),
        }
    }
}

/// Explicit action settlement error distinguishing pre-dispatch rejections,
/// confirmed post-dispatch rejections, and ambiguous `OutcomeUnknown`
/// settlements (`docs/ROADMAP.md` §3.7, `P1-03`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionError {
    /// Rejected before any side effect was dispatched to Chrome.
    FailedBeforeDispatch(String),
    /// Side-effecting action was dispatched and Chrome returned a confirmed
    /// terminal rejection (e.g. HTTP 204/attachment/error page or cross-origin
    /// redirect). Never misclassified as `FailedBeforeDispatch`.
    PostDispatchRejected { generation: u64, reason: String },
    /// Side-effecting action had already been dispatched when interrupted by
    /// concurrent `pause()`, `take_over()`, cancellation, timeout, transport
    /// disconnect, or unconfirmed post-dispatch snapshot failure.
    /// Callers MUST NOT automatically replay the action.
    OutcomeUnknown { generation: u64, reason: String },
    /// Blocked up front because the browser is human-controlled, closed,
    /// violated egress attestation, or has an unsettled `OutcomeUnknown` side effect.
    Blocked(String),
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FailedBeforeDispatch(msg) | Self::Blocked(msg) => f.write_str(msg),
            Self::PostDispatchRejected { reason, .. } | Self::OutcomeUnknown { reason, .. } => {
                f.write_str(reason)
            }
        }
    }
}

#[derive(Clone, Debug)]
enum RejectionKind {
    None,
    ObservedNav(Option<String>),
    DirectNavigate(Option<String>),
}

/// Typed internal snapshot/observation error so post-dispatch settlement NEVER
/// inspects or strips localized error string prefixes (`P1-03`).
#[derive(Clone, Debug)]
enum ObserveError {
    /// Confirmed browser-level rejection (HTTP 204 / attachment / error page / cross-origin).
    ConfirmedTerminal {
        reason: String,
        rejection: RejectionKind,
    },
    /// Ambiguous observation failure after dispatch (stale/hidden/timeout/cancel/takeover/pipe).
    Ambiguous { reason: String, raw_interrupt: bool },
}

impl ObserveError {
    fn into_display(self, prefix_if_dispatched: bool) -> String {
        match self {
            Self::ConfirmedTerminal { reason, .. } => {
                if prefix_if_dispatched {
                    format!("操作已发出，请核对结果。{reason}")
                } else {
                    reason
                }
            }
            Self::Ambiguous {
                reason,
                raw_interrupt,
            } => {
                if prefix_if_dispatched && !raw_interrupt {
                    format!("操作已发出，请核对结果。{reason}")
                } else {
                    reason
                }
            }
        }
    }
}

#[derive(Debug)]
struct ControlInner {
    state: BrowserControlState,
    generation: u64,
    in_flight_dispatched: bool,
    outcome_unknown: bool,
    outcome_unknown_generation: Option<u64>,
}

enum DispatchHandoffError<E> {
    Blocked(String),
    Transport(E),
}

#[derive(Debug)]
struct ControlCore {
    inner: Mutex<ControlInner>,
    interrupted: AtomicBool,
}

impl ControlCore {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ControlInner {
                state: BrowserControlState::AgentControlled,
                generation: 1,
                in_flight_dispatched: false,
                outcome_unknown: false,
                outcome_unknown_generation: None,
            }),
            interrupted: AtomicBool::new(false),
        })
    }

    fn state(&self) -> BrowserControlState {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).state
    }

    fn task_generation(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .generation
    }

    fn outcome_unknown(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .outcome_unknown
    }

    fn outcome_unknown_generation(&self) -> Option<u64> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .outcome_unknown_generation
    }

    fn transition_interrupt(&self, target: BrowserControlState) -> u64 {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state != BrowserControlState::Closed {
            inner.state = target;
            inner.generation = inner.generation.saturating_add(1);
            self.interrupted.store(true, Ordering::Release);
            if inner.in_flight_dispatched {
                inner.outcome_unknown = true;
                inner.outcome_unknown_generation = Some(inner.generation);
            }
        }
        inner.generation
    }

    fn mark_closed(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.state = BrowserControlState::Closed;
        self.interrupted.store(true, Ordering::Release);
        if inner.in_flight_dispatched {
            inner.outcome_unknown = true;
            inner.outcome_unknown_generation = Some(inner.generation);
        }
    }

    fn begin_action(&self, mutating: bool) -> Result<u64, ActionError> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.state {
            BrowserControlState::HumanControlled => {
                return Err(ActionError::Blocked(PAUSED_ERR.into()));
            }
            BrowserControlState::Closed => {
                return Err(ActionError::Blocked(CLOSED.into()));
            }
            BrowserControlState::AgentControlled => {}
        }
        if mutating && inner.outcome_unknown {
            return Err(ActionError::Blocked(OUTCOME_UNKNOWN_BLOCKED.into()));
        }
        self.interrupted.store(false, Ordering::Release);
        Ok(inner.generation)
    }

    fn commit_dispatched_for_state_if_accepted<T, E, F>(
        &self,
        expected_state: BrowserControlState,
        expected_generation: u64,
        d: &Deadline<'_>,
        handoff: F,
    ) -> Result<T, DispatchHandoffError<E>>
    where
        F: FnOnce() -> Result<T, E>,
    {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == BrowserControlState::Closed {
            return Err(DispatchHandoffError::Blocked(CLOSED.into()));
        }
        if inner.generation != expected_generation || inner.state != expected_state {
            return Err(DispatchHandoffError::Blocked(TAKEOVER_INTERRUPTED.into()));
        }
        // Enforce the `OutcomeUnknown` mutation embargo atomically right at transport
        // acceptance for BOTH automated and human-takeover mutations (`R8-P0-02`).
        if inner.outcome_unknown {
            return Err(DispatchHandoffError::Blocked(
                OUTCOME_UNKNOWN_BLOCKED.into(),
            ));
        }
        if d.cancel.load(Ordering::Acquire) {
            return Err(DispatchHandoffError::Blocked(CANCELLED.into()));
        }
        if Instant::now() >= d.until {
            return Err(DispatchHandoffError::Blocked(TIMEOUT.into()));
        }
        match handoff() {
            Ok(accepted) => {
                inner.in_flight_dispatched = true;
                Ok(accepted)
            }
            Err(err) => Err(DispatchHandoffError::Transport(err)),
        }
    }

    #[cfg(test)]
    fn enter_dispatched(&self, expected_generation: u64, d: &Deadline<'_>) -> Result<(), String> {
        self.commit_dispatched_for_state_if_accepted(
            BrowserControlState::AgentControlled,
            expected_generation,
            d,
            || Ok::<(), ()>(()),
        )
        .map_err(|err| match err {
            DispatchHandoffError::Blocked(reason) => reason,
            DispatchHandoffError::Transport(()) => unreachable!(),
        })
    }

    fn finish_dispatched_for_state_if_uninterrupted(
        &self,
        expected_state: BrowserControlState,
        expected_generation: u64,
    ) -> Result<u64, u64> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.in_flight_dispatched = false;
        if inner.outcome_unknown
            || inner.generation != expected_generation
            || inner.state != expected_state
        {
            inner.outcome_unknown = true;
            inner.outcome_unknown_generation = Some(inner.generation);
            Err(inner.generation)
        } else {
            Ok(inner.generation)
        }
    }

    /// Atomically clear `in_flight_dispatched` AND check for concurrent
    /// interruption / `outcome_unknown` under a single mutex acquisition so
    /// concurrent `pause()` / `take_over()` / `mark_closed()` can never produce
    /// contradictory settlements (`P1 #5`).
    fn finish_dispatched_if_uninterrupted(&self, expected_generation: u64) -> Result<u64, u64> {
        self.finish_dispatched_for_state_if_uninterrupted(
            BrowserControlState::AgentControlled,
            expected_generation,
        )
    }

    fn finish_human_dispatched_if_uninterrupted(
        &self,
        expected_generation: u64,
    ) -> Result<u64, u64> {
        self.finish_dispatched_for_state_if_uninterrupted(
            BrowserControlState::HumanControlled,
            expected_generation,
        )
    }

    fn latch_outcome_unknown(&self) -> u64 {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.in_flight_dispatched = false;
        inner.outcome_unknown = true;
        inner.outcome_unknown_generation = Some(inner.generation);
        inner.generation
    }

    fn acknowledge_outcome_unknown(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.outcome_unknown = false;
        inner.outcome_unknown_generation = None;
    }

    fn is_interrupted_for_state(
        &self,
        expected_state: BrowserControlState,
        expected_generation: u64,
    ) -> bool {
        match expected_state {
            BrowserControlState::AgentControlled => self.is_interrupted_since(expected_generation),
            BrowserControlState::HumanControlled => {
                let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.generation != expected_generation
                    || inner.state != BrowserControlState::HumanControlled
            }
            BrowserControlState::Closed => true,
        }
    }

    fn is_interrupted_since(&self, expected_generation: u64) -> bool {
        if self.interrupted.load(Ordering::Acquire) {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            return inner.generation != expected_generation
                || inner.state == BrowserControlState::Closed;
        }
        false
    }

    fn begin_resume(&self) -> Result<u64, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == BrowserControlState::Closed {
            return Err(CLOSED.into());
        }
        inner.generation = inner.generation.saturating_add(1);
        self.interrupted.store(false, Ordering::Release);
        Ok(inner.generation)
    }

    fn finish_resume(&self, expected_generation: u64) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == BrowserControlState::Closed {
            return Err(CLOSED.into());
        }
        if inner.generation != expected_generation {
            return Err(PAUSED_ERR.into());
        }
        inner.outcome_unknown = false;
        inner.outcome_unknown_generation = None;
        inner.state = BrowserControlState::AgentControlled;
        Ok(())
    }
}

/// Explicit human-initiated interaction dispatched directly to the live isolated
/// headless Chrome target while `BrowserControlState::HumanControlled` (`R5-P1-07`).
#[derive(Clone, Debug, PartialEq)]
pub enum HumanInteraction {
    CaptureView,
    Click {
        x: f64,
        y: f64,
    },
    Scroll {
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    },
    TypeText {
        text: String,
    },
    KeyPress {
        key: String,
    },
    GoBack,
}

impl HumanInteraction {
    /// Every direct human action except read-only `CaptureView` (including `Scroll`)
    /// mutates the live isolated target and MUST traverse the dispatch-aware journal
    /// and `OutcomeUnknown` embargo (`R8-P0-02`, `R8-P0-03`).
    pub const fn is_mutating(&self) -> bool {
        !matches!(self, Self::CaptureView)
    }
}

/// Live view of the exact isolated target captured during same-target human takeover
/// (`R5-P1-07`, `R6-P1-03`), carrying process/context/target identity, atomically
/// synchronized validated full URL + redacted display URL, and fail-closed preview verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HumanTargetView {
    pub chrome_pid: u32,
    pub context_id: String,
    pub target_id: String,
    pub full_url: Option<String>,
    pub display_url: String,
    pub title: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub scroll_x: i32,
    pub scroll_y: i32,
    pub png_bytes: Vec<u8>,
    pub preview_verified: bool,
    pub screenshot_redacted: bool,
    pub login_wall_detected: bool,
}

/// Fail-closed validation of same-target takeover metadata (`R6-P1-03`):
/// - `full_url` is populated ONLY when `url` is a valid credential-free `http`/`https` URL
///   matching `expected_scope` (same-origin).
/// - `loginWall` MUST be explicitly boolean `false` to clear; missing or malformed metadata
///   fails closed (`login_wall_detected = true`, `preview_verified = false`).
/// - Unverified origins or login-wall / unknown redaction status ALWAYS suppress previews.
pub(crate) fn validate_human_view_metadata(
    expected_scope: &str,
    val: &Value,
) -> (Option<String>, String, bool, bool) {
    let live_url = val["url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("about:blank");
    let origin_verified = if live_url != "about:blank"
        && let Ok(parsed) = Url::parse(live_url)
        && matches!(parsed.scheme(), "http" | "https")
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && !expected_scope.is_empty()
        && parsed.origin().ascii_serialization() == expected_scope
    {
        true
    } else {
        false
    };
    let validated_full_url = origin_verified.then(|| live_url.to_owned());
    let display_url = if live_url == "about:blank" {
        "about:blank".to_owned()
    } else {
        crate::host::coordinator::sanitize_display_url_str(live_url)
    };
    let login_wall_detected = match val["loginWall"].as_bool() {
        Some(false) => false,
        Some(true) | None => true,
    };
    let preview_verified = origin_verified && !login_wall_detected;
    (
        validated_full_url,
        display_url,
        login_wall_detected,
        preview_verified,
    )
}

/// Thread-safe control handle allowing a coordinator or UI thread to atomically
/// `pause()` or `take_over()` an in-flight `Browser` action without waiting for
/// exclusive mutable access (`docs/ROADMAP.md` §3.7, `P1-03`).
#[derive(Clone, Debug)]
pub struct BrowserController {
    core: Arc<ControlCore>,
}

impl BrowserController {
    pub fn state(&self) -> BrowserControlState {
        self.core.state()
    }

    pub fn task_generation(&self) -> u64 {
        self.core.task_generation()
    }

    pub fn outcome_unknown(&self) -> bool {
        self.core.outcome_unknown()
    }

    pub fn outcome_unknown_generation(&self) -> Option<u64> {
        self.core.outcome_unknown_generation()
    }

    pub fn pause(&self) -> u64 {
        self.core
            .transition_interrupt(BrowserControlState::HumanControlled)
    }

    pub fn take_over(&self) -> u64 {
        self.core
            .transition_interrupt(BrowserControlState::HumanControlled)
    }

    #[cfg(test)]
    pub(crate) fn new_for_test() -> Self {
        Self {
            core: ControlCore::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn enter_dispatched_for_test(&self) {
        let mut inner = self.core.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.in_flight_dispatched = true;
    }

    #[cfg(test)]
    pub(crate) fn resume_for_test(&self, acknowledge_outcome_unknown: bool) -> Result<(), String> {
        if self.outcome_unknown() && !acknowledge_outcome_unknown {
            return Err("OutcomeUnknown requires explicit acknowledgement.".into());
        }
        let generation = self.core.begin_resume()?;
        self.core.finish_resume(generation)
    }
}

/// Configuration for launching a Phase 2A isolated headless browser instance.
#[derive(Clone, Debug)]
pub struct IsolatedConfig {
    pub task_id: String,
    pub profile: IsolationProfile,
    pub egress: EgressPolicy,
    pub policy_override: Option<PolicyPrecheckOverride>,
}

impl IsolatedConfig {
    pub fn public(task_id: impl Into<String>) -> Self {
        Self {
            task_id: task_id.into(),
            profile: IsolationProfile::PublicHeadless,
            egress: EgressPolicy::Public,
            policy_override: None,
        }
    }

    pub fn enterprise_intranet(
        task_id: impl Into<String>,
        allowlist: proxy::EnterpriseAllowlist,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            profile: IsolationProfile::EnterpriseIntranetHeadless,
            egress: EgressPolicy::EnterpriseIntranet(allowlist),
            policy_override: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub url: String,
    pub title: String,
    pub text: String,
    pub elements: Vec<Element>,
    pub truncated: bool,
    /// True when the page visibly presents password/OTP/login controls.
    /// Never exposes any field values; Phase 2B pauses and invites manual Chrome takeover.
    pub login_wall_detected: bool,
}

/// Positive DOM-derived capability classification for isolated public browsing
/// (`docs/ROADMAP.md` §3.3, `R3-P0-02`). Unclassified/general forms fail CLOSED.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ElementActionScope {
    /// Same-origin public navigation link or safe non-mutating UI control.
    PublicNavClick,
    /// Positively classified low-risk public GET search / filter input.
    PublicSearchInput,
    /// Positively classified low-risk public GET search / filter submit button.
    PublicSearchSubmit,
    /// General or transactional form/button control — DENIED for automatic isolated action.
    #[default]
    Restricted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    pub id: u64,
    pub label: String,
    pub editable: bool,
    pub action_scope: ElementActionScope,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserTelemetry {
    pub task_id: String,
    pub chrome_pid: u32,
    pub proxy_port: u16,
    pub task_generation: u64,
    pub popups_blocked: u64,
    pub fetch_requests_denied: u64,
    pub proxy_requests_allowed: u64,
    pub proxy_requests_denied: u64,
}

struct Deadline<'a> {
    until: Instant,
    cancel: &'a AtomicBool,
    control: Option<(Arc<ControlCore>, BrowserControlState, u64)>,
}

impl<'a> Deadline<'a> {
    fn new(cancel: &'a AtomicBool) -> Self {
        Self::with_timeout(cancel, Duration::from_secs(15))
    }

    fn with_timeout(cancel: &'a AtomicBool, duration: Duration) -> Self {
        Self {
            until: Instant::now() + duration,
            cancel,
            control: None,
        }
    }

    fn with_control(
        cancel: &'a AtomicBool,
        duration: Duration,
        control: Arc<ControlCore>,
        expected_generation: u64,
    ) -> Self {
        Self {
            until: Instant::now() + duration,
            cancel,
            control: Some((
                control,
                BrowserControlState::AgentControlled,
                expected_generation,
            )),
        }
    }

    fn with_human_control(
        cancel: &'a AtomicBool,
        until: Instant,
        control: Arc<ControlCore>,
        expected_generation: u64,
    ) -> Self {
        Self {
            until,
            cancel,
            control: Some((
                control,
                BrowserControlState::HumanControlled,
                expected_generation,
            )),
        }
    }

    fn check_cancel_or_timeout(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        if Instant::now() >= self.until {
            return Err(TIMEOUT.into());
        }
        Ok(())
    }

    fn check(&self) -> Result<(), String> {
        // Check cancellation & absolute deadline expiry BEFORE takeover interruption (`R10-P1-09`)
        // so an already-expired `wait_for` probe NEVER gets misclassified as a resumable takeover!
        self.check_cancel_or_timeout()?;
        if let Some((control, expected_state, expected_gen)) = &self.control
            && control.is_interrupted_for_state(*expected_state, *expected_gen)
        {
            return Err(TAKEOVER_INTERRUPTED.into());
        }
        Ok(())
    }

    fn pause(&self) -> Result<(), String> {
        self.check()?;
        thread::sleep(Duration::from_millis(5));
        Ok(())
    }
}

struct Selection {
    object: String,
    frame: String,
    loader: String,
    expires: Instant,
    // IDs and their capabilities never come from the page.
    elements: Vec<Element>,
}

struct Destination<'a> {
    scope: String,
    loader: Option<&'a str>,
}

pub(crate) const WAIT_TIMEOUT_ERR: &str = "等待页面目标文本超时，未命中预期内容。";

#[derive(Clone, Debug, PartialEq, Eq)]
enum UrlWitness {
    Observed {
        frame_id: String,
        loader_id: String,
        within_doc_seq: u64,
    },
    HumanPreview {
        within_doc_seq: u64,
        doc: Option<(String, String)>,
    },
}

pub struct Browser {
    pipe: Pipe,
    proxy: Option<FilteringProxy>,
    slot: Option<SessionSlot>,
    profile_kind: IsolationProfile,
    context_id: String,
    session: String,
    target_id: String,
    scope: String,
    current_url: Option<String>,
    current_url_witness: Option<UrlWitness>,
    approved: HashSet<String>,
    world: String,
    selection: Option<Selection>,
    control: Arc<ControlCore>,
    verified_closed: bool,
    #[cfg(test)]
    before_wait_err_classify_hook: Option<WaitErrHook>,
    #[cfg(test)]
    after_wait_poll_sleep_hook: Option<WaitErrHook>,
    #[cfg(test)]
    last_wait_budget: Option<Duration>,
    #[cfg(test)]
    before_final_snapshot_nav_check_hook: Option<WaitErrHook>,
}

fn isolated_platform_supported() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Err("macOS 独立无头浏览器进程归属核验尚未完成真机验收，当前版本暂未在 macOS 启用独立无头浏览模式（详见 ROADMAP §3.7）。".into())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(())
    }
}

fn address(raw: &str) -> Result<Url, String> {
    let prefix = raw.split_once("://").ok_or(INVALID)?.0;
    if raw.len() > 8192
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || !matches!(prefix.to_ascii_lowercase().as_str(), "http" | "https")
        || raw[prefix.len() + 3..].starts_with('/')
        || raw[prefix.len() + 3..]
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .contains('@')
    {
        return Err(INVALID.into());
    }
    let url = Url::parse(raw).map_err(|_| INVALID)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(INVALID.into());
    }
    Ok(url)
}

fn frame_full_address(frame: &Value, raw_url: &str) -> Result<Url, String> {
    let mut base = address(raw_url)?;
    if let Some(frag_val) = frame.get("urlFragment") {
        let frag = frag_val.as_str().ok_or_else(|| STALE.to_owned())?;
        let trimmed = frag.strip_prefix('#').unwrap_or(frag);
        if !trimmed.is_empty() {
            // Recombine the complete URL string BEFORE validating via `address()` so split CDP
            // `urlFragment` payloads exceeding 8,192 bytes or containing invalid characters
            // fail closed BEFORE `NavReady::Waiting` (`R24-P1-03`)!
            let without_frag = raw_url.split('#').next().unwrap_or(raw_url);
            let combined = format!("{without_frag}#{trimmed}");
            base = address(&combined)?;
        }
    }
    if base.fragment() == Some("") {
        base.set_fragment(None);
    }
    Ok(base)
}

fn display_address(url: &Url) -> String {
    url[..url::Position::AfterPath].to_owned()
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| STALE.into())
}

impl Browser {
    /// Legacy user-operated headed browser entry (preserves Studio compatibility
    /// and existing `browser::tests::*` regression suite).
    pub fn open(raw: &str, cancel: &AtomicBool) -> Result<(Self, Snapshot), String> {
        let d = Deadline::new(cancel);
        d.check()?;
        let url = address(raw)?;
        let pipe = match Pipe::launch() {
            Ok(p) => p,
            Err(mut failure) => {
                if failure.has_spawned_guard() {
                    let (chrome_exited, worker_completed, _, worker_reason) =
                        failure.shutdown_chrome_and_worker();
                    let cdp_closed = failure.close_cdp();
                    let (profile_removed, profile_reason) = failure.verify_profile_absent();
                    if !(chrome_exited && worker_completed && cdp_closed && profile_removed) {
                        let reason = worker_reason
                            .or(profile_reason)
                            .unwrap_or_else(|| "启动回滚清理未完成".into());
                        handshake::record_cleanup_diagnostic(
                            String::new(),
                            failure.pid(),
                            reason.clone(),
                            false,
                        );
                        return Err(format!("{}；并且回滚清理失败: {reason}", failure.message));
                    }
                }
                return Err(failure.message);
            }
        };
        let mut browser = Self {
            pipe,
            proxy: None,
            slot: None,
            profile_kind: IsolationProfile::HeadedUser,
            context_id: String::new(),
            session: String::new(),
            target_id: String::new(),
            scope: String::new(),
            current_url: None,
            current_url_witness: None,
            approved: HashSet::new(),
            world: format!("cmspark-{}", uuid::Uuid::new_v4()),
            selection: None,
            control: ControlCore::new(),
            verified_closed: false,
            #[cfg(test)]
            before_wait_err_classify_hook: None,
            #[cfg(test)]
            after_wait_poll_sleep_hook: None,
            #[cfg(test)]
            last_wait_budget: None,
            #[cfg(test)]
            before_final_snapshot_nav_check_hook: None,
        };
        match browser.initialize_headed_session(url, &d) {
            Ok(page) => Ok((browser, page)),
            Err(init_err) => {
                if let Err(cleanup_err) = browser.teardown_verified_inner(false) {
                    Err(format!("{init_err}；并且回滚清理失败: {cleanup_err}"))
                } else {
                    Err(init_err)
                }
            }
        }
    }

    fn initialize_headed_session(
        &mut self,
        url: Url,
        d: &Deadline<'_>,
    ) -> Result<Snapshot, String> {
        let created = self.pipe.request(
            None,
            "Target.createBrowserContext",
            json!({"disposeOnDetach": true}),
            d,
        )?;
        self.context_id = field(&created, "browserContextId")?.to_owned();
        self.pipe.request(
            None,
            "Browser.setDownloadBehavior",
            json!({"behavior": "deny", "browserContextId": self.context_id}),
            d,
        )?;
        let tab = self.pipe.request(
            None,
            "Target.createTarget",
            json!({"url": "about:blank", "browserContextId": self.context_id, "newWindow": true}),
            d,
        )?;
        self.target_id = field(&tab, "targetId")?.to_owned();
        let attached = self.pipe.request(
            None,
            "Target.attachToTarget",
            json!({"targetId": self.target_id, "flatten": true}),
            d,
        )?;
        self.session = field(&attached, "sessionId")?.to_owned();
        self.call("Page.enable", json!({}), d)?;
        self.call(
            "Page.setInterceptFileChooserDialog",
            json!({"enabled": true, "cancel": true}),
            d,
        )?;
        self.navigate(url, d).map_err(|e| {
            if e == HIDDEN {
                "启动时临时页面不可见，已关闭该窗口，请重新打开。".to_owned()
            } else {
                e
            }
        })
    }

    /// Phase 2A production isolated `--headless=new` browser with mandatory
    /// 3-layer continuous egress isolation and `1:1:1:1:1` exclusive ownership
    /// (`docs/ROADMAP.md` §§3.6–3.7).
    /// Launch an isolated `--headless=new` Chrome instance pinned to an
    /// exclusive per-task filtering proxy, disposable `BrowserContext`, and
    /// single blank target (`about:blank`) WITHOUT navigating to any external
    /// URL yet (`P0-02`). Callers attach `browser.controller()` first and then
    /// run EVERY navigation (including the initial URL) through
    /// `execute_settled(Action::Navigate(..))` so dispatch-stage settlement,
    /// `OutcomeUnknown`, and concurrent pause/takeover apply uniformly.
    pub fn open_isolated_blank(
        config: IsolatedConfig,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        Self::open_isolated_blank_typed(config, cancel).map_err(|e| e.to_string())
    }

    pub(crate) fn open_isolated_blank_typed(
        config: IsolatedConfig,
        cancel: &AtomicBool,
    ) -> Result<Self, LaunchError> {
        // Fail closed on platforms without a verified OS socket-owner backend
        // BEFORE allocating slots, proxy sockets, or Chrome (`P1-07`).
        isolated_platform_supported().map_err(LaunchError::PreSpawn)?;
        let d = Deadline::new(cancel);
        d.check().map_err(LaunchError::PreSpawn)?;
        if !config.profile.is_headless_isolated() {
            return Err(LaunchError::PreSpawn(
                "open_isolated 仅支持独立无头隔离模式。".into(),
            ));
        }
        // Strictly enforce process/policy separation: PublicHeadless and
        // EnterpriseIntranetHeadless can NEVER mix egress policies.
        match (&config.profile, &config.egress) {
            (IsolationProfile::PublicHeadless, EgressPolicy::EnterpriseIntranet(_))
            | (IsolationProfile::EnterpriseIntranetHeadless, EgressPolicy::Public) => {
                return Err(LaunchError::PreSpawn(
                    "公开浏览模式与企业内网模式禁止混用隔离策略。".into(),
                ));
            }
            _ => {}
        }

        // Layer 1: OS Enterprise Proxy Policy Precheck BEFORE spawning any process.
        // Fail closed for PublicHeadless whenever managed proxy policies are detected
        // or cannot be inspected cleanly.
        if config.profile == IsolationProfile::PublicHeadless {
            policy::check_os_managed_proxy_policy(config.policy_override.as_ref())
                .map_err(|e| LaunchError::PreSpawn(e.to_string()))?;
        }

        // Acquire exclusive `1:1:1:1:1` task concurrency slot.
        let mut slot = SessionSlot::acquire(config.task_id).map_err(LaunchError::PreSpawn)?;

        // Layer 2a: Start exclusive per-task local filtering proxy on ephemeral loopback port.
        let proxy = match FilteringProxy::start(config.egress.clone()) {
            Ok(p) => p,
            Err(e) => {
                slot.release_unspawned();
                return Err(LaunchError::PreSpawn(e));
            }
        };
        let proxy_port = proxy.port();
        let ledger = proxy.ledger();

        let rollback_startup = |mut slot: SessionSlot,
                                proxy: FilteringProxy,
                                profile: IsolationProfile,
                                mut failure: Box<pipe::SpawnFailure>|
         -> LaunchError {
            let startup_err = failure.message.clone();
            if !failure.has_spawned_guard() {
                let proxy_closed = proxy.shutdown();
                if proxy_closed {
                    slot.release_unspawned();
                    return LaunchError::PreSpawn(startup_err);
                }
                let receipt = DestructionReceipt {
                    task_id: slot.task_id().to_owned(),
                    profile,
                    chrome_pid: 0,
                    chrome_exited: true,
                    worker_completed: true,
                    proxy_closed: false,
                    cdp_closed: true,
                    profile_removed: true,
                    popups_blocked: 0,
                    proxy_requests_allowed: 0,
                    proxy_requests_denied: 0,
                    fetch_requests_denied: 0,
                };
                return match slot.release_with_receipt(
                    receipt,
                    std::path::PathBuf::new(),
                    None,
                    None,
                    Some("启动失败回滚时本地过滤代理未正常关闭".into()),
                    false,
                ) {
                    Ok(r) => LaunchError::RollbackCleaned {
                        launch_error: startup_err,
                        receipt: r,
                    },
                    Err(cleanup_err) => LaunchError::RollbackCleanupFailed {
                        launch_error: startup_err,
                        cleanup_error: cleanup_err,
                    },
                };
            }

            // Post-spawn failure: execute full literal §3.7 teardown order so
            // slots are NEVER released unverified (`P0-01`/`P0-02`).
            let chrome_pid = failure.pid();
            let profile_dir = failure.profile_path();
            let profile_identity = failure.profile_identity();
            let (chrome_exited, worker_completed, worker_child, worker_reason) =
                failure.shutdown_chrome_and_worker();
            let ledger_ref = proxy.ledger();
            let proxy_closed = proxy.shutdown();
            let cdp_closed = failure.close_cdp();
            let (profile_removed, profile_reason) = failure.verify_profile_absent();
            let failure_reason = if !chrome_exited {
                worker_reason.or_else(|| Some("启动回滚时 Chrome 进程未确认退出".into()))
            } else if !worker_completed {
                worker_reason.or_else(|| Some("启动回滚时浏览器守护进程未确认退出".into()))
            } else if !proxy_closed {
                Some("启动回滚时独占本地过滤代理线程未正常关闭".into())
            } else if !cdp_closed {
                Some("启动回滚时 CDP 通道或写入线程未正常关闭".into())
            } else if !profile_removed {
                profile_reason.or(worker_reason).or_else(|| {
                    Some(format!(
                        "启动回滚后临时 Profile 目录仍存在 ({})",
                        profile_dir.display()
                    ))
                })
            } else {
                worker_reason.or(profile_reason)
            };
            let receipt = DestructionReceipt {
                task_id: slot.task_id().to_owned(),
                profile,
                chrome_pid,
                chrome_exited,
                worker_completed,
                proxy_closed,
                cdp_closed,
                profile_removed,
                popups_blocked: 0,
                proxy_requests_allowed: ledger_ref.allowed_count(),
                proxy_requests_denied: ledger_ref.denied_count(),
                fetch_requests_denied: 0,
            };
            match slot.release_with_receipt(
                receipt,
                profile_dir,
                profile_identity,
                worker_child,
                failure_reason,
                false,
            ) {
                Ok(r) => LaunchError::RollbackCleaned {
                    launch_error: startup_err,
                    receipt: r,
                },
                Err(cleanup_err) => LaunchError::RollbackCleanupFailed {
                    launch_error: startup_err,
                    cleanup_error: cleanup_err,
                },
            }
        };

        let handshake = match LaunchHandshake::new(config.profile, proxy_port) {
            Ok(h) => h,
            Err(e) => {
                return Err(rollback_startup(
                    slot,
                    proxy,
                    config.profile,
                    pipe::SpawnFailure::pre_spawn(e),
                ));
            }
        };
        let iso_guard = Arc::new(IsolatedCdpGuard::new(
            config.egress.clone(),
            proxy_port,
            ledger,
        ));

        let pipe = match Pipe::launch_with(handshake, Some(iso_guard.clone()), |worker_pid| {
            proxy.bind_worker_pid(worker_pid);
        }) {
            Ok(p) => p,
            Err(failure) => return Err(rollback_startup(slot, proxy, config.profile, failure)),
        };
        proxy.bind_chrome_pid(pipe.pid());

        // Construct `Browser` immediately after Chrome launch so ALL post-launch
        // initialization errors share the exact same verified teardown path (`P0-02`).
        let mut browser = Self {
            pipe,
            proxy: Some(proxy),
            slot: Some(slot),
            profile_kind: config.profile,
            context_id: String::new(),
            session: String::new(),
            target_id: String::new(),
            scope: String::new(),
            current_url: None,
            current_url_witness: None,
            approved: HashSet::new(),
            world: format!("cmspark-{}", uuid::Uuid::new_v4()),
            selection: None,
            control: ControlCore::new(),
            verified_closed: false,
            #[cfg(test)]
            before_wait_err_classify_hook: None,
            #[cfg(test)]
            after_wait_poll_sleep_hook: None,
            #[cfg(test)]
            last_wait_budget: None,
            #[cfg(test)]
            before_final_snapshot_nav_check_hook: None,
        };

        match browser.initialize_isolated_blank(&iso_guard, &d) {
            Ok(()) => Ok(browser),
            Err(init_err) => match browser.teardown_verified_inner(false) {
                Ok(receipt) => Err(LaunchError::RollbackCleaned {
                    launch_error: init_err,
                    receipt,
                }),
                Err(cleanup_err) => Err(LaunchError::RollbackCleanupFailed {
                    launch_error: init_err,
                    cleanup_error: cleanup_err,
                }),
            },
        }
    }

    /// Launch isolated headless Chrome and navigate to `raw` in one convenience call
    /// (preserves Phase 2A callers and E2E suites).
    pub fn open_isolated(
        raw: &str,
        config: IsolatedConfig,
        cancel: &AtomicBool,
    ) -> Result<(Self, Snapshot), String> {
        // Layer 1 OS managed proxy policy precheck MUST fire before DNS/URL or Chrome launch.
        policy::check_os_managed_proxy_policy(config.policy_override.as_ref())
            .map_err(|e| e.to_string())?;
        let url = address(raw)?;
        // Pre-validate the initial URL against egress policy before launching Chrome.
        config.egress.check_cdp_request_url(url.as_str(), true)?;
        let mut browser = Self::open_isolated_blank(config, cancel)?;
        match browser.execute_settled(Action::Navigate(url.into()), cancel) {
            Ok(page) => Ok((browser, page)),
            Err(nav_err) => {
                let err_msg = if let Some(v) = browser.pipe.violation() {
                    v
                } else {
                    nav_err.to_string()
                };
                if let Err(cleanup_err) = browser.teardown_verified_inner(false) {
                    Err(format!("{err_msg}；并且回滚清理失败: {cleanup_err}"))
                } else {
                    Err(err_msg)
                }
            }
        }
    }

    fn initialize_isolated_blank(
        &mut self,
        iso_guard: &Arc<IsolatedCdpGuard>,
        d: &Deadline<'_>,
    ) -> Result<(), String> {
        // Single disposable BrowserContext + single top-level Target (`1:1:1:1:1`).
        let created = self.pipe.request(
            None,
            "Target.createBrowserContext",
            json!({"disposeOnDetach": true}),
            d,
        )?;
        self.context_id = field(&created, "browserContextId")?.to_owned();
        self.pipe.request(
            None,
            "Browser.setDownloadBehavior",
            json!({"behavior": "deny", "browserContextId": self.context_id}),
            d,
        )?;
        let tab = self.pipe.request(
            None,
            "Target.createTarget",
            json!({"url": "about:blank", "browserContextId": self.context_id, "newWindow": true}),
            d,
        )?;
        self.target_id = field(&tab, "targetId")?.to_owned();
        let attached = self.pipe.request(
            None,
            "Target.attachToTarget",
            json!({"targetId": self.target_id, "flatten": true}),
            d,
        )?;
        self.session = field(&attached, "sessionId")?.to_owned();

        // Bind the single authorized BrowserContext + Target + Session BEFORE enabling
        // discovery/auto-attach so any subsequent popup target is immediately closed and rejected.
        iso_guard.bind_primary(
            self.context_id.clone(),
            self.target_id.clone(),
            self.session.clone(),
        );

        // Enable popup blocker + OOPIF/worker interception on the browser target.
        self.pipe.request(
            None,
            "Target.setDiscoverTargets",
            json!({"discover": true}),
            d,
        )?;
        self.pipe.request(
            None,
            "Target.setAutoAttach",
            json!({
                "autoAttach": true,
                "waitForDebuggerOnStart": true,
                "flatten": true
            }),
            d,
        )?;

        // Enable Page + file-chooser denial + Layer 3 Network attestation + Layer 2 Fetch gate.
        self.call("Page.enable", json!({}), d)?;
        self.call(
            "Page.setInterceptFileChooserDialog",
            json!({"enabled": true, "cancel": true}),
            d,
        )?;
        self.call("Network.enable", json!({}), d)?;
        self.call(
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "*", "requestStage": "Request"}]}),
            d,
        )?;
        Ok(())
    }

    fn call(&mut self, method: &str, params: Value, d: &Deadline<'_>) -> Result<Value, String> {
        self.pipe.request(Some(&self.session), method, params, d)
    }

    fn call_classified<T, E>(
        &mut self,
        method: &str,
        params: Value,
        d: &Deadline<'_>,
        classify: impl FnOnce(&Value, &pipe::Navigation, &pipe::ReceiptNavSnapshot) -> Result<T, E>,
    ) -> Result<T, pipe::ClassifiedCallError<E>> {
        self.pipe
            .request_classified(Some(&self.session), method, params, d, classify)
    }

    pub fn controller(&self) -> BrowserController {
        BrowserController {
            core: self.control.clone(),
        }
    }

    /// Return the exact last observed full main-frame URL (including query and fragment)
    /// for validated `Open URL in Browser` handoffs (`P2-01`, `R26-P1-07`), while `Snapshot::url`
    /// remains strictly redacted to `origin + path`. Returns `None` whenever observed navigation
    /// drift has disproved the cached destination.
    pub fn current_full_url(&self) -> Option<&str> {
        let url = self.current_url.as_deref()?;
        if let Some(ref witness) = self.current_url_witness {
            let nav = self
                .pipe
                .navigation
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let still_current = match witness {
                UrlWitness::Observed {
                    frame_id,
                    loader_id,
                    within_doc_seq,
                } => nav.is_url_witness_still_current(frame_id, loader_id, *within_doc_seq),
                UrlWitness::HumanPreview {
                    within_doc_seq,
                    doc,
                } => nav.is_human_preview_witness_still_current(*within_doc_seq, doc.as_ref()),
            };
            if !still_current {
                return None;
            }
        }
        Some(url)
    }

    pub fn is_alive(&mut self) -> bool {
        self.control.state() != BrowserControlState::Closed && self.pipe.alive()
    }

    pub fn control_state(&self) -> BrowserControlState {
        self.control.state()
    }

    pub fn task_generation(&self) -> u64 {
        self.control.task_generation()
    }

    pub fn outcome_unknown(&self) -> bool {
        self.control.outcome_unknown()
    }

    pub fn acknowledge_outcome_unknown(&mut self) {
        self.control.acknowledge_outcome_unknown();
    }

    pub fn attestation_error(&self) -> Option<String> {
        self.pipe.violation()
    }

    pub fn chrome_pid(&self) -> u32 {
        self.pipe.pid()
    }

    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    pub fn context_id(&self) -> &str {
        &self.context_id
    }

    pub fn proxy_port(&self) -> Option<u16> {
        self.proxy.as_ref().map(FilteringProxy::port)
    }

    pub fn telemetry(&self) -> BrowserTelemetry {
        let (popups_blocked, fetch_requests_denied) = self
            .pipe
            .isolated_guard()
            .map(|g| (g.popups_blocked(), g.fetch_denied()))
            .unwrap_or((0, 0));
        let (proxy_requests_allowed, proxy_requests_denied) = self
            .proxy
            .as_ref()
            .map(|p| {
                let l = p.ledger();
                (l.allowed_count(), l.denied_count())
            })
            .unwrap_or((0, 0));
        BrowserTelemetry {
            task_id: self
                .slot
                .as_ref()
                .map(|s| s.task_id().to_owned())
                .unwrap_or_default(),
            chrome_pid: self.pipe.pid(),
            proxy_port: self.proxy_port().unwrap_or(0),
            task_generation: self.control.task_generation(),
            popups_blocked,
            fetch_requests_denied,
            proxy_requests_allowed,
            proxy_requests_denied,
        }
    }

    /// Atomically pause automated actions: transitions to `HumanControlled`
    /// (`docs/ROADMAP.md` §3.7), revokes current snapshot selection, and bumps
    /// `task_generation`, while all 3 egress isolation layers stay LIVE.
    pub fn pause(&mut self) -> u64 {
        self.selection = None;
        self.control
            .transition_interrupt(BrowserControlState::HumanControlled)
    }

    /// Atomically transition to `HumanControlled` takeover (`docs/ROADMAP.md` §3.7):
    /// invalidates old snapshots & increments `task_generation` while keeping all
    /// 3 continuous egress isolation layers active in the background pump.
    pub fn take_over(&mut self) -> u64 {
        self.selection = None;
        self.control
            .transition_interrupt(BrowserControlState::HumanControlled)
    }

    /// Execute a real human interaction directly against THIS exact isolated headless
    /// target (preserving the same Chrome PID, ephemeral `BrowserContext`, CDP `targetId`,
    /// live DOM/document state, and all 3 egress isolation layers) while enforcing
    /// dispatch-aware uncertainty accounting (`R7-P0-02`), exact caller deadline &
    /// generation through mutation acceptance (`R7-P1-01`), and post-screenshot document
    /// identity verification + stale URL invalidation (`R7-P1-03`).
    #[allow(dead_code)]
    pub fn human_interact(
        &mut self,
        action: HumanInteraction,
        cancel: &AtomicBool,
    ) -> Result<HumanTargetView, HumanInteractError> {
        let current_gen = self.control.task_generation();
        self.human_interact_with_deadline(
            action,
            current_gen,
            Instant::now() + Duration::from_secs(10),
            cancel,
        )
        .map(|o| o.view)
    }

    pub fn human_interact_with_deadline(
        &mut self,
        action: HumanInteraction,
        expected_generation: u64,
        deadline_until: Instant,
        cancel: &AtomicBool,
    ) -> Result<HumanInteractOutcome, HumanInteractError> {
        if self.control.state() != BrowserControlState::HumanControlled {
            return Err(HumanInteractError::FailedBeforeDispatch(
                "仅在人工接管或暂停状态下允许直接操作隔离目标页。".into(),
            ));
        }
        if self.control.task_generation() != expected_generation {
            return Err(HumanInteractError::FailedBeforeDispatch(
                "接管状态代次已变化，已忽略过期操作。".into(),
            ));
        }
        // Enforce the `OutcomeUnknown` mutation embargo before any mutating human command
        // (including `GoBack` history lookup), while keeping read-only `CaptureView` usable
        // (`R8-P0-02`).
        if action.is_mutating() && self.control.outcome_unknown() {
            return Err(HumanInteractError::FailedBeforeDispatch(
                OUTCOME_UNKNOWN_BLOCKED.into(),
            ));
        }
        if let Some(reason) = self.pipe.violation() {
            self.control.mark_closed();
            return Err(HumanInteractError::FailedBeforeDispatch(reason));
        }
        self.selection = None;
        let d = Deadline::with_human_control(
            cancel,
            deadline_until,
            self.control.clone(),
            expected_generation,
        );
        d.check()
            .map_err(HumanInteractError::FailedBeforeDispatch)?;

        let mut is_mutating_action = false;
        let mut any_dispatched = false;
        let dispatch_step = |pipe: &mut Pipe,
                             session: &str,
                             control: &ControlCore,
                             d: &Deadline<'_>,
                             any_dispatched: &mut bool,
                             method: &str,
                             params: Value|
         -> Result<Value, HumanInteractError> {
            match pipe.dispatch_human_mutating(
                Some(session),
                method,
                params,
                d,
                control,
                expected_generation,
            ) {
                Ok(val) => {
                    *any_dispatched = true;
                    Ok(val)
                }
                Err(DispatchCallError::BeforeSend(reason)) => {
                    if *any_dispatched {
                        let gen_out = control.latch_outcome_unknown();
                        Err(HumanInteractError::OutcomeUnknown {
                            generation: gen_out,
                            reason,
                        })
                    } else {
                        Err(HumanInteractError::FailedBeforeDispatch(reason))
                    }
                }
                Err(DispatchCallError::AfterSend(reason)) => {
                    let gen_out = control.latch_outcome_unknown();
                    Err(HumanInteractError::OutcomeUnknown {
                        generation: gen_out,
                        reason,
                    })
                }
            }
        };

        match action {
            HumanInteraction::CaptureView => {}
            HumanInteraction::Click { x, y } => {
                if !x.is_finite()
                    || !y.is_finite()
                    || x < 0.0
                    || y < 0.0
                    || x > 8192.0
                    || y > 8192.0
                {
                    return Err(HumanInteractError::FailedBeforeDispatch(
                        "点击坐标超出有效视口范围。".into(),
                    ));
                }
                is_mutating_action = true;
                let _ = dispatch_step(
                    &mut self.pipe,
                    &self.session,
                    &self.control,
                    &d,
                    &mut any_dispatched,
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseMoved",
                        "x": x,
                        "y": y,
                        "button": "none",
                        "clickCount": 0
                    }),
                )?;
                let _ = dispatch_step(
                    &mut self.pipe,
                    &self.session,
                    &self.control,
                    &d,
                    &mut any_dispatched,
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mousePressed",
                        "x": x,
                        "y": y,
                        "button": "left",
                        "clickCount": 1
                    }),
                )?;
                let _ = dispatch_step(
                    &mut self.pipe,
                    &self.session,
                    &self.control,
                    &d,
                    &mut any_dispatched,
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseReleased",
                        "x": x,
                        "y": y,
                        "button": "left",
                        "clickCount": 1
                    }),
                )?;
            }
            HumanInteraction::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } => {
                if !x.is_finite() || !y.is_finite() || !delta_x.is_finite() || !delta_y.is_finite()
                {
                    return Err(HumanInteractError::FailedBeforeDispatch(
                        "滚动参数无效。".into(),
                    ));
                }
                is_mutating_action = true;
                let _ = dispatch_step(
                    &mut self.pipe,
                    &self.session,
                    &self.control,
                    &d,
                    &mut any_dispatched,
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseWheel",
                        "x": x.clamp(0.0, 8192.0),
                        "y": y.clamp(0.0, 8192.0),
                        "deltaX": delta_x.clamp(-4000.0, 4000.0),
                        "deltaY": delta_y.clamp(-4000.0, 4000.0)
                    }),
                )?;
            }
            HumanInteraction::TypeText { text } => {
                if text.is_empty() || text.len() > 4096 || text.contains('\0') {
                    return Err(HumanInteractError::FailedBeforeDispatch(
                        "输入文本为空或超出允许长度。".into(),
                    ));
                }
                is_mutating_action = true;
                let _ = dispatch_step(
                    &mut self.pipe,
                    &self.session,
                    &self.control,
                    &d,
                    &mut any_dispatched,
                    "Input.insertText",
                    json!({ "text": text }),
                )?;
            }
            HumanInteraction::KeyPress { key } => {
                let (vk, code) = match key.as_str() {
                    "Enter" => (13, "Enter"),
                    "Backspace" => (8, "Backspace"),
                    "Tab" => (9, "Tab"),
                    "Escape" => (27, "Escape"),
                    "ArrowUp" => (38, "ArrowUp"),
                    "ArrowDown" => (40, "ArrowDown"),
                    "ArrowLeft" => (37, "ArrowLeft"),
                    "ArrowRight" => (39, "ArrowRight"),
                    "Space" => (32, "Space"),
                    _ => {
                        return Err(HumanInteractError::FailedBeforeDispatch(
                            "不支持的人工按键操作。".into(),
                        ));
                    }
                };
                is_mutating_action = true;
                let _ = dispatch_step(
                    &mut self.pipe,
                    &self.session,
                    &self.control,
                    &d,
                    &mut any_dispatched,
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": "keyDown",
                        "key": if key == "Space" { " " } else { key.as_str() },
                        "code": code,
                        "windowsVirtualKeyCode": vk,
                        "nativeVirtualKeyCode": vk
                    }),
                )?;
                let _ = dispatch_step(
                    &mut self.pipe,
                    &self.session,
                    &self.control,
                    &d,
                    &mut any_dispatched,
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": "keyUp",
                        "key": if key == "Space" { " " } else { key.as_str() },
                        "code": code,
                        "windowsVirtualKeyCode": vk,
                        "nativeVirtualKeyCode": vk
                    }),
                )?;
            }
            HumanInteraction::GoBack => {
                let history = self
                    .call("Page.getNavigationHistory", json!({}), &d)
                    .map_err(HumanInteractError::FailedBeforeDispatch)?;
                let idx = history["currentIndex"].as_i64().unwrap_or(0);
                if idx > 0
                    && let Some(entry_id) = history["entries"]
                        .as_array()
                        .and_then(|arr| arr.get((idx - 1) as usize))
                        .and_then(|e| e["id"].as_i64())
                {
                    is_mutating_action = true;
                    let _ = dispatch_step(
                        &mut self.pipe,
                        &self.session,
                        &self.control,
                        &d,
                        &mut any_dispatched,
                        "Page.navigateToHistoryEntry",
                        json!({ "entryId": entry_id }),
                    )?;
                }
            }
        }

        if is_mutating_action && any_dispatched {
            if let Err(gen_out) = self
                .control
                .finish_human_dispatched_if_uninterrupted(expected_generation)
            {
                return Err(HumanInteractError::OutcomeUnknown {
                    generation: gen_out,
                    reason: TAKEOVER_INTERRUPTED.into(),
                });
            }
            if Instant::now() < deadline_until && !cancel.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(60));
            }
        }

        let view = self.capture_current_view_inner(&d, is_mutating_action, any_dispatched)?;
        Ok(HumanInteractOutcome {
            view,
            dispatched_mutation: is_mutating_action && any_dispatched,
        })
    }

    /// Generation-bound read-only preview capture usable in BOTH `AgentControlled`
    /// (ordinary running automated tasks) and `HumanControlled` states (`P1-B`).
    /// Enforces exact `expected_generation`, sensitive-field redaction, navigation
    /// witness validation, and URL verification without mutating page state or
    /// transferring human control.
    pub fn capture_readonly_preview_with_deadline(
        &mut self,
        expected_generation: u64,
        deadline_until: Instant,
        cancel: &AtomicBool,
    ) -> Result<HumanTargetView, HumanInteractError> {
        let state = self.control.state();
        if !matches!(
            state,
            BrowserControlState::AgentControlled | BrowserControlState::HumanControlled
        ) {
            return Err(HumanInteractError::FailedBeforeDispatch(
                "当前隔离浏览器会话已结束，无法采集只读预览。".into(),
            ));
        }
        if self.control.task_generation() != expected_generation {
            return Err(HumanInteractError::FailedBeforeDispatch(
                "任务状态代次已更新，已忽略过期预览请求。".into(),
            ));
        }
        if let Some(reason) = self.pipe.violation() {
            self.control.mark_closed();
            return Err(HumanInteractError::FailedBeforeDispatch(reason));
        }
        let d = if state == BrowserControlState::HumanControlled {
            Deadline::with_human_control(
                cancel,
                deadline_until,
                self.control.clone(),
                expected_generation,
            )
        } else {
            Deadline::with_control(
                cancel,
                deadline_until.saturating_duration_since(Instant::now()),
                self.control.clone(),
                expected_generation,
            )
        };
        d.check()
            .map_err(HumanInteractError::FailedBeforeDispatch)?;
        self.capture_current_view_inner(&d, false, false)
    }

    fn capture_current_view_inner(
        &mut self,
        d: &Deadline<'_>,
        is_mutating_action: bool,
        any_dispatched: bool,
    ) -> Result<HumanTargetView, HumanInteractError> {
        let map_preview_err = |store_url: &mut Option<String>, msg: String| -> HumanInteractError {
            *store_url = None;
            if is_mutating_action && any_dispatched {
                HumanInteractError::PreviewFailedAfterConfirmedAction(msg)
            } else {
                // Preview capture failure after a read-only `CaptureView` or a no-op
                // `GoBack` (empty history) MUST still invalidate stale preview & URL
                // independently of the requested action variant (`R8-P1-03`).
                HumanInteractError::PreviewFailedBeforeMutation(msg)
            }
        };

        if let Some(reason) = self.pipe.violation() {
            self.control.mark_closed();
            self.current_url_witness = None;
            return Err(map_preview_err(&mut self.current_url, reason));
        }
        let meta_expr = r#"(() => {
            const visibleBox = el => !!el && el.isConnected && el.ownerDocument === document &&
                !el.closest("[hidden],[inert],[aria-hidden=true]") &&
                el.checkVisibility({checkOpacity:true,checkVisibilityCSS:true});
            const loginWall = Array.from(document.querySelectorAll("input[type=password],input[autocomplete*=one-time-code],input[name*=otp i],input[id*=otp i]"))
                .some(el => visibleBox(el));
            return {
                url: location.href,
                title: (document.title || "").slice(0, 256),
                width: Math.round(window.innerWidth || 1280),
                height: Math.round(window.innerHeight || 800),
                scrollX: Math.round(window.scrollX || 0),
                scrollY: Math.round(window.scrollY || 0),
                timeOrigin: Number(performance.timeOrigin || 0),
                loginWall
            };
        })()"#;
        let (pre_nav_seq, pre_nav_doc) = self
            .pipe
            .navigation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .human_preview_witness();
        let meta = match self.call(
            "Runtime.evaluate",
            json!({ "expression": meta_expr, "returnByValue": true }),
            d,
        ) {
            Ok(v) => v,
            Err(err) => {
                self.current_url_witness = None;
                return Err(map_preview_err(&mut self.current_url, err));
            }
        };
        let val = &meta["result"]["value"];
        let pre_time_origin = val["timeOrigin"].as_f64();
        let (
            mut validated_full_url,
            mut display_url,
            mut login_wall_detected,
            mut preview_verified,
        ) = validate_human_view_metadata(&self.scope, val);
        // Bind human-preview URLs to their navigation identity (`R27-P1-06`) so a subsequent
        // same-document navigation or loader transition invalidates `current_full_url()`!
        let nav_stable_pre = self
            .pipe
            .navigation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_human_preview_witness_still_current(pre_nav_seq, pre_nav_doc.as_ref());
        if nav_stable_pre {
            self.current_url = validated_full_url.clone();
            self.current_url_witness =
                validated_full_url
                    .as_ref()
                    .map(|_| UrlWitness::HumanPreview {
                        within_doc_seq: pre_nav_seq,
                        doc: pre_nav_doc.clone(),
                    });
        } else {
            validated_full_url = None;
            self.current_url = None;
            self.current_url_witness = None;
            preview_verified = false;
        }
        let title = val["title"].as_str().unwrap_or_default().to_owned();
        let viewport_width = val["width"].as_u64().unwrap_or(1280).clamp(1, 8192) as u32;
        let viewport_height = val["height"].as_u64().unwrap_or(800).clamp(1, 8192) as u32;
        let scroll_x = val["scrollX"].as_i64().unwrap_or(0) as i32;
        let scroll_y = val["scrollY"].as_i64().unwrap_or(0) as i32;
        let (png_bytes, screenshot_redacted) = if !preview_verified {
            (Vec::new(), true)
        } else {
            let shot = match self.call(
                "Page.captureScreenshot",
                json!({ "format": "png", "fromSurface": true }),
                d,
            ) {
                Ok(v) => v,
                Err(err) => return Err(map_preview_err(&mut self.current_url, err)),
            };
            // Post-screenshot document identity verification (`R7-P1-03`): if the
            // document navigated, reloaded, or revealed a login wall during capture,
            // discard the screenshot and fail closed!
            let (post_nav_seq, post_nav_doc) = self
                .pipe
                .navigation
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .human_preview_witness();
            let post_meta = match self.call(
                "Runtime.evaluate",
                json!({ "expression": meta_expr, "returnByValue": true }),
                d,
            ) {
                Ok(v) => v,
                Err(err) => {
                    self.current_url_witness = None;
                    return Err(map_preview_err(&mut self.current_url, err));
                }
            };
            let post_val = &post_meta["result"]["value"];
            let post_time_origin = post_val["timeOrigin"].as_f64();
            let (post_full, post_display, post_login, post_verified) =
                validate_human_view_metadata(&self.scope, post_val);
            let nav_stable_all = self
                .pipe
                .navigation
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_human_preview_witness_still_current(pre_nav_seq, pre_nav_doc.as_ref());
            let same_document = nav_stable_all
                && post_verified
                && post_full == validated_full_url
                && pre_time_origin.is_some()
                && post_time_origin == pre_time_origin
                && !post_login;
            if !same_document {
                let nav_stable_post = self
                    .pipe
                    .navigation
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_human_preview_witness_still_current(post_nav_seq, post_nav_doc.as_ref());
                if nav_stable_post && post_full.is_some() {
                    validated_full_url = post_full;
                    self.current_url = validated_full_url.clone();
                    self.current_url_witness = Some(UrlWitness::HumanPreview {
                        within_doc_seq: post_nav_seq,
                        doc: post_nav_doc,
                    });
                } else {
                    validated_full_url = None;
                    self.current_url = None;
                    self.current_url_witness = None;
                }
                display_url = post_display;
                login_wall_detected = post_login || login_wall_detected;
                preview_verified = false;
                (Vec::new(), true)
            } else {
                let b64 = shot["data"].as_str().unwrap_or_default();
                use base64::Engine as _;
                let decoded = match base64::engine::general_purpose::STANDARD.decode(b64) {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        return Err(map_preview_err(
                            &mut self.current_url,
                            "隔离目标画面解码失败。".to_owned(),
                        ));
                    }
                };
                (decoded, false)
            }
        };
        Ok(HumanTargetView {
            chrome_pid: self.pipe.pid(),
            context_id: self.context_id.clone(),
            target_id: self.target_id.clone(),
            full_url: validated_full_url,
            display_url,
            title,
            viewport_width,
            viewport_height,
            scroll_x,
            scroll_y,
            png_bytes,
            preview_verified,
            screenshot_redacted,
            login_wall_detected,
        })
    }

    /// Resume automated control after `pause()` or `take_over()`: increments
    /// `task_generation`, verifies egress attestation health, preserves any
    /// outstanding provisional navigation evidence until the destination document
    /// commits on the approved origin (`P1-03`), captures a fresh snapshot, and
    /// only then clears `OutcomeUnknown` and restores `AgentControlled`.
    pub fn resume(&mut self, cancel: &AtomicBool) -> Result<Snapshot, String> {
        if self.control.state() == BrowserControlState::Closed {
            return Err(CLOSED.into());
        }
        if let Some(reason) = self.pipe.violation() {
            self.control.mark_closed();
            return Err(reason);
        }
        let resume_gen = self.control.begin_resume()?;
        self.selection = None;
        let d = Deadline::with_control(
            cancel,
            Duration::from_secs(15),
            self.control.clone(),
            resume_gen,
        );
        // Pre-navigation pause/resume (`R2-P1-01`, `R3-P1-09`, `R4-P1-07`): require POSITIVE
        // live CDP proof from BOTH `Page.getFrameTree` AND `Runtime.evaluate("location.href")`
        // that the target is genuinely `about:blank` (missing, malformed, or exceptional
        // observations MUST fail closed!).
        if self.scope.is_empty() && self.current_url.is_none() {
            let tree = self.call("Page.getFrameTree", json!({}), &d)?;
            let frame = &tree["frameTree"]["frame"];
            let live_url = frame
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| "空白隔离页帧地址缺失或格式异常，已拒绝恢复。".to_owned())?;
            let unreachable = frame
                .get("unreachableUrl")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            if unreachable || live_url != "about:blank" {
                return Err("空白隔离页在暂停期间发生非预期跳转，已拒绝恢复。".into());
            }
            let eval = self.call(
                "Runtime.evaluate",
                json!({"expression": "location.href", "returnByValue": true}),
                &d,
            )?;
            if eval.get("exceptionDetails").is_some() {
                return Err("空白隔离页文档核验脚本执行异常，已拒绝恢复。".into());
            }
            let doc_href = eval["result"]["value"]
                .as_str()
                .ok_or_else(|| "空白隔离页文档地址核验结果缺失，已拒绝恢复。".to_owned())?;
            if doc_href != "about:blank" {
                return Err("空白隔离页文档地址核验不通过，已拒绝恢复。".into());
            }
            if let Some(reason) = self.pipe.violation() {
                self.control.mark_closed();
                return Err(reason);
            }
            self.control.finish_resume(resume_gen)?;
            return Ok(Snapshot {
                url: "about:blank".into(),
                title: String::new(),
                text: String::new(),
                elements: Vec::new(),
                truncated: false,
                login_wall_detected: false,
            });
        }
        // Preserve `self.pipe.navigation` across pause/takeover/resume so an
        // in-flight navigation interrupted by takeover MUST commit (and match
        // the approved origin) before `finish_resume()` clears `OutcomeUnknown`.
        let snap = self.snapshot(None, &d)?;
        self.control.finish_resume(resume_gen)?;
        Ok(snap)
    }

    /// Shared verified teardown used by `close_verified()`, initialization
    /// rollback, and `Drop` (`P0-02`, `P1-01`, `P1-02`, `docs/ROADMAP.md` §3.7).
    /// Enforces literal §3.7 verification order:
    ///   (1) Confirm Chrome process & supervisor worker exit
    ///   (2) Confirm local filtering proxy listener/thread shutdown
    ///   (3) Confirm CDP transport & Windows writer thread closure
    ///   (4) Final parent-side fallible verification that ephemeral profile dir is absent
    fn teardown_verified_inner(
        &mut self,
        implicit_drop: bool,
    ) -> Result<DestructionReceipt, DestructionError> {
        self.control.mark_closed();
        self.selection = None;
        self.verified_closed = true;

        let telemetry = self.telemetry();
        let profile_dir = self.pipe.profile_path();
        let profile_identity = self.pipe.profile_identity();

        // Step (1): confirm Chrome + supervisor worker exit FIRST.
        let (chrome_exited, worker_completed, worker_child, worker_reason) =
            self.pipe.request_shutdown_and_wait_chrome();

        // Step (2): capture final proxy ledger stats and confirm filtering proxy shutdown SECOND.
        let (proxy_requests_allowed, proxy_requests_denied, proxy_closed) =
            if let Some(proxy) = self.proxy.take() {
                let ledger = proxy.ledger();
                let closed = proxy.shutdown();
                (ledger.allowed_count(), ledger.denied_count(), closed)
            } else {
                (
                    telemetry.proxy_requests_allowed,
                    telemetry.proxy_requests_denied,
                    true,
                )
            };

        // Step (3): join CDP pump + Windows writer thread THIRD.
        let cdp_closed = self.pipe.join_cdp_transport();

        // Step (4): final parent-side fallible verification AFTER all processes & transports closed.
        let (profile_removed, profile_reason) = self.pipe.verify_profile_absent();

        let failure_reason = if !chrome_exited {
            worker_reason.or_else(|| Some("Chrome 进程未确认退出".into()))
        } else if !worker_completed {
            worker_reason.or_else(|| Some("浏览器守护进程未确认正常完成".into()))
        } else if !proxy_closed {
            Some("独占本地过滤代理线程未正常关闭".into())
        } else if !cdp_closed {
            Some("CDP 通道或写入线程未正常关闭".into())
        } else if !profile_removed {
            profile_reason.or(worker_reason).or_else(|| {
                Some(format!(
                    "临时 Profile 目录仍存在 ({})",
                    profile_dir.display()
                ))
            })
        } else {
            worker_reason.or(profile_reason)
        };

        let receipt = DestructionReceipt {
            task_id: telemetry.task_id,
            profile: self.profile_kind,
            chrome_pid: telemetry.chrome_pid,
            chrome_exited,
            worker_completed,
            proxy_closed,
            cdp_closed,
            profile_removed,
            popups_blocked: telemetry.popups_blocked,
            proxy_requests_allowed,
            proxy_requests_denied,
            fetch_requests_denied: telemetry.fetch_requests_denied,
        };

        if let Some(mut slot) = self.slot.take() {
            slot.release_with_receipt(
                receipt,
                profile_dir,
                profile_identity,
                worker_child,
                failure_reason,
                implicit_drop,
            )
        } else if receipt.is_complete() && failure_reason.is_none() {
            Ok(receipt)
        } else {
            let reason = failure_reason.unwrap_or_else(|| "浏览器清理未完成".into());
            handshake::record_cleanup_diagnostic(
                receipt.task_id.clone(),
                receipt.chrome_pid,
                reason.clone(),
                implicit_drop,
            );
            Err(DestructionError::CleanupFailed { receipt, reason })
        }
    }

    /// Deterministically tear down Chrome, close CDP + filtering proxy, and
    /// verify ephemeral profile deletion (`docs/ROADMAP.md` §3.7).
    /// Returns `Err(DestructionError::CleanupFailed { .. })` if ANY check fails,
    /// retaining the concurrency slot in `pending_cleanup` until recovery succeeds.
    pub fn close_verified(mut self) -> Result<DestructionReceipt, DestructionError> {
        self.teardown_verified_inner(false)
    }

    pub fn execute(&mut self, action: Action, cancel: &AtomicBool) -> Result<Snapshot, String> {
        self.execute_settled(action, cancel)
            .map_err(|e| e.to_string())
    }

    /// Execute an action with explicit `FailedBeforeDispatch` vs `OutcomeUnknown`
    /// settlement semantics (`docs/ROADMAP.md` §3.7, `P1-03`).
    pub fn execute_settled(
        &mut self,
        action: Action,
        cancel: &AtomicBool,
    ) -> Result<Snapshot, ActionError> {
        self.execute_settled_with_budget(action, cancel, None)
    }

    pub(crate) fn execute_settled_with_budget(
        &mut self,
        action: Action,
        cancel: &AtomicBool,
        remaining_active: Option<Duration>,
    ) -> Result<Snapshot, ActionError> {
        if let Some(reason) = self.pipe.violation() {
            self.control.mark_closed();
            return Err(ActionError::Blocked(reason));
        }
        if let Some(rem) = remaining_active
            && rem.is_zero()
        {
            return Err(ActionError::FailedBeforeDispatch(
                crate::inference::WALL_CLOCK_EXCEEDED.into(),
            ));
        }
        let is_mutating = matches!(
            action,
            Action::Navigate(_)
                | Action::Back
                | Action::Click(_)
                | Action::Fill(_, _)
                | Action::PressEnter(_)
                | Action::Scroll { .. }
        );
        let expected_gen = self.control.begin_action(is_mutating)?;
        let budget = remaining_active
            .map(|rem| rem.min(Duration::from_secs(15)))
            .unwrap_or(Duration::from_secs(15));
        let d = Deadline::with_control(cancel, budget, self.control.clone(), expected_gen);
        // Check cancellation/interruption BEFORE consuming selection or mutating
        // any navigation state; NEVER reset outstanding navigation on read-only
        // actions or pre-dispatch cancellations (`P1 #5`).
        d.check().map_err(ActionError::FailedBeforeDispatch)?;

        match action {
            Action::Navigate(raw) => {
                let url = address(&raw).map_err(ActionError::FailedBeforeDispatch)?;
                if let Some(iso) = self.pipe.isolated_guard() {
                    iso.policy
                        .check_cdp_request_url(url.as_str(), true)
                        .map_err(ActionError::FailedBeforeDispatch)?;
                }
                self.navigate_settled(url, &d, expected_gen)
            }
            Action::Read => self
                .snapshot(None, &d)
                .map_err(ActionError::FailedBeforeDispatch),
            Action::ExtractText { max_chars } => {
                let mut snap = self
                    .snapshot(None, &d)
                    .map_err(ActionError::FailedBeforeDispatch)?;
                let cap = max_chars.clamp(1, 16_384);
                if snap.text.chars().count() > cap {
                    snap.text = snap.text.chars().take(cap).collect();
                    snap.truncated = true;
                }
                Ok(snap)
            }
            Action::Scroll { delta_x, delta_y } => {
                self.scroll_settled(delta_x, delta_y, &d, expected_gen)
            }
            Action::WaitFor {
                text_contains,
                timeout_ms,
            } => self
                .wait_for(
                    text_contains.as_deref(),
                    timeout_ms,
                    remaining_active,
                    cancel,
                    expected_gen,
                )
                .map_err(ActionError::FailedBeforeDispatch),
            Action::Back => self.back_settled(&d, expected_gen),
            Action::Click(id) => self.act_settled(id, None, false, &d, expected_gen),
            Action::Fill(id, value) => self.act_settled(id, Some(value), false, &d, expected_gen),
            Action::PressEnter(id) => self.act_settled(id, None, true, &d, expected_gen),
        }
    }

    fn settle_dispatched_result(
        &mut self,
        res: Result<Snapshot, ObserveError>,
        prefix_post_dispatch: bool,
        expected_gen: u64,
    ) -> Result<Snapshot, ActionError> {
        match res {
            Ok(snap) => match self
                .control
                .finish_dispatched_if_uninterrupted(expected_gen)
            {
                Ok(_) => Ok(snap),
                Err(generation) => {
                    self.selection = None;
                    Err(ActionError::OutcomeUnknown {
                        generation,
                        reason: TAKEOVER_INTERRUPTED.into(),
                    })
                }
            },
            Err(obs_err) => {
                self.selection = None;
                match obs_err {
                    ObserveError::ConfirmedTerminal { reason, rejection } => {
                        match self
                            .control
                            .finish_dispatched_if_uninterrupted(expected_gen)
                        {
                            Ok(generation) => {
                                // Correlate and clear ONLY the exact settled rejection
                                // captured atomically with its `loaderId` — never clearing
                                // an independently started loader or newer scheduled nav (`P1 #5`).
                                match rejection {
                                    RejectionKind::None => {}
                                    RejectionKind::ObservedNav(loader) => {
                                        self.pipe.nav_settle_observed_rejection(loader.as_deref());
                                    }
                                    RejectionKind::DirectNavigate(loader) => {
                                        self.pipe.nav_settle_direct_navigate_rejection(
                                            loader.as_deref(),
                                        );
                                    }
                                }
                                let display = ObserveError::ConfirmedTerminal {
                                    reason,
                                    rejection: RejectionKind::None,
                                }
                                .into_display(prefix_post_dispatch);
                                Err(ActionError::PostDispatchRejected {
                                    generation,
                                    reason: display,
                                })
                            }
                            Err(generation) => Err(ActionError::OutcomeUnknown {
                                generation,
                                reason: TAKEOVER_INTERRUPTED.into(),
                            }),
                        }
                    }
                    other => {
                        let generation = self.control.latch_outcome_unknown();
                        Err(ActionError::OutcomeUnknown {
                            generation,
                            reason: other.into_display(prefix_post_dispatch),
                        })
                    }
                }
            }
        }
    }

    fn back_settled(
        &mut self,
        d: &Deadline<'_>,
        expected_gen: u64,
    ) -> Result<Snapshot, ActionError> {
        let nav = self
            .call("Page.getNavigationHistory", json!({}), d)
            .map_err(ActionError::FailedBeforeDispatch)?;
        let previous = nav["currentIndex"]
            .as_u64()
            .and_then(|i| i.checked_sub(1))
            .ok_or_else(|| ActionError::FailedBeforeDispatch("没有可以返回的网页。".into()))?;
        let entry = &nav["entries"][previous as usize];
        let entry_url = address(field(entry, "url").map_err(ActionError::FailedBeforeDispatch)?)
            .map_err(|_| ActionError::FailedBeforeDispatch("没有可以返回的网页。".into()))?;
        if let Some(iso) = self.pipe.isolated_guard() {
            iso.policy
                .check_cdp_request_url(entry_url.as_str(), true)
                .map_err(ActionError::FailedBeforeDispatch)?;
        }
        let scope = entry_url.origin().ascii_serialization();
        if !self.approved.contains(&scope) {
            return Err(ActionError::FailedBeforeDispatch(OTHER_ORIGIN.into()));
        }
        let id = entry["id"]
            .as_i64()
            .ok_or_else(|| ActionError::FailedBeforeDispatch(STALE.into()))?;
        let tree = self
            .call("Page.getFrameTree", json!({}), d)
            .map_err(ActionError::FailedBeforeDispatch)?;
        let frame = &tree["frameTree"]["frame"];
        let main = field(frame, "id")
            .map_err(ActionError::FailedBeforeDispatch)?
            .to_owned();
        let dispatch_res = self.pipe.dispatch_mutating(
            Some(&self.session),
            "Page.navigateToHistoryEntry",
            json!({"entryId": id}),
            d,
            &self.control,
            expected_gen,
            &main,
            |nav| {
                if nav.ready_atomic(frame, None) != NavReady::Ready {
                    return Err(STALE.into());
                }
                Ok(())
            },
        );
        let res = match dispatch_res {
            Ok(_) => {
                self.selection = None;
                self.after_action_typed(Some((id, scope)), d)
            }
            Err(DispatchCallError::BeforeSend(e)) => {
                return Err(ActionError::FailedBeforeDispatch(e));
            }
            Err(DispatchCallError::AfterSend(e)) => {
                self.selection = None;
                Err(ObserveError::Ambiguous {
                    raw_interrupt: e == TAKEOVER_INTERRUPTED || e == CANCELLED || e == TIMEOUT,
                    reason: e,
                })
            }
        };
        self.settle_dispatched_result(res, true, expected_gen)
    }

    fn navigate_settled(
        &mut self,
        url: Url,
        d: &Deadline<'_>,
        expected_gen: u64,
    ) -> Result<Snapshot, ActionError> {
        let tree = self
            .call("Page.getFrameTree", json!({}), d)
            .map_err(ActionError::FailedBeforeDispatch)?;
        let frame = &tree["frameTree"]["frame"];
        let main = field(frame, "id")
            .map_err(ActionError::FailedBeforeDispatch)?
            .to_owned();
        let dispatch_res = self.pipe.dispatch_mutating(
            Some(&self.session),
            "Page.navigate",
            json!({"url": url.as_str()}),
            d,
            &self.control,
            expected_gen,
            &main,
            |nav| {
                if nav.ready_atomic(frame, None) != NavReady::Ready {
                    return Err(STALE.into());
                }
                Ok(())
            },
        );
        let result = match dispatch_res {
            Ok(r) => {
                self.selection = None;
                r
            }
            Err(DispatchCallError::BeforeSend(e)) => {
                return Err(ActionError::FailedBeforeDispatch(e));
            }
            Err(DispatchCallError::AfterSend(e)) => {
                self.selection = None;
                return self.settle_dispatched_result(
                    Err(ObserveError::Ambiguous {
                        raw_interrupt: e == TAKEOVER_INTERRUPTED || e == CANCELLED || e == TIMEOUT,
                        reason: e,
                    }),
                    false,
                    expected_gen,
                );
            }
        };
        let res = (|| -> Result<Snapshot, ObserveError> {
            let ambig = |reason: String| ObserveError::Ambiguous {
                reason,
                raw_interrupt: false,
            };
            // Validate frame identity FIRST before trusting any optional fields.
            let frame_id = field(&result, "frameId").map_err(&ambig)?;
            if frame_id != main {
                return Err(ambig(STALE.into()));
            }
            // Validate every present optional field per CDP `Page.navigate` schema
            // (`loaderId?: string`, `errorText?: string`, `isDownload?: bool`).
            // Legitimate omission is preserved; malformed types fail closed as
            // `OutcomeUnknown` (`P1-01`).
            let loader_id = match result.get("loaderId") {
                None => None,
                Some(v) => match v.as_str().filter(|s| !s.is_empty()) {
                    Some(s) => Some(s),
                    None => return Err(ambig(STALE.into())),
                },
            };
            let error_text = match result.get("errorText") {
                None => None,
                Some(v) => match v.as_str().filter(|s| !s.is_empty()) {
                    Some(s) => Some(s),
                    None => return Err(ambig(STALE.into())),
                },
            };
            let is_download = match result.get("isDownload") {
                None => false,
                Some(v) => match v.as_bool() {
                    Some(b) => b,
                    None => return Err(ambig(STALE.into())),
                },
            };
            if is_download || error_text.is_some() {
                return Err(ObserveError::ConfirmedTerminal {
                    reason: OPEN_FAILED.into(),
                    rejection: RejectionKind::DirectNavigate(loader_id.map(str::to_owned)),
                });
            }
            let target = Destination {
                scope: url.origin().ascii_serialization(),
                loader: loader_id,
            };
            self.snapshot_typed(Some(target), d)
        })();
        self.settle_dispatched_result(res, false, expected_gen)
    }

    fn scroll_settled(
        &mut self,
        delta_x: i32,
        delta_y: i32,
        d: &Deadline<'_>,
        expected_gen: u64,
    ) -> Result<Snapshot, ActionError> {
        let tree = self
            .call("Page.getFrameTree", json!({}), d)
            .map_err(ActionError::FailedBeforeDispatch)?;
        let frame = &tree["frameTree"]["frame"];
        let frame_id = field(frame, "id")
            .map_err(ActionError::FailedBeforeDispatch)?
            .to_owned();
        let world = self
            .call(
                "Page.createIsolatedWorld",
                json!({"frameId": frame_id, "worldName": self.world}),
                d,
            )
            .map_err(ActionError::FailedBeforeDispatch)?;
        let ctx_id = world["executionContextId"]
            .as_u64()
            .ok_or_else(|| ActionError::FailedBeforeDispatch(STALE.into()))?;
        let dx = delta_x.clamp(-4000, 4000);
        let dy = delta_y.clamp(-4000, 4000);
        let reply = match self.pipe.dispatch_mutating(
            Some(&self.session),
            "Runtime.callFunctionOn",
            json!({
                "executionContextId": ctx_id,
                "functionDeclaration": dom::SCROLL,
                "arguments": [{"value": self.scope}, {"value": dx}, {"value": dy}],
                "returnByValue": true
            }),
            d,
            &self.control,
            expected_gen,
            &frame_id,
            |nav| {
                if nav.ready_atomic(frame, None) != NavReady::Ready {
                    return Err(STALE.into());
                }
                Ok(())
            },
        ) {
            Ok(r) => {
                self.selection = None;
                r
            }
            Err(DispatchCallError::BeforeSend(e)) => {
                return Err(ActionError::FailedBeforeDispatch(e));
            }
            Err(DispatchCallError::AfterSend(e)) => {
                self.selection = None;
                let generation = self.control.latch_outcome_unknown();
                return Err(ActionError::OutcomeUnknown {
                    generation,
                    reason: e,
                });
            }
        };
        // Any uncaught JS exception during scroll execution may have occurred
        // AFTER `window.scrollBy` or page scroll listeners ran — settle as
        // `OutcomeUnknown`, NEVER `FailedBeforeDispatch` (`P1 #5`).
        if reply.get("exceptionDetails").is_some() {
            self.selection = None;
            let generation = self.control.latch_outcome_unknown();
            return Err(ActionError::OutcomeUnknown {
                generation,
                reason: STALE.into(),
            });
        }
        let val = &reply["result"]["value"];
        // ONLY explicit `"hidden"` or `false` returned BEFORE `window.scrollBy`
        // proves no scroll mutation occurred. Malformed/unexpected results fail
        // closed as `OutcomeUnknown` (`P1 #5`).
        if val == "hidden" || val == false {
            self.selection = None;
            return match self
                .control
                .finish_dispatched_if_uninterrupted(expected_gen)
            {
                Ok(_) => Err(ActionError::FailedBeforeDispatch(
                    if val == "hidden" { HIDDEN } else { STALE }.into(),
                )),
                Err(generation) => Err(ActionError::OutcomeUnknown {
                    generation,
                    reason: TAKEOVER_INTERRUPTED.into(),
                }),
            };
        }
        let valid_scroll_receipt = val.as_object().is_some_and(|obj| {
            obj.len() == 3
                && obj.get("moved").and_then(Value::as_bool).is_some()
                && obj.get("scrollX").and_then(Value::as_i64).is_some()
                && obj.get("scrollY").and_then(Value::as_i64).is_some()
        });
        if !valid_scroll_receipt {
            self.selection = None;
            let generation = self.control.latch_outcome_unknown();
            return Err(ActionError::OutcomeUnknown {
                generation,
                reason: STALE.into(),
            });
        }
        let obs = self.after_action_typed(None, d);
        self.settle_dispatched_result(obs, true, expected_gen)
    }

    fn wait_for(
        &mut self,
        text_contains: Option<&str>,
        timeout_ms: u64,
        remaining_active: Option<Duration>,
        cancel: &AtomicBool,
        expected_gen: u64,
    ) -> Result<Snapshot, String> {
        let requested_dur = Duration::from_millis(timeout_ms.clamp(50, MAX_WAIT_MS));
        // Enforce absolute remaining-active budget WITHOUT ever clamping UP to 50ms (`R3-P1-10`).
        let effective_dur = match remaining_active {
            Some(rem) => requested_dur.min(rem),
            None => requested_dur,
        };
        if effective_dur.is_zero() {
            return Err(WAIT_TIMEOUT_ERR.into());
        }
        let condition_until = Instant::now() + effective_dur;
        #[cfg(test)]
        {
            self.last_wait_budget = Some(effective_dur);
        }
        let is_pumped = self.pipe.is_pumped();
        loop {
            // Check condition expiry FIRST before takeover interruption (`R9-P1-05`):
            // once `condition_until` has already elapsed, `WAIT_TIMEOUT_ERR` won and
            // MUST NOT be converted into a resumable `TAKEOVER_INTERRUPTED`!
            let now = Instant::now();
            if now >= condition_until {
                return Err(WAIT_TIMEOUT_ERR.into());
            }
            if cancel.load(Ordering::Acquire) {
                return Err(CANCELLED.into());
            }
            if self.control.is_interrupted_since(expected_gen) {
                if Instant::now() >= condition_until {
                    return Err(WAIT_TIMEOUT_ERR.into());
                }
                return Err(TAKEOVER_INTERRUPTED.into());
            }
            // Enforce the exact condition deadline before starting each
            // observation AND before accepting its result (`P1-05`).
            // On `PumpedTransport`, responses are routed by CDP id so aborting a
            // timed-out wait never poisons `self.pipe.closed`; on legacy
            // `DirectTransport`, keep the transport budget intact so the pipe
            // remains usable while still rejecting late matches after expiry.
            let budget = if is_pumped {
                condition_until.saturating_duration_since(now)
            } else {
                Duration::from_secs(15)
            };
            let transport_deadline =
                Deadline::with_control(cancel, budget, self.control.clone(), expected_gen);
            let snap = match self.snapshot(None, &transport_deadline) {
                Ok(s) => s,
                Err(e) => {
                    #[cfg(test)]
                    if let Some(hook) = self.before_wait_err_classify_hook.as_ref() {
                        hook();
                    }
                    if e == TIMEOUT {
                        return Err(WAIT_TIMEOUT_ERR.into());
                    }
                    if e == CANCELLED {
                        return Err(CANCELLED.into());
                    }
                    if let Some(violation) = self.pipe.violation() {
                        self.control.mark_closed();
                        return Err(violation);
                    }
                    // Only treat the probe error as takeover-interrupted when `snapshot()`
                    // ITSELF failed due to takeover/pause AND the condition deadline had not
                    // already elapsed (`R8-P1-05`, `R10-P1-09`) so `WAIT_TIMEOUT` / probe
                    // failures never lose `final_only`!
                    if e == TAKEOVER_INTERRUPTED || e == PAUSED_ERR {
                        if Instant::now() >= condition_until {
                            return Err(WAIT_TIMEOUT_ERR.into());
                        }
                        return Err(TAKEOVER_INTERRUPTED.into());
                    }
                    if cancel.load(Ordering::Acquire) {
                        return Err(CANCELLED.into());
                    }
                    let _ = e;
                    return Err(WAIT_PROBE_FAILED_ERR.into());
                }
            };
            if Instant::now() > condition_until {
                return Err(WAIT_TIMEOUT_ERR.into());
            }
            // Immediately surface login walls instead of polling until timeout (`P1-10`).
            if snap.login_wall_detected {
                return Ok(snap);
            }
            match text_contains {
                None => return Ok(snap),
                Some(needle) if needle.is_empty() || snap.text.contains(needle) => return Ok(snap),
                Some(_) => {
                    let remaining = condition_until.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(WAIT_TIMEOUT_ERR.into());
                    }
                    thread::sleep(remaining.min(Duration::from_millis(50)));
                    #[cfg(test)]
                    if let Some(hook) = self.after_wait_poll_sleep_hook.as_ref() {
                        hook();
                    }
                }
            }
        }
    }

    fn navigate(&mut self, url: Url, d: &Deadline<'_>) -> Result<Snapshot, String> {
        let tree = self.call("Page.getFrameTree", json!({}), d)?;
        let main = field(&tree["frameTree"]["frame"], "id")?;
        self.pipe.nav_watch(main);
        let result = self.call("Page.navigate", json!({"url": url.as_str()}), d)?;
        if result["isDownload"] == true || result["errorText"].is_string() {
            return Err(OPEN_FAILED.into());
        }
        if field(&result, "frameId")? != main {
            return Err(STALE.into());
        }
        let target = Destination {
            scope: url.origin().ascii_serialization(),
            loader: result["loaderId"].as_str(),
        };
        self.snapshot(Some(target), d)
    }

    #[cfg(test)]
    fn after_action(
        &mut self,
        history: Option<(i64, String)>,
        d: &Deadline<'_>,
    ) -> Result<Snapshot, String> {
        self.after_action_typed(history, d)
            .map_err(|e| e.into_display(true))
    }

    fn after_action_typed(
        &mut self,
        history: Option<(i64, String)>,
        d: &Deadline<'_>,
    ) -> Result<Snapshot, ObserveError> {
        let map_wait_err = |e: String| ObserveError::Ambiguous {
            raw_interrupt: e == TAKEOVER_INTERRUPTED || e == CANCELLED || e == TIMEOUT,
            reason: e,
        };
        let settle = Instant::now() + Duration::from_millis(125);
        let target = if let Some((id, scope)) = history {
            loop {
                let nav = self
                    .call("Page.getNavigationHistory", json!({}), d)
                    .map_err(&map_wait_err)?;
                let index = nav["currentIndex"]
                    .as_u64()
                    .ok_or_else(|| ObserveError::Ambiguous {
                        reason: STALE.into(),
                        raw_interrupt: false,
                    })? as usize;
                if nav["entries"][index]["id"] == id {
                    break Some(Destination {
                        scope,
                        loader: None,
                    });
                }
                d.pause().map_err(&map_wait_err)?;
            }
        } else {
            while !self.pipe.nav_changed() && Instant::now() < settle {
                d.pause().map_err(&map_wait_err)?;
                self.call("Page.getFrameTree", json!({}), d)
                    .map_err(&map_wait_err)?;
            }
            None
        };
        self.snapshot_typed(target, d)
    }

    fn act_settled(
        &mut self,
        id: u64,
        value: Option<String>,
        press_enter: bool,
        d: &Deadline<'_>,
        expected_gen: u64,
    ) -> Result<Snapshot, ActionError> {
        let (sel_object, sel_frame, sel_loader, sel_expires, index) = {
            let Some(selection) = self
                .selection
                .as_ref()
                .filter(|v| Instant::now() < v.expires)
            else {
                self.selection = None;
                return Err(ActionError::FailedBeforeDispatch(STALE.into()));
            };
            let want_editable = press_enter || value.is_some();
            let Some(index) = selection
                .elements
                .iter()
                .position(|e| e.id == id && e.editable == want_editable)
            else {
                return Err(ActionError::FailedBeforeDispatch(STALE.into()));
            };
            (
                selection.object.clone(),
                selection.frame.clone(),
                selection.loader.clone(),
                selection.expires,
                index,
            )
        };
        if value
            .as_ref()
            .is_some_and(|v| v.len() > 16384 || v.contains('\0'))
        {
            return Err(ActionError::FailedBeforeDispatch(
                "填写内容过长或含有非法字符。".into(),
            ));
        }
        // Keep `self.selection` intact if cancelled during pre-dispatch frame validation (`P1 #5`).
        let tree = self
            .call("Page.getFrameTree", json!({}), d)
            .map_err(ActionError::FailedBeforeDispatch)?;
        let current = &tree["frameTree"]["frame"];
        if current["id"] != sel_frame
            || current["loaderId"] != sel_loader
            || Instant::now() >= sel_expires
        {
            self.selection = None;
            return Err(ActionError::FailedBeforeDispatch(STALE.into()));
        }
        let args = if press_enter {
            json!([{"value": index}, {"value": null}, {"value": "enter"}])
        } else {
            json!([{"value": index}, {"value": value}])
        };
        // Atomically verify read-only navigation readiness, commit `in_flight_dispatched`
        // ONLY upon transport enqueue / first positive-byte acceptance, and arm
        // `nav.watch` under the same `Navigation` lock (`P1 #5`).
        let dispatch_res = self.pipe.dispatch_mutating(
            Some(&self.session),
            "Runtime.callFunctionOn",
            json!({
                "objectId": sel_object,
                "functionDeclaration": "function(...args){ return this(...args) }",
                "arguments": args,
                "returnByValue": true,
            }),
            d,
            &self.control,
            expected_gen,
            &sel_frame,
            |nav| {
                if nav.ready_atomic(current, None) != NavReady::Ready {
                    return Err(STALE.into());
                }
                Ok(())
            },
        );
        let result = match dispatch_res {
            Ok(response) => {
                self.selection = None;
                if response.get("exceptionDetails").is_some() {
                    let generation = self.control.latch_outcome_unknown();
                    return Err(ActionError::OutcomeUnknown {
                        generation,
                        reason: "操作未确认，请核对网页后再试。".to_owned(),
                    });
                }
                response["result"]["value"].clone()
            }
            Err(DispatchCallError::BeforeSend(e)) => {
                return Err(ActionError::FailedBeforeDispatch(e));
            }
            Err(DispatchCallError::AfterSend(e)) => {
                let reason =
                    if e == TAKEOVER_INTERRUPTED || e == CANCELLED || e == TIMEOUT || e == CLOSED {
                        e
                    } else {
                        "操作未确认，请核对网页后再试。".to_owned()
                    };
                self.selection = None;
                let generation = self.control.latch_outcome_unknown();
                return Err(ActionError::OutcomeUnknown { generation, reason });
            }
        };

        // If page keyboard/focus handlers ALREADY ran and then post-event
        // validation aborted form submission (`"post_dispatch_aborted"`), side
        // effects may have executed in the page — settle as `OutcomeUnknown`
        // (NEVER `FailedBeforeDispatch` — `P1 #4`).
        if result == "post_dispatch_aborted" {
            self.selection = None;
            let generation = self.control.latch_outcome_unknown();
            return Err(ActionError::OutcomeUnknown {
                generation,
                reason: STALE.into(),
            });
        }

        // Pre-mutation DOM rejections (`"hidden"` or `false`) prove the click/fill
        // did NOT execute in the DOM — atomically check interruption and clear
        // `in_flight_dispatched` under one mutex acquisition (`P1 #5`).
        if result == "hidden" || result == false {
            self.selection = None;
            return match self
                .control
                .finish_dispatched_if_uninterrupted(expected_gen)
            {
                Ok(_) => Err(ActionError::FailedBeforeDispatch(
                    if result == "hidden" { HIDDEN } else { STALE }.into(),
                )),
                Err(generation) => Err(ActionError::OutcomeUnknown {
                    generation,
                    reason: TAKEOVER_INTERRUPTED.into(),
                }),
            };
        }

        // Any other non-`true` return (e.g. malformed value) lacks positive proof
        // that DOM mutation did not occur — settle as `OutcomeUnknown` (`P1 #5`).
        if result != true {
            self.selection = None;
            let generation = self.control.latch_outcome_unknown();
            return Err(ActionError::OutcomeUnknown {
                generation,
                reason: STALE.into(),
            });
        }

        // From here on, `invoke()` returned `true`: the DOM mutation HAS executed.
        // Any post-dispatch observation error is typed via `ObserveError` and can
        // NEVER be misclassified as `FailedBeforeDispatch` (`P1-03`).
        let obs = self.after_action_typed(None, d);
        self.settle_dispatched_result(obs, true, expected_gen)
    }

    fn snapshot(
        &mut self,
        target: Option<Destination<'_>>,
        d: &Deadline<'_>,
    ) -> Result<Snapshot, String> {
        self.snapshot_typed(target, d)
            .map_err(|e| e.into_display(false))
    }

    fn snapshot_typed(
        &mut self,
        mut target: Option<Destination<'_>>,
        d: &Deadline<'_>,
    ) -> Result<Snapshot, ObserveError> {
        struct ReadyFrame {
            frame: Value,
            frame_id: String,
            loader_id: String,
            url: Url,
            within_doc_seq: u64,
        }
        enum FrameTreeState {
            Waiting,
            Ready(Box<ReadyFrame>),
        }
        enum CaptureReply {
            Loading,
            Object(String),
        }
        enum SnapshotReply {
            RetrySameDoc,
            Parsed(Box<Snapshot>),
        }

        let map_ambig = |e: String| ObserveError::Ambiguous {
            raw_interrupt: e == TAKEOVER_INTERRUPTED || e == CANCELLED || e == TIMEOUT,
            reason: e,
        };
        let map_classified = |err: pipe::ClassifiedCallError<ObserveError>| match err {
            pipe::ClassifiedCallError::Transport(e) => map_ambig(e),
            pipe::ClassifiedCallError::Semantic(obs) => obs,
        };
        let expected_loader = target.as_ref().and_then(|t| t.loader);
        let classify_rejection = |loader: Option<String>| -> ObserveError {
            // When observing a specific `Navigate` with `expected_loader = Some(exp)`,
            // ONLY a correlated rejection (`loader == Some(exp)`) proves the requested
            // navigation failed terminally — across initial check, `"loading"` retries,
            // and post-capture verification (`P1-02`). Any unrelated loader B or
            // loaderless rejection fails closed as `OutcomeUnknown` while preserving
            // `Navigation`'s unrelated rejection evidence.
            if let Some(exp) = expected_loader
                && loader.as_deref() != Some(exp)
            {
                return ObserveError::Ambiguous {
                    reason: OPEN_FAILED.into(),
                    raw_interrupt: false,
                };
            }
            ObserveError::ConfirmedTerminal {
                reason: OPEN_FAILED.into(),
                rejection: RejectionKind::ObservedNav(loader),
            }
        };
        loop {
            if let Some(reason) = self.pipe.violation() {
                self.control.mark_closed();
                return Err(ObserveError::Ambiguous {
                    reason,
                    raw_interrupt: false,
                });
            }
            let expected_scope = target
                .as_ref()
                .map(|t| t.scope.as_str())
                .unwrap_or(self.scope.as_str())
                .to_owned();
            // Single-pass atomic frame classification under ONE `Navigation` lock (`R16-P1-01`,
            // `R17-P1-01`, `R18-P1-01`): validates navigation rejections and structural identity
            // fields (`id`, `loaderId`) BEFORE accepting `NavReady::Waiting`, so even after a
            // real committed navigation, malformed identity fields NEVER turn into `Waiting` ->
            // `TAKEOVER_INTERRUPTED` and NEVER mutate `current_url` / `approved` prior to check!
            let cached_url_before = self.current_url.clone();
            let ft_drift_observed = std::cell::Cell::new(false);
            let frame_state_res = self.call_classified(
                "Page.getFrameTree",
                json!({}),
                d,
                |tree, nav, nav_at_receipt| {
                    let Some(frame) = tree.get("frameTree").and_then(|ft| ft.get("frame")) else {
                        return Err(ObserveError::Ambiguous {
                            reason: STALE.into(),
                            raw_interrupt: false,
                        });
                    };
                    if let NavReady::Rejected { loader } = nav.ready_atomic(frame, expected_loader)
                    {
                        ft_drift_observed.set(true);
                        return Err(classify_rejection(loader));
                    }
                    // Validate ALL mandatory structural fields (`id`, `loaderId`, `url`, and
                    // optional `unreachableUrl` string type) BEFORE accepting `NavReady::Waiting`
                    // (`R18-P1-01`, `R19-P1-01`), so malformed `Page.getFrameTree` responses
                    // NEVER turn into `Waiting` -> `TAKEOVER_INTERRUPTED` under scheduled nav!
                    let frame_id = field(frame, "id").map_err(&map_ambig)?.to_owned();
                    let loader_id = field(frame, "loaderId").map_err(&map_ambig)?.to_owned();
                    let raw_url = match field(frame, "url") {
                        Ok(u) => u,
                        Err(e) => {
                            ft_drift_observed.set(true);
                            return Err(map_ambig(e));
                        }
                    };
                    match frame.get("unreachableUrl") {
                        None => {}
                        Some(v) if v.as_str().is_some_and(|s| !s.is_empty()) => {
                            if nav_at_receipt.matches_committed_or_initial_frame(
                                &frame_id,
                                &loader_id,
                                expected_loader,
                            ) || nav.matches_committed_or_initial_frame(
                                &frame_id,
                                &loader_id,
                                expected_loader,
                            ) {
                                ft_drift_observed.set(true);
                                return Err(ObserveError::ConfirmedTerminal {
                                    reason: OPEN_FAILED.into(),
                                    rejection: RejectionKind::None,
                                });
                            }
                        }
                        Some(_) => {
                            return Err(ObserveError::Ambiguous {
                                reason: STALE.into(),
                                raw_interrupt: false,
                            });
                        }
                    }
                    if nav_at_receipt.is_established_committed_frame(
                        &frame_id,
                        &loader_id,
                        expected_loader,
                    ) || nav.is_established_committed_frame(
                        &frame_id,
                        &loader_id,
                        expected_loader,
                    ) {
                        let url = match frame_full_address(frame, raw_url) {
                            Ok(u) => u,
                            Err(e) => {
                                ft_drift_observed.set(true);
                                return Err(map_ambig(e));
                            }
                        };
                        if cached_url_before.as_deref() != Some(url.as_str()) {
                            ft_drift_observed.set(true);
                        }
                        if expected_scope != url.origin().ascii_serialization() {
                            ft_drift_observed.set(true);
                            return Err(ObserveError::ConfirmedTerminal {
                                reason: OTHER_ORIGIN.into(),
                                rejection: RejectionKind::None,
                            });
                        }
                    }
                    match nav.ready_atomic(frame, expected_loader) {
                        NavReady::Waiting => Ok(FrameTreeState::Waiting),
                        NavReady::Rejected { loader } => {
                            ft_drift_observed.set(true);
                            Err(classify_rejection(loader))
                        }
                        NavReady::Ready => {
                            if frame
                                .get("unreachableUrl")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty())
                            {
                                ft_drift_observed.set(true);
                                return Err(ObserveError::ConfirmedTerminal {
                                    reason: OPEN_FAILED.into(),
                                    rejection: RejectionKind::None,
                                });
                            }
                            let url = match frame_full_address(frame, raw_url) {
                                Ok(u) => u,
                                Err(e) => {
                                    ft_drift_observed.set(true);
                                    return Err(map_ambig(e));
                                }
                            };
                            if cached_url_before.as_deref() != Some(url.as_str()) {
                                ft_drift_observed.set(true);
                            }
                            if expected_scope != url.origin().ascii_serialization() {
                                ft_drift_observed.set(true);
                                return Err(ObserveError::ConfirmedTerminal {
                                    reason: OTHER_ORIGIN.into(),
                                    rejection: RejectionKind::None,
                                });
                            }
                            let within_doc_seq = nav.within_document_seq();
                            Ok(FrameTreeState::Ready(Box::new(ReadyFrame {
                                frame: frame.clone(),
                                frame_id,
                                loader_id,
                                url,
                                within_doc_seq,
                            })))
                        }
                    }
                },
            );
            if ft_drift_observed.get() {
                self.current_url = None;
                self.current_url_witness = None;
            }
            let frame_state = frame_state_res.map_err(&map_classified)?;
            let (frame, frame_id, loader_id, url, within_doc_seq) = match frame_state {
                FrameTreeState::Waiting => {
                    if let Some(ref witness) = self.current_url_witness {
                        let nav = self
                            .pipe
                            .navigation
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let still_current = match witness {
                            UrlWitness::Observed {
                                frame_id,
                                loader_id,
                                within_doc_seq,
                            } => nav.is_url_witness_still_current(
                                frame_id,
                                loader_id,
                                *within_doc_seq,
                            ),
                            UrlWitness::HumanPreview {
                                within_doc_seq,
                                doc,
                            } => nav.is_human_preview_witness_still_current(
                                *within_doc_seq,
                                doc.as_ref(),
                            ),
                        };
                        if !still_current {
                            drop(nav);
                            self.current_url = None;
                            self.current_url_witness = None;
                        }
                    }
                    d.pause().map_err(&map_ambig)?;
                    continue;
                }
                FrameTreeState::Ready(ready) => {
                    if self.current_url.as_deref() != Some(ready.url.as_str()) {
                        self.current_url = None;
                        self.current_url_witness = None;
                    }
                    self.pipe
                        .navigation
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .record_validated_document(&ready.frame_id, &ready.loader_id);
                    (
                        ready.frame,
                        ready.frame_id,
                        ready.loader_id,
                        ready.url,
                        ready.within_doc_seq,
                    )
                }
            };
            if let Some(target) = target.take() {
                self.scope = target.scope;
            }
            // Classify every subsequent capture-phase CDP call under the `Navigation` lock
            // (`R17-P1-02`) so a navigation rejection observed during `releaseObjectGroup`,
            // `createIsolatedWorld`, or `dom::CAPTURE` can NEVER be discarded and wiped by a
            // later same-document navigation before snapshot parsing!
            self.call_classified(
                "Runtime.releaseObjectGroup",
                json!({"objectGroup": self.world}),
                d,
                |_res, nav, _| {
                    if let NavReady::Rejected { loader } = nav.ready_atomic(&frame, expected_loader)
                    {
                        return Err(classify_rejection(loader));
                    }
                    Ok(())
                },
            )
            .map_err(&map_classified)?;
            let context_id = self
                .call_classified(
                    "Page.createIsolatedWorld",
                    json!({
                        "frameId": frame_id,
                        "worldName": self.world,
                    }),
                    d,
                    |world, nav, _| {
                        if let NavReady::Rejected { loader } =
                            nav.ready_atomic(&frame, expected_loader)
                        {
                            return Err(classify_rejection(loader));
                        }
                        world["executionContextId"].as_u64().ok_or_else(|| {
                            ObserveError::Ambiguous {
                                reason: STALE.into(),
                                raw_interrupt: false,
                            }
                        })
                    },
                )
                .map_err(&map_classified)?;
            let capture = self
                .call_classified(
                    "Runtime.callFunctionOn",
                    json!({
                        "executionContextId": context_id,
                        "objectGroup": self.world,
                        "functionDeclaration": dom::CAPTURE,
                        "arguments": [{"value": self.scope}],
                    }),
                    d,
                    |reply, nav, _| {
                        if let NavReady::Rejected { loader } =
                            nav.ready_atomic(&frame, expected_loader)
                        {
                            return Err(classify_rejection(loader));
                        }
                        // Consume object-bearing semantic CDP exceptions BEFORE any subsequent CDP
                        // invocation (`R13-P1-02`) so a thrown error object with an `objectId`
                        // never enters snapshot invocation where takeover could mask `WAIT_PROBE_FAILED`!
                        if reply.get("exceptionDetails").is_some() {
                            return Err(ObserveError::Ambiguous {
                                reason: STALE.into(),
                                raw_interrupt: false,
                            });
                        }
                        let Some(inner) = reply.get("result").filter(|r| r.is_object()) else {
                            return Err(ObserveError::Ambiguous {
                                reason: STALE.into(),
                                raw_interrupt: false,
                            });
                        };
                        if inner.get("value").and_then(Value::as_str) == Some("hidden") {
                            return Err(ObserveError::Ambiguous {
                                reason: HIDDEN.into(),
                                raw_interrupt: false,
                            });
                        }
                        if inner.get("value").and_then(Value::as_str) == Some("loading") {
                            return Ok(CaptureReply::Loading);
                        }
                        let object = field(inner, "objectId").map_err(&map_ambig)?.to_owned();
                        Ok(CaptureReply::Object(object))
                    },
                )
                .map_err(&map_classified)?;
            let object = match capture {
                CaptureReply::Loading => {
                    d.pause().map_err(&map_ambig)?;
                    continue;
                }
                CaptureReply::Object(obj) => obj,
            };
            // `url` already incorporates validated `urlFragment` (normalized via
            // `frame_full_address`, `R24-P1-03`) for coherent handoff & DOM verification!
            let expected_full_url = url.clone();
            let expected_display = display_address(&url);
            // Single-pass atomic snapshot classification (`R14-P1-02`, `R16-P1-01`, `R23-P1-05`,
            // `R24-P2-01`, `R27-P1-06`): classifies navigation rejections, mandatory internal
            // `full_url` proof, same-document destination drift (both DOM `location.href` and
            // CDP `within_document_seq`), and hidden/stale/malformed payloads BEFORE takeover or
            // transport deadline expiry can discard the classification!
            let drift_observed = std::cell::Cell::new(false);
            let snap_reply_res = self.call_classified(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object,
                    "functionDeclaration": "function(...args){ return this(...args) }",
                    "arguments": [],
                    "returnByValue": true,
                }),
                d,
                |res, nav, _| {
                    if let NavReady::Rejected { loader } = nav.ready_atomic(&frame, expected_loader)
                    {
                        drift_observed.set(true);
                        return Err(classify_rejection(loader));
                    }
                    if res.get("exceptionDetails").is_some() {
                        return Err(ObserveError::Ambiguous {
                            reason: STALE.into(),
                            raw_interrupt: false,
                        });
                    }
                    let Some(val) = res.get("result").and_then(|r| r.get("value")) else {
                        return Err(ObserveError::Ambiguous {
                            reason: STALE.into(),
                            raw_interrupt: false,
                        });
                    };
                    if val == "hidden" {
                        return Err(ObserveError::Ambiguous {
                            reason: HIDDEN.into(),
                            raw_interrupt: false,
                        });
                    }
                    if val["url"] != expected_display {
                        drift_observed.set(true);
                        return Err(ObserveError::Ambiguous {
                            reason: STALE.into(),
                            raw_interrupt: false,
                        });
                    }
                    // Require mandatory internal `full_url` string from DOM capture
                    // (`R24-P2-01`, `R28-P1-05`): missing, wrong-typed, or invalid/oversized
                    // `full_url` invalidates cached destination evidence AND fails closed as
                    // semantic error (`WAIT_PROBE_FAILED` + `final_only`)!
                    let Some(dom_full_raw) = val.get("full_url").and_then(Value::as_str) else {
                        drift_observed.set(true);
                        return Err(ObserveError::Ambiguous {
                            reason: STALE.into(),
                            raw_interrupt: false,
                        });
                    };
                    let mut dom_full = match address(dom_full_raw) {
                        Ok(u) => u,
                        Err(e) => {
                            drift_observed.set(true);
                            return Err(map_ambig(e));
                        }
                    };
                    if dom_full.fragment() == Some("") {
                        dom_full.set_fragment(None);
                    }
                    // Verify same-document navigation stability BOTH via CDP
                    // `within_document_seq` AND via the validated DOM-bound `full_url`
                    // (`R23-P1-05`, `R27-P1-06`), recording observed drift immediately so even
                    // if transport `deadline.check()` expires right after `classify`, `current_url`
                    // is STILL invalidated before returning `TIMEOUT`!
                    if nav.within_document_seq() != within_doc_seq || dom_full != expected_full_url
                    {
                        drift_observed.set(true);
                        return Ok(SnapshotReply::RetrySameDoc);
                    }
                    let parsed = parse_snapshot(val.clone()).map_err(&map_ambig)?;
                    Ok(SnapshotReply::Parsed(Box::new(parsed)))
                },
            );
            if drift_observed.get() {
                self.current_url = None;
                self.current_url_witness = None;
            }
            let snap_reply = snap_reply_res.map_err(&map_classified)?;
            let page = match snap_reply {
                SnapshotReply::RetrySameDoc => {
                    // Observed same-document navigation drift disproves cached handoff URL
                    // currency (`R26-P1-07`): invalidate immediately before retry/timeout!
                    self.current_url = None;
                    self.current_url_witness = None;
                    d.pause().map_err(&map_ambig)?;
                    continue;
                }
                SnapshotReply::Parsed(p) => *p,
            };
            #[cfg(test)]
            if let Some(hook) = self.before_final_snapshot_nav_check_hook.as_ref() {
                hook();
            }
            // Exhaustive final navigation check after payload validation (`R16-P1-02`,
            // `R23-P1-05`): ONLY `NavReady::Ready` WITH an unchanged `within_document_seq` may
            // publish a successful snapshot + handoff URL; any concurrent `NavReady::Rejected`
            // is classified with its captured loader identity into `OutcomeUnknown`/`ConfirmedTerminal`!
            match self
                .pipe
                .nav_ready_with_within_doc_seq(&frame, expected_loader)
            {
                (NavReady::Ready, seq) if seq == within_doc_seq => {}
                (NavReady::Ready | NavReady::Waiting, _) => {
                    self.current_url = None;
                    self.current_url_witness = None;
                    d.pause().map_err(&map_ambig)?;
                    continue;
                }
                (NavReady::Rejected { loader }, _) => {
                    self.current_url = None;
                    self.current_url_witness = None;
                    d.check_cancel_or_timeout().map_err(&map_ambig)?;
                    return Err(classify_rejection(loader));
                }
            }
            d.check().map_err(&map_ambig)?;
            self.current_url = Some(expected_full_url.into());
            self.current_url_witness = Some(UrlWitness::Observed {
                frame_id: frame_id.clone(),
                loader_id: loader_id.clone(),
                within_doc_seq,
            });
            self.approved.insert(self.scope.clone());
            self.selection = Some(Selection {
                object,
                frame: frame_id,
                loader: loader_id,
                expires: Instant::now() + TTL,
                elements: page.elements.clone(),
            });
            return Ok(page);
        }
    }

    #[cfg(test)]
    pub(crate) fn dispatch_human_mutating_direct_for_test(
        &mut self,
        expected_generation: u64,
        deadline_until: Instant,
        cancel: &AtomicBool,
    ) -> Result<Value, String> {
        let d = Deadline::with_human_control(
            cancel,
            deadline_until,
            self.control.clone(),
            expected_generation,
        );
        self.pipe
            .dispatch_human_mutating(
                Some(&self.session),
                "Input.dispatchMouseEvent",
                json!({"type": "mousePressed", "x": 1.0, "y": 1.0, "button": "left", "clickCount": 1}),
                &d,
                &self.control,
                expected_generation,
            )
            .map_err(|e| match e {
                DispatchCallError::BeforeSend(m) | DispatchCallError::AfterSend(m) => m,
            })
    }

    #[cfg(test)]
    pub(crate) fn set_before_try_recv_hook_for_test(&mut self, hook: Option<pipe::PumpRecvHook>) {
        self.pipe.set_before_try_recv_hook(hook);
    }

    #[cfg(test)]
    pub(crate) fn set_after_empty_before_deadline_hook_for_test(
        &mut self,
        hook: Option<pipe::PumpRecvHook>,
    ) {
        self.pipe.set_after_empty_before_deadline_hook(hook);
    }

    #[cfg(test)]
    pub(crate) fn set_after_recv_hook_for_test(&mut self, hook: Option<pipe::PumpRecvHook>) {
        self.pipe.set_after_recv_hook(hook);
    }

    #[cfg(test)]
    pub(crate) fn set_after_classify_hook_for_test(&mut self, hook: Option<pipe::PumpRecvHook>) {
        self.pipe.set_after_classify_hook(hook);
    }

    #[cfg(test)]
    pub(crate) fn set_before_wait_err_classify_hook_for_test(&mut self, hook: Option<WaitErrHook>) {
        self.before_wait_err_classify_hook = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_after_wait_poll_sleep_hook_for_test(&mut self, hook: Option<WaitErrHook>) {
        self.after_wait_poll_sleep_hook = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_before_final_snapshot_nav_check_hook_for_test(
        &mut self,
        hook: Option<WaitErrHook>,
    ) {
        self.before_final_snapshot_nav_check_hook = hook;
    }

    #[cfg(test)]
    pub(crate) fn navigation_handle_for_test(&self) -> TestNavigationHandle {
        TestNavigationHandle(self.pipe.navigation.clone())
    }

    #[cfg(test)]
    pub(crate) fn new_synthetic_for_test(
        cmd_tx: std::sync::mpsc::Sender<pipe::PumpCmd>,
        selection_element: Option<Element>,
    ) -> Self {
        let mut approved = HashSet::new();
        approved.insert("https://example.com".to_owned());
        Self {
            pipe: Pipe::new_synthetic_pumped(cmd_tx),
            proxy: None,
            slot: None,
            profile_kind: IsolationProfile::PublicHeadless,
            context_id: "ctx-test".into(),
            session: "sess-test".into(),
            target_id: "target-test".into(),
            scope: "https://example.com".into(),
            current_url: Some("https://example.com/".into()),
            current_url_witness: None,
            approved,
            world: "world-test".into(),
            selection: selection_element.map(|el| Selection {
                object: "obj-1".into(),
                frame: "frame-top".into(),
                loader: "loader-1".into(),
                expires: Instant::now() + Duration::from_secs(60),
                elements: vec![el],
            }),
            control: ControlCore::new(),
            verified_closed: true,
            #[cfg(test)]
            before_wait_err_classify_hook: None,
            #[cfg(test)]
            after_wait_poll_sleep_hook: None,
            #[cfg(test)]
            last_wait_budget: None,
            #[cfg(test)]
            before_final_snapshot_nav_check_hook: None,
        }
    }

    #[cfg(all(test, windows))]
    fn new_synthetic_direct_for_test(
        tx: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
        selection_element: Option<Element>,
    ) -> (Self, std::fs::File) {
        let (pipe, recv_writer) = Pipe::new_synthetic_direct(tx);
        let mut approved = HashSet::new();
        approved.insert("https://example.com".to_owned());
        (
            Self {
                pipe,
                proxy: None,
                slot: None,
                profile_kind: IsolationProfile::HeadedUser,
                context_id: "ctx-test".into(),
                session: "sess-test".into(),
                target_id: "target-test".into(),
                scope: "https://example.com".into(),
                approved,
                world: "world-test".into(),
                selection: selection_element.map(|el| Selection {
                    object: "obj-1".into(),
                    frame: "frame-top".into(),
                    loader: "loader-1".into(),
                    expires: Instant::now() + Duration::from_secs(60),
                    elements: vec![el],
                }),
                control: ControlCore::new(),
                current_url: None,
                current_url_witness: None,
                verified_closed: true,
                #[cfg(test)]
                before_wait_err_classify_hook: None,
                #[cfg(test)]
                after_wait_poll_sleep_hook: None,
                #[cfg(test)]
                last_wait_budget: None,
                #[cfg(test)]
                before_final_snapshot_nav_check_hook: None,
            },
            recv_writer,
        )
    }

    #[cfg(test)]
    pub(crate) fn has_selection_for_test(&self) -> bool {
        self.selection.is_some()
    }

    #[cfg(test)]
    pub(crate) fn inject_cdp_event_for_test(&mut self, frame: Value) -> Result<(), String> {
        self.pipe.inject_event_for_test(frame)
    }

    #[cfg(test)]
    pub(crate) fn target_id_for_test(&self) -> &str {
        &self.target_id
    }

    #[cfg(test)]
    pub(crate) fn profile_dir_for_test(&self) -> std::path::PathBuf {
        self.pipe.profile().to_path_buf()
    }

    #[cfg(test)]
    pub(crate) fn spawn_extra_page_target_for_test(
        &mut self,
        url: &str,
        cancel: &AtomicBool,
    ) -> Result<String, String> {
        let d = Deadline::new(cancel);
        let tab = self.pipe.request(
            None,
            "Target.createTarget",
            json!({"url": url, "browserContextId": self.context_id}),
            &d,
        )?;
        Ok(field(&tab, "targetId")?.to_owned())
    }

    #[cfg(test)]
    pub(crate) fn chrome_spawn_attempts_for_test() -> u64 {
        Pipe::spawn_attempts()
    }

    #[cfg(test)]
    pub(crate) fn live_page_target_ids_for_test(
        &mut self,
        cancel: &AtomicBool,
    ) -> Result<Vec<String>, String> {
        let d = Deadline::new(cancel);
        let res = self
            .pipe
            .request(None, "Target.getTargets", json!({}), &d)?;
        Ok(res["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] == "page")
            .filter_map(|t| t["targetId"].as_str().map(str::to_owned))
            .collect())
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        if !self.verified_closed {
            // Share the exact same verified teardown path on implicit drop so
            // cleanup failures retain pending-cleanup slots and record bounded
            // observable diagnostics rather than being silently discarded (`P0-02`).
            let _ = self.teardown_verified_inner(true);
        }
    }
}

fn parse_snapshot(data: Value) -> Result<Snapshot, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let text = data["text"].as_str().ok_or(STALE)?;
    let title = data["title"].as_str().ok_or(STALE)?;
    let elements = data["elements"]
        .as_array()
        .filter(|r| r.len() <= 64)
        .ok_or(STALE)?;
    if title.len() > 1024 || text.len() > 65536 {
        return Err(STALE.into());
    }
    let mut page = Snapshot {
        url: display_address(&address(field(&data, "url")?)?),
        title: title.into(),
        text: text.into(),
        truncated: data["truncated"].as_bool().ok_or(STALE)?,
        login_wall_detected: data["login_wall"].as_bool().unwrap_or(false),
        elements: Vec::with_capacity(elements.len()),
    };
    for row in elements {
        let label = field(row, "label")?;
        if label.len() > 256 {
            return Err(STALE.into());
        }
        let editable = row["editable"].as_bool().ok_or(STALE)?;
        let action_scope = match row.get("action_scope").and_then(Value::as_str) {
            Some("public_nav_click") => ElementActionScope::PublicNavClick,
            Some("public_search_input") => ElementActionScope::PublicSearchInput,
            Some("public_search_submit") => ElementActionScope::PublicSearchSubmit,
            _ => ElementActionScope::Restricted,
        };
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| STALE)?;
        page.elements.push(Element {
            id,
            label: label.into(),
            editable,
            action_scope,
        });
    }
    Ok(page)
}
