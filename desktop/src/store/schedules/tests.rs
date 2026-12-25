use super::*;
use crate::{planner::Plan, store::jobs::Kind};

fn test_receiver(db: &Store) -> crate::store::taints::Receiver {
    let r = crate::store::taints::Receiver::new(
        crate::inference::Provider::Local,
        "http://127.0.0.1:11434/v1",
        "scheduled-test-model",
    );
    db.grant_receiver_category(&r, crate::store::taints::DataCategory::LocalFilesDisclosure)
        .unwrap();
    r
}

impl Store {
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
