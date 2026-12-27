use super::*;
use crate::{planner::Plan, store::jobs::Kind};

fn test_target() -> crate::store::taints::Receiver {
    crate::store::taints::Receiver::new(
        crate::inference::Provider::Local,
        "http://127.0.0.1:11434/v1",
        "scheduled-test-model",
    )
}

fn test_receiver(db: &Store) -> crate::store::taints::Receiver {
    let r = test_target();
    db.grant_receiver_category(&r, crate::store::taints::DataCategory::LocalFilesDisclosure)
        .unwrap();
    r
}

impl Store {
    pub(crate) fn book(
        &self,
        plan: u64,
        revision: u64,
        batch: &Batch,
        when: Appointment<'_>,
    ) -> Result<Schedule> {
        self.book_in(plan, revision, batch, when, Zone::default(), &test_target())
    }
    fn claim_schedule(&self, row: &Schedule, batch: &Batch, now: i64) -> Result<u64> {
        let receiver = test_receiver(self);
        self.start_dispatch(
            row.plan,
            row.revision,
            &Dispatch {
                batch: batch.clone(),
                scope: self.delivery_scope(row.plan)?,
                start: Start::Scheduled(row.clone(), now),
            },
            &receiver,
        )
        .map(|(job, _)| job.id)
    }
    fn schedule(
        &self,
        plan: u64,
        revision: u64,
        batch: &Batch,
        due: i64,
        now: i64,
    ) -> Result<Schedule> {
        self.book(
            plan,
            revision,
            batch,
            Appointment {
                due,
                now,
                prior: None,
                cadence: Cadence::Once,
                trial: None,
            },
        )
    }
    fn reschedule(&self, prior: &Schedule, batch: &Batch, due: i64, now: i64) -> Result<Schedule> {
        self.book(
            prior.plan,
            prior.revision,
            batch,
            Appointment {
                due,
                now,
                prior: Some(prior),
                cadence: Cadence::Once,
                trial: None,
            },
        )
    }
}

