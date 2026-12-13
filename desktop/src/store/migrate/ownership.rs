//! A historical thread id alone can be reused. Only a verified dialog in the
//! same selected archive can bind a meeting to a particular local conversation.
use super::*;
use crate::store::jobs::Job;

#[derive(Clone)]
pub(super) struct Incarnation {
    pub created_at: String,
    pub revision: String,
}

impl Incarnation {
    pub(super) fn bind(&self, tx: &rusqlite::Transaction<'_>, meeting: &str) -> Result<()> {
        // A duplicate may already have been deleted or moved to trash locally.
        // In that case keep the imported meeting without a navigation target.
        tx.execute(
            "INSERT INTO archive_meeting_dialogs(origin,meeting_revision,public_id,created,dialog_revision)
             SELECT m.origin,m.revision,h.public_id,h.created,t.revision
             FROM archive_imports m JOIN archive_imports t ON t.origin=m.source_thread
             JOIN host_threads h ON h.thread=t.thread
             WHERE m.origin=? AND t.revision=? AND h.created=? AND h.trashed IS NULL",
            params![meeting, self.revision, archive::date(&self.created_at)?],
        ).map_err(|_| WRITE)?;
        Ok(())
    }
}

impl Store {
    // A meeting supplement belongs to the original family via a.origin.
    // Unverified older imports, missing tables and retired rows have no link.
    pub(crate) fn meeting_dialog(&self, job: &Job) -> Option<i64> {
        if !job.saved() || job.archive_only() || self.job(job.id).ok().as_ref() != Some(job) {
            return None;
        }
        self.db.prepare_cached(
            "SELECT d.id FROM archive_assets a
             JOIN archive_imports m ON m.origin=a.origin AND m.thread IS NULL
             JOIN archive_imports r ON r.origin=a.receipt AND r.thread IS NULL
                AND (r.origin=m.origin OR r.source_thread IS NULL)
             JOIN archive_meeting_dialogs b ON b.origin=m.origin AND b.meeting_revision=m.revision
             JOIN archive_imports t ON t.origin=m.source_thread AND t.revision=b.dialog_revision
             JOIN host_threads h ON h.thread=t.thread AND h.public_id=b.public_id AND h.created=b.created
             JOIN threads d ON d.id=h.thread
             WHERE a.job=? AND h.trashed IS NULL AND d.archived=0
             AND NOT EXISTS(SELECT 1 FROM native_workers WHERE child=d.id)"
        ).ok()?.query_row([job.id], |r| r.get(0)).ok()
    }
}
