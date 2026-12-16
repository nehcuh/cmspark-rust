//! The extension can request a bounded, attended continuation. A durable
//! checklist never implies approval. Its authority lives only in this process,
//! is tied to one peer and lease and is consumed on exit or scope changes.
use super::*;
use chrono::Utc;
pub(super) use store::task_loop::is_control;
use store::task_loop::{BLOCK_TOOL, CONTRACT_TOOL, PROPOSE_TOOL as PROPOSE, TaskLoop};

pub(super) struct Permit {
    peer: u64,
    revision: u64,
    fingerprint: Option<String>,
    // Keep the original grant id in memory only. A new grant cannot elevate a running task.
    cruise_ticket: Option<uuid::Uuid>,
    shadow: bool,
    window: std::ops::RangeInclusive<i64>,
}
#[derive(Default)]
pub(super) struct Feedback {
    proposed: bool,
    calls: u32,
    changed: bool,
    pub(super) next: Option<Value>,
}

impl Feedback {
    pub(super) fn started(&self) -> bool {
        self.calls > 0
    }
}

pub(super) fn definitions(row: &Value, shadow: bool) -> impl Iterator<Item = Value> + '_ {
    [json!({"type":"function","function":{"name":PROPOSE,
    "description":"在操作页面前提出本轮具体步骤。每项绑定精确的工具名。只有用户授权并收到对应回执才能勾选。不要替换已有的未完成清单。",
    "parameters":{"type":"object","properties":{"items":{"type":"array","minItems":1,"maxItems":8,
      "items":{"type":"object","properties":{"text":{"type":"string","maxLength":120},"tool":{"type":"string"}},"required":["text","tool"]}}},"required":["items"]}}}),
     json!({"type":"function","function":{"name":BLOCK_TOOL,
        "description":"仅在清单中的未完成步骤需要用户补充信息或核实结果时使用。提交原步骤 id 和不含隐私的简短原因。立即停止操作并交还用户，不会勾选步骤或获得任何新权限。",
        "parameters":{"type":"object","properties":{"item_id":{"type":"string","maxLength":64},"reason":{"type":"string","maxLength":120}},"required":["item_id"],"additionalProperties":false}}})]
        .into_iter()
        .chain(shadow.then(||json!({"type":"function","function":{"name":CONTRACT_TOOL,
            "description":"实验性执行契约建议。仅记录假设的 shell_exec 预期。此工具不会执行命令、观察实际结果、批准操作或标记完成。不要提交命令正文或敏感信息，写入路径仅记录前缀数量。",
            "parameters":{"type":"object","additionalProperties":false,
            "properties":{"tool":{"type":"string","enum":["shell_exec"]},"args_digest":{"type":"string","maxLength":128},
                "expect":{"type":"object","additionalProperties":false,"properties":{
                    "exit":{"type":"integer","minimum":-1,"maximum":255},"net":{"type":"boolean"},
                    "hwnd_stable":{"type":"boolean"},"writes_prefix":{"type":"array","minItems":1,"maxItems":8,
                        "items":{"type":"string","maxLength":512}}}}},
            "required":["tool","expect"]}}})))
        .filter(|v| v["function"]["name"].as_str().is_some_and(|name| store::packs::permits(row, name)))
}