fn plan(db: &Store) -> (u64, Batch) {
    let id = db.start_job(Kind::Plan, None, "").unwrap().id;
    let mut plan = Plan::new("准备会议", r#"{"steps":["整理大纲","拟定问题"]}"#).unwrap();
    plan.record(0, "已核实 · 私人记录").unwrap();
    db.publish_plan(id, &plan).unwrap();
    let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
    assert_eq!(batch, ("准备会议".into(), vec![(1, "拟定问题".into())]));
    (id, batch)
}

#[test]
fn linked_once_requires_trial_and_growing_escaped_material_cannot_strand_a_claim() {
    use crate::store::delivery::Origin;
    let mut db = Store::memory();
    let mut cards = vec![];
    let mut ids = vec![];
    for _ in 0..4 {
        db.select(0).unwrap();
        let r = db.begin("交付材料", false).unwrap();
        db.delta(r.ticket, "确认到货");
        db.finish(r.ticket, Ok(())).unwrap();
        ids.push(db.selected);
        cards.push(
            db.material(Origin::Conversation(db.public_id(db.selected).unwrap()))
                .unwrap(),
        );
    }
    let id = db
        .save_method(
            "到货",
            &format!("汇总{}", "\"".repeat(1590)),
            &cards,
            true,
            &[],
        )
        .unwrap();
    let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
    assert!(db.schedule(id, 0, &batch, 900, 0).is_err());
    let trial = register(
        &db,
        id,
        &batch,
        Start::Trial(db.delivery_batch(id, batch.clone()).unwrap()),
    );
    db.save_dispatch_step(trial, id, 0, 0, "试跑").unwrap();
    db.finish_job(trial, "done", "完成").unwrap();
    let book = |db: &Store, trial| {
        db.book(
            id,
            0,
            &batch,
            Appointment {
                due: 900,
                now: 0,
                prior: None,
                cadence: Cadence::Once,
                trial,
            },
        )
    };
    assert!(book(&db, None).is_err());
    assert!(book(&db, Some(trial + 1)).is_err());
    let row = book(&db, Some(trial)).unwrap();
    let escaped = format!("材料{}", "\"".repeat(345));
    for thread in ids {
        db.select(thread).unwrap();
        for _ in 0..3 {
            let r = db.begin(&escaped, false).unwrap();
            db.delta(r.ticket, &escaped);
            db.finish(r.ticket, Ok(())).unwrap();
        }
    }
    db.validate_delivery_sources(id).unwrap();
    assert!(
        db.claim_schedule(&row, &batch, 900)
            .unwrap_err()
            .contains("材料内容过长")
    );
    assert!(db.schedules().unwrap()[0] == row);
    assert_eq!(db.draft_history(id).unwrap(), trial);
    db.cancel_schedule(&row).unwrap();
    assert!(
        book(&db, Some(trial))
            .err()
            .unwrap()
            .contains("材料内容过长")
    );
}

#[test]
fn failure_to_journal_the_run_rolls_back_both_claim_and_job() {
    let db = Store::memory();
    let (id, batch) = plan(&db);
    let row = series(&db, id, &batch);
    db.db
        .execute_batch(
            "CREATE TEMP TRIGGER reject_dispatch BEFORE INSERT ON native_schedule_runs
         BEGIN SELECT RAISE(ABORT,'simulated journal failure'); END;",
        )
        .unwrap();
    assert!(db.claim_schedule(&row, &batch, row.due).is_err());
    assert!(db.schedules().unwrap()[0] == row);
    assert_eq!(db.draft_history(id).unwrap(), row.last_run);
    db.db.execute_batch("DROP TRIGGER reject_dispatch").unwrap();
    db.claim_schedule(&row, &batch, row.due).unwrap();
}

#[test]
fn exact_ticket_claims_only_once_in_its_window() {
    let db = Store::memory();
    let (id, batch) = plan(&db);
    assert!(db.schedule(id, 0, &batch, 100, 100).is_err());
    assert!(db.schedule(id, 1, &batch, 100, 0).is_err());
    let stale = db.schedule(id, 0, &batch, 100, 0).unwrap();
    assert!(db.schedule(id, 0, &batch, 100, 0).is_err());
    db.cancel_schedule(&stale).unwrap();
    let current = db.schedule(id, 0, &batch, 100, 0).unwrap();
    assert!(current != stale);
    assert!(db.cancel_schedule(&stale).is_err());
    assert!(db.claim_schedule(&stale, &batch, 100).is_err());
    assert!(db.claim_schedule(&current, &batch, 99).is_err());
    assert!(
        db.claim_schedule(&current, &batch, 100 + GRACE + 1)
            .is_err()
    );
    let mut forged = batch.clone();
    forged.0.push('!');
    assert!(db.claim_schedule(&current, &forged, 100).is_err());
    db.claim_schedule(&current, &batch, 100).unwrap();
    assert!(db.claim_schedule(&current, &batch, 101).is_err());
    assert!(db.schedules().unwrap()[0].uncertain());
}

#[test]
fn restart_never_rearms_queued_or_uncertain_work() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let (a, batch) = plan(&db);
    let (b, _) = plan(&db);
    let first = db.schedule(a, 0, &batch, 10, 0).unwrap();
    let second = db.schedule(b, 0, &batch, 11, 0).unwrap();
    let run = db.claim_schedule(&second, &batch, 11).unwrap();
    drop(db);
    let db = Store::open(root.path()).unwrap();
    let rows = db.schedules().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(!rows[0].waiting() && !rows[0].uncertain());
    assert!(rows[1].uncertain());
    for row in [&first, &second, &rows[0], &rows[1]] {
        assert!(db.claim_schedule(row, &batch, 12).is_err());
    }
    assert_eq!(db.job(run).unwrap().state, "interrupted");
    let manual = db.start_job(Kind::Draft, Some(b), "").unwrap();
    db.finish_job(manual.id, "stopped", "已停止").unwrap();
    assert_eq!(db.schedules().unwrap()[1].last_run, run);
    assert_eq!(
        db.schedule_details().unwrap()[&b].latest,
        Some((run, "清单草稿"))
    );
    assert!(db.reschedule(&rows[1], &batch, 999, 15).is_err());
    assert!(db.reschedule(&rows[0], &batch, 15, 15).is_err());
    let replacement = db.reschedule(&rows[0], &batch, 999, 15).unwrap();
    assert!(replacement.waiting());
    assert!(db.reschedule(&rows[0], &batch, 1000, 15).is_err());
    assert!(db.cancel_schedule(&first).is_err());
    assert!(db.claim_schedule(&first, &batch, 15).is_err());
    let run = db.claim_schedule(&replacement, &batch, 999).unwrap();
    db.finish_job(run, "stopped", "已停止").unwrap();
    assert!(db.reschedule(&replacement, &batch, 2000, 1000).is_err());
    db.delete_plan(a, 0).unwrap();
    assert_eq!(db.schedules().unwrap().len(), 1);
    db.delete_plan(b, 0).unwrap();
    assert!(db.schedules().unwrap().is_empty());
}

