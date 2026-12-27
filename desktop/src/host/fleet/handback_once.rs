//! Optional, one-shot permission issued only by the desktop launch button.
//! Stored on the exact worker's in-memory lease. No request or grant is persisted.
use super::*;
use crate::store::taints::{Receiver, ReceiverGrants};
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(300);

pub(in crate::host) fn can_combine_handback(tool: &str, args: &Value) -> bool {
    matches!(tool, "spawn_worker" | "board_claim_intent")
        && args["plan_id"].is_string()
        && args["plan_task_id"].is_string()
        && args["approved_brief"].is_string()
        && args["plan_task_attempt"] == 1
        && args.get("handoff_receiver").is_none()
        && args.get("index_read").is_none()
        && args.get("pack_id").is_none()
}

pub(in crate::host) struct HandbackOnce {
    plan: String,
    task: String,
    run: String,
    receiver: Receiver,
    grant_epoch: u64,
    grants: ReceiverGrants,
    scope: store::fleet::MaterialScope,
    until: Instant,
}

impl HandbackOnce {
    pub(in crate::host) fn epoch_matches(&self, host: &Host) -> bool {
        self.grant_epoch
            == host
                .receiver_grant_epoch
                .load(std::sync::atomic::Ordering::Acquire)
    }

    fn matches_attempt(&self, worker: &str, status: &Value, entry: &Value) -> bool {
        status["plan_id"] == self.plan
            && status["abandoned"] != true
            && entry["id"] == worker
            && entry["orchestrator_run_id"] == self.run
            && entry["pending_handback"] == true
            && entry["paused"] == false
            && status["tasks"].as_array().is_some_and(|tasks| {
                tasks.iter().any(|step| {
                    step["id"] == self.task
                        && step["next_action"] == "collect_handback"
                        && step["attempts"].as_array().is_some_and(|attempts| {
                            attempts.len() == 1 && attempts[0]["worker_id"] == worker
                        })
                })
            })
    }

    // Consume on the first collection request, even for a range override or
    // stale input. All mismatches fall back to the unmodified prompt.
    pub(in crate::host) fn permits(
        self,
        db: &Store,
        run: &Live,
        worker: &str,
        args: &Value,
    ) -> bool {
        let owner = run.turn.row;
        if args != &json!({"worker_id":worker})
            || run.worker.is_some()
            || run.overlay
            || run.desktop_web()
            || run.remote_read.is_some()
            || run.remote_browser.is_some()
            || run.receiver.as_ref() != Some(&self.receiver)
            || db.receiver_grants(&self.receiver).ok().as_ref() != Some(&self.grants)
            || self.scope != run.material_scope
            || !self.scope.still_current(db, owner)
            || db.check_board_open(owner).is_err()
        {
            return false;
        }
        let (Ok(plan), Ok(workers)) = (db.cooperation_status(owner), db.workers(Some(owner)))
        else {
            return false;
        };
        workers
            .iter()
            .any(|w| self.matches_attempt(worker, &plan, w))
            && Instant::now() < self.until
    }
}

impl Workspace {
    fn handback_context(&self, run: &Live, peer: u64) -> Option<(Receiver, ReceiverGrants)> {
        let db = self.local.as_ref()?;
        let receiver = run.receiver.as_ref()?;
        if run.peer != Some(peer)
            || run.worker.is_some()
            || run.overlay
            || run.desktop_web()
            || run.remote_read.is_some()
            || run.remote_browser.is_some()
            || self.current_receiver().as_ref() != Some(receiver)
            || !run.material_scope.still_current(db, run.turn.row)
        {
            return None;
        }
        Some((receiver.clone(), db.receiver_grants(receiver).ok()?))
    }

    // Check the selected documents once per launch, never on every UI frame.
    pub(in crate::host) fn offer_handback(
        &mut self,
        ticket: u64,
        op: &std::sync::Arc<std::sync::atomic::AtomicI64>,
    ) {
        if let Some(run) = self.host.live.get(&ticket)
            && let Some(peer) = run.peer
            && let Some((receiver, _)) = self.handback_context(run, peer)
        {
            self.host.browser.offer_handback(op, &receiver);
        }
    }

    pub(in crate::host) fn handback_available(&self, thread: &str, peer: u64) -> bool {
        self.host
            .live
            .values()
            .any(|run| run.turn.thread == thread && self.handback_context(run, peer).is_some())
    }

