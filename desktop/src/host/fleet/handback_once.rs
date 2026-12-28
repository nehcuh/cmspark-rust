//! Optional, one-shot permission issued only by the desktop launch button.
//! Stored on the exact worker's in-memory lease. No request or grant is persisted.
use super::*;
use crate::store::taints::{Receiver, ReceiverGrants};
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(300);

pub(in crate::host) fn can_combine_handback(tool: &str, args: &Value) -> bool {
    // A reviewed dependency excerpt alone never qualifies. The host stamps
    // structured material launches only after resolving the persisted plan.
    let eligible = match (
        args.get("handoff_receiver"),
        args.get("approved_material_handoff"),
    ) {
        (None, None) => true,
        (Some(receiver), Some(version)) => {
            matches!(args["plan_task_id"].as_str(), Some("A" | "B" | "C" | "D"))
                && receiver["label"].is_string()
                && [&receiver["fingerprint"], version].iter().all(|v| {
                    v.as_str()
                        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                })
        }
        _ => false,
    };
    matches!(tool, "spawn_worker" | "board_claim_intent")
        && args["plan_id"].is_string()
        && args["plan_task_id"].is_string()
        && args["approved_brief"].is_string()
        && args["plan_task_attempt"] == 1
        && eligible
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
    material_handoff: Option<String>,
    until: Instant,
}

