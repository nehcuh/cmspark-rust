//! The extension can request a bounded, attended continuation. A durable
//! checklist never implies approval. Its authority lives only in this process,
//! is tied to one peer and lease and is consumed on exit or scope changes.
use super::*;
use chrono::Utc;
use store::task_loop::TaskLoop;

const PROPOSE: &str = "run_progress_propose";
pub(super) struct Permit {
    peer: u64,
    revision: u64,
    fingerprint: Option<String>,
    window: std::ops::RangeInclusive<i64>,
}
#[derive(Default)]
pub(super) struct Feedback {
    proposed: bool,
    calls: u32,
    changed: bool,
    pub(super) next: Option<Value>,
}

pub(super) fn definition() -> Value {
    json!({"type":"function","function":{"name":PROPOSE,
    "description":"在操作页面前提出本轮具体步骤。每项绑定精确的工具名。只有用户授权并收到对应回执才能勾选。不要替换已有的未完成清单。",
    "parameters":{"type":"object","properties":{"items":{"type":"array","minItems":1,"maxItems":8,
      "items":{"type":"object","properties":{"text":{"type":"string","maxLength":120},"tool":{"type":"string"}},"required":["text","tool"]}}},"required":["items"]}}})
}

impl Host {
    fn publish_progress(&self, db: &Store, row: i64, task: &TaskLoop) -> Result<()> {
        let public = db.public_id(row)?;
        let readonly = db.host_row(row)?["execution_policy"] == "plan_readonly";
        db.save_loop(row, task, readonly)?;
        self.updated(db, row);
        let frame = task.status(&public);
        if !frame.is_null() {
            self.broadcast(frame);
        }
        Ok(())
    }
    pub(crate) fn stop_progress(&mut self, db: &Store, public: &str) -> Result<bool> {
        self.loops.remove(public);
        let row = db.host_id(public, false)?;
        let mut task = TaskLoop::from_row(&db.host_row(row)?)?;
        let stopped = task.stop();
        if stopped {
            self.publish_progress(db, row, &task)?;
        }
        Ok(stopped)
    }
    pub(crate) fn stop_loops(&mut self, db: &Store, peer: Option<u64>) {
        let ids = self
            .loops
            .iter()
            .filter(|(_, p)| peer.is_none_or(|c| p.peer == c))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            if let Err(e) = self.stop_progress(db, &id) {
                self.status = e;
            }
        }
    }

    pub(super) fn valid_permit(&self, public: &str, peer: u64) -> bool {
        self.loops.get(public).is_some_and(|p| {
            p.peer == peer
                && p.window.contains(&Utc::now().timestamp_millis())
                && self.active(peer)
                && self.tools
                && self.browser.gate(peer, public).is_ok()
                && self.browser.revision(public) == Some(p.revision)
        })
    }
    pub(super) fn bind_loop(
        &mut self,
        db: &Store,
        row: &Value,
        peer: u64,
        scope: &str,
        m: &Value,
    ) -> Result<Option<Value>> {
        let public = row["id"].as_str().ok_or("thread_not_found")?;
        let Some(permit) = self.loops.get(public) else {
            return Ok(None);
        };
        if !self.valid_permit(public, permit.peer) {
            self.stop_progress(db, public)?;
            self.queued.remove(public);
            return Err("loop_owner_changed".into());
        }
        if permit.peer != peer {
            return Err("loop_owner_changed".into());
        }
        if !TaskLoop::from_row(row)?.permits(Utc::now().timestamp_millis()) {
            self.stop_progress(db, public)?;
            return Err("loop_expired".into());
        }
        let permit = self.loops.get_mut(public).ok_or("loop_off")?;
        if permit.fingerprint.as_deref().is_some_and(|v| v != scope) {
            self.stop_progress(db, public)?;
            return Err("loop_context_changed".into());
        }
        permit.fingerprint = Some(scope.to_owned());
        let mut next =
            json!({"type":"chat.create","thread_id":public,"native_expected_context":scope});
        for key in ["llm_override", "skill_ids", "chat_context", "context_refs"] {
            if let Some(value) = m.get(key) {
                next[key] = value.clone();
            }
        }
        Ok(Some(next))
    }

    pub(super) fn propose(
        &mut self,
        db: &Store,
        call: &ToolRequest,
    ) -> Result<async_channel::Receiver<Outcome>> {
        let live = self.live.get(&call.ticket).ok_or("stale_ticket")?;
        let public = &live.turn.thread;
        if call.name != PROPOSE || !self.valid_permit(public, live.peer.ok_or("loop_off")?) {
            return Err("loop_off".into());
        }
        let row = db.host_row(live.turn.row)?;
        let mut task = TaskLoop::from_row(&row)?;
        if !task.permits(Utc::now().timestamp_millis()) || live.feedback.proposed {
            return Err("loop_expired".into());
        }
        let tools = browser::tools();
        let steps = call.args["items"]
            .as_array()
            .filter(|a| (1..=8).contains(&a.len()))
            .ok_or("invalid_steps")?;
        for step in steps {
            if step["text"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty() || s.encode_utf16().count() > 120)
                || !tools.iter().any(|v| v["function"]["name"] == step["tool"])
                || row["tool_whitelist"]
                    .as_array()
                    .is_some_and(|a| !a.contains(&step["tool"]))
            {
                return Err("invalid_step".into());
            }
        }
        let value = match task.propose(&call.args) {
            Ok(()) => {
                self.publish_progress(db, live.turn.row, &task)?;
                json!({"success":true,"data":task.snapshot()["run_progress"]})
            }
            Err(e) if e == "ALREADY_HAS_STEPS" => {
                json!({"success":false,"error_code":e,"data":task.snapshot()["run_progress"]})
            }
            Err(e) => return Err(e),
        };
        self.live
            .get_mut(&call.ticket)
            .ok_or("stale_ticket")?
            .feedback
            .proposed = true;
        let (tx, rx) = async_channel::bounded(1);
        tx.try_send(Ok(value)).map_err(|_| "task_cancelled")?;
        Ok(rx)
    }
    pub(crate) fn receipt(
        &mut self,
        db: &Store,
        ticket: u64,
        tool: &str,
        success: bool,
    ) -> Result<()> {
        let Some(live) = self.live.get_mut(&ticket) else {
            return Ok(());
        };
        live.feedback.calls += 1;
        if !success {
            let public = live.turn.thread.clone();
            self.queued.remove(&public);
            self.stop_progress(db, &public)?;
            return Ok(());
        }
        let Some(live) = self.live.get(&ticket) else {
            return Ok(());
        };
        if live.feedback.next.is_none()
            || tool == PROPOSE
            || !self.valid_permit(&live.turn.thread, live.peer.unwrap_or_default())
        {
            return Ok(());
        }
        let mut task = TaskLoop::from_row(&db.host_row(live.turn.row)?)?;
        if !task.active() {
            return Ok(());
        }
        // Only the receiver of a validated browser result can emit this event.
        let changed = task.receipt(tool, &Value::Null, &json!({"success":true}));
        if changed {
            self.publish_progress(db, live.turn.row, &task)?;
        }
        if let Some(run) = self.live.get_mut(&ticket) {
            run.feedback.changed |= changed;
        }
        Ok(())
    }
    pub(super) fn finish_progress(
        &mut self,
        db: &Store,
        run: &Live,
        ok: bool,
        input: u64,
    ) -> Result<()> {
        let public = &run.turn.thread;
        let Some(mut next) = run.feedback.next.clone() else {
            return Ok(());
        };
        let peer = run.peer.ok_or("loop_off")?;
        if !self.valid_permit(public, peer)
            || self.queued.get(public).is_some_and(|q| !q.is_empty())
        {
            self.stop_progress(db, public)?;
            return Ok(());
        }
        let mut task = TaskLoop::from_row(&db.host_row(run.turn.row)?)?;
        task.charge(input);
        let steer = task.finish(
            ok,
            run.feedback.calls,
            run.feedback.changed,
            Utc::now().timestamp_millis(),
        );
        self.publish_progress(db, run.turn.row, &task)?;
        if let Some(prompt) = steer {
            next["message"] = json!(prompt);
            self.queued
                .entry(public.clone())
                .or_default()
                .push_back((peer, next));
        } else {
            self.loops.remove(public);
        }
        Ok(())
    }
}

