//! Unified Phase 2B Task Coordinator, Capability Policy, Tool Runtime, and
//! Task-Isolated Evidence Store (`docs/ROADMAP.md` §§3.1, 3.3, 3.6–3.7, §4 Phase 2B).
//!
//! Shared across Main Window, Mini Quick Chat, and Chrome Sidepanel while
//! preserving v1 extension protocol compatibility.

pub(crate) mod events;
pub(crate) mod evidence;
pub(crate) mod policy;
pub(crate) mod runtime;
#[cfg(test)]
mod tests;

pub(crate) use events::{TaskEvent, TaskStatus, TaskStep, TaskView};
pub(crate) use evidence::{EvidenceEntry, EvidenceStore, VerificationState};
pub(crate) use policy::{
    OpenUrlHandoff, RouteDecision, RouteInput, TaskMode, TrustDomain, sanitize_display_url_str,
    validate_public_https_url,
};

use crate::{
    browser::{
        BrowserControlState, BrowserController,
        handshake::{DestructionError, DestructionReceipt, IsolationProfile},
        proxy::EgressPolicy,
    },
    host::research::ResearchSurface,
    store::taints::TaintSet,
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const MAX_RETAINED_TASKS: usize = 64;
const MAX_EVENTS_PER_TASK: usize = 128;
const MAX_STEPS_PER_TASK: usize = 64;

/// Synchronized state for a single generation-bound `Resume` attempt (`P1-06`).
#[derive(Clone, Debug)]
pub(crate) enum ResumeAttemptState {
    Pending,
    InProgress,
    Committed(u64),
    Failed(Option<u64>, String),
    Expired(Option<u64>),
}

pub(crate) struct ResumeAttempt {
    pub(crate) expected_generation: u64,
    pub(crate) deadline: Instant,
    pub(crate) state: Mutex<ResumeAttemptState>,
    pub(crate) condvar: Condvar,
}

impl ResumeAttempt {
    fn new(expected_generation: u64, deadline: Instant) -> Self {
        Self {
            expected_generation,
            deadline,
            state: Mutex::new(ResumeAttemptState::Pending),
            condvar: Condvar::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn begin_verification(&self) -> Result<(), String> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*st, ResumeAttemptState::Pending) {
            return Err("恢复请求已超时或已被覆盖。".into());
        }
        if Instant::now() >= self.deadline {
            *st = ResumeAttemptState::Expired(None);
            self.condvar.notify_all();
            return Err("恢复请求已超时失效，保持人工接管状态。".into());
        }
        *st = ResumeAttemptState::InProgress;
        Ok(())
    }

    pub(crate) fn fail_if_active(&self, reason: String) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(
            *st,
            ResumeAttemptState::Pending | ResumeAttemptState::InProgress
        ) {
            *st = ResumeAttemptState::Failed(None, reason);
            self.condvar.notify_all();
        }
    }
}

/// Control command sent from `TaskCoordinator` to a live isolated browser worker.
pub(crate) enum ControlCmd {
    #[cfg_attr(not(test), allow(dead_code))]
    Resume {
        attempt: Arc<ResumeAttempt>,
        acknowledge_outcome_unknown: bool,
    },
    HumanInteract {
        action: crate::browser::HumanInteraction,
        expected_generation: u64,
        deadline: Instant,
        reply: mpsc::SyncSender<Result<crate::browser::HumanTargetView, String>>,
    },
    StopAndDestroy,
}

/// Separate read-only preview request queued out-of-band from `ControlCmd` (`P1-01`),
/// guaranteeing read-only preview draining can NEVER consume, reorder, or drop live
/// `HumanInteract`, `Resume`, or `StopAndDestroy` commands on `control_rx`.
pub(crate) struct ReadonlyPreviewRequest {
    pub(crate) expected_generation: u64,
    pub(crate) deadline: Instant,
    pub(crate) reply: mpsc::SyncSender<Result<crate::browser::HumanTargetView, String>>,
}

/// Atomic decision returned when an isolated worker's model loop finishes normally
/// (`R5-P1-04`): ensures human Pause/Take Over NEVER races against terminal teardown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TeardownClaim {
    ProceedToTeardown,
    HumanControlActive,
    StopOrUncertain,
}

/// Shared multi-waiter teardown state (`P1-11`):
/// distinguishes confirmed absence of browser resources (`NoBrowserResource`) from
/// missing/crashed worker teardown (`MissingReceipt` -> `CleanupFailed`).
#[derive(Clone, Debug)]
pub(crate) enum TeardownState {
    NoBrowserResource,
    Pending,
    Settled(Result<DestructionReceipt, DestructionError>),
    MissingReceipt(String),
}

/// Shared publisher handle owned by an isolated browser worker to broadcast one
/// authoritative teardown outcome to any number of concurrent `stop_and_destroy` waiters.
#[derive(Clone)]
pub(crate) struct TeardownNotifier {
    inner: Arc<(Mutex<TeardownState>, Condvar)>,
}

enum TeardownWaitOutcome {
    NoResource,
    Settled(Result<DestructionReceipt, DestructionError>),
    MissingReceipt(String),
    WaiterTimedOut(String),
}

impl TeardownNotifier {
    fn new(initial: TeardownState) -> Self {
        Self {
            inner: Arc::new((Mutex::new(initial), Condvar::new())),
        }
    }

    pub(crate) fn settle_receipt(&self, receipt: Result<DestructionReceipt, DestructionError>) {
        let (lock, cvar) = &*self.inner;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(
            *st,
            TeardownState::Pending | TeardownState::NoBrowserResource
        ) {
            *st = TeardownState::Settled(receipt);
            cvar.notify_all();
        }
    }

    pub(crate) fn mark_no_browser_spawned(&self) {
        let (lock, cvar) = &*self.inner;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*st, TeardownState::Pending) {
            *st = TeardownState::NoBrowserResource;
            cvar.notify_all();
        }
    }

    pub(crate) fn mark_missing_receipt(&self, reason: impl Into<String>) {
        let (lock, cvar) = &*self.inner;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*st, TeardownState::Pending) {
            *st = TeardownState::MissingReceipt(reason.into());
            cvar.notify_all();
        }
    }

    pub(crate) fn has_pending_teardown(&self) -> bool {
        let (lock, _) = &*self.inner;
        let st = lock.lock().unwrap_or_else(|e| e.into_inner());
        matches!(*st, TeardownState::Pending)
    }

    fn wait_settled(&self, timeout: Duration) -> TeardownWaitOutcome {
        let (lock, cvar) = &*self.inner;
        let deadline = Instant::now() + timeout;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match &*st {
                TeardownState::NoBrowserResource => return TeardownWaitOutcome::NoResource,
                TeardownState::Settled(res) => return TeardownWaitOutcome::Settled(res.clone()),
                TeardownState::MissingReceipt(reason) => {
                    return TeardownWaitOutcome::MissingReceipt(reason.clone());
                }
                TeardownState::Pending => {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        return TeardownWaitOutcome::WaiterTimedOut(
                            "等待独立无头浏览器确定性销毁回执超时（CleanupFailed）。".into(),
                        );
                    }
                    let (next, _) = cvar
                        .wait_timeout(st, rem.min(Duration::from_millis(50)))
                        .unwrap_or_else(|e| e.into_inner());
                    st = next;
                }
            }
        }
    }
}

fn empty_failed_receipt(task_id: &str) -> DestructionReceipt {
    DestructionReceipt {
        task_id: task_id.to_owned(),
        profile: IsolationProfile::PublicHeadless,
        chrome_pid: 0,
        chrome_exited: false,
        worker_completed: false,
        proxy_closed: false,
        cdp_closed: false,
        profile_removed: false,
        popups_blocked: 0,
        proxy_requests_allowed: 0,
        proxy_requests_denied: 0,
        fetch_requests_denied: 0,
    }
}

/// Handle returned when registering a new task with `TaskCoordinator`.
#[derive(Clone)]
pub(crate) struct TaskHandle {
    pub(crate) task_id: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) cancel: Arc<AtomicBool>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) task_generation: u64,
}

type EventSink = Arc<dyn Fn(TaskEvent) + Send + Sync>;

/// Per-task serialized FIFO publisher (`R5-P2-04`, `R5-P2-05`):
/// Events are enqueued while holding `CoordinatorInner` (matching exact state transition
/// order), then drained outside `CoordinatorInner` under `deliver_lock` so concurrent
/// callers NEVER invert publication order across threads!
struct PublisherState {
    sink: Option<EventSink>,
    queue: VecDeque<TaskEvent>,
    stream_ended: bool,
}

struct TaskEventPublisher {
    state: Mutex<PublisherState>,
    deliver_lock: Mutex<()>,
}

impl TaskEventPublisher {
    fn new(sink: Option<EventSink>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PublisherState {
                sink,
                queue: VecDeque::new(),
                stream_ended: false,
            }),
            deliver_lock: Mutex::new(()),
        })
    }

    fn enqueue(&self, event: TaskEvent) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.sink.is_some() && !st.stream_ended {
            st.queue.push_back(event);
        }
    }

    fn close_stream(&self, task_id: &str) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.stream_ended {
            st.stream_ended = true;
            if st.sink.is_some() {
                st.queue.push_back(TaskEvent::StreamEnded {
                    task_id: task_id.to_owned(),
                });
            }
        }
    }

    fn clear_sink(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.sink = None;
        st.queue.clear();
        st.stream_ended = true;
    }

    fn drain(&self) {
        let _guard = self.deliver_lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let next = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(ev) = st.queue.pop_front() else {
                    if st.stream_ended {
                        st.sink = None;
                    }
                    break;
                };
                let sink = st.sink.clone();
                if st.stream_ended && st.queue.is_empty() {
                    st.sink = None;
                }
                (sink, ev)
            };
            if let (Some(cb), ev) = next {
                cb(ev);
            }
        }
    }
}

struct TaskRecord {
    task_id: String,
    thread_id: String,
    surface: ResearchSurface,
    mode: TaskMode,
    domain: TrustDomain,
    status: TaskStatus,
    control_state: BrowserControlState,
    task_generation: u64,
    cancel: Arc<AtomicBool>,
    controller: Option<BrowserController>,
    control_tx: Option<mpsc::Sender<ControlCmd>>,
    readonly_preview_queue: VecDeque<ReadonlyPreviewRequest>,
    teardown: TeardownNotifier,
    teardown_claimed: bool,
    pending_resume: Option<Arc<ResumeAttempt>>,
    current_url: Option<String>,
    current_display_url: Option<String>,
    url_revision: u64,
    egress_policy: EgressPolicy,
    in_flight_mutating_tool: Option<String>,
    outcome_unknown: bool,
    outcome_unknown_generation: Option<u64>,
    login_wall_detected: bool,
    cleanup_failed: bool,
    cleanup_error: Option<String>,
    last_control_error: Option<String>,
    human_view: Option<crate::browser::HumanTargetView>,
    takeover_view_open: bool,
    stop_requested: bool,
    destroyed: bool,
    destruction_finalized: bool,
    terminalized: bool,
    finished_emitted: bool,
    steps: Vec<TaskStep>,
    events: VecDeque<TaskEvent>,
    publisher: Arc<TaskEventPublisher>,
    created_seq: u64,
    updated_seq: u64,
}

