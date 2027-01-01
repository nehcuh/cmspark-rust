//! Local ACP conversations are independent of chat messages, panel receipts and
//! launch permissions. A session UUID only groups displayed turns. It cannot
//! attach a process, authorize a tool, or send a previous prompt.
use super::*;
use rusqlite::Transaction;
use uuid::Uuid;

#[cfg(test)]
mod tests;

const STALE: &str = "这段 ACP 对话或所属项目已变化，请重新打开核对。";
const INVALID: &str = "这条 ACP 记录不完整，请核对本次执行结果。";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Entry {
    pub job: u64,
    pub session: Option<Uuid>,
    pub name: String,
    pub connection_id: Option<String>,
    pub intent: String,
    pub goal: String,
    pub tools: Vec<String>,
    pub response: Option<String>,
    pub status: String,
}

pub(super) fn init(db: &Connection) -> Result<()> {
    // The workspace lock and jobs::recover have already retired old processes.
    // A missing terminal result cannot establish that nothing ran.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS acp_history(
            thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            project TEXT REFERENCES projects(id),
            job INTEGER NOT NULL CHECK(job>0),
            session TEXT,
            name TEXT NOT NULL, intent TEXT NOT NULL, goal TEXT NOT NULL,
            connection_id TEXT,
            tools TEXT NOT NULL DEFAULT '[]', response TEXT,
            status TEXT NOT NULL,
            PRIMARY KEY(thread,job)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS acp_history_page ON acp_history(thread,project,job);
         CREATE UNIQUE INDEX IF NOT EXISTS acp_history_running
            ON acp_history(job) WHERE status='处理中';
         CREATE TABLE IF NOT EXISTS acp_history_quotes(
            thread INTEGER NOT NULL, job INTEGER NOT NULL, quoted INTEGER NOT NULL CHECK(quoted<job),
            PRIMARY KEY(thread,job,quoted),
            FOREIGN KEY(thread,job) REFERENCES acp_history(thread,job) ON DELETE CASCADE,
            FOREIGN KEY(thread,quoted) REFERENCES acp_history(thread,job) ON DELETE CASCADE
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS acp_history_quoted ON acp_history_quotes(thread,quoted);
         UPDATE acp_history SET status='上次运行中断，请核对结果' WHERE status='处理中';",
    )
    .map_err(db_error)?;
    // An older display name cannot identify the program used at the time.
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('acp_history') WHERE name='connection_id')",
        [], |row| row.get::<_, bool>(0),
    ).map_err(db_error)? {
        db.execute("ALTER TABLE acp_history ADD COLUMN connection_id TEXT", []).map_err(db_error)?;
    }
    Ok(())
}

impl Store {
    // Check the live project binding in the same snapshot as the operation.
    // Moving an existing thread never relabels history written in another project.
    pub(super) fn with_acp_history<T>(
        &self,
        thread: i64,
        project: Option<&str>,
        operation: impl FnOnce(&Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        self.with_nonblocking_busy_timeout_ref(|s| {
            let tx = s.db.unchecked_transaction().map_err(db_error)?;
            let current: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM threads t
                 JOIN host_threads h ON h.thread=t.id
                 LEFT JOIN project_bindings p ON p.thread=t.id
                 WHERE t.id=?1 AND t.archived=0 AND h.trashed IS NULL AND p.project_id IS ?2
                   AND NOT EXISTS(SELECT 1 FROM native_workers WHERE child=t.id))",
                    params![thread, project],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if !current {
                return Err(STALE.into());
            }
            let result = operation(&tx)?;
            tx.commit().map_err(db_error)?;
            Ok(result)
        })
    }

    pub(crate) fn check_acp_thread(&self, thread: i64, project: Option<&str>) -> Result<()> {
        self.with_acp_history(thread, project, |_| Ok(()))
    }

    /// One extra older turn lets the caller offer another page without counting
    /// the whole conversation. A newer turn does not shift this cursor.
    pub(crate) fn acp_history(
        &self,
        thread: i64,
        project: Option<&str>,
        before: Option<u64>,
    ) -> Result<Vec<Entry>> {
        if thread == 0 {
            return Ok(Vec::new());
        }
        self.with_acp_history(thread, project, |tx| {
            let upper = before
                .and_then(|job| i64::try_from(job.saturating_sub(1)).ok())
                .unwrap_or(i64::MAX);
            let mut query = tx
                .prepare(
                    "SELECT job,session,name,intent,goal,tools,response,status,connection_id FROM acp_history
                 WHERE thread=?1 AND project IS ?2 AND job<=?3 ORDER BY job DESC LIMIT 21",
                )
                .map_err(db_error)?;
            let mut rows = query
                .query(params![thread, project, upper])
                .map_err(db_error)?;
            let mut page = Vec::new();
            while let Some(row) = rows.next().map_err(db_error)? {
                let session: Option<String> = row.get(1).map_err(db_error)?;
                let tools: String = row.get(5).map_err(db_error)?;
                page.push(Entry {
                    job: row.get(0).map_err(db_error)?,
                    session: session
                        .as_deref()
                        .map(Uuid::parse_str)
                        .transpose()
                        .map_err(|_| INVALID)?,
                    name: row.get(2).map_err(db_error)?,
                    intent: row.get(3).map_err(db_error)?,
                    goal: row.get(4).map_err(db_error)?,
                    tools: serde_json::from_str(&tools).map_err(|_| INVALID)?,
                    response: row.get(6).map_err(db_error)?,
                    status: row.get(7).map_err(db_error)?,
                    connection_id: row.get(8).map_err(db_error)?,
                });
            }
            page.reverse();
            Ok(page)
        })
    }