#[test]
fn plan_edit_or_intervening_manual_attempt_invalidates_approval() {
    let db = Store::memory();
    let (id, batch) = plan(&db);
    let row = db.schedule(id, 0, &batch, 10, 0).unwrap();
    let run = db.start_job(Kind::Draft, Some(id), "").unwrap();
    assert!(db.claim_schedule(&row, &batch, 11).is_err());
    db.finish_job(run.id, "stopped", "用户已停止").unwrap();
    assert!(db.claim_schedule(&row, &batch, 11).is_err());
    assert!(db.reschedule(&row, &batch, 20, 11).is_err());
    assert!(db.schedules().unwrap()[0] != row);
    db.cancel_schedule(&row).unwrap();
    let row = db.schedule(id, 0, &batch, 10, 0).unwrap();
    let mut saved = db.plan(Some(id)).unwrap().unwrap();
    saved.plan.record(1, "已人工核对").unwrap();
    db.update_plan(id, 0, &saved.plan).unwrap();
    assert!(db.claim_schedule(&row, &batch, 11).is_err());
    assert!(!db.schedules().unwrap()[0].waiting());
    assert!(db.plan(Some(id)).unwrap().unwrap().draft_batch().is_err());
}

fn register(db: &Store, id: u64, batch: &Batch, start: Start) -> u64 {
    let receiver = test_receiver(db);
    let dispatch = Dispatch {
        batch: batch.clone(),
        scope: db.delivery_scope(id).unwrap(),
        start,
    };
    db.start_dispatch(id, 0, &dispatch, &receiver).unwrap().0.id
}

fn finish(db: &Store, id: u64, run: u64) {
    assert!(
        db.save_dispatch_step(run, id, 0, 0, "已核对步骤不能覆盖")
            .is_err()
    );
    db.save_dispatch_step(run, id, 0, 1, "周报").unwrap();
    assert!(db.save_dispatch_step(run, id, 0, 1, "重复").is_err());
    db.finish_job(run, "done", "ok").unwrap();
}

fn due(text: &str) -> i64 {
    resolve(chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()).unwrap()
}

#[test]
fn fixed_offset_moves_by_the_chosen_civil_week_and_keeps_the_zone() {
    let db = Store::memory();
    let (id, batch) = plan(&db);
    let receiver = test_receiver(&db);
    let trial = register(&db, id, &batch, Start::Trial(batch.clone()));
    finish(&db, id, trial);
    let zone = Zone::fixed(345).unwrap();
    let local =
        chrono::NaiveDateTime::parse_from_str("2030-05-03 00:15", "%Y-%m-%d %H:%M").unwrap();
    let first = zone.resolve(local).unwrap();
    assert_eq!(zone.civil(first).unwrap(), local);
    assert!(Zone::fixed(1).is_none() && Zone::fixed(841).is_none());
    let row = db
        .book_in(
            id,
            0,
            &batch,
            Appointment {
                due: first,
                now: first - 1,
                prior: None,
                cadence: Cadence::Weekdays,
                trial: Some(trial),
            },
            zone,
            &receiver,
        )
        .unwrap();
    assert_eq!(row.zone.label(), "UTC+05:45");
    assert!(row.clock_matches() && db.schedules().unwrap().contains(&row));
    let run = register(&db, id, &batch, Start::Scheduled(row.clone(), first));
    finish(&db, id, run);
    let next = db.advance(&row, run, &batch).unwrap().unwrap();
    assert_eq!(next.due, first + 3 * 86400);
    assert_eq!(next.zone, zone);
    assert!(next.clock_matches() && db.schedules().unwrap().contains(&next));
}

