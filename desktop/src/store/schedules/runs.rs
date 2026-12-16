//! A recurring text run checkpoints each step on its own job. No step
//! overwrites the template or becomes a checkmark in the original plan.
use super::{Batch, CHANGED, Schedule};
use crate::{
    Result, Store,
    store::{db_error, jobs::Job},
};
use rusqlite::{OptionalExtension, params};

pub(crate) enum Start {
    Trial(Batch),
    Scheduled(Schedule),
}

pub(crate) struct Dispatch {
    pub batch: Batch,
    pub scope: Option<String>,
    pub start: Start,
}

impl Dispatch {
    /// Preserve ordinary once-only checklist behaviour. Trials, linked
    /// assistants and repeated jobs keep independent outputs instead.
    pub(crate) fn separate(&self) -> bool {
        match &self.start {
            Start::Trial(_) => true,
            Start::Scheduled(row) => row.repeats() || self.scope.is_some(),
        }
    }
}

pub(crate) struct Receipt {
    pub job: Job,
    pub trial: bool,
    pub drafts: Vec<(usize, String)>,
}

impl Store {
    pub(crate) fn resolve_dispatch(
        &self,
        id: u64,
        approved: &Dispatch,
        batch: Batch,
    ) -> Result<Batch> {
        if batch != approved.batch || approved.scope != self.delivery_scope(id)? {
            return Err(CHANGED.into());
        }
        let resolved = self.delivery_batch(id, batch)?;
        if resolved.1 != approved.batch.1
            || resolved.0.trim().is_empty()
            || matches!(&approved.start, Start::Trial(frozen) if frozen != &resolved)
        {
            return Err(CHANGED.into());
        }
        Ok(resolved)
    }

    /// A closed or already-used occurrence cannot be re-opened after a crash.
    pub(crate) fn register_dispatch(
        &self,
        run: u64,
        plan: u64,
        revision: u64,
        dispatch: &Dispatch,
    ) -> Result<()> {
        let due = match &dispatch.start {
            Start::Trial(_) => None,
            Start::Scheduled(row) => {
                let claimed = self
                    .db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM native_schedules
                      WHERE plan=? AND revision=? AND token=? AND due=? AND state='starting')",
                        params![plan, revision, row.token, row.due],
                        |r| r.get::<_, bool>(0),
                    )
                    .map_err(db_error)?;
                if (row.plan, row.revision) != (plan, revision) || !claimed {
                    return Err(CHANGED.into());
                }
                if !dispatch.separate() {
                    return Ok(());
                }
                Some(row.due)
            }
        };
        let n = self
            .db
            .execute(
                "INSERT INTO native_schedule_runs(job,plan,revision,due,expected)
            SELECT id,parent,?1,?2,?3 FROM native_jobs
            WHERE id=?4 AND parent=?5 AND state='running' AND kind='Draft'
            ON CONFLICT DO NOTHING",
                params![revision, due, dispatch.batch.1.len(), run, plan],
            )
            .map_err(db_error)?;
        if n != 1 {
            return Err("这次运行已经领取，请核对记录。".into());
        }
        Ok(())
    }

    pub(crate) fn save_dispatch_step(
        &self,
        run: u64,
        id: u64,
        rev: u64,
        index: usize,
        text: &str,
    ) -> Result<()> {
        self.validate_delivery_sources(id)?;
        let saved = self.plan(Some(id))?.ok_or(CHANGED)?;
        if saved.revision != rev
            || !saved.draft_batch()?.1.iter().any(|(i, _)| *i == index)
            || text.trim().is_empty()
            || text.len() > 32 * 1024
        {
            return Err(CHANGED.into());
        }
        let n = self
            .db
            .execute(
                "INSERT INTO native_schedule_outputs(job,step,draft)
            SELECT r.job,?1,?2 FROM native_schedule_runs r JOIN native_jobs j ON r.job=j.id
            WHERE r.job=?3 AND r.plan=?4 AND r.revision=?5 AND j.state='running'
            AND NOT EXISTS(SELECT 1 FROM native_schedule_outputs o WHERE o.job=r.job AND o.draft=?2)
            AND (r.due IS NULL OR EXISTS(SELECT 1 FROM native_schedules s
                 WHERE s.plan=r.plan AND s.state='starting' AND s.due=r.due))
            ON CONFLICT DO NOTHING",
                params![index, text.trim(), run, id, rev],
            )
            .map_err(db_error)?;
        if n != 1 {
            return Err("步骤没有新增内容或预约已撤销，后续请求已停止。".into());
        }
        Ok(())
    }

    pub(super) fn confirmed_run(
        &self,
        run: u64,
        plan: u64,
        rev: u64,
        due: Option<i64>,
        batch: &Batch,
    ) -> Result<()> {
        let valid = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM native_schedule_runs r JOIN native_jobs j ON r.job=j.id
             WHERE r.job=?1 AND r.plan=?2 AND r.revision=?3 AND r.due IS ?4 AND j.state='done' AND r.expected=?5
             AND (SELECT COUNT(*) FROM native_schedule_outputs o WHERE o.job=r.job)=r.expected)",
            params![run,plan,rev,due,batch.1.len()],
            |r| r.get::<_,bool>(0),
        ).map_err(db_error)?;
        if !valid || self.draft_history(plan)? != run {
            return Err("请先试跑并核对最新的完整结果。".into());
        }
        Ok(())
    }

    pub(crate) fn schedule_receipt(&self, id: u64) -> Result<Option<Receipt>> {
        let Some(trial) = self
            .db
            .query_row(
                "SELECT due IS NULL FROM native_schedule_runs WHERE job=?",
                [id],
                |r| r.get::<_, bool>(0),
            )
            .optional()
            .map_err(db_error)?
        else {
            return Ok(None);
        };
        let drafts = self
            .db
            .prepare("SELECT step,draft FROM native_schedule_outputs WHERE job=? ORDER BY step")
            .map_err(db_error)?
            .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        Ok(Some(Receipt {
            job: self.job(id)?,
            trial,
            drafts,
        }))
    }
}
