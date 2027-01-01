//! Panel actions are proposals for a single, short-lived desktop approval.
//! Only the confirmed, already-prepared job reaches Runtime::submit. Replies
//! contain lifecycle state, never arguments, credentials, local paths or output.
use super::*;
use crate::{
    execution::{
        Prepared,
        profile::{self, Profile, panel},
    },
    runtime::Request,
    store::jobs::{Kind, Service},
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use uuid::Uuid;
mod directories;
mod handoff;
mod history;
mod mcp;
mod reviews;
#[cfg(test)]
mod tests;
mod turns;
mod workspace;
mod workspace_read;
pub(super) use mcp::{McpGrant, mcp_tools};

const EXPIRED: &str = "本次请求已失效，请重新提交。";
pub(super) const DUPLICATE: &str = "本次请求已受理过，未重复发送。请先在桌面核对原任务。";

fn submission_id(m: &Value) -> Result<Option<Uuid>> {
    // Older panels sent no submission id. Never silently downgrade a malformed one.
    m.get("submission_id")
        .map(|v| {
            let value = v.as_str().ok_or(EXPIRED)?;
            let id = Uuid::parse_str(value).map_err(|_| EXPIRED)?;
            if id.is_nil() || id.to_string() != value {
                return Err(EXPIRED.into());
            }
            Ok(id)
        })
        .transpose()
}
const BUSY: &str = "请先在桌面「能力 → 程序与工具」完成当前操作。";
const WAIT: Duration = Duration::from_millis(550);
const TTL: Duration = Duration::from_secs(90);

#[derive(Default)]
pub(super) struct State {
    pending: Option<Pending>,
    running: Option<Running>,
    interrupted: Option<history::Turn>,
    previous: Option<turns::Previous>,
    workspaces: workspace::Selections,
    documents: directories::State,
    reviews: HashMap<u64, reviews::Link>,
}
struct Pending {
    ticket: Uuid,
    peer: u64,
    request: Value,
    received: Instant,
    ready: bool,
    revoked: bool,
    action: Action,
}
enum Action {
    Manage(Box<panel::Change>),
    Agent(Session, Box<Prepared>),
    Mcp(Box<mcp::Prompt>),
    WorkspaceRead(Box<workspace_read::Prompt>),
    Handoff(Box<handoff::Handoff>),
    Report(Box<reviews::Report>),
}
struct Session {
    id: Uuid,
    submission: Option<Uuid>,
    // Only present while a follow-up on an already open process awaits
    // approval. Declining that turn must not extend the original idle lease.
    prior_turn: Option<(Instant, Option<Uuid>)>,
    created: chrono::DateTime<chrono::Utc>,
    peer: u64,
    thread: String,
    revision: u64,
    row: i64,
    binding: String,
    propose: bool,
    entry: Box<Profile>,
    history: Box<history::Origin>,
    link: Option<crate::execution::Conversation>,
    parent: Option<Uuid>,
}
struct Running {
    session: Session,
    history: Option<history::Turn>,
    job: u64,
    cancel: Cancel,
    last_progress: Option<(&'static str, String)>,
}
struct Cancel(Arc<AtomicBool>);
impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
impl State {
    pub(super) fn busy_for(&self, thread: &str) -> bool {
        self.documents.selecting(thread)
            || self.workspaces.selecting(thread)
            || self.retained().is_some_and(|s| s.thread == thread)
            || self.pending.as_ref().is_some_and(|p| {
                matches!(&p.action,Action::Agent(session,_) if session.thread==thread)
                    || matches!(&p.action,Action::Mcp(q) if q.thread==thread)
                    || matches!(&p.action,Action::WorkspaceRead(q) if q.thread==thread)
                    || matches!(&p.action,Action::Handoff(q) if q.thread==thread)
                    || matches!(&p.action,Action::Report(q) if q.thread()==thread)
            })
            || self
                .running
                .as_ref()
                .is_some_and(|r| r.session.thread == thread)
    }
    pub(super) fn disconnect(&mut self, peer: u64) {
        self.documents.disconnect(peer);
        self.reviews.remove(&peer);
        self.workspaces.disconnect(peer);
        if let Some(p) = self.pending.take_if(|p| p.peer == peer) {
            match &p.action {
                Action::Mcp(q) => {
                    q.record_approval_wait(p.received.elapsed());
                    q.deny();
                }
                Action::WorkspaceRead(q) => {
                    q.record_approval_wait(p.received.elapsed());
                    q.deny();
                }
                _ => {}
            }
        }
        if let Some(run) = self.running.take_if(|p| p.session.peer == peer) {
            // Drop the process and its permissions now. Only the local journal
            // metadata survives until the next nonblocking desktop tick.
            self.interrupted = run.history;
        }
        self.previous.take_if(|p| p.session.peer == peer);
    }
    pub(super) fn stop_thread(&mut self, thread: &str) {
        self.documents.revoke(thread);
        self.reviews.retain(|_, link| link.thread != thread);
        if let Some(p) = self.pending.as_mut()
            && matches!(&p.action,Action::Report(q) if q.thread()==thread)
        {
            p.revoked = true;
        }
        self.workspaces.revoke(thread);
        if let Some(p) = self
            .pending
            .take_if(|p| matches!(&p.action, Action::WorkspaceRead(q) if q.thread == thread))
            && let Action::WorkspaceRead(q) = p.action
        {
            q.deny();
        }
        self.revoke_previous(None, thread);
        if let Some(p) = self.pending.as_mut()
            && let Action::Handoff(q) = &p.action
            && q.thread == thread
        {
            p.revoked = true;
            q.cancel();
        }
        if let Some(p) = self.pending.as_mut()
            && let Action::Mcp(q) = &p.action
            && q.thread == thread
        {
            p.revoked = true;
            q.cancel();
        }
        if let Some(p) = self.pending.as_mut()
            && matches!(&p.action,Action::Agent(session,_) if session.thread==thread)
        {
            p.revoked = true;
        }
        if let Some(run) = &self.running
            && run.session.thread == thread
        {
            run.cancel.0.store(true, Ordering::Release);
        }
    }
}
impl Workspace {
    pub(crate) fn profiles_changed(&self, db: &Store) {
        if self.host.peers.is_empty() {
            return;
        }
        for kind in ["mcp.list", "acp.list"] {
            if let Ok(reply) = profile::public_list(db, kind) {
                self.host.broadcast(reply);
            }
        }
        self.host_config_changed();
    }
}

impl Session {
    fn valid(&self, s: &Workspace) -> bool {
        self.link
            .as_ref()
            .is_none_or(crate::execution::Conversation::active)
            && self.authorized(s)
    }
    fn authorized(&self, s: &Workspace) -> bool {
        let Some(db) = s.local.as_ref() else {
            return false;
        };
        s.host.active(self.peer)
            && s.host.peers.contains(&self.peer)
            && s.host.browser.gate(self.peer, &self.thread).is_ok()
            && s.host.browser.revision(&self.thread) == Some(self.revision)
            && db.host_id(&self.thread, false).ok() == Some(self.row)
            && workspace::allowed_project(db, self.row)
                .is_ok_and(|project| project == self.history.project)
            && self.scope(s)
            && profile::list(db).is_ok_and(|profiles| profiles.contains(&self.entry))
    }
    fn frame(&self, kind: &str, state: &str) -> Value {
        let mut frame = json!({"type":kind,"session_id":self.id.to_string(),"thread_id":self.thread,
               "agent_id":self.entry.name,"mode":self.mode(),"state":state,"transport":"acp"});
        if let Some(id) = self.submission {
            frame["submission_id"] = json!(id.to_string());
        }
        if state == "running" {
            frame["acp_phase"] = json!("starting");
            frame["progress_tail"] = json!("本轮已批准，等待本机程序返回。");
        }
        if state == "closed" {
            frame["progress_tail"] = json!("");
        }
        if let Some(parent) = self.parent {
            frame["parent_session_id"] = json!(parent.to_string());
        }
        frame
    }
    fn owned(&self, peer: u64, m: &Value) -> bool {
        self.peer == peer && m["thread_id"] == self.thread && m["session_id"] == self.id.to_string()
    }
    fn deny(&self, host: &Host, request: &Value, reason: &str) {
        let mut reply = self.frame(
            if request["type"] == "acp.session.prompt" {
                "acp.session.prompt.denied"
            } else {
                "acp.ui_start.denied"
            },
            "closed",
        );
        reply["turn_outcome"] = json!(if reason == DUPLICATE {
            "unknown"
        } else {
            "rejected"
        });
        reply["error"] = json!(reason);
        reply["request_type"] = request["type"].clone();
        host.response(self.peer, request, reply);
        let mut closed = self.frame("acp.session.event", "closed");
        closed["turn_outcome"] = json!(if reason == DUPLICATE {
            "unknown"
        } else {
            "rejected"
        });
        closed["error"] = json!(reason);
        host.send(self.peer, closed);
    }
}

impl Pending {
    fn awaiting_review(&self, elapsed: Duration) -> bool {
        !self.revoked
            && elapsed < TTL
            && !matches!(&self.action,Action::Mcp(q) if q.working())
            && !matches!(&self.action,Action::WorkspaceRead(q) if q.working())
            && !matches!(&self.action,Action::Handoff(q) if q.working())
    }
    fn allow(&self, ticket: Uuid, clicks: usize) -> bool {
        let elapsed = self.received.elapsed();
        self.ticket == ticket
            && self.awaiting_review(elapsed)
            && self.ready
            && clicks <= 1
            && elapsed >= WAIT
    }
    fn reject(&self, host: &Host, reason: &str) {
        match &self.action {
            Action::Handoff(q)=>q.deny(host,reason),
            Action::Report(q)=>q.deny(host,reason),
            Action::Mcp(q)=>q.deny(),
            Action::WorkspaceRead(q)=>q.deny(),
            Action::Agent(session,_)=>session.deny(host,&self.request,reason),
            Action::Manage(_)=>host.response(self.peer,&self.request,json!({
                "type":"error","family":if self.request["type"]=="modules.set_enabled"{"modules"}else if self.request["type"].as_str().is_some_and(|k|k.starts_with("acp.")){"acp"}else{"mcp"},
                "request_type":self.request["type"],"error":reason
            })),
        }
    }
}

impl Workspace {
    pub(super) fn handle_plugin(
        &mut self,
        peer: u64,
        m: &Value,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        let db = self.local.as_ref().ok_or(EXPIRED)?;
        if self.studio.quitting || !self.host.active(peer) || !self.host.peers.contains(&peer) {
            return Err(EXPIRED.into());
        }
        let kind = m["type"].as_str().ok_or(EXPIRED)?;
        let thread = m["thread_id"].as_str().unwrap_or_default();
        let submission = if matches!(
            kind,
            "acp.ui_start" | "acp.session.prompt" | "acp.session.followup"
        ) {
            submission_id(m)?
        } else {
            None
        };
        if let Some(id) = submission
            && (self.host.plugins.pending.as_ref().is_some_and(
                |p| matches!(&p.action,Action::Agent(session,_) if session.submission == Some(id)),
            ) || db.acp_dispatched(id)?)
        {
            return Err(DUPLICATE.into());
        }
        let mut action = match kind {
            "modules.list" | "modules.set_enabled" | "modules.set_profile" | "modules.update" => {
                match panel::modules::request(db, m)? {
                    panel::Reply::Review(change) => Action::Manage(change),
                    panel::Reply::Ready(reply) => {
                        if kind == "modules.set_enabled" && m["enabled"] == false {
                            self.revoke_panel_workspaces(cx);
                            for &other in &self.host.peers {
                                if other != peer {
                                    self.host.send(other, reply.clone());
                                }
                            }
                            if let Some(db) = self.local.as_ref() {
                                self.profiles_changed(db);
                            }
                        }
                        return Ok(Some(reply));
                    }
                }
            }
            "acp.workspace_status" | "coding.git_status" => {
                return self.panel_git_status(peer, m).map(Some);
            }
            k if k.starts_with("project_directory.")
                || k == "workspace.pick" && m.get("purpose").is_some() =>
            {
                return self.handle_directories(peer, m, _w, cx);
            }
            "workspace.pick" => return self.pick_plugin_workspace(peer, m, cx),
            "workspace.set" | "workspace.clear" => {
                return self.change_plugin_workspace(peer, m, cx);
            }
            k if k.starts_with("terminal.review.") => return Ok(self.handle_review(peer, m, cx)),
            "terminal.open" if self.host.plugins.reviews.contains_key(&peer) => {
                return Ok(Some(json!({"type":"terminal.error","code":"native_only",
                    "error":"请先关闭当前连接中的只读评审页面。"})));
            }
            // An extension may request local review, never type or launch.
            #[cfg(target_os = "macos")]
            k if k.starts_with("terminal.") => {
                return Ok(self.panel_terminal(peer, m, _w, cx));
            }
            #[cfg(not(target_os = "macos"))]
            k if k.starts_with("terminal.") => {
                return Ok(Some(json!({
                    "type":"terminal.error", "code":"native_only",
                    "error":"扩展无法控制终端。请在桌面的「工作资源」中核对并运行单次程序。"
                })));
            }
            "acp.sessions.list" => {
                let request = m["request_id"]
                    .as_str()
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 100
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b":-_".contains(&b))
                    })
                    .ok_or(EXPIRED)?;
                let row = db.host_id(thread, false)?;
                if db.host_row(row)?["agent_role"] == "worker" {
                    return Err(EXPIRED.into());
                }
                self.host.browser.gate(peer, thread).map_err(|_| EXPIRED)?;
                let rows = self.agent_receipts(peer, thread);
                let mut reply = json!({"type":"acp.sessions.list_result","thread_id":thread,
                    "request_id":request,"status":"ok","rows":rows,
                    "submission_receipts":db.acp_receipts(row)?});
                // Recheck the original grant before restoring a panel. Paths
                // must stay out of thread lists, history rows and receipts.
                if m["include_current_workspace"] == true {
                    reply["current_workspace"] = Value::Null;
                    if let Some(window) = workspace::window_id(m)
                        && let Some(grant) = self.checked_selection(peer, thread)
                        && grant.window == Some(window)
                    {
                        reply["current_workspace"] = json!(grant.path);
                        if let Some(event) = self.current_acp_turn(peer, thread) {
                            reply["current_turn"] = event;
                        }
                    }
                }
                return Ok(Some(reply));
            }
            "acp.session.cancel" => {
                let state = &mut self.host.plugins;
                let submission = state
                    .pending
                    .as_ref()
                    .and_then(|p| match &p.action {
                        Action::Agent(s, _) if s.owned(peer, m) => s.submission,
                        _ => None,
                    })
                    .or_else(|| {
                        state
                            .running
                            .as_ref()
                            .filter(|r| r.session.owned(peer, m))
                            .and_then(|r| r.session.submission)
                    })
                    .or_else(|| {
                        state
                            .retained()
                            .filter(|s| s.owned(peer, m))
                            .and_then(|s| s.submission)
                    });
                // A reused session can have a newer turn in another window.
                // Legacy cancellation is only valid for a legacy submission.
                if submission_id(m)? != submission {
                    return Err(EXPIRED.into());
                }
                if let Some(p) = state.pending.take_if(|p| {
                    matches!(&p.action,Action::Agent(s,_) if s.owned(peer,m))
                        || matches!(&p.action,Action::Handoff(q) if q.owned(peer,m))
                }) {
                    p.reject(&self.host, "user_denied");
                    cx.notify();
                } else if let Some(run) = &state.running
                    && run.session.owned(peer, m)
                {
                    run.cancel.0.store(true, Ordering::Release);
                } else if let Some(id) = state.retained().filter(|s| s.owned(peer, m)).map(|s| s.id)
                {
                    self.end_agent(id, cx);
                } else {
                    return Err(EXPIRED.into());
                }
                let mut ack = json!({"type":"acp.session.cancel.ack","thread_id":thread,"session_id":m["session_id"]});
                if let Some(id) = submission {
                    ack["submission_id"] = json!(id.to_string());
                }
                return Ok(Some(ack));
            }
            "acp.session.prompt" | "acp.session.followup" => self.next_agent_turn(peer, m)?,
            "acp.apply_diff" | "acp.session.prepare_manual_entry" => {
                self.prepare_handoff(peer, m)?
            }
            "acp.ui_start" => {
                let row = db.host_id(thread, false)?;
                let project = workspace::allowed_project(db, row)?;
                self.host.browser.gate(peer, thread).map_err(|_| EXPIRED)?;
                let revision = self.host.browser.revision(thread).ok_or(EXPIRED)?;
                if db.ticket_for(row).is_some() || self.host.parsing_for(thread) {
                    return Err(BUSY.into());
                }
                if !self.host.plugins.workspaces.matches(
                    peer,
                    thread,
                    row,
                    revision,
                    m["workspace_root"].as_str(),
                ) {
                    return Err("请先在桌面确认已注册的工作目录。".into());
                }
                let (entry, prepared) = panel::agent(db, m)?;
                Action::Agent(
                    Session {
                        id: Uuid::new_v4(),
                        submission,
                        prior_turn: None,
                        created: chrono::Utc::now(),
                        peer,
                        thread: thread.into(),
                        row,
                        revision,
                        propose: m["mode"] == "propose_diff",
                        binding: profile::identity(&prepared)?,
                        entry: Box::new(entry),
                        history: Box::new(history::Origin::new(
                            project,
                            m["goal"].as_str().ok_or(EXPIRED)?,
                        )),
                        link: None,
                        parent: None,
                    },
                    Box::new(prepared),
                )
            }
            _ => match panel::prepare(db, m)? {
                panel::Reply::Ready(value) => return Ok(Some(value)),
                panel::Reply::Review(change) => Action::Manage(change),
            },
        };
        if self.host.plugins.pending.is_some()
            || self.host.plugins.running.is_some()
            || self.host.plugins.retained().is_some()
            || self.studio.runtime.busy(Service::Tools)
            || !self.studio.tools.plugin_idle()
        {
            return Err(BUSY.into());
        }
        let mut request = json!({"type":kind});
        if let Some(id) = m["id"].as_str().filter(|s| s.len() <= 256) {
            request["id"] = json!(id);
        }
        if let Action::Agent(session, _) = &mut action {
            session.submission = submission;
            let mut frame = session.frame("acp.session.event", "offered");
            frame["progress_tail"] = json!("请在桌面点击「待审批」，核对并确认本次运行。");
            self.host.send(peer, frame);
        }
        self.host.plugins.pending = Some(Pending {
            ticket: Uuid::new_v4(),
            peer,
            received: Instant::now(),
            ready: false,
            revoked: false,
            request,
            action,
        });
        self.notice = "Chrome 请求审批，点击「待审批」核对本次请求。".into();
        cx.notify();
        Ok(None)
    }

    fn revoke_panel_workspaces(&mut self, cx: &mut Context<Self>) {
        // Dropping prompt tickets and bindings also invalidates shared PTY
        // views. Do not close an unrelated, desktop-only terminal.
        let state = &mut self.host.plugins;
        state.workspaces = Default::default();
        state.reviews.clear();
        if let Some(p) = state.pending.as_mut()
            && let Action::Handoff(q) = &p.action
        {
            q.cancel();
            p.revoked = true;
        }
        if let Some(run) = &state.running {
            run.cancel.0.store(true, Ordering::Release);
        }
        let reject = state.pending.take_if(|p| {
            matches!(p.action, Action::Agent(..))
                || p.request["type"] == "modules.set_enabled"
                || p.request["type"] == "acp.toggle_enabled"
                || matches!(&p.action, Action::Handoff(q) if !q.working())
                || matches!(&p.action, Action::Report(_))
                || matches!(&p.action, Action::WorkspaceRead(_))
        });
        if let Some(p) = reject {
            p.reject(&self.host, EXPIRED);
        }
        if let Some(last) = self.host.plugins.previous.as_ref() {
            self.end_agent(last.session.id, cx);
        }
        self.notice =
            "已停用扩展工作区请求，已取消目录选择与待处理的编程接力。请核对已完成的文件改动。"
                .into();
        cx.notify();
    }

    pub(crate) fn answer_acp(
        &mut self,
        job: u64,
        ticket: Uuid,
        approve: bool,
        clicks: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if clicks > 1
            || !w.is_window_active()
            || self.page != Page::Resources
            || !self.studio.tools.show
        {
            return;
        }
        let runtime = &self.studio.runtime;
        let Some(activity) = runtime.acp.as_ref().filter(|a| a.job == job) else {
            return;
        };
        if !runtime
            .running()
            .iter()
            .any(|r| r.id == job && r.kind == Kind::Agent && !r.stopping())
        {
            return;
        }
        let valid = !self.studio.quitting
            && !self.studio.migration.busy()
            && self
                .host
                .plugins
                .running
                .as_ref()
                .is_none_or(|r| r.job == job && r.session.valid(self));
        if !activity.answer(ticket, approve && valid) {
            self.notice = "该请求已处理或已失效，请核对当前任务。".into();
        } else if !valid {
            self.notice = "会话或目录已变化，未批准读取。".into();
        } else {
            self.notice.clear();
        }
        cx.notify();
    }
    fn acp_progress(&self, r: &Running) -> Option<(&'static str, String)> {
        let state = self
            .studio
            .runtime
            .acp
            .as_ref()
            .filter(|a| a.job == r.job)?
            .snapshot();
        let (phase, summary) = if state.stopping {
            ("stopping", "正在停止本轮，等待程序退出。".to_owned())
        } else if state.pending.is_some() {
            (
                "permission",
                "助手申请读取文件，请在桌面点击「待审批」，核对路径并决定是否允许本次读取。"
                    .to_owned(),
            )
        } else if !state.lines.is_empty() {
            ("working", state.lines.join("\n"))
        } else {
            return None;
        };
        // The panel only receives client-generated labels and counters. Never
        // forward agent-supplied titles, paths, plan content or permissions.
        Some((phase, summary))
    }

    fn publish_acp_progress(&mut self) {
        let Some(update) = self
            .host
            .plugins
            .running
            .as_ref()
            .and_then(|r| self.acp_progress(r))
        else {
            return;
        };
        let Some(r) = self.host.plugins.running.as_mut() else {
            return;
        };
        let phase = update.0;
        if r.last_progress.as_ref() == Some(&update) {
            return;
        }
        let mut event = r.session.frame("acp.session.event", "running");
        event["acp_phase"] = json!(phase);
        event["progress_tail"] = json!(update.1);
        let peer = r.session.peer;
        r.last_progress = Some(update);
        self.host.send(peer, event);
    }

    pub(super) fn plugin_tick(&mut self, cx: &mut Context<Self>) {
        if let Some(turn) = self.host.plugins.interrupted.take() {
            self.finish_panel_history(Some(turn), "unknown", cx);
        }
        self.expire_agent(cx);
        self.expire_reviews();
        self.poll_mcp(cx);
        self.poll_workspace_read(cx);
        self.poll_handoff(cx);
        let state = &mut self.host.plugins;
        if let Some(p) = state
            .pending
            .take_if(|p| p.revoked || p.received.elapsed() >= TTL)
        {
            p.reject(&self.host, EXPIRED);
            if self.notice.starts_with("Chrome 请求审批") {
                self.notice = EXPIRED.into();
            }
            cx.notify();
        } else if let Some(p) = &mut state.pending
            && !p.ready
            && p.received.elapsed() >= WAIT
        {
            p.ready = true;
            cx.notify();
        }
        let Some(run) = &self.host.plugins.running else {
            return;
        };
        let busy = self
            .studio
            .runtime
            .running()
            .iter()
            .any(|r| r.id == run.job);
        // A process can close its conversation before GPUI receives the
        // worker's exit. Keep its job until the durable outcome is known.
        if busy && run.session.authorized(self) {
            self.publish_acp_progress();
            return;
        }
        let Some(run) = self.host.plugins.running.take() else {
            return;
        };
        let done = self
            .local
            .as_ref()
            .and_then(|db| db.job(run.job).ok())
            .is_some_and(|j| j.saved());
        if done && !busy && !run.cancel.0.load(Ordering::Acquire) && run.session.valid(self) {
            self.completed_agent(run.session, run.job, cx);
            self.finish_panel_history(run.history, "completed", cx);
        } else {
            let mut event = run.session.frame("acp.session.event", "closed");
            let outcome = if busy {
                "unknown"
            } else if run.cancel.0.load(Ordering::Acquire) {
                "stopped"
            } else {
                "failed"
            };
            event["turn_outcome"] = json!(outcome);
            if let (Some(db), Some(id)) = (self.local.as_ref(), run.session.submission) {
                let _ = db.settle_acp(run.session.row, id, outcome);
            }
            let refused = outcome == "failed"
                && self
                    .studio
                    .runtime
                    .acp
                    .as_ref()
                    .is_some_and(|a| a.job == run.job && a.denied());
            event["acp_phase"] = json!(if refused { "denied" } else { outcome });
            event["can_follow_up"] = json!(false);
            event["process_retained"] = json!(false);
            event["error"] = json!(match (outcome, refused) {
                ("stopped", _) => "本轮已停止。请核对已执行的操作。",
                ("unknown", _) => "连接已失效，无法确认结果。请在桌面核对。",
                (_, true) => "有工具操作未获授权，本轮未完成。",
                _ => "本轮未完成，请在桌面查看原因。",
            });
            self.attach_acp_summary(&mut event, run.job);
            self.host.send(run.session.peer, event);
            self.finish_panel_history(run.history, if refused { "denied" } else { outcome }, cx);
        }
        cx.notify();
    }

    pub(crate) fn plugin_awaiting_review(&self) -> bool {
        self.host
            .plugins
            .pending
            .as_ref()
            .is_some_and(|p| p.awaiting_review(p.received.elapsed()))
    }

    pub(crate) fn plugin_agent_summary(&self) -> Option<&str> {
        let Action::Agent(_, prepared) = &self.host.plugins.pending.as_ref()?.action else {
            return None;
        };
        prepared.agent_summary()
    }

    pub(crate) fn plugin_review(&self) -> Option<(Uuid, &str, bool, bool)> {
        let p = self.host.plugins.pending.as_ref()?;
        let (summary, run) = match &p.action {
            Action::Manage(change) => (change.summary.as_str(), false),
            Action::Agent(_, prep) => (prep.preview.as_str(), true),
            Action::Mcp(q) => (q.preview.as_str(), true),
            Action::WorkspaceRead(q) => (q.preview.as_str(), false),
            Action::Handoff(q) => (q.preview.as_str(), false),
            Action::Report(q) => (q.preview.as_str(), false),
        };
        Some((p.ticket, summary, p.allow(p.ticket, 1), run))
    }

    pub(crate) fn answer_plugin(
        &mut self,
        id: Uuid,
        approve: bool,
        clicks: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self
            .host
            .plugins
            .pending
            .take_if(|p| p.ticket == id && (!approve || p.allow(id, clicks)))
        else {
            return;
        };
        cx.notify();
        if !approve {
            match &p.action {
                Action::Mcp(q) if !q.working() => q.record_approval_wait(p.received.elapsed()),
                Action::WorkspaceRead(q) if !q.working() => {
                    q.record_approval_wait(p.received.elapsed());
                }
                _ => {}
            }
            if !p.revoked
                && !self.studio.quitting
                && !self.studio.migration.busy()
                && p.received.elapsed() < TTL
                && matches!(&p.action,Action::Agent(session,_) if session.can_resume_after_denial(self))
            {
                let Action::Agent(session, _) = p.action else {
                    unreachable!()
                };
                self.decline_followup(session, &p.request);
                self.notice = "已拒绝本次追问，原会话仍可继续。".into();
                return;
            }
            p.reject(&self.host, "user_denied");
            self.notice = if matches!(&p.action, Action::Mcp(_)) {
                "已停止本次 MCP 请求，未向模型发送结果。"
            } else {
                "已拒绝扩展请求。"
            }
            .into();
            return;
        }
        if self.studio.quitting
            || self.studio.migration.busy()
            || !self.host.active(p.peer)
            || !self.host.peers.contains(&p.peer)
            || self.page != Page::Resources
            || !self.studio.tools.show
            || !self.studio.tools.plugin_idle()
            || !w.is_window_active()
            || self.studio.runtime.busy(Service::Tools)
        {
            p.reject(&self.host, EXPIRED);
            self.notice = EXPIRED.into();
            return;
        }
        let Some(db) = self.local.as_ref() else {
            return;
        };
        match p.action {
            Action::Report(q) => match q.confirm(self) {
                Ok(()) => self.notice = "外部报告已保存，代码和测试仍未核验。".into(),
                Err(e) => {
                    q.deny(&self.host, EXPIRED);
                    self.notice = e;
                }
            },
            Action::Handoff(q) => {
                if let Err(e) = q.confirm(self) {
                    self.notice = e;
                }
            }
            Action::Mcp(q) => {
                q.record_approval_wait(p.received.elapsed());
                if let Err(e) = q.approve(p.peer, self) {
                    self.notice = e;
                }
            }
            Action::WorkspaceRead(q) => {
                q.record_approval_wait(p.received.elapsed());
                (*q).approve(self);
            }
            Action::Manage(change) => match change.approve(db) {
                Ok(reply) => {
                    if p.request["type"] == "acp.toggle_enabled" && reply["enabled"] == false {
                        self.host.plugins.workspaces = Default::default();
                        if let Some(last) = self.host.plugins.previous.take() {
                            let mut event = last.session.frame("acp.session.event", "closed");
                            event["manual_entry_supported"] = json!(false);
                            event["pending_diffs"] = json!([]);
                            self.host.send(last.session.peer, event);
                        }
                    }
                    self.host.response(p.peer, &p.request, reply.clone());
                    for &other in &self.host.peers {
                        if other != p.peer {
                            self.host.send(other, reply.clone());
                        }
                    }
                    if p.request["type"] == "modules.set_enabled" {
                        self.profiles_changed(db);
                    } else {
                        self.host_config_changed();
                    }
                    self.load_profiles();
                    self.notice = "已更新本机连接。".into();
                }
                Err(_) => {
                    self.notice = "连接已变化或设置无效，请在桌面确认。".into();
                    self.host.response(p.peer,&p.request,json!({"type":"error","request_type":p.request["type"],"error":self.notice}));
                }
            },
            Action::Agent(mut session, prepared) => {
                session.prior_turn = None;
                if !session.valid(self)
                    || db.ticket_for(session.row).is_some()
                    || self.host.parsing_for(&session.thread)
                    || !prepared.can_confirm(prepared.ticket, clicks)
                {
                    session.deny(&self.host, &p.request, EXPIRED);
                    self.notice = EXPIRED.into();
                    return;
                }
                // Reserve before crossing the side-effect boundary. If the app exits
                // between reservation and a reply, the receipt stays unknown.
                if let Some(id) = session.submission {
                    let reason = match db.reserve_acp(session.row, id) {
                        Ok(true) => None,
                        Ok(false) => Some(DUPLICATE),
                        Err(_) => Some("未能记录本次请求，未启动助手。请核对桌面存储后再试。"),
                    };
                    if let Some(reason) = reason {
                        session.deny(&self.host, &p.request, reason);
                        self.notice = reason.into();
                        return;
                    }
                }
                self.run_task(Request::Execute(prepared), cx);
                if let Some(job) = self
                    .studio
                    .runtime
                    .running()
                    .iter()
                    .find(|j| j.kind == Kind::Agent)
                {
                    if let Some(a) = self.studio.runtime.acp.as_ref().filter(|a| a.job == job.id) {
                        a.set_origin(format!("Chrome · {}", session.entry.name));
                    }
                    self.host.response(
                        p.peer,
                        &p.request,
                        session.frame(
                            if p.request["type"] == "acp.session.prompt" {
                                "acp.session.prompt.accepted"
                            } else {
                                "acp.ui_start.accepted"
                            },
                            "running",
                        ),
                    );
                    self.host
                        .send(p.peer, session.frame("acp.session.event", "running"));
                    let history = session.history.start(
                        session.row,
                        job.id,
                        &session.entry.name,
                        session.entry.connection_id(),
                        session.propose,
                    );
                    let history = if self
                        .local
                        .as_ref()
                        .is_some_and(|db| history.save(db).is_ok())
                    {
                        Some(history)
                    } else {
                        self.notice =
                            "本轮已启动，但未能保存 ACP 历史。请核对本轮结果，不要重复发送。"
                                .into();
                        None
                    };
                    self.host.plugins.running = Some(Running {
                        session,
                        history,
                        job: job.id,
                        cancel: Cancel(job.cancel_token()),
                        last_progress: None,
                    });
                } else {
                    if let (Some(db), Some(id)) = (self.local.as_ref(), session.submission) {
                        let _ = db.settle_acp(session.row, id, "failed");
                    }
                    session.deny(&self.host, &p.request, BUSY);
                }
            }
        }
    }
}