#[test]
fn previous_trial_rechecks_rolling_excerpt_receiver_and_missing_legacy_metadata() {
    let mut db = Store::memory();
    let r = db.begin("预约草稿", false).unwrap();
    db.delta(r.ticket, "第一条");
    db.finish(r.ticket, Ok(())).unwrap();
    let card = db
        .material(crate::store::delivery::Origin::Conversation(
            db.public_id(db.selected).unwrap(),
        ))
        .unwrap();
    let id = db
        .save_method("出行提示", "只核对原文", &[card], true, &[])
        .unwrap();
    let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
    let payload = db.delivery_batch(id, batch.clone()).unwrap();
    let run = register(&db, id, &batch, Start::Trial(payload.clone()));
    db.save_dispatch_step(run, id, 0, 0, "已保存").unwrap();
    db.finish_job(run, "done", "完成").unwrap();
    let mut receiver = test_receiver(&db);
    db.verify_trial_inputs(id, run, &receiver, &payload)
        .unwrap();
    receiver.model.push_str("-other");
    assert!(
        db.verify_trial_inputs(id, run, &receiver, &payload)
            .unwrap_err()
            .contains("模型")
    );
    let receiver = test_receiver(&db);
    let r = db.begin("新增材料", false).unwrap();
    db.delta(r.ticket, "第二条");
    db.finish(r.ticket, Ok(())).unwrap();
    let changed = db.delivery_batch(id, batch.clone()).unwrap();
    assert_ne!(changed, payload);
    // Even a stale client retaining the same excerpt cannot reuse an old seal.
    assert!(
        db.verify_trial_inputs(id, run, &receiver, &payload)
            .is_err()
    );
    assert!(
        db.verify_trial_inputs(id, run, &receiver, &changed)
            .unwrap_err()
            .contains("材料版本")
    );
    assert!(
        db.book_in(
            id,
            0,
            &batch,
            Appointment {
                due: 900,
                now: 0,
                prior: None,
                cadence: Cadence::Daily,
                trial: Some(run)
            },
            Zone::default(),
            &receiver
        )
        .is_err()
    );
    assert!(db.schedules().unwrap().is_empty());
    db.db
        .execute("DELETE FROM native_trial_inputs WHERE job=?", [run])
        .unwrap();
    assert!(
        db.verify_trial_inputs(id, run, &receiver, &payload)
            .unwrap_err()
            .contains("旧记录")
    );
}

fn series(db: &Store, id: u64, batch: &Batch) -> Schedule {
    let first = due("2030-05-03 16:00");
    let book = |trial| {
        db.book(
            id,
            0,
            batch,
            Appointment {
                due: first,
                now: first - 1,
                prior: None,
                cadence: Cadence::Weekdays,
                trial,
            },
        )
    };
    assert!(book(None).is_err());
    let run = register(db, id, batch, Start::Trial(batch.clone()));
    assert!(book(Some(run)).is_err());
    finish(db, id, run);
    assert!(db.schedule_receipt(run).unwrap().unwrap().trial);
    book(Some(run)).unwrap()
}

#[test]
fn delete_linked_assistant_preserves_other_same_named_assistant_and_shared_source() {
    use crate::store::delivery::Origin;
    let root = crate::store::private_test_dir();
    let mut db = Store::open(root.path()).unwrap();
    let chat = db.begin("验收周报原文", false).unwrap();
    db.delta(chat.ticket, "周三交付");
    db.finish(chat.ticket, Ok(())).unwrap();
    let source = db
        .material(Origin::Conversation(db.public_id(db.selected).unwrap()))
        .unwrap();
    let create = || {
        let id = db
            .save_method(
                "周报",
                "核对交期",
                std::slice::from_ref(&source),
                false,
                &[],
            )
            .unwrap();
        let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
        let start = Start::Trial(db.delivery_batch(id, batch.clone()).unwrap());
        let run = register(&db, id, &batch, start);
        db.save_dispatch_step(run, id, 0, 0, "周三交付").unwrap();
        db.finish_job(run, "done", "已交付").unwrap();
        db.book(
            id,
            0,
            &batch,
            Appointment {
                due: due("2030-05-03 16:00"),
                now: 0,
                prior: None,
                cadence: Cadence::Weekly,
                trial: Some(run),
            },
        )
        .unwrap();
        // Unlike the receipt tables, job_taints has no ON DELETE CASCADE.
        db.db
            .execute(
                "INSERT INTO job_taints(job,mask) VALUES(?1,1),(?2,1)",
                params![id, run],
            )
            .unwrap();
        (id, run)
    };
    let (id, run) = create();
    let (other, other_run) = create();
    let review = db.plan_deletion(id, 0).unwrap();
    assert_eq!((review.sources, review.drafts, review.outputs), (1, 0, 1));
    db.delete_reviewed_plan(&review).unwrap();
    drop(db);

    let db = Store::open(root.path()).unwrap();
    assert_eq!(db.methods().unwrap(), vec![(other, "周报".to_owned())]);
    let method = db.delivery_method(other).unwrap().unwrap();
    assert_eq!(db.resolve_method(&method).unwrap(), vec![source]);
    let rows = db.schedules().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].plan, rows[0].last_run), (other, other_run));
    assert!(db.job(id).is_err() && db.job(run).is_err());
    assert!(db.schedule_receipt(run).unwrap().is_none());
    assert!(db.schedule_receipt(other_run).unwrap().is_some());
    let classified = |job: u64| {
        db.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM job_taints WHERE job=?)",
                [job],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
    };
    assert!(!classified(id) && !classified(run));
    assert!(classified(other) && classified(other_run));
}

