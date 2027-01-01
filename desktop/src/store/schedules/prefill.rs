//! After reviewing an interrupted series, carry forward only editable local
//! time and frequency. A prefill cannot be claimed, authorized, or dispatched.
use super::*;
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Prefill {
    pub revision: u64,
    pub cadence: Cadence,
    pub time: String,
    pub zone: Zone,
}

impl Store {
    pub(crate) fn schedule_prefills(&self) -> Result<BTreeMap<u64, Prefill>> {
        self.db
            .prepare(
                "SELECT d.plan,d.revision,d.frequency,d.local_time,z.minutes FROM native_schedule_prefills d LEFT JOIN native_schedule_prefill_zones z ON z.plan=d.plan
             JOIN native_plans p ON p.job=d.plan AND p.rev=d.revision",
            )
            .map_err(db_error)?
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    Prefill {
                        revision: r.get(1)?,
                        cadence: Cadence::read(r.get(2)?)?,
                        time: r.get(3)?,
                        zone: Zone::read(r.get(4)?)?,
                    },
                ))
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)
    }

    pub(crate) fn replace_series_with_prefill(&self, row: &Schedule, time: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        if !row.repeats()
            || !row.uncertain()
            || !self.schedules()?.contains(row)
            || !self
                .plan(Some(row.plan))?
                .is_some_and(|p| p.revision == row.revision && p.draft_batch().is_ok())
        {
            return Err(CHANGED.into());
        }
        self.cancel_schedule(row)?;
        tx.execute(
            "INSERT INTO native_schedule_prefills(plan,revision,frequency,local_time) VALUES(?,?,?,?)",
            params![row.plan,row.revision,row.cadence.code(),time],
        ).map_err(db_error)?;
        put_zone(&tx, row.plan, row.zone)?;
        tx.commit().map_err(db_error)
    }

    pub(crate) fn edit_prefill(
        &self,
        id: u64,
        previous: &Prefill,
        next: Option<&Prefill>,
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        if self.schedule_prefills()?.get(&id) != Some(previous) {
            return Err(CHANGED.into());
        }
        let changed=match next {
            Some(n) if n.revision==previous.revision => self.db.execute(
                "UPDATE native_schedule_prefills SET frequency=?,local_time=?
                 WHERE plan=? AND revision=? AND frequency=? AND local_time=?",
                params![n.cadence.code(),n.time,id,previous.revision,previous.cadence.code(),previous.time]),
            Some(_)=>return Err(CHANGED.into()),
            None => self.db.execute(
                "DELETE FROM native_schedule_prefills WHERE plan=? AND revision=? AND frequency=? AND local_time=?",
                params![id,previous.revision,previous.cadence.code(),previous.time]),
        }.map_err(db_error)?;
        if changed != 1 {
            return Err(CHANGED.into());
        }
        if let Some(next) = next {
            put_zone(&tx, id, next.zone)?;
        }
        tx.commit().map_err(db_error)
    }
}

fn put_zone(tx: &rusqlite::Transaction<'_>, plan: u64, zone: Zone) -> Result<()> {
    if let Some(minutes) = zone.minutes() {
        tx.execute(
            "INSERT OR REPLACE INTO native_schedule_prefill_zones(plan,minutes) VALUES(?,?)",
            params![plan, minutes],
        )
        .map_err(db_error)?;
    } else {
        tx.execute(
            "DELETE FROM native_schedule_prefill_zones WHERE plan=?",
            [plan],
        )
        .map_err(db_error)?;
    }
    Ok(())
}
