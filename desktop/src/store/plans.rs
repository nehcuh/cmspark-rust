//! Completed plan generation and its first snapshot commit together. The
//! record stays local, including user-supplied evidence. Never replay tools.
use super::{Store, db_error, params};
use crate::{Result, planner::Plan};
use rusqlite::{Connection, OptionalExtension};
mod proofs;
pub(crate) use proofs::{ProofDraft, ProofDrafts};

pub struct Saved {
    pub id: u64,
    pub revision: u64,
    pub plan: Plan,
    pub drafts: std::collections::BTreeMap<usize, String>,
}

/// The plan revision alone does not cover appointments or generated records.
/// Compare the lease and job identities as well, even when counts match.
#[derive(PartialEq, Eq)]
pub(crate) struct PlanImpact {
    pub id: u64,
    pub revision: u64,
    pub name: String,
    pub assistant: bool,
    pub has_comparison: bool,
    pub sources: usize,
    pub proofs: usize,
    // Re-check the identities, not just the count, of edits being discarded.
    pub proof_edits: Vec<String>,
    pub drafts: usize,
    pub outputs: usize,
    pub schedule: Option<super::schedules::Schedule>,
    pub(super) runs: Vec<u64>,
}

impl PlanImpact {
    pub fn run_count(&self) -> usize {
        self.runs.len()
    }
}
pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS native_plans (
      job INTEGER PRIMARY KEY REFERENCES native_jobs(id), rev INTEGER NOT NULL, body TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS native_plan_drafts(
        plan INTEGER NOT NULL REFERENCES native_plans(job) ON DELETE CASCADE,
        step INTEGER NOT NULL, draft TEXT NOT NULL, PRIMARY KEY(plan,step)
    );
    CREATE TABLE IF NOT EXISTS native_proof_drafts(
        plan INTEGER NOT NULL REFERENCES native_plans(job) ON DELETE CASCADE,
        step INTEGER NOT NULL, basis INTEGER NOT NULL,
        token TEXT NOT NULL, draft TEXT NOT NULL, PRIMARY KEY(plan,step)
    )",
    )
    .map_err(db_error)
}
fn encode(plan: &Plan) -> Result<String> {
    plan.validate()?;
    let raw = serde_json::to_string(plan).map_err(|_| "未能编码计划")?;
    if raw.len() > 256 * 1024 {
        return Err("计划内容超过 256 KiB".into());
    }
    Ok(raw)
}
impl Store {
    pub fn plan(&self, id: Option<u64>) -> Result<Option<Saved>> {
        let row=self.db.query_row("SELECT job,rev,body FROM native_plans WHERE (?1 IS NULL OR job=?1) ORDER BY job DESC LIMIT 1",
        [id],|r|Ok((r.get(0)?,r.get(1)?,r.get::<_,String>(2)?))).optional().map_err(db_error)?;
        row.map(|(id, revision, raw)| {
            let plan: Plan = serde_json::from_str(&raw).map_err(|_| "无法读取已保存的计划")?;
            plan.validate()?;
            let drafts = self
                .db
                .prepare("SELECT step,draft FROM native_plan_drafts WHERE plan=?")
                .map_err(db_error)?
                .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(db_error)?
                .collect::<rusqlite::Result<_>>()
                .map_err(db_error)?;
            Ok(Saved {
                id,
                revision,
                plan,
                drafts,
            })
        })
        .transpose()
    }
    pub fn save_step(&self, run: u64, id: u64, rev: u64, index: usize, text: &str) -> Result<()> {
        let saved = self.plan(Some(id))?.ok_or("任务已删除")?;
        if saved.revision != rev
            || !matches!(saved.plan.steps().get(index), Some((_, None)))
            || text.trim().is_empty()
            || text.len() > 32 * 1024
        {
            return Err("任务已变化或草稿无效".into());
        }
        let n = self
            .db
            .execute(
                "INSERT INTO native_plan_drafts(plan,step,draft)
            SELECT p.job,?1,?2 FROM native_plans p JOIN native_jobs j ON j.parent=p.job
            WHERE p.job=?3 AND p.rev=?4 AND j.id=?5 AND j.kind='Draft' AND j.state='running'
            ON CONFLICT(plan,step) DO NOTHING",
                params![index, text, id, rev, run],
            )
            .map_err(db_error)?;
        if n != 1 {
            return Err("此步骤已有草稿或任务已结束".into());
        }
        Ok(())
    }
    pub fn publish_plan(&self, id: u64, plan: &Plan) -> Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        self.publish_plan_in(&tx, id, plan)?;
        tx.commit().map_err(db_error)
    }
    pub(super) fn publish_plan_in(
        &self,
        tx: &rusqlite::Transaction<'_>,
        id: u64,
        plan: &Plan,
    ) -> Result<()> {
        let raw = encode(plan)?;
        if tx.execute("UPDATE native_jobs SET state='done',detail='已保存计划，待逐项复核' WHERE id=? AND kind='Plan' AND state='running'",[id]).map_err(db_error)?!=1{
            return Err("已结束或找不到对应任务".into())
        }
        tx.execute(
            "INSERT INTO native_plans(job,rev,body) VALUES(?,0,?)",
            params![id, raw],
        )
        .map_err(db_error)?;
        Ok(())
    }
    pub fn update_plan(&self, id: u64, revision: u64, plan: &Plan) -> Result<()> {
        self.commit_plan(id, revision, plan, None)
    }
    pub(crate) fn commit_plan(
        &self,
        id: u64,
        revision: u64,
        plan: &Plan,
        consume: Option<(usize, Option<&ProofDraft>)>,
    ) -> Result<()> {
        let raw = encode(plan)?;
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        if tx
            .execute(
                "UPDATE native_plans SET rev=rev+1,body=? WHERE job=? AND rev=?",
                params![raw, id, revision],
            )
            .map_err(db_error)?
            != 1
        {
            return Err("计划已有新版本，请重新打开".into());
        }
        if let Some((step, draft)) = consume {
            self.remove_proof_draft(id, step, draft)?;
        }
        let detail = if plan.finished() {
            "已逐项核对并由用户确认完成"
        } else {
            "计划已更新，待逐项复核"
        };
        tx.execute(
            "UPDATE native_jobs SET detail=? WHERE id=?",
            params![detail, id],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)
    }
    pub(crate) fn plan_deletion(&self, id: u64, revision: u64) -> Result<PlanImpact> {
        let saved = self
            .plan(Some(id))?
            .filter(|p| p.revision == revision)
            .ok_or("计划已变化，请重新打开")?;
        self.plan_impact(&saved)
    }
    pub(super) fn plan_impact(&self, saved: &Saved) -> Result<PlanImpact> {
        let (id, revision) = (saved.id, saved.revision);
        let method = self.delivery_method(id)?;
        let schedule = self.schedules()?.into_iter().find(|row| row.plan == id);
        let mut runs = Vec::new();
        let mut query = self
            .db
            .prepare("SELECT id,state FROM native_jobs WHERE parent=? AND kind='Draft' ORDER BY id")
            .map_err(db_error)?;
        for row in query
            .query_map([id], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))
            .map_err(db_error)?
        {
            let (run, state) = row.map_err(db_error)?;
            if state == "running" {
                return Err("请先停止正在处理的任务".into());
            }
            runs.push(run);
        }
        let outputs: usize = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM native_schedule_outputs o
             JOIN native_schedule_runs r ON o.job=r.job WHERE r.plan=?",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        Ok(PlanImpact {
            id,
            revision,
            name: method
                .as_ref()
                .map_or_else(|| saved.plan.goal().to_owned(), |m| m.name.clone()),
            assistant: method.is_some(),
            has_comparison: self.has_comparison(id)?,
            sources: method.as_ref().map_or(0, |m| m.links.len()),
            proof_edits: self.proof_tokens(id)?,
            proofs: saved
                .plan
                .steps()
                .iter()
                .filter(|(_, p)| p.is_some())
                .count(),
            drafts: saved.drafts.len(),
            outputs,
            runs,
            schedule,
        })
    }
    #[cfg(test)]
    pub fn delete_plan(&self, id: u64, revision: u64) -> Result<()> {
        self.delete_reviewed_plan(&self.plan_deletion(id, revision)?)
    }
    pub(crate) fn delete_reviewed_plan(&self, reviewed: &PlanImpact) -> Result<()> {
        let (id, revision) = (reviewed.id, reviewed.revision);
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        if &self.plan_deletion(id, revision)? != reviewed {
            return Err("预约或记录已变化，未删除。请重新核对。".into());
        }
        // job_taints predates the cascading receipt tables. Remove only the
        // classifications attached to the exact jobs being deleted.
        tx.execute(
            "DELETE FROM job_taints WHERE job=?1 OR job IN (
                SELECT id FROM native_jobs WHERE parent=?1 AND kind='Draft')",
            [id],
        )
        .map_err(db_error)?;
        tx.execute(
            "DELETE FROM native_jobs WHERE parent=? AND kind='Draft'",
            [id],
        )
        .map_err(db_error)?;
        tx.execute("DELETE FROM native_plan_drafts WHERE plan=?", [id])
            .map_err(db_error)?;
        if tx
            .execute(
                "DELETE FROM native_plans WHERE job=? AND rev=?",
                params![id, revision],
            )
            .map_err(db_error)?
            != 1
        {
            return Err("计划已变化，请重新打开".into());
        }
        if tx
            .execute(
                "DELETE FROM native_jobs WHERE kind='Plan' AND id=? AND state='done'",
                [id],
            )
            .map_err(db_error)?
            != 1
        {
            return Err("计划已变化，请重新打开".into());
        }
        tx.commit().map_err(db_error)
    }
}
#[test]
fn only_verified_plan_can_close_and_stale_writes_are_rejected() {
    let db = Store::memory();
    let job = db.start_job(super::jobs::Kind::Plan, None, "").unwrap();
    let mut plan = Plan::new("整理会议记录", r#"{"steps":["核对原文","确认时间线"]}"#).unwrap();
    db.publish_plan(job.id, &plan).unwrap();
    assert!(db.publish_plan(job.id, &plan).is_err());
    assert!(db.job(job.id).unwrap().saved());
    plan.record(0, "完成第一个检查").unwrap();
    assert!(plan.finish().is_err());
    db.update_plan(job.id, 0, &plan).unwrap();
    assert!(db.update_plan(job.id, 0, &plan).is_err());
    plan.record(1, "时间戳已对齐").unwrap();
    plan.finish().unwrap();
    db.update_plan(job.id, 1, &plan).unwrap();
    let saved = db.plan(None).unwrap().unwrap();
    assert!(saved.plan.finished());
    assert!(db.delete_plan(saved.id, 0).is_err());
    db.delete_plan(saved.id, saved.revision).unwrap();
    assert!(db.plan(None).unwrap().is_none());
}