    pub(super) fn remember_handback(&mut self, command: &Command, data: &mut Value) {
        if !can_combine_handback(command.tool, &command.args) || data["started"] != true {
            return;
        }
        let Some(worker) = data["worker_id"].as_str() else {
            return;
        };
        let Some(run_id) = data["orchestrator_run_id"].as_str() else {
            return;
        };
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let Some(run) = db
            .host_id(&command.thread, false)
            .ok()
            .and_then(|id| db.ticket_for(id))
            .and_then(|ticket| self.host.live.get(&ticket))
        else {
            return;
        };
        let Some((receiver, grants)) = self.handback_context(run, command.peer) else {
            return;
        };
        let once = HandbackOnce {
            plan: command.args["plan_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            task: command.args["plan_task_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            run: run_id.to_owned(),
            receiver,
            grant_epoch: self
                .host
                .receiver_grant_epoch
                .load(std::sync::atomic::Ordering::Acquire),
            grants,
            scope: run.material_scope.clone(),
            until: Instant::now() + TTL,
        };
        if self
            .host
            .browser
            .allow_handback_once(worker, command.peer, &command.thread, once)
        {
            data["handback_once"] = json!({
                "request":"collect_handback","worker_id":worker,"max_chars":2000,
                "expires_in_seconds":TTL.as_secs(),"automatic_dispatch":false,
                "instruction":"仅传 worker_id 收取一次首段。后续分页、复核和结项均需另行确认。"
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HandbackOnce, Instant, Receiver, TTL, browser, can_combine_handback, inference, json,
    };
    const PARENT: &str = "parent-123";
    const WORKER: &str = "worker-123";

    fn once() -> HandbackOnce {
        HandbackOnce {
            plan: "plan".into(),
            grant_epoch: 0,
            task: "first".into(),
            run: "run".into(),
            receiver: Receiver::new(
                inference::Provider::Local,
                "http://127.0.0.1:1234/v1",
                "demo",
            ),
            grants: Default::default(),
            scope: Default::default(),
            until: Instant::now() + TTL,
        }
    }

    #[test]
    fn restricted_to_first_text_only_planned_attempt() {
        let args = json!({"plan_id":"plan","plan_task_id":"first","plan_task_attempt":1,"approved_brief":"check"});
        assert!(can_combine_handback("spawn_worker", &args));
        assert!(can_combine_handback("board_claim_intent", &args));
        for name in [
            "cooperation_review",
            "cooperation_plan",
            "board_complete",
            "spawn_expert_team",
        ] {
            assert!(!can_combine_handback(name, &args));
        }
        for (k, v) in [
            ("handoff_receiver", json!({})),
            ("index_read", json!("search_knowledge")),
            ("pack_id", json!("pack")),
            ("plan_task_attempt", json!(2)),
        ] {
            let mut changed = args.clone();
            changed[k] = v;
            assert!(!can_combine_handback("spawn_worker", &changed));
        }
    }

    #[test]
    fn only_first_pending_report_for_the_same_plan_can_be_collected() {
        let mut db = crate::Store::memory();
        db.host_create(&json!({"id":PARENT})).unwrap();
        let owner = db.host_id(PARENT, false).unwrap();
        db.host_begin(owner, "核对", None, None).unwrap();
        let plan=db.create_cooperation(owner,&json!({"tasks":[{"id":"first","goal":"核对","criteria":[{"id":"c","description":"核对日期"}]}]})).unwrap();
        let mut args = db.claim_selection(owner, "first").unwrap();
        let brief = db.plan_brief(owner, &args).unwrap();
        args["approved_brief"] = json!(brief);
        let worker = db
            .dispatch_worker(owner, "audit", "check", &brief, &brief, Some(&args))
            .unwrap();
        let mut grant = once();
        grant.run = worker.run.clone();
        grant.plan = plan["plan_id"].as_str().unwrap().into();
        let matches = |db: &crate::Store, grant: &HandbackOnce| {
            let plan = db.cooperation_status(owner).unwrap();
            let entries = db.workers(Some(owner)).unwrap();
            grant.matches_attempt(&worker.id, &plan, &entries[0])
        };
        assert!(!matches(&db, &grant));
        db.delta(worker.request.ticket, "核对通过");
        db.finish(worker.request.ticket, Ok(())).unwrap();
        assert!(matches(&db, &grant));
        grant.task = "another".into();
        assert!(!matches(&db, &grant));
        grant.task = "first".into();
        db.worker_report(owner, &worker.id, 0, 2000).unwrap();
        assert!(!matches(&db, &grant));
    }

    #[test]
    fn grant_follows_only_the_live_worker_and_is_consumed_once() {
        let mut b = browser::Browser::new();
        b.connect(1, "panel", "test");
        b.track_worker(WORKER, PARENT, 1);
        assert!(b.allow_handback_once(WORKER, 1, PARENT, once()));
        assert!(b.take_handback_once(WORKER, 2, PARENT).is_none());
        assert!(b.take_handback_once(WORKER, 1, "other").is_none());
        assert!(b.take_handback_once("other", 1, PARENT).is_none());
        assert!(b.take_handback_once(WORKER, 1, PARENT).is_some());
        assert!(b.take_handback_once(WORKER, 1, PARENT).is_none());
        assert!(b.allow_handback_once(WORKER, 1, PARENT, once()));
        b.revoke_handbacks();
        assert!(b.take_handback_once(WORKER, 1, PARENT).is_none());
        assert!(b.allow_handback_once(WORKER, 1, PARENT, once()));
        b.disconnect(1);
        b.connect(1, "panel", "test");
        b.track_worker(WORKER, PARENT, 1);
        assert!(b.take_handback_once(WORKER, 1, PARENT).is_none());
    }

    #[test]
    fn only_exact_first_page_consumes_the_prepared_request() {
        let mut b = browser::Browser::new();
        b.connect(1, "panel", "test");
        for extra in [false, true] {
            let mut args = json!({"worker_id":WORKER});
            if extra {
                args["report_offset"] = json!(1);
            }
            let (frames, rx) = b.dispatch(1, PARENT, "collect_handback", args).unwrap();
            assert!(b.prepared_handback(&frames, 1, PARENT, "other").is_none());
            let command = b.prepared_handback(&frames, 1, PARENT, WORKER);
            assert_eq!(command.is_some(), !extra);
            assert!(b.prepared_handback(&frames, 1, PARENT, WORKER).is_none());
            assert_eq!(
                b.pending_confirmations(Some(PARENT)).len(),
                usize::from(extra)
            );
            drop(rx);
        }
    }
}
