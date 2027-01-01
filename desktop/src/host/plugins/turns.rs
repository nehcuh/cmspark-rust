//! The extension sees a receipt, never the agent's session ID or response.
//! An idle, retained client is accessible only to its original peer and lease.
use super::*;
use crate::execution::Conversation;

const RETAINED: &str = "本轮已完成，可继续提问。每次都需桌面批准，结果仅在桌面显示。";

pub(super) struct Previous {
    pub session: Session,
    pub(super) completed: Instant,
    pub(super) patch: Option<crate::execution::patch::Draft>,
}
impl State {
    pub(super) fn revoke_previous(&mut self, peer: Option<u64>, thread: &str) {
        let Some(p) = self
            .previous
            .as_mut()
            .filter(|p| p.session.thread == thread && peer.is_none_or(|id| p.session.peer == id))
        else {
            return;
        };
        if let Some(context) = &p.session.link {
            context.close();
        } else {
            self.previous = None;
        }
    }
    pub(super) fn retained(&self) -> Option<&Session> {
        self.previous
            .as_ref()
            .map(|p| &p.session)
            .filter(|s| s.link.is_some())
    }
}
impl Session {
    pub(super) fn can_resume_after_denial(&self, s: &Workspace) -> bool {
        self.link.is_some()
            && !self.propose
            && self.valid(s)
            && self
                .prior_turn
                .is_some_and(|(completed, _)| completed.elapsed() < Duration::from_secs(300))
            && s.host.plugins.previous.is_none()
    }
    pub(super) fn scope(&self, s: &Workspace) -> bool {
        s.host.plugins.workspaces.matches(
            self.peer,
            &self.thread,
            self.row,
            self.revision,
            self.entry.agent_root(),
        )
    }
}
impl Workspace {
    pub(super) fn decline_followup(&mut self, mut session: Session, request: &Value) {
        session.history.goal.clear();
        let (completed, submission) = session.prior_turn.take().expect("active follow-up");
        let mut denied = session.frame("acp.session.prompt.denied", "running");
        denied["turn_outcome"] = json!("rejected");
        denied["acp_phase"] = json!("completed");
        denied["can_follow_up"] = json!(true);
        denied["process_retained"] = json!(true);
        if let Some(id) = submission {
            denied["retained_submission_id"] = json!(id.to_string());
        }
        denied["error"] = json!("已拒绝本次追问，原会话仍可继续。");
        denied["request_type"] = request["type"].clone();
        denied["progress_tail"] = denied["error"].clone();
        self.host.response(session.peer, request, denied.clone());
        denied["type"] = json!("acp.session.event");
        self.host.send(session.peer, denied);
        session.submission = submission;
        self.host.plugins.previous = Some(Previous {
            session,
            completed,
            patch: None,
        });
    }

    // An open panel may have missed the last progress notification. Only
    // the live owner can recover controls. Stored receipts have no authority.
    pub(super) fn current_acp_turn(&self, peer: u64, thread: &str) -> Option<Value> {
        let state = &self.host.plugins;
        let session = if let Some(run) = &state.running {
            &run.session
        } else {
            let old = state.previous.as_ref()?;
            if old.completed.elapsed() >= Duration::from_secs(300) {
                return None;
            }
            state.retained()?
        };
        if session.peer != peer
            || session.thread != thread
            || session.submission.is_none()
            || !session.valid(self)
            || self.studio.quitting
            || self.studio.migration.busy()
        {
            return None;
        }
        let mut event = session.frame("acp.session.event", "running");
        if let Some(run) = &state.running {
            if let Some((phase, summary)) = self.acp_progress(run) {
                event["acp_phase"] = json!(phase);
                event["progress_tail"] = json!(summary);
            }
        } else {
            event["acp_phase"] = json!("completed");
            event["turn_outcome"] = json!("completed");
            event["can_follow_up"] = json!(true);
            event["process_retained"] = json!(true);
            event["progress_tail"] = json!(RETAINED);
        }
        Some(event)
    }