impl TaskRecord {
    fn to_view(&self, evidence: Vec<EvidenceEntry>) -> TaskView {
        let resume_pending = self.pending_resume.as_ref().is_some_and(|att| {
            matches!(
                *att.state.lock().unwrap_or_else(|e| e.into_inner()),
                ResumeAttemptState::Pending | ResumeAttemptState::InProgress
            )
        });
        TaskView {
            task_id: self.task_id.clone(),
            thread_id: self.thread_id.clone(),
            surface: self.surface,
            mode: self.mode,
            domain: self.domain,
            status: self.status,
            control_state: self.control_state,
            task_generation: self.task_generation,
            url_revision: self.url_revision,
            current_display_url: self.current_display_url.clone(),
            outcome_unknown: self.outcome_unknown,
            live_human_control: !self.terminalized
                && !self.destroyed
                && !self.stop_requested
                && self.control_state == BrowserControlState::HumanControlled,
            takeover_view_open: !self.terminalized
                && !self.destroyed
                && !self.stop_requested
                && self.control_state == BrowserControlState::HumanControlled
                && self.takeover_view_open,
            login_wall_detected: self.login_wall_detected,
            cleanup_failed: self.cleanup_failed,
            cleanup_error: self.cleanup_error.clone(),
            resume_pending,
            last_control_error: self.last_control_error.clone(),
            human_view: self.human_view.clone(),
            steps: self.steps.clone(),
            evidence,
        }
    }

    /// Centralized uncertainty latch ensuring `task.outcome_unknown` and
    /// `TaskStatus::OutcomeUnknown` can NEVER diverge (`P0-03`).
    fn latch_outcome_unknown_state(&mut self, generation: Option<u64>) {
        if let Some(g) = generation {
            self.task_generation = self.task_generation.max(g);
        }
        self.outcome_unknown = true;
        self.outcome_unknown_generation = Some(self.task_generation);
        self.status = TaskStatus::OutcomeUnknown;
    }

    fn clear_pending_resume(&mut self, reason: &str) {
        if let Some(att) = self.pending_resume.take() {
            att.fail_if_active(reason.to_owned());
        }
    }

    /// Canonical atomic URL publication (`R9-P1-04`, `R23-P1-06`):
    /// validates `full_url` against `self.egress_policy` and ALWAYS clears `self.current_url`
    /// when validation fails or URL is absent, so a new `url_revision` can NEVER retain an
    /// obsolete handoff destination!
    fn publish_url_locked(&mut self, full_url: Option<&str>, fallback_display: Option<&str>) {
        if let Some(raw) = full_url {
            let display = sanitize_display_url_str(raw);
            if let Ok((parsed, validated_display)) =
                validate_public_https_url(raw, &self.egress_policy)
            {
                self.current_url = Some(parsed.into());
                self.current_display_url = Some(validated_display);
            } else {
                self.current_url = None;
                self.current_display_url = Some(display);
            }
        } else {
            self.current_url = None;
            self.current_display_url = fallback_display
                .filter(|d| !d.is_empty() && *d != "about:blank")
                .map(str::to_owned);
        }
        self.url_revision = self.url_revision.saturating_add(1);
    }

    fn record_event(&mut self, event: TaskEvent) {
        if self.events.len() >= MAX_EVENTS_PER_TASK {
            self.events.pop_front();
        }
        self.events.push_back(event.clone());
        self.publisher.enqueue(event);
    }
}

fn drain_publisher(publisher: Option<Arc<TaskEventPublisher>>) {
    if let Some(pub_ref) = publisher {
        pub_ref.drain();
    }
}

#[cfg(test)]
pub(crate) type PostWaitHook = Arc<dyn Fn(&str, &str) + Send + Sync>;

#[derive(Default)]
struct CoordinatorInner {
    tasks: HashMap<String, TaskRecord>,
    evidence: EvidenceStore,
    next_step_id: u64,
    seq: u64,
    #[cfg(test)]
    post_wait_hook: Option<PostWaitHook>,
}

impl CoordinatorInner {
    fn bump_seq(&mut self) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.seq
    }

    /// Evict terminal task records AND their `EvidenceStore` partitions atomically
    /// together, NEVER evicting active (`Running` / `Paused` / `HumanTakeover`)
    /// tasks or tasks with unfinalized browser teardown (`P1-14`, `R3-P1-05`).
    fn prune_completed(&mut self) {
        while self.tasks.len() > MAX_RETAINED_TASKS {
            let candidate = self
                .tasks
                .iter()
                .filter(|(_, t)| {
                    !t.status.is_active()
                        && !t.teardown.has_pending_teardown()
                        && (t.destruction_finalized || t.domain != TrustDomain::IsolatedCdp)
                        && t.finished_emitted
                })
                .min_by_key(|(_, t)| t.updated_seq)
                .map(|(id, _)| id.clone());
            let Some(id) = candidate else {
                break;
            };
            self.tasks.remove(&id);
            self.evidence.remove_task(&id);
        }
    }
}

/// Thread-safe unified coordinator managing task lifecycles, modes, atomic
/// `Pause` / `Take Over Same Target` / `Open URL in Browser` / `Stop & Destroy`,
/// taint-set isolation, and structured events (`docs/ROADMAP.md` §§3.1, 3.7, §4 Phase 2B).
#[derive(Clone, Default)]
pub(crate) struct TaskCoordinator {
    inner: Arc<Mutex<CoordinatorInner>>,
}

