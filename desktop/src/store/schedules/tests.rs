use super::*;
use crate::{planner::Plan, store::jobs::Kind};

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
    db.claim_schedule(&second, &batch, 11).unwrap();
    let run = db.start_job(Kind::Draft, Some(b), "").unwrap();
    drop(db);
    let db = Store::open(root.path()).unwrap();
    let rows = db.schedules().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(!rows[0].waiting() && !rows[0].uncertain());
    assert!(rows[1].uncertain());
    for row in [&first, &second, &rows[0], &rows[1]] {
        assert!(db.claim_schedule(row, &batch, 12).is_err());
    }
    assert_eq!(db.job(run.id).unwrap().state, "interrupted");
    assert!(db.reschedule(&rows[1], &batch, 999, 15).is_err());
    assert!(db.reschedule(&rows[0], &batch, 15, 15).is_err());
    let replacement = db.reschedule(&rows[0], &batch, 999, 15).unwrap();
    assert!(replacement.waiting());
    assert!(db.reschedule(&rows[0], &batch, 1000, 15).is_err());
    assert!(db.cancel_schedule(&first).is_err());
    assert!(db.claim_schedule(&first, &batch, 15).is_err());
    db.claim_schedule(&replacement, &batch, 999).unwrap();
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
