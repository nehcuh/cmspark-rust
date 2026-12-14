//! A schedule owns one start of the existing draft job. Neither the plan's
//! evidence, a model approval nor a model credential belongs in this table.
use super::{Store, db_error, plans::Saved};
use crate::Result;
use rusqlite::{Connection, params};

#[cfg(test)]
mod tests;

pub(crate) type Batch = (String, Vec<(usize, String)>);
const CHANGED: &str = "清单或预约已变化，请重新核对。";
const GRACE: i64 = 5 * 60;

impl Saved {
    /// Runtime and approval must agree on the exact goal and pending steps.
    pub(crate) fn draft_batch(&self) -> Result<Batch> {
        let steps: Vec<_> = self
            .plan
            .steps()
            .into_iter()
            .enumerate()
            .filter_map(|(i, (step, proof))| {
                (proof.is_none() && !self.drafts.contains_key(&i)).then_some((i, step))
            })
            .collect();
        if steps.is_empty() || self.plan.finished() {
            return Err("没有待起草的步骤。".into());
        }
        Ok((self.plan.goal().to_owned(), steps))
    }
}

pub(crate) fn init(db: &Connection) -> Result<()> {
    // Loading a database never confers permission. A previous claim may
    // already have sent input, even if its job receipt did not reach disk.
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS native_schedules(
          plan INTEGER PRIMARY KEY REFERENCES native_plans(job) ON DELETE CASCADE,
          revision INTEGER NOT NULL, due INTEGER NOT NULL, token TEXT UNIQUE NOT NULL,
          state TEXT NOT NULL CHECK(state IN ('waiting','starting','review','interrupted'))
        );
        UPDATE native_schedules SET state=CASE state
          WHEN 'starting' THEN 'interrupted' ELSE 'review' END
          WHERE state IN ('waiting','starting');
    ",
    )
    .map_err(db_error)
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Schedule {
    pub plan: u64,
    pub revision: u64,
    pub due: i64,
    last_run: u64,
    token: String,
    state: String,
}

impl Schedule {
    pub fn waiting(&self) -> bool {
        self.state == "waiting"
    }

    pub fn uncertain(&self) -> bool {
        matches!(self.state.as_str(), "starting" | "interrupted")
    }

    pub fn expired(&self, now: i64) -> bool {
        now.saturating_sub(self.due) > GRACE
    }
}

impl Store {
    pub(crate) fn schedules(&self) -> Result<Vec<Schedule>> {
        self.db
            .prepare(
                "SELECT s.plan,s.revision,s.due,s.token,
                  CASE WHEN s.state='waiting' AND p.rev<>s.revision THEN 'review' ELSE s.state END,
                  COALESCE((SELECT MAX(id) FROM native_jobs WHERE kind='Draft' AND parent=s.plan),0)
                FROM native_schedules s JOIN native_plans p ON p.job=s.plan ORDER BY s.due,s.plan",
            )
            .map_err(db_error)?
            .query_map([], |row| {
                Ok(Schedule {
                    plan: row.get(0)?,
                    revision: row.get(1)?,
                    due: row.get(2)?,
                    token: row.get(3)?,
                    state: row.get(4)?,
                    last_run: row.get(5)?,
                })
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)
    }

    /// One row per plan. An existing appointment can only be replaced through
    /// a separate, explicitly reviewed, compare-and-swap operation.
    pub(crate) fn schedule(
        &self,
        plan: u64,
        revision: u64,
        batch: &Batch,
        due: i64,
        now: i64,
    ) -> Result<Schedule> {
        if due <= now {
            return Err("请设置一个未来时间。".into());
        }
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        self.check_batch(plan, revision, batch)?;
        let last_run = self.draft_history(plan)?;
        let token = uuid::Uuid::new_v4().to_string();
        let changed = tx
            .execute(
                "INSERT INTO native_schedules(plan,revision,due,token,state)
             VALUES(?1,?2,?3,?4,'waiting') ON CONFLICT(plan) DO NOTHING",
                params![plan, revision, due, token],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("请先取消这份清单的旧预约。".into());
        }
        tx.commit().map_err(db_error)?;
        Ok(Schedule {
            plan,
            revision,
            due,
            last_run,
            token,
            state: "waiting".to_owned(),
        })
    }

    pub(crate) fn reschedule(
        &self,
        prior: &Schedule,
        batch: &Batch,
        due: i64,
        now: i64,
    ) -> Result<Schedule> {
        if due <= now || prior.uncertain() {
            return Err("请先核对任务记录，并另选未来时间。".into());
        }
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        self.check_batch(prior.plan, prior.revision, batch)?;
        if self.draft_history(prior.plan)? != prior.last_run {
            return Err(CHANGED.into());
        }
        let token = uuid::Uuid::new_v4().to_string();
        let changed = tx
            .execute(
                "UPDATE native_schedules SET due=?1, token=?2, state='waiting'
             WHERE plan=?3 AND revision=?4 AND due=?5 AND token=?6 AND state=?7
             AND state IN ('waiting','review')",
                params![
                    due,
                    token,
                    prior.plan,
                    prior.revision,
                    prior.due,
                    prior.token,
                    prior.state
                ],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err(CHANGED.into());
        }
        tx.commit().map_err(db_error)?;
        Ok(Schedule {
            due,
            token,
            state: "waiting".into(),
            ..prior.clone()
        })
    }

    /// A manual attempt invalidates the grant, even if stopped before it
    /// saved a draft. A failed call may have already incurred a charge.
    fn draft_history(&self, plan: u64) -> Result<u64> {
        let (latest, busy) = self
            .db
            .query_row(
                "SELECT COALESCE(MAX(id),0),COUNT(*) FILTER(WHERE state='running')
             FROM native_jobs WHERE kind='Draft' AND parent=?",
                [plan],
                |r| Ok((r.get(0)?, r.get::<_, u64>(1)?)),
            )
            .map_err(db_error)?;
        if busy != 0 {
            return Err(CHANGED.into());
        }
        Ok(latest)
    }

    fn check_batch(&self, plan: u64, revision: u64, expected: &Batch) -> Result<()> {
        let current = self.plan(Some(plan))?.ok_or(CHANGED)?;
        if current.revision != revision || current.draft_batch()? != *expected {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    /// Commit the single-use claim before Runtime may submit a paid request.
    /// A late callback cannot use a cancelled or re-created appointment.
    pub(crate) fn claim_schedule(&self, row: &Schedule, batch: &Batch, now: i64) -> Result<()> {
        if !row.waiting() || now < row.due || row.expired(now) {
            return Err("预约尚未到期或已错过时间，请核对。".into());
        }
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        self.check_batch(row.plan, row.revision, batch)?;
        if self.draft_history(row.plan)? != row.last_run {
            return Err(CHANGED.into());
        }
        let changed = tx
            .execute(
                "UPDATE native_schedules SET state='starting'
             WHERE plan=?1 AND revision=?2 AND due=?3 AND token=?4 AND state='waiting'",
                params![row.plan, row.revision, row.due, row.token],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err(CHANGED.into());
        }
        tx.commit().map_err(db_error)
    }

    pub(crate) fn cancel_schedule(&self, row: &Schedule) -> Result<()> {
        let changed = self
            .db
            .execute(
                "DELETE FROM native_schedules WHERE plan=? AND token=?",
                params![row.plan, row.token],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}
