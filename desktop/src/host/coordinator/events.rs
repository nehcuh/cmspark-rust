//! Structured task event stream & drawer view model consumed by Main Window,
//! Mini Quick Chat, and Sidepanel (`docs/ROADMAP.md` §4 Phase 2B, `DESIGN.md`).

use super::{
    evidence::{EvidenceEntry, VerificationState},
    policy::{TaskMode, TrustDomain},
};
use crate::{browser::BrowserControlState, host::research::ResearchSurface};

/// High-level lifecycle status of a coordinated web/research task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum TaskStatus {
    Running,
    Paused,
    HumanTakeover,
    AwaitingLoginEscalation,
    OutcomeUnknown,
    Completed,
    Stopped,
    Failed,
}

impl TaskStatus {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::Paused => "已暂停",
            Self::HumanTakeover => "人工接管中",
            Self::AwaitingLoginEscalation => "需登录 · 请选 Chrome",
            Self::OutcomeUnknown => "结果待核对",
            Self::Completed => "已完成",
            Self::Stopped => "已停止",
            Self::Failed => "未完成",
        }
    }

    /// Only tasks with a live, potentially resumable or cancellable active runtime
    /// are considered active. Destroyed `AwaitingLoginEscalation` notices are terminal
    /// (the user must start a new turn in `我的 Chrome`) (`P1-13`).
    pub(crate) const fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Paused | Self::HumanTakeover)
    }
}

/// Compact inline timeline step rendered inside assistant messages and the
/// right Evidence Drawer (`DESIGN.md` Components #2 & #4).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct TaskStep {
    pub(crate) step_id: u64,
    pub(crate) tool_name: String,
    pub(crate) label: String,
    pub(crate) display_url: Option<String>,
    pub(crate) verification: VerificationState,
    pub(crate) elapsed_ms: u64,
    pub(crate) detail: Option<String>,
    pub(crate) finished: bool,
}

/// Structured task event emitted by `TaskCoordinator` & `ToolRuntime`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum TaskEvent {
    TaskStarted {
        task_id: String,
        thread_id: String,
        surface: ResearchSurface,
        mode: TaskMode,
        domain: TrustDomain,
        task_generation: u64,
    },
    StepStarted {
        task_id: String,
        step_id: u64,
        tool_name: String,
        label: String,
        display_url: Option<String>,
    },
    StepCompleted {
        task_id: String,
        step_id: u64,
        verification: VerificationState,
        elapsed_ms: u64,
        detail: Option<String>,
    },
    EvidenceRecorded {
        task_id: String,
        entry: EvidenceEntry,
    },
    LoginWallDetected {
        task_id: String,
        display_url: String,
        message: String,
    },
    ControlTransition {
        task_id: String,
        control_state: BrowserControlState,
        status: TaskStatus,
        task_generation: u64,
        reason: String,
    },
    OutcomeUnknownLatched {
        task_id: String,
        task_generation: u64,
        reason: String,
    },
    TaskFinished {
        task_id: String,
        status: TaskStatus,
        summary: String,
    },
    TaskDestroyed {
        task_id: String,
        verified: bool,
        chrome_exited: bool,
        profile_deleted: bool,
        cleanup_error: Option<String>,
    },
    /// Internal stream-completion marker emitted after BOTH terminal task finish and
    /// browser destruction have been enqueued so `SettlementScheduler` can reclaim
    /// per-task bookkeeping without unbounded retention (`R5-P2-05`).
    StreamEnded { task_id: String },
}

impl TaskEvent {
    pub(crate) fn task_id(&self) -> &str {
        match self {
            Self::TaskStarted { task_id, .. }
            | Self::StepStarted { task_id, .. }
            | Self::StepCompleted { task_id, .. }
            | Self::EvidenceRecorded { task_id, .. }
            | Self::LoginWallDetected { task_id, .. }
            | Self::ControlTransition { task_id, .. }
            | Self::OutcomeUnknownLatched { task_id, .. }
            | Self::TaskFinished { task_id, .. }
            | Self::TaskDestroyed { task_id, .. }
            | Self::StreamEnded { task_id } => task_id,
        }
    }
}

/// Read-only snapshot of a task for rendering inline step timelines and the
/// right Browser Task Evidence Drawer (Phase 3A).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct TaskView {
    pub(crate) task_id: String,
    pub(crate) thread_id: String,
    pub(crate) surface: ResearchSurface,
    pub(crate) mode: TaskMode,
    pub(crate) domain: TrustDomain,
    pub(crate) status: TaskStatus,
    pub(crate) control_state: BrowserControlState,
    pub(crate) task_generation: u64,
    pub(crate) url_revision: u64,
    pub(crate) current_display_url: Option<String>,
    pub(crate) outcome_unknown: bool,
    pub(crate) live_human_control: bool,
    pub(crate) takeover_view_open: bool,
    pub(crate) login_wall_detected: bool,
    pub(crate) cleanup_failed: bool,
    pub(crate) cleanup_error: Option<String>,
    pub(crate) resume_pending: bool,
    pub(crate) last_control_error: Option<String>,
    pub(crate) human_view: Option<crate::browser::HumanTargetView>,
    pub(crate) steps: Vec<TaskStep>,
    pub(crate) evidence: Vec<EvidenceEntry>,
}
