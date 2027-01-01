//! A recurring text run checkpoints each step on its own job. No step
//! overwrites the template or becomes a checkmark in the original plan.
use super::{Batch, CHANGED, Schedule};
use crate::{
    Result, Store,
    store::{
        db_error,
        jobs::{Job, Kind},
    },
};
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeMap;

pub(crate) enum Start {
    Trial(Batch),
    Scheduled(Schedule, i64),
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
            Start::Scheduled(row, _) => row.repeats() || self.scope.is_some(),
        }
    }
}

pub(crate) struct Receipt {
    pub job: Job,
    pub trial: bool,
    pub expected: usize,
    pub drafts: Vec<(usize, String)>,
}

// Presentation only. Neither titles nor a historical receipt confer a lease.
pub(crate) struct ScheduleDetails {
    pub name: String,
    pub revision: u64,
    pub linked: bool,
    pub latest: Option<(u64, &'static str)>,
}

impl Store {
    // Include the resolved excerpts and stable source identities. A changed
    // rolling source may still run under its original live grant, but an old
    // trial is not evidence of reviewing that new material for a new booking.
    fn trial_inputs(&self, plan: u64, batch: &Batch) -> Result<Vec<u8>> {
        let method = self.delivery_method(plan)?;
        // A rolling source can gain a new revision while its bounded excerpt
        // remains identical. Include the live seals as well as the saved links.
        let versions = method
            .as_ref()
            .map(|m| self.resolve_method(m))
            .transpose()?
            .unwrap_or_default()
            .into_iter()
            .map(|material| material.link)
            .collect::<Vec<_>>();
        let bytes = serde_json::to_vec(&(method, versions, batch)).map_err(|_| CHANGED)?;
        Ok(ring::digest::digest(&ring::digest::SHA256, &bytes)
            .as_ref()
            .to_vec())
    }

    pub(crate) fn verify_trial_inputs(
        &self,
        plan: u64,
        run: u64,
        receiver: &crate::store::taints::Receiver,
        batch: &Batch,
    ) -> Result<()> {
        if !self.current_trial(plan, run) {
            return Err("清单版本或最新运行已变化，请重新试跑。".into());
        }
        let Some((target, inputs)) = self
            .db
            .query_row(
                "SELECT receiver,inputs FROM native_trial_inputs WHERE job=?",
                [run],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .optional()
            .map_err(db_error)?
        else {
            return Err("旧记录无法核对接收方和材料，请重新试跑。".into());
        };
        if target != receiver.fingerprint() {
            return Err("接收模型或地址已变化，请先用当前模型试跑。".into());
        }
        if inputs != self.trial_inputs(plan, batch)? {
            return Err("清单或材料版本已变化，请核对并重新试跑。".into());
        }
        Ok(())
    }

    /// Load titles and run types without opening draft bodies or material
    /// excerpts. A cleared latest run must not expose an older trial.
    pub(crate) fn schedule_details(&self) -> Result<BTreeMap<u64, ScheduleDetails>> {
        let mut stmt = self.db.prepare(
            "SELECT s.plan, p.rev,
              COALESCE(CASE WHEN json_valid(m.method) THEN json_extract(m.method,'$.name') END,
                       CASE WHEN json_valid(p.body) THEN substr(json_extract(p.body,'$.goal'),1,64) END,''),
              CASE WHEN json_valid(m.method) THEN COALESCE(json_array_length(m.method,'$.links'),0) ELSE 0 END,
              j.id, r.job IS NOT NULL, r.due IS NULL
             FROM native_schedules s JOIN native_plans p ON p.job=s.plan
             LEFT JOIN delivery_methods m ON m.plan=s.plan
             LEFT JOIN native_draft_heads h ON h.plan=s.plan
             LEFT JOIN native_once_claims plain ON plain.plan=s.plan
             LEFT JOIN native_schedule_runs occurrence ON occurrence.plan=s.plan AND occurrence.due=s.due
                  AND occurrence.revision=s.revision AND s.state IN ('starting','interrupted')
             LEFT JOIN native_jobs j ON j.id=CASE WHEN s.state IN ('starting','interrupted')
                    THEN COALESCE(occurrence.job,plain.job) ELSE h.latest END
                    AND j.parent=s.plan AND j.kind='Draft' AND j.state!='running'
             LEFT JOIN native_schedule_runs r ON r.job=j.id AND r.plan=s.plan"
        ).map_err(db_error)?;
        stmt.query_map([], |row| {
            let kind = if !row.get::<_, bool>(5)? {
                "清单草稿"
            } else if row.get::<_, bool>(6)? {
                "试跑"
            } else {
                "定时交付"
            };
            Ok((
                row.get(0)?,
                ScheduleDetails {
                    name: row
                        .get::<_, String>(2)?
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
                    revision: row.get(1)?,
                    linked: row.get::<_, usize>(3)? > 0,
                    latest: row.get::<_, Option<u64>>(4)?.map(|id| (id, kind)),
                },
            ))
        })
        .map_err(db_error)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db_error)
    }

