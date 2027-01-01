//! Follow-up requests refer to the exact completed local session. Chrome
//! supplies neither the contents of a patch nor any command text.
use super::*;
use crate::execution::{Mode, patch::Review};

const MANUAL: &str = "acp.session.prepare_manual_entry";
const APPLY: &str = "acp.apply_diff";
enum Stage {
    Manual(&'static str, String),
    Preparing(Cancel, async_channel::Receiver<Result<Review>>),
    Ready(Review),
    Applying(Cancel, async_channel::Receiver<Result<(usize, String)>>),
}
pub(super) struct Handoff {
    pub(super) thread: String,
    owner: Uuid,
    peer: u64,
    request: Option<String>,
    stage: Stage,
    pub(super) preview: String,
}
impl Session {
    pub(super) fn mode(&self) -> &'static str {
        if self.propose {
            "propose_diff"
        } else {
            "review_readonly"
        }
    }
}
fn spawn<T: Send + 'static>(
    f: impl FnOnce(&AtomicBool) -> Result<T> + Send + 'static,
) -> Result<(Cancel, async_channel::Receiver<Result<T>>)> {
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = Cancel(stop.clone());
    let (tx, rx) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("acp-review".into())
        .spawn(move || {
            let _ = tx.try_send(f(&stop));
        })
        .map_err(|_| BUSY)?;
    Ok((cancel, rx))
}
impl Handoff {
    fn valid(&self, s: &Workspace) -> bool {
        let Some(last) = s.host.plugins.previous.as_ref() else {
            return false;
        };
        let session = &last.session;
        !s.studio.quitting
            && !s.studio.migration.busy()
            && session.id == self.owner
            && session.peer == self.peer
            && session.thread == self.thread
            && session.link.is_none()
            && session.valid(s)
            && last.completed.elapsed() < Duration::from_secs(300)
            && !s.host.parsing_for(&self.thread)
            && s.local
                .as_ref()
                .is_some_and(|db| db.ticket_for(session.row).is_none())
    }
    pub(super) fn working(&self) -> bool {
        matches!(self.stage, Stage::Preparing(..) | Stage::Applying(..))
    }
    pub(super) fn owned(&self, peer: u64, m: &Value) -> bool {
        self.peer == peer
            && m["thread_id"] == self.thread
            && m["session_id"] == self.owner.to_string()
    }
    pub(super) fn cancel(&self) {
        if let Stage::Applying(c, _) | Stage::Preparing(c, _) = &self.stage {
            c.0.store(true, Ordering::Release);
        }
    }

    pub(super) fn deny(&self, h: &Host, why: &str) {
        self.cancel();
        let frame = if let Some(id) = &self.request {
            json!({"type":"error","family":"acp","request_type":MANUAL,
                "request_id":id,"session_id":self.owner.to_string(),"thread_id":self.thread,"error":why})
        } else {
            json!({"type":"acp.apply_diff.denied","session_id":self.owner.to_string(),"thread_id":self.thread,"error":why})
        };
        h.send(self.peer, frame);
    }
    pub(super) fn confirm(mut self: Box<Self>, s: &mut Workspace) -> Result<()> {
        let fresh = s
            .host
            .plugins
            .previous
            .as_ref()
            .filter(|_| self.valid(s))
            .is_some_and(|old| {
                let session = &old.session;
                session
                    .entry
                    .prepare(Mode::Agent, "核对工作区", "")
                    .and_then(|check| profile::identity(&check))
                    .is_ok_and(|id| id == session.binding)
                    && match &self.stage {
                        Stage::Manual(shell, command) => {
                            panel::manual(&session.entry, &session.binding)
                                == Some((*shell, command.clone()))
                        }
                        Stage::Ready(_) => true,
                        _ => false,
                    }
            });
        if !fresh {
            self.deny(&s.host, EXPIRED);
            return Err(EXPIRED.into());
        }
        match self.stage {
            Stage::Manual(shell, ref command) => {
                s.host.send(self.peer,json!({"type":"acp.session.manual_entry","command_line":command,
                    "session_id":self.owner.to_string(),"thread_id":self.thread,"request_id":self.request,"shell":shell}));
                s.notice = "已分享核对过的交互启动命令，没有启动程序。".into();
            }
            Stage::Ready(review) => {
                let (cancel,rx)=spawn(move|stop|{
                    let files = review.reviewed_files();
                    review.apply(stop).map(|count| (count, files))
                }).inspect_err(|_|{
                    s.host.send(self.peer,json!({"type":"acp.apply_diff.denied","session_id":self.owner.to_string(),"thread_id":self.thread,"error":BUSY}));
                })?;
                self.stage = Stage::Applying(cancel, rx);
                if let Some(previous) = s.host.plugins.previous.as_mut() {
                    previous.patch = None;
                }
                s.host.plugins.pending = Some(Pending {
                    ticket: Uuid::new_v4(),
                    peer: self.peer,
                    request: Value::Null,
                    received: Instant::now(),
                    ready: false,
                    revoked: false,
                    action: Action::Handoff(self),
                });
                s.notice = "正在应用已核准的文件改动。".into();
            }
            _ => return Err(BUSY.into()),
        }
        Ok(())
    }
}