    /// Record exactly the pairs the user included in the outgoing prompt.
    /// Neither the visible page nor the full parent branch defines this set.
    pub(crate) fn save_acp_launch(
        &self,
        thread: i64,
        project: Option<&str>,
        entry: &Entry,
        quoted: &[u64],
    ) -> Result<()> {
        self.record_acp_launch(thread, project, entry, quoted, false)
    }

    pub(crate) fn record_acp_launch(
        &self,
        thread: i64,
        project: Option<&str>,
        entry: &Entry,
        quoted: &[u64],
        from_editor: bool,
    ) -> Result<()> {
        if entry.status != "处理中"
            || entry.response.is_some()
            || quoted.windows(2).any(|pair| pair[0] >= pair[1])
            || quoted.last().is_some_and(|&id| id >= entry.job)
        {
            return Err(INVALID.into());
        }
        let session = entry.session.map(|id| id.to_string());
        self.with_acp_history(thread, project, |tx| {
            changed_thread(tx.execute(
                "INSERT INTO acp_history(thread,project,job,session,name,intent,goal,connection_id,status)
                 VALUES(?,?,?,?,?,?,?,?,'处理中')",
                params![
                    thread,
                    project,
                    entry.job,
                    session,
                    entry.name,
                    entry.intent,
                    entry.goal,
                    entry.connection_id
                ],
            ))?;
            if from_editor {
                // Commit the attempt with the history row. A queued prompt
                // never consumes a newer draft, even one with identical text.
                tx.execute(
                    "UPDATE acp_drafts SET attempted=? WHERE thread=? AND project IS ?
                     AND goal=? AND intent=? AND connection_id IS ?",
                    params![entry.job,thread,project,entry.goal,entry.intent,entry.connection_id],
                ).map_err(db_error)?;
            }
            if !quoted.is_empty() {
                let count = tx
                    .execute(
                        "INSERT INTO acp_history_quotes(thread,job,quoted)
                     SELECT thread,?3,job FROM acp_history WHERE thread=?1 AND project IS ?2
                       AND status='已完成' AND response IS NOT NULL
                       AND job IN (SELECT value FROM json_each(?4))",
                        params![thread, project, entry.job, json!(quoted).to_string()],
                    )
                    .map_err(db_error)?;
                if count != quoted.len() {
                    return Err(STALE.into());
                }
            }
            changed_thread(tx.execute(
                "UPDATE threads SET updated=? WHERE id=?",
                params![Local::now().timestamp_millis(), thread],
            ))
        })
    }

    pub(crate) fn save_acp_entry(
        &self,
        thread: i64,
        project: Option<&str>,
        entry: &Entry,
    ) -> Result<()> {
        if entry.status == "处理中" {
            return self.save_acp_launch(thread, project, entry, &[]);
        }
        let session = entry.session.map(|id| id.to_string());
        self.with_acp_history(thread, project, |tx| {
            match (entry.status.as_str(), &entry.response) {
                ("已完成", Some(answer)) if !answer.trim().is_empty() => {}
                ("已停止" | "操作未获授权" | "未完成" | "未发出", None) => {}
                _ => return Err(INVALID.into()),
            }
            // Completion may only settle the exact previously recorded launch.
            // Never upsert here: a late reply could recreate a cleared question.
            let changed = tx
                .execute(
                    "UPDATE acp_history SET tools=?, response=?, status=?
                 WHERE thread=? AND project IS ? AND job=? AND session IS ?
                   AND name=? AND intent=? AND goal=? AND connection_id IS ? AND status='处理中'",
                    params![
                        serde_json::to_string(&entry.tools).map_err(|_| INVALID)?,
                        entry.response,
                        entry.status,
                        thread,
                        project,
                        entry.job,
                        session,
                        entry.name,
                        entry.intent,
                        entry.goal,
                        entry.connection_id
                    ],
                )
                .map_err(db_error)?;
            if changed != 1 {
                return Err(STALE.into());
            }
            Ok(())
        })
    }

