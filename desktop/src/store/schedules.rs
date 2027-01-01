//! A schedule owns one start of the existing draft job. Neither the plan's
//! evidence, a model approval nor a model credential belongs in this table.
use super::{Store, db_error, plans::Saved};
use crate::Result;
use rusqlite::{Connection, params};

mod calendar;
mod history;
mod prefill;
pub(crate) use prefill::Prefill;
mod runs;
#[cfg(test)]
mod tests;
#[cfg(test)]
use calendar::resolve;
pub(crate) use calendar::{Cadence, MAX_CYCLES, Zone};
pub(crate) use history::Cleanup;
pub(crate) use runs::{Dispatch, Receipt, ScheduleDetails, Start};

pub(crate) struct Appointment<'a> {
    pub due: i64,
    pub now: i64,
    pub prior: Option<&'a Schedule>,
    pub cadence: Cadence,
    pub trial: Option<u64>,
}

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
        CREATE TABLE IF NOT EXISTS native_schedule_series(
            plan INTEGER PRIMARY KEY REFERENCES native_schedules(plan) ON DELETE CASCADE,
            frequency INTEGER NOT NULL CHECK(frequency BETWEEN 1 AND 3),
            remaining INTEGER NOT NULL CHECK(remaining BETWEEN 1 AND 30),
            local_due INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS native_schedule_prefills(
            plan INTEGER PRIMARY KEY REFERENCES native_plans(job) ON DELETE CASCADE,
            revision INTEGER NOT NULL, frequency INTEGER NOT NULL CHECK(frequency BETWEEN 0 AND 3),
            local_time TEXT NOT NULL CHECK(length(local_time)<=16)
        );
        CREATE TABLE IF NOT EXISTS native_schedule_zones(
            plan INTEGER PRIMARY KEY REFERENCES native_schedules(plan) ON DELETE CASCADE,
            minutes INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS native_schedule_prefill_zones(
            plan INTEGER PRIMARY KEY REFERENCES native_schedule_prefills(plan) ON DELETE CASCADE,
            minutes INTEGER NOT NULL
        );
        -- A digest allows a new local review. It never authorizes a request.
        CREATE TABLE IF NOT EXISTS native_trial_inputs(
            job INTEGER PRIMARY KEY REFERENCES native_schedule_runs(job) ON DELETE CASCADE,
            receiver TEXT NOT NULL, inputs BLOB NOT NULL
        );
        -- Plain one-offs put drafts on the checklist rather than in a receipt.
        -- Preserve the identity of their actual claim while the lease exists.
        CREATE TABLE IF NOT EXISTS native_once_claims(
            plan INTEGER PRIMARY KEY REFERENCES native_schedules(plan) ON DELETE CASCADE,
            job INTEGER NOT NULL UNIQUE REFERENCES native_jobs(id) ON DELETE CASCADE
        );
        CREATE TRIGGER IF NOT EXISTS discard_old_prefill AFTER UPDATE OF rev ON native_plans
        BEGIN DELETE FROM native_schedule_prefills WHERE plan=NEW.job AND revision<>NEW.rev; END;
        CREATE TRIGGER IF NOT EXISTS consume_prefill AFTER INSERT ON native_schedules
        BEGIN DELETE FROM native_schedule_prefills WHERE plan=NEW.plan; END;
        CREATE TABLE IF NOT EXISTS native_schedule_runs(
            job INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE,
            plan INTEGER NOT NULL REFERENCES native_plans(job) ON DELETE CASCADE,
            revision INTEGER NOT NULL, due INTEGER, expected INTEGER NOT NULL CHECK(expected BETWEEN 1 AND 12),
            UNIQUE(plan,due)
        );
        CREATE TABLE IF NOT EXISTS native_schedule_outputs(
            job INTEGER NOT NULL REFERENCES native_schedule_runs(job) ON DELETE CASCADE,
            step INTEGER NOT NULL, draft TEXT NOT NULL, PRIMARY KEY(job,step)
        );
        CREATE TABLE IF NOT EXISTS native_schedule_run_taints(
            job INTEGER PRIMARY KEY REFERENCES native_schedule_runs(job) ON DELETE CASCADE,
            mask INTEGER NOT NULL
        );
        -- A completed receipt can be erased. Its removal must never rewind
        -- authorization to an earlier attempt, even across a process restart.
        CREATE TABLE IF NOT EXISTS native_draft_heads(
            plan INTEGER PRIMARY KEY REFERENCES native_plans(job) ON DELETE CASCADE,
            generation INTEGER NOT NULL, latest INTEGER NOT NULL, adopted INTEGER
        );
        INSERT OR IGNORE INTO native_draft_heads(plan,generation,latest)
            SELECT p.job,COUNT(*),MAX(j.id) FROM native_plans p
            JOIN native_jobs j ON j.parent=p.job AND j.kind='Draft'
            WHERE NOT EXISTS (SELECT 1 FROM native_draft_heads h WHERE h.plan=p.job)
            GROUP BY p.job;
        CREATE TRIGGER IF NOT EXISTS advance_draft_head AFTER INSERT ON native_jobs
        WHEN NEW.kind='Draft' BEGIN
            INSERT INTO native_draft_heads(plan,generation,latest) VALUES(NEW.parent,1,NEW.id)
            ON CONFLICT(plan) DO UPDATE SET generation=generation+1,latest=excluded.latest;
        END;
        -- Preserve the UNIQUE(plan,due) guard after an occurrence's output
        -- and job are erased. No text, receiver, or credential is retained.
        CREATE TABLE IF NOT EXISTS native_cleared_occurrences(
            plan INTEGER NOT NULL REFERENCES native_plans(job) ON DELETE CASCADE,
            due INTEGER NOT NULL, PRIMARY KEY(plan,due)
        );
        UPDATE native_schedules SET state=CASE state
          WHEN 'starting' THEN 'interrupted' ELSE 'review' END
          WHERE state IN ('waiting','starting');
    ",
    )
    .map_err(db_error)
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Schedule {
    pub plan: u64,
    pub revision: u64,
    pub due: i64,
    pub last_run: u64,
    generation: u64,
    adopted: Option<u64>,
    pub cadence: Cadence,
    pub remaining: u8,
    pub zone: Zone,
    local_due: Option<i64>,
    token: String,
    state: String,
}

impl Schedule {
    fn insert(&self, db: &Connection) -> Result<()> {
        let changed = db
            .execute(
                "INSERT INTO native_schedules(plan,revision,due,token,state)
             VALUES(?,?,?,?,'waiting') ON CONFLICT(plan) DO NOTHING",
                params![self.plan, self.revision, self.due, self.token],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err("请先取消这份清单的旧预约。".into());
        }
        if let Some(minutes) = self.zone.minutes() {
            db.execute(
                "INSERT INTO native_schedule_zones(plan,minutes) VALUES(?,?)",
                params![self.plan, minutes],
            )
            .map_err(db_error)?;
        }
        if let Some(wall) = self.local_due {
            db.execute(
                "INSERT INTO native_schedule_series(plan,frequency,remaining,local_due)
                 VALUES(?,?,?,?)",
                params![self.plan, self.cadence.code(), self.remaining, wall],
            )
            .map_err(db_error)?;
        }
        Ok(())
    }

    pub fn repeats(&self) -> bool {
        self.cadence != Cadence::Once
    }

    pub fn same_lease(&self, other: &Self) -> bool {
        self.plan == other.plan && self.token == other.token
    }

    pub fn clock_matches(&self) -> bool {
        self.local_due.is_none_or(|wall| {
            self.cadence
                .start_in(self.due, self.zone)
                .is_ok_and(|dt| dt.and_utc().timestamp() == wall)
        })
    }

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
                  CASE WHEN s.state IN ('starting','interrupted') THEN COALESCE(occurrence.job,plain.job,0)
                       ELSE COALESCE(h.latest,0) END,COALESCE(r.frequency,0),COALESCE(r.remaining,1),r.local_due,
                  COALESCE(h.generation,0),h.adopted,z.minutes
                FROM native_schedules s JOIN native_plans p ON p.job=s.plan
                LEFT JOIN native_draft_heads h ON h.plan=s.plan
                LEFT JOIN native_once_claims plain ON plain.plan=s.plan
                LEFT JOIN native_schedule_runs occurrence ON occurrence.plan=s.plan AND occurrence.due=s.due
                  AND occurrence.revision=s.revision AND s.state IN ('starting','interrupted')
                LEFT JOIN native_schedule_zones z ON z.plan=s.plan
                LEFT JOIN native_schedule_series r ON r.plan=s.plan ORDER BY s.due,s.plan",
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
                    cadence: Cadence::read(row.get(6)?)?,
                    remaining: row.get(7)?,
                    local_due: row.get(8)?,
                    generation: row.get(9)?,
                    adopted: row.get(10)?,
                    zone:Zone::read(row.get(11)?)?,
                })
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)
    }

    /// One row per plan. An existing appointment can only be replaced through
    /// a separate, explicitly reviewed, compare-and-swap operation.
    pub(crate) fn book_in(
        &self,
        plan: u64,
        revision: u64,
        batch: &Batch,
        when: Appointment<'_>,
        zone: Zone,
        receiver: &crate::store::taints::Receiver,
    ) -> Result<Schedule> {
        let Appointment {
            due,
            now,
            prior,
            cadence,
            trial,
        } = when;
        if due <= now
            || prior.is_some_and(|r| r.uncertain() || (r.plan, r.revision) != (plan, revision))
        {
            return Err("请先核对任务记录，并另选未来时间。".into());
        }
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        self.check_occurrence(plan, due)?;
        let resolved = self.check_batch(plan, revision, batch)?;
        let (last_run, generation) = self.draft_head(plan)?;
        let needs_trial = cadence != Cadence::Once || self.delivery_scope(plan)?.is_some();
        if needs_trial {
            let run = trial.ok_or("请先试跑并核对结果。")?;
            self.verify_trial_inputs(plan, run, receiver, &resolved)?;
            self.confirmed_run(run, plan, revision, None, batch)?;
        }
        let local_due = if cadence != Cadence::Once {
            Some(cadence.start_in(due, zone)?.and_utc().timestamp())
        } else {
            None
        };
        if let Some(row)=prior
            && ((row.last_run,row.generation)!=(last_run,generation) || tx.execute(
                "DELETE FROM native_schedules WHERE plan=? AND revision=? AND due=? AND token=?
                 AND state=? AND state IN ('waiting','review')",
                params![plan,revision,row.due,row.token,row.state],
            ).map_err(db_error)? != 1)
        {
            return Err(CHANGED.into());
        }
        let adopted = trial.filter(|_| needs_trial);
        tx.execute(
            "UPDATE native_draft_heads SET adopted=? WHERE plan=?",
            params![adopted, plan],
        )
        .map_err(db_error)?;
        let row = Schedule {
            plan,
            revision,
            due,
            last_run,
            generation,
            adopted,
            zone,
            cadence,
            remaining: if cadence == Cadence::Once {
                1
            } else {
                MAX_CYCLES
            },
            local_due,
            token: uuid::Uuid::new_v4().to_string(),
            state: "waiting".into(),
        };
        row.insert(&tx)?;
        tx.commit().map_err(db_error)?;
        Ok(row)
    }

    /// Only a complete durable receipt can authorize the next occurrence.
    /// Advancing rotates the lease, so a stale timer cannot consume the next one.
    pub(crate) fn advance(
        &self,
        row: &Schedule,
        run: u64,
        batch: &Batch,
    ) -> Result<Option<Schedule>> {
        if !row.repeats() || !row.clock_matches() {
            return Err("本地时间已变化，请重新预约。".into());
        }
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        self.check_batch(row.plan, row.revision, batch)?;
        self.confirmed_run(run, row.plan, row.revision, Some(row.due), batch)?;
        let changed = tx
            .execute(
                "DELETE FROM native_schedules
             WHERE plan=? AND revision=? AND token=? AND due=? AND state='starting'
             AND EXISTS(SELECT 1 FROM native_schedule_series
                   WHERE plan=? AND remaining=? AND frequency=? AND local_due=?)",
                params![
                    row.plan,
                    row.revision,
                    row.token,
                    row.due,
                    row.plan,
                    row.remaining,
                    row.cadence.code(),
                    row.local_due
                ],
            )
            .map_err(db_error)?;
        if changed != 1 {
            return Err(CHANGED.into());
        }
        let next = if row.remaining > 1 {
            let due = row.cadence.next_in(row.due, row.zone)?;
            let next = Schedule {
                due,
                last_run: run,
                generation: self.draft_head(row.plan)?.1,
                token: uuid::Uuid::new_v4().to_string(),
                local_due: Some(row.cadence.start_in(due, row.zone)?.and_utc().timestamp()),
                remaining: row.remaining - 1,
                ..row.clone()
            };
            next.insert(&tx)?;
            Some(next)
        } else {
            None
        };
        tx.commit().map_err(db_error)?;
        Ok(next)
    }

    /// A manual attempt invalidates the grant, even if stopped before it
    /// saved a draft. A failed call may have already incurred a charge.
    fn draft_history(&self, plan: u64) -> Result<u64> {
        Ok(self.draft_head(plan)?.0)
    }

    fn draft_head(&self, plan: u64) -> Result<(u64, u64)> {
        let (latest, generation, busy) = self
            .db
            .query_row(
                "SELECT COALESCE(h.latest,0),COALESCE(h.generation,0),
                EXISTS(SELECT 1 FROM native_jobs WHERE kind='Draft' AND parent=p.job AND state='running')
                FROM native_plans p LEFT JOIN native_draft_heads h ON h.plan=p.job WHERE p.job=?",
                [plan],
                |r| Ok((r.get(0)?,r.get(1)?,r.get::<_,bool>(2)?)),
            )
            .map_err(db_error)?;
        if busy {
            return Err(CHANGED.into());
        }
        Ok((latest, generation))
    }

    fn check_occurrence(&self, plan: u64, due: i64) -> Result<()> {
        if self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM native_cleared_occurrences WHERE plan=?1 AND due=?2
                           UNION ALL SELECT 1 FROM native_schedule_runs WHERE plan=?1 AND due=?2)",
                params![plan, due],
                |row| row.get::<_, bool>(0),
            )
            .map_err(db_error)?
        {
            return Err("这个时间的任务已领取，请选择其他时间。".into());
        }
        Ok(())
    }

    fn check_batch(&self, plan: u64, revision: u64, expected: &Batch) -> Result<Batch> {
        let current = self.plan(Some(plan))?.ok_or(CHANGED)?;
        if current.revision != revision || current.draft_batch()? != *expected {
            return Err(CHANGED.into());
        }
        // Rolling excerpts can grow past the wire budget after a successful trial.
        self.delivery_batch(plan, expected.clone())
    }

    /// Only called inside start_dispatch's transaction after payload validation.
    fn claim_in(&self, tx: &rusqlite::Transaction<'_>, row: &Schedule, now: i64) -> Result<()> {
        if !row.waiting() || now < row.due || row.expired(now) || !row.clock_matches() {
            return Err("预约尚未到期或已错过时间，请核对。".into());
        }
        self.check_occurrence(row.plan, row.due)?;
        if self.draft_history(row.plan)? != row.last_run || !self.schedules()?.contains(row) {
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
        Ok(())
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
