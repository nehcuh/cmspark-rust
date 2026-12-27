//! A transcript owns at most one resumable draft. Only the prefix of
//! verified sections may be reused. No credentials, prompts, unparsed model
//! responses or original meeting inputs are copied into the checkpoint.
use super::*;
use std::collections::HashMap;

const CHANGED: &str = "纪要分段草稿已变化，请返回原转写重新核对。";

impl Store {
    pub(crate) fn minutes_progress(&self) -> Result<HashMap<u64, (u64, usize, usize)>> {
        let mut query = self
            .db
            .prepare_cached("SELECT transcript,run,verified,total FROM native_minutes_drafts")
            .map_err(db_error)?;
        query
            .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)
    }

    pub(crate) fn minutes_draft(&self, id: u64) -> Result<Option<(String, usize, usize, String)>> {
        self.db
            .query_row(
                "SELECT binding,total,verified,
              CASE WHEN length(CAST(sections AS BLOB))<=4194304 THEN sections ELSE '' END
              FROM native_minutes_drafts WHERE transcript=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(db_error)
    }

    pub(crate) fn start_minutes_draft(
        &self,
        id: u64,
        run: u64,
        binding: &str,
        total: usize,
        verified: usize,
    ) -> Result<()> {
        if verified == 0 {
            self.db
                .execute("DELETE FROM native_minutes_drafts WHERE transcript=?", [id])
                .map_err(db_error)?;
            if total > 1 {
                self.db.execute(
                    "INSERT INTO native_minutes_drafts(transcript,run,binding,total) VALUES(?,?,?,?)",
                    params![id,run,binding,total]
                ).map_err(db_error)?;
            }
        } else if self
            .db
            .execute(
                "UPDATE native_minutes_drafts SET run=?
             WHERE transcript=? AND binding=? AND total=? AND verified=?",
                params![run, id, binding, total, verified],
            )
            .map_err(db_error)?
            != 1
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub(crate) fn save_minutes_section(&self, run: u64, index: usize, section: &str) -> Result<()> {
        let changed=self.db.execute(
            "UPDATE native_minutes_drafts
             SET sections=json_insert(sections,'$[#]',json(?1)),verified=verified+1
             WHERE run=?2 AND verified=?3 AND verified<total AND json_array_length(sections)=verified
             AND EXISTS(SELECT 1 FROM native_jobs WHERE id=?2 AND parent=transcript AND kind='Minutes' AND state='running')",
            params![section,run,index]
        ).map_err(db_error)?;
        if changed != 1 {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}