#[test]
fn cleanup_direct_draft_keeps_the_reviewed_checklist_text_on_disk() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let (id, _) = plan(&db);
    let run = db.start_job(Kind::Draft, Some(id), "").unwrap();
    db.save_step(run.id, id, 0, 1, "还在核对的清单草稿")
        .unwrap();
    db.finish_job(run.id, "done", "已运行").unwrap();
    let review = db.history_cleanup(id, None).unwrap();
    assert_eq!((review.outputs, review.saved_drafts), (0, 1));
    db.clear_history(&review).unwrap();
    drop(db);
    let db = Store::open(root.path()).unwrap();
    let saved = db.plan(Some(id)).unwrap().unwrap();
    assert_eq!(saved.drafts[&1], "还在核对的清单草稿");
    assert_eq!(
        saved.plan.steps()[0].1.as_deref(),
        Some("已核实 · 私人记录")
    );
    assert!(db.job(run.id).is_err());
    assert!(db.job(id).is_ok());
    assert!(!db.has_draft_history(id).unwrap());
}

#[test]
fn cleanup_latest_trial_never_promotes_an_older_one_after_upgrade_or_restart() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let (id, batch) = plan(&db);
    let trial = |db: &Store| {
        let run = register(db, id, &batch, Start::Trial(batch.clone()));
        finish(db, id, run);
        run
    };
    let first = trial(&db);
    let last = trial(&db);
    // Simulate an existing profile with completed trials but no durable head yet.
    db.db
        .execute("DELETE FROM native_draft_heads WHERE plan=?", [id])
        .unwrap();
    drop(db);
    let db = Store::open(root.path()).unwrap();
    let reviewed = db.history_cleanup(id, Some(last)).unwrap();
    assert!(db.current_trial(id, last));
    db.clear_history(&reviewed).unwrap();
    assert!(!db.current_trial(id, last));
    assert!(!db.current_trial(id, first));
    assert!(db.clear_history(&reviewed).is_err());
    assert!(db.schedule_receipt(first).unwrap().is_some());
    assert!(db.schedule_receipt(last).unwrap().is_none());
    drop(db);
    let db = Store::open(root.path()).unwrap();
    let book = |run| {
        db.book(
            id,
            0,
            &batch,
            Appointment {
                due: due("2030-05-03 16:00"),
                now: 0,
                prior: None,
                cadence: Cadence::Daily,
                trial: Some(run),
            },
        )
    };
    assert!(book(first).is_err());
    assert!(book(last).is_err());
    assert!(!db.current_trial(id, first));
    let new = trial(&db);
    let current = book(new).unwrap();
    db.clear_history(&db.history_cleanup(id, Some(first)).unwrap())
        .unwrap();
    assert!(db.schedules().unwrap().contains(&current));
    assert!(db.claim_schedule(&current, &batch, current.due).is_ok());
}

#[test]
fn cleanup_preserves_series_and_evidence_and_never_reissues_consumed_dates() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let (id, batch) = plan(&db);
    let row = series(&db, id, &batch);
    let trial = row.last_run;
    let run = db.claim_schedule(&row, &batch, row.due).unwrap();
    assert!(db.history_cleanup(id, None).is_err());
    finish(&db, id, run);
    let next = db.advance(&row, run, &batch).unwrap().unwrap();
    let reviewed = db.history_cleanup(id, Some(trial)).unwrap();
    assert!(reviewed.pause);
    db.clear_history(&reviewed).unwrap();
    assert!(db.claim_schedule(&next, &batch, next.due).is_err());
    assert!(db.schedule_receipt(run).unwrap().is_some());
    db.clear_history(&db.history_cleanup(id, None).unwrap())
        .unwrap();
    drop(db);
    let db = Store::open(root.path()).unwrap();
    let current = db.schedules().unwrap().remove(0);
    assert!(!current.waiting());
    assert_eq!(
        (current.due, current.remaining, current.cadence),
        (next.due, next.remaining, next.cadence)
    );
    let saved = db.plan(Some(id)).unwrap().unwrap();
    assert_eq!(
        saved.plan.steps()[0].1.as_deref(),
        Some("已核实 · 私人记录")
    );
    assert_eq!(saved.revision, 0);
    assert!(db.schedule_receipt(run).unwrap().is_none());
    assert!(db.job(run).is_err());
    db.cancel_schedule(&current).unwrap();
    // Even a newly approved dispatch cannot consume the same occurrence twice.
    if let Ok(duplicate) = db.schedule(id, 0, &batch, row.due, 0) {
        assert!(db.claim_schedule(&duplicate, &batch, row.due).is_err());
    }
}

