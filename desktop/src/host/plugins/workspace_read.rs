//! A chat turn can only request a read from the picker binding it started
//! with. Neither approval is delegated to the browser or to a cruise tier.
use super::*;
use crate::library::{policy, workspace::Request as Read};

const LIST: &str = "workspace_list_dir";
const FILE: &str = "workspace_read_file";
const FAILED: &str = "无法读取本次内容。请核对共享目录、文件类型和大小，或检查是否含敏感信息。";

fn definitions() -> [Value; 2] {
    [(LIST, "列出当前对话已选工作区内一层子目录和文本文件，最多 64 项。path 为相对路径，默认 .。只读，需桌面批准。"),
     (FILE, "预览当前对话工作区中的普通 UTF-8 文件，仅前 12 KiB，文件最大 512 KiB。请使用清单中列出的相对路径，需桌面批准。")]
    .map(|(name,description)| json!({"type":"function","function":{"name":name,"description":description,
      "parameters":{"type":"object","properties":{"path":{"type":"string","minLength":1,"maxLength":512}},
        "required":if name==FILE {json!(["path"])} else {json!([])},"additionalProperties":false}}}))
}

enum Stage {
    Prepare(Read),
    Running(Cancel, async_channel::Receiver<Outcome>),
    Release(Value),
}
pub(super) struct Prompt {
    pub(super) thread: String,
    pub(super) preview: String,
    ticket: u64,
    grant: Uuid,
    peer: u64,
    name: String,
    reply: async_channel::Sender<Outcome>,
    approval_wait_ms: std::sync::Arc<std::sync::atomic::AtomicU64>,
    active_clock: std::sync::Arc<crate::host::ActiveClock>,
    stage: Stage,
}

impl Workspace {
    pub(in crate::host) fn workspace_read_tools(
        &self,
        peer: u64,
        thread: &str,
        tools: &mut Vec<Value>,
    ) -> Option<Uuid> {
        let selection = self.checked_selection(peer, thread)?;
        policy::root(&selection.path)?;
        let definitions = definitions();
        if tools.len() + definitions.len() > crate::inference::MAX_TOOLS {
            return None;
        }
        tools.extend(definitions);
        Some(selection.ticket)
    }

    pub(crate) fn workspace_read_review(
        &self,
    ) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
        let Action::WorkspaceRead(q) = &self.host.plugins.pending.as_ref()?.action else {
            return None;
        };
        Some(match q.stage {
            Stage::Prepare(_) => (
                "本机模型申请查看工作区",
                "仅本次读取",
                "拒绝",
                "只读取所列目录或文件。发送内容前会再次请你核对。",
            ),
            Stage::Running(..) => (
                "正在读取工作区",
                "等待读取",
                "停止",
                "读取结果暂时留在本机，不会自动发送。",
            ),
            Stage::Release(_) => (
                "核对将发给本机模型的内容",
                "发送本次结果",
                "不发送",
                "请检查是否含有敏感信息。回答可能包含原文，并会出现在对话记录和 Chrome 侧栏。",
            ),
        })
    }

    pub(super) fn poll_workspace_read(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.host.plugins.pending.as_ref() else {
            return;
        };
        let Action::WorkspaceRead(q) = &p.action else {
            return;
        };
        if p.revoked || p.received.elapsed() >= TTL || !q.active(self) {
            q.deny();
            self.host.plugins.pending = None;
            self.notice = EXPIRED.into();
            cx.notify();
            return;
        }
        let Stage::Running(_, rx) = &q.stage else {
            if !p.ready && p.received.elapsed() >= WAIT {
                self.notice = "请在「工作资源 → 程序与工具」核对本次工作区读取。".into();
            }
            return;
        };
        let result = match rx.try_recv() {
            Err(async_channel::TryRecvError::Empty) => return,
            Ok(Ok(data)) => data,
            _ => {
                let _ = q.reply.try_send(Err(FAILED.into()));
                self.host.plugins.pending = None;
                self.notice = FAILED.into();
                cx.notify();
                return;
            }
        };
        if let Some(p) = &mut self.host.plugins.pending
            && let Action::WorkspaceRead(q) = &mut p.action
        {
            q.preview = if let Some(text) = result["content"].as_str() {
                let limit = if result["truncated"] == true {
                    "（已截断）"
                } else {
                    ""
                };
                format!("相对路径  {}{limit}\n\n{text}", result["path"])
            } else {
                format!("{result:#}")
            };
            q.stage = Stage::Release(result);
            // Second human confirmation (Stage::Release) pauses active budget
            // accounting until the user approves or denies release (R6-P1-04).
            q.active_clock.begin_approval();
            p.ticket = Uuid::new_v4();
            p.received = Instant::now();
            p.ready = false;
            self.notice = "已读取工作区，请核对内容后决定是否发送。".into();
            cx.notify();
        }
    }
}

