//! Per-turn progress and permission decisions. The worker never touches
//! GPUI and neither raw protocol frames nor permission paths go to Chrome.
use crate::{Context, Workspace};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

const READ_DELAY: Duration = Duration::from_millis(550);
const PERMISSION_TTL: Duration = Duration::from_secs(90);

#[derive(Clone)]
pub(crate) struct Activity {
    pub job: u64,
    stop: Arc<AtomicBool>,
    shared: Arc<(Mutex<State>, Condvar)>,
}

// The in-memory preview and relative targets must never enter diagnostics.
impl std::fmt::Debug for Activity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Activity")
            .field("job", &self.job)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum DesktopGrant {
    #[default]
    Ask,
    Reads,
    Tools,
}

#[derive(Default)]
struct State {
    // Desktop-only metadata. Never include provider options in Chrome's
    // progress, tool history, or diagnostics.
    settings: Option<Arc<crate::protocol::options::Options>>,
    // Set before writing the prompt. A partial write has unknown delivery.
    prompt_started: bool,
    origin: String,
    root: String,
    tools: BTreeMap<usize, (&'static str, &'static str)>,
    targets: BTreeMap<usize, String>,
    phase: Option<&'static str>,
    preview: Option<String>,
    plan: Option<(usize, usize, usize)>,
    pending: Option<Question>,
    // Opt in independently for every submitted desktop turn. Never derive
    // this from the assistant's mode, its protocol messages or a prior turn.
    grant: DesktopGrant,
    automatic: BTreeSet<usize>,
    denied: bool,
    outcome: Option<&'static str>,
}

#[derive(Debug)]
struct Question {
    ticket: Uuid,
    target: String,
    start: Instant,
    until: Instant,
    decision: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Permission {
    pub ticket: Uuid,
    pub label: String,
    pub target: String,
    pub ready: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub job: u64,
    pub origin: String,
    pub root: String,
    pub lines: Vec<String>,
    pub phase: Option<&'static str>,
    pub preview: Option<String>,
    pub pending: Option<Permission>,
    pub stopping: bool,
    pub outcome: Option<&'static str>,
}
impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot")
            .field("job", &self.job)
            .field("outcome", &self.outcome)
            .finish_non_exhaustive()
    }
}
fn action(kind: &str) -> &'static str {
    match kind {
        "read" => "读取文件",
        "edit" => "编辑文件",
        "delete" => "删除文件",
        "move" => "移动文件",
        "search" => "搜索",
        "execute" => "执行命令",
        "think" => "分析",
        "fetch" => "访问网络",
        _ => "调用工具",
    }
}
fn stage(status: &str) -> &'static str {
    match status {
        "pending" => "待执行",
        "completed" => "已完成",
        "failed" => "失败",
        "in_progress" => "执行中",
        "blocked" => "未授权",
        "granted" => "已允许本次读取",
        "automatic" => "已自动允许本次操作",
        _ => "等待更新",
    }
}
impl Activity {
    pub(crate) fn settings(&self) -> Option<Arc<crate::protocol::options::Options>> {
        self.lock().settings.clone()
    }
    pub(crate) fn report_settings(&self, options: &crate::protocol::options::Options) {
        self.lock().settings = Some(Arc::new(options.clone()));
    }