#[test]
fn cleanup_rechecks_exact_jobs_and_rolls_back_without_disturbing_independent_bookings() {
    let db = Store::memory();
    let (id, batch) = plan(&db);
    let old = db.start_job(Kind::Draft, Some(id), "").unwrap();
    db.finish_job(old.id, "stopped", "中止").unwrap();
    let before = db.history_cleanup(id, None).unwrap();
    let recent = db.start_job(Kind::Draft, Some(id), "").unwrap();
    db.finish_job(recent.id, "done", "完成").unwrap();
    assert!(db.clear_history(&before).is_err());
    let booking = db.schedule(id, 0, &batch, 500, 0).unwrap();
    let reviewed = db.history_cleanup(id, None).unwrap();
    db.db
        .execute_batch(
            "CREATE TEMP TRIGGER abort_history_delete BEFORE DELETE ON native_jobs
        WHEN OLD.kind='Draft' BEGIN SELECT RAISE(ABORT,'no'); END;",
        )
        .unwrap();
    assert!(db.clear_history(&reviewed).is_err());
    assert!(db.job(old.id).is_ok() && db.job(recent.id).is_ok());
    db.db
        .execute_batch("DROP TRIGGER abort_history_delete")
        .unwrap();
    db.clear_history(&reviewed).unwrap();
    assert!(db.schedules().unwrap().contains(&booking));
    assert!(db.claim_schedule(&booking, &batch, 500).is_ok());
}

#[test]
fn civil_weekdays_advance_only_on_full_receipt_then_rotate_ticket_and_stop_at_budget() {
    let db = Store::memory();
    let (id, batch) = plan(&db);
    let friday = due("2030-05-03 16:00");
    let saturday = due("2030-05-04 16:00");
    assert!(Cadence::Weekdays.start(saturday).is_err());
    assert_eq!(
        Cadence::Weekdays.next(friday).unwrap(),
        due("2030-05-06 16:00")
    );
    assert_eq!(Cadence::Daily.next(friday).unwrap(), saturday);
    assert_eq!(
        Cadence::Weekly.next(friday).unwrap(),
        due("2030-05-10 16:00")
    );
    assert!(Cadence::Once.next(friday).is_err());
    let mut row = series(&db, id, &batch);
    let mut drift = row.clone();
    drift.local_due = Some(friday + 100);
    assert!(!drift.clock_matches());
    assert!(db.claim_schedule(&drift, &batch, friday).is_err());
    let trial = row.last_run;
    for count in 0..MAX_CYCLES {
        assert_eq!(row.remaining, MAX_CYCLES - count);
        let run = db.claim_schedule(&row, &batch, row.due).unwrap();
        assert!(db.claim_schedule(&row, &batch, row.due).is_err());
        assert!(db.advance(&row, run, &batch).is_err());
        finish(&db, id, run);
        let next = db.advance(&row, run, &batch).unwrap();
        assert!(db.advance(&row, run, &batch).is_err());
        assert!(db.cancel_schedule(&row).is_err());
        let receipt = db.schedule_receipt(run).unwrap().unwrap();
        assert!(!receipt.trial);
        assert_eq!(receipt.drafts, vec![(1, "周报".into())]);
        assert!(db.plan(Some(id)).unwrap().unwrap().drafts.is_empty());
        if let Some(next) = next {
            assert_ne!(next.token, row.token);
            assert!(next.due > row.due);
            assert_eq!(next.last_run, run);
            assert!(db.schedules().unwrap()[0] == next);
            row = next;
        } else {
            assert_eq!(count + 1, MAX_CYCLES);
        }
    }
    assert!(db.schedules().unwrap().is_empty());
    assert!(db.schedule_receipt(trial).unwrap().is_some());
    db.delete_plan(id, 0).unwrap();
    assert!(db.schedule_receipt(trial).unwrap().is_none());
}

