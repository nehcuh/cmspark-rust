//! Model requests never arrive as extension frames. Each discovery or
//! operation needs one native confirmation to launch and another to disclose
//! its exact, filtered result. The catalog dies with its owning chat ticket.
use super::*;
mod catalog;
use catalog::{Catalog, DISCOVER};

pub(in crate::host) struct McpGrant {
    revision: u64,
    entries: Vec<Profile>,
    catalogs: HashMap<String, Catalog>,
    allowed: Vec<String>,
}
fn selected(db: &Store, row: &Value) -> Option<Vec<Profile>> {
    if row["mcp_selection_mode"] != "manual"
        || row["execution_policy"] == "plan_readonly"
        || !panel::enabled(db).ok()?
    {
        return None;
    }
    let ids = row["active_mcp_server_ids"].as_array()?;
    let entries: Vec<_> = profile::list(db)
        .ok()?
        .into_iter()
        .filter(|p| {
            p.shared
                && !p.disabled
                && !p.http()
                && p.mode().mcp()
                && ids.iter().any(|id| id == &p.name)
        })
        .collect();
    (!entries.is_empty()).then_some(entries)
}

fn allowed(row: &Value, name: &str) -> bool {
    row["tool_whitelist"].is_null()
        || row["tool_whitelist"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == name))
}
pub(in crate::host) fn mcp_tools(
    db: &Store,
    row: &Value,
    revision: u64,
    tools: &mut Vec<Value>,
) -> Option<McpGrant> {
    let entries = selected(db, row)?;
    if !allowed(row, DISCOVER) {
        return None;
    }
    let names: Vec<_> = entries.iter().map(|p| p.name.as_str()).collect();
    let mut definitions = catalog::definitions(&names);
    definitions.retain(|v| allowed(row, v["function"]["name"].as_str().unwrap_or_default()));
    if tools.len() + definitions.len() > crate::inference::MAX_TOOLS {
        return None;
    }
    let allowed = definitions
        .iter()
        .filter_map(|v| v["function"]["name"].as_str().map(str::to_owned))
        .collect();
    tools.extend(definitions);
    Some(McpGrant {
        revision,
        entries,
        catalogs: HashMap::new(),
        allowed,
    })
}

enum Stage {
    Prepare(Box<Prepared>),
    Running(Cancel, async_channel::Receiver<Outcome>),
    Release(Value),
}

pub(super) struct Prompt {
    pub(super) thread: String,
    ticket: u64,
    server: String,
    function: String,
    identity: String,
    stage: Stage,
    reply: async_channel::Sender<Outcome>,
    pub(super) preview: String,
}
impl Host {
    fn grant(&self, db: &Store, ticket: u64, name: &str) -> Option<&McpGrant> {
        let live = self.live.get(&ticket)?;
        let grant = live.mcp.as_ref()?;
        let peer = live.peer?;
        let thread = &live.turn.thread;
        if !self.tools
            || !self.peers.contains(&peer)
            || !self.active(peer)
            || live.feedback.next.is_some()
            || self.loops.contains_key(thread)
            || self.browser.gate(peer, thread).is_err()
            || self.browser.revision(thread) != Some(grant.revision)
            || db.ticket_for(live.turn.row) != Some(ticket)
            || !grant.allowed.iter().any(|s| s == name)
        {
            return None;
        }
        let row = db.host_row(live.turn.row).ok()?;
        (allowed(&row, name) && allowed(&row, DISCOVER) && selected(db, &row)? == grant.entries)
            .then_some(grant)
    }

    pub(in crate::host) fn dispatch_mcp(
        &mut self,
        db: &Store,
        call: &ToolRequest,
    ) -> Result<async_channel::Receiver<Outcome>> {
        if self.plugins.pending.is_some()
            || self.plugins.running.is_some()
            || self.plugins.retained().is_some()
        {
            return Err(BUSY.into());
        }
        let grant = self.grant(db, call.ticket, &call.name).ok_or(EXPIRED)?;
        let live = self.live.get(&call.ticket).ok_or(EXPIRED)?;
        let peer = live.peer.ok_or(EXPIRED)?;
        let entry = grant
            .entries
            .iter()
            .find(|p| call.args["server"] == p.name)
            .ok_or(EXPIRED)?;
        let prepared = catalog::operation(entry, call, grant.catalogs.get(&entry.name))?;
        let (reply, rx) = async_channel::bounded(1);
        let prompt = Prompt {
            thread: live.turn.thread.clone(),
            ticket: call.ticket,
            server: entry.name.clone(),
            function: call.name.clone(),
            identity: profile::identity(&prepared)?,
            preview: prepared.preview.clone(),
            stage: Stage::Prepare(prepared),
            reply,
        };
        self.plugins.pending = Some(Pending {
            ticket: Uuid::new_v4(),
            peer,
            request: Value::Null,
            received: Instant::now(),
            ready: false,
            revoked: false,
            action: Action::Mcp(Box::new(prompt)),
        });
        Ok(rx)
    }
}