impl Workspace {
    // Lease transitions are synchronous. Also handle idle expiration and lost peers.
    pub(super) fn reap_loops(&mut self) {
        let stale = self
            .host
            .loops
            .iter()
            .filter(|(id, permit)| !self.host.valid_permit(id, permit.peer))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in stale {
            if let Err(e) = self.cancel_thread_scope(&id) {
                self.host.status = e;
            }
        }
    }

    pub(super) fn cancel_thread_scope(&mut self, public: &str) -> Result<()> {
        self.reap_workers(Some(public));
        let db = self.local.as_ref().ok_or("offline")?;
        let id = db.host_id(public, false)?;
        self.host.queued.remove(public);
        self.host.cancel_upload_for(public);
        self.host.plugins.stop_thread(public);
        self.host.digests.stop_thread(public);
        if let Some(ticket) = db.ticket_for(id)
            && self
                .host
                .live
                .get(&ticket)
                .is_some_and(Live::extension_managed)
        {
            return self.abort_host(ticket, id, None);
        }
        let events = self.host.browser.stop(public);
        self.host.send_all(events);
        self.host.stop_progress(db, public)?;
        Ok(())
    }
    pub(super) fn loop_request(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        let public = m["thread_id"].as_str().ok_or("invalid_thread")?;
        if let Err(denied) = self.host.browser.gate(peer, public) {
            return Ok(Some(denied));
        }
        let db = self.local.as_ref().ok_or("offline")?;
        let id = db.host_id(public, false)?;
        let row = db.host_row(id)?;
        let readonly = row["execution_policy"] == "plan_readonly";
        let mut task = TaskLoop::from_row(&row)?;
        let kind = m["type"].as_str().ok_or("invalid_request")?;
        if kind == "thread.run_progress.toggle" {
            task.toggle(
                m["item_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("missing_item")?,
            )?;
            self.host.publish_progress(db, id, &task)?;
            return Ok(Some(
                json!({"type":"thread.updated","thread":db.host_row(id)?}),
            ));
        }
        if m["user_gesture"] != true {
            return Err("user_gesture_required".into());
        }
        if kind == "thread.execution_policy.set" {
            let limit = match m["policy"].as_str() {
                Some("plan_readonly") => true,
                Some("default") => false,
                _ => return Err("invalid_policy".into()),
            };
            if limit {
                task.stop();
            }
            db.save_loop(id, &task, limit)?;
            if limit {
                self.cancel_thread_scope(public)?;
            }
            let db = self.local.as_ref().ok_or("offline")?;
            self.host.updated(db, id);
            let status = task.status(public);
            if !status.is_null() {
                self.host.broadcast(status);
            }
            return Ok(Some(
                json!({"type":"thread.execution_policy.updated","thread":db.host_row(id)?}),
            ));
        }
        if kind == "task_loop.stop" {
            let stopped = self.host.stop_progress(db, public)?;
            if stopped
                && let Some(ticket) = db.ticket_for(id)
                && self
                    .host
                    .live
                    .get(&ticket)
                    .is_some_and(|r| r.feedback.next.is_some())
            {
                self.abort_host(ticket, id, None)?;
            }
            return Ok(Some(
                json!({"type":"task_loop.stopped","thread_id":public,"stopped":stopped,"cancelled":stopped}),
            ));
        }
        if readonly
            || !crate::store::packs::permits(&row, PROPOSE)
            || !self.host.tools
            || m["unattended"] == true
            || row["tool_whitelist"].as_array().is_some_and(Vec::is_empty)
        {
            return Err("loop_off".into());
        }
        if db.ticket_for(id).is_some()
            || self.host.parsing_for(public)
            || self.host.loops.contains_key(public)
        {
            return Err("thread_busy".into());
        }
        let revision = self.host.browser.revision(public).ok_or("invalid_lease")?;
        let source = if m["source"] == "suggestion_card" {
            "suggestion_card"
        } else {
            "explicit_command"
        };
        task.arm(source, m["resume"] == true, Utc::now().timestamp_millis())?;
        let steer = task.kickoff();
        self.host.publish_progress(db, id, &task)?;
        self.host.loops.insert(
            public.to_owned(),
            Permit {
                peer,
                revision,
                fingerprint: None,
                window: task.window()?,
            },
        );
        let started = steer.is_some();
        if let Some(prompt) = steer {
            let mut msg = json!({"type":"chat.create","thread_id":public,"message":prompt});
            for key in ["llm_override", "skill_ids", "chat_context", "context_refs"] {
                if let Some(value) = m.get(key) {
                    msg[key] = value.clone();
                }
            }
            if let Err(e) = self.host_submit(peer, &msg, cx, None) {
                self.host
                    .stop_progress(self.local.as_ref().ok_or("offline")?, public)?;
                return Err(e);
            }
        }
        Ok(Some(
            json!({"type":"task_loop.armed","thread_id":public,"loop_state":task.snapshot()["loop_state"],"started":started}),
        ))
    }
}
