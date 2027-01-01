//! Clear generated history separately from the checklist, its evidence and
//! its appointment. A regular one-off's checklist drafts belong to the plan.
use super::{CHANGED, Store, db_error, params};
use crate::{Result, store::plans::PlanImpact};

#[derive(PartialEq, Eq)]
pub(crate) struct Cleanup {
    pub plan: PlanImpact,
    pub only: Option<u64>,
    pub outputs: usize,
    pub saved_drafts: usize,
    pub pause: bool,
    generation: u64,
}

impl Cleanup {
    pub fn includes(&self, run: u64) -> bool {
        self.only.is_none_or(|id| id == run) && self.plan.runs.binary_search(&run).is_ok()
    }

    pub fn count(&self) -> usize {
        if self.only.is_some() {
            1
        } else {
            self.plan.run_count()
        }
    }
}

impl Store {
    /// An older receipt may still be readable without being adoptable.
    pub(crate) fn current_trial(&self, plan: u64, run: u64) -> bool {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM native_draft_heads h
             JOIN native_schedule_runs r ON r.job=h.latest AND r.plan=h.plan
             JOIN native_plans p ON p.job=r.plan AND p.rev=r.revision
             JOIN native_jobs j ON j.id=r.job AND j.state='done'
             WHERE h.plan=? AND h.latest=? AND r.due IS NULL)",
                params![plan, run],
                |row| row.get(0),
            )
            .unwrap_or(false)
    }

    pub(crate) fn has_draft_history(&self, id: u64) -> Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM native_jobs WHERE kind='Draft' AND parent=?)",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)
    }

    pub(crate) fn history_cleanup(&self, id: u64, only: Option<u64>) -> Result<Cleanup> {
        let saved = self.plan(Some(id))?.ok_or(CHANGED)?;
        let plan = self.plan_impact(&saved)?;
        if plan.runs.is_empty() || only.is_some_and(|run| plan.runs.binary_search(&run).is_err()) {
            return Err("没有找到要清理的记录，请刷新后再试。".into());
        }
        if plan.schedule.as_ref().is_some_and(|row| row.uncertain()) {
            return Err("预约可能已开始，请先核对任务结果并处理这次预约。".into());
        }
        let outputs = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM native_schedule_outputs o
             JOIN native_jobs j ON j.id=o.job WHERE j.parent=?1 AND j.kind='Draft'
             AND (?2 IS NULL OR j.id=?2)",
                params![id, only],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        let mut review = Cleanup {
            plan,
            only,
            outputs,
            saved_drafts: saved.drafts.len(),
            pause: false,
            generation: self.draft_head(id)?.1,
        };
        // Repeats depend on both the adopted trial and the latest successful
        // receipt. Clearing an unrelated old run must not stop a live grant.
        review.pause = review.plan.schedule.as_ref().is_some_and(|row| {
            row.adopted.is_some_and(|run| review.includes(run))
                || ((row.repeats() || review.plan.sources > 0) && review.includes(row.last_run))
        });
        Ok(review)
    }

    pub(crate) fn clear_history(&self, reviewed: &Cleanup) -> Result<()> {
        let (id, only) = (reviewed.plan.id, reviewed.only);
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        if &self.history_cleanup(id, only)? != reviewed {
            return Err("预约、清单或运行记录已变化，未清理。请重新核对。".into());
        }
        if reviewed.pause {
            let token = uuid::Uuid::new_v4().to_string();
            if tx
                .execute(
                    "UPDATE native_schedules SET state='review',token=?
                WHERE plan=? AND state IN ('waiting','review')",
                    params![token, id],
                )
                .map_err(db_error)?
                != 1
            {
                return Err(CHANGED.into());
            }
            tx.execute(
                "UPDATE native_draft_heads SET adopted=NULL,generation=generation+1 WHERE plan=?",
                [id],
            )
            .map_err(db_error)?;
        }
        // Deleting jobs cascades through the receipts. Retain only the
        // once-per-occurrence constraint for the dates that would disappear.
        tx.execute(
            "INSERT INTO native_cleared_occurrences(plan,due)
             SELECT plan,due FROM native_schedule_runs
             WHERE plan=?1 AND due IS NOT NULL AND (?2 IS NULL OR job=?2)",
            params![id, only],
        )
        .map_err(db_error)?;
        tx.execute(
            "DELETE FROM job_taints WHERE job IN (
                SELECT id FROM native_jobs WHERE kind='Draft' AND parent=?1 AND (?2 IS NULL OR id=?2))",
            params![id,only]
        ).map_err(db_error)?;
        let removed = tx
            .execute(
                "DELETE FROM native_jobs WHERE kind='Draft' AND parent=?1
                 AND state<>'running' AND (?2 IS NULL OR id=?2)",
                params![id, only],
            )
            .map_err(db_error)?;
        if removed != reviewed.count() {
            return Err(CHANGED.into());
        }
        tx.commit().map_err(db_error)
    }
}
