//! One local composer per thread and project, independent of ordinary chat,
//! panel receipts, quoted history, program settings and execution authority.
use super::*;

mod queue;
pub(crate) use queue::Queued;

#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Draft {
    pub goal: String,
    pub intent: String,
    pub connection_id: Option<String>,
    // An attempt is only a warning to inspect the previous result. It never
    // authorizes a retry. Even a same-text edit starts a fresh draft.
    pub attempted: Option<u64>,
}

pub(super) fn init(db: &Connection) -> Result<()> {
    // Thread zero is the new chat, so it cannot have a threads foreign key.
    // UUID project IDs never use the empty string, reserved for no project.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS acp_drafts(
            thread INTEGER NOT NULL CHECK(thread>=0),
            project TEXT REFERENCES projects(id) ON DELETE CASCADE,
            goal TEXT NOT NULL CHECK(goal<>''),
            intent TEXT NOT NULL,
            connection_id TEXT,
            attempted INTEGER CHECK(attempted>0)
         );
         CREATE UNIQUE INDEX IF NOT EXISTS acp_draft_owner
            ON acp_drafts(thread,ifnull(project,''));
         CREATE TABLE IF NOT EXISTS acp_queue(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            project TEXT REFERENCES projects(id) ON DELETE CASCADE,
            goal TEXT NOT NULL, intent TEXT NOT NULL,
            connection_id TEXT NOT NULL, name TEXT NOT NULL,
            claimed INTEGER NOT NULL DEFAULT 0 CHECK(claimed IN (0,1))
         );
         CREATE INDEX IF NOT EXISTS acp_queue_owner ON acp_queue(thread,project,id);
         CREATE TRIGGER IF NOT EXISTS acp_draft_purge AFTER DELETE ON threads
         BEGIN
            DELETE FROM acp_drafts WHERE thread=OLD.id;
         END;
         CREATE TRIGGER IF NOT EXISTS acp_draft_delivered AFTER UPDATE OF status ON acp_history
         WHEN NEW.response IS NOT NULL AND NEW.status='已完成'
         BEGIN
            DELETE FROM acp_drafts WHERE thread=NEW.thread AND project IS NEW.project
              AND attempted=NEW.job AND goal=NEW.goal AND intent=NEW.intent;
         END;",
    )
    .map_err(db_error)
}

impl Store {
    pub(crate) fn has_acp_draft(&self, thread: i64) -> Result<bool> {
        self.with_nonblocking_busy_timeout_ref(|s| {
            s.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM acp_drafts WHERE thread=?1
                    UNION ALL SELECT 1 FROM acp_queue WHERE thread=?1)",
                [thread],
                |r| r.get(0),
            )
            .map_err(db_error)
        })
    }

    pub(crate) fn acp_draft(&self, thread: i64, project: Option<&str>) -> Result<Option<Draft>> {
        self.with_nonblocking_busy_timeout_ref(|s| {
            s.db.query_row(
                "SELECT goal,intent,connection_id,attempted FROM acp_drafts
                 WHERE thread=? AND project IS ?",
                params![thread, project],
                |r| {
                    Ok(Draft {
                        goal: r.get(0)?,
                        intent: r.get(1)?,
                        connection_id: r.get(2)?,
                        attempted: r.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(db_error)
        })
    }

    pub(crate) fn save_acp_draft(
        &self,
        thread: i64,
        project: Option<&str>,
        draft: &Draft,
    ) -> Result<()> {
        self.with_nonblocking_busy_timeout_ref(|s| {
            if draft.goal.is_empty() {
                s.db.execute(
                    "DELETE FROM acp_drafts WHERE thread=? AND project IS ?",
                    params![thread, project],
                )
                .map_err(db_error)?;
                return Ok(());
            }
            // A late edit from a discarded editor must never resurrect a
            // purged thread or migrate text across a project reassignment.
            changed_thread(s.db.execute(
                "INSERT INTO acp_drafts(thread,project,goal,intent,connection_id,attempted)
                 SELECT ?1,?2,?3,?4,?5,?6
                 WHERE ?1=0 OR EXISTS(
                    SELECT 1 FROM threads t JOIN host_threads h ON h.thread=t.id
                    LEFT JOIN project_bindings p ON p.thread=t.id
                    WHERE t.id=?1 AND t.archived=0 AND h.trashed IS NULL AND p.project_id IS ?2
                 )
                 ON CONFLICT DO UPDATE SET goal=excluded.goal,intent=excluded.intent,
                    connection_id=excluded.connection_id,attempted=excluded.attempted",
                params![
                    thread,
                    project,
                    draft.goal,
                    draft.intent,
                    draft.connection_id,
                    draft.attempted
                ],
            ))
        })
    }

    pub(crate) fn move_acp_draft(&self, project: Option<&str>, thread: i64) -> Result<()> {
        self.check_acp_thread(thread, project)?;
        self.with_nonblocking_busy_timeout_ref(|s| {
            s.db.execute(
                "UPDATE acp_drafts SET thread=? WHERE thread=0 AND project IS ?",
                params![thread, project],
            )
            .map(|_| ())
            .map_err(db_error)
        })
    }
}