    pub(super) fn agent_receipts(&self, peer: u64, thread: &str) -> Vec<Value> {
        let state = &self.host.plugins;
        let pending = state.pending.as_ref().and_then(|p| match &p.action {
            Action::Agent(s, _) if !p.revoked => Some((s, "offered")),
            _ => None,
        });
        let running = state.running.as_ref().map(|r| (&r.session, "running"));
        let last = state
            .previous
            .as_ref()
            .filter(|p| p.completed.elapsed() < Duration::from_secs(300))
            .map(|p| {
                (
                    &p.session,
                    if p.session.link.is_some() {
                        "running"
                    } else {
                        "closed"
                    },
                )
            });
        [pending,running,last].into_iter().flatten()
            .filter(|(s,_)|s.peer==peer && s.thread==thread && s.valid(self))
            .map(|(s,status)|{
                let mut frame=json!({
                "thread_id":thread,"session_id":s.id.to_string(),"agent_id":s.entry.name,"mode":s.mode(),
                "created_at":s.created.to_rfc3339_opts(chrono::SecondsFormat::Millis,true),
                "updated_at":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true),
                "observed_state":status,"history_status":status,"source":"live"
            });
                if let Some(id)=s.submission {
                    frame["submission_id"]=json!(id.to_string());
                    if self.host.plugins.previous.as_ref().is_some_and(|p|p.session.submission==Some(id)) {
                        frame["turn_outcome"]=json!("completed");
                    }
                }
                frame
            }).collect()
    }
    pub(super) fn next_agent_turn(&mut self, peer: u64, m: &Value) -> Result<Action> {
        let p = &self.host.plugins;
        if p.pending.is_some()
            || p.running.is_some()
            || self.studio.runtime.busy(Service::Tools)
            || !self.studio.tools.plugin_idle()
        {
            return Err(BUSY.into());
        }
        let old = p.previous.as_ref().ok_or(EXPIRED)?;
        let session = &old.session;
        let live = session.link.is_some();
        let prompt = m["type"] == "acp.session.prompt";
        let field = if prompt { "text" } else { "goal" };
        if !session.owned(peer, m)
            || (!prompt && live)
            || old.completed.elapsed() >= Duration::from_secs(300)
            || !session.valid(self)
            || m.get("mode").is_some_and(|v| v != session.mode())
            || m.as_object().ok_or(EXPIRED)?.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "type"
                        | "id"
                        | "operation_id"
                        | "thread_id"
                        | "session_id"
                        | "mode"
                        | "submission_id"
                ) && k != field
            })
        {
            return Err(EXPIRED.into());
        }
        let db = self.local.as_ref().ok_or(EXPIRED)?;
        if db.ticket_for(session.row).is_some() || self.host.parsing_for(&session.thread) {
            return Err(BUSY.into());
        }
        let text = m[field]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or(EXPIRED)?;
        let mut prepared = panel::agent_turn(&session.entry, text, session.propose)?;
        if profile::identity(&prepared)? != session.binding {
            return Err(EXPIRED.into());
        }
        if let Some(context) = &session.link {
            context.attach(&mut prepared)?;
            context.require_resident(&mut prepared)?;
        } else {
            prepared.review_note("\n上一进程已结束。本轮新建智能体会话，不带入历史文本。");
        }
        let previous = self.host.plugins.previous.take().ok_or(EXPIRED)?;
        let mut session = previous.session;
        session.history.goal = text.trim().to_owned();
        session.prior_turn = live.then_some((previous.completed, session.submission));
        session.parent = (!live).then_some(session.id);
        if !live {
            session.history.group = None;
            session.id = Uuid::new_v4();
            session.created = chrono::Utc::now();
        }
        Ok(Action::Agent(session, Box::new(prepared)))
    }
    pub(super) fn attach_acp_summary(&self, frame: &mut Value, job: u64) {
        let Some(activity) = self.studio.runtime.acp.as_ref().filter(|a| a.job == job) else {
            return;
        };
        let mut lines = activity.snapshot().lines;
        if let Some(note) = frame["progress_tail"]
            .as_str()
            .filter(|note| !note.is_empty())
        {
            lines.push(note.to_owned());
        }
        frame["progress_tail"] = json!(lines.join("\n"));
    }
    pub(super) fn completed_agent(&mut self, session: Session, job: u64, cx: &mut Context<Self>) {
        let live = session.link.is_some();
        let mut event = session.frame("acp.session.event", if live { "running" } else { "closed" });
        event["turn_outcome"] = json!("completed");
        event["acp_phase"] = json!("completed");
        event["can_follow_up"] = json!(live);
        event["process_retained"] = json!(live);
        if let (Some(db), Some(id)) = (self.local.as_ref(), session.submission) {
            let _ = db.settle_acp(session.row, id, "completed");
        }
        if live {
            event["progress_tail"] = json!(RETAINED);
        } else {
            event["handback"] = json!("已完成，结果仅在桌面的「程序与工具」中显示。");
        }
        let runtime = &self.studio.runtime;
        let patch = if session.propose && runtime.tool_output_job == Some(job) {
            runtime
                .tool_output
                .as_deref()
                .and_then(crate::execution::patch::Draft::parse)
        } else {
            None
        };
        if !live {
            event["manual_entry_supported"] =
                json!(panel::manual(&session.entry, &session.binding).is_some());
        }
        if session.propose {
            event["pending_diffs"] = json!([{"applyable":patch.is_some()}]);
            event["handback"] = json!(if patch.is_some() {
                "已收到差异草稿，申请应用后需在桌面核对。"
            } else {
                "未收到可用的统一差异，请在桌面查看原始回复。"
            });
        }
        self.attach_acp_summary(&mut event, job);
        self.host.send(session.peer, event);
        self.host.plugins.previous = Some(Previous {
            session,
            patch,
            completed: Instant::now(),
        });
        cx.notify();
    }
    pub(super) fn expire_agent(&mut self, cx: &mut Context<Self>) {
        let Some(last) = &self.host.plugins.previous else {
            return;
        };
        if last.completed.elapsed() >= Duration::from_secs(300)
            || last.session.link.is_some()
                && (self.studio.quitting
                    || self.studio.migration.busy()
                    || !last.session.valid(self))
        {
            self.end_agent(last.session.id, cx);
        }
    }
    pub(crate) fn held_agent(&self) -> Option<(Uuid, String)> {
        self.host
            .plugins
            .retained()
            .map(|s| (s.id, s.entry.name.clone()))
    }
    pub(crate) fn end_agent(&mut self, ticket: Uuid, cx: &mut Context<Self>) {
        if let Some(last) = self
            .host
            .plugins
            .previous
            .take_if(|p| p.session.id == ticket)
        {
            if last.session.link.is_some()
                || last.patch.is_some()
                || panel::manual(&last.session.entry, &last.session.binding).is_some()
            {
                let mut event = last.session.frame("acp.session.event", "closed");
                event["acp_phase"] = json!("ended");
                event["can_follow_up"] = json!(false);
                event["process_retained"] = json!(false);
                event["manual_entry_supported"] = json!(false);
                event["pending_diffs"] = json!([]);
                self.host.send(last.session.peer, event);
            }
            cx.notify();
        }
    }
    pub(crate) fn can_hold_agent(&self, id: Uuid) -> bool {
        self.host.plugins.pending.as_ref().is_some_and(|p| {
            p.ticket == id && matches!(&p.action,Action::Agent(session,_) if session.link.is_none() && !session.propose)
        })
    }
    pub(crate) fn hold_agent(
        &mut self,
        id: Uuid,
        clicks: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !w.is_window_active() || self.page != Page::Resources || !self.studio.tools.show {
            return;
        }
        let Some(p) = self
            .host
            .plugins
            .pending
            .as_mut()
            .filter(|p| p.allow(id, clicks))
        else {
            return;
        };
        let Action::Agent(session, prepared) = &mut p.action else {
            return;
        };
        if session.link.is_some() || session.propose {
            return;
        }
        let context = Conversation::new(&session.entry).and_then(|link| {
            link.attach(prepared)?;
            Ok(link)
        });
        match context {
            Ok(link) => {
                session.link = Some(link);
                session.history.group = Some(Uuid::new_v4());
            }
            Err(error) => {
                self.notice = error;
                cx.notify();
                return;
            }
        }
        self.answer_plugin(id, true, clicks, w, cx)
    }
}
