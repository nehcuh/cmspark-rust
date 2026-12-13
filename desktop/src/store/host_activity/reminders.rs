//! Commit a durable claim before posting. A crash or timeout is not proof of
//! non-delivery and must not replay the same reminder.
use super::{OptionalExtension, Result, Store, params, utc_now};

pub(crate) struct Claim {
    id: String,
    attempted: String,
}

pub(crate) enum Delivery {
    Submitted,
    Failed,
    Unknown,
}

impl Store {
    pub(crate) fn claim_activity_reminder(&self, prune: bool) -> crate::Result<Option<Claim>> {
        self.claim_due(utc_now(), prune).map_err(|e| e.1.into())
    }

    pub(super) fn claim_due(&self, now: String, prune: bool) -> Result<Option<Claim>> {
        let tx = self.db.unchecked_transaction()?;
        if prune {
            self.prune_sources()?;
        }
        let id:Option<String>=tx.query_row("SELECT id FROM panel_personal_todos
            WHERE json_extract(data,'$.reminder.status')='scheduled'
              AND json_extract(data,'$.remind_at')<=?
              AND (json_extract(data,'$.handling_status')<>'done' OR json_extract(data,'$.feedback_status')='pending')
            ORDER BY json_extract(data,'$.remind_at'),id LIMIT 1",[&now],|r|r.get(0)).optional()?;
        let Some(id) = id else {
            tx.commit()?;
            return Ok(None);
        };
        let changed=tx.execute("UPDATE panel_personal_todos SET data=json_set(data,
            '$.reminder.status','attempting','$.reminder.attempted_at',?,'$.revision',json_extract(data,'$.revision')+1)
            WHERE id=? AND json_extract(data,'$.reminder.status')='scheduled'",params![now,id])?;
        if changed != 1 {
            return Err(super::STORAGE);
        }
        self.bump_activity()?;
        tx.commit()?;
        Ok(Some(Claim { id, attempted: now }))
    }

    pub(crate) fn finish_activity_reminder(
        &self,
        claim: Claim,
        delivery: Delivery,
    ) -> crate::Result<()> {
        self.finish_due(claim, delivery).map_err(|e| e.1.into())
    }

    fn finish_due(&self, claim: Claim, delivery: Delivery) -> Result<()> {
        let status = match delivery {
            Delivery::Submitted => "submitted",
            Delivery::Failed => "failed",
            Delivery::Unknown => "unknown",
        };
        let tx = self.db.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE panel_personal_todos SET data=json_set(data,
            '$.reminder.status',?,'$.revision',json_extract(data,'$.revision')+1)
            WHERE id=? AND json_extract(data,'$.reminder.status')='attempting'
            AND json_extract(data,'$.reminder.attempted_at')=?",
            params![status, claim.id, claim.attempted],
        )?;
        if changed == 1 {
            self.bump_activity()?;
        }
        tx.commit()?;
        Ok(())
    }
}