    /// Claim, authorize freshly resolved method provenance against the exact
    /// target receiver, create the job and register its output in one
    /// transaction. On error no worker starts and no appointment can be left
    /// starting (P0-04).
    pub(crate) fn start_dispatch(
        &self,
        id: u64,
        revision: u64,
        approved: &Dispatch,
        receiver: &crate::store::taints::Receiver,
    ) -> Result<(Job, Batch)> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        if approved.scope != self.delivery_scope(id)? {
            return Err(CHANGED.into());
        }
        let resolved = self.check_batch(id, revision, &approved.batch)?;
        if resolved.1 != approved.batch.1
            || resolved.0.trim().is_empty()
            || matches!(&approved.start, Start::Trial(frozen) if frozen != &resolved)
        {
            return Err(CHANGED.into());
        }
        let run_taints = self.method_taints(id)?.unwrap_or_else(|| {
            crate::store::taints::TaintSet::singleton(
                crate::store::taints::TaintClass::PrivateLocal,
            )
        });
        self.check_receiver_disclosure(receiver, &run_taints, false)
            .map_err(str::to_owned)?;
        if let Start::Scheduled(row, now) = &approved.start {
            if (row.plan, row.revision) != (id, revision) {
                return Err(CHANGED.into());
            }
            self.claim_in(&tx, row, *now)?;
        }
        let job = self.start_job(Kind::Draft, Some(id), "")?;
        if approved.separate() {
            self.register_dispatch(job.id, id, revision, approved, &run_taints)?;
            if matches!(approved.start, Start::Trial(_)) {
                tx.execute(
                    "INSERT INTO native_trial_inputs(job,receiver,inputs) VALUES(?,?,?)",
                    params![
                        job.id,
                        receiver.fingerprint(),
                        self.trial_inputs(id, &resolved)?
                    ],
                )
                .map_err(db_error)?;
            }
        } else {
            tx.execute(
                "INSERT INTO native_once_claims(plan,job) VALUES(?,?)",
                params![id, job.id],
            )
            .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
        Ok((job, resolved))
    }

    /// A closed or already-used occurrence cannot be re-opened after a crash.
    fn register_dispatch(
        &self,
        run: u64,
        plan: u64,
        revision: u64,
        dispatch: &Dispatch,
        run_taints: &crate::store::taints::TaintSet,
    ) -> Result<()> {
        let due = match &dispatch.start {
            Start::Trial(_) => None,
            Start::Scheduled(row, _) => Some(row.due),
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
        let tm = self
            .db
            .execute(
                "INSERT INTO native_schedule_run_taints(job, mask) VALUES(?1, ?2)
                 ON CONFLICT(job) DO UPDATE SET mask=excluded.mask",
                params![run, run_taints.to_mask()],
            )
            .map_err(db_error)?;
        if tm != 1 {
            return Err("未能记录计划任务的来源分类。".into());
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
        let Some((trial, expected)) = self
            .db
            .query_row(
                "SELECT due IS NULL,expected FROM native_schedule_runs WHERE job=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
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
            expected,
            drafts,
        }))
    }

    /// Return the conservative provenance union for a saved scheduled/trial
    /// delivery result, failing closed to `UnknownLegacy` when a pre-upgrade
    /// run lacks persisted run-level taint provenance (P0-C).
    pub(crate) fn schedule_run_taints(&self, run: u64) -> Result<crate::store::taints::TaintSet> {
        let mut taints = crate::store::taints::TaintSet::singleton(
            crate::store::taints::TaintClass::PrivateLocal,
        );
        let stored: Option<i64> = self
            .db
            .query_row(
                "SELECT mask FROM native_schedule_run_taints WHERE job=?",
                [run],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(mask) = stored {
            taints.union_with(&crate::store::taints::TaintSet::from_db(Some(mask)));
            return Ok(taints);
        }
        let plan: Option<u64> = self
            .db
            .query_row(
                "SELECT plan FROM native_schedule_runs WHERE job=?",
                [run],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(plan_id) = plan
            && let Some(method_t) = self.method_taints(plan_id)?
        {
            taints.union_with(&method_t);
        }
        taints.insert(crate::store::taints::TaintClass::UnknownLegacy);
        Ok(taints)
    }
}