impl HandbackOnce {
    fn for_launch(
        db: &Store,
        owner: i64,
        args: &Value,
        data: &Value,
        scope: &store::fleet::MaterialScope,
        (receiver, grants): (Receiver, ReceiverGrants),
        grant_epoch: u64,
    ) -> Option<Self> {
        if data["started"] != true
            || args
                .get("handoff_receiver")
                .is_some_and(|stamp| handoff_receiver(&receiver).as_ref().ok() != Some(stamp))
        {
            return None;
        }
        let task = args["plan_task_id"].as_str()?;
        let material_handoff = args["approved_material_handoff"].as_str();
        db.check_first_handback(
            owner,
            data["worker_id"].as_str()?,
            task,
            &receiver,
            material_handoff,
        )
        .ok()?;
        Some(Self {
            plan: args["plan_id"].as_str()?.to_owned(),
            task: task.to_owned(),
            material_handoff: material_handoff.map(str::to_owned),
            run: data["orchestrator_run_id"].as_str()?.to_owned(),
            receiver,
            grant_epoch,
            grants,
            scope: scope.clone(),
            until: Instant::now() + TTL,
        })
    }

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
        if run.worker.is_some()
            || run.overlay
            || run.desktop_web()
            || run.remote_read.is_some()
            || run.remote_browser.is_some()
        {
            return false;
        }
        self.permits_report(
            db,
            run.turn.row,
            run.receiver.as_ref(),
            &run.material_scope,
            worker,
            args,
        )
    }

    fn permits_report(
        &self,
        db: &Store,
        owner: i64,
        receiver: Option<&Receiver>,
        scope: &store::fleet::MaterialScope,
        worker: &str,
        args: &Value,
    ) -> bool {
        if args != &json!({"worker_id":worker})
            || receiver != Some(&self.receiver)
            || db.receiver_grants(&self.receiver).ok().as_ref() != Some(&self.grants)
            || &self.scope != scope
            || !self.scope.still_current(db, owner)
            || db.check_board_open(owner).is_err()
            || db
                .check_first_handback(
                    owner,
                    worker,
                    &self.task,
                    &self.receiver,
                    self.material_handoff.as_deref(),
                )
                .is_err()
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
        if !can_combine_handback(command.tool, &command.args) {
            return;
        }
        let Some(worker) = data["worker_id"].as_str() else {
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
        let Some(destination) = self.handback_context(run, command.peer) else {
            return;
        };
        let Some(once) = HandbackOnce::for_launch(
            db,
            run.turn.row,
            &command.args,
            data,
            &run.material_scope,
            destination,
            self.host
                .receiver_grant_epoch
                .load(std::sync::atomic::Ordering::Acquire),
        ) else {
            return;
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
    use super::super::{prepare_args, preview, validate_model_args};
    use super::{
        HandbackOnce, Instant, Receiver, TTL, browser, can_combine_handback, inference, json,
    };
    use crate::{
        Store,
        store::{fleet::MaterialScope, taints::DataCategory::LocalFilesDisclosure},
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
            material_handoff: None,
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

    struct Coverage {
        db: Store,
        owner: i64,
        scope: MaterialScope,
        receiver: Receiver,
        ids: Vec<String>,
    }

    impl Coverage {
        fn new() -> Self {
            let mut db = Store::memory();
            db.host_create(&json!({"id":PARENT})).unwrap();
            let owner = db.host_id(PARENT, false).unwrap();
            let ids = [
                json!({"kind":"change","revision":"v1","requires":["read"],"text":"变更正文"}),
                json!({"kind":"test","revision":"v1","tested":"v1","passed":["read"],"failed":[],"text":"测试正文"}),
                json!({"kind":"policy","revision":"v1","text":"需人工确认"}),
            ].into_iter().map(|doc| {
                db.host_resources(&json!({"type":"knowledge.import","user_gesture":true,
                    "title":doc["kind"],"content":doc.to_string()})).unwrap()
                    .response["imported"]["id"].as_str().unwrap().to_owned()
            }).collect::<Vec<_>>();
            db.host_update(
                owner,
                &json!({"updates":{"active_knowledge_ids":ids,
                "knowledge_selection_mode":"manual"}}),
            )
            .unwrap();
            db.host_begin(owner, "核对材料", None, None).unwrap();
            let receiver = once().receiver;
            db.grant_receiver_category(&receiver, LocalFilesDisclosure)
                .unwrap();
            let (_, _, scope) = db
                .host_context_with_materials(
                    &db.host_row(owner).unwrap(),
                    &json!({"thread_id":PARENT}),
                )
                .unwrap();
            let review = db.coverage_proposal(owner, &scope, &receiver).unwrap();
            db.create_coverage(owner, &scope, &receiver, &review)
                .unwrap();
            Self {
                db,
                owner,
                scope,
                receiver,
                ids,
            }
        }

        fn launch(&mut self, task: &str) -> (HandbackOnce, String, Vec<String>) {
            let (tool, mut args) = if matches!(task, "B" | "D") {
                ("board_claim_intent", json!({"intent_id":task}))
            } else {
                (
                    "spawn_worker",
                    self.db.claim_selection(self.owner, task).unwrap(),
                )
            };
            assert!(validate_model_args(tool, &args).unwrap());
            prepare_args(
                &self.db,
                self.owner,
                tool,
                &mut args,
                Some(&self.receiver),
                &self.scope,
            )
            .unwrap();
            assert!(can_combine_handback(tool, &args));
            assert!(validate_model_args(tool, &args).is_err());
            let (_, shown) = preview(tool, &args).unwrap().unwrap();
            assert!(shown.contains("接收模型") && shown.contains("demo"));
            let brief = args["approved_brief"].as_str().unwrap();
            if task == "D" {
                assert!(shown.contains("不授权发布") && shown.contains("需人工确认"));
                assert!(!shown.contains("变更正文") && !shown.contains("测试正文"));
            }
            let worker = self
                .db
                .dispatch_worker(self.owner, task, task, brief, brief, Some(&args))
                .unwrap();
            let started =
                json!({"started":true,"worker_id":worker.id,"orchestrator_run_id":worker.run});
            let grant = HandbackOnce::for_launch(
                &self.db,
                self.owner,
                &args,
                &started,
                &self.scope,
                (
                    self.receiver.clone(),
                    self.db.receiver_grants(&self.receiver).unwrap(),
                ),
                0,
            )
            .unwrap();
            let refs = ["A", "B", "C"]
                .into_iter()
                .zip(&self.ids)
                .filter(|(id, _)| task == "D" || task == *id)
                .map(|(_, id)| format!("材料 {id} 版本 v1"))
                .collect::<Vec<_>>();
            let mut report = refs.join("\n");
            if task == "D" {
                report.push_str("\n目标 v1\nread 通过");
            }
            self.db.delta(worker.request.ticket, &report);
            self.db.finish(worker.request.ticket, Ok(())).unwrap();
            (grant, worker.id, refs)
        }

        fn permits(&self, grant: &HandbackOnce, worker: &str) -> bool {
            grant.permits_report(
                &self.db,
                self.owner,
                Some(&self.receiver),
                &self.scope,
                worker,
                &json!({"worker_id":worker}),
            )
        }

        fn review(&mut self, task: &str) {
            let (grant, worker, refs) = self.launch(task);
            assert!(self.permits(&grant, &worker));
            let receipt = self.db.worker_report(self.owner, &worker, 0, 2000).unwrap();
            assert!(!self.permits(&grant, &worker));
            let result = self
                .db
                .review_cooperation(
                    self.owner,
                    &json!({
                        "plan_id":grant.plan,"task_id":task,"conflicts":[],
                        "source_version":receipt["task_result"]["source"]["version"],
                        "criteria":[{"id":"evidence","passed":true,"reason":"引用完整","refs":refs}]
                    }),
                )
                .unwrap();
            assert_eq!(result["accepted"], true);
        }
    }

    #[test]
    fn each_material_step_permits_one_first_page_but_needs_review() {
        let mut case = Coverage::new();
        for task in ["A", "B", "C", "D"] {
            case.review(task);
        }
        let status = case.db.cooperation_status(case.owner).unwrap();
        assert_eq!(status["material_check"]["release_approved"], false);
        case.db.check_board_open(case.owner).unwrap();
    }

    #[test]
    fn changed_original_or_grant_blocks_material_handback() {
        let mut case = Coverage::new();
        let (grant, worker, _) = case.launch("A");
        assert!(case.permits(&grant, &worker));
        let args = json!({"worker_id":worker});
        assert!(!grant.permits_report(
            &case.db,
            case.owner,
            Some(&case.receiver),
            &MaterialScope::default(),
            &worker,
            &args
        ));
        let mut other = case.receiver.clone();
        other.model = "other".into();
        assert!(!grant.permits_report(
            &case.db,
            case.owner,
            Some(&other),
            &case.scope,
            &worker,
            &args
        ));
        case.db
            .revoke_receiver_category(&case.receiver, LocalFilesDisclosure)
            .unwrap();
        assert!(!case.permits(&grant, &worker));
        case.db
            .grant_receiver_category(&case.receiver, LocalFilesDisclosure)
            .unwrap();
        case.db.host_resources(&json!({"type":"knowledge.update","id":case.ids[0],"user_gesture":true,
            "body":json!({"kind":"change","revision":"v1","requires":["read"],"text":"同版更正"}).to_string()})).unwrap();
        assert!(!case.permits(&grant, &worker));
        assert!(
            case.db
                .check_first_handback(
                    case.owner,
                    &worker,
                    "A",
                    &case.receiver,
                    grant.material_handoff.as_deref()
                )
                .is_err()
        );
    }

    #[test]
    fn material_scope_is_host_derived_and_rechecked_on_dispatch() {
        let mut case = Coverage::new();
        let mut args = case.db.claim_selection(case.owner, "A").unwrap();
        let mut forged = args.clone();
        forged["approved_material_handoff"] = json!("a".repeat(64));
        assert!(validate_model_args("spawn_worker", &forged).is_err());
        let prepare = |args: &mut serde_json::Value| {
            prepare_args(
                &case.db,
                case.owner,
                "spawn_worker",
                args,
                Some(&case.receiver),
                &case.scope,
            )
        };
        assert!(prepare(&mut forged).is_err());
        prepare(&mut args).unwrap();
        args["approved_material_handoff"] = forged["approved_material_handoff"].clone();
        let brief = args["approved_brief"].as_str().unwrap();
        assert!(
            case.db
                .dispatch_worker(case.owner, "A", "A", brief, brief, Some(&args))
                .is_err()
        );
        assert!(case.db.workers(Some(case.owner)).unwrap().is_empty());
    }

    #[test]
    fn changed_upstream_report_invalidates_summary_even_with_the_same_quote() {
        let mut case = Coverage::new();
        for task in ["A", "B", "C"] {
            case.review(task);
        }
        let (grant, worker, _) = case.launch("D");
        assert!(case.permits(&grant, &worker));
        case.db
            .exec_sql_for_test(
                "UPDATE lines SET body=body || ' 更正'
            WHERE id=(SELECT MIN(collected) FROM native_workers)",
            )
            .unwrap();
        assert!(!case.permits(&grant, &worker));
    }

    #[test]
    fn explicit_range_or_previous_partial_receipt_never_gets_a_second_first_page() {
        let mut case = Coverage::new();
        let (mut grant, worker, _) = case.launch("A");
        assert!(case.permits(&grant, &worker));
        for args in [
            json!({"worker_id":worker, "report_offset":0}),
            json!({"worker_id":worker, "report_limit":2000}),
        ] {
            assert!(!grant.permits_report(
                &case.db,
                case.owner,
                Some(&case.receiver),
                &case.scope,
                &worker,
                &args
            ));
        }
        grant.until = Instant::now();
        assert!(!case.permits(&grant, &worker));
        grant.until = Instant::now() + TTL;
        assert_eq!(
            case.db.worker_report(case.owner, &worker, 0, 1).unwrap()["partial"],
            true
        );
        assert!(!case.permits(&grant, &worker));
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