impl Prompt {
    pub(super) fn working(&self) -> bool {
        matches!(self.stage, Stage::Running(..))
    }
    pub(super) fn deny(&self) {
        let _ = self
            .reply
            .try_send(Ok(json!({"success":false,"error_code":"user_denied"})));
    }
    fn valid(&self, s: &Workspace) -> bool {
        !self.reply.is_closed()
            && s.local
                .as_ref()
                .is_some_and(|db| s.host.grant(db, self.ticket, &self.function).is_some())
    }
    pub(super) fn cancel(&self) {
        if let Stage::Running(cancel, _) = &self.stage {
            cancel.0.store(true, Ordering::Release);
        }
    }
    fn execute(prepared: Box<Prepared>) -> Result<Stage> {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Cancel(stop.clone());
        let (tx, rx) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("mcp-review".into())
            .spawn(move || {
                let mode = prepared.mode;
                let outcome = prepared
                    .execute(&stop)
                    .and_then(|s| catalog::filtered(mode, s));
                let _ = tx.try_send(outcome);
            })
            .map_err(|_| BUSY)?;
        Ok(Stage::Running(cancel, rx))
    }
    pub(super) fn approve(mut self: Box<Self>, peer: u64, s: &mut Workspace) -> Result<()> {
        if !self.valid(s) {
            self.deny();
            return Err(EXPIRED.into());
        }
        match self.stage {
            Stage::Prepare(prepared) => {
                self.stage = Self::execute(prepared)?;
                s.host.plugins.pending = Some(Pending {
                    ticket: Uuid::new_v4(),
                    peer,
                    request: Value::Null,
                    received: Instant::now(),
                    ready: false,
                    revoked: false,
                    action: Action::Mcp(self),
                });
                s.notice = "MCP 正在运行，可在「程序与工具」停止。".into();
            }
            Stage::Running(..) => return Err(BUSY.into()),
            Stage::Release(data) => {
                let grant = s
                    .host
                    .live
                    .get_mut(&self.ticket)
                    .and_then(|l| l.mcp.as_mut())
                    .ok_or(EXPIRED)?;
                if self.function == DISCOVER {
                    grant.catalogs.insert(
                        self.server.clone(),
                        Catalog {
                            identity: self.identity,
                            data: data.clone(),
                        },
                    );
                }
                let result =
                    json!({"success":true,"server":self.server,"untrusted":true,"data":data});
                self.reply.try_send(Ok(result)).map_err(|_| EXPIRED)?;
                s.notice = "已将本次核准的内容送至本机模型。".into();
            }
        }
        Ok(())
    }
}

impl State {
    pub(in crate::host) fn retire_mcp(&mut self, ticket: u64) {
        self.pending
            .take_if(|p| matches!(&p.action,Action::Mcp(q) if q.ticket==ticket));
    }
}
impl Workspace {
    pub(crate) fn mcp_review(
        &self,
    ) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
        let Action::Mcp(q) = &self.host.plugins.pending.as_ref()?.action else {
            return None;
        };
        Some(match q.stage {
            Stage::Prepare(_) => (
                "本机模型请求运行 MCP",
                "仅运行这次",
                "拒绝",
                "本次会启动所列程序，它可能联网或读写当前账户的文件。返回给本机模型的内容将另行确认。",
            ),
            Stage::Running(..) => (
                "MCP 正在运行",
                "等待结果",
                "停止",
                "停止程序不会撤销已生效的操作。",
            ),
            Stage::Release(_) => (
                "核对要发给本机模型的内容",
                "发送本次结果",
                "不发送",
                "以下资料来自外部程序，可能包含敏感信息。模型回复会显示在 Chrome 中。只批准可分享的内容。",
            ),
        })
    }
    pub(super) fn poll_mcp(&mut self, cx: &mut Context<Self>) {
        use async_channel::TryRecvError;
        let Some(p) = self.host.plugins.pending.as_ref() else {
            return;
        };
        let Action::Mcp(q) = &p.action else { return };
        if p.revoked || p.received.elapsed() >= TTL || !q.valid(self) {
            q.deny();
            self.host.plugins.pending = None;
            self.notice = EXPIRED.into();
            cx.notify();
            return;
        }
        let Stage::Running(_, rx) = &q.stage else {
            if !p.ready && p.received.elapsed() >= WAIT {
                self.notice = "请在「工作资源 → 程序与工具」核对本机模型的 MCP 请求。".into();
            }
            return;
        };
        let data = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(Ok(data)) => data,
            _ => {
                self.host.plugins.pending = None;
                self.notice =
                    "MCP 操作中断、结果过大或可能含敏感信息，未向模型发送。请核对操作是否生效。"
                        .into();
                cx.notify();
                return;
            }
        };
        let Some(p) = self.host.plugins.pending.as_mut() else {
            return;
        };
        let Action::Mcp(q) = &mut p.action else {
            return;
        };
        q.preview = format!("连接  {}\n{data:#}", q.server);
        q.stage = Stage::Release(data);
        p.ticket = Uuid::new_v4();
        p.received = Instant::now();
        p.ready = false;
        self.notice = "已收到 MCP 返回内容，等待你核对。".into();
        cx.notify();
    }
}
#[cfg(test)]
mod tests;
