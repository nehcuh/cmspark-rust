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
#[cfg(target_os = "macos")]
pub(crate) mod apps;
mod attachment;
pub(crate) mod book;
mod browser;
mod chat_config;
pub(crate) mod control;
pub(crate) mod cruise;
mod desktop_input;
pub(crate) mod desktop_web;
pub(crate) mod env;
mod fleet;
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
mod plugins;
mod probe;
mod progress;
mod resume;
mod routes;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tool_revocation;
pub(crate) mod uploads;
mod vault;
pub(crate) mod wire;

type Outcome = Result<Value>;
pub(crate) struct ToolRequest {
    ticket: u64,
    name: String,
    args: Value,
    reply: async_channel::Sender<Result<async_channel::Receiver<Outcome>>>,
}
struct Live {
    turn: Turn,
    peer: Option<u64>,
    mcp: Option<plugins::McpGrant>,
    fleet_revision: Option<u64>,
    board_closed: bool,
    worker: Option<fleet::Owner>,
    overlay: bool,
    tools_offered: bool,
    desktop_web_epoch: Option<u64>,
    web_intent: Option<web_intent::Intent>,
    cruise_ticket: Option<uuid::Uuid>,
    workspace_read: Option<uuid::Uuid>,
    remote_read: Option<remote_read::Grant>,
    #[cfg(target_os = "macos")]
    launch: Option<(uuid::Uuid, apps::Scope)>,
    pending: String,
    files: Vec<String>,
    feedback: progress::Feedback,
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

pub struct Host {
    pub extension: Entity<InputState>,
    pub pair_advanced: bool,
    pub pair_settings: bool,
    pub(crate) chat_setup: Option<(u64, inference::Provider)>,
    pairing_notice: Option<String>,
    pub server: Option<wire::Server>,
    pub status: String,
    pub tools: bool,
    pub(crate) web_draft: Option<String>,
    pub(crate) research_enabled: bool,
    pub(super) quick_research: bool,
    research_prompt: Option<uuid::Uuid>,
    pub(crate) research_status: HashMap<u64, &'static str>,
    pub(crate) cruise: cruise::State,
    pub(crate) digests: manage::Digests,
    probes: HashMap<u64, probe::Running>,
    suggestions: HashMap<u64, probe::semantic::Proposal>,
    context_reviews: HashMap<u64, routes::ContextReview>,
    remote: Option<(inference::Endpoint, String, u64)>,
    cruise_watchers: HashSet<u64>,
    remote_epoch: u64,
    remote_read: Option<remote_read::Grant>,
    pub peers: HashSet<u64>,
    handoff: Option<handoff::Pending>,
    pub(crate) handoff_status: String,
    board_editors: HashMap<String, (u64, u64, uuid::Uuid)>,
    followup_key: ring::hmac::Key,
    advice: fleet::Advice,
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
    fn cancel_queue(&mut self, id: &str, reason: &str) -> bool {
        let Some(queue) = self.queued.remove(id) else {
            return false;
        };
        for (peer, m) in queue {
            self.response(
                peer,
                &m,
                json!({"type":"chat.error","thread_id":id,"error":reason}),
            );
        }
        true
    }
    fn cancel_queues(&mut self) {
        for id in self.queued.keys().cloned().collect::<Vec<_>>() {
            self.cancel_queue(&id, "cancelled");
        }
    }
    pub fn new(local: Option<&Store>, w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let research = local.and_then(|db| db.get(research::PREFERENCE).ok().flatten());
        let extension = local
            .and_then(|s| s.get("paired_extension").ok().flatten())
            .unwrap_or_default();
        Self {
            extension: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("Chrome 扩展 ID · 32 位")
                    .default_value(extension)
            }),
            pair_advanced: false,
            pair_settings: false,
            chat_setup: None,
            pairing_notice: None,
            server: None,
            status: String::new(),
            tools: false,
            web_draft: None,
            // Older consent mentioned only the main editor.
            research_enabled: matches!(research.as_deref(), Some("on" | "both")),
            quick_research: research.as_deref() == Some("both"),
            research_prompt: None,
            research_status: HashMap::new(),
            cruise: Default::default(),
            digests: Default::default(),
            probes: Default::default(),
            suggestions: Default::default(),
            context_reviews: Default::default(),
            remote: None,
            cruise_watchers: HashSet::new(),
            remote_epoch: 0,
            remote_read: None,
            peers: HashSet::new(),
            handoff: None,
            handoff_status: String::new(),
            board_editors: Default::default(),
            advice: Default::default(),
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
    fn active(&self, peer: u64) -> bool {
        self.server.as_ref().is_some_and(|s| s.active(peer))
    }
    fn send(&self, peer: u64, msg: Value) {
        if let Some(server) = &self.server
            && !server.send(peer, msg)
        {
            server.disconnect(peer);
        }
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
        if !self.peers.is_empty()
            && let Ok(row) = db.host_row(id)
        {
            self.broadcast(json!({"type":"thread.updated","thread":row}));
        }
    }
    pub(crate) fn ensure_removable(&self, id: &str) -> Result<()> {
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
            self.updated(db, turn.row);
            if retry {
                if let Ok(history) = db.host_history(turn.row) {
                    self.broadcast(history);
                }
            } else {
                self.broadcast(turn.user.clone());
            }
            self.live.insert(
                ticket,
                Live {
                    turn,
                    peer,
                    mcp: None,
                    fleet_revision: None,
                    board_closed: false,
                    worker: None,
                    overlay: false,
                    tools_offered: false,
                    desktop_web_epoch: None,
                    web_intent: None,
                    cruise_ticket: None,
                    workspace_read: None,
                    remote_read: None,
                    #[cfg(target_os = "macos")]
                    launch: None,
                    pending: String::new(),
                    files: vec![],
                    feedback: Default::default(),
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
    pub fn finished(
        &mut self,
        db: &Store,
        ticket: u64,
        result: &Result<Option<inference::CacheRead>>,
        commit: &Result<bool>,
    ) -> Option<String> {
        self.flush(ticket);
        self.plugins.retire_mcp(ticket);
        let run = self.live.remove(&ticket)?;
        let id = run.turn.thread.as_str();
        let frames = self.browser.stop(id);
        self.send_all(frames);
        let reply = if matches!(commit, Ok(true)) && result.is_ok() {
            db.host_reply(&run.turn).map(|body|json!({"type":"chat.done","thread_id":id,"message_id":run.turn.reply,"content":body,"finish_reason":"stop"}))
        } else {
            Err(if commit.is_err() {
                "回复保存失败，请重新打开会话".to_owned()
            } else {
                result
                    .as_ref()
                    .err()
                    .cloned()
                    .unwrap_or_else(|| "任务已停止".into())
            })
        };
        let terminal_ok = reply.is_ok();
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
        self.broadcast(
            reply.unwrap_or_else(|e| json!({"type":"chat.error","thread_id":id,"error":e})),
        );
        if !run.files.is_empty()
            && let Some(peer) = run.peer
        {
            self.send(
                peer,
                json!({"type":"file.uploaded","thread_id":id,"files":run.files}),
            );
        }
        self.updated(db, run.turn.row);
        if !terminal_ok {
            self.cancel_queue(id, "queued_predecessor_failed");
            return None;
        }
        Some(run.turn.thread)
    }
    pub fn retire(&mut self, ticket: u64) {
        self.retire_request(ticket, None);
    }
    fn release_ticket(&mut self, ticket: u64) -> Option<Live> {
        self.plugins.retire_mcp(ticket);
        #[cfg(target_os = "macos")]
        self.apps.cancel(ticket);
        self.live.remove(&ticket)
    }
    fn retire_request(&mut self, ticket: u64, request: Option<(u64, &Value)>) {
        if let Some(run) = self.release_ticket(ticket) {
            let id = &run.turn.thread;
            if !run.files.is_empty()
                && let Some(peer) = run.peer
            {
                self.send(
                    peer,
                    json!({"type":"file.uploaded","thread_id":id,"files":run.files}),
                );
            }
            self.cancel_queue(id, "queued_predecessor_failed");
            let frames = self.browser.stop(id);
            self.send_all(frames);
            let msg = json!({"type":"chat.aborted","thread_id":id,"stopped":true,"cancelled":true});
            for &p in &self.peers {
                if let Some((_, m)) = request.filter(|(owner, _)| *owner == p) {
                    self.response(p, m, msg.clone());
                } else {
                    self.send(p, msg.clone());
                }
            }
        }
    }
    pub fn retire_all(&mut self) {
        self.suggestions.clear();
        self.probes.clear();
        self.digests.stop(None);
        self.cancel_upload();
        self.cancel_queues();
        for ticket in self.live.keys().copied().collect::<Vec<_>>() {
            self.retire(ticket);
        }
    }
    pub fn close(&mut self) {
        self.outbound_abort("BROWSER_DISCONNECTED");
        self.suggestions.clear();
        self.probes.clear();
        self.env.revoke(None);
        self.digests.revoke();
        self.remote = None;
        self.remote_read = None;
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
    // Event::Tool and Event::ToolReceipt share a FIFO. Only calls from
    // run_with_tools have that lifecycle (including a final cancellation).
    pub(crate) fn dispatch_tool_event(&mut self, call: ToolRequest) {
        let live = self.validate_cruise();
        let Some(db) = &self.local else { return };
        if !progress::is_control(&call.name)
            && let Err(e) = db.start_operation(call.ticket, &call.name)
        {
            let _ = call.reply.try_send(Err(e));
            return;
        }
        self.host.dispatch_checked(db, call, live);
    }
}

impl Host {
    #[cfg(test)]
    fn dispatch(&mut self, db: &Store, call: ToolRequest) {
        self.dispatch_checked(db, call, None);
    }
    fn dispatch_checked(
        &mut self,
        db: &Store,
        mut call: ToolRequest,
        live: Option<cruise::Binding>,
    ) {
        let answer = (|| {
            let run = self.live.get(&call.ticket).ok_or("任务已结束")?;
            if run.board_closed {
                return Err("任务板已结项，本轮不再执行工具。".into());
            }
            let peer = run
                .peer
                .filter(|p| self.active(*p) && (self.tools || run.remote_read.is_some()))
                .ok_or("浏览器连接或授权已失效")?;
            if let Some(epoch) = run.desktop_web_epoch
                && (self.web_connection() != Some((peer, epoch))
                    || !browser::tools()
                        .iter()
                        .any(|t| t["function"]["name"] == call.name))
            {
                return Err("网页任务的连接或工具范围已变化。".into());
            }
            let remote_notice = run
                .remote_read
                .map(|grant| self.remote_preview(grant, peer, &call.name, &call.args))
                .transpose()?;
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
                let (frames, rx) = self
                    .browser
                    .open_requested(peer, &run.turn.thread, target)?;
                self.send_all(frames);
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
                return self.dispatch_mcp(db, &call);
            }
            #[cfg(target_os = "macos")]
            if call.name == "host_app" {
                self.browser
                    .gate(peer, &run.turn.thread)
                    .map_err(|_| "对话已交接。")?;
                let (grant, scope) = run.launch.as_ref().ok_or("未授权启动应用。")?;
                return self
                    .apps
                    .dispatch(call.ticket, peer, *grant, scope, &call.args);
            }
            fleet::prepare(db, run.turn.row, &mut call)?;
            // No delegated, transferred or separately bound turn inherits a grant.
            let authority = run
                .cruise_ticket
                .filter(|_| {
                    run.worker.is_none()
                        && !run.overlay
                        && !run.desktop_web()
                        && run.remote_read.is_none()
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
            if let Some(notice) = remote_notice {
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
            }
            self.send_all(frames);
            Ok(rx)
        })();
        let _ = call.reply.try_send(answer);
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
        let extension = self.host.extension.read(cx).value();
        let extension = extension.trim();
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
            wire::Server::start(db.directory()?, port, extension, self.tx.clone())?
        };
        self.start_host(service, cx)
    }

    pub fn reopen_host(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let db = self.local.as_ref().ok_or("请使用独立版本")?;
        let (id, port, _) = wire::key::remembered(db.directory()?)?.ok_or("请先配对")?;
        if !matches!(port,p if p==wire::PORT || p==wire::PORT+1)
            || self.host.extension.read(cx).value().as_str() != id
        {
            return Err("扩展或端口已变化，请重新配对。".into());
        }
        self.open_host(port, true, cx)
    }

    pub fn pair_extension(&mut self, cx: &mut Context<Self>) -> Result<()> {
        if self.studio.quitting {
            return Err("工作区正在关闭".into());
        }
        if self.host.server.as_ref().is_some_and(wire::Server::expired) {
            self.close_host(false)?;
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
        if let Some(saved) = db.get("restore_paired_extension")?
            && !saved.is_empty()
            && extension.is_none_or(|id| saved != format!("{}:{}", id, service.port()))
        {
            db.set("restore_paired_extension", "")?;
            self.host.resume = false;
        }
        if let Some(id) = extension {
            db.set("paired_extension", id)?;
        }
        self.host.pair_advanced = false;
        self.host.server = Some(service);
        for ticket in db.live_tickets() {
            self.host.track(db, ticket, None, true);
        }
        self.host.status = "请将配对码粘贴到 Chrome 扩展侧栏。".into();
        self.host.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(60))
                    .await;
                if this
                    .update(cx, |s, cx| {
                        if s.host.server.as_ref().is_some_and(wire::Server::expired) {
                            let _ = s.close_host(false);
                            s.host.status = "配对码已过期，点击「配对」重新生成。".into();
                            if s.notice.is_empty() {
                                s.announce_pairing(s.host.status.clone());
                            }
                            cx.notify();
                            return;
                        }
                        s.reap_web_connections(cx);
                        for t in s.host.live.keys().copied().collect::<Vec<_>>() {
                            s.host.flush(t);
                        }
                        s.poll_meetings(cx);
                        s.poll_outbound(None, cx);
                        #[cfg(target_os = "macos")]
                        s.app_tick(cx);
                        #[cfg(windows)]
                        s.host.expire_identity();
                        s.plugin_tick(cx);
                        if s.host.expire_handoff() {
                            cx.notify();
                        }
                        s.host.expire_upload();
                        #[cfg(target_os = "macos")]
                        s.tick_window_scan(cx);
                        s.host.expire_history();
                        s.host.suggestions.retain(|_, proposal| proposal.active());
                        s.reap_loops();
                        s.reap_workers(None);
                        s.validate_cruise();
                        if s.host.cruise.changed_since_tick() {
                            s.broadcast_cruise();
                            cx.notify();
                        }
                        let frames = s.host.browser.tick();
                        s.host.send_all(frames);
                        let gone = s
                            .host
                            .peers
                            .iter()
                            .filter(|p| !s.host.active(**p))
                            .copied()
                            .collect::<Vec<_>>();
                        for peer in gone {
                            s.host_disconnected(peer);
                            s.refresh(cx);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        Ok(())
    }
    fn host_disconnected(&mut self, peer: u64) {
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
        self.revoke_remote_read();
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
        if let Some(db) = self.local.as_ref() {
            self.host.stop_loops(db, Some(peer));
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
            self.stop_extension_turns();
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
            self.stop_disconnected_turn(ticket, id);
        }
    }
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
        let opted_in = self.host.resume;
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
            self.host.status = "已关闭扩展连接。".into();
            clear.map_err(|_| "连接已关闭，但未能取消下次自动连接。请检查磁盘后重试。")?;
        }
        Ok(())
    }
    fn sync_pairing_id(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        let id = self
            .host
            .server
            .as_ref()
            .and_then(wire::Server::extension_id)
            .ok_or("请重新配对")?;
        let db = self.local.as_ref().ok_or("请使用独立版")?;
        if self.host.extension.read(cx).value().as_str() != id {
            self.host
                .extension
                .update(cx, |i, cx| i.set_value(id.to_owned(), w, cx));
        }
        if db.get("paired_extension")?.as_deref() != Some(id) {
            db.set("paired_extension", id)?;
        }
        Ok(())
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
                let status = if self.sync_pairing_id(w, cx).is_ok() {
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
                        self.reset_host_remote();
                    } else {
                        self.host.cruise.reset();
                        self.revoke_remote_read();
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
                    self.host_config_changed();
                }
                let status = if self.sync_pairing_id(w, cx).is_ok() {
                    "Chrome 扩展已连接。"
                } else {
                    "已连接。暂时无法保存自动连接设置。"
                };
                self.pairing_status(status);
                cx.notify();
            }
            wire::Update::Disconnect(p) => {
                self.host_disconnected(p);
                self.refresh(cx);
            }
            wire::Update::Frame(p, m, _credit)
                if self.host.active(p) && self.host.peers.contains(&p) =>
            {
                if m.get("native_expected_context").is_some() {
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
        if let Some((p, m)) = self.host.queued.get_mut(id).and_then(|q| q.pop_front()) {
            if self.host.active(p) {
                self.handle_host(p, m, w, cx);
            }
            if self.host.live.values().any(|r| r.turn.thread == id) {
                return;
            }
            if let Some(db) = &self.local {
                let _ = self.host.stop_progress(db, id);
            }
        }
        self.host.cancel_queue(id, "queued_predecessor_failed");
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
        self.host.cruise.reset();
        #[cfg(target_os = "macos")]
        self.revoke_launch_grant();
        let mut failed = if let Some(db) = self.local.as_ref() {
            self.host.stop_loops(db, None)
        } else {
            std::mem::take(&mut self.host.loops).len()
        };
        let linked = self
            .host
            .live
            .iter()
            .filter(|(_, run)| run.tools_offered)
            .map(|(&ticket, run)| (ticket, run.turn.row))
            .collect::<Vec<_>>();
        for (ticket, row) in linked {
            if self.abort_host_turn(ticket, row, None, false).is_err() {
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
        self.host.remote_read = None;
        for (peer, id) in self.host.mini.cancel() {
            self.host
                .mini_result(peer, &id, Err("快速操作已停止。".into()));
        }
        #[cfg(target_os = "macos")]
        self.revoke_launch_grant();
        self.host.probes.values().for_each(|p| p.cancel());
        self.host.digests.stop(None);
        self.host.cancel_upload();
        if let Some(db) = self.local.as_ref() {
            self.host.stop_loops(db, None);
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
            self.stop_disconnected_turn(ticket, row);
        }
    }
    fn run_with_tools(
        &mut self,
        request: store::Request,
        endpoint: inference::Endpoint,
        tools: Vec<Value>,
        model: String,
    ) {
        let ticket = request.ticket;
        if let Some(run) = self.host.live.get_mut(&ticket) {
            run.tools_offered = true;
        }
        if model == self.chosen && endpoint.base() == self.endpoint {
            self.cache.pending.insert(ticket);
        }
        let intent = self
            .host
            .live
            .get(&ticket)
            .and_then(|run| run.web_intent.clone());
        let guided = intent.is_some();
        let chrome = tools.iter().any(|t| t["function"]["name"] == "list_tabs")
            && self
                .host
                .live
                .get(&ticket)
                .is_some_and(|run| run.worker.is_none() && !run.overlay);
        let request_usage = self.request_usage;
        let chat_endpoint = self.chat_endpoint(endpoint);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let cancel = request.cancel;
            let endpoint = match chat_endpoint {
                Ok(endpoint) => endpoint,
                Err(e) => {
                    let _ = tx.send_blocking(Event::Done(ticket, Err(e)));
                    return;
                }
            };
            let receipts = desktop_web::Receipts::for_intent(intent.as_ref());
            let final_text = std::cell::RefCell::new(String::new());
            let dispatch = |name: &str, mut args: Value| -> Outcome {
                final_text.borrow_mut().clear();
                let tab = args["tabId"].as_u64();
                if matches!(name, "screenshot" | "analyze_image") {
                    // Pin the preview to this exact model invocation. A tool cannot
                    // supply its own receiver or route a picture to a remote endpoint.
                    if endpoint.provider() != inference::Provider::Local
                        || !args.is_object()
                        || args.get("__receiver").is_some()
                    {
                        return Err("仅可向当前本机模型提交已查看的截图。".into());
                    }
                    args["__receiver"] = json!([model, endpoint.base()]);
                }
                let (reply, rx) = async_channel::bounded(1);
                tx.send_blocking(Event::Tool(ToolRequest {
                    ticket,
                    name: name.to_owned(),
                    args,
                    reply,
                }))
                .map_err(|_| "窗口已关闭")?;
                let value: Outcome = (|| {
                    let result = rx.recv_blocking().map_err(|_| "工具请求已停止")??;
                    result.recv_blocking().map_err(|_| "工具已停止")?
                })();
                if !progress::is_control(name) {
                    use store::diagnostics::Outcome;
                    let outcome = match &value {
                        Ok(v) if v["success"] == true => Outcome::Ok,
                        Ok(v) if v["error_code"] == "user_denied" => Outcome::Denied,
                        _ => Outcome::Failed,
                    };
                    tx.send_blocking(Event::ToolReceipt(ticket, name.to_owned(), outcome))
                        .map_err(|_| "工作区已退出")?;
                }
                if guided {
                    receipts.observe(name, tab, &value);
                    // A refusal ends a routed web task at the receipt.
                    if receipts.denied() {
                        return Err("网页操作已拒绝".into());
                    }
                }
                value
            };
            let result = (|| {
                // This is a one-shot action bound to the typed destination.
                // No model or page text can choose the new site's address.
                let mut messages = request.messages;
                let mut opened = None;
                if let Some(target) = intent.as_ref().and_then(|i| i.target.as_ref()) {
                    if cancel.load(std::sync::atomic::Ordering::Acquire) {
                        return Err("已停止打开网页。".into());
                    }
                    let receipt = dispatch("create_tab", json!({"url":target.address()})).map_err(|_| {
                        if target.task_window() {
                            "无法确认任务窗口，目标可能重定向或已被接手。请在 Chrome 核对登录和地址，勿重复执行。"
                        } else {
                            "未确认打开网页。请核对 Chrome 后台标签和扩展版本，勿重复操作。"
                        }
                    })?;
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
                        let place = if target.task_window() {
                            "任务窗口"
                        } else {
                            "后台标签页"
                        };
                        let _ = tx.send_blocking(Event::Chunk(
                            ticket,
                            format!("Chrome 已在{place} #{id} 打开 {}。", target.address()),
                        ));
                        return Ok(None);
                    }
                    opened = Some(id);
                }
                if intent.as_ref().is_some_and(|i| i.single_read()) {
                    web_intent::prepare_read(&mut messages, opened, &cancel, dispatch)?;
                    return endpoint.stream_measured(
                        &model,
                        messages,
                        cancel.clone(),
                        request_usage,
                        |chunk| {
                            let _ = tx.send_blocking(Event::Chunk(ticket, chunk));
                        },
                    );
                }
                if chrome {
                    web_intent::guide(&mut messages, intent.as_ref(), opened);
                }
                let task = intent.as_ref().is_some_and(web_intent::Intent::task_window);
                let mut tools = tools;
                if task {
                    tools.retain(|t| {
                        t["function"]["name"]
                            .as_str()
                            .is_some_and(web_intent::window_tool)
                    });
                }
                let scoped_dispatch = |name: &str, args: Value| {
                    if task
                        && (!web_intent::window_tool(name)
                            || opened.is_none()
                            || args["tabId"].as_u64() != opened)
                    {
                        return Err("任务窗口仅限操作已核对的网页。".into());
                    }
                    dispatch(name, args)
                };
                let result = endpoint.with_tools(
                    &model,
                    messages,
                    cancel.clone(),
                    tools,
                    scoped_dispatch,
                    |chunk| {
                        if guided {
                            final_text.borrow_mut().push_str(&chunk);
                        } else {
                            let _ = tx.send_blocking(Event::Chunk(ticket, chunk));
                        }
                    },
                );
                if task && result.is_err() {
                    return Err("任务窗口未取得完整回执。若页面未响应、需要登录或人工操作，请接手核对，勿重复提交。".into());
                }
                result
            })();
            let result = if guided {
                let outcome = receipts.finish(result);
                // Never show a model preamble that preceded an unapproved step.
                let text = final_text.into_inner();
                if outcome.is_ok()
                    && !text.is_empty()
                    && !cancel.load(std::sync::atomic::Ordering::Acquire)
                {
                    let _ = tx.send_blocking(Event::Chunk(ticket, text));
                }
                outcome
            } else {
                result
            };
            let _ = tx.send_blocking(Event::Done(ticket, result));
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
    pub fn reset_host_remote(&mut self) {
        self.host.cruise.reset();
        // Changing to a remote provider also retires the local tool grant.
        if !self.local_host_tools() {
            self.host.tools = false;
        }
        self.host.digests.revoke();
        self.host.remote_epoch = self.host.remote_epoch.wrapping_add(1);
        self.host.remote = None;
        self.stop_extension_turns();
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