impl Host {
    /// Deterministic live workspace authorization check shared between whole-batch
    /// preflight and runtime dispatch so a revoked workspace binding never allows
    /// earlier writes in the same batch to commit (`R31-P1-06`).
    pub(in crate::host) fn validate_workspace_read_preflight(
        &self,
        db: &Store,
        ticket: u64,
        name: &str,
        args: &Value,
    ) -> Result<(u64, Uuid, String, std::path::PathBuf, Read)> {
        if self.plugins.pending.is_some()
            || self.plugins.running.is_some()
            || self.plugins.retained().is_some()
        {
            return Err(BUSY.into());
        }
        let run = self.live.get(&ticket).ok_or(EXPIRED)?;
        let peer = run.peer.ok_or(EXPIRED)?;
        let grant = run.workspace_read.ok_or(EXPIRED)?;
        let thread = &run.turn.thread;
        let selected = self
            .plugins
            .workspaces
            .for_read(peer, thread, grant)
            .ok_or(EXPIRED)?;
        if !self.tools
            || run.remote_read.is_some()
            || run.remote_browser.is_some()
            || run.overlay
            || run.worker.is_some()
            || run.feedback.next.is_some()
            || self.loops.contains_key(thread)
            || !self.browser.panel_surface(peer)
            || self.browser.gate(peer, thread).is_err()
            || self.browser.revision(thread) != run.fleet_revision
            || db.ticket_for(run.turn.row) != Some(ticket)
            || !workspace::allowed(db, run.turn.row)
            || !matches!(name, LIST | FILE)
        {
            return Err(EXPIRED.into());
        }
        let request = Read::parse(name == FILE, args)?;
        Ok((peer, grant, thread.clone(), selected.path.clone(), request))
    }

    pub(in crate::host) fn dispatch_workspace_read(
        &mut self,
        db: &Store,
        call: &ToolRequest,
    ) -> Result<async_channel::Receiver<Outcome>> {
        let (peer, grant, thread, selected_path, request) =
            self.validate_workspace_read_preflight(db, call.ticket, &call.name, &call.args)?;
        let preview = format!(
            "本次工作区  {}\n{}",
            selected_path.display(),
            request.description()
        );
        let (reply, rx) = async_channel::bounded(1);
        call.active_clock.begin_approval();
        let q = Prompt {
            thread,
            preview,
            ticket: call.ticket,
            grant,
            peer,
            name: call.name.clone(),
            reply,
            approval_wait_ms: call.approval_wait_ms.clone(),
            active_clock: call.active_clock.clone(),
            stage: Stage::Prepare(request),
        };
        self.plugins.pending = Some(q.pending());
        Ok(rx)
    }
}

impl Prompt {
    fn pending(self) -> Pending {
        Pending {
            ticket: Uuid::new_v4(),
            peer: self.peer,
            request: Value::Null,
            received: Instant::now(),
            ready: false,
            revoked: false,
            action: Action::WorkspaceRead(Box::new(self)),
        }
    }
    pub(super) fn working(&self) -> bool {
        matches!(self.stage, Stage::Running(..))
    }
    pub(super) fn record_approval_wait(&self, wait: Duration) {
        let ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
        self.approval_wait_ms.fetch_add(ms, Ordering::AcqRel);
        if self.active_clock.in_approval() {
            self.active_clock.end_approval();
        } else {
            self.active_clock.add_approval_wait(wait);
        }
    }
    pub(super) fn deny(&self) {
        if let Stage::Running(cancel, _) = &self.stage {
            cancel.0.store(true, Ordering::Release);
        }
        let _ = self
            .reply
            .try_send(Ok(json!({"success":false,"error_code":"user_denied"})));
    }
    fn active(&self, s: &Workspace) -> bool {
        !self.reply.is_closed()
            && s.host.tools
            && !s.host.loops.contains_key(&self.thread)
            && s.panel_grant(self.peer, &self.thread) == Some(self.grant)
            && s.host.live.get(&self.ticket).is_some_and(|r| {
                r.workspace_read == Some(self.grant)
                    && r.peer == Some(self.peer)
                    && r.turn.thread == self.thread
                    && !r.board_closed
                    && !r.overlay
                    && r.worker.is_none()
                    && r.feedback.next.is_none()
            })
    }
    fn selection<'a>(&self, s: &'a Workspace) -> Option<&'a workspace::Selection> {
        let db = s.local.as_ref()?;
        let row = db.host_id(&self.thread, false).ok()?;
        if !self.active(s)
            || db.ticket_for(row) != Some(self.ticket)
            || !store::packs::permits(&db.host_row(row).ok()?, &self.name)
        {
            return None;
        }
        s.checked_selection(self.peer, &self.thread)
            .filter(|binding| binding.ticket == self.grant)
    }
    pub(super) fn approve(mut self, s: &mut Workspace) {
        let Some(selected) = self.selection(s) else {
            self.deny();
            s.notice = EXPIRED.into();
            return;
        };
        match self.stage {
            Stage::Prepare(request) => {
                let path = selected.path.clone();
                let identity = selected.identity;
                let stop = Arc::new(AtomicBool::new(false));
                let cancel = Cancel(stop.clone());
                let (tx, rx) = async_channel::bounded(1);
                if std::thread::Builder::new()
                    .name("workspace-read".into())
                    .spawn(move || {
                        let _ = tx.try_send(request.run(&path, identity, &stop));
                    })
                    .is_err()
                {
                    let _ = self.reply.try_send(Err(BUSY.into()));
                    s.notice = BUSY.into();
                    return;
                }
                self.stage = Stage::Running(cancel, rx);
                s.host.plugins.pending = Some(self.pending());
                s.notice = "正在读取本次批准的工作区内容。".into();
            }
            Stage::Release(data) => {
                let result = json!({"success":true,"untrusted":true,"data":data});
                s.notice = if self.reply.try_send(Ok(result)).is_ok() {
                    "已向本机模型发送本次核对的工作区内容。"
                } else {
                    EXPIRED
                }
                .into();
            }
            Stage::Running(..) => self.deny(),
        }
    }
}
#[cfg(test)]
mod tests;