#[test]
fn interrupted_repeat_never_advances_and_cancellation_blocks_late_steps() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let (id, batch) = plan(&db);
    let row = series(&db, id, &batch);
    let run = db.claim_schedule(&row, &batch, row.due).unwrap();
    db.cancel_schedule(&row).unwrap();
    assert!(db.save_dispatch_step(run, id, 0, 1, "停止后返回").is_err());
    db.finish_job(run, "stopped", "已停止").unwrap();
    assert!(db.advance(&row, run, &batch).is_err());

    let (a, batch) = plan(&db);
    let row = series(&db, a, &batch);
    let run = db.claim_schedule(&row, &batch, row.due).unwrap();
    finish(&db, a, run);
    drop(db); // crash between worker receipt and series advance
    let db = Store::open(root.path()).unwrap();
    let visible = &db.schedules().unwrap()[0];
    assert!(visible.uncertain());
    assert_eq!(visible.cadence, Cadence::Weekdays);
    assert!(db.advance(&row, run, &batch).is_err());
    assert!(db.claim_schedule(&row, &batch, row.due).is_err());
    assert!(db.schedule_receipt(run).unwrap().unwrap().job.saved());
}

#[test]
fn stopped_trial_with_saved_steps_survives_quit_until_reviewed() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let id = db.start_job(Kind::Plan, None, "").unwrap().id;
    db.publish_plan(
        id,
        &Plan::new("核对进度", r#"{"steps":["范围","结论"]}"#).unwrap(),
    )
    .unwrap();
    let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
    let partial = register(&db, id, &batch, Start::Trial(batch.clone()));
    db.save_dispatch_step(partial, id, 0, 0, "退出前已保存")
        .unwrap();
    db.finish_job(partial, "stopped", "已停止").unwrap();
    let empty = register(&db, id, &batch, Start::Trial(batch.clone()));
    db.finish_job(empty, "stopped", "取消").unwrap();
    drop(db);

    let db = Store::open(root.path()).unwrap();
    let pending = db.pending_deliveries().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, partial);
    assert_eq!(pending[0].state, "stopped");
    assert!(db.acknowledge_delivery(&db.job(empty).unwrap()).is_err());
    db.acknowledge_delivery(&pending[0]).unwrap();
    drop(db);

    let db = Store::open(root.path()).unwrap();
    assert!(db.pending_deliveries().unwrap().is_empty());
    let receipt = db.schedule_receipt(partial).unwrap().unwrap();
    assert_eq!(receipt.expected, 2);
    assert_eq!(receipt.drafts, vec![(0, "退出前已保存".to_owned())]);
}

#[test]
fn crash_keeps_linked_trial_for_review_without_adoption_or_replay() {
    use crate::store::delivery::Origin;

    let mut db = Store::memory();
    let chat = db.begin("交付材料", false).unwrap();
    db.delta(chat.ticket, "计划明天验收");
    db.finish(chat.ticket, Ok(())).unwrap();
    let source = Origin::Conversation(db.public_id(db.selected).unwrap());
    let material = db.material(source.clone()).unwrap();
    let id = db
        .save_method(
            "验收",
            "核对时间",
            std::slice::from_ref(&material),
            false,
            &[],
        )
        .unwrap();
    let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
    let trial = register(
        &db,
        id,
        &batch,
        Start::Trial(db.delivery_batch(id, batch.clone()).unwrap()),
    );
    // Last step committed, but the successful worker receipt has not arrived.
    db.save_dispatch_step(trial, id, 0, 0, "明天验收").unwrap();
    let root = crate::store::private_test_dir();
    db.vacuum_snapshot_for_crash_test(&root.path().join("conversations.sqlite3"))
        .unwrap();
    for _ in 0..2 {
        let reopened = Store::open(root.path()).unwrap();
        let pending = reopened.pending_deliveries().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, trial);
        assert_eq!(pending[0].state, "interrupted");
        let receipt = reopened.schedule_receipt(trial).unwrap().unwrap();
        assert_eq!(receipt.drafts, vec![(0, "明天验收".to_owned())]);
        assert!(!reopened.current_trial(id, trial));
        assert!(reopened.confirmed_run(trial, id, 0, None, &batch).is_err());
        assert!(!reopened.finish_job(trial, "done", "迟到回执").unwrap());
        assert!(reopened.schedules().unwrap().is_empty());
        assert_eq!(reopened.material(source.clone()).unwrap(), material);
    }
    let reopened = Store::open(root.path()).unwrap();
    reopened
        .acknowledge_delivery(&reopened.job(trial).unwrap())
        .unwrap();
    drop(reopened);
    let reopened = Store::open(root.path()).unwrap();
    assert!(reopened.pending_deliveries().unwrap().is_empty());
    assert_eq!(reopened.draft_history(id).unwrap(), trial);
}