    pub(crate) fn clear_acp_history(&self, thread: i64, project: Option<&str>) -> Result<()> {
        self.with_acp_history(thread, project, |tx| {
            tx.execute(
                "DELETE FROM acp_history WHERE thread=? AND project IS ?",
                params![thread, project],
            )
            .map_err(db_error)?;
            if tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM acp_history WHERE thread=? AND project IS ?)",
                    params![thread, project],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_error)?
            {
                return Err("未能完整清除 ACP 历史，已保留原记录。".into());
            }
            Ok(())
        })
    }

    /// Thread titles are visible to paired clients. Keep prompts, filenames,
    /// assistant names and replies out of both the title and host metadata.
    fn insert_acp_thread(
        tx: &Transaction<'_>,
        base: &str,
        project: Option<(&str, i64)>,
    ) -> Result<i64> {
        let mut query = tx
            .prepare("SELECT title FROM threads WHERE title=? OR title LIKE ?")
            .map_err(db_error)?;
        let titles = query
            .query_map(params![base, format!("{base} (%)")], |r| {
                r.get::<_, String>(0)
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<std::collections::HashSet<_>>>()
            .map_err(db_error)?;
        let mut title = base.to_owned();
        let mut n = 1;
        while titles.contains(&title) {
            n += 1;
            title = format!("{base} ({n})");
        }
        let id = Self::insert_thread(tx, &title, Local::now().timestamp_millis())?;
        if let Some((project, revision)) = project {
            projects::bind_new(tx, id, project, revision)?;
        }
        Ok(id)
    }

    pub(crate) fn new_acp_thread(&self, project: Option<(&str, i64)>) -> Result<i64> {
        self.with_nonblocking_busy_timeout_ref(|s| {
            let tx = s.db.unchecked_transaction().map_err(db_error)?;
            let id = Self::insert_acp_thread(&tx, "ACP 对话", project)?;
            tx.commit().map_err(db_error)?;
            Ok(id)
        })
    }

    pub(crate) fn acp_context_jobs(
        &self,
        thread: i64,
        project: Option<&str>,
        job: u64,
    ) -> Result<Vec<u64>> {
        self.with_acp_history(thread, project, |tx| context_jobs(tx, thread, project, job))
    }

    pub(crate) fn fork_acp_history(
        &self,
        thread: i64,
        project: Option<&str>,
        job: u64,
    ) -> Result<i64> {
        self.with_acp_history(thread, project, |tx| {
            let jobs = context_jobs(tx, thread, project, job)?;
            let ordinal: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM acp_history WHERE thread=?1 AND project IS ?2 AND job<=?3",
                    params![thread, project, job],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            let binding = match project {
                Some(id) => {
                    let revision = tx
                        .query_row(
                            "SELECT revision FROM project_state WHERE singleton=1",
                            [],
                            |r| r.get(0),
                        )
                        .map_err(db_error)?;
                    Some((id, revision))
                }
                None => None,
            };
            let title = format!("ACP 分支 · 第 {ordinal} 问");
            let branch = Self::insert_acp_thread(tx, &title, binding)?;
            // Only copy quote links whose two endpoints survived the cut.
            let copied = tx
                .execute(
                    "INSERT INTO acp_history(thread,project,job,session,name,intent,goal,response,status,connection_id)
                 SELECT ?1,project,job,session,name,intent,goal,response,status,connection_id FROM acp_history
                 WHERE thread=?2 AND project IS ?3 AND job IN (SELECT value FROM json_each(?4))",
                    params![branch, thread, project, json!(jobs).to_string()],
                )
                .map_err(db_error)?;
            if copied != jobs.len() {
                return Err(STALE.into());
            }
            tx.execute(
                "INSERT INTO acp_history_quotes(thread,job,quoted)
                 SELECT ?1,q.job,q.quoted FROM acp_history_quotes q
                 JOIN acp_history a ON a.thread=?1 AND a.job=q.job
                 JOIN acp_history b ON b.thread=?1 AND b.job=q.quoted
                 WHERE q.thread=?2",
                params![branch, thread],
            )
            .map_err(db_error)?;
            if context_jobs(tx, branch, project, job)? != jobs {
                return Err(STALE.into());
            }
            Ok(branch)
        })
    }
}

/// A one-shot request (NULL session) carries only its own direct quotes.
/// Never recursively follow a quoted turn back to a deselected ancestor.
fn context_jobs(
    tx: &Transaction<'_>,
    thread: i64,
    project: Option<&str>,
    job: u64,
) -> Result<Vec<u64>> {
    let mut query = tx
        .prepare(
            "WITH turns AS (
           SELECT h.job FROM acp_history h JOIN acp_history target ON target.thread=h.thread
           WHERE target.thread=?1 AND target.project IS ?2 AND target.job=?3
             AND target.status='已完成' AND target.response IS NOT NULL
             AND h.project IS ?2 AND h.status='已完成' AND h.response IS NOT NULL
             AND h.job<=?3 AND (h.job=?3 OR h.session=target.session)
         )
         SELECT job FROM turns
         UNION
         SELECT q.quoted FROM acp_history_quotes q
         JOIN acp_history h ON h.thread=q.thread AND h.job=q.quoted
         WHERE q.thread=?1 AND q.job=(SELECT MIN(job) FROM turns)
           AND h.project IS ?2 AND h.status='已完成' AND h.response IS NOT NULL
         ORDER BY 1",
        )
        .map_err(db_error)?;
    let jobs = query
        .query_map(params![thread, project, job], |r| r.get(0))
        .map_err(db_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_error)?;
    if jobs.last() != Some(&job) {
        return Err(STALE.into());
    }
    Ok(jobs)
}