    pub fn new(job: u64, origin: String, root: String, stop: Arc<AtomicBool>) -> Self {
        let state = State {
            origin,
            root,
            phase: Some("等待助手响应"),
            ..Default::default()
        };
        Self {
            job,
            stop,
            shared: Arc::new((Mutex::new(state), Condvar::new())),
        }
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.shared
            .0
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
    pub(crate) fn prompt_start(&self) {
        self.lock().prompt_started = true;
    }

    pub(crate) fn prompt_started(&self) -> bool {
        self.lock().prompt_started
    }

    pub fn set_origin(&self, origin: String) {
        let mut s = self.lock();
        s.grant = DesktopGrant::Ask;
        s.origin = origin;
    }
    /// Called only by a desktop invocation carrying the user's reviewed grant,
    /// before the worker starts. The origin label is an extra veto, never
    /// evidence of consent (Chrome also uses the same execution machinery).
    fn grant_desktop(&self, grant: DesktopGrant) {
        let mut s = self.lock();
        if s.origin.starts_with("桌面 · ")
            && !s.prompt_started
            && s.pending.is_none()
            && s.tools.is_empty()
            && s.outcome.is_none()
            && !s.denied
            && !self.stop.load(Ordering::Acquire)
        {
            s.grant = grant;
        }
    }
    pub(crate) fn grant_desktop_reads(&self) {
        self.grant_desktop(DesktopGrant::Reads);
    }
    pub(crate) fn grant_desktop_tools(&self) {
        self.grant_desktop(DesktopGrant::Tools);
    }
    pub(crate) fn permits_desktop_tools(&self) -> bool {
        self.lock().grant == DesktopGrant::Tools
    }
    pub fn progress(&self, phase: Option<&'static str>, preview: Option<String>) {
        let mut s = self.lock();
        if s.outcome.is_none() && !s.denied && !self.stop.load(Ordering::Acquire) {
            s.phase = phase;
            s.preview = preview;
        }
    }
    // A delta can identify (or invalidate) a target without changing the
    // stage. Do not turn a granted permission back into a pending request.
    pub fn report(
        &self,
        index: usize,
        kind: &'static str,
        status: &'static str,
        target: Option<&str>,
        changed: bool,
    ) {
        let mut s = self.lock();
        if s.outcome.is_some() || !(1..=256).contains(&index) {
            return;
        }
        if let Some(path) = target {
            if s.targets.get(&index).map(String::as_str) != Some(path) {
                s.targets.insert(index, path.to_owned());
            }
        } else {
            s.targets.remove(&index);
        }
        if changed {
            Self::set_tool(&mut s, index, kind, status);
        }
    }
    pub fn tool(&self, index: usize, kind: &'static str, status: &'static str) {
        Self::set_tool(&mut self.lock(), index, kind, status);
    }
    fn set_tool(s: &mut State, index: usize, kind: &'static str, status: &'static str) {
        if s.outcome.is_some() {
            return;
        }
        // A later ACP update can correct an apparent completion with an
        // explicit failure. Keep that failure sticky, like the protocol.
        if let Some((_, old)) = s.tools.get(&index)
            && (matches!(*old, "failed" | "blocked") || (*old == "completed" && status != "failed"))
        {
            return;
        }
        if s.tools.len() < 256 || s.tools.contains_key(&index) {
            s.tools.insert(index, (kind, status));
            s.phase = Some(match status {
                "completed" | "failed" => "等待助手继续",
                "granted" => "已允许本次读取",
                "automatic" => "已自动允许本次操作",
                _ => "正在调用工具",
            });
            s.preview = None;
        }
    }
    pub fn plan(&self, pending: usize, active: usize, completed: usize) {
        let mut s = self.lock();
        if s.outcome.is_none() {
            s.plan = Some((pending, active, completed));
            s.phase = Some("助手已更新计划");
        }
    }
    pub fn blocked(&self, index: usize, kind: &'static str) {
        let mut s = self.lock();
        if s.outcome.is_none() {
            s.denied = true;
            s.automatic.remove(&index);
            s.phase = None;
            s.preview = None;
            if s.tools.len() < 256 || s.tools.contains_key(&index) {
                s.tools.insert(index, (kind, "blocked"));
            }
        }
    }
    pub fn denied(&self) -> bool {
        self.lock().denied
    }
    pub fn finish(&self, outcome: &'static str) {
        let mut s = self.lock();
        if s.outcome.is_none() {
            s.outcome = Some(outcome);
            s.pending = None;
            s.phase = None;
            s.preview = None;
            self.shared.1.notify_all();
        }
    }
    /// The protocol supplies an allow_once decision for this tool only.
    /// Unless the invocation explicitly grants tools, every request must
    /// describe a verified single-file read. Check the grant under the lock
    /// again before deciding, including after any change of origin.
    pub(crate) fn checked_permission(
        &self,
        cwd: &str,
        index: usize,
        kind: &'static str,
        verified_read: Option<&str>,
        stop: &AtomicBool,
        until: Instant,
    ) -> bool {
        let mut s = self.lock();
        if s.grant == DesktopGrant::Ask
            && kind == "read"
            && let Some(target) = verified_read
        {
            drop(s);
            return self.permission(index, "read", target.into(), stop, until);
        }
        let allowed = match verified_read {
            Some(target) => {
                kind == "read"
                    && !target.is_empty()
                    && s.targets.get(&index).map(String::as_str) == Some(target)
            }
            None => {
                s.grant == DesktopGrant::Tools
                    && matches!(
                        kind,
                        "read" | "edit" | "delete" | "move" | "search" | "execute" | "fetch"
                    )
            }
        };
        if !s.prompt_started
            || s.root != cwd
            || !allowed
            || !matches!(
                s.tools.get(&index),
                Some((reported, "pending" | "in_progress")) if *reported == kind
            )
            || s.pending.is_some()
            || s.outcome.is_some()
            || s.denied
            || self.stop.load(Ordering::Acquire)
            || stop.load(Ordering::Acquire)
            || Instant::now() >= until
            || !s.automatic.insert(index)
        {
            drop(s);
            self.blocked(index, kind);
            return false;
        }
        Self::set_tool(&mut s, index, kind, "automatic");
        true
    }
    pub fn permission(
        &self,
        index: usize,
        kind: &'static str,
        target: String,
        stop: &AtomicBool,
        until: Instant,
    ) -> bool {
        let start = Instant::now();
        let until = until.min(start + PERMISSION_TTL);
        let cancelled = || {
            self.stop.load(Ordering::Acquire)
                || stop.load(Ordering::Acquire)
                || Instant::now() >= until
        };
        let mut s = self.lock();
        if kind != "read"
            || target.is_empty()
            || s.pending.is_some()
            || s.outcome.is_some()
            || cancelled()
        {
            drop(s);
            self.blocked(index, kind);
            return false;
        }
        let ticket = Uuid::new_v4();
        s.pending = Some(Question {
            ticket,
            target,
            start,
            until,
            decision: None,
        });
        let allow = loop {
            if cancelled() || s.outcome.is_some() {
                break false;
            }
            let Some(q) = s.pending.as_ref().filter(|q| q.ticket == ticket) else {
                break false;
            };
            if let Some(decision) = q.decision {
                break decision;
            }
            s = self
                .shared
                .1
                .wait_timeout(s, Duration::from_millis(40))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        };
        s.pending = None;
        drop(s);
        if allow {
            self.tool(index, kind, "granted");
        } else {
            self.blocked(index, kind);
        }
        allow
    }
    pub fn answer(&self, ticket: Uuid, approve: bool) -> bool {
        let mut s = self.lock();
        let Some(q) = s.pending.as_mut() else {
            return false;
        };
        if q.ticket != ticket
            || q.decision.is_some()
            || Instant::now() >= q.until
            || self.stop.load(Ordering::Acquire)
            || (approve && q.start.elapsed() < READ_DELAY)
        {
            return false;
        }
        q.decision = Some(approve);
        self.shared.1.notify_all();
        true
    }
    pub fn snapshot(&self) -> Snapshot {
        self.view(false)
    }
    /// Only the local activity card may display the reply in progress or
    /// reported filenames. The host forwards lines from snapshot() to Chrome.
    pub fn desktop_snapshot(&self) -> Snapshot {
        self.view(true)
    }
    fn view(&self, desktop: bool) -> Snapshot {
        let s = self.lock();
        let stopping = s.outcome.is_none() && self.stop.load(Ordering::Acquire);
        let live = desktop && !stopping && s.outcome.is_none() && !s.denied && s.pending.is_none();
        let mut lines = Vec::new();
        if let Some((p, a, c)) = s.plan {
            lines.push(if s.outcome.is_some() {
                format!(
                    "计划 · 已完成 {c} 项，未确认完成 {} 项",
                    a.saturating_add(p)
                )
            } else {
                format!("计划 · 已完成 {c} 项，进行中 {a} 项，待办 {p} 项")
            });
        }
        for (n, (kind, status)) in s.tools.iter().rev().take(5).rev() {
            let label =
                if s.outcome.is_some() && !matches!(*status, "completed" | "failed" | "blocked") {
                    "结果未确认"
                } else {
                    stage(status)
                };
            let auto = if *status != "automatic" && s.automatic.contains(n) {
                "自动允许 · "
            } else {
                ""
            };
            let target = if desktop { s.targets.get(n) } else { None };
            lines.push(if let Some(path) = target {
                format!("工具 {n} · {} · {path} · {auto}{label}", action(kind))
            } else {
                format!("工具 {n} · {} · {auto}{label}", action(kind))
            });
        }
        let pending = s
            .pending
            .as_ref()
            .filter(|q| !stopping && q.decision.is_none() && Instant::now() < q.until)
            .map(|q| Permission {
                ticket: q.ticket,
                label: "请求读取一个文件".into(),
                target: q.target.clone(),
                ready: q.start.elapsed() >= READ_DELAY,
            });
        Snapshot {
            job: self.job,
            origin: s.origin.clone(),
            root: s.root.clone(),
            lines,
            phase: if live { s.phase } else { None },
            preview: if live { s.preview.clone() } else { None },
            pending,
            stopping,
            outcome: s.outcome,
        }
    }
}
impl Workspace {
    // The Chrome host ticker only exists after pairing. Desktop-only runs
    // also need to redraw when an external process asks a question.
    pub(crate) fn watch_acp(&mut self, job: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut last = None;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if !this
                    .update(cx, |s, cx| {
                        let Some(a) = s.studio.runtime.acp.as_ref().filter(|a| a.job == job) else {
                            return false;
                        };
                        let view = a.desktop_snapshot();
                        if view.outcome.is_some() {
                            return false;
                        }
                        if last.as_ref() != Some(&view) {
                            last = Some(view);
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn desktop_read_grant_is_turn_local_and_cannot_be_armed_late_or_for_chrome() {
        let job = |id| Activity::new(id, "桌面 · test".into(), "root".into(), Default::default());
        let first = job(1);
        first.grant_desktop_reads();
        assert!(first.lock().grant == DesktopGrant::Reads);
        assert!(job(2).lock().grant == DesktopGrant::Ask);
        first.set_origin("Chrome · test".into());
        first.grant_desktop_tools();
        assert!(first.lock().grant == DesktopGrant::Ask);
        let late = job(3);
        late.prompt_start();
        late.grant_desktop_reads();
        assert!(late.lock().grant == DesktopGrant::Ask);
    }

    #[test]
    fn desktop_read_grant_respects_request_binding_stop_and_deadline() {
        for case in [
            "root", "path", "edit", "stop", "external", "expired", "denied", "finished",
        ] {
            let activity =
                Activity::new(1, "桌面 · test".into(), "root".into(), Default::default());
            activity.grant_desktop_reads();
            activity.prompt_start();
            let kind = if case == "edit" { "edit" } else { "read" };
            activity.report(1, kind, "pending", Some("file"), true);
            if case == "denied" {
                activity.blocked(2, "read");
            }
            if case == "finished" {
                activity.finish("stopped");
            }
            activity.stop.store(case == "stop", Ordering::Release);
            assert!(
                !activity.checked_permission(
                    if case == "root" { "other" } else { "root" },
                    1,
                    kind,
                    Some(if case == "path" { "other" } else { "file" }),
                    &AtomicBool::new(case == "external"),
                    Instant::now() + Duration::from_secs(if case == "expired" { 0 } else { 1 }),
                ),
                "{case}"
            );
            assert!(activity.lock().automatic.is_empty());
            assert!(activity.snapshot().pending.is_none());
        }
    }

    #[test]
    fn acp_merge_and_exactly_one_answer_per_ticket() {
        let stop = Arc::new(AtomicBool::new(false));
        let a = Activity::new(10, "desktop".into(), "root".into(), stop.clone());
        a.plan(1, 1, 1);
        for phase in ["pending", "in_progress", "in_progress"] {
            a.tool(1, "read", phase);
        }
        assert_eq!(a.snapshot().lines.len(), 2);
        for allow in [true, false] {
            let (worker, flag) = (a.clone(), stop.clone());
            let handle = thread::spawn(move || {
                worker.permission(
                    1,
                    "read",
                    "file".into(),
                    &flag,
                    Instant::now() + Duration::from_secs(4),
                )
            });
            let start = Instant::now();
            let ticket = loop {
                if let Some(q) = a.snapshot().pending {
                    break q.ticket;
                }
                assert!(start.elapsed() < Duration::from_secs(2));
                thread::sleep(Duration::from_millis(3));
            };
            assert!(!a.answer(Uuid::new_v4(), true));
            if allow {
                assert!(!a.answer(ticket, true));
                thread::sleep(READ_DELAY + Duration::from_millis(30));
            }
            assert!(a.answer(ticket, allow));
            assert!(!a.answer(ticket, !allow));
            assert_eq!(handle.join().unwrap(), allow);
            assert!(a.snapshot().pending.is_none());
        }
        assert!(a.denied());
        a.finish("denied");
        a.finish("completed");
        assert_eq!(a.snapshot().outcome, Some("denied"));
    }
    #[test]
    fn acp_end_does_not_complete_or_leave_unreported_tools_running() {
        let a = Activity::new(
            4,
            "test".into(),
            "root".into(),
            Arc::new(AtomicBool::new(false)),
        );
        a.plan(1, 2, 3);
        a.tool(1, "read", "in_progress");
        a.finish("completed");
        a.tool(1, "read", "completed");
        a.plan(0, 0, 6);
        let view = a.snapshot();
        assert!(view.lines[0].contains("未确认完成 3 项"));
        assert!(view.lines[1].ends_with("结果未确认"));
    }

    #[test]
    fn acp_stopping_is_not_a_receipt_of_exit() {
        let stop = Arc::new(AtomicBool::new(false));
        let a = Activity::new(2, "Chrome".into(), "root".into(), stop.clone());
        stop.store(true, Ordering::Release);
        assert!(a.snapshot().stopping);
        assert_eq!(a.snapshot().outcome, None);
        assert!(!a.permission(
            1,
            "read",
            "file".into(),
            &stop,
            Instant::now() + Duration::from_secs(10)
        ));
        a.finish("stopped");
        assert!(!a.snapshot().stopping);
        assert_eq!(a.snapshot().outcome, Some("stopped"));
    }
}