#[test]
fn recovery_shows_the_partial_delivery_not_the_prior_trial() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let id = db.start_job(Kind::Plan, None, "").unwrap().id;
    db.publish_plan(
        id,
        &Plan::new("核对进度", r#"{"steps":["范围","结论"]}"#).unwrap(),
    )
    .unwrap();
    let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
    let trial = register(&db, id, &batch, Start::Trial(batch.clone()));
    db.save_dispatch_step(trial, id, 0, 0, "第一次试跑")
        .unwrap();
    db.save_dispatch_step(trial, id, 0, 1, "仅试跑").unwrap();
    db.finish_job(trial, "done", "ok").unwrap();
    let due = due("2030-05-03 16:00");
    let row = db
        .book(
            id,
            0,
            &batch,
            Appointment {
                due,
                now: due - 30,
                prior: None,
                cadence: Cadence::Weekly,
                trial: Some(trial),
            },
        )
        .unwrap();
    assert_eq!(
        db.schedule_details().unwrap()[&id].latest,
        Some((trial, "试跑"))
    );
    let run = db.claim_schedule(&row, &batch, due).unwrap();
    db.save_dispatch_step(run, id, 0, 0, "仅本次交付第一步")
        .unwrap();
    drop(db);
    let db = Store::open(root.path()).unwrap();
    let info = db.schedule_details().unwrap();
    assert_eq!(info[&id].name, "核对进度");
    assert_eq!(info[&id].latest, Some((run, "定时交付")));
    let receipt = db.schedule_receipt(run).unwrap().unwrap();
    assert_eq!(receipt.expected, 2);
    assert_eq!(receipt.drafts, vec![(0, "仅本次交付第一步".to_owned())]);
    assert!(db.schedules().unwrap()[0].uncertain());
    assert!(db.claim_schedule(&row, &batch, due).is_err());
}

#[cfg(unix)]
#[test]
fn local_calendar_keeps_wall_clock_but_refuses_dst_gaps_and_folds() {
    // Never mutate the parent process timezone while other tests are running.
    const CHILD: &str = "CMSPARK_TEST_SCHEDULE_DST";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .env(CHILD, "true")
            .env("TZ", "America/New_York")
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--color=never",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed;"),
            "{stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let spring = due("2024-03-09 09:00");
    let fall = due("2024-11-02 09:00");
    assert_eq!(Cadence::Daily.next(spring).unwrap() - spring, 23 * 3600);
    assert_eq!(Cadence::Daily.next(fall).unwrap() - fall, 25 * 3600);
    assert!(Cadence::Daily.next(due("2024-03-09 02:30")).is_err());
    assert!(Cadence::Daily.next(due("2024-11-02 01:30")).is_err());
}

#[test]
fn repeated_output_never_qualifies_as_new_progress_or_a_successful_trial() {
    let db = Store::memory();
    let id = db.start_job(Kind::Plan, None, "").unwrap().id;
    let p = Plan::new("本周进展", r#"{"steps":["关键变化","相关方"]}"#).unwrap();
    db.publish_plan(id, &p).unwrap();
    let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
    let run = register(&db, id, &batch, Start::Trial(batch.clone()));
    db.save_dispatch_step(run, id, 0, 0, "尚未取得新材料")
        .unwrap();
    assert!(
        db.save_dispatch_step(run, id, 0, 1, "  尚未取得新材料\n")
            .is_err()
    );
    db.finish_job(run, "done", "模拟错误的完成声明").unwrap();
    assert!(
        db.book(
            id,
            0,
            &batch,
            Appointment {
                due: due("2030-05-03 16:00"),
                now: 0,
                prior: None,
                cadence: Cadence::Daily,
                trial: Some(run),
            }
        )
        .is_err()
    );
}