impl Workspace {
    pub(super) fn prepare_handoff(&self, peer: u64, m: &Value) -> Result<Action> {
        if self.host.plugins.pending.is_some()
            || self.host.plugins.running.is_some()
            || self.studio.runtime.busy(Service::Tools)
            || !self.studio.tools.plugin_idle()
        {
            return Err(BUSY.into());
        }
        let last = self.host.plugins.previous.as_ref().ok_or(EXPIRED)?;
        let session = &last.session;
        let manual = m["type"] == MANUAL;
        if !session.owned(peer, m)
            || last.completed.elapsed() >= Duration::from_secs(300)
            || session.link.is_some()
            || !session.valid(self)
            || self.host.parsing_for(&session.thread)
            || self
                .local
                .as_ref()
                .is_none_or(|db| db.ticket_for(session.row).is_some())
            || m.as_object().ok_or(EXPIRED)?.keys().any(|k| {
                !matches!(k.as_str(), "type" | "id" | "session_id" | "thread_id")
                    && !(if manual {
                        matches!(k.as_str(), "request_id" | "user_gesture")
                    } else {
                        k == "operation_id"
                    })
            })
        {
            return Err(EXPIRED.into());
        }
        let (request, stage, preview) = if manual {
            let id = m["request_id"]
                .as_str()
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 100
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b":_-".contains(&b))
                })
                .ok_or(EXPIRED)?;
            if m["user_gesture"] != true {
                return Err(EXPIRED.into());
            }
            let (shell, line) = panel::manual(&session.entry, &session.binding).ok_or(EXPIRED)?;
            let preview = format!("{shell}\n{line}");
            (Some(id.to_owned()), Stage::Manual(shell, line), preview)
        } else {
            let draft = last.patch.as_ref().ok_or(EXPIRED)?.clone();
            let check = session.entry.prepare(Mode::Agent, "核对工作区", "")?;
            if m["type"] != APPLY
                || !session.propose
                || profile::identity(&check)? != session.binding
            {
                return Err(EXPIRED.into());
            }
            let (c, rx) = spawn(move |stop| draft.review(&check, stop))?;
            (
                None,
                Stage::Preparing(c, rx),
                "正在核对补丁与工作区原文。".into(),
            )
        };
        Ok(Action::Handoff(Box::new(Handoff {
            thread: session.thread.clone(),
            owner: session.id,
            peer,
            request,
            stage,
            preview,
        })))
    }
    pub(crate) fn handoff_review(
        &self,
    ) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
        let Action::Handoff(q) = &self.host.plugins.pending.as_ref()?.action else {
            return None;
        };
        Some(match q.stage {
            Stage::Manual(..) => (
                "核对交互启动命令",
                "发送给 Chrome",
                "拒绝",
                "将向发起请求的扩展显示程序与工作区路径。只提供可复制的命令，不会执行。手动运行使用终端自己的环境。",
            ),
            Stage::Preparing(..) => (
                "核对提议的文件差异",
                "核对中",
                "取消",
                "正在读取工作区内的原文件，尚未写入。",
            ),
            Stage::Ready(..) => (
                "核对工作区改动",
                "应用这些改动",
                "不应用",
                "请逐行检查下方补丁。批准后按顺序逐个文件写入，停止或失败不会撤销已完成的文件。",
            ),
            Stage::Applying(..) => (
                "正在写入工作区",
                "写入中",
                "停止",
                "停止只会取消后续改动，请检查已写入的文件。",
            ),
        })
    }
    pub(crate) fn shows_diff(&self) -> bool {
        self.host.plugins.pending.as_ref().is_some_and(|p|matches!(&p.action,Action::Handoff(q) if matches!(q.stage,Stage::Ready(_)|Stage::Applying(..))))
    }

    pub(super) fn poll_handoff(&mut self, cx: &mut Context<Self>) {
        use async_channel::TryRecvError;
        let Some(p) = self.host.plugins.pending.as_ref() else {
            return;
        };
        let Action::Handoff(q) = &p.action else {
            return;
        };
        if p.revoked || p.received.elapsed() >= TTL || !q.valid(self) {
            q.deny(&self.host, EXPIRED);
            self.notice = "请求已失效。如曾批准应用，请检查已完成的文件。".into();
            self.host.plugins.pending = None;
            cx.notify();
            return;
        }
        match &q.stage {
            Stage::Preparing(_, rx) => match rx.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(Ok(review)) => {
                    if let Some(p) = self.host.plugins.pending.as_mut()
                        && let Action::Handoff(q) = &mut p.action
                    {
                        q.preview = review.preview.clone();
                        q.stage = Stage::Ready(review);
                        p.received = Instant::now();
                        p.ticket = Uuid::new_v4();
                        p.ready = false;
                        self.notice = "差异已核对，请在「程序与工具」预览。".into();
                    }
                }
                _ => {
                    q.deny(&self.host, "无法匹配本机原文，未写入。");
                    self.host.plugins.pending = None;
                    self.notice = "差异不符合要求或原文件已变化，没有写入。".into();
                }
            },

            Stage::Applying(_, rx) => {
                let result = match rx.try_recv() {
                    Err(TryRecvError::Empty) => return,
                    Ok(v) => v,
                    Err(_) => Err("写入中断，请检查文件。".into()),
                };
                let mut frame = json!({"type":"acp.apply_diff.result","session_id":q.owner.to_string(),"thread_id":q.thread,"ok":result.is_ok()});
                self.notice = match result {
                    Ok((count, files)) => {
                        frame["applied_count"] = json!(count);
                        format!("已应用 {count} 个文件的改动，请核对工作区。\n{files}")
                    }
                    Err(e) => {
                        frame["error"] = json!("未全部完成，请在桌面检查工作区。");
                        e
                    }
                };
                let applied = frame["ok"] == true;
                self.host.send(q.peer, frame);
                if let Some(old) = self.host.plugins.previous.as_ref().filter(|previous| {
                    previous.session.id == q.owner
                        && previous.session.peer == q.peer
                        && previous.session.thread == q.thread
                }) {
                    let mut event = old.session.frame("acp.session.event", "closed");
                    event["acp_phase"] = json!(if applied { "completed" } else { "failed" });
                    event["pending_diffs"] = json!([]);
                    event["handback"] = json!(if applied {
                        "已应用桌面核准的改动，请检查本机文件。"
                    } else {
                        "写入未完成，请检查本机文件。"
                    });
                    self.host.send(q.peer, event);
                }
                self.host.plugins.pending = None;
            }
            _ => return,
        }
        cx.notify();
    }
}
