//! The extension can request a bounded, attended continuation. A durable
//! checklist never implies approval. Its authority lives only in this process,
//! is tied to one peer and lease and is consumed on exit or scope changes.
use super::*;
use chrono::Utc;
pub(super) use store::task_loop::is_control;
use store::task_loop::{BLOCK_TOOL, CONTRACT_TOOL, PROPOSE_TOOL as PROPOSE, TaskLoop};

pub(crate) struct Permit {
    pub(crate) peer: u64,
    pub(crate) revision: u64,
    pub(crate) fingerprint: Option<String>,
    // Keep the original grant id in memory only. A new grant cannot elevate a running task.
    pub(crate) cruise_ticket: Option<uuid::Uuid>,
    pub(crate) shadow: bool,
    pub(crate) window: std::ops::RangeInclusive<i64>,
    /// Monotonic per-host generation identifying this exact armed loop instance (`R11-P1-06`).
    pub(crate) loop_generation: u64,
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
    pub(crate) fn publish_progress(&self, db: &Store, row: i64, task: &TaskLoop) -> Result<()> {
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
    pub(crate) fn purge_stale_loop_continuations(
        &mut self,
        public: &str,
        stopped_gen: Option<u64>,
    ) {
        let Some(q) = self.queued.get_mut(public) else {
            return;
        };
        q.retain(
            |(_, m)| match m.get("native_loop_generation").and_then(Value::as_u64) {
                Some(g) => stopped_gen.is_some_and(|sg| g != sg),
                None => true,
            },
        );
        if q.is_empty() {
            self.queued.remove(public);
        }
    }
    pub(crate) fn take_loop_generation_for_stop(&mut self, public: &str) -> Option<u64> {
        let loop_gen = self.loops.remove(public).map(|p| p.loop_generation);
        self.purge_stale_loop_continuations(public, loop_gen);
        loop_gen
    }
    #[cfg(test)]
    pub(crate) fn seed_loop_for_test(&mut self, public: &str, loop_generation: u64) {
        self.loops.insert(
            public.to_owned(),
            Permit {
                peer: 1,
                revision: 1,
                fingerprint: None,
                cruise_ticket: None,
                shadow: false,
                window: 0..=0,
                loop_generation,
            },
        );
    }
    #[cfg(test)]
    pub(crate) fn seed_live_loop_for_test(
        &mut self,
        public: &str,
        peer: u64,
        revision: u64,
        loop_generation: u64,
    ) {
        let now = Utc::now().timestamp_millis();
        self.loops.insert(
            public.to_owned(),
            Permit {
                peer,
                revision,
                fingerprint: None,
                cruise_ticket: None,
                shadow: false,
                window: (now - 60_000)..=(now + 600_000),
                loop_generation,
            },
        );
    }
    pub(crate) fn loop_generation_still_owned_for_stop(&self, public: &str, expected: u64) -> bool {
        !self.loops.contains_key(public)
            && self.loop_generation_by_thread.get(public) == Some(&expected)
    }
    pub(crate) fn queue_pending_loop_stop(&mut self, public: String, expected_gen: u64) {
        if let Some((_, existing_gen)) = self
            .pending_loop_stops
            .iter_mut()
            .find(|(id, _)| id == &public)
        {
            *existing_gen = (*existing_gen).max(expected_gen);
        } else {
            self.pending_loop_stops.push_back((public, expected_gen));
        }
    }
    pub(crate) fn queue_pending_category_revocation(
        &mut self,
        receiver: store::taints::Receiver,
        category: store::taints::DataCategory,
    ) {
        let fp = receiver.fingerprint();
        if !self
            .pending_category_revocations
            .iter()
            .any(|(r, c)| *c == category && r.fingerprint() == fp)
        {
            self.pending_category_revocations
                .push_back((receiver, category));
        }
    }
    pub(crate) fn retire_loop_and_defer_stop(&mut self, public: &str) -> bool {
        if let Some(permit) = self.loops.remove(public) {
            self.queue_pending_loop_stop(public.to_owned(), permit.loop_generation);
            return true;
        }
        false
    }
    pub(crate) fn stop_progress_nonblocking_or_defer(
        &mut self,
        db: &Store,
        public: &str,
    ) -> Result<bool> {
        let retired_gen = self.loops.remove(public).map(|p| p.loop_generation);
        self.purge_stale_loop_continuations(public, retired_gen);
        let res: Result<bool> = db.with_nonblocking_busy_timeout_ref(|db| {
            let row = db.host_id(public, false)?;
            let mut task = TaskLoop::from_row(&db.host_row(row)?)?;
            let stopped = task.stop();
            if stopped {
                self.publish_progress(db, row, &task)?;
            }
            Ok(stopped)
        });
        match res {
            Ok(stopped) => Ok(stopped || retired_gen.is_some()),
            Err(e) if e.contains("database is locked") || e.contains("database is busy") => {
                if let Some(loop_gen) = retired_gen {
                    self.queue_pending_loop_stop(public.to_owned(), loop_gen);
                }
                Ok(retired_gen.is_some())
            }
            Err(e) => Err(e),
        }
    }
    pub(crate) fn stop_progress(&mut self, db: &Store, public: &str) -> Result<bool> {
        let retired_gen = self.loops.remove(public).map(|p| p.loop_generation);
        self.purge_stale_loop_continuations(public, retired_gen);
        let row = db.host_id(public, false)?;
        let mut task = TaskLoop::from_row(&db.host_row(row)?)?;
        let stopped = task.stop();
        if stopped {
            self.publish_progress(db, row, &task)?;
        }
        Ok(stopped)
    }
    pub(crate) fn stop_loops(&mut self, db: &Store, peer: Option<u64>) -> usize {
        let entries = self
            .loops
            .iter()
            .filter(|(_, p)| peer.is_none_or(|c| p.peer == c))
            .map(|(id, p)| (id.clone(), p.loop_generation))
            .collect::<Vec<_>>();
        let mut failed = 0;
        for (id, loop_gen) in entries {
            if let Err(e) = self.stop_progress(db, &id) {
                if e.contains("database is locked") || e.contains("database is busy") {
                    self.queue_pending_loop_stop(id, loop_gen);
                }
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
        let required_gen = m.get("native_loop_generation").and_then(Value::as_u64);
        let Some(permit) = self.loops.get(public) else {
            // An automatic continuation bound to a stopped/superseded loop generation MUST
            // NEVER execute as an ordinary model turn (`R21-P1-05`)!
            if required_gen.is_some() {
                return Err("loop_stopped".into());
            }
            return Ok(None);
        };
        if let Some(expected_gen) = required_gen
            && permit.loop_generation != expected_gen
        {
            return Err("loop_stopped".into());
        }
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
        let loop_gen = permit.loop_generation;
        let mut next = json!({
            "type": "chat.create",
            "thread_id": public,
            "native_expected_context": scope,
            "native_loop_generation": loop_gen
        });
        for key in ["llm_override", "skill_ids", "chat_context", "context_refs"] {
            if let Some(value) = m.get(key) {
                next[key] = value.clone();
            }
        }
        Ok(Some(next))
    }
}

#[derive(Default)]
pub(super) struct ControlPreflightState {
    task: Option<TaskLoop>,
    proposed: bool,
    blocked: bool,
}

impl ControlPreflightState {
    pub(super) fn is_blocked(&self) -> bool {
        self.blocked
    }
}

impl Host {
    /// Apply a simulated successful sibling tool receipt to the in-batch
    /// `TaskLoop` state so subsequent `run_progress_block` calls targeting an
    /// already-completed checklist item fail preflight deterministically (`R13-P1-02`).
    pub(super) fn simulate_receipt_preflight(
        &self,
        db: &Store,
        ticket: u64,
        name: &str,
        args: &Value,
        state: &mut ControlPreflightState,
    ) {
        let Some(live) = self.live.get(&ticket) else {
            return;
        };
        let public = &live.turn.thread;
        let Some(peer) = live.peer else {
            return;
        };
        if state.blocked
            || live.feedback.next.is_none()
            || is_control(name)
            || !self.valid_permit(public, peer)
        {
            return;
        }
        if state.task.is_none() {
            let Ok(row) = db.host_row(live.turn.row) else {
                return;
            };
            let Ok(task) = TaskLoop::from_row(&row) else {
                return;
            };
            state.task = Some(task);
        }
        if let Some(task) = state.task.as_mut() {
            task.receipt(name, args, &json!({"success": true}));
        }
    }

    pub(super) fn validate_control_preflight(
        &self,
        db: &Store,
        ticket: u64,
        name: &str,
        args: &Value,
        batch_index: usize,
        state: &mut ControlPreflightState,
    ) -> Result<()> {
        let live = self.live.get(&ticket).ok_or("stale_ticket")?;
        let public = &live.turn.thread;
        let peer = live.peer.ok_or("loop_off")?;
        if state.blocked
            || live.feedback.next.is_none()
            || !is_control(name)
            || !self.valid_permit(public, peer)
        {
            return Err("loop_off".into());
        }
        let row = db.host_row(live.turn.row)?;
        if state.task.is_none() {
            state.task = Some(TaskLoop::from_row(&row)?);
        }
        let task = state.task.as_mut().unwrap();
        if !task.permits(Utc::now().timestamp_millis()) {
            return Err("loop_expired".into());
        }
        if name == CONTRACT_TOOL {
            if !self.contract_enabled(public, peer)
                || live.overlay
                || live.worker.is_some()
                || !store::packs::permits(&row, CONTRACT_TOOL)
            {
                return Err("TOOL_NOT_OFFERED".into());
            }
            return task.propose_contract(args);
        }
        if name == BLOCK_TOOL {
            task.declare_blocked(args)?;
            state.blocked = true;
            return Ok(());
        }
        if live.feedback.proposed || state.proposed || live.feedback.calls > 0 || batch_index > 0 {
            return Err("steps_already_started".into());
        }
        let tools = browser::tools();
        let steps = args["items"]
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
                    .is_some_and(|tool_name| store::packs::permits(&row, tool_name))
            {
                return Err("invalid_step".into());
            }
        }
        match task.propose(args) {
            Ok(()) => {
                state.proposed = true;
                Ok(())
            }
            Err(e) if e == "ALREADY_HAS_STEPS" => {
                state.proposed = true;
                Ok(())
            }
            Err(e) => Err(e),
        }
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
    #[allow(dead_code)]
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

    /// Nonblocking production ticker variant (`R27-P1-07`): never stalls GPUI for 5s under
    /// `BEGIN EXCLUSIVE` while still signalling cancels, clearing permits, and deferring
    /// persisted loop-stop updates.
    pub(super) fn reap_loops_nonblocking(&mut self) {
        let stale = self
            .host
            .loops
            .iter()
            .filter(|(id, permit)| !self.host.valid_permit(id, permit.peer))
            .map(|(id, p)| (id.clone(), p.loop_generation))
            .collect::<Vec<_>>();
        for (id, loop_gen) in stale {
            if let Err(e) = self.cancel_thread_scope_nonblocking(&id, loop_gen) {
                self.host.status = e;
            }
        }
    }

    fn cancel_thread_scope_nonblocking(&mut self, public: &str, loop_gen: u64) -> Result<()> {
        self.reap_workers_nonblocking(Some(public));
        let Some(db) = self.local.as_ref() else {
            return Err("offline".into());
        };
        let active_run = self
            .host
            .live
            .iter()
            .find(|(_, r)| r.turn.thread == public)
            .map(|(&tk, r)| (tk, r.turn.row))
            .or_else(|| db.run_ticket_for_public_id(public));
        self.host.cancel_queue(public, "cancelled");
        self.host.cancel_upload_for(public);
        self.host.plugins.stop_thread(public);
        self.host.digests.stop_thread(public);
        if let Some((ticket, row)) = active_run {
            let _ = self.abort_host_turn(ticket, row, None, true, true);
            return Ok(());
        }
        let events = self.host.browser.stop(public);
        self.host.send_all(events);
        if let Some(db) = self.local.as_ref()
            && let Err(e) =
                db.with_nonblocking_busy_timeout_ref(|db| self.host.stop_progress(db, public))
        {
            if e.contains("database is locked") || e.contains("database is busy") {
                self.host
                    .queue_pending_loop_stop(public.to_owned(), loop_gen);
                return Ok(());
            }
            return Err(e);
        }
        Ok(())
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
        let kind = m["type"].as_str().ok_or("invalid_request")?;
        // Handle `task_loop.stop` BEFORE any fallible SQLite read (`R22-P1-04`): retire the
        // authorized loop permit and purge its automatic continuations in memory immediately,
        // signal cancellation on any active loop turn, and defer durable `TaskLoop` persistence
        // on SQLite Busy so `Event::DrainHostRetry` can NEVER run a stopped continuation!
        if kind == "task_loop.stop" {
            if m["user_gesture"] != true {
                return Err("user_gesture_required".into());
            }
            if self.local.is_none() {
                return Err("offline".into());
            }
            let retired_gen = self.host.take_loop_generation_for_stop(public);
            let active_loop_run = self.local.as_ref().and_then(|db| {
                db.run_ticket_for_public_id(public).and_then(|(ticket, _)| {
                    self.host
                        .live
                        .get(&ticket)
                        .filter(|r| r.feedback.next.is_some())
                        .map(|r| (ticket, r.turn.row))
                })
            });
            if let Some((ticket, _)) = active_loop_run
                && let Some(db) = self.local.as_ref()
            {
                db.signal_cancel_in_memory(ticket);
            }
            let db = self.local.as_ref().ok_or("offline")?;
            let had_owned_loop = retired_gen.is_some() || active_loop_run.is_some();
            let stop_res: Result<bool> = db.with_nonblocking_busy_timeout_ref(|db| {
                let row = db.host_id(public, false)?;
                if !had_owned_loop && db.worker_parent(row)?.is_some() {
                    return Err("WORKER_READ_ONLY".into());
                }
                let mut task = TaskLoop::from_row(&db.host_row(row)?)?;
                let stopped = task.stop();
                if stopped {
                    self.host.publish_progress(db, row, &task)?;
                }
                Ok(stopped)
            });
            let stopped = match stop_res {
                Ok(stopped) => stopped || retired_gen.is_some(),
                Err(e)
                    if (e.contains("database is locked") || e.contains("database is busy"))
                        && (retired_gen.is_some() || active_loop_run.is_some()) =>
                {
                    if let Some(loop_gen) = retired_gen {
                        self.host
                            .queue_pending_loop_stop(public.to_owned(), loop_gen);
                    }
                    self.ensure_deferred_flush_if_needed(cx);
                    true
                }
                Err(e) => return Err(e),
            };
            if stopped && let Some((ticket, id)) = active_loop_run {
                let _ = self.abort_host_turn(ticket, id, None, true, true);
                self.ensure_deferred_flush_if_needed(cx);
            }
            return Ok(Some(
                json!({"type":"task_loop.stopped","thread_id":public,"stopped":stopped,"cancelled":stopped}),
            ));
        }
        let db = self.local.as_ref().ok_or("offline")?;
        let id = db.host_id(public, false)?;
        let row = db.host_row(id)?;
        let readonly = row["execution_policy"] == "plan_readonly";
        let mut task = TaskLoop::from_row(&row)?;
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
        super::routes::check_fleet_scope(db, id, m)?;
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
        self.host.next_loop_generation = self.host.next_loop_generation.wrapping_add(1).max(1);
        let loop_generation = self.host.next_loop_generation;
        self.host
            .loop_generation_by_thread
            .insert(public.to_owned(), loop_generation);
        self.host.loops.insert(
            public.to_owned(),
            Permit {
                peer,
                revision,
                shadow,
                fingerprint: None,
                cruise_ticket,
                window: task.window()?,
                loop_generation,
            },
        );
        let started = steer.is_some();
        if let Some(prompt) = steer {
            let mut msg = json!({"type":"chat.create","thread_id":public,"message":prompt,
                "fleet_after_run_id":m["fleet_after_run_id"]});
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
                s.host
                    .browser
                    .negotiate_capabilities(
                        peer,
                        &json!({
                            "type": "client.capabilities",
                            "id": "cap-progress",
                            "caps": crate::host::browser::protocol_v2::HOST_V2_CAPS
                        }),
                    )
                    .unwrap();
                let public = "loop-test";
                for tier in ["browser", "full"] {
                    let revision = s.cruise_snapshot()["revision"].clone();
                    s.handle_host(
                        peer,
                        json!({"type":"native.cruise.set","id":"ask","expected_revision":revision,
                        "tier":tier,"user_gesture":true,"confirmation_phrase":"我了解风险","sites":["https://ex.test"]}),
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
                                loop_generation: 1,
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