impl Workspace {
    pub(super) fn turn_cruise_ticket(
        &self,
        public: &str,
        peer: u64,
        queued: bool,
    ) -> Option<uuid::Uuid> {
        let current = self.current_cruise_ticket(peer)?;
        match self.host.loops.get(public) {
            Some(permit) => (permit.peer == peer
                && permit.cruise_ticket == Some(current)
                && self.host.valid_permit(public, peer))
            .then_some(current),
            None => (!queued).then_some(current),
        }
    }
}
impl Host {
    pub(super) fn contract_enabled(&self, public: &str, peer: u64) -> bool {
        self.browser.panel_surface(peer)
            && self
                .loops
                .get(public)
                .is_some_and(|p| p.peer == peer && p.shadow)
    }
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
    pub(crate) fn stop_loops(&mut self, db: &Store, peer: Option<u64>) -> usize {
        let ids = self
            .loops
            .iter()
            .filter(|(_, p)| peer.is_none_or(|c| p.peer == c))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let mut failed = 0;
        for id in ids {
            if let Err(e) = self.stop_progress(db, &id) {
                self.status = e;
                failed += 1;
            }
        }
        failed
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
            self.cancel_queue(public, "loop_owner_changed");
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

    pub(super) fn progress_control(
        &mut self,
        db: &Store,
        call: &ToolRequest,
    ) -> Result<async_channel::Receiver<Outcome>> {
        let live = self.live.get(&call.ticket).ok_or("stale_ticket")?;
        let public = &live.turn.thread;
        if live.feedback.next.is_none()
            || !is_control(&call.name)
            || !self.valid_permit(public, live.peer.ok_or("loop_off")?)
        {
            return Err("loop_off".into());
        }
        let row = db.host_row(live.turn.row)?;
        let mut task = TaskLoop::from_row(&row)?;
        if !task.permits(Utc::now().timestamp_millis()) {
            return Err("loop_expired".into());
        }
        let (tx, rx) = async_channel::bounded(1);
        if call.name == CONTRACT_TOOL {
            if !self.contract_enabled(public, live.peer.ok_or("loop_off")?)
                || live.overlay
                || live.worker.is_some()
                || !store::packs::permits(&row, CONTRACT_TOOL)
            {
                return Err("TOOL_NOT_OFFERED".into());
            }
            task.propose_contract(&call.args)?;
            self.publish_progress(db, live.turn.row, &task)?;
            let value = json!({"success":true,"data":{"registered":true,"tool":"shell_exec",
                "shadow":true,"execution_granted":false,"observed":false}});
            tx.try_send(Ok(value)).map_err(|_| "task_cancelled")?;
            return Ok(rx);
        }
        if call.name == BLOCK_TOOL {
            task.declare_blocked(&call.args)?;
            // Retire the in-process permit even if saving or delivering the
            // declaration fails. A blocked item never counts as a receipt.
            let id = live.turn.row;
            let public = public.clone();
            self.loops.remove(&public);
            self.cancel_queue(&public, "loop_blocked");
            self.publish_progress(db, id, &task)?;
            let value =
                json!({"success":true,"data":{"status":"paused","item_id":call.args["item_id"]}});
            tx.try_send(Ok(value)).map_err(|_| "task_cancelled")?;
            return Ok(rx);
        }
        if live.feedback.proposed || live.feedback.calls > 0 {
            return Err("steps_already_started".into());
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
                || !step["tool"]
                    .as_str()
                    .is_some_and(|name| store::packs::permits(&row, name))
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
            self.cancel_queue(&public, "queued_predecessor_failed");
            self.stop_progress(db, &public)?;
            return Ok(());
        }
        let Some(live) = self.live.get(&ticket) else {
            return Ok(());
        };
        if live.feedback.next.is_none()
            || is_control(tool)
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
        self.host.cancel_queue(public, "cancelled");
        self.host.cancel_upload_for(public);
        self.host.plugins.stop_thread(public);
        self.host.digests.stop_thread(public);
        if let Some(ticket) = db.ticket_for(id) {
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
            if m["user_gesture"] != true {
                return Err("user_gesture_required".into());
            }
            if !self.host.turn_writer(public, peer)
                || !self.host.board_editor(public, peer)
                || (task.active() && !self.host.valid_permit(public, peer))
            {
                return Err("TURN_NOT_OWNED".into());
            }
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
        let shadow = m["execution_contract_shadow"] == true;
        if shadow
            && (!self.host.browser.panel_surface(peer)
                || !store::packs::permits(&row, CONTRACT_TOOL)
                || db.worker_parent(id)?.is_some())
        {
            return Err("TOOL_NOT_OFFERED".into());
        }
        let source = if m["source"] == "suggestion_card" {
            "suggestion_card"
        } else {
            "explicit_command"
        };
        task.arm(source, m["resume"] == true, Utc::now().timestamp_millis())?;
        let steer = task.kickoff();
        self.host.publish_progress(db, id, &task)?;
        let cruise_ticket = self.current_cruise_ticket(peer);
        self.host.loops.insert(
            public.to_owned(),
            Permit {
                peer,
                revision,
                shadow,
                fingerprint: None,
                cruise_ticket,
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

#[cfg(test)]
mod tests {
    use super::{BLOCK_TOOL, CONTRACT_TOOL, PROPOSE, definitions, is_control};
    use serde_json::{Value, json};

    #[gpui_kit::test]
    fn continuation_cannot_inherit_a_new_ticket(cx: &mut gpui_kit::TestAppContext) {
        use crate::{
            host::wire::fixture::{paired, read},
            store::private_test_dir,
            tests::fixture,
        };
        use gpui_kit::AppContext;
        let dir = private_test_dir();
        let (server, mut socket, peer, _rx) = paired(dir.path(), false);
        let (window, app) = fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.model.update(cx, |i, cx| i.set_value("fixture", w, cx));
                s.settings(true, w, cx);
                s.host.server = Some(server);
                s.host.peers.insert(peer);
                s.host.browser.connect(peer, "panel", "test");
                let public = "loop-test";
                for tier in ["browser", "full"] {
                    let revision = s.cruise_snapshot()["revision"].clone();
                    s.handle_host(
                        peer,
                        json!({"type":"native.cruise.set","id":"ask","expected_revision":revision,
                        "tier":tier,"user_gesture":true,"confirmation_phrase":"我了解风险"}),
                        w,
                        cx,
                    );
                    assert_eq!(read(&mut socket)["pending"], tier);
                    let (id, _) = s.host.cruise.review().unwrap();
                    s.review_cruise(id, true, cx);
                    assert_eq!(read(&mut socket)["tier"], tier);
                    let ticket = s.current_cruise_ticket(peer).unwrap();
                    if tier == "browser" {
                        assert_eq!(s.turn_cruise_ticket(public, peer, false), Some(ticket));
                        assert!(s.turn_cruise_ticket(public, peer, true).is_none());
                        s.host.loops.insert(
                            public.into(),
                            super::Permit {
                                peer,
                                revision: s.host.browser.revision(public).unwrap(),
                                shadow: false,
                                window: 0..=i64::MAX,
                                fingerprint: None,
                                cruise_ticket: Some(ticket),
                            },
                        );
                        assert_eq!(s.turn_cruise_ticket(public, peer, true), Some(ticket));
                        assert!(s.turn_cruise_ticket(public, peer + 1, true).is_none());
                    } else {
                        assert!(s.turn_cruise_ticket(public, peer, true).is_none());
                        s.host.loops.remove(public);
                        assert_eq!(s.turn_cruise_ticket(public, peer, false), Some(ticket));
                    }
                }
            });
        })
        .unwrap();
    }
    #[test]
    fn declaration_is_control_only_and_inherits_both_restrictions() {
        let names = |row: Value| {
            definitions(&row, false)
                .map(|f| f["function"]["name"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(json!({})), [PROPOSE, BLOCK_TOOL]);
        assert_eq!(names(json!({"tool_whitelist":[PROPOSE]})), [PROPOSE]);
        assert_eq!(names(json!({"pack_denied_tools":[BLOCK_TOOL]})), [PROPOSE]);
        assert!(names(json!({"tool_whitelist":[]})).is_empty());
        assert!(is_control(BLOCK_TOOL) && is_control(PROPOSE) && !is_control("list_tabs"));
        assert!(is_control(CONTRACT_TOOL));
        assert!(definitions(&json!({}), true).any(|t| t["function"]["name"] == CONTRACT_TOOL));
        assert!(
            !definitions(&json!({"pack_denied_tools":[CONTRACT_TOOL]}), true)
                .any(|t| t["function"]["name"] == CONTRACT_TOOL)
        );
    }
}