impl TaskCoordinator {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Instance-scoped post-wait test hook (`R14-P2-02`): avoids process-global static state
    /// and drops the coordinator mutex BEFORE invoking the callback so concurrent tests never
    /// interfere with or deadlock one another.
    #[cfg(test)]
    pub(crate) fn set_post_wait_hook_for_test(&self, hook: Option<PostWaitHook>) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .post_wait_hook = hook;
    }

    #[cfg(test)]
    pub(crate) fn invoke_post_wait_hook_for_test(&self, task_id: &str, tool_name: &str) {
        let hook = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .post_wait_hook
            .clone();
        if let Some(f) = hook {
            f(task_id, tool_name);
        }
    }

    /// Clear all per-task UI event sinks (e.g. when `Workspace` releases or quits).
    pub(crate) fn clear_event_sinks(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for task in inner.tasks.values_mut() {
            task.publisher.clear_sink();
        }
    }

    /// Register a new isolated task partition. Every task receives a unique `task_id`,
    /// dedicated `EvidenceStore` bucket, independent `TaintSet`, and independent `cancel`.
    #[cfg(test)]
    pub(crate) fn start_task(
        &self,
        thread_id: impl Into<String>,
        surface: ResearchSurface,
        mode: TaskMode,
        domain: TrustDomain,
        initial_taints: &TaintSet,
        cancel: Option<Arc<AtomicBool>>,
    ) -> TaskHandle {
        self.start_task_with_sink(
            thread_id,
            surface,
            mode,
            domain,
            initial_taints,
            cancel,
            None,
        )
    }

    /// Register a new isolated task partition with an optional UI event sink attached
    /// BEFORE `TaskStarted` is recorded so the sink never misses `TaskStarted` (`P1-18`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_task_with_sink(
        &self,
        thread_id: impl Into<String>,
        surface: ResearchSurface,
        mode: TaskMode,
        domain: TrustDomain,
        initial_taints: &TaintSet,
        cancel: Option<Arc<AtomicBool>>,
        event_sink: Option<EventSink>,
    ) -> TaskHandle {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task_id = format!("task-{}", uuid::Uuid::new_v4());
        let thread_id = thread_id.into();
        let cancel = cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let seq = inner.bump_seq();
        inner
            .evidence
            .init_task(&task_id, &thread_id, initial_taints);

        let publisher = TaskEventPublisher::new(event_sink);
        let mut rec = TaskRecord {
            task_id: task_id.clone(),
            thread_id: thread_id.clone(),
            surface,
            mode,
            domain,
            status: TaskStatus::Running,
            control_state: BrowserControlState::AgentControlled,
            task_generation: 1,
            cancel: cancel.clone(),
            controller: None,
            control_tx: None,
            readonly_preview_queue: VecDeque::new(),
            teardown: TeardownNotifier::new(TeardownState::NoBrowserResource),
            teardown_claimed: false,
            pending_resume: None,
            current_url: None,
            current_display_url: None,
            url_revision: 0,
            egress_policy: EgressPolicy::Public,
            in_flight_mutating_tool: None,
            outcome_unknown: false,
            outcome_unknown_generation: None,
            login_wall_detected: false,
            cleanup_failed: false,
            cleanup_error: None,
            last_control_error: None,
            human_view: None,
            takeover_view_open: false,
            stop_requested: false,
            destroyed: false,
            destruction_finalized: false,
            terminalized: false,
            finished_emitted: false,
            steps: Vec::new(),
            events: VecDeque::new(),
            publisher: publisher.clone(),
            created_seq: seq,
            updated_seq: seq,
        };
        let event = TaskEvent::TaskStarted {
            task_id: task_id.clone(),
            thread_id,
            surface,
            mode,
            domain,
            task_generation: 1,
        };
        rec.record_event(event);
        inner.tasks.insert(task_id.clone(), rec);
        inner.prune_completed();
        drop(inner);
        drain_publisher(Some(publisher));

        TaskHandle {
            task_id,
            cancel,
            task_generation: 1,
        }
    }

    /// Pre-register the worker's control channel and shared multi-waiter teardown
    /// notifier BEFORE spawning Chrome so any number of concurrent `stop_and_destroy`
    /// callers wait deterministically for teardown (`docs/ROADMAP.md` §3.7, `P1-11`).
    pub(crate) fn register_worker_channels(
        &self,
        task_id: &str,
        control_tx: mpsc::Sender<ControlCmd>,
    ) -> Result<TeardownNotifier, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task = inner
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| "任务不存在。".to_owned())?;
        if task.stop_requested
            || task.destroyed
            || task.terminalized
            || task.cancel.load(Ordering::Acquire)
        {
            return Err("任务已停止。".into());
        }
        let notifier = TeardownNotifier::new(TeardownState::Pending);
        task.control_tx = Some(control_tx);
        task.teardown = notifier.clone();
        Ok(notifier)
    }

    /// Atomically attach an opened isolated `BrowserController` to the task.
    /// If `stop_and_destroy` or cancellation raced ahead during Chrome launch, immediately
    /// returns `Err` so the caller tears down the newly spawned Chrome via `close_verified()`.
    /// If `pause` or `take_over` raced ahead during launch, immediately applies that
    /// interruption to the newly attached controller under the same mutex acquisition.
    pub(crate) fn attach_isolated_controller(
        &self,
        task_id: &str,
        controller: BrowserController,
        initial_url: Option<String>,
    ) -> Result<u64, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let task = inner
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| "任务不存在。".to_owned())?;
        if task.stop_requested
            || task.destroyed
            || task.terminalized
            || task.cancel.load(Ordering::Acquire)
        {
            controller.take_over();
            return Err("任务在浏览器启动期间已停止。".into());
        }
        if matches!(
            task.status,
            TaskStatus::Paused | TaskStatus::HumanTakeover | TaskStatus::OutcomeUnknown
        ) {
            let ctrl_gen = controller.take_over();
            task.task_generation = task.task_generation.max(ctrl_gen);
            task.control_state = BrowserControlState::HumanControlled;
        }
        if let Some(url) = initial_url {
            task.current_display_url = Some(sanitize_display_url_str(&url));
            if validate_public_https_url(&url, &EgressPolicy::Public).is_ok() {
                task.current_url = Some(url);
            } else {
                task.current_url = None;
            }
            task.url_revision = task.url_revision.saturating_add(1);
        }
        task.controller = Some(controller);
        task.updated_seq = seq;
        Ok(task.task_generation)
    }

    /// Track an in-flight mutating isolated write on the task record.
    pub(crate) fn set_in_flight_mutating(&self, task_id: &str, tool_name: Option<String>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = inner.tasks.get_mut(task_id) {
            task.in_flight_mutating_tool = tool_name;
        }
    }

    /// Update the active full URL (for validated `Open URL in Browser` handoff, `P2-01`)
    /// and strictly redacted `display_url` observed on the task's isolated target.
    pub(crate) fn update_current_url(&self, task_id: &str, full_url: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        if let Some(task) = inner.tasks.get_mut(task_id) {
            task.publish_url_locked(Some(full_url), None);
            task.updated_seq = seq;
        }
    }

    pub(crate) fn invalidate_current_url(&self, task_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        if let Some(task) = inner.tasks.get_mut(task_id) {
            task.publish_url_locked(None, None);
            task.updated_seq = seq;
        }
    }

    /// Union additional taint provenance into an existing task's evidence bucket (`P1-04`).
    pub(crate) fn record_taints(&self, task_id: &str, taints: &TaintSet) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.evidence.record_taints(task_id, taints);
    }

    pub(crate) fn begin_step(
        &self,
        task_id: &str,
        tool_name: &str,
        label: &str,
        display_url: Option<String>,
    ) -> Option<u64> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.next_step_id = inner.next_step_id.saturating_add(1);
        let step_id = inner.next_step_id;
        let seq = inner.bump_seq();
        let task = inner.tasks.get_mut(task_id)?;
        let publisher = task.publisher.clone();
        let clean_url = display_url.map(|u| sanitize_display_url_str(&u));
        let step = TaskStep {
            step_id,
            tool_name: tool_name.to_owned(),
            label: label.to_owned(),
            display_url: clean_url.clone(),
            verification: VerificationState::Observed,
            elapsed_ms: 0,
            detail: None,
            finished: false,
        };
        if task.steps.len() >= MAX_STEPS_PER_TASK {
            task.steps.remove(0);
        }
        task.steps.push(step);
        task.updated_seq = seq;
        task.record_event(TaskEvent::StepStarted {
            task_id: task_id.to_owned(),
            step_id,
            tool_name: tool_name.to_owned(),
            label: label.to_owned(),
            display_url: clean_url,
        });
        drop(inner);
        drain_publisher(Some(publisher));
        Some(step_id)
    }

    pub(crate) fn complete_step(
        &self,
        task_id: &str,
        step_id: u64,
        verification: VerificationState,
        elapsed_ms: u64,
        detail: Option<String>,
    ) {
        self.complete_step_with_url(task_id, step_id, verification, elapsed_ms, detail, None);
    }

    /// Atomically settle a step AND publish or invalidate the task's handoff URL + `url_revision`
    /// inside ONE `CoordinatorInner` lock acquisition BEFORE emitting `TaskEvent::StepCompleted`
    /// (`R25-P1-05`), so synchronous `StepCompleted` subscribers and post-timeout `Open URL`
    /// handoffs NEVER observe an obsolete destination!
    pub(crate) fn complete_step_with_url(
        &self,
        task_id: &str,
        step_id: u64,
        verification: VerificationState,
        elapsed_ms: u64,
        detail: Option<String>,
        url_update: Option<Option<&str>>,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let Some(task) = inner.tasks.get_mut(task_id) else {
            return;
        };
        let publisher = task.publisher.clone();
        if let Some(url_opt) = url_update {
            task.publish_url_locked(url_opt, None);
        }
        if let Some(step) = task.steps.iter_mut().find(|s| s.step_id == step_id) {
            step.verification = verification;
            step.elapsed_ms = elapsed_ms;
            step.detail = detail.clone();
            step.finished = true;
        }
        task.updated_seq = seq;
        task.record_event(TaskEvent::StepCompleted {
            task_id: task_id.to_owned(),
            step_id,
            verification,
            elapsed_ms,
            detail,
        });
        drop(inner);
        drain_publisher(Some(publisher));
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_evidence(
        &self,
        task_id: &str,
        domain: TrustDomain,
        tool_name: &str,
        raw_or_display_url: &str,
        title: &str,
        excerpt: &str,
        verification: VerificationState,
        published_hint: Option<String>,
        entry_taints: TaintSet,
    ) -> Option<EvidenceEntry> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // Reject late evidence mutations on already-destroyed terminal tasks so retired
        // predecessors never mutate historical selection or event logs (`R5-P1-06`).
        if let Some(task) = inner.tasks.get(task_id)
            && task.terminalized
            && task.destroyed
        {
            return None;
        }
        let entry = inner.evidence.record(
            task_id,
            domain,
            tool_name,
            raw_or_display_url,
            title,
            excerpt,
            verification,
            published_hint,
            entry_taints,
        )?;
        let seq = inner.bump_seq();
        let publisher = match inner.tasks.get_mut(task_id) {
            Some(task) => {
                task.updated_seq = seq;
                task.record_event(TaskEvent::EvidenceRecorded {
                    task_id: task_id.to_owned(),
                    entry: entry.clone(),
                });
                Some(task.publisher.clone())
            }
            None => None,
        };
        drop(inner);
        drain_publisher(publisher);
        Some(entry)
    }

    pub(crate) fn record_login_wall(&self, task_id: &str, raw_url: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // Guard BEFORE any mutation (`R5-P2-02`): a late login-wall observation MUST NOT
        // mutate generation, login_wall_detected, updated_seq, or event history of an
        // already-terminal, destroyed, stopped, cancelled, or uncertain task!
        let Some(task) = inner.tasks.get(task_id) else {
            return;
        };
        if task.terminalized
            || task.destroyed
            || task.stop_requested
            || task.cancel.load(Ordering::Acquire)
            || task.outcome_unknown
        {
            return;
        }
        let seq = inner.bump_seq();
        let Some(task) = inner.tasks.get_mut(task_id) else {
            return;
        };
        let publisher = task.publisher.clone();
        let display_url = sanitize_display_url_str(raw_url);
        if let Some(ctrl) = task.controller.as_ref() {
            let g = ctrl.pause();
            task.task_generation = task.task_generation.max(g);
        } else {
            task.task_generation = task.task_generation.saturating_add(1);
        }
        task.login_wall_detected = true;
        task.control_state = BrowserControlState::HumanControlled;
        task.status = TaskStatus::Paused;
        task.clear_pending_resume("检测到登录页，独立无头浏览器已暂停。");
        task.updated_seq = seq;
        task.record_event(TaskEvent::LoginWallDetected {
            task_id: task_id.to_owned(),
            display_url,
            message: "检测到登录页或验证码表单，独立无头浏览器已暂停，不会自动升级到你的 Chrome。如需操作已登录页面，请手动切换到「我的 Chrome」并选择目标标签页。".into(),
        });
        drop(inner);
        drain_publisher(Some(publisher));
    }

    pub(crate) fn latch_outcome_unknown(&self, task_id: &str, generation: u64, reason: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let Some(task) = inner.tasks.get_mut(task_id) else {
            return;
        };
        let publisher = task.publisher.clone();
        task.latch_outcome_unknown_state(Some(generation));
        task.clear_pending_resume("操作结果未确认，请人工核对后重新确认恢复。");
        task.updated_seq = seq;
        task.record_event(TaskEvent::OutcomeUnknownLatched {
            task_id: task_id.to_owned(),
            task_generation: task.task_generation,
            reason: reason.to_owned(),
        });
        drop(inner);
        drain_publisher(Some(publisher));
    }

    /// Atomically gate transition from agent execution into terminal teardown (`R5-P1-04`).
    pub(crate) fn try_claim_normal_teardown(&self, task_id: &str) -> TeardownClaim {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(task) = inner.tasks.get_mut(task_id) else {
            return TeardownClaim::ProceedToTeardown;
        };
        if task.stop_requested
            || task.destroyed
            || task.terminalized
            || task.cancel.load(Ordering::Acquire)
            || task.outcome_unknown
            || task.login_wall_detected
            || task
                .controller
                .as_ref()
                .is_some_and(|c| c.outcome_unknown())
        {
            task.teardown_claimed = true;
            return TeardownClaim::StopOrUncertain;
        }
        if task.control_state == BrowserControlState::HumanControlled
            || matches!(task.status, TaskStatus::Paused | TaskStatus::HumanTakeover)
            || task
                .controller
                .as_ref()
                .is_some_and(|c| c.state() == BrowserControlState::HumanControlled)
        {
            return TeardownClaim::HumanControlActive;
        }
        task.teardown_claimed = true;
        TeardownClaim::ProceedToTeardown
    }

    /// Atomic `Pause` (`docs/ROADMAP.md` §§3.7, 4 Phase 2B).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn pause(&self, task_id: &str) -> Result<u64, String> {
        self.pause_with_generation(task_id, None)
    }

    /// Generation-bound atomic `Pause` (`R5-P1-04`, `R5-P1-06`).
    pub(crate) fn pause_with_generation(
        &self,
        task_id: &str,
        expected_generation: Option<u64>,
    ) -> Result<u64, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let task = inner
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| "未找到对应的运行中任务。".to_owned())?;
        if task.terminalized
            || task.destroyed
            || task.stop_requested
            || task.teardown_claimed
            || !task.status.is_active()
        {
            return Err("当前任务未处于可暂停状态。".into());
        }
        if let Some(exp) = expected_generation
            && task.task_generation != exp
        {
            return Err("任务状态已更新，请重新核对当前控制状态。".into());
        }
        if task.domain != TrustDomain::IsolatedCdp || task.control_tx.is_none() {
            return Err("当前任务不支持浏览器暂停控制，请使用「停止」。".into());
        }
        let publisher = task.publisher.clone();
        let mut latched_now = false;
        if let Some(ctrl) = task.controller.as_ref() {
            let new_gen = ctrl.pause();
            task.task_generation = new_gen.max(task.task_generation.saturating_add(1));
            if ctrl.outcome_unknown() && !task.outcome_unknown {
                task.latch_outcome_unknown_state(Some(task.task_generation));
                latched_now = true;
            }
        } else {
            task.task_generation = task.task_generation.saturating_add(1);
        }
        task.clear_pending_resume("任务已重新暂停，旧的恢复请求已失效。");
        task.human_view = None;
        task.takeover_view_open = false;
        task.control_state = BrowserControlState::HumanControlled;
        task.status = if task.outcome_unknown {
            TaskStatus::OutcomeUnknown
        } else {
            TaskStatus::Paused
        };
        task.last_control_error = None;
        task.updated_seq = seq;
        let gen_out = task.task_generation;
        let status = task.status;
        task.record_event(TaskEvent::ControlTransition {
            task_id: task_id.to_owned(),
            control_state: BrowserControlState::HumanControlled,
            status,
            task_generation: gen_out,
            reason: "用户暂停了自动化网页任务。".into(),
        });
        if latched_now {
            task.record_event(TaskEvent::OutcomeUnknownLatched {
                task_id: task_id.to_owned(),
                task_generation: gen_out,
                reason: "暂停时存在已派发的网页写操作，结果未确认，已禁止自动重试。".into(),
            });
        }
        drop(inner);
        drain_publisher(Some(publisher));
        Ok(gen_out)
    }

    /// Atomic `Take Over Same Target` (`docs/ROADMAP.md` §§3.7, 4 Phase 2B).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn take_over_same_target(&self, task_id: &str) -> Result<u64, String> {
        self.take_over_with_generation(task_id, None)
    }

    /// Generation-bound atomic `Take Over Same Target` (`R5-P1-04`, `R5-P1-06`).
    pub(crate) fn take_over_with_generation(
        &self,
        task_id: &str,
        expected_generation: Option<u64>,
    ) -> Result<u64, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let task = inner
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| "未找到对应的网页任务。".to_owned())?;
        if task.terminalized
            || task.destroyed
            || task.stop_requested
            || task.teardown_claimed
            || !task.status.is_active()
        {
            return Err("当前任务已结束或已销毁，无法接管。".into());
        }
        if let Some(exp) = expected_generation
            && task.task_generation != exp
        {
            return Err("任务状态已更新，请重新核对当前控制状态。".into());
        }
        if task.domain != TrustDomain::IsolatedCdp || task.control_tx.is_none() {
            return Err("当前任务不支持同目标接管，请在目标浏览器中操作或停止任务。".into());
        }
        let publisher = task.publisher.clone();
        let mut latched_now = false;
        if let Some(ctrl) = task.controller.as_ref() {
            let new_gen = ctrl.take_over();
            task.task_generation = new_gen.max(task.task_generation.saturating_add(1));
            if ctrl.outcome_unknown() && !task.outcome_unknown {
                task.latch_outcome_unknown_state(Some(task.task_generation));
                latched_now = true;
            }
        } else {
            task.task_generation = task.task_generation.saturating_add(1);
        }
        task.clear_pending_resume("用户已接管目标，旧的恢复请求已失效。");
        task.human_view = None;
        task.takeover_view_open = true;
        task.control_state = BrowserControlState::HumanControlled;
        task.status = if task.outcome_unknown {
            TaskStatus::OutcomeUnknown
        } else {
            TaskStatus::HumanTakeover
        };
        task.last_control_error = None;
        task.updated_seq = seq;
        let gen_out = task.task_generation;
        let status = task.status;
        task.record_event(TaskEvent::ControlTransition {
            task_id: task_id.to_owned(),
            control_state: BrowserControlState::HumanControlled,
            status,
            task_generation: gen_out,
            reason: "用户已接管当前网页目标，自动化执行已挂起，可在同目标接管视图中直接操作。"
                .into(),
        });
        if latched_now {
            task.record_event(TaskEvent::OutcomeUnknownLatched {
                task_id: task_id.to_owned(),
                task_generation: gen_out,
                reason: "接管时存在已派发的网页写操作，结果未确认，已禁止自动重试。".into(),
            });
        }
        drop(inner);
        drain_publisher(Some(publisher));
        Ok(gen_out)
    }

    /// Execute an interactive human action directly on the existing isolated browser
    /// target while paused or taken over (`R5-P1-07`, `R6-P1-02`, `R6-P1-03`).
    #[allow(dead_code)]
    pub(crate) fn human_interact(
        &self,
        task_id: &str,
        action: crate::browser::HumanInteraction,
    ) -> Result<crate::browser::HumanTargetView, String> {
        self.human_interact_with_generation(task_id, None, action, Duration::from_secs(12))
    }

    /// Synchronously validate & enqueue a generation- and expiry-bound human command
    /// directly onto the worker's FIFO channel in exact UI invocation order (`R9-P1-06`),
    /// returning the reply channel for off-thread awaiting.
    pub(crate) fn enqueue_human_interact(
        &self,
        task_id: &str,
        expected_generation: Option<u64>,
        action: crate::browser::HumanInteraction,
        timeout: Duration,
    ) -> Result<mpsc::Receiver<Result<crate::browser::HumanTargetView, String>>, String> {
        let (worker_tx, bound_gen) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let task = inner
                .tasks
                .get(task_id)
                .ok_or_else(|| "未找到对应的网页任务。".to_owned())?;
            if task.terminalized || task.destroyed || task.stop_requested || task.teardown_claimed {
                return Err("当前任务已结束或已销毁，无法操作隔离目标。".into());
            }
            if task.control_state != BrowserControlState::HumanControlled {
                return Err("请先点击「接管」或「暂停」后再直接操作隔离目标页。".into());
            }
            if let Some(expected) = expected_generation
                && expected != task.task_generation
            {
                return Err("接管状态已更新，请基于最新画面重新操作。".into());
            }
            // Enforce the `OutcomeUnknown` mutation embargo while preserving read-only
            // `CaptureView` inspection (`R8-P0-02`).
            if action.is_mutating() && task.outcome_unknown {
                return Err(
                    "上一笔网页副作用操作结果未确认 (OutcomeUnknown)，已禁止继续执行写操作；请先刷新核对页面并确认恢复或停止销毁。"
                        .into(),
                );
            }
            let tx = task
                .control_tx
                .clone()
                .ok_or_else(|| "当前任务没有活跃的隔离浏览器会话。".to_owned())?;
            (tx, task.task_generation)
        };
        let deadline = Instant::now() + timeout;
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        worker_tx
            .send(ControlCmd::HumanInteract {
                action,
                expected_generation: bound_gen,
                deadline,
                reply: reply_tx,
            })
            .map_err(|_| "隔离浏览器执行器已退出。".to_owned())?;
        Ok(reply_rx)
    }

    pub(crate) fn wait_human_interact_reply(
        reply_rx: mpsc::Receiver<Result<crate::browser::HumanTargetView, String>>,
        timeout: Duration,
    ) -> Result<crate::browser::HumanTargetView, String> {
        let view = reply_rx
            .recv_timeout(timeout)
            .map_err(|_| "等待同目标人工操作回执超时。".to_owned())??;
        Ok(view)
    }

    /// Generation- and expiry-bound same-target human interaction (`R6-P1-02`, `R9-P1-06`).
    pub(crate) fn human_interact_with_generation(
        &self,
        task_id: &str,
        expected_generation: Option<u64>,
        action: crate::browser::HumanInteraction,
        timeout: Duration,
    ) -> Result<crate::browser::HumanTargetView, String> {
        let reply_rx =
            self.enqueue_human_interact(task_id, expected_generation, action, timeout)?;
        // The isolated worker loop is the SOLE ordered publisher of `task.human_view`
        // (`R7-P1-02`), preventing reversed waiter wakeups from overwriting newer frames.
        Self::wait_human_interact_reply(reply_rx, timeout)
    }

    /// Revalidate immediately before dispatching a queued `ControlCmd::HumanInteract`
    /// that the task is STILL `HumanControlled` at the exact `expected_generation` AND
    /// respects the `OutcomeUnknown` mutation embargo (`R6-P1-02`, `R8-P0-02`).
    pub(crate) fn validate_human_interact(
        &self,
        task_id: &str,
        expected_generation: u64,
        is_mutating: bool,
    ) -> Result<(), String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(task) = inner.tasks.get(task_id) else {
            return Err("未找到对应的网页任务。".into());
        };
        if task.terminalized
            || task.destroyed
            || task.stop_requested
            || task.teardown_claimed
            || task.control_state != BrowserControlState::HumanControlled
            || task.task_generation != expected_generation
        {
            return Err("接管状态代次已变化，已忽略过期操作。".into());
        }
        if is_mutating && task.outcome_unknown {
            return Err(
                "上一笔网页副作用操作结果未确认 (OutcomeUnknown)，已禁止继续执行写操作；请先刷新核对页面并确认恢复或停止销毁。"
                    .into(),
            );
        }
        Ok(())
    }

    /// Atomically update `human_view`, validated `current_url`, and redacted
    /// `current_display_url` ONLY when the task is still in the exact matching takeover
    /// generation (`R6-P1-02`, `R6-P1-03`, `R7-P1-02`, `R7-P1-03`).
    pub(crate) fn update_human_view_for_generation(
        &self,
        task_id: &str,
        expected_generation: u64,
        view: crate::browser::HumanTargetView,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = inner.tasks.get_mut(task_id)
            && !task.destroyed
            && !task.terminalized
            && task.control_state == BrowserControlState::HumanControlled
            && task.task_generation == expected_generation
        {
            task.publish_url_locked(view.full_url.as_deref(), Some(&view.display_url));
            task.human_view = Some(view);
            return true;
        }
        false
    }

    /// Enqueue a generation-bound read-only preview capture into the dedicated out-of-band
    /// preview queue (`P1-B`, `P1-01`). Works in BOTH `AgentControlled` running state and
    /// `HumanControlled` paused state without ever touching `control_tx` / `control_rx`.
    pub(crate) fn enqueue_readonly_preview(
        &self,
        task_id: &str,
        expected_generation: u64,
        timeout: Duration,
    ) -> Result<mpsc::Receiver<Result<crate::browser::HumanTargetView, String>>, String> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let deadline = Instant::now() + timeout;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task = inner
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| "未找到对应的网页任务。".to_owned())?;
        if task.terminalized || task.destroyed || task.stop_requested || task.teardown_claimed {
            return Err("当前任务已结束或已销毁，无法采集预览。".into());
        }
        if task.task_generation != expected_generation {
            return Err("任务状态已更新，请基于最新状态重新开启预览。".into());
        }
        if task.control_tx.is_none() {
            return Err("当前任务尚未建立活跃的隔离浏览器会话。".to_owned());
        }
        // Bound queue length so repeated clicks supersede obsolete preview requests cleanly.
        while task.readonly_preview_queue.len() >= 4 {
            if let Some(old) = task.readonly_preview_queue.pop_front() {
                let _ = old.reply.send(Err("已由更新的只读预览请求取代。".into()));
            }
        }
        task.readonly_preview_queue
            .push_back(ReadonlyPreviewRequest {
                expected_generation,
                deadline,
                reply: reply_tx,
            });
        Ok(reply_rx)
    }

    /// Pop the next queued out-of-band read-only preview request (`P1-01`).
    pub(crate) fn take_next_readonly_preview(
        &self,
        task_id: &str,
    ) -> Option<ReadonlyPreviewRequest> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .tasks
            .get_mut(task_id)
            .and_then(|t| t.readonly_preview_queue.pop_front())
    }

    /// Atomically publish a read-only preview frame for an active task (BOTH `AgentControlled`
    /// and `HumanControlled`) ONLY when `task_generation == expected_generation` and the task
    /// is still live (`P1-B`). Never modifies `control_state` or `status`.
    pub(crate) fn update_readonly_preview_for_generation(
        &self,
        task_id: &str,
        expected_generation: u64,
        view: crate::browser::HumanTargetView,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = inner.tasks.get_mut(task_id)
            && !task.destroyed
            && !task.terminalized
            && !task.stop_requested
            && task.task_generation == expected_generation
        {
            task.publish_url_locked(view.full_url.as_deref(), Some(&view.display_url));
            task.human_view = Some(view);
            return true;
        }
        false
    }

    /// Invalidate cached takeover preview AND BOTH URL representations (`current_url`
    /// and `current_display_url`) when capture fails or `OutcomeUnknown` latches during
    /// takeover (`R7-P1-03`, `R9-P1-04`).
    pub(crate) fn invalidate_human_view_for_generation(
        &self,
        task_id: &str,
        expected_generation: u64,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = inner.tasks.get_mut(task_id)
            && task.task_generation == expected_generation
        {
            task.human_view = None;
            task.current_url = None;
            task.current_display_url = None;
            task.url_revision = task.url_revision.saturating_add(1);
        }
    }

    #[cfg(test)]
    pub(crate) fn set_task_egress_policy_for_test(&self, task_id: &str, policy: EgressPolicy) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = inner.tasks.get_mut(task_id) {
            task.egress_policy = policy;
        }
    }

    #[cfg(test)]
    pub(crate) fn set_human_view_for_test(
        &self,
        task_id: &str,
        view: Option<crate::browser::HumanTargetView>,
        bump_generation: bool,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = inner.tasks.get_mut(task_id) {
            task.human_view = view;
            if bump_generation {
                task.task_generation = task.task_generation.saturating_add(1);
            }
        }
    }

    /// Clear coordinator-side `outcome_unknown` when a trusted late `NotDispatched` proof
    /// or zero-mutation deferred repair reconciles SQLite and confirms zero remaining
    /// uncertain operations on the line (`R6-P1-06`, `R12-P1-05`).
    pub(crate) fn clear_outcome_unknown_if_reconciled(&self, task_id: &str) {
        self.clear_outcome_unknown_to_status(task_id, TaskStatus::Stopped);
    }

    pub(crate) fn clear_outcome_unknown_to_status(&self, task_id: &str, status: TaskStatus) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        if let Some(task) = inner.tasks.get_mut(task_id)
            && task.outcome_unknown
        {
            task.outcome_unknown = false;
            task.outcome_unknown_generation = None;
            if task.status == TaskStatus::OutcomeUnknown {
                task.status = status;
            }
            task.updated_seq = seq;
        }
    }

    pub(crate) fn record_control_error(
        &self,
        task_id: &str,
        expected_generation: Option<u64>,
        message: String,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = inner.tasks.get_mut(task_id)
            && expected_generation.is_none_or(|g| g == task.task_generation)
        {
            task.last_control_error = Some(message);
        }
    }

    /// Return the current authoritative `task_generation` if the task is still live.
    pub(crate) fn current_generation(&self, task_id: &str) -> Option<u64> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task = inner.tasks.get(task_id)?;
        if task.destroyed || task.stop_requested || task.terminalized {
            None
        } else {
            Some(task.task_generation)
        }
    }

    #[cfg(test)]
    pub(crate) fn task_updated_seq_for_test(&self, task_id: &str) -> Option<u64> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.tasks.get(task_id).map(|t| t.updated_seq)
    }

    /// Atomically transition a `Pending` resume attempt to `InProgress`, OR — if its
    /// deadline has already elapsed before verification begins (`R10-P1-07`) — perform the
    /// full coordinator-locked generation advance, controller synchronization, preview & URL
    /// invalidation, `ControlTransition` emission, and `Expired(Some(next_gen))` publication!
    pub(crate) fn begin_resume_verification(
        &self,
        task_id: &str,
        attempt: &ResumeAttempt,
    ) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut att_st = attempt.state.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*att_st, ResumeAttemptState::Pending) {
            return Err("恢复请求已超时或已被覆盖。".into());
        }
        if Instant::now() >= attempt.deadline {
            let seq = inner.bump_seq();
            let mut synced_gen = None;
            let mut publisher = None;
            if let Some(task) = inner.tasks.get_mut(task_id) {
                if task
                    .pending_resume
                    .as_ref()
                    .is_some_and(|p| std::ptr::eq(p.as_ref(), attempt))
                {
                    task.pending_resume = None;
                }
                if !task.terminalized && !task.destroyed && !task.stop_requested {
                    let rolled_gen = if let Some(ctrl) = task.controller.as_ref() {
                        ctrl.pause()
                    } else {
                        task.task_generation.saturating_add(1)
                    };
                    let next_gen = rolled_gen.max(task.task_generation.saturating_add(1));
                    task.task_generation = next_gen;
                    task.human_view = None;
                    task.current_url = None;
                    task.current_display_url = None;
                    task.url_revision = task.url_revision.saturating_add(1);
                    task.control_state = BrowserControlState::HumanControlled;
                    if !task.outcome_unknown {
                        task.status = if task.takeover_view_open {
                            TaskStatus::HumanTakeover
                        } else {
                            TaskStatus::Paused
                        };
                    }
                    task.updated_seq = seq;
                    let status = task.status;
                    task.record_event(TaskEvent::ControlTransition {
                        task_id: task_id.to_owned(),
                        control_state: BrowserControlState::HumanControlled,
                        status,
                        task_generation: next_gen,
                        reason:
                            "恢复请求在开始核验前已超时失效，已同步接管代次并保持人工接管状态。"
                                .into(),
                    });
                    publisher = Some(task.publisher.clone());
                    synced_gen = Some(next_gen);
                }
            }
            *att_st = ResumeAttemptState::Expired(synced_gen);
            attempt.condvar.notify_all();
            drop(att_st);
            drop(inner);
            drain_publisher(publisher);
            return Err("恢复请求已超时失效，保持人工接管状态。".into());
        }
        *att_st = ResumeAttemptState::InProgress;
        Ok(())
    }

    /// Atomically commit a worker-verified resume AND publish `Committed(next_gen)` to
    /// `attempt` inside ONE synchronized critical section (`P1-06`).
    pub(crate) fn commit_verified_resume(
        &self,
        task_id: &str,
        attempt: &ResumeAttempt,
        browser_gen: u64,
        acknowledge_outcome_unknown: bool,
        current_url: &str,
    ) -> Result<u64, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut att_st = attempt.state.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*att_st, ResumeAttemptState::InProgress) {
            return Err("恢复请求已超时或已失效，保持人工接管状态。".into());
        }
        if Instant::now() >= attempt.deadline {
            // Atomically roll back the browser controller into HumanControlled, advance
            // and synchronize `task_generation`, invalidate unverified URLs, and publish
            // `Expired(Some(synced_gen))` inside ONE critical section so the waiter NEVER
            // observes a stale pre-rollback generation (`R9-P1-03`, `R9-P1-04`)!
            let seq = inner.bump_seq();
            let mut synced_gen = None;
            let mut publisher = None;
            if let Some(task) = inner.tasks.get_mut(task_id) {
                task.pending_resume = None;
                if !task.terminalized && !task.destroyed && !task.stop_requested {
                    let rolled_gen = if let Some(ctrl) = task.controller.as_ref() {
                        ctrl.pause()
                    } else {
                        browser_gen.saturating_add(1)
                    };
                    let next_gen = rolled_gen
                        .max(browser_gen.saturating_add(1))
                        .max(task.task_generation.saturating_add(1));
                    task.task_generation = next_gen;
                    task.human_view = None;
                    task.current_url = None;
                    task.current_display_url = None;
                    task.url_revision = task.url_revision.saturating_add(1);
                    task.control_state = BrowserControlState::HumanControlled;
                    if !task.outcome_unknown {
                        task.status = if task.takeover_view_open {
                            TaskStatus::HumanTakeover
                        } else {
                            TaskStatus::Paused
                        };
                    }
                    task.updated_seq = seq;
                    let status = task.status;
                    task.record_event(TaskEvent::ControlTransition {
                        task_id: task_id.to_owned(),
                        control_state: BrowserControlState::HumanControlled,
                        status,
                        task_generation: next_gen,
                        reason: "恢复核验已超过请求期限，已撤销恢复并同步接管代次。".into(),
                    });
                    publisher = Some(task.publisher.clone());
                    synced_gen = Some(next_gen);
                }
            }
            *att_st = ResumeAttemptState::Expired(synced_gen);
            attempt.condvar.notify_all();
            drop(att_st);
            drop(inner);
            drain_publisher(publisher);
            return Err("恢复核验已超过请求期限，已撤销恢复并保持人工接管状态。".into());
        }
        let seq = inner.bump_seq();
        let Some(task) = inner.tasks.get_mut(task_id) else {
            let err = "未找到对应的网页任务。".to_owned();
            *att_st = ResumeAttemptState::Failed(None, err.clone());
            attempt.condvar.notify_all();
            return Err(err);
        };
        if task.terminalized
            || task.destroyed
            || task.stop_requested
            || task.cancel.load(Ordering::Acquire)
        {
            let err = "恢复期间任务已被停止。".to_owned();
            *att_st = ResumeAttemptState::Failed(None, err.clone());
            attempt.condvar.notify_all();
            return Err(err);
        }
        if task
            .controller
            .as_ref()
            .is_some_and(|c| c.state() != BrowserControlState::AgentControlled)
        {
            let err = "恢复期间底层浏览器控制器已被中断或接管，保持人工接管状态。".to_owned();
            *att_st = ResumeAttemptState::Failed(None, err.clone());
            attempt.condvar.notify_all();
            return Err(err);
        }
        if task.task_generation != attempt.expected_generation {
            let err = "恢复期间收到新的暂停、接管或超时失效信号，保持人工接管状态。".to_owned();
            *att_st = ResumeAttemptState::Failed(None, err.clone());
            attempt.condvar.notify_all();
            return Err(err);
        }
        if task.outcome_unknown && !acknowledge_outcome_unknown {
            let err = "上一笔网页副作用操作结果未确认 (OutcomeUnknown)，请先人工核对页面并显式确认后再恢复。".to_owned();
            *att_st = ResumeAttemptState::Failed(None, err.clone());
            attempt.condvar.notify_all();
            return Err(err);
        }
        let publisher = task.publisher.clone();
        let next_gen = browser_gen.max(task.task_generation.saturating_add(1));
        task.task_generation = next_gen;
        if acknowledge_outcome_unknown {
            task.outcome_unknown = false;
            task.outcome_unknown_generation = None;
        }
        task.pending_resume = None;
        task.human_view = None;
        task.takeover_view_open = false;
        task.last_control_error = None;
        task.control_state = BrowserControlState::AgentControlled;
        task.status = TaskStatus::Running;
        task.publish_url_locked(Some(current_url), None);
        task.updated_seq = seq;
        task.record_event(TaskEvent::ControlTransition {
            task_id: task_id.to_owned(),
            control_state: BrowserControlState::AgentControlled,
            status: TaskStatus::Running,
            task_generation: next_gen,
            reason: "用户已确认恢复任务，并已完成当前页面文档与来源核验。".into(),
        });
        *att_st = ResumeAttemptState::Committed(next_gen);
        attempt.condvar.notify_all();
        drop(att_st);
        drop(inner);
        drain_publisher(Some(publisher));
        Ok(next_gen)
    }

    /// Reconcile coordinator and browser generations atomically whenever `Browser::resume`
    /// fails after advancing `ControlCore::generation` (`R8-P1-01`), keeping the task in
    /// `HumanControlled` so subsequent `CaptureView` and human inputs remain usable.
    pub(crate) fn fail_resume_and_sync_generation(
        &self,
        task_id: &str,
        attempt: &Arc<ResumeAttempt>,
        browser_gen: u64,
        err: String,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let mut att_st = attempt.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut publisher = None;
        let mut synced_gen = None;
        if let Some(task) = inner.tasks.get_mut(task_id) {
            if task
                .pending_resume
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, attempt))
            {
                task.pending_resume = None;
            }
            if !task.terminalized && !task.destroyed && !task.stop_requested {
                let next_gen = task.task_generation.max(browser_gen);
                let gen_changed = next_gen != task.task_generation;
                task.task_generation = next_gen;
                task.human_view = None;
                task.current_url = None;
                task.current_display_url = None;
                task.url_revision = task.url_revision.saturating_add(1);
                task.control_state = BrowserControlState::HumanControlled;
                task.updated_seq = seq;
                synced_gen = Some(next_gen);
                if gen_changed {
                    let status = task.status;
                    task.record_event(TaskEvent::ControlTransition {
                        task_id: task_id.to_owned(),
                        control_state: BrowserControlState::HumanControlled,
                        status,
                        task_generation: next_gen,
                        reason: "恢复核验未通过，已同步接管代次并保持人工控制。".into(),
                    });
                    publisher = Some(task.publisher.clone());
                }
            }
        }
        if matches!(
            *att_st,
            ResumeAttemptState::Pending | ResumeAttemptState::InProgress
        ) {
            *att_st = ResumeAttemptState::Failed(synced_gen, err);
            attempt.condvar.notify_all();
        }
        drop(att_st);
        drop(inner);
        drain_publisher(publisher);
    }

    /// Reconcile coordinator generation after `commit_verified_resume` reverted an
    /// already-resumed browser back into `HumanControlled` (`R8-P1-01`).
    pub(crate) fn sync_generation_after_reverted_resume(&self, task_id: &str, browser_gen: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let mut publisher = None;
        if let Some(task) = inner.tasks.get_mut(task_id)
            && !task.terminalized
            && !task.destroyed
            && task.control_state == BrowserControlState::HumanControlled
        {
            let next_gen = task.task_generation.max(browser_gen);
            if next_gen != task.task_generation {
                task.task_generation = next_gen;
                task.human_view = None;
                task.updated_seq = seq;
                let status = task.status;
                task.record_event(TaskEvent::ControlTransition {
                    task_id: task_id.to_owned(),
                    control_state: BrowserControlState::HumanControlled,
                    status,
                    task_generation: next_gen,
                    reason: "恢复被并发控制中断，已同步最新接管代次。".into(),
                });
                publisher = Some(task.publisher.clone());
            }
        }
        drop(inner);
        drain_publisher(publisher);
    }

    /// Atomically reserve and enqueue a generation-bound `ResumeAttempt` synchronously
    /// BEFORE returning from the GPUI click callback (`R5-P1-05`), coalescing duplicate
    /// Resume interactions and binding strictly to `expected_generation`.
    pub(crate) fn begin_resume_attempt(
        &self,
        task_id: &str,
        expected_generation: Option<u64>,
        acknowledge_outcome_unknown: bool,
        timeout: Duration,
    ) -> Result<Arc<ResumeAttempt>, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task = inner
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| "未找到对应的网页任务。".to_owned())?;
        if task.terminalized || task.destroyed || task.stop_requested || task.teardown_claimed {
            return Err("当前任务已结束或已销毁，无法恢复。".into());
        }
        if !matches!(
            task.status,
            TaskStatus::Paused | TaskStatus::HumanTakeover | TaskStatus::OutcomeUnknown
        ) {
            return Err("当前任务未处于暂停或人工接管状态。".into());
        }
        if let Some(exp) = expected_generation
            && task.task_generation != exp
        {
            return Err("任务已进入新的暂停代次，请重新核对后再恢复。".into());
        }
        if task.outcome_unknown && !acknowledge_outcome_unknown {
            return Err("上一笔网页副作用操作结果未确认 (OutcomeUnknown)，请先人工核对页面并显式确认后再恢复。".into());
        }
        if let Some(existing) = task.pending_resume.as_ref() {
            let st = existing.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(
                *st,
                ResumeAttemptState::Pending | ResumeAttemptState::InProgress
            ) && existing.expected_generation == task.task_generation
            {
                return Ok(existing.clone());
            }
        }
        let tx = task
            .control_tx
            .clone()
            .ok_or_else(|| "当前任务没有可恢复的活跃隔离浏览器会话。".to_owned())?;
        let deadline = Instant::now() + timeout;
        let attempt = Arc::new(ResumeAttempt::new(task.task_generation, deadline));
        tx.send(ControlCmd::Resume {
            attempt: attempt.clone(),
            acknowledge_outcome_unknown,
        })
        .map_err(|_| "任务执行器已退出，无法恢复。".to_owned())?;
        task.pending_resume = Some(attempt.clone());
        task.last_control_error = None;
        Ok(attempt)
    }

    /// Block off-thread awaiting the already-reserved `ResumeAttempt` (`R5-P1-05`).
    pub(crate) fn wait_resume_attempt(
        &self,
        task_id: &str,
        attempt: Arc<ResumeAttempt>,
    ) -> Result<u64, String> {
        self.wait_resume_attempt_with_error_gen(task_id, attempt)
            .map_err(|(_, err)| err)
    }

    fn clear_matching_pending_resume(&self, task_id: &str, attempt: &Arc<ResumeAttempt>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = inner.tasks.get_mut(task_id)
            && task
                .pending_resume
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, attempt))
        {
            task.pending_resume = None;
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn resume_task(
        &self,
        task_id: &str,
        acknowledge_outcome_unknown: bool,
    ) -> Result<u64, String> {
        self.resume_task_with_timeout(
            task_id,
            acknowledge_outcome_unknown,
            Duration::from_secs(16),
        )
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn resume_task_with_timeout(
        &self,
        task_id: &str,
        acknowledge_outcome_unknown: bool,
        timeout: Duration,
    ) -> Result<u64, String> {
        let attempt =
            self.begin_resume_attempt(task_id, None, acknowledge_outcome_unknown, timeout)?;
        self.wait_resume_attempt(task_id, attempt)
    }

    /// Wait off-thread for a reserved `ResumeAttempt` and return the EXACT generation
    /// associated with any error — post-timeout generation ONLY when this wait performed
    /// the timeout transition, and `attempt.expected_generation` when superseded/failed —
    /// so stale errors are NEVER relabeled with a newer generation (`R6-P2-03`).
    pub(crate) fn wait_resume_attempt_with_error_gen(
        &self,
        task_id: &str,
        attempt: Arc<ResumeAttempt>,
    ) -> Result<u64, (Option<u64>, String)> {
        let expected_generation = attempt.expected_generation;
        let deadline = attempt.deadline;
        {
            let mut st = attempt.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match &*st {
                    ResumeAttemptState::Committed(next_gen) => return Ok(*next_gen),
                    ResumeAttemptState::Failed(post_gen, err) => {
                        let out = err.clone();
                        let err_gen = (*post_gen).unwrap_or(expected_generation);
                        drop(st);
                        self.clear_matching_pending_resume(task_id, &attempt);
                        return Err((Some(err_gen), out));
                    }
                    ResumeAttemptState::Expired(post_gen) => {
                        let err_gen = (*post_gen).unwrap_or(expected_generation);
                        drop(st);
                        self.clear_matching_pending_resume(task_id, &attempt);
                        return Err((
                            Some(err_gen),
                            "等待浏览器核验恢复状态超时，已撤销本次恢复请求并保持人工接管状态。"
                                .into(),
                        ));
                    }
                    ResumeAttemptState::Pending | ResumeAttemptState::InProgress => {
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        let (next, _) = attempt
                            .condvar
                            .wait_timeout(st, rem.min(Duration::from_millis(25)))
                            .unwrap_or_else(|e| e.into_inner());
                        st = next;
                    }
                }
            }
        }

        // Timeout path: lock `CoordinatorInner` then `attempt.state` (same order as
        // `commit_verified_resume`, `P1-06`) so a concurrent commit is observed as `Ok(next_gen)`.
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut st = attempt.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*st {
            ResumeAttemptState::Committed(next_gen) => return Ok(*next_gen),
            ResumeAttemptState::Failed(post_gen, err) => {
                let out = err.clone();
                let err_gen = (*post_gen).unwrap_or(expected_generation);
                if let Some(task) = inner.tasks.get_mut(task_id)
                    && task
                        .pending_resume
                        .as_ref()
                        .is_some_and(|p| Arc::ptr_eq(p, &attempt))
                {
                    task.pending_resume = None;
                }
                return Err((Some(err_gen), out));
            }
            ResumeAttemptState::Expired(post_gen) => {
                let err_gen = (*post_gen).unwrap_or(expected_generation);
                if let Some(task) = inner.tasks.get_mut(task_id)
                    && task
                        .pending_resume
                        .as_ref()
                        .is_some_and(|p| Arc::ptr_eq(p, &attempt))
                {
                    task.pending_resume = None;
                }
                return Err((
                    Some(err_gen),
                    "等待浏览器核验恢复状态超时，已撤销本次恢复请求并保持人工接管状态。".into(),
                ));
            }
            _ => {}
        }
        let mut error_gen = expected_generation;
        let mut publisher = None;
        if inner.tasks.get(task_id).is_some_and(|t| {
            !t.terminalized && !t.destroyed && t.task_generation == expected_generation
        }) {
            let seq = inner.bump_seq();
            if let Some(task) = inner.tasks.get_mut(task_id) {
                if task
                    .pending_resume
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &attempt))
                {
                    task.pending_resume = None;
                }
                if let Some(ctrl) = task.controller.as_ref() {
                    let g = ctrl.pause();
                    task.task_generation = g.max(task.task_generation.saturating_add(1));
                } else {
                    task.task_generation = task.task_generation.saturating_add(1);
                }
                task.human_view = None;
                task.current_url = None;
                task.current_display_url = None;
                task.url_revision = task.url_revision.saturating_add(1);
                task.control_state = BrowserControlState::HumanControlled;
                if !task.outcome_unknown {
                    task.status = if task.takeover_view_open {
                        TaskStatus::HumanTakeover
                    } else {
                        TaskStatus::Paused
                    };
                }
                task.updated_seq = seq;
                error_gen = task.task_generation;
                let status = task.status;
                task.record_event(TaskEvent::ControlTransition {
                    task_id: task_id.to_owned(),
                    control_state: BrowserControlState::HumanControlled,
                    status,
                    task_generation: error_gen,
                    reason: "等待浏览器核验恢复状态超时，已撤销本次恢复请求并保持人工接管状态。"
                        .into(),
                });
                publisher = Some(task.publisher.clone());
            }
        } else if let Some(task) = inner.tasks.get_mut(task_id)
            && task
                .pending_resume
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, &attempt))
        {
            task.pending_resume = None;
        }
        *st = ResumeAttemptState::Expired(Some(error_gen));
        attempt.condvar.notify_all();
        drop(st);
        drop(inner);
        drain_publisher(publisher);
        Err((
            Some(error_gen),
            "等待浏览器核验恢复状态超时，已撤销本次恢复请求并保持人工接管状态。".into(),
        ))
    }

    /// Produce a strictly validated `Open URL in Browser` handoff descriptor
    /// (`docs/ROADMAP.md` §4 Phase 2B, `R6-P1-03`).
    /// Rejects stale generations, non-HTTPS schemes (`file:`, `javascript:`, `chrome:`,
    /// `data:`), userinfo credentials, and private/loopback/metadata IP SSRF targets.
    /// Never auto-launches or auto-authorizes logged-in Chrome.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn open_url_in_browser(
        &self,
        task_id: &str,
        explicit_url: Option<&str>,
    ) -> Result<OpenUrlHandoff, String> {
        self.open_url_in_browser_with_generation(task_id, None, explicit_url)
    }

    pub(crate) fn open_url_in_browser_with_generation(
        &self,
        task_id: &str,
        expected_generation: Option<u64>,
        explicit_url: Option<&str>,
    ) -> Result<OpenUrlHandoff, String> {
        self.open_url_in_browser_with_binding(task_id, expected_generation, None, explicit_url)
    }

    /// Destination-revision-bound `Open URL in Browser` handoff (`R9-P1-04`):
    /// rejects BOTH stale `task_generation` AND stale `url_revision` so a button rendered
    /// for URL A can NEVER open a subsequently observed URL B on the same generation!
    pub(crate) fn open_url_in_browser_with_binding(
        &self,
        task_id: &str,
        expected_generation: Option<u64>,
        expected_url_revision: Option<u64>,
        explicit_url: Option<&str>,
    ) -> Result<OpenUrlHandoff, String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task = inner
            .tasks
            .get(task_id)
            .ok_or_else(|| "未找到对应的网页任务。".to_owned())?;
        if let Some(expected) = expected_generation
            && expected != task.task_generation
        {
            return Err("页面状态代次已变化，请基于最新页面重新打开。".into());
        }
        if let Some(expected_rev) = expected_url_revision
            && expected_rev != task.url_revision
        {
            return Err("目标页面地址已变化，请基于最新显示的页面重新打开。".into());
        }
        let candidate = explicit_url
            .or(task.current_url.as_deref())
            .ok_or_else(|| "当前任务没有可在浏览器中打开的公开 HTTPS 网址。".to_owned())?;
        let (parsed, display_url) = validate_public_https_url(candidate, &task.egress_policy)?;
        Ok(OpenUrlHandoff {
            task_id: task.task_id.clone(),
            task_generation: task.task_generation,
            validated_https_url: parsed.into(),
            display_url,
            requires_user_action: true,
        })
    }

    /// Atomically validate `expected_generation` (when supplied) AND claim cancellation
    /// under a single mutex critical section (`P2-B`), returning the claimed generation so
    /// downstream settlement retains the exact claimed generation without TOCTOU races.
    pub(crate) fn claim_cancel_for_generation(
        &self,
        task_id: &str,
        expected_generation: Option<u64>,
    ) -> Result<u64, String> {
        let (result, publisher) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let seq = inner.bump_seq();
            let Some(task) = inner.tasks.get_mut(task_id) else {
                return Err("未找到对应的网页任务。".into());
            };
            if let Some(expected) = expected_generation
                && task.task_generation != expected
            {
                let err = "任务状态已更新，请核对最新状态后再操作。".to_owned();
                task.last_control_error = Some(err.clone());
                task.updated_seq = seq;
                return Err(err);
            }
            task.stop_requested = true;
            task.teardown_claimed = true;
            task.human_view = None;
            task.takeover_view_open = false;
            while let Some(req) = task.readonly_preview_queue.pop_front() {
                let _ = req.reply.send(Err("任务已停止。".into()));
            }
            task.cancel.store(true, Ordering::Release);
            task.clear_pending_resume("任务已停止。");
            let mut latched_now = false;
            if let Some(ctrl) = task.controller.as_ref() {
                let g = ctrl.take_over();
                task.task_generation = g.max(task.task_generation.saturating_add(1));
                if ctrl.outcome_unknown() && !task.outcome_unknown {
                    task.latch_outcome_unknown_state(Some(task.task_generation));
                    latched_now = true;
                }
            } else {
                task.task_generation = task.task_generation.saturating_add(1);
            }
            let claimed_gen = task.task_generation;
            if let Some(tx) = task.control_tx.as_ref() {
                let _ = tx.send(ControlCmd::StopAndDestroy);
            }
            task.updated_seq = seq;
            let publisher = if latched_now {
                task.record_event(TaskEvent::OutcomeUnknownLatched {
                    task_id: task_id.to_owned(),
                    task_generation: claimed_gen,
                    reason: "停止时存在已派发的网页写操作，结果未确认，保留 OutcomeUnknown 标记。"
                        .into(),
                });
                Some(task.publisher.clone())
            } else {
                None
            };
            (Ok(claimed_gen), publisher)
        };
        drain_publisher(publisher);
        result
    }

    /// Immediately signal cancellation on a single task by immutable `task_id` without
    /// touching SQLite or waiting for teardown (`R5-P1-03`, `R5-P1-06`).
    #[cfg(test)]
    pub(crate) fn signal_cancel_task(&self, task_id: &str) -> bool {
        self.claim_cancel_for_generation(task_id, None).is_ok()
    }

    /// Atomic `Stop & Destroy` (`docs/ROADMAP.md` §§3.5, 3.7, 4 Phase 2B, `P1-11`).
    pub(crate) fn stop_and_destroy(
        &self,
        task_id: &str,
        wait_timeout: Duration,
    ) -> Result<Option<Result<DestructionReceipt, DestructionError>>, String> {
        let (teardown, publisher_opt) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let seq = inner.bump_seq();
            let task = inner
                .tasks
                .get_mut(task_id)
                .ok_or_else(|| "未找到对应的任务。".to_owned())?;
            task.stop_requested = true;
            task.teardown_claimed = true;
            task.human_view = None;
            task.takeover_view_open = false;
            while let Some(req) = task.readonly_preview_queue.pop_front() {
                let _ = req.reply.send(Err("任务已停止。".into()));
            }
            task.cancel.store(true, Ordering::Release);
            task.clear_pending_resume("任务已停止销毁。");
            let mut latched_now = false;
            if let Some(ctrl) = task.controller.as_ref() {
                let g = ctrl.take_over();
                task.task_generation = g.max(task.task_generation.saturating_add(1));
                if ctrl.outcome_unknown() && !task.outcome_unknown {
                    task.latch_outcome_unknown_state(Some(task.task_generation));
                    latched_now = true;
                }
            } else {
                task.task_generation = task.task_generation.saturating_add(1);
            }
            if let Some(tx) = task.control_tx.take() {
                let _ = tx.send(ControlCmd::StopAndDestroy);
            }
            let pub_opt = if latched_now {
                let gen_out = task.task_generation;
                task.record_event(TaskEvent::OutcomeUnknownLatched {
                    task_id: task_id.to_owned(),
                    task_generation: gen_out,
                    reason: "停止时存在已派发的网页写操作，结果未确认，保留 OutcomeUnknown 标记。"
                        .into(),
                });
                Some(task.publisher.clone())
            } else {
                None
            };
            task.updated_seq = seq;
            (task.teardown.clone(), pub_opt)
        };
        drain_publisher(publisher_opt);

        // Wait OUTSIDE the coordinator lock on the shared multi-waiter Condvar!
        // Separate per-waiter timeout from authoritative teardown completion (`P1-11`).
        match teardown.wait_settled(wait_timeout) {
            TeardownWaitOutcome::NoResource => {
                self.finalize_destruction(task_id, None);
                Ok(None)
            }
            TeardownWaitOutcome::Settled(res) => {
                self.finalize_destruction(task_id, Some(&res));
                Ok(Some(res))
            }
            TeardownWaitOutcome::MissingReceipt(reason) => {
                let err = Err(DestructionError::CleanupFailed {
                    receipt: empty_failed_receipt(task_id),
                    reason,
                });
                self.finalize_destruction(task_id, Some(&err));
                Ok(Some(err))
            }
            TeardownWaitOutcome::WaiterTimedOut(reason) => {
                Ok(Some(Err(DestructionError::CleanupFailed {
                    receipt: empty_failed_receipt(task_id),
                    reason,
                })))
            }
        }
    }

    /// Record a worker's deterministic teardown outcome (also called when a task
    /// finishes normally without explicit `stop_and_destroy`).
    pub(crate) fn record_destruction(
        &self,
        task_id: &str,
        receipt: Option<&Result<DestructionReceipt, DestructionError>>,
    ) {
        self.finalize_destruction(task_id, receipt);
    }

    fn finalize_destruction(
        &self,
        task_id: &str,
        receipt: Option<&Result<DestructionReceipt, DestructionError>>,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let Some(task) = inner.tasks.get_mut(task_id) else {
            return;
        };
        // Deduplicate `TaskDestroyed` emission (`P1-11`): once finalized with an
        // authoritative receipt (or clean no-browser state), never emit a duplicate event.
        if task.destruction_finalized {
            return;
        }
        let publisher = task.publisher.clone();
        task.destroyed = true;
        task.destruction_finalized = true;
        task.teardown_claimed = true;
        task.control_state = BrowserControlState::Closed;
        task.controller = None;
        task.control_tx = None;
        task.human_view = None;
        task.takeover_view_open = false;
        task.clear_pending_resume("隔离浏览器已销毁。");
        task.in_flight_mutating_tool = None;
        task.updated_seq = seq;

        // Preserve `OutcomeUnknown` — `Cancelled` / `Stopped` NEVER overwrites it (`P0-03`).
        if task.outcome_unknown || task.status == TaskStatus::OutcomeUnknown {
            task.latch_outcome_unknown_state(None);
        } else if task.stop_requested && !task.terminalized {
            task.status = TaskStatus::Stopped;
            task.terminalized = true;
        }

        let (verified, chrome_exited, profile_deleted, cleanup_error) = match receipt {
            Some(Ok(r)) => (r.is_complete(), r.chrome_exited, r.profile_removed, None),
            Some(Err(DestructionError::CleanupFailed { receipt: r, reason })) => {
                task.cleanup_failed = true;
                task.cleanup_error = Some(reason.clone());
                (
                    false,
                    r.chrome_exited,
                    r.profile_removed,
                    Some(reason.clone()),
                )
            }
            None => (true, true, true, None),
        };
        task.record_event(TaskEvent::TaskDestroyed {
            task_id: task_id.to_owned(),
            verified,
            chrome_exited,
            profile_deleted,
            cleanup_error,
        });
        if task.finished_emitted {
            task.publisher.close_stream(task_id);
            inner.prune_completed();
        }
        drop(inner);
        drain_publisher(Some(publisher));
    }

    pub(crate) fn finish_task(
        &self,
        task_id: &str,
        status: TaskStatus,
        summary: impl Into<String>,
    ) {
        self.finish_task_with_mode(task_id, status, summary, true);
    }

    /// Authoritative terminal publication (`R15-P1-03`): when `respect_late_cancel` is `false`,
    /// SQLite has ALREADY committed the definitive disposition using the pre-commit cancellation
    /// decision, so a post-commit peer backpressure drop setting `task.cancel` MUST NOT flip an
    /// already-committed `Completed` reply into `TaskFinished(Stopped)`!
    pub(crate) fn finish_task_with_mode(
        &self,
        task_id: &str,
        status: TaskStatus,
        summary: impl Into<String>,
        respect_late_cancel: bool,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = inner.bump_seq();
        let Some(task) = inner.tasks.get_mut(task_id) else {
            return;
        };
        while let Some(req) = task.readonly_preview_queue.pop_front() {
            let _ = req.reply.send(Err("任务已结束。".into()));
        }
        if task.finished_emitted
            && (task.status == TaskStatus::OutcomeUnknown || status != TaskStatus::OutcomeUnknown)
        {
            return;
        }
        let publisher = task.publisher.clone();
        let final_status = if task.outcome_unknown || status == TaskStatus::OutcomeUnknown {
            task.latch_outcome_unknown_state(None);
            TaskStatus::OutcomeUnknown
        } else if respect_late_cancel
            && (task.stop_requested
                || task.cancel.load(Ordering::Acquire)
                || (task.terminalized && task.status == TaskStatus::Stopped))
            && matches!(
                status,
                TaskStatus::Completed | TaskStatus::AwaitingLoginEscalation
            )
        {
            // Never allow a late successful `Done` to overwrite an intervening Stop
            // after teardown (`R7-P1-09`): commit `Stopped` coherently with SQLite!
            task.status = TaskStatus::Stopped;
            TaskStatus::Stopped
        } else {
            task.status = status;
            status
        };
        task.terminalized = true;
        task.finished_emitted = true;
        task.teardown_claimed = true;
        task.control_state = BrowserControlState::Closed;
        task.human_view = None;
        task.takeover_view_open = false;
        task.clear_pending_resume("任务已结束。");
        // Retain publisher stream until authoritative `finalize_destruction` has actually
        // published `TaskDestroyed` (`R4-P1-05`, `R5-P2-05`).
        let awaiting_destruction = (task.domain == TrustDomain::IsolatedCdp
            || task.teardown.has_pending_teardown())
            && !task.destruction_finalized;
        if awaiting_destruction {
            task.stop_requested = true;
            if let Some(tx) = task.control_tx.as_ref() {
                let _ = tx.send(ControlCmd::StopAndDestroy);
            }
        } else {
            task.control_tx = None;
        }
        task.in_flight_mutating_tool = None;
        task.updated_seq = seq;
        task.record_event(TaskEvent::TaskFinished {
            task_id: task_id.to_owned(),
            status: final_status,
            summary: summary.into(),
        });
        if !awaiting_destruction {
            task.publisher.close_stream(task_id);
        }
        inner.prune_completed();
        drop(inner);
        drain_publisher(Some(publisher));
    }

    /// Non-blockingly signal cancellation on a single coordinated task by `task_id` (`R9-P1-01`).
    pub(crate) fn signal_cancel(&self, task_id: &str) {
        let mut to_drain = None;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let seq = inner.bump_seq();
            if let Some(task) = inner.tasks.get_mut(task_id)
                && !task.destroyed
                && !task.terminalized
            {
                task.stop_requested = true;
                task.teardown_claimed = true;
                task.human_view = None;
                task.takeover_view_open = false;
                task.cancel.store(true, Ordering::Release);
                task.clear_pending_resume("任务已停止。");
                let mut latched_now = false;
                if let Some(ctrl) = task.controller.as_ref() {
                    let g = ctrl.take_over();
                    task.task_generation = g.max(task.task_generation.saturating_add(1));
                    if ctrl.outcome_unknown() && !task.outcome_unknown {
                        task.latch_outcome_unknown_state(Some(task.task_generation));
                        latched_now = true;
                    }
                } else {
                    task.task_generation = task.task_generation.saturating_add(1);
                }
                if let Some(tx) = task.control_tx.as_ref() {
                    let _ = tx.send(ControlCmd::StopAndDestroy);
                }
                task.updated_seq = seq;
                if latched_now {
                    task.record_event(TaskEvent::OutcomeUnknownLatched {
                        task_id: task.task_id.clone(),
                        task_generation: task.task_generation,
                        reason: "停止时存在已派发的网页写操作，结果未确认，已禁止自动重试。".into(),
                    });
                    to_drain = Some(task.publisher.clone());
                }
            }
        }
        drain_publisher(to_drain);
    }

    /// Non-blockingly signal cancellation on all active coordinated tasks.
    pub(crate) fn signal_cancel_all(&self) {
        let mut to_drain = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let seq = inner.bump_seq();
            for task in inner.tasks.values_mut() {
                if !task.destroyed && !task.terminalized {
                    task.stop_requested = true;
                    task.teardown_claimed = true;
                    task.human_view = None;
                    task.takeover_view_open = false;
                    task.cancel.store(true, Ordering::Release);
                    task.clear_pending_resume("所有任务已停止。");
                    let mut latched_now = false;
                    if let Some(ctrl) = task.controller.as_ref() {
                        let g = ctrl.take_over();
                        task.task_generation = g.max(task.task_generation.saturating_add(1));
                        if ctrl.outcome_unknown() && !task.outcome_unknown {
                            task.latch_outcome_unknown_state(Some(task.task_generation));
                            latched_now = true;
                        }
                    } else {
                        task.task_generation = task.task_generation.saturating_add(1);
                    }
                    if let Some(tx) = task.control_tx.as_ref() {
                        let _ = tx.send(ControlCmd::StopAndDestroy);
                    }
                    task.updated_seq = seq;
                    if latched_now {
                        task.record_event(TaskEvent::OutcomeUnknownLatched {
                            task_id: task.task_id.clone(),
                            task_generation: task.task_generation,
                            reason: "停止时存在已派发的网页写操作，结果未确认，已禁止自动重试。"
                                .into(),
                        });
                        to_drain.push(task.publisher.clone());
                    }
                }
            }
        }
        for p in to_drain {
            p.drain();
        }
    }

    /// Scoped cancellation (`P1-15`, `R3-P1-03`, `R3-P1-08`).
    pub(crate) fn signal_cancel_domains(
        &self,
        domains: &[TrustDomain],
        surfaces: Option<&[ResearchSurface]>,
    ) {
        let mut to_drain = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let seq = inner.bump_seq();
            for task in inner.tasks.values_mut() {
                if task.destroyed || task.terminalized {
                    continue;
                }
                if !domains.contains(&task.domain) {
                    continue;
                }
                if let Some(allowed) = surfaces
                    && !allowed.contains(&task.surface)
                {
                    continue;
                }
                task.stop_requested = true;
                task.teardown_claimed = true;
                task.human_view = None;
                task.takeover_view_open = false;
                task.cancel.store(true, Ordering::Release);
                task.clear_pending_resume("公开浏览授权已撤销。");
                let mut latched_now = false;
                if let Some(ctrl) = task.controller.as_ref() {
                    let g = ctrl.take_over();
                    task.task_generation = g.max(task.task_generation.saturating_add(1));
                    if ctrl.outcome_unknown() && !task.outcome_unknown {
                        task.latch_outcome_unknown_state(Some(task.task_generation));
                        latched_now = true;
                    }
                } else {
                    task.task_generation = task.task_generation.saturating_add(1);
                }
                if let Some(tx) = task.control_tx.as_ref() {
                    let _ = tx.send(ControlCmd::StopAndDestroy);
                }
                task.updated_seq = seq;
                if latched_now {
                    task.record_event(TaskEvent::OutcomeUnknownLatched {
                        task_id: task.task_id.clone(),
                        task_generation: task.task_generation,
                        reason: "撤销授权时存在已派发的网页写操作，结果未确认，已禁止自动重试。"
                            .into(),
                    });
                    to_drain.push(task.publisher.clone());
                }
            }
        }
        for p in to_drain {
            p.drain();
        }
    }

    /// Non-blockingly signal cancellation on active tasks belonging to one thread.
    pub(crate) fn signal_cancel_for_thread(&self, thread_id: &str) {
        let mut to_drain = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let seq = inner.bump_seq();
            for task in inner.tasks.values_mut() {
                if !task.destroyed && !task.terminalized && task.thread_id == thread_id {
                    task.stop_requested = true;
                    task.teardown_claimed = true;
                    task.human_view = None;
                    task.takeover_view_open = false;
                    task.cancel.store(true, Ordering::Release);
                    task.clear_pending_resume("任务已停止。");
                    let mut latched_now = false;
                    if let Some(ctrl) = task.controller.as_ref() {
                        let g = ctrl.take_over();
                        task.task_generation = g.max(task.task_generation.saturating_add(1));
                        if ctrl.outcome_unknown() && !task.outcome_unknown {
                            task.latch_outcome_unknown_state(Some(task.task_generation));
                            latched_now = true;
                        }
                    } else {
                        task.task_generation = task.task_generation.saturating_add(1);
                    }
                    if let Some(tx) = task.control_tx.as_ref() {
                        let _ = tx.send(ControlCmd::StopAndDestroy);
                    }
                    task.updated_seq = seq;
                    if latched_now {
                        task.record_event(TaskEvent::OutcomeUnknownLatched {
                            task_id: task.task_id.clone(),
                            task_generation: task.task_generation,
                            reason: "停止时存在已派发的网页写操作，结果未确认，已禁止自动重试。"
                                .into(),
                        });
                        to_drain.push(task.publisher.clone());
                    }
                }
            }
        }
        for p in to_drain {
            p.drain();
        }
    }

    /// Deterministically stop and destroy ALL tasks with unfinalized browser or worker
    /// resources (including pending launchers after ticket retirement, `OutcomeUnknown`,
    /// and `AwaitingLoginEscalation`, `P1-11`, `R3-P1-05`).
    pub(crate) fn stop_and_destroy_all(
        &self,
    ) -> Vec<(String, Option<Result<DestructionReceipt, DestructionError>>)> {
        let ids: Vec<String> = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut targets = Vec::new();
            for (id, task) in inner.tasks.iter_mut() {
                if !task.destruction_finalized
                    && (task.teardown.has_pending_teardown()
                        || task.controller.is_some()
                        || task.control_tx.is_some()
                        || task.status.is_active()
                        || !task.terminalized)
                {
                    // Broadcast cancellation concurrently first so multiple Chrome workers
                    // tear down in parallel rather than serially timing out (`R3-P1-05`).
                    task.stop_requested = true;
                    task.teardown_claimed = true;
                    task.cancel.store(true, Ordering::Release);
                    task.clear_pending_resume("应用正在关闭。");
                    if let Some(ctrl) = task.controller.as_ref() {
                        let g = ctrl.take_over();
                        task.task_generation = g.max(task.task_generation.saturating_add(1));
                    }
                    if let Some(tx) = task.control_tx.as_ref() {
                        let _ = tx.send(ControlCmd::StopAndDestroy);
                    }
                    targets.push(id.clone());
                }
            }
            targets
        };
        let mut results = Vec::with_capacity(ids.len());
        for id in ids {
            if let Ok(res) = self.stop_and_destroy(&id, Duration::from_secs(12)) {
                if let Some(Err(ref err)) = res {
                    eprintln!(
                        "[cmspark-coordinator] shutdown destruction unconfirmed for {id}: {err:?}"
                    );
                }
                results.push((id, res));
            }
        }
        results
    }

    pub(crate) fn thread_id_for_task(&self, task_id: &str) -> Option<String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.tasks.get(task_id).map(|t| t.thread_id.clone())
    }

    pub(crate) fn is_cancelled(&self, task_id: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .tasks
            .get(task_id)
            .is_some_and(|t| t.stop_requested || t.cancel.load(Ordering::Acquire))
    }

    pub(crate) fn task_view(&self, task_id: &str) -> Option<TaskView> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task = inner.tasks.get(task_id)?;
        let evidence = inner.evidence.entries_for_task(task_id);
        Some(task.to_view(evidence))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn latest_task_for_thread(&self, thread_id: &str) -> Option<TaskView> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task = inner
            .tasks
            .values()
            .filter(|t| t.thread_id == thread_id)
            .max_by_key(|t| t.created_seq)?;
        let evidence = inner.evidence.entries_for_task(&task.task_id);
        Some(task.to_view(evidence))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn active_task_count(&self) -> usize {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .tasks
            .values()
            .filter(|t| t.status.is_active())
            .count()
    }

    pub(crate) fn latest_active_task(&self) -> Option<TaskView> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let task = inner
            .tasks
            .values()
            .filter(|t| t.status.is_active() || t.outcome_unknown || t.takeover_view_open)
            .max_by_key(|t| (t.status.is_active() || t.outcome_unknown, t.created_seq))?;
        let evidence = inner.evidence.entries_for_task(&task.task_id);
        Some(task.to_view(evidence))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn task_taints(&self, task_id: &str) -> TaintSet {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.evidence.taints_for_task(task_id)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn task_events(&self, task_id: &str) -> Vec<TaskEvent> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .tasks
            .get(task_id)
            .map(|t| t.events.iter().cloned().collect())
            .unwrap_or_default()
    }
}
